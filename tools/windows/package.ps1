# Builds the Windows release and packs it with its installer:
#
#   powershell -ExecutionPolicy Bypass -File tools\windows\package.ps1 [-SkipBuild]
#
# Output: dist\Intercourse-<version>-windows-x64.zip (unpack, run Install.cmd).
# Building from scratch takes a while on a small PC; dev-env.ps1 limits the
# parallel compile jobs to keep memory use down.

param([switch]$SkipBuild)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'dev-env.ps1')
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$version = ((Select-String -Path (Join-Path $root 'core\Cargo.toml') -Pattern '^version = "(.+)"' | Select-Object -First 1).Matches[0].Groups[1].Value)

if (-not $SkipBuild) {
    Push-Location (Join-Path $root 'core')
    try {
        Write-Host "Building Intercourse $version (release)"
        & cargo build --release -p intercourse-core -p intercourse-viewer
        if ($LASTEXITCODE -ne 0) { throw 'build failed' }
    } finally { Pop-Location }
}

$name = "Intercourse-$version-windows-x64"
$dist = Join-Path $root 'dist'
$stage = Join-Path $dist $name
if (Test-Path $stage) { Remove-Item -Recurse -Force $stage }
New-Item -ItemType Directory -Force $stage | Out-Null

$release = Join-Path $root 'core\target\release'
foreach ($exe in 'intercourse.exe', 'intercourse-core.exe', 'intercourse-viewer.exe', 'intercourse-helper.exe') {
    $path = Join-Path $release $exe
    if (-not (Test-Path $path)) { throw "$exe wasn't built" }
    Copy-Item $path $stage
}
Copy-Item (Join-Path $PSScriptRoot 'installer\*') $stage
Set-Content -Path (Join-Path $stage 'version.txt') -Value $version -Encoding ascii

$zip = Join-Path $dist "$name.zip"
if (Test-Path $zip) { Remove-Item -Force $zip }
Compress-Archive -Path (Join-Path $stage '*') -DestinationPath $zip
$mb = [math]::Round((Get-Item $zip).Length / 1MB, 1)
Write-Host "Package: $zip ($mb MB)"
