Intercourse for Windows
=======================

Clipboard, one mouse and keyboard, sound, phone camera, files and screen
sharing across your own devices on the same Wi-Fi, or PCs joined by an
Ethernet cable.

Install
  1. Unpack this zip anywhere.
  2. Double-click Install.cmd.
  3. Windows asks once for an administrator's OK: choose Yes. It lets
     Intercourse work over an Ethernet cable between PCs, and type on this
     PC's lock screen from the PC on the other end of the cable. (No still
     installs everything else.)

Intercourse has no window: its icon sits in the notification area at the
right of the taskbar (look under the ^ arrow). Click it to add a device.
Install it on your other PCs too, and the Android app on your phone.

Update
  Unpack the new version and run Install.cmd again. Pairings are kept.

Ethernet cable between two PCs
  Plug one straight from PC to PC: no router needed, and the hotspot or Wi-Fi
  isn't needed for them either. Within a minute of plugging in, Windows gives
  each end an address and Intercourse moves the PCs on to the cable (the
  tray menu says "Connected by Cable"). Mouse, keyboard, sound, files and
  screens all go over it, with less delay. Pull it out and they carry on over
  Wi-Fi within a few seconds.

  Locked PC: over the cable, push the mouse on to it as usual and type its
  password or PIN on its lock screen. A small helper does that
  ("Intercourse lock screen helper" in Services, from C:\Program Files\Intercourse):
  it only acts while the PC is locked, never on administrator prompts.
  Over Wi-Fi a locked PC still has to be unlocked by hand.

Uninstall
  Settings > Apps > Intercourse > Uninstall. Paired devices are remembered
  unless you run:  powershell -ExecutionPolicy Bypass -File
  "%LOCALAPPDATA%\Programs\Intercourse\uninstall.ps1" -Purge

Files in the folder
  intercourse.exe          the app (tray icon)
  intercourse-viewer.exe   camera and screen windows, and screen sharing
  intercourse-core.exe     command line: run "intercourse-core help"

A log is kept in %APPDATA%\Intercourse\intercourse.log.
