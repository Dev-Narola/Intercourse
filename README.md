# Intercourse

Connect all your own devices — Windows, Linux and Android — into one personal workspace over your local network:

- **Clipboard** — copy on one device, paste on another (latest text only)
- **One mouse & keyboard** — move your PC's cursor onto your laptop and phone
- **Sound** — PC audio plays in your earbuds, on whichever device they're connected to
- **Phone camera & mic** — use your phone as the camera and microphone for your PCs
- **Files** — send any file to any device
- **Screen share** — view any device's screen from another

No root, no cloud, no accounts. Everything stays on your network, encrypted, between devices you paired yourself. Built to use very little memory.

> **Status:** all six features are built for **Windows** (a tray app) and **Android** (a Flutter app with background services). Linux comes next. The Android app hasn't been built into an APK on the development PC yet: that needs Google's Android SDK licenses accepted once (see below). The phone camera can't yet appear as a webcam inside other apps. See [docs/](docs/README.md) for the PRD, architecture, UI/UX design and the [one-page user guide](docs/USER_TLDR.md).

## Install (Windows)

1. Build the package (below) or take `Intercourse-<version>-windows-x64.zip`.
2. Unpack it and double-click **Install.cmd**. No administrator rights needed. It installs for your Windows user, adds Intercourse to the Start menu and to *Settings → Apps* (to uninstall), opens it at login and starts it.
3. When Windows asks, allow Intercourse on private networks.

Intercourse has no window: its icon sits in the notification area at the right of the taskbar. Click it to add a device, then follow the [user guide](docs/USER_TLDR.md).

## Repository layout

| Path | What |
|---|---|
| `core/` | Rust workspace: protocol, networking, pairing, clipboard, files, sound, input, video, platform code |
| `core/bins/intercourse-core` | `intercourse.exe` (the tray app) and `intercourse-core.exe` (command line) |
| `core/bins/intercourse-viewer` | `intercourse-viewer.exe`: camera and screen windows, and the screen sharer |
| `core/crates/ic-platform-android` | The core as a library for the Android app (JNI) |
| `app/` | Flutter app for Android (iOS-style UI) with Kotlin services: camera, screen, accessibility |
| `tools/windows/` | Developer setup, build and packaging scripts; `installer/` is what goes in the zip |
| `docs/` | Product and design documents |

## Build (Windows, low-RAM friendly)

```powershell
powershell -ExecutionPolicy Bypass -File tools\windows\install-core-tools.ps1   # once: Git, MinGW, Rust into D:\dev
. .\tools\windows\dev-env.ps1                                                  # every new shell
cd core
cargo test
cargo build --release -p intercourse-core -p intercourse-viewer
```

The programs end up in `core\target\release\`; keep `intercourse-viewer.exe` next to `intercourse.exe`. To make the installable zip in `dist\`:

```powershell
powershell -ExecutionPolicy Bypass -File tools\windows\package.ps1
```

## Build (Android)

Once, in a terminal: this installs the JDK, Android SDK, NDK and Flutter into `D:\dev`. On its first run it shows Google's Android SDK licenses for you to read and accept (type `y`); nothing is accepted for you.

```powershell
powershell -ExecutionPolicy Bypass -File tools\windows\install-android-tools.ps1
```

Then build the APK (`app\build\app\outputs\flutter-apk\app-release.apk`):

```powershell
powershell -ExecutionPolicy Bypass -File tools\windows\build-android.ps1
```

## Command line

`intercourse-core` controls the running app (or, with `intercourse-core run`, starts the core in a console instead of the tray):

```powershell
intercourse-core discover              # lists devices it can see
intercourse-core pair <name or IP>     # on one PC; compare the 6-digit code
intercourse-core accept                # on the other PC, if the codes match
intercourse-core devices               # both now show "online"
intercourse-core send <device> C:\path\to\photo.jpg C:\path\to\folder
```

Run `intercourse-core help` for the rest. A log is kept in `%APPDATA%\Intercourse\intercourse.log`.
