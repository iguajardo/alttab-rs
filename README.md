# alttab-rs

Lightweight native macOS window switcher written in Rust using `objc2`, CoreGraphics, `SkyLight` (loaded dynamically at runtime), Accessibility, and `ScreenCaptureKit`.

## Features
- Cross-Space (multi-desktop) window discovery and MRU switching.
- Live hardware-accelerated window thumbnails (`SkyLight` primary, `ScreenCaptureKit` fallback).
- Single-window & cross-Space raising via AltTab's `SLPS` + `AXRaise` sequence.
- General ghost/helper window filtering (`SLSWindowIterator*` + `AXRole`/`AXSubrole`).
- Native floating non-activating `NSPanel` HUD (~30–40 MB RAM).
- Ghostty-style layered TOML config and lock-free live hot-reload.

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

Logs are written to `/tmp/alttab-rs.log`.

## Development & Tests
```bash
cargo clippy --all-targets -- -D warnings
cargo test --lib
cargo test --test macos_integration -- --nocapture
```
