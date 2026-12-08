# Intercourse

Connect all your own devices — Windows, Linux and Android — into one personal workspace over your local network:

- **Clipboard** — copy on one device, paste on another (latest text only)
- **One mouse & keyboard** — move your PC's cursor onto your laptop and phone
- **Sound** — PC audio plays in your earbuds, on whichever device they're connected to
- **Phone camera & mic** — use your phone as the webcam and microphone for your PCs
- **Files** — send any file to any device
- **Screen share** — view any device's screen from another

No root, no cloud, no accounts. Everything stays on your network, encrypted, between devices you paired yourself. Built to use very little memory.

> **Status:** early development. Working today on Windows, as a tray app plus a command line: discovery, pairing with a 6-digit code, an encrypted always-on link between paired devices, clipboard sync and file sharing. See [docs/](docs/README.md) for the PRD, architecture, UI/UX design and a one-page user guide.

## Repository layout

| Path | What |
|---|---|
| `core/` | Rust workspace: protocol, networking, pairing, clipboard, files, platform code, desktop background app |
| `app/` | Flutter app (Windows, Linux, Android) — premium iOS/macOS-style UI *(coming)* |
| `tools/` | Developer setup scripts |
| `docs/` | Product and design documents |

## Build (Windows, low-RAM friendly)

```powershell
powershell -ExecutionPolicy Bypass -File tools\windows\install-core-tools.ps1   # once: Git, MinGW, Rust into D:\dev
. .\tools\windows\dev-env.ps1                                                  # every new shell
cd core
cargo test
cargo build --release -p intercourse-core   # makes intercourse.exe (tray app) and intercourse-core.exe (command line)
```

Both programs end up in `core\target\release\`. Windows asks once to allow Intercourse on your network.

## Try it (two Windows PCs on the same Wi-Fi)

On each PC, start `intercourse.exe`. It has no window: its icon sits in the notification area at the right of the taskbar.

1. Click the icon, open **Add a Device** and pick the other PC.
2. Both PCs show the same 6-digit code. If it matches, choose **Pair** on both.
3. Copy text on one PC and paste on the other.
4. To send files, click the icon and choose **Send Files**. They land in `Downloads\Intercourse` on the other PC. Click the notification to open them.

The menu also has **Share Clipboard**, **Open at Login**, **Open Received Files**, and per device **Remove Device**. A log is kept in `%APPDATA%\Intercourse\intercourse.log`.

### Command line

`intercourse-core` controls the running app (or, with `intercourse-core run`, starts the core in a console instead of the tray):

```powershell
intercourse-core discover              # lists devices it can see
intercourse-core pair <name or IP>     # on one PC; compare the 6-digit code
intercourse-core accept                # on the other PC, if the codes match
intercourse-core devices               # both now show "online"
```

To send files or folders:

```powershell
intercourse-core send <device> C:\path\to\photo.jpg C:\path\to\folder
```

Other commands: `status`, `watch`, `clipboard on|off`, `accept-files`, `unpair <device>`, `rename <name>`, `help`.
