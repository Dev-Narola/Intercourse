# Intercourse

Connect all your own devices — Windows, Linux and Android — into one personal workspace over your local network:

- **Clipboard** — copy on one device, paste on another (latest text only)
- **One mouse & keyboard** — move your PC's cursor onto your laptop and phone
- **Sound** — PC audio plays in your earbuds, on whichever device they're connected to
- **Phone camera & mic** — use your phone as the webcam and microphone for your PCs
- **Files** — send any file to any device
- **Screen share** — view any device's screen from another

No root, no cloud, no accounts. Everything stays on your network, encrypted, between devices you paired yourself. Built to use very little memory.

> **Status:** early development. Working today on Windows (command line): discovery, pairing with a 6-digit code, an encrypted always-on link between paired devices, clipboard sync and file sharing. See [docs/](docs/README.md) for the PRD, architecture, UI/UX design and a one-page user guide.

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
cargo run -p intercourse-core          # starts the background core (Windows asks once to allow it on your network)
```

## Try it (two Windows PCs on the same Wi-Fi)

On each PC, start the core, then in a second terminal:

```powershell
intercourse-core discover              # lists devices it can see
intercourse-core pair <name or IP>     # on one PC; compare the 6-digit code
intercourse-core accept                # on the other PC, if the codes match
intercourse-core devices               # both now show "online"
```

Copy text on one PC and paste on the other. To send files or folders:

```powershell
intercourse-core send <device> C:\path\to\photo.jpg C:\path\to\folder
```

They land in `Downloads\Intercourse` on the other PC.

Other commands: `status`, `watch`, `clipboard on|off`, `accept-files`, `unpair <device>`, `rename <name>`, `help`.
