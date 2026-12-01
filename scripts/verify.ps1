# Kör Remotish hela verifiering på Windows.
#
# Startar testtjänster i Docker (SQL Server, OpenSSH, VNC, xrdp 0.9 och 0.10), läser ut Rocket-schemat för
# kompatibilitetstesterna från en lokal Rocket-installation, kör alla tester inklusive integrationstester, Clippy, RDP-
# hjälpprocessens tester och ett rökprov av appen. Avslutar med kod 0 bara om allt är grönt.
#
#   powershell -ExecutionPolicy Bypass -File scripts\verify.ps1 -RocketFile <settings.json> -RocketPassword <lösenord>
#
# -RocketFile/-RocketPassword pekar på en Rocket-filmiljö att testa kompatibiliteten mot (läses bara; skrivning sker
# på en kopia). Kan också anges med REMOTISH_ROCKET_FILE och REMOTISH_ROCKET_PASSWORD.
#
# -RocketSqlEnv/-RocketSqlDb/-RocketSqlPrivatePassword pekar på en databasmiljö som Rocket har skapat
# på test-SQL Servern och kör kompatibilitetstesterna rocket_client_sql (tvåvägs) och
# rocket_permissions_sql (behörighetsjämförelse) mot den. Kan också
# anges med REMOTISH_ROCKET_SQL_ENV, REMOTISH_ROCKET_SQL_DB och REMOTISH_ROCKET_SQL_PRIVATE_PASSWORD.

param(
    [string]$RocketFile = $(if ($env:REMOTISH_ROCKET_FILE) { $env:REMOTISH_ROCKET_FILE } else { Join-Path $env:APPDATA 'Rocket Remote Desktop\20.0\settings.json' }),
    [string]$RocketPassword = $env:REMOTISH_ROCKET_PASSWORD,
    [string]$SerialPort = $(if ($env:REMOTISH_SERIAL_PORT) { $env:REMOTISH_SERIAL_PORT } else { 'COM1' }),
    [string]$RocketSqlEnv = $env:REMOTISH_ROCKET_SQL_ENV,
    [string]$RocketSqlDb = $(if ($env:REMOTISH_ROCKET_SQL_DB) { $env:REMOTISH_ROCKET_SQL_DB } else { $env:REMOTISH_ROCKET_SQL_ENV }),
    [string]$RocketSqlPrivatePassword = $env:REMOTISH_ROCKET_SQL_PRIVATE_PASSWORD
)

$ErrorActionPreference = 'Stop'
# Stegvis kompilering av: cachen i target/debug/incremental har gett rustc-krascher (dep_graph) här.
$env:CARGO_INCREMENTAL = '0'
$root = Split-Path -Parent $PSScriptRoot
Set-Location $root

# Lösenord till engångscontainrar som bara lyssnar på localhost.
$sqlPassword = 'Remotish!Test2026'
$sshPassword = 'Remotish!Ssh2026'
$vncPassword = 'Remotish1'
$results = [ordered]@{}

function Step($name, [scriptblock]$body) {
    Write-Host "`n=== $name ===" -ForegroundColor Cyan
    try {
        # Program som cargo skriver förlopp och loggar på stderr; PowerShell 5.1 ska inte tolka
        # det som fel. Varje steg bedöms på avslutskoden (och uttryckliga throw).
        $ErrorActionPreference = 'Continue'
        $global:LASTEXITCODE = 0
        & $body
        if ($LASTEXITCODE -and $LASTEXITCODE -ne 0) { throw "avslutskod $LASTEXITCODE" }
        $results[$name] = 'OK'
    } catch {
        $results[$name] = "FEL: $_"
        Write-Host "FEL: $_" -ForegroundColor Red
    }
}

function Wait-Port($port, $seconds) {
    $deadline = (Get-Date).AddSeconds($seconds)
    while ((Get-Date) -lt $deadline) {
        try { $c = New-Object Net.Sockets.TcpClient('127.0.0.1', $port); $c.Close(); return } catch { Start-Sleep 2 }
    }
    throw "port $port svarar inte"
}

