# Installs the tools needed to build the Intercourse Rust core on Windows,
# without admin rights and without touching C:.
#
#   powershell -ExecutionPolicy Bypass -File tools\windows\install-core-tools.ps1 [-DevRoot D:\dev]
#
# Installs (each into its own folder under $DevRoot):
#   git\      PortableGit (git-for-windows)
#   mingw64\  WinLibs MinGW-w64 GCC (MSVCRT build, matches Rust's windows-gnu target)
#   rustup\, cargo\  Rust stable, host x86_64-pc-windows-gnu, minimal profile + rustfmt
# Then run tools\windows\dev-env.ps1 in each new shell to put them on PATH.

param([string]$DevRoot = 'D:\dev')

$ErrorActionPreference = 'Stop'
[Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12

$GitUrl     = 'https://github.com/git-for-windows/git/releases/download/v2.56.1.windows.2/PortableGit-2.56.1.2-64-bit.7z.exe'
$MingwUrl   = 'https://github.com/brechtsanders/winlibs_mingw/releases/download/16.2.0posix-23.1.3-14.0.0-msvcrt-r3/winlibs-x86_64-posix-seh-gcc-16.2.0-mingw-w64msvcrt-14.0.0-r3.zip'
$RustupUrl  = 'https://static.rust-lang.org/rustup/dist/x86_64-pc-windows-gnu/rustup-init.exe'

$dl = Join-Path $DevRoot 'downloads'
New-Item -ItemType Directory -Force -Path $dl | Out-Null

function Get-File([string]$url, [string]$name) {
    $dir = Join-Path $dl $name
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    $out = Join-Path $dir ([IO.Path]::GetFileName($url))
    if (-not (Test-Path $out)) {
        Write-Host "Downloading $url"
        & curl.exe -L --fail --retry 3 -o $out $url
        if ($LASTEXITCODE -ne 0) { throw "download failed: $url" }
    }
    return $out
}

# Git
$gitDir = Join-Path $DevRoot 'git'
if (-not (Test-Path (Join-Path $gitDir 'cmd\git.exe'))) {
    $sfx = Get-File $GitUrl 'git'
    Write-Host "Extracting PortableGit to $gitDir"
    & $sfx -y "-o$gitDir" | Out-Null
}

# MinGW-w64 (gcc for crates with C code, e.g. ring)
$mingwDir = Join-Path $DevRoot 'mingw64'
if (-not (Test-Path (Join-Path $mingwDir 'bin\gcc.exe'))) {
    $zip = Get-File $MingwUrl 'mingw'
    Write-Host "Extracting MinGW to $DevRoot"
    & tar.exe -xf $zip -C $DevRoot
    if ($LASTEXITCODE -ne 0) { throw 'mingw extract failed' }
}

# Rust
$env:RUSTUP_HOME = Join-Path $DevRoot 'rustup'
$env:CARGO_HOME  = Join-Path $DevRoot 'cargo'
if (-not (Test-Path (Join-Path $env:CARGO_HOME 'bin\cargo.exe'))) {
    $init = Get-File $RustupUrl 'rustup'
    Write-Host 'Installing Rust (stable, windows-gnu, minimal)'
    & $init -y --default-host x86_64-pc-windows-gnu --default-toolchain stable --profile minimal --no-modify-path
    if ($LASTEXITCODE -ne 0) { throw 'rustup-init failed' }
}
& (Join-Path $env:CARGO_HOME 'bin\rustup.exe') component add rustfmt clippy

Write-Host 'Done.'
& (Join-Path $gitDir 'cmd\git.exe') --version
& (Join-Path $mingwDir 'bin\gcc.exe') --version | Select-Object -First 1
& (Join-Path $env:CARGO_HOME 'bin\cargo.exe') --version
