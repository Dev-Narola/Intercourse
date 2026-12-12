# Installs Intercourse for this Windows user.
#
#   Double-click Install.cmd, or:
#   powershell -ExecutionPolicy Bypass -File install.ps1 [-NoStart] [-NoLogin] [-NoAdmin]
#
# Copies the programs to %LOCALAPPDATA%\Programs\Intercourse, adds Intercourse
# to the Start menu and to Settings > Apps (where it can be uninstalled), opens
# it at login and starts it. Settings and pairings in %APPDATA%\Intercourse
# are kept across updates.
#
# Windows asks once for an administrator's OK (admin.ps1): so Intercourse works
# over an Ethernet cable between PCs, and a PC on the other end of the cable
# can type on this one's lock screen. Saying no installs everything else.

param(
    [switch]$NoStart,   # don't start it now
    [switch]$NoLogin,   # don't open it at login
    [switch]$NoAdmin    # skip the administrator part
)

$ErrorActionPreference = 'Stop'
$src = $PSScriptRoot
$dest = Join-Path $env:LOCALAPPDATA 'Programs\Intercourse'
$exe = Join-Path $dest 'intercourse.exe'
$files = 'intercourse.exe', 'intercourse-core.exe', 'intercourse-viewer.exe', 'intercourse-helper.exe', 'admin.ps1', 'uninstall.ps1', 'version.txt'

foreach ($f in $files) {
    if (-not (Test-Path (Join-Path $src $f))) { throw "$f is missing next to install.ps1. Unpack the whole zip first." }
}
$version = (Get-Content (Join-Path $src 'version.txt') -TotalCount 1).Trim()
Write-Host "Installing Intercourse $version"

# A running copy holds its files (and its network port): close it first.
$running = Get-Process -Name 'intercourse', 'intercourse-viewer' -ErrorAction SilentlyContinue
if ($running) {
    Write-Host 'Closing the running Intercourse'
    $running | Stop-Process -Force
    $running | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue
}

New-Item -ItemType Directory -Force $dest | Out-Null
# A program that just closed can stay locked for a moment (antivirus scans).
foreach ($f in $files) {
    for ($try = 1; ; $try++) {
        try { Copy-Item -Force (Join-Path $src $f) $dest -ErrorAction Stop; break }
        catch { if ($try -ge 20) { throw }; Start-Sleep -Milliseconds 500 }
    }
}

# Start menu
$shortcut = Join-Path ([Environment]::GetFolderPath('Programs')) 'Intercourse.lnk'
$shell = New-Object -ComObject WScript.Shell
$link = $shell.CreateShortcut($shortcut)
$link.TargetPath = $exe
$link.WorkingDirectory = $dest
$link.Description = 'Clipboard, mouse, sound, camera, files and screens across your devices'
$link.Save()

# Settings > Apps
$size = [int]((Get-ChildItem $dest -File | Measure-Object Length -Sum).Sum / 1KB)
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Intercourse'
New-Item -Force $key | Out-Null
$uninstall = "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$dest\uninstall.ps1`""
$values = @{
    DisplayName     = 'Intercourse'
    DisplayVersion  = $version
    Publisher       = 'Intercourse'
    DisplayIcon     = $exe
    InstallLocation = $dest
    UninstallString = $uninstall
    QuietUninstallString = "$uninstall -Quiet"
}
foreach ($name in $values.Keys) { Set-ItemProperty $key -Name $name -Value $values[$name] }
foreach ($name in 'NoModify', 'NoRepair') { New-ItemProperty $key -Name $name -Value 1 -PropertyType DWord -Force | Out-Null }
New-ItemProperty $key -Name EstimatedSize -Value $size -PropertyType DWord -Force | Out-Null

# Open at login (the same entry as the tray menu's "Open at Login")
$run = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
if ($NoLogin) {
    Remove-ItemProperty $run -Name 'Intercourse' -ErrorAction SilentlyContinue
} else {
    Set-ItemProperty $run -Name 'Intercourse' -Value "`"$exe`""
}

# The administrator part: Windows asks for an OK.
$adminOk = $false
if (-not $NoAdmin) {
    Write-Host 'Windows will ask for an administrator OK, for an Ethernet cable between PCs and typing on the lock screen over it: choose Yes.'
    $argList = '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', "`"$dest\admin.ps1`"", '-Dir', "`"$dest`""
    try {
        $p = Start-Process powershell.exe -Verb RunAs -Wait -PassThru -WindowStyle Hidden -ArgumentList $argList
        $adminOk = $p.ExitCode -eq 0
        if (-not $adminOk) { Write-Warning "The administrator part failed (code $($p.ExitCode))." }
    } catch {
        Write-Warning 'Skipped the administrator part: an Ethernet cable between PCs may not work, nor its lock screen. Run Install.cmd again to add it.'
    }
}

Write-Host "Installed in $dest"
if (-not $NoStart) {
    Start-Process -FilePath $exe -WorkingDirectory $dest
    Write-Host 'Intercourse is running: its icon is in the notification area at the right of the taskbar.'
    if (-not $adminOk) {
        Write-Host 'Windows asks once to allow it on your network: allow it on private networks.'
    }
}
