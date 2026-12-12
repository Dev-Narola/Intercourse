# Removes Intercourse from this Windows user, as installed by install.ps1.
# Also what Settings > Apps > Intercourse > Uninstall runs.
#
#   powershell -ExecutionPolicy Bypass -File uninstall.ps1 [-Purge] [-Quiet]
#
# Settings and pairings (%APPDATA%\Intercourse) stay unless -Purge is given;
# received files (Downloads\Intercourse) always stay.

param(
    [switch]$Purge,  # also forget settings and paired devices
    [switch]$Quiet   # no pause at the end
)

$ErrorActionPreference = 'Stop'
$dest = Join-Path $env:LOCALAPPDATA 'Programs\Intercourse'

$running = Get-Process -Name 'intercourse', 'intercourse-viewer' -ErrorAction SilentlyContinue
if ($running) {
    $running | Stop-Process -Force
    $running | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
}

# The firewall rules and the lock-screen helper need an administrator to go (Windows asks).
$admin = Join-Path $dest 'admin.ps1'
$adminParts = (Get-NetFirewallRule -Group 'Intercourse' -ErrorAction SilentlyContinue) -or (Get-Service 'IntercourseHelper' -ErrorAction SilentlyContinue)
if ((Test-Path $admin) -and $adminParts) {
    try {
        $argList = '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$admin`"", '-Dir', "`"$dest`"", '-Remove'
        Start-Process powershell.exe -Verb RunAs -Wait -WindowStyle Hidden -ArgumentList $argList
    } catch {
        Write-Warning 'The firewall rules and lock-screen helper of Intercourse stay (no administrator OK).'
    }
}

Remove-ItemProperty 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run' -Name 'Intercourse' -ErrorAction SilentlyContinue
Remove-Item -Force (Join-Path ([Environment]::GetFolderPath('Programs')) 'Intercourse.lnk') -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Intercourse' -ErrorAction SilentlyContinue
if ($Purge) {
    Remove-Item -Recurse -Force (Join-Path $env:APPDATA 'Intercourse') -ErrorAction SilentlyContinue
}

# This script runs from the folder it removes: what can't go now goes a moment later.
try {
    Remove-Item -Recurse -Force $dest -ErrorAction Stop
} catch {
    Start-Process -WindowStyle Hidden -FilePath cmd.exe -ArgumentList "/c timeout /t 2 >nul & rmdir /s /q `"$dest`""
}

Write-Host 'Intercourse was removed.'
if (-not $Purge) { Write-Host "Your settings and paired devices are kept in $env:APPDATA\Intercourse." }
if (-not $Quiet) { Start-Sleep -Seconds 2 }
