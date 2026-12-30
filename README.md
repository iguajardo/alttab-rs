# alttab-rs

Lightweight native macOS window switcher written in Rust using `objc2`, CoreGraphics, `SkyLight` (loaded dynamically at runtime), Accessibility, and `ScreenCaptureKit`.

## Features
- Cross-Space (multi-desktop) window discovery and MRU switching.
- Live hardware-accelerated window thumbnails (`SkyLight` primary, `ScreenCaptureKit` fallback).
- Single-window & cross-Space raising via AltTab's `SLPS` + `AXRaise` sequence.
- General ghost/helper window filtering (`SLSWindowIterator*` + `AXRole`/`AXSubrole`).
- Native floating non-activating `NSPanel` HUD (`~11–20 MB` physical footprint, `0` idle wakeups/s).
- Ghostty-style layered TOML config and lock-free live hot-reload.

## Resource Footprint
Measured on macOS arm64 (LaunchAgent daemon, ~11h continuous uptime):
- **Memory (`phys_footprint`)**: `~11 MB` at startup, `~19 MB` after ~11h of real usage (`23 MB` peak, `~160 KB` `IOSurface` virtual backing via 2× Retina thumbnail downscaling).
- **CPU & Power**: `0.0%` CPU in idle, **`0` idle wakeups/s**, `0.0` power impact (`6.3s` total CPU time over ~11h).
- **Threads**: `6` steady-state threads (`SIGHUP` and toast auto-hide run via libdispatch with zero extra threads; thumbnail capture uses a single lazy `Condvar`-parked worker).
- **Binary size**: `~927 KB` release binary linking 8 macOS frameworks.
- **Disk logs**: Single-destination `/tmp/alttab-rs.log` with automatic 512 KB rotation (`/tmp/alttab-rs.log.old`).

## Build, Sign & Install
Create the persistent local code-signing certificate once per Mac (preserves macOS Accessibility & Screen Recording permissions across rebuilds):
```bash
bash scripts/setup-cert.sh
```

Then build, sign, and install `AltTabRS.app`:
```bash
bash scripts/bundle.sh
```
Builds the release binary, signs `AltTabRS.app` with the local persistent certificate `AltTabRS Local Dev` (`--options runtime`), verifies the signature, and installs it to `~/Applications/AltTabRS.app`.

## Config Hierarchy (lowest → highest precedence, layered merge)
1. `/etc/alttab-rs/config.toml`
2. `$XDG_CONFIG_HOME/alttab-rs/config.toml` (or `~/.config/alttab-rs/config.toml`)
3. `~/Library/Application Support/alttab-rs/config.toml`
4. `~/Library/Application Support/com.local.alttab-rs/config.toml`
5. `$ALTTAB_RS_CONFIG` (if set)

Inspect active hierarchy and effective config:
```bash
~/Applications/AltTabRS.app/Contents/MacOS/alttab-rs --show-config
```

## Live Hot-Reload (no rebuild or restart)
- **Globally:** `hold_modifier + ⇧ + .` (default: **`⌘+⇧+.`**)
- **While HUD is open:** `hold_modifier + .` (default: **`⌘+.`**)
- **Terminal:** `kill -HUP $(pgrep -x alttab-rs)` (or `alttab-reload`)

Logs are written to `/tmp/alttab-rs.log` (auto-rotated at 512 KB to `/tmp/alttab-rs.log.old`).

## Development & Tests
```bash
cargo clippy --all-targets -- -D warnings
cargo test --lib
cargo test --test macos_integration -- --nocapture
```