function Start-Container($name, [string[]]$runArgs) {
    if (-not (docker ps -q -f "name=^$name$")) {
        # En stoppad container startas om i stället för att återskapas, så att data i den (t.ex. en
        # Rocket-databas som Rockets guide har skapat i SQL Server) finns kvar.
        if (docker ps -aq -f "name=^$name$") {
            docker start $name 2>$null | Out-Null
            if ($LASTEXITCODE -eq 0) { return }
        }
        docker rm -f $name 2>$null | Out-Null
        docker run -d --name $name @runArgs | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "kunde inte starta $name" }
    }
}

Step 'Docker' {
    docker info --format '{{.ServerVersion}}' | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'Docker körs inte' }
    Start-Container 'remotish-mssql' @('-e', 'ACCEPT_EULA=Y', '-e', "MSSQL_SA_PASSWORD=$sqlPassword", '-e', 'MSSQL_PID=Developer', '-p', '14333:1433', 'mcr.microsoft.com/mssql/server:2022-latest')
    Start-Container 'remotish-ssh' @('-e', 'PUID=1000', '-e', 'PGID=1000', '-e', 'USER_NAME=remotish', '-e', "USER_PASSWORD=$sshPassword", '-e', 'PASSWORD_ACCESS=true', '-p', '22222:2222', 'lscr.io/linuxserver/openssh-server:latest')
    Start-Container 'remotish-vnc' @('-e', "VNC_PW=$vncPassword", '-p', '25901:5901', 'accetto/ubuntu-vnc-xfce-g3:latest')
    Start-Container 'remotish-rdp' @('-p', '23389:3389', 'scottyhardy/docker-remote-desktop:latest')
    # RDP med NLA (CredSSP/NTLM): egen avbildning från tests\docker\nla-rdp.
    docker build -q -t remotish-nla-rdp (Join-Path $root 'tests\docker\nla-rdp') | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'kunde inte bygga NLA-testservern' }
    Start-Container 'remotish-nla' @('-p', '23390:3389', 'remotish-nla-rdp')
    # RDP med storleksbyte under sessionen (Display Control): xrdp 0.10 + xorgxrdp från tests\docker\xrdp10.
    docker build -q -t remotish-xrdp10 (Join-Path $root 'tests\docker\xrdp10') | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'kunde inte bygga xrdp 0.10-testservern' }
    Start-Container 'remotish-xrdp10' @('-p', '23391:3389', 'remotish-xrdp10')
    # Active Directory: Samba 4 domänkontrollant (REMOTISH.TEST) från crates\remotish-sync\tests\docker.
    docker build -q -t remotish-samba-ad (Join-Path $root 'crates\remotish-sync\tests\docker') | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'kunde inte bygga AD-testservern' }
    Start-Container 'remotish-ad' @('--hostname', 'dc1', '--privileged', '-p', '10389:389', '-p', '10636:636', 'remotish-samba-ad')
    # Domän för kompatibilitetstestet av AD-synk (rocket_ad_sync_sql): Rocket ansluter till domänen ur DN:et på port 389,
    # så en .localhost-domän (loopback utan hosts-fil) på 127.0.0.1:389, med ett SID som är giltig UTF-8.
    Start-Container 'remotish-ad-rocket' @('--hostname', 'dc1', '--privileged', '-e', 'REALM=ROCKETAD.LOCALHOST', '-e', 'DOMAIN=ROCKETAD', '-e', 'DOMAIN_SID=S-1-5-21-3066275011-1387037410-1953066341', '-p', '127.0.0.1:389:389', '-p', '127.0.0.1:636:636', 'remotish-samba-ad')
    # ZMODEM: riktig lrzsz (tests\docker\lrzsz); TFTP-klient: busybox.
    docker build -q -t remotish-lrzsz (Join-Path $root 'tests\docker\lrzsz') | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'kunde inte bygga lrzsz-containern' }
    Start-Container 'remotish-lrzsz' @('remotish-lrzsz')
    docker pull -q busybox:latest | Out-Null
    # Keyboard-interactive med engångskod (PAM/pam_oath) och Telnet/TLS (telnetd bakom socat med
    # självsignerat certifikat) från tests\docker\securecrt.
    docker build -q -t remotish-otp-tls (Join-Path $root 'tests\docker\securecrt') | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'kunde inte bygga testservern för engångskod och Telnet/TLS' }
    Start-Container 'remotish-otp-tls' @('-p', '22223:2222', '-p', '29992:992', 'remotish-otp-tls')
    # X.509-inloggning (RFC 6187): PKIX-SSH byggd från källkod (tests\docker\pkixssh).
    docker build -q -t remotish-pkixssh (Join-Path $root 'tests\docker\pkixssh') | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'kunde inte bygga PKIX-SSH-testservern' }
    Start-Container 'remotish-pkixssh' @('-p', '22224:2222', 'remotish-pkixssh')
    # SSH1 (protokoll 1.5): OpenSSH 6.7p1 i Debian 8 (tests\docker\ssh1).
    docker build -q -t remotish-ssh1 (Join-Path $root 'tests\docker\ssh1') | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'kunde inte bygga SSH1-testservern' }
    Start-Container 'remotish-ssh1' @('-p', '22225:2222', 'remotish-ssh1')
    # GSSAPI/Kerberos (gssapi-with-mic): OpenSSH med keytab från Samba-KDC:n i remotish-ad-rocket
    # (tests\docker\gssapi). Värdnamnet sshkrb.localhost löser Windows till 127.0.0.1 utan hosts-fil.
    docker build -q -t remotish-gssapi (Join-Path $root 'tests\docker\gssapi') | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'kunde inte bygga GSSAPI-testservern' }
    Start-Container 'remotish-gssapi' @('--hostname', 'sshkrb.localhost', '-p', '127.0.0.1:22226:2222', '-p', '127.0.0.1:20088:88', 'remotish-gssapi')
    Wait-Port 22222 60
    Start-Sleep 3
    # Testservern behöver tillåta portforward (av som standard i avbildningen).
    $forwarding = docker exec remotish-ssh grep '^AllowTcpForwarding' /config/sshd/sshd_config
    if ($forwarding -ne 'AllowTcpForwarding yes') {
        docker exec remotish-ssh sed -i 's/^AllowTcpForwarding no/AllowTcpForwarding yes/' /config/sshd/sshd_config
        docker restart remotish-ssh | Out-Null
    }
    # X11-vidarebefordran kräver xauth och X11Forwarding på servern.
    $x11 = docker exec remotish-ssh grep '^X11Forwarding' /config/sshd/sshd_config
    if ($x11 -ne 'X11Forwarding yes') {
        docker exec remotish-ssh apk add --no-cache xauth | Out-Null
        docker exec remotish-ssh sed -i 's/^X11Forwarding no/X11Forwarding yes/' /config/sshd/sshd_config
        docker restart remotish-ssh | Out-Null
        Wait-Port 22222 60
    }
    foreach ($port in 14333, 22222, 22223, 22224, 22225, 22226, 29992, 25901, 23389, 23390, 23391, 10389, 389) { Wait-Port $port 180 }
    Start-Sleep 5
    # Kerberos-konton, SPN och keytab i Samba samt KDC-adressen i GSSAPI-containern.
    & (Join-Path $root 'tests\docker\gssapi\provision.ps1')
}

