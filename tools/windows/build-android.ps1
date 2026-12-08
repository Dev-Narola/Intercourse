# Builds the Android app: the Rust core for 64-bit ARM phones, then the APK.
#
#   powershell -ExecutionPolicy Bypass -File tools\windows\build-android.ps1 [-SkipCore] [-Debug]
#
# Needs tools\windows\install-android-tools.ps1 first. Output:
#   app\build\app\outputs\flutter-apk\app-release.apk (or app-debug.apk)

param([switch]$SkipCore, [switch]$Debug)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'dev-env.ps1')
$root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path

if (-not $SkipCore) {
    if (-not $env:ANDROID_NDK_HOME) { throw 'No Android NDK found. Run tools\windows\install-android-tools.ps1 first.' }
    Push-Location (Join-Path $root 'core')
    try {
        $jni = Join-Path $root 'app\android\app\src\main\jniLibs'
        Write-Host 'Building the core for arm64-v8a'
        & cargo ndk -t arm64-v8a -P 26 -o $jni build --release -p ic-platform-android
        if ($LASTEXITCODE -ne 0) { throw 'core build failed' }
    } finally { Pop-Location }
}

Push-Location (Join-Path $root 'app')
try {
    $mode = if ($Debug) { '--debug' } else { '--release' }
    & flutter build apk $mode --target-platform android-arm64
    if ($LASTEXITCODE -ne 0) { throw 'APK build failed' }
} finally { Pop-Location }

$apk = Join-Path $root ("app\build\app\outputs\flutter-apk\app-{0}.apk" -f $(if ($Debug) { 'debug' } else { 'release' }))
Write-Host "APK: $apk ($([math]::Round((Get-Item $apk).Length / 1MB, 1)) MB)"
