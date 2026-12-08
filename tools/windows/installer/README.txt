Intercourse for Windows
=======================

Clipboard, one mouse and keyboard, sound, phone camera, files and screen
sharing across your own devices on the same Wi-Fi.

Install
  1. Unpack this zip anywhere.
  2. Double-click Install.cmd. No administrator rights are needed.
  3. When Windows asks, allow Intercourse on private networks.

Intercourse has no window: its icon sits in the notification area at the
right of the taskbar (look under the ^ arrow). Click it to add a device.
Install it on your other PCs too, and the Android app on your phone.

Update
  Unpack the new version and run Install.cmd again. Pairings are kept.

Uninstall
  Settings > Apps > Intercourse > Uninstall. Paired devices are remembered
  unless you run:  powershell -ExecutionPolicy Bypass -File
  "%LOCALAPPDATA%\Programs\Intercourse\uninstall.ps1" -Purge

Files in the folder
  intercourse.exe          the app (tray icon)
  intercourse-viewer.exe   camera and screen windows, and screen sharing
  intercourse-core.exe     command line: run "intercourse-core help"

A log is kept in %APPDATA%\Intercourse\intercourse.log.