Step 'Rocket-schema (kompatibilitet)' {
    # Rockets schema och procedurer från den lokala installationen (checkas inte in).
    & (Join-Path $PSScriptRoot 'extract-rocket-schema.ps1')
}

$env:REMOTISH_TEST_MSSQL = "127.0.0.1,14333,sa,$sqlPassword"
$env:REMOTISH_TEST_SSH = "127.0.0.1,22222,remotish,$sshPassword"
$env:REMOTISH_TEST_VNC = "127.0.0.1,25901,$vncPassword"
$env:REMOTISH_TEST_RDP = '127.0.0.1,23389,ubuntu,ubuntu'
$env:REMOTISH_TEST_RDP_NLA = '127.0.0.1,23390,remotish,Remotish!Nla1'
$env:REMOTISH_TEST_RDP_RESIZE = '127.0.0.1,23391,remotish,Remotish!Xrdp10'
$env:REMOTISH_TEST_AD = 'ldap://127.0.0.1:10389,Administrator@remotish.test,Remotish!Test2026,DC=remotish,DC=test'
$env:REMOTISH_TEST_LDAPS = 'ldaps://127.0.0.1:10636'
$env:REMOTISH_TEST_ROCKET_AD = 'remotish-ad-rocket,Administrator,Remotish!Test2026,DC=rocketad,DC=localhost'
$env:REMOTISH_TEST_ZMODEM_CONTAINER = 'remotish-lrzsz'
$env:REMOTISH_TEST_TFTP = '1'
$env:REMOTISH_TEST_SSH_OTP = '127.0.0.1,22223,otp,Remotish!Otp2026,3132333435363738393031323334353637383930,remotish-otp-tls'
$env:REMOTISH_TEST_TELNET_TLS = '127.0.0.1,29992,remotish,Remotish!Tls2026'
$env:REMOTISH_TEST_PKIXSSH = '127.0.0.1,22224,x509user,remotish-pkixssh'
$env:REMOTISH_TEST_SSH1 = '127.0.0.1,22225,ssh1,Remotish!Ssh1,remotish-ssh1'
# värd,port,användare,Kerberos-principal,lösenord,KDC,container (tests\docker\gssapi, KDC:n vidarebefordrad från remotish-ad-rocket).
$env:REMOTISH_TEST_GSSAPI = 'sshkrb.localhost,22226,krbuser,krbuser@ROCKETAD.LOCALHOST,Remotish!Krb2026,127.0.0.1:20088,remotish-gssapi'
# PKCS #11 (leverantörs-DLL): SoftHSM2 för Windows (portabel, signerad av Disig) i target\softhsm2.
$softhsm = Join-Path $root 'target\softhsm2\lib\softhsm2-x64.dll'
if (-not (Test-Path $softhsm)) {
    $zip = Join-Path $env:TEMP 'SoftHSM2-2.5.0-portable.zip'
    Invoke-WebRequest -UseBasicParsing -Uri 'https://github.com/disig/SoftHSM2-for-Windows/releases/download/v2.5.0/SoftHSM2-2.5.0-portable.zip' -OutFile $zip
    $tmp = Join-Path $env:TEMP 'softhsm2-portable'
    Expand-Archive -Force $zip $tmp
    New-Item -ItemType Directory -Force (Join-Path $root 'target\softhsm2') | Out-Null
    Copy-Item -Recurse -Force (Join-Path $tmp 'SoftHSM2\*') (Join-Path $root 'target\softhsm2')
}
if ((Get-AuthenticodeSignature $softhsm).Status -ne 'Valid') { throw 'SoftHSM2-biblioteket har ingen giltig signatur' }
$env:REMOTISH_TEST_PKCS11 = $softhsm
if ([System.IO.Ports.SerialPort]::GetPortNames() -contains $SerialPort) { $env:REMOTISH_TEST_SERIAL = $SerialPort }
if ($RocketPassword -and (Test-Path $RocketFile)) { $env:REMOTISH_TEST_ROCKET_FILE = "$RocketFile|$RocketPassword" }
# Databasmiljö skapad i Rocket (rocket_client_sql och rocket_permissions_sql hoppas över utan den).
if ($RocketSqlEnv) {
    $env:REMOTISH_ROCKET_SQL_ENV = $RocketSqlEnv
    $env:REMOTISH_ROCKET_SQL_DB = $RocketSqlDb
    if ($RocketSqlPrivatePassword) { $env:REMOTISH_ROCKET_SQL_PRIVATE_PASSWORD = $RocketSqlPrivatePassword }
}
$env:REMOTISH_REQUIRE_INTEGRATION = '1'

