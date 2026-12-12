# The part of installing Intercourse that needs an administrator. install.ps1
# runs it once, elevated (Windows asks); uninstall.ps1 runs it with -Remove.
#
#   powershell -ExecutionPolicy Bypass -File admin.ps1 -Dir <install folder> [-Remove]
#
# 1. Windows Firewall: lets Intercourse in on every kind of network. A bare
#    Ethernet cable between two PCs is an "Unidentified network" to Windows,
#    which treats it as public; the first-run question ("allow on private
#    networks") leaves Intercourse blocked there.
# 2. The lock-screen helper: a paired PC on the other end of an Ethernet
#    cable can type on this PC's lock screen. Windows lets only a service do
#    that, so intercourse-helper.exe goes to Program Files (where only an
#    administrator can change it) and runs as the "IntercourseHelper" service.
#    It acts only while the PC is locked, never on administrator prompts.

param(
    [Parameter(Mandatory)][string]$Dir,
    [switch]$Remove
)

$ErrorActionPreference = 'Stop'
$programs = 'intercourse.exe', 'intercourse-core.exe' | ForEach-Object { Join-Path $Dir $_ }
$service = 'IntercourseHelper'
$helperDir = Join-Path $env:ProgramFiles 'Intercourse'
$helper = Join-Path $helperDir 'intercourse-helper.exe'

# ----- firewall ---------------------------------------------------------------

# Ours, from an earlier install.
Get-NetFirewallRule -Group 'Intercourse' -ErrorAction SilentlyContinue | Remove-NetFirewallRule
# The ones Windows made when it first asked. Answering "private" also makes
# a rule that blocks public networks, and a block rule beats an allow rule.
foreach ($p in $programs) {
    Get-NetFirewallApplicationFilter -Program $p -ErrorAction SilentlyContinue |
        Get-NetFirewallRule -ErrorAction SilentlyContinue |
        Remove-NetFirewallRule -ErrorAction SilentlyContinue
}

# ----- lock-screen helper -----------------------------------------------------

# The running one holds its file: stop it (and its agent) first.
if (Get-Service $service -ErrorAction SilentlyContinue) {
    Stop-Service $service -Force -ErrorAction SilentlyContinue
    & sc.exe delete $service | Out-Null
    for ($i = 0; $i -lt 20 -and (Get-Service $service -ErrorAction SilentlyContinue); $i++) { Start-Sleep -Milliseconds 250 }
}
Get-Process 'intercourse-helper' -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue

if ($Remove) {
    Remove-Item -Recurse -Force $helperDir -ErrorAction SilentlyContinue
    Write-Host 'Removed the firewall rules and the lock-screen helper of Intercourse.'
    exit 0
}

foreach ($p in $programs) {
    $name = [IO.Path]::GetFileNameWithoutExtension($p)
    $params = @{
        DisplayName = "Intercourse ($name)"
        Group       = 'Intercourse'
        Description = 'Your paired devices, over Wi-Fi or an Ethernet cable (UDP 47800-47801).'
        Direction   = 'Inbound'
        Program     = $p
        Protocol    = 'UDP'
        Action      = 'Allow'
        Profile     = 'Any'
    }
    New-NetFirewallRule @params | Out-Null
}
Write-Host 'Intercourse is allowed on every network, an Ethernet cable between PCs included.'

# Program Files keeps its administrators-only rights for the new folder.
New-Item -ItemType Directory -Force $helperDir | Out-Null
for ($try = 1; ; $try++) {
    try { Copy-Item -Force (Join-Path $Dir 'intercourse-helper.exe') $helper -ErrorAction Stop; break }
    catch { if ($try -ge 20) { throw }; Start-Sleep -Milliseconds 500 }
}
$params = @{
    Name           = $service
    BinaryPathName = "`"$helper`" service"
    DisplayName    = 'Intercourse lock screen helper'
    Description    = 'Lets your paired PC type on this PC''s lock screen over an Ethernet cable. Only while it''s locked.'
    StartupType    = 'Automatic'
}
New-Service @params | Out-Null
Start-Service $service
Write-Host 'The lock-screen helper is running.'
