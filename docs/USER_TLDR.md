# Intercourse — TL;DR

> **Planned behaviour.** The app isn't built yet; this is how it will work. Details: [PRD](PRD.md).

All your devices (Windows PCs, Linux PC, Android phones) act like **one setup**:

| You do | You get |
|---|---|
| Copy text anywhere | Paste it on any other device (only the latest copy is sent) |
| Push the mouse off the screen edge | The cursor moves onto the laptop or **phone**, and your keyboard types there |
| Connect earbuds to the phone or laptop | Sound from your other PCs plays in your earbuds |
| Start a call on the desktop | Your **phone is the camera and mic** |
| Drop a file on a device | It's in that device's `Downloads/Intercourse` |
| Click "View screen" | See any device's screen on another device |

It runs quietly in the background, uses very little memory, needs no root and no account, and never leaves your own network.

---

## Setup (once per device, about 3 minutes)

1. **Install** the app: Windows installer, Linux package, or the Android APK.
2. **Same network:** put all devices on the same Wi-Fi, **or** turn on your phone's hotspot and connect the others to it.
3. **Pair:**
   - Open the app; your other devices appear.
   - Tap **Pair**.
   - Check that the **6-digit code is the same on both screens**, then tap **Confirm** on both.
4. **Phone only:** follow the checklist in the app:
   - Notifications → Allow
   - Battery → **Unrestricted**. On your OnePlus: *App info → Battery usage* → turn on **Allow background activity** and **Allow auto launch**, then lock Intercourse in Recent apps (long-press its card → Lock).
   - Local network → Allow (only asked on Android 17 and newer)
   - Accessibility → **Intercourse control** → On. If Android says it's restricted: *Settings → Apps → Intercourse → ⋮ → Allow restricted settings*, then try again.
   - Camera and mic → allowed the first time you use them
5. **On your main PC:** open **Arrange** and drag the laptop and phone next to your screen, where you want the cursor to cross.

Optional, once:
- **Laptop (Windows 11):** to use the phone mic in Zoom/Meet, install **VB-CABLE** (free). The phone camera needs nothing extra.
- **Linux:** to use the phone camera inside other apps, install **v4l2loopback**.

## Everyday use

### Clipboard
- Just copy and paste.
- PC → phone is automatic.
- Phone → PC is automatic in most apps. If a copy didn't arrive, tap **Send clipboard** in the Intercourse notification (or its Quick Settings tile).
- Passwords copied from password managers are never sent.

### Mouse and keyboard

| Shortcut | What it does |
|---|---|
| Move past a screen edge | Go to the device next to it |
| `Ctrl+Alt+Shift+←/→/↑/↓` | Jump to the device in that direction |
| `Ctrl+Alt+Shift+H` | Come back to your home PC |
| `Scroll Lock` | Keep the cursor on the current device |
| `Ctrl+Alt+Shift+Esc` | **Stop all** control and sharing |

**On the phone:**

| On the PC | On the phone |
|---|---|
| Click | Tap |
| Hold click | Long press |
| Click and drag | Swipe / drag |
| Scroll wheel | Scroll |
| Right click or `Esc` | Back |
| Middle click or `Win` key | Home |
| `Alt+Tab` | Recent apps |
| Type | Text goes into the selected box (Android 13+) |
| `Ctrl+A / C / X / V` | Select all / copy / cut / paste |

**Locked device?** The cursor won't go onto a locked phone or PC. You'll see "Unlock ‹device› first". Unlock it by hand, then move the cursor again.

### Sound
- Open **Sound** and pick **Sound plays on: ‹the device with your earbuds›**.
- That PC's speakers go quiet; its sound now plays in your earbuds.
- Connect earbuds to another device and the app asks **"Play all sound here?"**
- **Stop** sends sound back to each PC's own speakers.

### Phone camera and mic
- On the PC, open **Camera & Mic**, choose **From: Phone**, and pick front/back camera and quality.
- To watch it in Intercourse: click **Open viewer**.
- To use it in Zoom/Meet on the laptop: choose **Intercourse Camera** as the camera there.
  - For the mic: choose **CABLE Output** (Windows), or **Intercourse Mic** on Linux.
- On the desktop (no camera), open the **viewer** to see and hear the phone.
- The phone can be locked or have its screen off once streaming starts. Keep it on the charger for long calls.
- Stop from the PC, or from the phone's notification.

### Files
- **From a PC:** drag files onto a device in the app (or right-click → **Send to → Intercourse** on Windows).
- **From the phone:** Share → **Intercourse** → pick the device.
- Files arrive in `Downloads/Intercourse`, with a notification and an **Open** button.

### Screen share
- Click a device → **View screen**.
- On a phone, Android asks **"Start sharing?"** every time. Tap **Start**.
- On newer Android versions, phone sharing stops when the phone locks.

### No Wi-Fi?
- Turn on your phone's **hotspot** and connect the PCs to it once; after that they rejoin by themselves.
- Traffic between your devices on the hotspot **doesn't use mobile data**.
- Two phones: one makes the hotspot, the other joins it.

## What it can't do

- The phone **can't receive** a camera or mic for its own apps. It can only *send* its camera and mic.
- A mouse plugged into the **phone** can't control the PCs. Use the PC's mouse.
- It won't unlock devices for you.
- Phone calls can't be routed to your earbuds on another device.
- Netflix-style protected video shows black in screen share.
- Sound arrives a little late, especially through Bluetooth earbuds. Fine for music; a video playing on a *different* device will be slightly out of sync.
- Banking and other secure apps may block taps and screen capture.
- If you turn on Android 17 **Advanced Protection**, phone control and automatic phone→PC clipboard stop. Everything else keeps working.

## Quick fixes

| Problem | Fix |
|---|---|
| Device doesn't appear | Same Wi-Fi? Guest Wi-Fi often blocks devices from seeing each other; use the phone hotspot or **Add by IP**. On Windows, allow Intercourse through the firewall |
| Phone keeps going offline | OnePlus: *App info → Battery usage* → allow background activity + auto launch; lock the app in Recent apps |
| Cursor won't move onto the phone | Phone locked? Accessibility switched off? Check the app's checklist |
| Phone copy didn't reach the PC | Tap **Send clipboard** in the notification |
| Sound stutters | Use 5 GHz Wi-Fi/hotspot; move devices closer |
| Camera not listed in Zoom/Meet | Start the phone camera in Intercourse first, then restart the call app |
| Something is sharing and you want it off | Tray icon → **Stop all**, the phone notification → **Stop**, or `Ctrl+Alt+Shift+Esc` |

## Privacy in one line

Everything stays on your own network, encrypted, only between devices you paired yourself. Camera, mic and screen sharing always ask first and always show while they're on.
