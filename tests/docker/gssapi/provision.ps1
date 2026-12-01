# Förbereder GSSAPI-testservern (remotish-gssapi) mot Samba-KDC:n i remotish-ad-rocket: Kerberos-
# användaren krbuser och tjänstkontot sshkrb med SPN host/sshkrb.localhost (bara AES, som den inbyggda
# Kerberos-klienten kräver), keytaben kopieras till OpenSSH-containern och KDC:ns nuvarande adress sätts.
# Körs av scripts\verify.ps1 efter att båda containrarna startats; kan köras om (idempotent).
$ErrorActionPreference = 'Stop'
$ad = 'remotish-ad-rocket'
$ssh = 'remotish-gssapi'
$dn = 'CN=Users,DC=rocketad,DC=localhost'
$script = @"
set -e
for u in krbuser sshkrb; do samba-tool user show `$u >/dev/null 2>&1 || samba-tool user create `$u 'Tmp!Krb2026-init' >/dev/null; done
for u in krbuser sshkrb; do printf 'dn: CN=%s,$dn\nchangetype: modify\nreplace: msDS-SupportedEncryptionTypes\nmsDS-SupportedEncryptionTypes: 24\n' `$u | ldbmodify -H /var/lib/samba/private/sam.ldb >/dev/null; samba-tool user setexpiry --noexpiry `$u >/dev/null; done
samba-tool user setpassword krbuser --newpassword='Remotish!Krb2026' >/dev/null
samba-tool user setpassword sshkrb --newpassword='Svc!Krb2026-ssh' >/dev/null
samba-tool spn list sshkrb | grep -q 'host/sshkrb.localhost' || samba-tool spn add host/sshkrb.localhost sshkrb
rm -f /tmp/sshkrb.keytab
samba-tool domain exportkeytab /tmp/sshkrb.keytab --principal=host/sshkrb.localhost >/dev/null 2>&1
"@
docker exec $ad sh -c ($script -replace "`r", '')
if ($LASTEXITCODE -ne 0) { throw 'kunde inte förbereda Kerberos-kontona i Samba' }
$tmp = Join-Path ([IO.Path]::GetTempPath()) 'remotish-sshkrb.keytab'
docker cp "${ad}:/tmp/sshkrb.keytab" $tmp | Out-Null
docker cp $tmp "${ssh}:/etc/krb5.keytab" | Out-Null
Remove-Item $tmp -Force
docker exec $ssh chmod 600 /etc/krb5.keytab
$kdc = docker inspect -f '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}' $ad
docker exec $ssh set-kdc $kdc
if ($LASTEXITCODE -ne 0) { throw 'kunde inte sätta KDC i GSSAPI-containern' }
