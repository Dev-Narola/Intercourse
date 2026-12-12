# Intercourse — Product Requirements Document (PRD)

| | |
|---|---|
| **Status** | Draft v0.2 — owner's devices and answers added (2026-12-02) |
| **Date** | 2026-12-02 |
| **Owner** | Project owner (single user, personal system) |
| **Related** | [Tech stack & architecture](TECH_STACK_AND_ARCHITECTURE.md) · [UI/UX design](UI_UX_DESIGN.md) · [User TL;DR](USER_TLDR.md) |

> "Intercourse" is the working name, taken from the project folder. See [Open questions](#12-open-questions).

---

## 1. Summary

One small app, installed on every device you own (Windows 10/11, Linux, Android), that joins them into one personal workspace over your local network:

- copy on one device, paste on another (latest text only)
- one mouse and keyboard for every PC **and** your phone
- sound from any PC plays in your earbuds, on whichever device they are connected to
- your phone becomes the camera and microphone for your desktop and laptop
- send files between any two devices
- show any device's screen on another device

No root, no cloud, no accounts. It must stay light enough that you forget it is running.

## 2. Problem

| Today | Pain |
|---|---|
| Moving text between phone and PC | Send it to yourself on WhatsApp/email, then copy again |
| Each device has its own mouse/keyboard | Replying on the phone means picking it up and typing on glass |
| Earbuds pair with one device | Sound from the other device can't reach them without re-pairing |
| Desktop has no camera or mic; laptop camera is poor | The best camera and mic (the phone) can't be used by the PCs |
| Moving files | Cables, cloud uploads, or chat apps that compress files |
| Existing tools solve one piece each | 5–6 separate apps, separate setups, more RAM |

## 3. Goals and non-goals

### Goals

| ID | Goal |
|---|---|
| G1 | Copy on any device, paste on any other, within about a second |
| G2 | Use one physical mouse and keyboard (on a PC) to control every PC and the phone |
| G3 | Route all PC sound to the one device that has the earbuds |
| G4 | Use as little RAM, CPU and battery as possible, especially when idle |
| G5 | Send files of any size between any two devices |
| G6 | Use the phone's camera and mic from the desktop and laptop |
| G7 | Share any device's screen to any other device |
| G8 | Work on home Wi-Fi **or** on a phone hotspot, with no setup per network |
| G9 | Work on stock devices, used normally: **no root**, no Developer Options required |

### Non-goals (v1)

- Root-only features.
- Internet/cloud relay or accounts (works only on a network the devices share).
- iOS and macOS.
- Clipboard history, images or files on the clipboard (text only; files go through G5).
- Routing **phone calls** (Android does not allow capturing call audio).
- The phone acting as a *virtual* webcam/mic for other apps on the phone (Android does not allow it without root).
- A mouse/keyboard plugged into the phone controlling other devices.
- Multiple users, organisations, or Play Store release (v1 is sideloaded).

## 4. User and devices

**Primary user:** the owner. One person, own devices, at a desk at home/office, sometimes on a phone hotspot when there is no Wi-Fi.

**Device inventory** (confirmed 2026-12-02):

| Device | Hardware | OS | Main roles |
|---|---|---|---|
| Desktop PC | Intel i5-4570S (4th gen; Quick Sync H.264), **4 GB RAM**, drives C: 111 GB + D: 466 GB | Windows 10 Pro 22H2 | Main PC; has the physical mouse + keyboard; **no camera, no mic**; watches the phone camera in the Intercourse viewer |
| Laptop | Intel i5, 8 GB RAM, 512 GB SSD | Windows 11 | Second PC; poor camera; sometimes has the earbuds; **occasional Zoom/Meet calls** with the phone as webcam + mic |
| Phone | OnePlus 9R (Snapdragon 870) | OxygenOS, Android 14 | Camera + mic source; often has the earbuds; hotspot hub |
| Linux PC | None today | — | Supported by design; built and tested after Windows + Android (M7), in a VM until a Linux device exists |
| Second phone | None today | — | Supported by design (joins the first phone's hotspot) |

What this means for the design:

- **The 4 GB desktop makes low RAM a hard requirement**, not a nice-to-have (see NFR-R7).
- **Windows first:** both PCs run Windows, so Windows and Android are built and tested first. Linux follows in M7.
- **Android 14** is very likely the OnePlus 9R's last major update. The Android 15–17 restrictions (screen share stopping on lock, Advanced Protection, the local-network permission) won't affect it. The code still handles them for future phones.
- **Calls happen on the laptop (Windows 11)**, which has a built-in virtual camera API, so no camera driver is needed. Using the phone mic in calls needs VB-CABLE on the laptop.

The system must support any number of devices. The integration test harness uses at least 5; real-device testing uses the desktop, laptop and phone.

## 5. Key scenarios

| ID | Scenario | Expected result |
|---|---|---|
| S1 | Copy a link on the phone, press Ctrl+V on the desktop | The link pastes. Nothing older is sent. |
| S2 | Push the desktop mouse off the right edge | The cursor appears on the laptop; the keyboard types there |
| S3 | Keep pushing to the phone's screen, click WhatsApp, type a reply on the desktop keyboard | Taps open the chat; typed text appears in the message box |
| S4 | The phone is locked and the cursor reaches its edge | The cursor stays on the PC; a message says "Unlock Phone first". After unlocking by hand, the cursor moves onto it |
| S5 | Earbuds are connected to the phone; play YouTube on the laptop | Laptop sound plays in the earbuds; laptop speakers are silent |
| S6 | Join a Meet/Zoom call on the laptop | The phone's back camera and mic are the call's camera and mic |
| S7 | Share a 3 GB video from the phone's gallery to the laptop | It arrives in the laptop's Downloads with a progress bar and a "done" notification |
| S8 | Show the phone screen on the desktop | Android asks for permission; after "Start", the desktop shows the phone screen |
| S9 | No Wi-Fi: turn on the phone hotspot | Desktop and laptop join it; all features work; device-to-device traffic uses no mobile data |
| S10 | Two phones, no Wi-Fi | Phone 1 hosts the hotspot; Phone 2 and the PCs join it; all devices connect |
| S11 | Open the phone camera on the desktop (which has no camera) | It shows in the Intercourse viewer, with the phone mic's sound |

## 6. Functional requirements

Priority: **P0** = required for v1.0 · **P1** = should have in v1.x · **P2** = later.

### F0 — Devices, pairing, connection

| ID | Requirement | Pri | Acceptance |
|---|---|---|---|
| F0.1 | Discover other devices running the app on the same network automatically | P0 | Appears within 5 s of both apps running |
| F0.2 | Pair once by confirming the same 6-digit code on both devices (QR scan from phone as an alternative) | P0 | Unconfirmed devices can never connect |
| F0.3 | Paired devices reconnect automatically, including after a network or IP change | P0 | Reconnected ≤ 5 s after the network is back |
| F0.4 | Device list shows online/offline, connection type (Wi-Fi / hotspot / Bluetooth) and lock state | P0 | |
| F0.5 | Show battery level for phones and laptops | P1 | |
| F0.6 | Per-device permissions: clipboard, control this device, sound, camera/mic, screen, files | P0 | Default values in [architecture §9](TECH_STACK_AND_ARCHITECTURE.md#9-discovery-and-pairing) |
| F0.7 | Start at login/boot and run in the background (tray icon on PC, notification on Android) | P0 | |
| F0.8 | Unpair a device; it is removed on both sides when reachable | P0 | |
| F0.9 | Add a device manually by IP address when discovery is blocked | P1 | |

### F1 — Clipboard (latest text only)

| ID | Requirement | Pri | Acceptance |
|---|---|---|---|
| F1.1 | When text is copied on any device, that text becomes the clipboard on every paired device that has clipboard enabled | P0 | ≤ 500 ms PC↔PC, ≤ 1 s with a phone |
| F1.2 | Only the **latest** copy is sent. No history and no queue: a device that was offline does not receive old copies when it reconnects | P0 | |
| F1.3 | Plain text only (UTF-8) | P0 | Images/files are not sent through the clipboard |
| F1.4 | Text larger than 1 MB is not sent; the user sees a short notice | P0 | |
| F1.5 | Text marked sensitive (password managers) is never sent | P0 | Windows/Android/KDE sensitive flags respected |
| F1.6 | No echo loops or duplicate pastes | P0 | A received copy is not sent back out |
| F1.7 | PC → phone: automatic, in the background | P0 | |
| F1.8 | Phone → PC: automatic in most apps (copy detection); a one-tap "Send clipboard" button in the notification and a Quick Settings tile always work | P0 | ≥ 95 % of copies automatic in common apps |
| F1.9 | Per-device clipboard toggle and a global pause | P0 | |

### F2 — One mouse and keyboard

| ID | Requirement | Pri | Acceptance |
|---|---|---|---|
| F2.1 | The physical mouse and keyboard of any PC (Windows/Linux) control every paired PC and phone | P0 | |
| F2.2 | Arrange screens by dragging rectangles; the cursor crosses at the shared edges | P0 | Multi-monitor PCs supported |
| F2.3 | The keyboard follows the cursor | P0 | |
| F2.4 | Hotkeys: move to the next device in a direction, return to the home PC, lock the cursor to the current device | P0 | Defaults in [User TL;DR](USER_TLDR.md#everyday-use) |
| F2.5 | **Locked devices:** the cursor never enters a locked phone (lock screen or screen off), nor a locked PC over Wi-Fi: the user sees "Unlock ‹device› first" and unlocks by hand. **A PC on the other end of an Ethernet cable can be entered while locked, to type its password on its lock screen** (owner request, Dec 2026), through the lock-screen helper installed with an administrator OK; it acts only while the PC is locked, never on UAC prompts. If a device locks while being controlled, the cursor returns home, except over the cable | P0 | |
| F2.6 | **Phone control without root:** a cursor drawn on the phone; left click = tap, hold = long press, drag = swipe/drag, wheel = scroll, right click = Back, middle click = Home | P0 | Works in normal apps on Android 10+ |
| F2.7 | Typing on the phone goes straight into the focused text box (no keyboard switching). Enter, Backspace, arrows, Tab, Ctrl+A/C/X/V, Esc = Back, Win/Super = Home, Alt+Tab = Recents | P0 on Android 13+; P1 on Android 10–12 | |
| F2.8 | Cursor speed is consistent across devices with different resolution/scaling | P1 | |
| F2.9 | Control admin (elevated) windows on Windows | P1 | |
| F2.10 | Drag files across screens with the shared cursor | P2 | |
| F2.11 | Use the phone as a touchpad/keyboard for a PC | P2 | |
| F2.12 | Latency (Wi-Fi 5, same room): PC→PC cursor ≤ 15 ms p50; phone cursor overlay ≤ 30 ms p50; phone tap ≤ 100 ms p50 | P0 | |

### F3 — Sound to the earbuds device

| ID | Requirement | Pri | Acceptance |
|---|---|---|---|
| F3.1 | Choose one **sound output device** (the one with the earbuds). All enabled PCs send their system sound there | P0 | |
| F3.2 | Sources: Windows and Linux system sound, with no prompts | P0 | |
| F3.3 | Output on Windows, Linux or Android, through whatever that device is playing on (including Bluetooth earbuds) | P0 | |
| F3.4 | While routing, the source PC's own speakers are silent; stopping restores them immediately | P0 | |
| F3.5 | Several sources play at the same time (mixed) | P1 | |
| F3.6 | **Sound follows earbuds:** when earbuds connect to a device, offer "Play all sound here?" (or switch automatically if enabled) | P1 | |
| F3.7 | Per-source volume and mute at the output device | P1 | |
| F3.8 | Quality 48 kHz stereo; added delay ≤ 100 ms (excluding the earbuds' own Bluetooth delay) | P0 | |
| F3.9 | Phone as a sound **source** (asks permission each session; some apps block it) | P2 | |

### F4 — Light on resources

Covered by the [non-functional requirements](#7-non-functional-requirements) (NFR-R*). It is a top-level feature because the owner listed it as one.

### F5 — Files

| ID | Requirement | Pri | Acceptance |
|---|---|---|---|
| F5.1 | Send files and folders from any device to any paired device | P0 | |
| F5.2 | Entry points: drag onto a device in the app; file picker; Android share sheet "Intercourse" | P0 | |
| F5.3 | Entry points: Windows Explorer "Send to → Intercourse"; Linux file-manager action | P1 | |
| F5.4 | Received files go to `Downloads/Intercourse` (configurable); auto-accept from paired devices (toggle); "done" notification with **Open** | P0 | |
| F5.5 | Progress, speed and cancel | P0 | |
| F5.6 | Resume after a dropped connection | P1 | |
| F5.7 | Integrity check of every file | P0 | Corrupt files are never presented as complete |
| F5.8 | Files > 4 GB | P0 | |
| F5.9 | Throughput ≥ 70 % of the link's real capacity | P1 | |

### F6 — Phone camera and mic for the PCs

| ID | Requirement | Pri | Acceptance |
|---|---|---|---|
| F6.1 | Use the phone camera (front or back) as a video source for the desktop/laptop | P0 | |
| F6.2 | Use the phone mic as an audio source for the desktop/laptop | P0 | |
| F6.3 | Show the camera and play the mic in the Intercourse viewer on the PC (no drivers needed) | P0 | |
| F6.4 | Appear as a webcam named **Intercourse Camera** in other PC apps (Zoom, Meet, Teams, Discord, OBS). **Windows 11 (laptop): P0**, built in. Windows 10 (desktop): P2, most apps. Linux: P2, needs `v4l2loopback` | P0 / P2 | On the laptop, Meet and Zoom list and use "Intercourse Camera" |
| F6.5 | Appear as a microphone in other PC apps. **Windows 11 (laptop): P0**, needs the free VB-CABLE driver installed once. Linux: P2, built in | P0 / P2 | On the laptop, Meet and Zoom hear the phone mic |
| F6.6 | Quality presets 480p / 720p / 1080p at 30 fps; switch front/back camera from the PC | P0 | |
| F6.7 | Keeps streaming with the phone screen off once started | P0 | |
| F6.8 | The phone shows "Camera & mic in use by ‹PC›" with a **Stop** button the whole time | P0 | |
| F6.9 | Video delay ≤ 150 ms at 720p30; sound and picture in sync within 40 ms | P1 | |
| F6.10 | Lower quality automatically if the phone gets hot | P1 | |

### F7 — Screen share

| ID | Requirement | Pri | Acceptance |
|---|---|---|---|
| F7.1 | Share any device's screen to a viewer on any other device | P0 | |
| F7.2 | Android: the system permission prompt appears every time (accepted by owner); sharing stops when the phone locks | P0 | |
| F7.3 | Windows/Linux: choose which monitor | P0 | |
| F7.4 | Viewer: fit to window, actual size, full screen | P0 | |
| F7.5 | Control the shared device from the viewer (view + control) | P1 | |
| F7.6 | Adaptive quality: 1080p30 on 5 GHz Wi-Fi, 720p on 2.4 GHz hotspot | P0 | |
| F7.7 | Sharing indicator and **Stop** on the sharing device | P0 | |
| F7.8 | Linux Wayland: system permission dialog, remembered where the desktop supports it | P0 | |
| F7.9 | Share a single window instead of a whole monitor | P2 | |

### F8 — Networks

| ID | Requirement | Pri | Acceptance |
|---|---|---|---|
| F8.1 | Works when all devices are on the same Wi-Fi/LAN | P0 | |
| F8.2 | Works on a phone hotspot, with the hotspot phone also taking part | P0 | Device-to-device traffic stays local (no mobile data used) |
| F8.3 | Two phones: one hosts the hotspot, the other joins it like a PC | P0 | |
| F8.4 | PCs remember a phone hotspot and join it automatically when no other shared network is available | P1 | |
| F8.5 | Detect networks that block device-to-device traffic (guest Wi-Fi, client isolation) and suggest the hotspot or manual IP | P1 | |
| F8.6 | Windows installer adds firewall rules for Private **and** Public networks (hotspots are often "Public") | P0 | |
| F8.7 | Any IP link works without extra setup: Ethernet, USB tethering, Bluetooth tethering, VPN such as Tailscale | P1 | |
| F8.8 | Bluetooth fallback for clipboard, mouse/keyboard and control when no shared network exists | P2 | Not for sound, camera or screen (too slow) |

## 7. Non-functional requirements

### Resources (NFR-R)

| ID | Requirement |
|---|---|
| NFR-R1 | Desktop background process idle: **≤ 20 MB** private memory (target 10–15 MB) |
| NFR-R2 | Android background service idle, app UI closed: **≤ 50 MB** PSS |
| NFR-R3 | Idle CPU ≈ 0 % (no polling loops; average < 0.5 %) |
| NFR-R4 | Android idle battery use ≤ 2 % per day |
| NFR-R5 | Idle network traffic ≤ 1 KB/s per connected device |
| NFR-R6 | The UI runs only while its window is open; media work runs only while a sound/camera/screen stream is active, and all of it is released when stopped |
| NFR-R7 | On the 4 GB desktop: the UI window uses ≤ 150 MB while open; the phone-camera or screen viewer uses ≤ 150 MB while open; everything returns to the idle budget when closed |

### Performance (NFR-P)

| ID | Path | Target (Wi-Fi 5, same room) |
|---|---|---|
| NFR-P1 | Clipboard PC↔PC / with phone | ≤ 500 ms / ≤ 1 s |
| NFR-P2 | Cursor PC→PC | ≤ 15 ms p50, ≤ 40 ms p99 |
| NFR-P3 | Sound added delay | ≤ 100 ms (before earbuds' own delay) |
| NFR-P4 | Phone camera on PC | ≤ 150 ms at 720p30 |
| NFR-P5 | Screen share | ≤ 150 ms at 1080p30 |
| NFR-P6 | Reconnect after network change | ≤ 5 s |

### Security and privacy (NFR-S)

| ID | Requirement |
|---|---|
| NFR-S1 | All traffic encrypted (TLS 1.3) |
| NFR-S2 | Only paired devices can connect; pairing needs confirmation on both devices |
| NFR-S3 | Each feature is allowed per device; camera, mic and screen default to "ask" |
| NFR-S4 | Visible indicator whenever camera, mic, screen or control is active, with one-click **Stop all** |
| NFR-S5 | No cloud, no accounts, no telemetry; logs stay on the device |
| NFR-S6 | Received file names are sanitised; received files are never opened or run automatically |

### Reliability (NFR-L)

| ID | Requirement |
|---|---|
| NFR-L1 | A crash in a sound/camera/screen process never stops clipboard, files or mouse sharing |
| NFR-L2 | The background process restarts itself if it crashes |
| NFR-L3 | Missing permissions disable only the affected feature, with a clear message and a fix button |

### Compatibility (NFR-C)

| ID | Requirement |
|---|---|
| NFR-C1 | Windows 10 22H2 and Windows 11 (x64). Windows ARM64 is P2 |
| NFR-C2 | Linux x86_64: Ubuntu 22.04+, Debian 12+, Fedora 39+ or similar. X11 fully; Wayland on GNOME 46+ or KDE Plasma 6.1+ for mouse sharing. Built in M7 (no Linux device today) |
| NFR-C3 | Android 10 (API 29) or newer; Android 13+ recommended (direct typing). Reference device: OnePlus 9R, Android 14 |
| NFR-C4 | Install to first successful pairing ≤ 3 minutes per device |

## 8. Accepted platform limits

These come from the feasibility study and are accepted by the owner:

| Limit | Why | What we do instead |
|---|---|---|
| Phone can't be a virtual camera/mic for other phone apps | Android blocks it without root | Phone is the *source*; PCs are the receivers |
| Phone → PC clipboard can't be read silently in the background | Android 10+ blocks background clipboard reads | Copy detection via Accessibility, plus one-tap button |
| Phone control is gesture-based (no hover, right click = Back) | No root, no Developer Options | Accessibility service with an on-screen cursor |
| Cursor never enters a locked device, except a PC over an Ethernet cable | Lock screens can't be controlled by an ordinary app; over the cable a SYSTEM helper service does it, only while locked | Owner unlocks by hand over Wi-Fi |
| Phone screen sharing asks every time and stops on lock | Android rule (Android 14+/15+) | Accepted by owner |
| Windows virtual mic needs a driver | Windows only lists microphones that come from drivers | VB-CABLE (free) installed once |
| Linux virtual webcam needs a kernel module | Same idea on Linux | `v4l2loopback` installed once |
| DRM video (Netflix etc.) shows black when shared | Content protection | None |
| Bluetooth is too slow for sound, camera or screen | ~1–2 Mbps in practice | Bluetooth only for clipboard/mouse/control (P2) |
| Android 17 "Advanced Protection" mode blocks accessibility for non-accessibility apps | Google security change | If the owner turns that mode on, phone control and automatic phone→PC clipboard stop; everything else works |

## 9. Milestones

Each milestone is usable on its own. The order puts the foundation first, then the owner's highest-value features.

| # | Milestone | Scope | Done when |
|---|---|---|---|
| M0 | Toolchain + skeleton | Dev tools installed; Rust workspace, Flutter app and Android project build for Windows and Android | "Hello" app runs on the desktop, laptop and phone |
| M1 | Core + clipboard + files | Discovery, pairing, encrypted connection, device list, tray/notification, F1, F5 (P0) | S1 and S7 pass on real devices; NFR-R1/R2 measured |
| M2 | Sound routing | F3 P0 (+ F3.6 if cheap) | S5 passes |
| M3 | Phone camera + mic | F6 P0: viewer on desktop and laptop, then "Intercourse Camera" and the phone mic in Zoom/Meet on the laptop | S11 passes on the desktop; S6 passes on the laptop |
| M4 | One mouse + keyboard | F2 P0: PC↔PC first, then the phone | S2, S3, S4 pass |
| M5 | Screen share | F7 P0 (+ F7.5 control) | S8 passes |
| M6 | Networks + polish | F8.4, F8.5, F8.8, battery, OnePlus/OEM guides, Windows installer, signed APK | S9 passes; installers for Windows and Android |
| M7 | Linux + extras | Linux adapters (X11 + Wayland) and packages; Windows 10 virtual camera (F6.4 P2) | S1–S9 pass on a Linux VM or PC |

## 10. Success metrics

- The owner uses all seven features in a normal week without falling back to other tools.
- Idle memory, CPU and battery stay within NFR-R targets on every platform, measured at each milestone.
- Clipboard: ≥ 99 % of PC↔PC copies arrive; ≥ 95 % of phone→PC copies arrive automatically.
- Zero connections from unpaired devices in security tests.

## 11. Risks

| Risk | Impact | Mitigation |
|---|---|---|
| Phone makers kill background apps, and **OxygenOS (OnePlus 9R) is known for it** | Phone drops offline | Onboarding asks for background activity, auto launch and no battery optimisation, with a OnePlus guide first |
| The desktop has only 4 GB RAM | UI or viewer pushes it into swapping | NFR-R7 budgets; viewer defaults to 720p on the desktop; memory measured every milestone |
| Android accessibility rules tighten (restricted settings for sideloaded apps; Android 17 Advanced Protection) | Phone control / auto clipboard stop | Clear setup guide; features degrade gracefully; optional "Power mode" (Shizuku) later |
| Android 17 local network permission | App can't see other devices | Ask for the "Local network" permission on first run |
| Wayland differences between desktops | Mouse sharing/clipboard gaps on some Linux setups | X11 + GNOME/KDE portal paths; `uinput` fallback |
| Windows: silencing local speakers while capturing their sound | Sound plays twice | Spike early in M2; fallback through a virtual output |
| Antivirus/SmartScreen flags an unsigned app that hooks input and captures screen | Install friction | Self-signed code signing / exclusion for personal use |
| Phone heat and battery while streaming the camera | Throttling, drain | Quality presets, thermal fallback, "use on charger" tip |
| Scope is large (six products in one) | Long build | Milestones that are each useful alone |

## 12. Open questions

Answered on 2026-12-02:

- **Devices and OS versions:** see [§4](#4-user-and-devices).
- **Phone camera/mic inside Zoom/Meet:** yes, sometimes, on the laptop. F6.4/F6.5 are now P0 for Windows 11.
- **Minimum Android version:** stays Android 10; build and test on Android 14 first. The Android 10–12 typing fallback stays P1.

- **Product name:** **Intercourse** (confirmed).

Nothing is open right now.

## 13. Glossary

| Term | Meaning |
|---|---|
| Pairing | One-time trust between two devices, confirmed with a matching 6-digit code |
| Sound output device | The one device where all routed sound plays (where the earbuds are) |
| Hub | The phone whose hotspot the other devices join |
| Accessibility service | Android feature the app uses (with your permission) to draw the cursor, tap, and type on the phone |
| Virtual webcam / mic | A fake camera/mic on the PC that other apps can pick, fed by the phone |
| Power mode | Optional future mode using Shizuku (Wireless debugging) for richer phone control; not needed for v1 |
