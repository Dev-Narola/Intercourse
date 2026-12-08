# Intercourse — Docs

Planning documents for the cross-device system.

| Document | Read it for | Audience |
|---|---|---|
| [PRD](PRD.md) | What we're building and why: goals, scenarios, requirements with priorities, limits, milestones | Owner, builder |
| [Tech stack & architecture](TECH_STACK_AND_ARCHITECTURE.md) | How it works: stack choices, processes, protocol, pairing, per-feature designs, security, budgets | Builder |
| [UI/UX design](UI_UX_DESIGN.md) | What it looks like: surfaces, screens (wireframes), flows, copy, visual tokens, accessibility | Owner, builder |
| [User TL;DR](USER_TLDR.md) | How to set it up and use it day to day, on one page | Anyone using it |

**Status (2026-12-08):** PRD and architecture at v0.2, UI/UX at v0.3 (Apple-inspired premium look); stack accepted (Rust core + Flutter UI + Kotlin Android services); product name **Intercourse**. Building has started.

**Now:** M0/M1 on the **4 GB desktop** (Windows 10). The Rust core builds with the light `x86_64-pc-windows-gnu` toolchain on D: (no Visual Studio), two compile jobs at a time. The Flutter Windows build needs MSVC, so it moves to the laptop (Windows 11, 8 GB) when it's back; until then the desktop runs the tray-only core. See [architecture §14](TECH_STACK_AND_ARCHITECTURE.md#14-development-environment-and-build).
