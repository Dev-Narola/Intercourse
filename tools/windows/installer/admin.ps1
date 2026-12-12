# The part of installing Intercourse that needs an administrator. install.ps1
# runs it once, elevated (Windows asks); uninstall.ps1 runs it with -Remove.
#
#   powershell -ExecutionPolicy Bypass -File admin.ps1 -Dir <install folder> [-Remove]
#
# Windows Firewall: lets Intercourse in on every kind of network. A bare
# Ethernet cable between two PCs is an "Unidentified network" to Windows,
# which treats it as public; the first-run question ("allow on private
# networks") leaves Intercourse blocked there.

param(
    [Parameter(Mandatory)][string]$Dir,
    [switch]$Remove
)

$ErrorActionPreference = 'Stop'
$programs = 'intercourse.exe', 'intercourse-core.exe' | ForEach-Object { Join-Path $Dir $_ }

# Ours, from an earlier install.
Get-NetFirewallRule -Group 'Intercourse' -ErrorAction SilentlyContinue | Remove-NetFirewallRule
# The ones Windows made when it first asked. Answering "private" also makes
# a rule that blocks public networks, and a block rule beats an allow rule.
foreach ($p in $programs) {
    Get-NetFirewallApplicationFilter -Program $p -ErrorAction SilentlyContinue |
        Get-NetFirewallRule -ErrorAction SilentlyContinue |
        Remove-NetFirewallRule -ErrorAction SilentlyContinue
}
if ($Remove) {
    Write-Host 'Removed the firewall rules for Intercourse.'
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