Step 'RDP-hjälpprocess (bygge, tester, Clippy)' {
    Push-Location (Join-Path $root 'tools\remotish-rdp')
    try {
        cargo build --release --quiet
        if ($LASTEXITCODE -ne 0) { throw 'bygget misslyckades' }
        cargo test --release --quiet 2>&1 | Tee-Object -Variable out | Out-Null
        $out | Select-String -Pattern 'test result|FAILED|panicked' | ForEach-Object { Write-Host $_ }
        if ($LASTEXITCODE -ne 0) { throw 'tester misslyckades' }
        cargo clippy --all-targets --quiet -- -D warnings
    } finally { Pop-Location }
}

Step 'Rocket-verifierare (kompatibilitet)' {
    # Bygger tools\rocket-verify, som kör Rockets RD-PSAPI från installationen i tvåvägstesterna.
    dotnet build (Join-Path $root 'tools\rocket-verify') -c Release -nologo -v q
}

Step 'Tester (enhet + integration)' {
    if (-not $env:REMOTISH_TEST_SERIAL) { Write-Host "Ingen $SerialPort – seriell porttest körs inte" -ForegroundColor Yellow }
    if (-not $env:REMOTISH_TEST_ROCKET_FILE) { throw 'Rocket-filmiljö saknas: ange -RocketPassword (och vid behov -RocketFile)' }
    if (-not $env:REMOTISH_ROCKET_SQL_ENV) { Write-Host 'Ingen Rocket-databasmiljö (-RocketSqlEnv) – rocket_client_sql och rocket_permissions_sql hoppas över' -ForegroundColor Yellow }
    if (-not $env:REMOTISH_TEST_SERIAL) { $env:REMOTISH_REQUIRE_SERIAL_SKIP = '1' }
    cargo test --workspace --quiet 2>&1 | Tee-Object -Variable out | Out-Null
    $code = $LASTEXITCODE
    $out | Select-String -Pattern 'test result|FAILED|panicked' | ForEach-Object { Write-Host $_ }
    $global:LASTEXITCODE = $code
}

