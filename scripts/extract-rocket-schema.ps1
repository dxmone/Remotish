# Läser ut Rocket Remote Desktops inbäddade SQL-skript från den lokalt installerade
# CloudAdminDataAccess.dll till target\rocket-scripts (checkas inte in).
# Används för att verifiera Remotish mot Rockets riktiga schema och stored procedures.

param([string]$RocketDir = 'C:\Program Files\Rocket Remote Desktop 2027')

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$out = Join-Path $root 'target\rocket-scripts'
New-Item -ItemType Directory -Force $out | Out-Null

$dll = Join-Path $RocketDir 'CloudAdminDataAccess.dll'
if (-not (Test-Path $dll)) { throw "Rocket Remote Desktop hittades inte: $dll" }
$asm = [Reflection.Assembly]::ReflectionOnlyLoadFrom($dll)
$count = 0
foreach ($name in $asm.GetManifestResourceNames() | Where-Object { $_ -like '*.sql' }) {
    $stream = $asm.GetManifestResourceStream($name)
    $reader = New-Object IO.StreamReader($stream, [Text.Encoding]::UTF8, $true)
    $text = $reader.ReadToEnd()
    $reader.Close()
    $file = $name -replace '^CloudAdminDataAccess\.Scripts\.', ''
    [IO.File]::WriteAllText((Join-Path $out $file), $text, (New-Object Text.UTF8Encoding($false)))
    $count++
}
Write-Host "Extraherade $count skript till $out"
