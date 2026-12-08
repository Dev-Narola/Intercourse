# Intercourse — Docs

Planning documents for the cross-device system.

| Document | Read it for | Audience |
|---|---|---|
| [PRD](PRD.md) | What we're building and why: goals, scenarios, requirements with priorities, limits, milestones | Owner, builder |
| [Tech stack & architecture](TECH_STACK_AND_ARCHITECTURE.md) | How it works: stack choices, processes, protocol, pairing, per-feature designs, security, budgets | Builder |
| [UI/UX design](UI_UX_DESIGN.md) | What it looks like: surfaces, screens (wireframes), flows, copy, visual tokens, accessibility | Owner, builder |
| [User TL;DR](USER_TLDR.md) | How to set it up and use it day to day, on one page | Anyone using it |

**Status (2026-12-08):** PRD and architecture at v0.2, UI/UX at v0.3 (Apple-inspired premium look); stack: Rust core + Flutter UI + Kotlin Android services; product name **Intercourse**.

**Built:** every feature (F1–F7) on **Windows** (tray app, `intercourse-viewer.exe` for camera and screens, installer zip from `tools\windows\package.ps1`) and on **Android** (Flutter app, Kotlin services for camera, screen and accessibility). Built on the **4 GB desktop** (Windows 10) with the light `x86_64-pc-windows-gnu` toolchain on D: (no Visual Studio), two compile jobs at a time; see [architecture §14](TECH_STACK_AND_ARCHITECTURE.md#14-development-environment-and-build).

**Not yet:** the APK build (waits for the Android SDK licenses to be accepted), Linux, the phone camera as a webcam inside other apps, controlling a device from its screen viewer, and the Flutter desktop UI (the PCs use the tray menu).