Step 'Clippy' { cargo clippy --workspace --all-targets --quiet -- -D warnings }

# Det tidigare egui-gränssnittets rökprov (remotish-app) körs inte längre: appen är ersatt av
# remotish-desktop, vars helhetstester nedan täcker allt rökprovet kontrollerade. remotish-app byggs och
# testas fortfarande i stegen ovan.

Step 'Nya gränssnittet (Tauri): bygge och helhetstester' {
    # Webbgränssnittet byggs och bäddas in i appen; testerna startar den riktiga appen och styr
    # webbvyn via CDP (WebView2 med fjärrfelsökning) – utan att röra skrivbordets mus.
    $desktop = Join-Path $root 'crates\remotish-desktop'
    $ui = Join-Path $desktop 'ui'
    if (-not (Test-Path (Join-Path $ui 'node_modules'))) { npm --prefix $ui ci --no-fund --no-audit; if ($LASTEXITCODE -ne 0) { throw 'npm ci misslyckades' } }
    npm --prefix $ui run check
    if ($LASTEXITCODE -ne 0) { throw 'typkontrollen av gränssnittet misslyckades' }
    npm --prefix $ui run build
    if ($LASTEXITCODE -ne 0) { throw 'gränssnittet byggdes inte' }
    cargo build --release -p remotish-desktop --quiet
    if ($LASTEXITCODE -ne 0) { throw 'appen byggdes inte' }
    $tests = Get-ChildItem (Join-Path $desktop 'e2e') -Filter '*.test.mjs' | ForEach-Object { $_.FullName }
    node --test --test-concurrency=1 @tests 2>&1 | Tee-Object -Variable out | Out-Null
    $code = $LASTEXITCODE
    $out | Select-String -Pattern '^(not )?ok |^# (tests|pass|fail|skipped)|^\s+error:|tidsgräns|skärmbild:' | ForEach-Object { Write-Host $_ }
    $global:LASTEXITCODE = $code
}

Write-Host "`n(Testcontainrarna lämnas igång; ta bort med: docker rm -f remotish-mssql remotish-ssh remotish-vnc remotish-rdp remotish-nla remotish-xrdp10 remotish-ad remotish-ad-rocket remotish-lrzsz remotish-otp-tls remotish-pkixssh remotish-ssh1 remotish-gssapi)" -ForegroundColor DarkGray

Write-Host "`n=== Resultat ===" -ForegroundColor Cyan
$failed = 0
foreach ($k in $results.Keys) {
    $color = if ($results[$k] -eq 'OK') { 'Green' } else { $failed++; 'Red' }
    Write-Host ("{0,-42} {1}" -f $k, $results[$k]) -ForegroundColor $color
}
exit $failed
