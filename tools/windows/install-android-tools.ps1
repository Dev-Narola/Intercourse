# Installs what the Android app needs, without admin rights and without touching C:.
#
#   powershell -ExecutionPolicy Bypass -File tools\windows\install-android-tools.ps1 [-DevRoot D:\dev]
#
# Installs (each into its own folder under $DevRoot):
#   jdk\          Eclipse Temurin JDK 21 (Gradle needs 17+)
#   android-sdk\  command-line tools, platform-tools, platform 37, build-tools, NDK
#   flutter\      Flutter SDK (stable)
#   Rust target aarch64-linux-android and cargo-ndk
# Installing the SDK packages accepts the Android SDK licenses.
# Then run tools\windows\dev-env.ps1 in each new shell.

param(
    [string]$DevRoot = 'D:\dev',
    [string]$FlutterVersion = '3.50.2',
    # 19.0: the last Java sdkmanager. Newer cmdline-tools replace it with a
    # native `android.exe` that needs the Visual C++ runtime installed.
    [string]$CmdlineTools = '13114758',
    # What Flutter's Gradle plugin uses (FlutterExtension.kt); the NDK also
    # builds the Rust core.
    [string]$Platform = 'android-36',
    [string]$BuildTools = '36.0.0',
    [string]$Ndk = '28.2.13676358'
)

$ErrorActionPreference = 'Stop'
$dl = Join-Path $DevRoot 'downloads'
New-Item -ItemType Directory -Force -Path $dl | Out-Null

function Get-File([string]$url, [string]$name, [string]$file = '') {
    $dir = Join-Path $dl $name
    New-Item -ItemType Directory -Force -Path $dir | Out-Null
    if (-not $file) { $file = [IO.Path]::GetFileName($url) }
    $out = Join-Path $dir $file
    if (-not (Test-Path $out)) {
        Write-Host "Downloading $url"
        & curl.exe -L --fail --retry 5 --retry-delay 3 -C - -o "$out.part" $url
        if ($LASTEXITCODE -ne 0) { throw "download failed: $url" }
        Move-Item "$out.part" $out
    }
    return $out
}

# JDK 21
$jdkRoot = Join-Path $DevRoot 'jdk'
if (-not (Get-ChildItem -Directory $jdkRoot -ErrorAction SilentlyContinue)) {
    $zip = Get-File 'https://api.adoptium.net/v3/binary/latest/21/ga/windows/x64/jdk/hotspot/normal/eclipse' 'jdk' 'temurin-21-jdk.zip'
    New-Item -ItemType Directory -Force -Path $jdkRoot | Out-Null
    Write-Host "Extracting JDK to $jdkRoot"
    & tar.exe -xf $zip -C $jdkRoot
    if ($LASTEXITCODE -ne 0) { throw 'jdk extract failed' }
}
$env:JAVA_HOME = (Get-ChildItem -Directory $jdkRoot | Select-Object -First 1).FullName

# Android command-line tools -> android-sdk\cmdline-tools\latest
$sdk = Join-Path $DevRoot 'android-sdk'
$sdkmanager = Join-Path $sdk 'cmdline-tools\latest\bin\sdkmanager.bat'
if (Test-Path (Join-Path $sdk 'cmdline-tools\latest\bin\android.exe')) {
    Remove-Item (Join-Path $sdk 'cmdline-tools\latest') -Recurse -Force   # the native-CLI version
}
if (-not (Test-Path $sdkmanager)) {
    $zip = Get-File "https://dl.google.com/android/repository/commandlinetools-win-${CmdlineTools}_latest.zip" 'android'
    $tmp = Join-Path $sdk 'cmdline-tools\tmp'
    New-Item -ItemType Directory -Force -Path $tmp | Out-Null
    & tar.exe -xf $zip -C $tmp
    if ($LASTEXITCODE -ne 0) { throw 'cmdline-tools extract failed' }
    Move-Item (Join-Path $tmp 'cmdline-tools') (Join-Path $sdk 'cmdline-tools\latest')
    Remove-Item $tmp -Recurse -Force
}
$env:ANDROID_HOME = $sdk
$env:ANDROID_SDK_ROOT = $sdk

# Flutter
$flutter = Join-Path $DevRoot 'flutter'
if (-not (Test-Path (Join-Path $flutter 'bin\flutter.bat'))) {
    $zip = Get-File "https://storage.googleapis.com/flutter_infra_release/releases/stable/windows/flutter_windows_$FlutterVersion-stable.zip" 'flutter'
    Write-Host "Extracting Flutter to $DevRoot"
    & tar.exe -xf $zip -C $DevRoot
    if ($LASTEXITCODE -ne 0) { throw 'flutter extract failed' }
}

# SDK packages. Google's licenses must be accepted first: you read and answer them.
$pkgs = @('platform-tools', "platforms;$Platform", "build-tools;$BuildTools")
if ($Ndk) { $pkgs += "ndk;$Ndk" }
if (-not (Test-Path (Join-Path $sdk 'licenses\android-sdk-license'))) {
    Write-Host 'Review the Android SDK licenses and answer y to accept them:'
    & $sdkmanager --sdk_root=$sdk --licenses
}
Write-Host "Installing SDK packages: $($pkgs -join ', ')"
& $sdkmanager --sdk_root=$sdk @pkgs
$missing = @("platforms\$Platform", "build-tools\$BuildTools", 'platform-tools') | Where-Object { -not (Test-Path (Join-Path $sdk $_)) }
if ($Ndk -and -not (Test-Path (Join-Path $sdk "ndk\$Ndk"))) { $missing += "ndk\$Ndk" }
if ($LASTEXITCODE -ne 0 -or $missing) { throw "SDK packages not installed ($($missing -join ', ')). Were the licenses accepted?" }

# Rust for Android
$env:RUSTUP_HOME = Join-Path $DevRoot 'rustup'
$env:CARGO_HOME = Join-Path $DevRoot 'cargo'
$cargoBin = Join-Path $env:CARGO_HOME 'bin'
& (Join-Path $cargoBin 'rustup.exe') target add aarch64-linux-android
if (-not (Test-Path (Join-Path $cargoBin 'cargo-ndk.exe'))) {
    & (Join-Path $cargoBin 'cargo.exe') install cargo-ndk --locked -j 2
}

# Flutter: no analytics; point it at our SDK and JDK
$env:PUB_CACHE = Join-Path $DevRoot 'pub-cache'
& (Join-Path $flutter 'bin\flutter.bat') --disable-analytics | Out-Null
& (Join-Path $flutter 'bin\flutter.bat') config --android-sdk $sdk --jdk-dir $env:JAVA_HOME --no-enable-web --no-enable-linux-desktop --no-enable-macos-desktop | Out-Null
Write-Host 'Done. Run tools\windows\dev-env.ps1 in each new shell.'
