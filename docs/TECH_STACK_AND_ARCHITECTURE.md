# Intercourse — Tech Stack & Architecture

| | |
|---|---|
| **Status** | Draft v0.2 — reference devices added; stack accepted (2026-12-02) |
| **Date** | 2026-12-02 |
| **Reads with** | [PRD](PRD.md) (what and why) · [UI/UX design](UI_UX_DESIGN.md) · [User TL;DR](USER_TLDR.md) |

---

## 1. Context

Requirements are in the [PRD](PRD.md). The ones that shape the architecture most:

- **Platforms:** Windows 10/11, Linux (X11 and Wayland), Android 10+.
- **No root and no Developer Options**, so phones are used normally.
- **Very low idle RAM** (≤ 20 MB desktop, ≤ 50 MB Android).
- **Local only:** same Wi-Fi, phone hotspot, any shared IP network; Bluetooth as a later fallback.
- **Real-time media:** sound, camera and screen with ≤ 150 ms delay.
- **Reference devices:**
  - Windows 10 desktop (i5, **4 GB RAM**, no camera or mic)
  - Windows 11 laptop (i5, 8 GB RAM)
  - OnePlus 9R (OxygenOS, Android 14)

  Windows and Android are built first; Linux follows in M7.

## 2. Design principles

1. **Tiny always-on core, heavy work on demand.** The background process only does discovery, pairing, connections, clipboard, files and mouse/keyboard. Sound, camera and screen run in helper processes that exist only while a stream is active.
2. **Everything is a resource and a route.** Every device offers resources (clipboard, pointer, keyboard, display, speaker, mic, camera, storage). Every feature connects a source to a sink. One model, one permission system, one UI pattern.
3. **One protocol, one encrypted connection per device pair.** All features share it.
4. **Platform code behind traits.** Core logic never asks "am I on Windows?". Each platform implements the same small interfaces.
5. **Fail soft.** A missing permission disables one feature, never the app.
6. **Write logic once.** The Rust core and the Flutter UI are shared by every platform. Only thin adapters differ.

## 3. Tech stack

