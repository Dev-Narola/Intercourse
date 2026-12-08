# Intercourse — TL;DR

All your devices (Windows PCs and Android phones today; Linux next) act like **one setup**:

| You do | You get |
|---|---|
| Copy text anywhere | Paste it on any other device (only the latest copy is sent) |
| Push the mouse off the screen edge | The cursor moves onto the laptop or **phone**, and your keyboard types there |
| Pick where sound plays | Sound from your PCs plays in your earbuds, on whichever device has them |
| Open the phone camera on a PC | Your **phone is the camera and mic**, in a window on the PC |
| Send a file to a device | It's in that device's `Downloads/Intercourse` |
| Click **View Screen** | See any device's screen on another device |

It runs quietly in the background, uses very little memory, needs no root and no account, and never leaves your own network. Details: [PRD](PRD.md).

---

## Setup (once per device, about 3 minutes)

1. **Install:**
   - **Windows:** unpack `Intercourse-…-windows-x64.zip` and double-click **Install.cmd**. No administrator rights needed. Intercourse has no window: its icon sits in the notification area at the right of the taskbar.
   - **Android:** install the APK.
2. **Same network:** put all devices on the same Wi-Fi, **or** turn on your phone's hotspot and connect the others to it. When Windows asks, allow Intercourse on private networks.
3. **Pair:**
   - On a PC: tray icon → **Add a Device** → pick the other device. On the phone: tap **Pair** next to it under **Nearby**.
   - Check that the **6-digit code is the same on both screens**, then choose **Pair** on both.
4. **Phone only:** follow the checklist in the app:
   - Notifications → Allow
   - Battery → **Unrestricted**. On OnePlus: *App info → Battery usage* → turn on **Allow background activity** and **Allow auto launch**, then lock Intercourse in Recent apps (long-press its card → Lock).
   - Mouse and Keyboard → opens Accessibility → **Intercourse** → On. If Android says it's restricted: *Settings → Apps → Intercourse → ⋮ → Allow restricted settings*, then try again.
   - Camera and mic → allowed the first time a PC uses them
5. **On your main PC:** tray icon → **Mouse and Keyboard** → put each laptop or phone **Left of This PC** or **Right of This PC**.

## Everyday use

### Clipboard
- Just copy and paste. Turn it off for everyone with the tray's **Share Clipboard**, or per device on the phone.
- Phone → PC is automatic in most apps. If a copy didn't arrive, tap **Send Clipboard** in the Intercourse notification, its Quick Settings tile, or the app.

### Mouse and keyboard

| Shortcut | What it does |
|---|---|
| Move past the left or right screen edge | Go to the device beside it |
| `Ctrl+Alt+Shift+←/→` | Jump to the device in that direction |
| `Ctrl+Alt+Shift+H` or `Ctrl+Alt+Shift+Esc` | Come back to this PC |

**On the phone:**

| On the PC | On the phone |
|---|---|
| Click | Tap |
| Hold click | Long press |
| Click and drag | Swipe / drag |
| Scroll wheel | Scroll |
| Right click, `Esc` or the mouse's Back button | Back |
| Middle click or `Win` key | Home |
| The mouse's Forward button | Recent apps |
| Type | Text goes into the selected box |

**Locked device?** The cursor won't go onto a locked phone or PC; the PC shows why. Unlock it by hand, then move the cursor again.

### Sound
- On a PC: tray → **Play Sound On** → the device with your earbuds. That PC goes quiet; its sound plays there. Pick **This PC** to bring it back.
- **Follow My Earbuds**: the sound moves by itself to the phone or laptop your earbuds connect to.
- On the phone: open the PC → **Play ‹PC›'s Sound Here**.

### Phone camera and mic
- On the PC: tray → the phone → **Open Camera**. The phone asks first (or allow it for good on the phone: the PC → **Use camera & mic** → Always).
- In the camera window: **C** switches front/back, **1 / 2 / 3** pick 480p / 720p / 1080p, **M** turns the mic on or off.
- The phone can be locked or have its screen off once it's streaming. Keep it on the charger for long calls.
- Stop by closing the window, or from the phone's notification.
- Not yet: showing the phone camera inside Zoom or Meet as a webcam.

### Files
- **From a PC:** tray → **Send Files** → pick the device and the files.
- **From the phone:** Share → **Intercourse** → pick the device, or open the device → **Send Files**.
- Files arrive in `Downloads/Intercourse`, with a notification. Tray → **Open Received Files** opens the folder.

### Screen share
- **On a PC:** tray → **View Screen** (or the device's menu → **View Screen**). A window shows the other screen.
  - **F** switches between fit-to-window and actual size, **F11** full screen, **Esc** leaves full screen or closes.
  - Watching a PC: **0** is its main monitor, **1–9** its monitors from the left; **Q** switches between 1080 and 720 lines (720 for slow Wi-Fi).
- **On the phone:** open a PC → **View Screen**. Pinch to zoom, drag to look around, double-tap to zoom in or out, tap for **Done** and **HD/SD**.
- Quality follows the network by itself: on a busy hotspot the picture gets fewer bits, and a PC drops to 720 lines if that isn't enough.
- The shared device asks first. A PC asks **"Share this PC's screen with …?"**; a phone also shows Android's own **"Start recording or casting?"** every time.
- While shared: the PC's tray shows **Stop Sharing Screen with …** at the top; the phone shows a notification with **Stop**. A phone stops sharing when it locks.

### No Wi-Fi?
- Turn on your phone's **hotspot** and connect the PCs to it once; after that they rejoin by themselves.
- Traffic between your devices on the hotspot **doesn't use mobile data**.

## What it can't do

- The phone **can't receive** a camera or mic for its own apps. It can only *send* its camera and mic.
- A mouse plugged into the **phone** can't control the PCs. Use the PC's mouse.
- It won't unlock devices for you.
- Phone calls can't be routed to your earbuds on another device.
- Protected video (Netflix and the like) and the Windows sign-in and UAC screens show black or freeze in screen share.
- Sound arrives a little late, especially through Bluetooth earbuds. Fine for music; a video playing on a *different* device will be slightly out of sync.
- Banking and other secure apps may block taps and screen capture.

## Quick fixes

| Problem | Fix |
|---|---|
| Device doesn't appear | Same Wi-Fi? Guest Wi-Fi often blocks devices from seeing each other; use the phone hotspot. On Windows, allow Intercourse through the firewall on private networks |
| Phone keeps going offline | OnePlus: *App info → Battery usage* → allow background activity + auto launch; lock the app in Recent apps |
| Cursor won't move onto the phone | Phone locked? Accessibility switched off? Check the app's checklist |
| Phone copy didn't reach the PC | Tap **Send Clipboard** in the notification |
| Sound stutters | Use 5 GHz Wi-Fi/hotspot; move devices closer |
| Screen share is choppy | It adapts within a few seconds; to go lower at once press **Q** in the window (720 lines), or **SD** on the phone |
| Something is sharing and you want it off | PC: tray → **Stop Sharing…**; phone: the notification → **Stop** |

## Privacy in one line

Everything stays on your own network, encrypted, only between devices you paired yourself. Camera, mic and screen sharing ask first (unless you chose Always for that device) and always show while they're on.
