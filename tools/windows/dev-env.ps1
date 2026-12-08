# Dot-source in each shell before building:  . .\tools\windows\dev-env.ps1
# Puts the tools from install-core-tools.ps1 (and Android/Flutter, once installed) on PATH.
# Tuned for low-RAM machines: few parallel compile jobs.

param([string]$DevRoot = $(if ($env:IC_DEV_ROOT) { $env:IC_DEV_ROOT } else { 'D:\dev' }))

$env:RUSTUP_HOME = Join-Path $DevRoot 'rustup'
$env:CARGO_HOME  = Join-Path $DevRoot 'cargo'

$paths = @(
    (Join-Path $DevRoot 'cargo\bin'),
    (Join-Path $DevRoot 'git\cmd'),
    (Join-Path $DevRoot 'mingw64\bin')
)

# Optional Android / Flutter tools
$jdk = Get-ChildItem -Directory (Join-Path $DevRoot 'jdk') -ErrorAction SilentlyContinue | Select-Object -First 1
if ($jdk) { $env:JAVA_HOME = $jdk.FullName; $paths += (Join-Path $jdk.FullName 'bin') }
$sdk = Join-Path $DevRoot 'android-sdk'
if (Test-Path $sdk) {
    $env:ANDROID_HOME = $sdk
    $env:ANDROID_SDK_ROOT = $sdk
    $paths += (Join-Path $sdk 'cmdline-tools\latest\bin'), (Join-Path $sdk 'platform-tools')
    $ndk = Get-ChildItem -Directory (Join-Path $sdk 'ndk') -ErrorAction SilentlyContinue | Sort-Object Name -Descending | Select-Object -First 1
    if ($ndk) { $env:ANDROID_NDK_HOME = $ndk.FullName }   # for cargo ndk
}
$flutter = Join-Path $DevRoot 'flutter'
if (Test-Path $flutter) { $paths += (Join-Path $flutter 'bin') }
$env:PUB_CACHE = Join-Path $DevRoot 'pub-cache'
$env:GRADLE_USER_HOME = Join-Path $DevRoot 'gradle'

$env:PATH = (($paths | Where-Object { Test-Path $_ }) -join ';') + ';' + $env:PATH

# Low-RAM build settings
$env:CARGO_BUILD_JOBS = '2'
$env:CARGO_INCREMENTAL = '1'