| Area | Choice | Why | Rejected |
|---|---|---|---|
| Core language | **Rust** (stable) | No garbage collector, C-level memory use, one codebase for Windows, Linux and Android (`.so`) | C++ (slower to write safely), Go (GC, more RAM, awkward on Android), Dart-only (no low-level OS access; Flutter engine always loaded) |
| UI | **Flutter** (stable 3.x, Dart) for Windows, Linux and Android, with an Apple-inspired design system built on the Cupertino widgets; Inter font; Mica/Acrylic window materials via `flutter_acrylic` | One UI codebase; premium iOS/macOS look on every platform ([UI/UX §7](UI_UX_DESIGN.md#7-visual-design)) | Separate native UIs (2–3× UI work), Electron/Tauri (heavier, web stack), Material look (not the owner's preference) |
| Rust ↔ Flutter | **flutter_rust_bridge v2** | Typed async bindings generated from Rust | Hand-written FFI |
| Android platform code | **Kotlin** | Needed for foreground services, AccessibilityService, CameraX, MediaProjection | — |
| Rust ↔ Kotlin | `jni` crate; `.so` built with `cargo-ndk` | Standard, well supported | — |
| Async runtime | `tokio` (worker threads capped at 2) | Mature; small thread count keeps RAM low | async-std |
| Transport | **QUIC** via `quinn` + `rustls` (TLS 1.3) | Reliable streams **and** unreliable datagrams in one encrypted connection; no head-of-line blocking; survives IP changes | TCP+TLS (one lost packet stalls media), WebRTC (large, complex) |
| Discovery | `mdns-sd` (mDNS/DNS-SD) + UDP broadcast beacon | Works on routers and phone hotspots; broadcast covers networks that drop multicast | Cloud rendezvous (against "local only") |
| Identity | Per-device Ed25519 key + self-signed certificate (`rcgen`), pinned after pairing | No CA, no accounts | Passwords |
| Pairing | 6-digit code compared on both screens (commit-then-reveal, like Bluetooth numeric comparison); QR as alternative | Blocks man-in-the-middle with one glance | Typed PIN only |
| Serialization | `serde` + `postcard` | Compact binary, fast, versionable enums | JSON (bigger), protobuf (codegen step) |
| Config & keys | TOML in the OS config folder. Keys: DPAPI (Windows), file mode 0600 (Linux), Android Keystore-wrapped | Simple, secure at rest | Database |
| Logging | `tracing` + rolling file | Structured, local only | — |
| Sound codec | **Opus** (libopus via `opus` crate), 48 kHz, 10 ms frames | Best low-delay quality per bit | AAC, raw PCM |
| Sound I/O | Windows: WASAPI (loopback for capture). Linux: PipeWire (`pipewire` crate). Android: AAudio (`oboe` crate) | Lowest-latency native APIs | `cpal` everywhere (too little control over loopback capture and virtual devices) |
| Video codec | **H.264** in hardware (HEVC optional later) | Hardware encode/decode on practically every device | VP9/AV1 (patchy hardware support) |
| Video encode/decode (desktop) | FFmpeg `libavcodec` (`ffmpeg-next`) with D3D11VA/NVENC/QSV/AMF (Windows), VAAPI/NVENC (Linux) | One API for all GPU vendors | Separate Media Foundation / VAAPI code paths |
| Video encode/decode (Android) | `MediaCodec` (surface input / SurfaceView output) | Hardware, zero-copy | Software codecs |
| Screen capture | Windows Graphics Capture (DXGI Desktop Duplication fallback); Linux: xdg-desktop-portal ScreenCast via `ashpd` + PipeWire on Wayland, XShm via `x11rb` on X11; Android: MediaProjection | Official APIs per platform | — |
| Phone camera | CameraX (Camera2 interop) → encoder Surface | Handles device quirks | Raw Camera2 |
| Virtual webcam | Windows 11: `MFCreateVirtualCamera` + our media source (COM DLL). Windows 10: DirectShow source filter (evaluate MIT-licensed `softcam`). Linux: `v4l2loopback` | Only no-driver option on Win11; DirectShow is what OBS uses on Win10 | Writing a kernel camera driver |
| Virtual mic | Windows: **VB-CABLE** (free, signed, installed once). Linux: PipeWire virtual `Audio/Source` node | Windows only lists mics that come from kernel drivers; avoids paid driver signing | Our own audio driver (needs EV certificate + Microsoft signing) |
| Input capture (PC) | Windows: low-level hooks `WH_MOUSE_LL`/`WH_KEYBOARD_LL` + Raw Input. Linux: XInput2 (X11); InputCapture portal + libei via `reis` (Wayland); evdev grab fallback | Official mechanisms | Kernel drivers |
| Input injection (PC) | Windows: `SendInput`. Linux: libei/RemoteDesktop portal, or `uinput` (`evdev` crate) | Same | — |
| Input injection (phone) | **AccessibilityService**: overlay cursor, `dispatchGesture`, global actions, `InputMethod` API (Android 13+) for typing | Works without root or Developer Options | Shizuku/ADB (needs Wireless debugging; kept as optional future "Power mode") |
| Clipboard | Windows: `AddClipboardFormatListener`. Linux: XFixes (X11), data-control protocol via `wl-clipboard-rs` (KDE/wlroots); GNOME Wayland needs a small Shell extension (P2). Android: `ClipboardManager` + copy detection | Event-driven, no polling | Polling |
| Tray icon | `tray-icon` crate (Windows; AppIndicator on Linux) | Lives in the tiny core process | Flutter tray (would keep Flutter loaded) |
| Desktop video viewer | `winit` + `wgpu` (NV12→RGB shader) inside the media helper | Fast, no copies through Flutter | Flutter `Texture` on desktop |
| Hashing | BLAKE3 | Very fast file integrity checks | SHA-256 (slower) |
| Packaging | Windows: Inno Setup or WiX MSI (firewall rules, autostart, optional VB-CABLE). Linux: `.deb`, `.rpm`, AppImage + systemd user unit + udev rule. Android: signed APK (sideload) | Standard per platform | MSIX (sandbox fights hooks/drivers) |
| Testing | `cargo test`, `proptest`, `cargo-fuzz` (protocol), Flutter widget tests, multi-peer integration harness | See [§15](#15-testing-strategy) | — |

## 4. System overview

Every device runs the same app. Each pair of devices keeps one encrypted QUIC connection (a small full mesh; 10 devices = 45 connections, which is fine).

```mermaid
flowchart LR
    subgraph NET["Shared network: home Wi-Fi, phone hotspot, Ethernet, USB/BT tethering"]
        DESK["Desktop<br/>Windows<br/>(mouse + keyboard)"]
        LAP["Laptop<br/>Windows"]
        LIN["Linux PC"]
        PH1["Phone 1<br/>Android<br/>(camera, mic, earbuds, hotspot)"]
        PH2["Phone 2<br/>Android"]
    end
    DESK <-->|QUIC| LAP
    DESK <-->|QUIC| PH1
    LAP <-->|QUIC| PH1
    DESK <-->|QUIC| LIN
    LIN <-->|QUIC| PH1
    PH1 <-->|QUIC| PH2
```

Inside one device:

```text
┌──────────────────────────── one device ─────────────────────────────┐
│  UI (Flutter) ............ only while the window/app is open        │
│        │ IPC (desktop) / in-process bridge (Android)                │
│  CORE (Rust) ............. always on, ≤ 20 MB                       │
│    identity · discovery · pairing · links · router · permissions    │
│    clipboard · files · mouse/keyboard                               │
│        │ starts/stops                                               │
│  MEDIA HELPERS (Rust) .... only while sound/camera/screen is on     │
│    sound capture/playback · video capture/encode/decode · viewer    │
│        │                                                            │
│  PLATFORM ADAPTERS: Win32/WinRT │ X11/Wayland/PipeWire │ Kotlin     │
└─────────────────────────────────────────────────────────────────────┘
```

## 5. Process model

### Desktop (Windows, Linux)

| Process | Language | Lifetime | Does | Memory |
|---|---|---|---|---|
| `intercourse-core` | Rust | Always (starts at login) | Tray, discovery, pairing, connections, router, clipboard, file transfers, mouse/keyboard capture and injection, local IPC server | ≤ 20 MB idle |
| `intercourse-ui` | Flutter + Rust IPC client | Only while the window is open | All screens | Estimated 80–150 MB while open; 0 when closed |
| `intercourse-media` | Rust | One per active stream; exits when the stream stops | Sound capture/playback, video capture/encode/decode, viewer window, feeding virtual webcam/mic | Sound ≈ 10 MB; video 50–150 MB |
| Virtual camera module | Rust or C++ (COM DLL) | Loaded by Windows/camera apps | Reads frames that `intercourse-media` writes to shared memory | — |

Local IPC: named pipe `\\.\pipe\intercourse-<user>` (Windows) or `$XDG_RUNTIME_DIR/intercourse.sock` (Linux), using the same `postcard` messages as the network protocol.

Mouse/keyboard stay in the core (always needed, cheap, latency-critical). Sound, camera and screen go to helpers so idle RAM stays small and a codec crash can't take down clipboard or mouse sharing.

### Android (one APK, one process)

| Component | Kind | Lifetime | Does |
|---|---|---|---|
| `CoreService` | Foreground service, type `connectedDevice` | Always (boot + app start) | Hosts the Rust core through JNI: discovery, connections, router, clipboard, files |
| `ControlAccessibilityService` | AccessibilityService | While enabled by the user; with `WRITE_SECURE_SETTINGS` (granted once over USB) only while a PC's cursor is on the phone, plus 20 s. Turns itself off when a payment app opens (Google Pay and others refuse to work while it runs) | Overlay cursor, gestures, typing, copy detection |
| `MediaService` | Foreground service, types `camera`, `microphone`, `mediaProjection` | Only while camera/mic/screen is streaming | CameraX, AudioRecord, MediaProjection → MediaCodec → core |
| `MainActivity` | FlutterActivity | Only while open (engine not cached) | UI |
| `ViewerActivity` | Kotlin Activity + SurfaceView | Only while viewing a stream | Hardware-decoded video with lowest latency |
| `ShareTargetActivity` | Transparent Activity | On share | Receives files from the share sheet |
| `ClipReadActivity`, `ClipboardTile` | Transparent Activity, TileService | On copy detection / tap | Reads the clipboard in the foreground and sends it |
| `BootReceiver` | BroadcastReceiver | Boot | Starts `CoreService` |

Android needs: notifications permission (13+), battery "Unrestricted" (on OxygenOS: "Allow background activity" + "Allow auto launch"), **Local network** permission (`ACCESS_LOCAL_NETWORK`, required when targeting Android 17 / API 37), Accessibility enablement (with "Allow restricted settings" for sideloaded apps on 13+), camera and mic when first used.

## 6. Repository layout

```text
Intercourse/
├─ docs/                          # these documents
├─ core/                          # Rust cargo workspace
│  ├─ crates/
│  │  ├─ ic-proto/                # wire messages, framing, versioning
│  │  ├─ ic-net/                  # QUIC links, discovery, (later) Bluetooth link
│  │  ├─ ic-core/                 # identity, pairing, peers, router, permissions, config
│  │  ├─ ic-clipboard/            # clipboard service + backend trait
│  │  ├─ ic-files/                # transfers
│  │  ├─ ic-input/                # layout, edge logic, input routing + traits
│  │  ├─ ic-media/                # Opus, video codec wrappers, jitter buffers, sync
│  │  ├─ ic-platform-windows/     # Win32/WinRT backends
│  │  ├─ ic-platform-linux/       # X11, Wayland, PipeWire backends
│  │  └─ ic-platform-android/     # JNI bridge to Kotlin backends
│  ├─ bins/
│  │  ├─ intercourse-core/        # desktop background process (tray)
│  │  └─ intercourse-media/       # desktop media helper
│  └─ ffi/ic-ffi/                 # flutter_rust_bridge API
├─ app/                           # Flutter project (Windows, Linux, Android)
│  ├─ lib/                        # Dart UI
│  └─ android/app/src/main/kotlin/…   # Android services (Kotlin)
├─ platform/
│  ├─ windows/vcam/               # virtual camera (Win11 MF source, Win10 DirectShow)
│  └─ linux/                      # udev rules, systemd unit, GNOME extension (later)
└─ packaging/                     # Windows installer, deb/rpm/AppImage, APK signing
```

## 7. Core model: resources and routes

```rust
enum ResourceKind { Clipboard, Pointer, Keyboard, Display, Speaker, Microphone, Camera, Storage }

struct Resource { device: DeviceId, kind: ResourceKind, id: ResourceId, caps: Caps }

struct Route {
    id: RouteId,
    source: ResourceRef,
    sink: ResourceRef,
    params: RouteParams,   // e.g. quality, volume
    state: RouteState,     // Requested → Active → Stopped / Failed
}
```

| Feature | Source → sink | Policy |
|---|---|---|
| Clipboard | Clipboard (any) → Clipboard (all allowed) | Broadcast; latest wins; nothing queued |
| Mouse + keyboard | Pointer + Keyboard (PC with physical devices) → Display (device under the cursor) | Exactly one target at a time; switches at edges/hotkeys; never into a locked device |
| Sound | Speaker mix (each source PC) → Speaker (the sound output device) | One sound output device for the whole system; many sources |
| Phone camera | Camera (phone) → Viewer or Virtual camera (PC) | One consumer in v1 |
| Phone mic | Microphone (phone) → Viewer or Virtual mic (PC) | One consumer in v1 |
| Screen share | Display (any) → Viewer (any) | Many viewers; optional control route back |
| Files | Storage → Storage | Per transfer |

The **router** in `ic-core`:
- checks permissions;
- applies each policy;
- starts and stops media helpers;
- remembers "sticky" routes (sound output device, camera route) across reconnects;
- reacts to device state (locked, headphones connected, offline).

## 8. Protocol

- **QUIC**, ALPN `ic/1` (pairing uses `ic-pair/1`), default **UDP 47801** (configurable; actual port advertised in discovery). Discovery beacon on UDP 47800.
- **One connection per device pair.** If both sides dial at once, the connection opened by the lower `DeviceId` wins.
- **Keep-alive:** ping after 10 s idle; peer offline after 30 s silence.

| Channel | QUIC primitive | Carries | Why |
|---|---|---|---|
| Control | Bidirectional stream #0, length-prefixed `postcard` | Hello, capabilities, resources, routes, permissions, clipboard text, device state | Reliable, ordered |
| Input motion | Datagrams (sequence-numbered) | Pointer moves, wheel | Losing one move is fine; never wait for retransmits |
| Input keys/buttons | Dedicated bidirectional stream | Key and button down/up, text | Must never be lost or reordered |
| Sound | Datagrams | Opus frame + sequence + capture timestamp | Lowest delay; Opus hides small losses |
| Video | One unidirectional stream per frame | H.264 access unit + timestamp | A lost packet only delays that frame; stale frames are cancelled |
| Files | One unidirectional stream per file | Header + bytes | Parallel files, independent flow control |

**Initial message set:** `Hello`, `HelloAck`, `Ping`, `DeviceState { locked, screen_on, battery, charging, headphones }`, `ResourcesAnnounce`, `RouteOpen / RouteAccept / RouteReject / RouteClose`, `ClipText { id, text, ts }`, `FileOffer / FileAccept / FileReject / FileDone`, `InputEnter { x, y } / InputLeave / InputMotion / InputButton / InputKey / InputText / InputWheel`, `MediaStart / MediaStop / MediaStats / KeyframeRequest`, `PairRequest / PairCommit / PairReveal / PairConfirm`, `Unpair`.

**Versioning:** `Hello` carries protocol major/minor. A different major version shows "Update needed" on both devices. Unknown message kinds from a newer minor version are ignored.

## 9. Discovery and pairing

### Discovery

- mDNS service `_intercourse._udp.local.` with TXT: `id` (first 16 hex chars of the certificate SHA-256), `n` (device name), `p` (platform), `v` (protocol version), `port`.
- UDP broadcast beacon on port 47800 every 5 s, only while no peers are found or right after a network change.
- Android holds a `MulticastLock` while discovering.
- Manual: add by `ip:port`, or scan a QR code `ic://<ip>:<port>?id=<fingerprint>&t=<one-time-token>`.

### Pairing

```mermaid
sequenceDiagram
    actor U as Owner
    participant A as Device A
    participant B as Device B
    U->>A: Tap "Pair" on B
    A->>B: QUIC (ALPN ic-pair/1), certificates exchanged, not yet trusted
    A->>B: PairCommit = hash(nonceA)
    B->>A: nonceB
    A->>B: PairReveal = nonceA (B checks it matches the commit)
    Note over A,B: code = 6 digits of HKDF(SHA-256(fpA ‖ fpB ‖ nonceA ‖ nonceB))
    A-->>U: Shows 123 456
    B-->>U: Shows 123 456
    U->>A: Confirm (codes match)
    U->>B: Confirm
    A->>B: PairConfirm
    B->>A: PairConfirm
    Note over A,B: Both pin each other's certificate fingerprint.<br/>From now on: ALPN ic/1, mutual TLS, pinned certificates only.
```

A man-in-the-middle would cause different fingerprints, so the codes on the two screens wouldn't match. The commit step stops an attacker from trying many keys to force a matching code.

**Default permissions for a newly paired device** (editable per device):

| Permission | Default |
|---|---|
| Clipboard | On |
| Files: receive | On, auto-accept |
| Control this device (mouse/keyboard) | On |
| Sound: send here / receive from here | On |
| Camera & mic | Ask each time |
| Screen | Ask each time |

## 10. Feature designs

### 10.1 Clipboard (latest text only)

```mermaid
flowchart LR
    W["Platform watcher<br/>(copy event)"] --> F{"Plain text?<br/>≤ 1 MB?<br/>Not sensitive?"}
    F -- no --> X[Ignore]
    F -- yes --> E{"Same hash as<br/>last received?"}
    E -- yes --> X
    E -- no --> S["Send ClipText to online,<br/>allowed peers"]
    S --> R["Peer sets its clipboard,<br/>remembers hash"]
```

| Platform | Detect copy | Write | Sensitive flags skipped |
|---|---|---|---|
| Windows | `AddClipboardFormatListener` (`WM_CLIPBOARDUPDATE`) | `SetClipboardData(CF_UNICODETEXT)` | `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory = 0` |
| Linux X11 | XFixes `SelectionNotify` on `CLIPBOARD` | Own the selection | `x-kde-passwordManagerHint = secret` |
| Linux Wayland | data-control protocol (KDE, wlroots); GNOME: Shell extension (P2) | data-control / extension | same |
| Android | AccessibilityService sees the "Copy" action / selection → `ClipReadActivity` reads the clipboard in the foreground for one frame; fallback: notification button and Quick Settings tile | `ClipboardManager.setPrimaryClip` (allowed in background) | `ClipDescription.EXTRA_IS_SENSITIVE` |

There is no history and no queue. A device that is offline when you copy simply doesn't get that copy ([PRD F1.2](PRD.md#f1--clipboard-latest-text-only)).

### 10.2 Files

1. Sender sends `FileOffer { transfer_id, files: [{ name, size, rel_path }], total }` on the control stream.
2. Receiver auto-accepts (or asks) and replies `FileAccept { resume_offsets }`.
3. One QUIC stream per file. Data is written to `name.part`, hashed with BLAKE3, then renamed when the hash matches.
4. Resume: the receiver keeps `.part` files; the sender restarts from the offset.
5. Names are sanitised: no `..`, no absolute paths, no Windows reserved names.
6. Android saves to `Download/Intercourse/` through MediaStore, so no storage permission is needed.

Entry points: Flutter drag-and-drop and picker; Windows "Send to" shortcut → `intercourse-core --send <paths>` over IPC; Android `ShareTargetActivity`.

### 10.3 One mouse and keyboard

**Layout:** each device's displays are rectangles in one shared coordinate space, arranged in the UI. A phone is one rectangle sized from its real resolution, scaled so motion feels natural.

```mermaid
stateDiagram-v2
    [*] --> Local
    Local --> Remote: cursor hits a shared edge / hotkey<br/>AND target online, allowed, unlocked
    Local --> Local: target locked → toast: Unlock ‹device› first
    Remote --> Local: cursor crosses back / "home" hotkey
    Remote --> Local: target locks, goes offline, or permission revoked
    Remote --> Remote: cursor crosses to another unlocked device
```

**On the PC with the physical mouse (controller):**

| | Windows | Linux X11 | Linux Wayland |
|---|---|---|---|
| Capture while remote | Low-level hooks swallow events; real cursor parked; deltas from Raw Input | `XGrabPointer`/`XGrabKeyboard` + XInput2 raw events | InputCapture portal barriers + libei (GNOME 46+, KDE 6.1+); evdev grab fallback |

**On the target PC:** `SendInput` (Windows; absolute position on entry, relative after), libei or `uinput` (Linux). When an app on the target holds the pointer (hidden and confined to its window, or under a full-screen app: a game turning its view), the target says so (`InputHeld`) and the controlling PC sends relative motion datagrams instead of positions; the side edges lead nowhere until the app lets go, so the view turns without end. The core runs without admin rights, so admin windows can't be controlled on Windows. P1 adds an optional elevated helper (Task Scheduler "run with highest privileges").

**Keyboards follow the pointer:** the device the pointer was last used on (its own mouse moved it, or another device's cursor arrived) tells the PCs (`InputFocus`), and each PC's keyboard then types there while its mouse stays home; a real use of a PC's own mouse (a click, the wheel, a few pixels of movement) brings the pointer, and the typing, back to it.

**Lock detection** (sent as `DeviceState.locked`):

| Platform | Source |
|---|---|
| Windows | `WTSRegisterSessionNotification` (lock/unlock) |
| Linux | systemd-logind `LockedHint` (D-Bus) |
| Android | `KeyguardManager.isKeyguardLocked()`, `PowerManager.isInteractive()`, `ACTION_USER_PRESENT` / `ACTION_SCREEN_OFF` |

**On the phone (AccessibilityService, no root):**

| PC input | Phone action | API |
|---|---|---|
| Move | Cursor drawn on screen | `TYPE_ACCESSIBILITY_OVERLAY` window, updated each frame |
| Left click | Tap | `dispatchGesture` (1-point stroke, ~50 ms) |
| Hold left ≥ 450 ms | Long press | `dispatchGesture` + `continueStroke` |
| Left drag | Drag / swipe | Stroke follows the cursor path via `continueStroke` |
| Wheel | Scroll | Scroll action on the scrollable node under the cursor; short swipe as fallback |
| Right click / Esc | Back | `performGlobalAction(GLOBAL_ACTION_BACK)` |
| Middle click / Win (Super) | Home | `GLOBAL_ACTION_HOME` |
| Alt+Tab | Recents | `GLOBAL_ACTION_RECENTS` |
| Typing | Text into the focused box | Android 13+: `getInputMethod().currentInputConnection.commitText()` (`FLAG_INPUT_METHOD_EDITOR`). Android 10–12: `ACTION_SET_TEXT` on the focused node (P1) |
| Enter, Backspace, arrows, Tab | Same keys | Android 13+: `sendKeyEvent` |
| Ctrl+A/C/X/V | Select all / copy / cut / paste | `performContextMenuAction` (13+) or node actions |

**Keys on the wire:** physical key codes (USB HID usages), so keyboard layout doesn't matter between PCs; the phone also receives the typed characters.

**Default hotkeys** (configurable): `Ctrl+Alt+Shift+Arrow` = move to the neighbour device in that direction; `Ctrl+Alt+Shift+H` = back to the home PC; `Scroll Lock` = lock the cursor to the current device; `Ctrl+Alt+Shift+Esc` = stop all control and sharing.

### 10.4 Sound to the earbuds device

```mermaid
flowchart LR
    subgraph SRC["Source PC"]
        C["Capture<br/>WASAPI loopback / PipeWire monitor"] --> EN["Opus encode<br/>48 kHz stereo, 10 ms, ~128 kbps, FEC"]
    end
    EN -->|QUIC datagrams| JB
    subgraph SNK["Sound output device"]
        JB["Adaptive jitter buffer<br/>target 30 ms (20–80)"] --> MX["Mixer<br/>(several sources)"] --> OUT["WASAPI / PipeWire / AAudio"] --> EAR(["Earbuds"])
    end
```

**Silencing the source PC's own speakers:**
- **Linux:** create a null sink "Intercourse → ‹device›", make it the default, capture its monitor, and restore the default on stop. Clean and reliable.
- **Windows:** capture the default output with loopback, then mute that output. Loopback usually captures before the output volume, but this varies by driver. **M2 starts with a spike to verify it.** Fallback: if VB-CABLE is installed, make it the default output and capture it.

**Sound follows earbuds:** the output device detects a headset (Windows `IMMNotificationClient` + endpoint form factor; Linux PipeWire device/port events; Android `AudioDeviceCallback` for Bluetooth A2DP/LE/wired/USB headsets) and announces `DeviceState.headphones = true`. The router then prompts or switches automatically.

**Clock drift:** the output device resamples by up to ±0.5 % to keep the buffer at its target.

**Delay budget:** capture 10 ms + frame 10 ms + network 2–10 ms + jitter buffer ~30 ms + output 10–20 ms ≈ **60–80 ms**, plus the earbuds' own 100–250 ms.

### 10.5 Phone camera and mic for the PCs

```mermaid
flowchart LR
    subgraph PHONE["Phone (MediaService)"]
        CAM["CameraX"] --> ENC["MediaCodec H.264<br/>720p30 ≈ 4 Mbps / 1080p30 ≈ 8 Mbps<br/>no B-frames, keyframe every 2 s"]
        MIC["AudioRecord 48 kHz<br/>VOICE_COMMUNICATION (echo cancel)"] --> OP["Opus 64–128 kbps"]
    end
    ENC -->|stream per frame| DEC
    OP -->|datagrams| AJ
    subgraph PC["PC (intercourse-media)"]
        DEC["Hardware decode → NV12"] --> VW["Viewer window"]
        DEC --> VC["Virtual webcam<br/>'Intercourse Camera'"]
        AJ["Jitter buffer + A/V sync"] --> SPK["Viewer playback"]
        AJ --> VM["Virtual mic"]
    end
```

**Virtual webcam:** `intercourse-media` writes frames to a shared-memory ring buffer. Build order: Windows 11 first (the laptop, where calls happen), then Windows 10 and Linux (P2, M7). The Windows 10 desktop uses the viewer until then.
- **Windows 11:** `MFCreateVirtualCamera` (session lifetime, current user) registers our media source, which reads the ring buffer. Shows as "Intercourse Camera".
- **Windows 10:** a DirectShow source filter DLL (registered by the installer) reads the same buffer. When no stream is active it shows a "Waiting for phone…" frame. Works in Zoom, Chrome/Meet, Discord and OBS; apps that only use Media Foundation won't see it.
- **Linux:** `v4l2loopback` with `exclusive_caps=1 card_label="Intercourse Camera"` (installed through DKMS; Secure Boot needs key enrolment).

**Virtual mic:**
- **Windows:** play into VB-CABLE's "CABLE Input"; apps pick "CABLE Output" as their mic.
- **Linux:** a PipeWire stream with `media.class = Audio/Source/Virtual`, named "Intercourse Mic".

**A/V sync:** phone capture timestamps travel with every frame; the PC delays the earlier stream so both line up within ±40 ms.

**Phone side:**
- The service is started from the visible app, as Android 14+ requires for camera/mic foreground services, and keeps running with the screen off.
- A notification shows "Camera & mic streaming to ‹PC› · Stop".
- When `PowerManager.getCurrentThermalStatus()` reaches moderate, the stream drops to 720p, then to 15 fps.

### 10.6 Screen share

| Sharing device | Capture | Encode |
|---|---|---|
| Windows | Windows Graphics Capture per monitor (D3D11 texture) | Hardware H.264, zero-copy where possible |
| Linux Wayland | Portal ScreenCast → PipeWire (DMA-BUF) | VAAPI / NVENC |
| Linux X11 | XShm | VAAPI / NVENC |
| Android | MediaProjection → VirtualDisplay → MediaCodec input surface. Consent every session; stops on lock (Android rule) | MediaCodec |

**Viewers:**
- **Desktop:** `intercourse-media` window (`wgpu`).
- **Android:** `ViewerActivity` (SurfaceView + MediaCodec).

**Adaptive quality:** bitrate steps between 2 and 15 Mbps and resolution between 1080p and 720p, based on QUIC RTT and loss stats.

**View + control (P1):** the viewer sends input events back using the same injectors as §10.3.

### 10.7 Networks

- **Network-agnostic:** the app works over any IPv4/IPv6 link where the devices can reach each other: Wi-Fi, phone hotspot, Ethernet, USB/Bluetooth tethering, VPN.
- **Phone hotspot:**
  - Android apps can't turn on tethering, so the owner taps Hotspot once.
  - PCs remember hub networks and, when no shared network with peers exists, join automatically (P1): Windows Native Wi-Fi `WlanConnect`, Linux NetworkManager over D-Bus.
  - Traffic between devices on the hotspot stays local and uses no mobile data.
- **Ethernet cable between PCs:**
  - With no router on the cable, Windows gives each end a link-local address (169.254.x.x); beacons go out on that network too, so the PCs find each other with no Wi-Fi at all.
  - A "cable" is an Ethernet adapter with no gateway (GetAdaptersAddresses); Ethernet to a router isn't one, since the other device may be on that router's Wi-Fi.
  - Each device remembers every address a peer was heard at. Over a cable always wins: while connected some other way, the device with the lower id dials the cable address and the new connection replaces the old one (which lingers 2 s, whole, so nothing in flight is lost and neither side sees the device go offline). A file transfer or a camera/screen stream in progress delays the move; sound is restarted on the new connection.
  - Connections over a cable use 0.8 s keep-alives and a 4 s idle timeout, and a cable whose network disappears closes its connection at once: unplugged, the devices are back on Wi-Fi in a few seconds.
  - Over a cable the sound buffer is 30 ms instead of 60 ms.
  - **Lock screen over the cable:** Windows lets no ordinary app touch the lock screen (a separate secure desktop). `intercourse-helper.exe` is copied to Program Files (administrators-only, so the user can't swap the file a SYSTEM service runs) and runs as the `IntercourseHelper` service, which keeps an agent running as SYSTEM in the console session (`CreateProcessAsUserW` with the service token moved to that session, desktop `winsta0\winlogon`). While the input desktop isn't "Default", the user's Intercourse hands input events to the agent over the named pipe `intercourse-lockscreen-<session>` (one instance, local only, DACL: SYSTEM and the session's user; the client checks the pipe is served from its own session). The agent switches its thread to the input desktop and calls `SendInput`, **only while WTS reports the session locked**, so administrator (UAC) prompts are never touched. The controlling PC may enter a locked PC only over a cable, and the locked PC refuses (`InputRefused`) when it can't (not over the cable, or no helper).
- **Windows firewall:** the installer asks once for an administrator (`admin.ps1`), removes the rules Windows made at the first-run prompt (answering "private" also blocks public networks, and a block beats an allow) and allows `intercourse.exe` and `intercourse-core.exe` on UDP for **every** profile: a bare cable is an "Unidentified network", which Windows treats as public.
- **Android Wi-Fi:**
  - `WifiLock` (`WIFI_MODE_FULL_LOW_LATENCY`) only while mouse, sound or video is active, to stop power-save lag spikes.
  - `MulticastLock` only during discovery.
- **Blocked networks:** if discovery finds nothing but the gateway answers, show "This Wi-Fi blocks devices from talking to each other" with the hotspot and manual-IP options.
- **Bluetooth fallback (P2):**
  - An RFCOMM service implements the same `Link` trait.
  - Encryption is TLS (`rustls`) over the RFCOMM byte stream, with the same pinned certificates.
  - It carries control, input and clipboard only; the router disables media routes on Bluetooth.
  - APIs: Windows WinRT `RfcommServiceProvider`, Linux BlueZ via `bluer`, Android `BluetoothServerSocket`.
  - Bluetooth earbuds share the same radio, so the fallback is kept minimal.

## 11. Security model

| Threat | Mitigation |
|---|---|
| Stranger on the same Wi-Fi tries to connect | Only pinned certificates are accepted; pairing needs confirmation on both devices; pairing requests rate-limited |
| Man-in-the-middle during pairing | Commit-then-reveal 6-digit code compared on both screens |
| Eavesdropping | TLS 1.3 on every link (QUIC; TLS over RFCOMM) |
| A paired device is lost or compromised | Unpair from any device; per-feature permissions; camera/mic/screen default to "ask" |
| Input injection abuse | "Control this device" permission per device; visible cursor overlay; `Ctrl+Alt+Shift+Esc` stops everything |
| Malicious file names / content | Name sanitisation; save only into the download folder; never auto-open or run |
| Keys stolen from disk | DPAPI (Windows), 0600 file (Linux), Android Keystore |
| Silent recording | Tray icon turns red and the Android notification shows while camera/mic/screen is live; OS indicators (Android green dot, Windows camera indicator) also show |

No accounts, no cloud, no telemetry.

## 12. Resource budget

| Process | Idle target | How |
|---|---|---|
| `intercourse-core` | ≤ 20 MB | No UI; tokio capped at 2 workers; event-driven watchers (no polling); no FFmpeg/codec crates linked; bounded buffers; release profile with LTO, `codegen-units = 1`, `panic = "abort"`, stripped |
| Android `CoreService` | ≤ 50 MB PSS | Flutter engine not created until the UI opens and not cached; media components only while streaming |
| `intercourse-ui` | 0 when closed | Separate process on desktop; exits on window close |
| `intercourse-media` | 0 when no stream | Spawned per stream; exits on stop |

The 4 GB Windows 10 desktop is the reference machine for this budget. While open, the UI and each viewer must stay ≤ 150 MB ([PRD NFR-R7](PRD.md#resources-nfr-r)), and the desktop viewer defaults to 720p.

Measured at every milestone: Windows private working set, Linux PSS (`smem`), Android `dumpsys meminfo` PSS.

## 13. Platform support matrix

| Feature | Windows 10 | Windows 11 | Linux | Android |
|---|---|---|---|---|
| Clipboard | ✅ | ✅ | ✅ X11/KDE/wlroots · ⚠️ GNOME Wayland (extension) | ✅ in · ⚠️ out (copy detection + 1-tap) |
| Be controlled | ✅ | ✅ | ✅ X11 · ⚠️ Wayland (GNOME 46+/KDE 6.1+) | ✅ via Accessibility (gestures) |
| Control others | ✅ | ✅ | ✅ X11 · ⚠️ Wayland (same) | — (not required) |
| Send sound | ✅ | ✅ | ✅ | P2 (asks each session) |
| Receive sound | ✅ | ✅ | ✅ | ✅ |
| Phone camera as webcam | ⚠️ DirectShow (most apps) | ✅ | ⚠️ v4l2loopback | — (source) |
| Phone mic as mic | ⚠️ VB-CABLE | ⚠️ VB-CABLE | ✅ | — (source) |
| Share screen | ✅ | ✅ | ✅ X11 · ✅ Wayland (dialog) | ✅ (asks each time) |
| View screen | ✅ | ✅ | ✅ | ✅ |
| Files | ✅ | ✅ | ✅ | ✅ |

## 14. Development environment and build

**Where to develop.** The desktop (where this project folder lives) has 3.9 GB RAM (about 0.7 GB free in normal use) and only 8 GB free on `C:`. Visual Studio Build Tools, Gradle and the Kotlin compiler need more than that.

- **Recommended:** develop on the laptop (8 GB RAM) and use the desktop as a test device.
- **If developing on the desktop:**
  - Put Rust (`RUSTUP_HOME`/`CARGO_HOME`), Flutter, the Android SDK and the Gradle cache on `D:`.
  - Use the command-line Android SDK instead of the Android Studio IDE.
  - Cap Gradle at 1 GB (`org.gradle.jvmargs=-Xmx1g`).
  - Free ~10 GB on `C:` for the parts of Build Tools that must live there.
  - Expect slow builds.

**The desktop currently has only Java and Python.** M0 installs:

- Git
- Rust via `rustup`, with targets `x86_64-pc-windows-msvc`, `aarch64-linux-android`, `armv7-linux-androideabi`, `x86_64-linux-android`
- Visual Studio 2022 Build Tools (C++ workload) and LLVM/Clang (for FFmpeg/bindgen)
- Flutter SDK (stable)
- Android Studio with SDK, NDK and CMake
- `cargo-ndk` and `flutter_rust_bridge_codegen`
- Linux builds (M7): WSL2 (Ubuntu) or a VM until a Linux PC exists. The core is compile-checked for Linux from M1 so it stays portable.

**Android build settings:**
- `minSdk 29`, `targetSdk 37`.
- Request `ACCESS_LOCAL_NETWORK` at first run.
- Release APK signed with a local keystore.

**Windows signing:** optional self-signed code-signing certificate for personal use, to reduce SmartScreen/antivirus friction.

## 15. Testing strategy

| Level | What | Where |
|---|---|---|
| Unit | Router policies, clipboard echo suppression, edge/layout maths, jitter buffer, pairing code derivation | `cargo test` |
| Property / fuzz | Protocol decoder never panics; framing round-trips | `proptest`, `cargo-fuzz` |
| Integration | 3–5 in-process peers on loopback with fake platform backends: pairing, clipboard, files, routes, reconnect | `cargo test` (CI) |
| UI | Widget tests for main screens and states | `flutter test` |
| Device smoke | Per-milestone checklist on real devices (PRD scenarios S1–S10) | Manual |
| Performance | Idle RAM/CPU scripts per platform; latency probes with timestamped loopback | Scripts per milestone |

## 16. Key decisions

| # | Decision | Reason | Status |
|---|---|---|---|
| ADR-1 | Rust core + Flutter UI | Shared logic and UI; Flutter never in the always-on path | Accepted (2026-12-02) |
| ADR-2 | QUIC (`quinn`), one connection per device pair | Streams + datagrams + TLS in one; survives IP changes | Proposed |
| ADR-3 | H.264 hardware video | Universal hardware support | Proposed |
| ADR-4 | Phone control through AccessibilityService | No root, no Developer Options (owner requirement) | Accepted |
| ADR-5 | Windows virtual mic through VB-CABLE first | Avoids kernel driver signing | Proposed |
| ADR-6 | Clipboard: plain text, latest only, no queue | Owner requirement | Accepted |
| ADR-7 | Media in separate helper processes | Idle RAM and crash isolation | Proposed |
| ADR-8 | Cursor never enters a locked device | Owner unlocks by hand; avoids lock-screen injection | Accepted |

## 17. Early spikes (de-risk first)

| Milestone | Spike | Question to answer |
|---|---|---|
| M1 | QUIC + mDNS on the OnePlus 9R hotspot | Discovery and connection on the phone's hotspot subnet and on Windows "Public" networks |
| M2 | Windows loopback with the output muted | Does loopback still capture? If not, use the VB-CABLE path |
| M3 | Win11 `MFCreateVirtualCamera` from Rust on the laptop | Do Meet and Zoom list and use "Intercourse Camera"? |
| M4 | Accessibility gesture latency + `InputMethod` typing | Tap ≤ 100 ms? Typing works in WhatsApp, Chrome, Gmail? |
| M5 | Android MediaProjection + MediaCodec latency | ≤ 150 ms at 1080p30 on the owner's phone? |
