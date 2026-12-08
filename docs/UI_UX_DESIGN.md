# Intercourse — UI/UX Design

| | |
|---|---|
| **Status** | v0.3: premium Apple-inspired visual direction (2026-12-08) |
| **Date** | 2026-12-02 |
| **Reads with** | [PRD](PRD.md) · [Tech stack & architecture](TECH_STACK_AND_ARCHITECTURE.md) · [User TL;DR](USER_TLDR.md) |

---

## 1. Design principles

1. **Invisible when idle.** Most of the time the only UI is a tray icon or a quiet notification. Clipboard, cursor and files work without opening anything.
2. **One glance tells you everything.** The home screen answers three questions: *which devices are connected? where is sound going? is anything sharing right now?*
3. **"What goes where."** Every feature is phrased as *from → to*, for example "Sound plays on: Phone" or "Camera from: Phone → Desktop". No networking words like "route", "QUIC" or "sink" in the UI.
4. **Same app everywhere.** The same sections and wording on Windows, Linux and Android (one Flutter codebase), adapted to screen size.
5. **Privacy is always visible.** Anything recording or controlling shows a red indicator and a one-tap **Stop**.
6. **Light by design.** The UI process closes fully when its window closes. No live previews unless they're on screen. Short, simple animations.
7. **Fix, don't blame.** Every error says what happened and offers one button that fixes it.
8. **Premium and calm, in the style of iOS/macOS.** The owner's reference look is Apple's iOS and macOS. That means translucent materials, generous whitespace, inset grouped lists, soft depth and springy motion. This is the same look on Windows, Linux and Android. It is a design reference only: no Apple assets, fonts, icons or branding are used ([§7](#7-visual-design)).

## 2. Surfaces

| Surface | Platform | Purpose | Tech |
|---|---|---|---|
| Tray icon + menu | Windows, Linux | Status and quick actions without opening the window | Rust core (`tray-icon`) |
| Main window | Windows, Linux | Devices, arrange screens, sound, camera & mic, screen, files, settings | Flutter |
| Main app | Android | Same sections, phone layout; onboarding checklist | Flutter |
| Persistent notification | Android | "Connected to N devices" + quick actions (required for the background service) | Kotlin |
| Quick Settings tiles | Android | **Send clipboard**, **Camera to PC** | Kotlin `TileService` |
| Share target | Android | "Share → Intercourse → device" | Kotlin Activity |
| On-screen cursor | Android | Shows where the PC mouse is on the phone | AccessibilityService overlay |
| Viewer window | Windows, Linux, Android | Phone camera / remote screen | Native (wgpu / SurfaceView) |
| Toasts / OS notifications | All | "File received", "Unlock Phone first", "Play all sound here?" | Native |

## 3. Information architecture

| Section | Desktop (left rail) | Android (bottom bar) | Contains |
|---|---|---|---|
| **Devices** | ✅ | ✅ | Device cards, pairing, per-device quick actions, "what goes where" bar |
| **Arrange** | ✅ | — (phones don't own a mouse) | Drag screens into position; hotkeys |
| **Sound** | ✅ | ✅ | Sound output device, sources, follow-earbuds |
| **Camera & Mic** | ✅ | ✅ (as "Camera") | Source phone, camera/quality, destination, viewer |
| **Screen** | ✅ | in device card menu + "Share my screen" button | View a device / share this screen |
| **Files** | ✅ | ✅ | Send, transfers list, received folder |
| **Settings** | ✅ (bottom of rail) | ✅ | General, device permissions, shortcuts, network, about |

Breakpoints: below 600 dp use the bottom bar (phone); 600 dp and wider use the navigation rail (tablet, desktop).

## 4. Key screens

Wireframes are low-fidelity; spacing and visuals follow [§7](#7-visual-design).

### 4.1 Tray menu (Windows / Linux)

```text
┌────────────────────────────────────┐
│ ● Intercourse — 3 devices online   │
├────────────────────────────────────┤
│ 🎧 Sound plays on: Phone        ▸  │
│ 📷 Camera: Phone → this PC   ■ Stop│   ← only while live (red)
├────────────────────────────────────┤
│ Send clipboard to…              ▸  │
│ Send files to…                  ▸  │
│ View screen of…                 ▸  │
├────────────────────────────────────┤
│ ⏸ Pause clipboard                  │
│ ⏹ Stop all sharing                 │
├────────────────────────────────────┤
│ Open Intercourse                   │
│ Quit                               │
└────────────────────────────────────┘
```

Tray icon states:
- **Normal:** monochrome link icon.
- **Some devices offline:** grey.
- **Camera, mic, screen or control active:** red dot.
- **Problem needs attention:** amber dot.

### 4.2 Devices (desktop home)

```text
┌──────────┬──────────────────────────────────────────────────────────────┐
│ Devices  │  Devices                                     [+ Add device]  │
│ Arrange  │ ┌──────────────────────────────────────────────────────────┐ │
│ Sound    │ │ 🎧 Sound → Phone   📷 Camera → Desktop   🖱 Home: Desktop │ │ ← "what goes where"
│ Camera   │ └──────────────────────────────────────────────────────────┘ │
│ Screen   │ ┌──────────────────┐ ┌──────────────────┐ ┌──────────────────┐│
│ Files    │ │ 🖥 Desktop (this)│ │ 💻 Laptop        │ │ 📱 Phone         ││
│          │ │ Windows 10       │ │ Windows 11       │ │ Android 14       ││
│          │ │ ● Wi-Fi          │ │ ● Wi-Fi  🔋 64%  │ │ ● Hotspot 🔋 81% ││
│          │ │                  │ │                  │ │ 🔒 Locked        ││
│          │ │                  │ │ [Send file]      │ │ [Send file]      ││
│          │ │                  │ │ [View screen]    │ │ [View screen]    ││
│          │ │                  │ │ ⋯                │ │ ⋯                ││
│ Settings │ └──────────────────┘ └──────────────────┘ └──────────────────┘│
│          │  Found nearby:  📱 Phone 2 (not paired)          [Pair]      │
└──────────┴──────────────────────────────────────────────────────────────┘
```

- **Card:** icon, name, OS, connection chip (Wi-Fi / Hotspot / Bluetooth), battery, lock state, 2 primary actions, `⋯` menu.
- **`⋯` menu:** Permissions, Rename, Use as sound output, Unpair.
- **Drag and drop** files onto a card to send them.
- **Offline cards** are greyed out with "Last seen 10 min ago".

### 4.3 Pairing

```text
┌──────────────── Pair with "Phone"? ────────────────┐
│                                                     │
│   Check that this code matches the one on Phone:    │
│                                                     │
│                 4 8 2   1 9 7                       │
│                                                     │
│   [ Codes don't match ]          [ Confirm ]        │
└─────────────────────────────────────────────────────┘
```

- The same dialog appears on both devices.
- **Confirm** on only one side shows "Waiting for Phone…".
- **Add device** opens:
  - **Scan QR:** the PC shows a QR code; the phone scans it.
  - **Add by IP:** for networks that hide devices.
- After pairing, a sheet shows the default permissions with toggles and a **Done** button.

### 4.4 Arrange screens

```text
┌───────────────────────────────────────────────────────────────────────┐
│ Arrange                                                               │
│ Drag screens to where they sit on your desk. The cursor crosses        │
│ wherever two screens touch.                                            │
│                                                                       │
│      ┌──────────────┐┌─────────────────────┐┌──────────┐┌────┐        │
│      │   Laptop     ││      Desktop        ││ Desktop  ││ 📱 │        │
│      │              ││     (monitor 1)     ││   (2)    ││Phone│       │
│      └──────────────┘└─────────────────────┘└──────────┘└────┘        │
│                                                                       │
│ Cursor speed on Phone   ──●────────   Lock cursor key: [Scroll Lock]  │
│ Shortcuts: Ctrl+Alt+Shift+Arrows · Home: Ctrl+Alt+Shift+H   [Change]  │
└───────────────────────────────────────────────────────────────────────┘
```

- Screens snap edge to edge. Touching edges are highlighted while dragging.
- Clicking a screen flashes a big number on that real screen to identify it.
- Phones that aren't allowed to be controlled are drawn dashed, with a hint.

### 4.5 Sound

```text
┌───────────────────────────────────────────────────────────────┐
│ Sound                                                         │
│                                                               │
│ Sound plays on                                                │
│   ( ) Each device's own speakers                              │
│   (•) 📱 Phone            🎧 Earbuds connected                 │
│   ( ) 💻 Laptop                                                │
│                                                               │
│ Send sound from                                               │
│   [✓] 🖥 Desktop        ▁▂▅▃▁  volume ───●──                   │
│   [✓] 💻 Laptop         ▁▁▁▁▁  volume ────●─                   │
│                                                               │
│ [✓] Follow my earbuds — ask to switch when earbuds connect    │
│ [✓] Silence the sending PC's speakers                         │
│                                                               │
│ Delay ≈ 70 ms + earbuds                         [ Stop ]      │
└───────────────────────────────────────────────────────────────┘
```

**Follow-earbuds prompt**, shown on the device where the earbuds connected and on the current PC:

```text
┌─────────────────────────────────────────┐
│ 🎧 Earbuds connected to Laptop          │
│ Play all sound on Laptop?               │
│            [ Not now ]  [ Play here ]   │
└─────────────────────────────────────────┘
```

### 4.6 Camera & Mic (on a PC)

```text
┌───────────────────────────────────────────────────────────────┐
│ Camera & Mic                                                  │
│                                                               │
│ From        [📱 Phone            ▾]                            │
│ Camera      ( ) Front   (•) Back        Quality [720p · 30 ▾] │
│ Mic         [✓] Use phone mic                                 │
│                                                               │
│ Use it in   [✓] Intercourse viewer   [Open viewer]            │
│             [✓] Other apps as "Intercourse Camera"            │
│             [✓] Other apps as a microphone                    │
│                 ⚠ Needs VB-CABLE (free).   [How to install]   │
│                                                               │
│ ● LIVE  720p · 30 fps · 110 ms        [ Stop ]                │
└───────────────────────────────────────────────────────────────┘
```

- The first start asks the phone for camera and mic permission. If the phone app isn't open, the phone shows a notification **"Desktop wants your camera — Allow?"**.
  - Android 14+ only lets camera/mic start from a visible app, so tapping the notification opens a one-tap confirm screen.
- While live:
  - **PC:** red **LIVE** chip and red tray dot.
  - **Phone:** notification "Camera & mic → Desktop · **Stop**".
- No preview is drawn in this screen (saves memory). The preview lives in the viewer.

### 4.7 Screen

```text
┌───────────────────────────────────────────────────────────┐
│ Screen                                                    │
│ View a device                    Share this screen        │
│ ┌───────────┐ ┌───────────┐     ┌─────────────────────┐   │
│ │ 💻 Laptop │ │ 📱 Phone  │     │ Monitor [1 ▾]       │   │
│ │  [View]   │ │  [View]   │     │ To [Laptop ▾]       │   │
│ └───────────┘ └───────────┘     │ [ Share ]           │   │
│                                 └─────────────────────┘   │
│ [✓] Allow control from the viewer (when permitted)       │
└───────────────────────────────────────────────────────────┘
```

**Viewer window chrome** (auto-hides after 2 s; shown on mouse move):

```text
┌ Phone ─ 1080p · 30 fps · 85 ms ─── [Fit] [1:1] [Full screen] [🖱 Control] [✕] ┐
│                                                                              │
│                          (remote screen)                                     │
└──────────────────────────────────────────────────────────────────────────────┘
```

**Viewing a phone:** the phone shows Android's own **"Start sharing?"** dialog. Before it appears, the PC shows "Accept the prompt on Phone…". If it's declined, the PC shows "Phone said no" with **Try again**.

### 4.8 Files

```text
┌───────────────────────────────────────────────────────────────┐
│ Files                                    Save to: Downloads/… │
│ ┌───────────────────────────────────────────────────────────┐ │
│ │      Drop files here, then pick a device   [Choose files] │ │
│ └───────────────────────────────────────────────────────────┘ │
│ Transfers                                                     │
│  ↑ holiday.mp4 → Phone      ████████░░  78% · 31 MB/s  [✕]    │
│  ↓ notes.pdf  ← Laptop      ✓ Done                    [Open]  │
│  ↑ photos (124) → Laptop    ⏸ Paused — Laptop offline [Retry] │
└───────────────────────────────────────────────────────────────┘
```

### 4.9 Settings → device permissions

```text
┌───────────────────────────────────────────────────────────┐
│ ← Phone · Permissions                                     │
│ Clipboard                                        [ on  ]  │
│ Receive files (auto-accept)                      [ on  ]  │
│ Let my mouse & keyboard control Phone            [ on  ]  │
│ Sound                                            [ on  ]  │
│ Camera & mic                                     [ ask ▾] │
│ Screen                                           [ ask ▾] │
│                                                           │
│ [ Unpair Phone ]                                          │
└───────────────────────────────────────────────────────────┘
```

Other settings pages:

| Page | Contents |
|---|---|
| General | Device name, start at login, theme, language, download folder |
| Shortcuts | All hotkeys, rebindable |
| Network | Status, hotspots remembered, add by IP, firewall check, Bluetooth fallback (P2) |
| About | Version, logs folder, licences |

### 4.10 Android: home and onboarding

```text
┌─────────────────────────────┐     ┌─────────────────────────────┐
│ Intercourse            ⚙    │     │ Set up this phone      2/5  │
│ ┌─────────────────────────┐ │     │                             │
│ │🎧 Sound → this phone    │ │     │ ✓ Notifications             │
│ │📷 Camera → Desktop ●LIVE│ │     │ ✓ Local network             │
│ └─────────────────────────┘ │     │ ○ Battery unrestricted [Fix]│
│ 🖥 Desktop     ● Wi-Fi      │     │ ○ Accessibility       [Fix] │
│ 💻 Laptop      ● Wi-Fi 64%  │     │   (cursor + auto clipboard) │
│ 📱 Phone 2     ○ offline    │     │   If "restricted": App info │
│                             │     │   → ⋮ → Allow restricted    │
│ [ Send clipboard ]          │     │   settings           [Open] │
│ [ Share my screen ]         │     │ ○ Auto launch        [Guide]│
│                             │     │                             │
│ Devices Sound Camera Files ⚙│     │            [ Skip for now ] │
└─────────────────────────────┘     └─────────────────────────────┘
```

- Each checklist row explains *why* in one line and has one **Fix** button that deep-links to the exact system screen.
- Skipped items show as a banner on Home ("Phone control is off — Fix").
- Rows appear only when that Android version and brand need them. On the OnePlus 9R (Android 14) the checklist is: Notifications, Battery (background activity), Auto launch, Accessibility. "Local network" appears only on Android 17+.

### 4.11 Android: notification and tiles

```text
Intercourse · Connected to Desktop, Laptop
🎧 Sound plays here
[ Send clipboard ]  [ Stop all ]
```

- While camera, mic or screen is live, the notification turns red: "📷 Camera & mic → Desktop · [Stop]".
- **Quick Settings tiles:**
  - **Send clipboard** (one tap)
  - **Camera to PC** (start/stop the last camera route)

### 4.12 Phone on-screen cursor

- An arrow cursor, 24 dp, white with a dark outline and soft shadow so it's visible on any background.
- Pressed state: a small ring shows where a tap lands. Long press fills the ring.
- Fades out after 3 s without movement; fully hidden when the cursor leaves the phone.
- **Locked phone:** the PC shows a toast at the edge, "🔒 Unlock Phone first". The cursor stays on the PC.

## 5. Key flows

### First run (any device)

```mermaid
flowchart LR
    A[Install & open] --> B[Name this device]
    B --> C{Android?}
    C -- yes --> D[Setup checklist]
    C -- no --> E[Devices screen]
    D --> E
    E --> F[Other devices appear]
    F --> G[Pair: compare 6 digits]
    G --> H[Permissions sheet]
    H --> I{"Main PC?"}
    I -- yes --> J[Arrange screens]
    I -- no --> K[Done: minimise to tray / notification]
    J --> K
```

### Cursor onto the phone

```mermaid
flowchart LR
    A[Mouse hits right edge] --> B{Phone online and<br/>control allowed?}
    B -- no --> X[Cursor stays; no message]
    B -- yes --> C{Phone locked or<br/>screen off?}
    C -- yes --> T["Toast: Unlock Phone first"]
    C -- no --> D[Cursor appears on phone; keyboard types there]
    D --> E{Phone locks?}
    E -- yes --> H[Cursor returns to PC + toast]
```

### Sound follows earbuds

```mermaid
flowchart LR
    A[Earbuds connect to Laptop] --> B[Laptop reports headphones]
    B --> C{Auto-switch on?}
    C -- yes --> D[All PC sound → Laptop]
    C -- no --> E["Prompt: Play all sound here?"]
    E -- Play here --> D
    D --> F[Other PCs' speakers silenced]
```

### Phone as webcam for a call

1. On the desktop, open **Camera & Mic** and set **From: Phone**, **Back**, **720p**, with **Other apps** turned on.
2. The phone shows "Desktop wants your camera"; one tap confirms. Android's own camera/mic indicators appear.
3. Lock the phone and put it on a stand; streaming continues.
4. In Meet/Zoom, select **Intercourse Camera** and **Intercourse Mic** (Linux) / **CABLE Output** (Windows).
5. After the call, click **Stop** on the PC or the phone. Everything is released.

## 6. States and microcopy

| State | Where | Copy | Action |
|---|---|---|---|
| No devices yet | Devices | "No other devices yet. Install Intercourse on another device on this Wi-Fi." | [How to install] · [Add by IP] |
| Network blocks devices | Devices banner | "This Wi-Fi stops devices from seeing each other. Use your phone's hotspot or add a device by IP." | [Use hotspot] · [Add by IP] |
| Firewall blocking (Windows) | Devices banner | "Windows Firewall is blocking Intercourse." | [Fix] (admin prompt) |
| Device offline | Card | "Last seen 10 min ago" | — |
| Permission missing | Feature screen | "Phone control is off. Turn on Intercourse in Accessibility." | [Fix] |
| Update needed | Card | "Laptop runs an older version. Update both to the same version." | — |
| Locked target | Toast | "🔒 Unlock Phone first" | — |
| Prompt pending | Viewer | "Accept the prompt on Phone…" | [Cancel] |
| Prompt declined | Viewer | "Phone said no." | [Try again] |
| Driver missing | Camera & Mic | "To use the phone mic in other apps, install VB-CABLE (free)." | [How to install] |
| Hot phone | Camera & Mic | "Phone is warm — lowered to 720p." | — |

**Writing rules:**
- Plain words and device names ("Phone", "Laptop"), never IP addresses unless the user asked.
- Buttons are verbs: **Pair**, **Send**, **Play here**, **Stop**.
- One sentence for the problem, one button for the fix.
- No jargon: route, sink, QUIC, mDNS, PSS never appear in the UI.

## 7. Visual design

**Direction: premium, Apple-inspired (iOS/macOS look) on every platform.** Calm surfaces, translucent sidebars and bars, inset grouped lists, large bold titles, soft depth, continuous ("squircle") corners and spring motion. The same look ships on Windows, Linux **and Android**: the owner prefers the iOS look on the phone too. Android's back gesture and system bars still behave natively.

**Foundation:** Flutter with our own small design system built on the **Cupertino** widget set: `CupertinoSwitch`, `CupertinoSlidingSegmentedControl`, `CupertinoListSection.insetGrouped`, `CupertinoActivityIndicator`, `CupertinoContextMenu`. We don't use Material's look.

**Reference only:** no Apple assets are used. SF Pro, SF Symbols and Apple wallpapers are licensed only for Apple platforms, so we use open substitutes (below).

### Materials (translucency)

| Material | Where | Implementation |
|---|---|---|
| Sidebar | Desktop navigation (like a macOS source list) | Windows 11: **Mica**; Windows 10: **Acrylic** (window effect via `flutter_acrylic`); Linux/Android: `BackdropFilter` blur σ 30 + 70 % tint |
| Bar | Toolbar, Android top bar and bottom tab bar | Blur σ 20 + 80 % tint; hairline separator underneath |
| HUD | Toasts ("Unlock Phone first", "File received") | Rounded 16, blur σ 25, centred near the top, auto-hides after 2 s |
| Sheet | Pairing, permissions, confirmations | Solid elevated surface, 14 radius, slides up from the bottom (phone) or scales in (desktop) |

Blur is used only in these few places. It switches to plain tinted fills when the OS "reduce transparency" setting is on, in battery saver, or if a frame takes longer than 16 ms. The desktop's integrated GPU (HD 4600) handles a couple of blurred surfaces fine.

### Colour tokens

Values follow the iOS/macOS system palette (public colour values; no Apple assets).

| Token | Light | Dark | Use |
|---|---|---|---|
| `accent` | `#007AFF` | `#0A84FF` | Buttons, links, selection, active tab |
| `bg-grouped` | `#F2F2F7` | `#000000` | Window/page background behind grouped lists |
| `bg-elevated` | `#FFFFFF` | `#1C1C1E` | Cards, list sections, sheets |
| `bg-elevated-2` | `#F2F2F7` | `#2C2C2E` | Controls inside cards, segmented control track |
| `separator` | `rgba(60,60,67,0.29)` | `rgba(84,84,88,0.65)` | Hairlines (0.5 px) |
| `label` | `#000000` | `#FFFFFF` | Primary text |
| `label-2` | `rgba(60,60,67,0.60)` | `rgba(235,235,245,0.60)` | Secondary text |
| `label-3` | `rgba(60,60,67,0.30)` | `rgba(235,235,245,0.30)` | Placeholders, disabled |
| `ok` | `#34C759` | `#30D158` | Connected, switches "on" |
| `warn` | `#FF9500` | `#FF9F0A` | Limited (Bluetooth only, permission missing) |
| `off` | `#8E8E93` | `#8E8E93` | Offline |
| `live` | `#FF3B30` | `#FF453A` | Camera/mic/screen/control active. **Reserved for this only** |

Status is never shown by colour alone: every status chip also has an icon and text.

### Type

**Inter** (SIL Open Font License) is the closest open match to SF Pro. It's bundled as a variable font subset of about 300 KB, with tabular figures for numbers. There are two scales, iOS-like on phones and macOS-like on desktop:

| Style | Phone (size / line, weight) | Desktop (size / line, weight) |
|---|---|---|
| Large title | 34 / 41 Bold | 26 / 32 Bold |
| Title | 22 / 28 Semibold | 17 / 22 Semibold |
| Headline | 17 / 22 Semibold | 13 / 16 Semibold |
| Body | 17 / 22 Regular | 13 / 16 Regular |
| Subhead | 15 / 20 Regular | 12 / 15 Regular |
| Footnote / caption | 13 / 18 Regular | 11 / 13 Regular |
| Pairing code | 40 / 48 Semibold, tabular | 36 / 44 Semibold, tabular |

Letter-spacing gets slightly tighter at larger sizes, the way SF Pro does: −0.4 at 34, 0 at 17 and below.

### Layout, shape, depth

- 4-pt grid: 4, 8, 12, 16, 20, 24, 32. Page margins 16 on phone, 24 on desktop. Generous whitespace.
- **Continuous corners** everywhere (Flutter `ContinuousRectangleBorder`): controls 10, list sections and cards 12, sheets/dialogs 14, HUD 16, app icon squircle.
- **Depth:** soft, wide shadows only on floating things (sheets, HUD, popovers): `0 8 24 rgba(0,0,0,0.12)`. Cards in grouped lists have no shadow; they sit on `bg-grouped`.
- **Large titles** on top-level pages. They collapse into the translucent bar as you scroll (like iOS).
- Desktop window: default 960×640, minimum 720×480; remembers its position. Sidebar 220 wide. Content max width 760, centred.

### Motion

- **Springs, not linear curves:** standard spring (damping ratio 0.85, response ≈ 0.35 s) for sheets, page pushes and toggles; snappier spring (0.9, 0.25 s) for small state changes.
- **Press feedback:** buttons and tiles scale to 0.97 with a slight dim while pressed.
- **Haptics on Android:** a light tick on switches and segmented controls; success on pairing.
- "Reduce motion" turns springs into 150 ms cross-fades.

### Icons

- **UI glyphs:** `cupertino_icons` (MIT, Flutter's iOS-style set), drawn at matching weights.
- **Device glyphs:** desktop, laptop, phone and Linux PC as custom line icons (1.5 px stroke, rounded caps), filled when selected.
- **App icon:** a squircle with a soft gradient (indigo → system blue) and two interlocking rounded links in white.
- SF Symbols can't be used outside Apple platforms, so they aren't.
- The emoji in the wireframes are placeholders.

### Components

| Component | Notes |
|---|---|
| `Sidebar` | macOS-style source list on the translucent material; SF-like glyph + label rows; selected row = accent-tinted rounded pill |
| `DeviceTile` | Rounded 12 card: large device glyph, name (Headline), OS · connection (Subhead), status dot; 2 text buttons; `⋯` opens a context menu; drop target for files (glows accent while dragging) |
| `WhatGoesWhere` | Row of Control-Center-style rounded tiles (radius 20, `bg-elevated`): 🎧 Sound → Phone, 📷 Camera → Desktop, 🖱 Home: Desktop. Tap to jump to that section |
| `StatusDot` / `StatusChip` | 8 px dot + label; chips are capsule-shaped |
| `LiveChip` | Red capsule with a softly pulsing dot (static under reduce motion), always paired with **Stop** |
| `InsetGroupedList` | All settings and permissions: iOS Settings-style sections with headers/footers and hairline separators |
| `Switch` / `Segmented` | `CupertinoSwitch` (green when on), `CupertinoSlidingSegmentedControl` (Front/Back, quality) |
| `ScreenArranger` | Draggable rounded screens on a dotted canvas with snapping and identify-flash |
| `TransferRow` | File glyph, name, thin progress bar (accent), speed, cancel/retry/open |
| `ChecklistRow` | Leading status icon (✓ green / ○ grey), title, one-line reason, **Fix** button |
| `PairingSheet` | Large tabular digits in two groups of three; **Confirm** (filled accent) and **Codes don't match** (plain red text) |
| `HUD` | Blurred rounded toast for short confirmations and warnings |

## 8. Accessibility

- Every action reachable by keyboard on desktop; visible focus rings; logical tab order.
- Screen reader labels on all icons and chips, for example "Phone, connected over hotspot, battery 81 percent, locked".
- WCAG AA contrast for all text in both themes.
- Status uses icon + text + colour.
- Text scales with the OS setting up to 200 % without clipping (cards reflow).
- Touch targets ≥ 48 dp on Android.
- The on-screen phone cursor ignores the phone's own screen reader focus, so it doesn't fight with TalkBack.

## 9. Performance rules for the UI

- The desktop UI is a separate process and **exits** when the window closes. Tray actions work without it.
- The Android Flutter engine is created only when the app opens and isn't cached afterwards.
- Video previews only inside viewer windows, never in settings screens.
- Live meters (sound levels, transfer speed) update at most 10×/s and stop when off-screen.
- Lists are lazy; no images beyond icons.

## 10. Open design questions

1. Should "Follow my earbuds" switch automatically by default, or always ask? (Currently: ask.)
2. Should the phone get a small "Control mode" bubble while the PC cursor is on it, or is the cursor itself enough? (Currently: cursor only.)

Decided: the name is **Intercourse**. The look is premium, Apple-inspired (iOS/macOS style) on all platforms, with system-blue accent ([§7](#7-visual-design)).
