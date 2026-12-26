# TapTap

**TapTap** is a lightweight, high-performance animated mouse cursor overlay for Windows. Built in native Rust with the Win32 API, it pairs a spring-driven cartoon hand (or your normal Windows cursor) with selectable tap effects, adjustable impact intensity, and synthesized click sounds.

![TapTap Demo](docs/assets/taptap-demo.gif)

---

## Hand Styles

| Classic | Gingerbread | Kitsune | Ceramic | Foam Finger |
| :---: | :---: | :---: | :---: | :---: |
| <img src="docs/assets/hand-classic.png" alt="Classic Hand" width="150" /> | <img src="docs/assets/hand-gingerbread.png" alt="Gingerbread Hand" width="150" /> | <img src="docs/assets/hand-kitsune.png" alt="Kitsune Hand" width="150" /> | <img src="docs/assets/hand-ceramic.png" alt="Ceramic Hand" width="150" /> | <img src="docs/assets/hand-foam.png" alt="Foam Finger Hand" width="150" /> |

- **Classic** (default) — cartoon gloved hand with crisp outlines and knuckle detail.
- **Gingerbread** — cookie hand with a piped icing cuff.
- **Kitsune** — fox-inspired paw with a tufted wrist.
- **Ceramic** — smooth porcelain-styled hand with a rounded palm silhouette.
- **Foam Finger** — oversized cheering foam hand silhouette.

All five styles share the same pointer hotspot and proportions.

---

## Tap Effects

The Impact drawn on every Tap is selectable:

| Comic | Winter | Confetti | Sakura | Ripple |
| :---: | :---: | :---: | :---: | :---: |
| <img src="docs/assets/effect-comic.png" alt="Comic Tap Effect" width="150" /> | <img src="docs/assets/effect-winter.png" alt="Winter Tap Effect" width="150" /> | <img src="docs/assets/effect-confetti.png" alt="Confetti Tap Effect" width="150" /> | <img src="docs/assets/effect-sakura.png" alt="Sakura Tap Effect" width="150" /> | <img src="docs/assets/effect-ripple.png" alt="Ripple Tap Effect" width="150" /> |

- **Comic** (default) — tapered comic rays with staggered timing and a shockwave arc.
- **Winter** — outlined six-arm snowflakes with chevron branches and a frost ring.
- **Confetti** — tumbling outlined rectangles, triangles, and curved ribbons with a gravity drop.
- **Sakura** — outlined cherry-blossom petals swaying and drifting gently downward.
- **Ripple** — concentric inked rings expanding smoothly with tiny splash droplets.

All five effects scatter in every direction, and Combo Heat grows their count, size, travel distance, and colour. **Impact Intensity** (`Off`, `Low`, `Medium` default, or `High`) scales the Impact on top of Combo Heat without changing Hand animation or Click Sound.

---

## Features

- **Transparent click-through overlay** — renders above applications and right-click context menus without blocking the input underneath.
- **Spring-driven animation** — damped oscillators drive translation, wrist tilt, and scaling. Rapid clicks compound combo heat, winding the hand up for harder strikes.
- **Tap effects** — Comic (tapered rays, staggered bursts, shockwave arcs), Winter (outlined six-arm snowflakes with chevron branches, centre dots, and a frost ring), Confetti (tumbling rectangles, triangles, and ribbons), Sakura (swaying cherry-blossom petals), or Ripple (concentric inked rings and splash droplets), with selectable Impact Intensity (`Off`, `Low`, `Medium` default, or `High`). Bursts scatter in every direction, and combo heat grows their count, size, travel distance, and colour.
- **Procedural audio** — five built-in click sounds (Wood Knock, Click, Bell, balloon-pop Pop, and Jingle Bell) generated in memory with no asset files. Combo heat raises pitch and intensity; volume runs from Off to 100%.
- **Presentation Mode** — while the overlay is Active, suppresses left and right mouse clicks globally while keeping the animation and sound, so you can point at screen elements without activating them. Middle-click, the back/forward buttons, and scrolling are not suppressed. A status line at the bottom-right of the screen shows while Presentation Mode is suppressing clicks and names the exit hotkey.
- **Show Hand toggle** — keep the Hand visible, or switch it off to use the normal Windows System Cursor while still enjoying Impact effects and Click Sound.
- **Customizable hand size** — presets (75%, 100%, 135%, 175%) plus 10% steps, clamped to 50–200%.
- **Hand styles** — Classic, Gingerbread, Kitsune, Ceramic, and Foam Finger, with the same geometry and hotspot.
- **Robust failsafes** — restores the system cursors on exit, crash, or emergency termination.
- **Single-instance enforcement** — a global OS mutex guarantees only one instance runs; launching TapTap again focuses the running instance's Settings window.
- **Per-monitor DPI scaling** — keeps the hand correctly sized on mixed-DPI displays.
- **Persisted settings** — Show Hand, hand size, hand style, tap effect, impact intensity, click sound, and volume survive restarts.
- **Settings window** — Windows 11-inspired compact two-column four-card layout (**Hand**, **Tap Effect**, **Sound**, **Global Hotkeys**) that fits standard laptop displays without clipping, with Light, Dark, and High Contrast Windows Themes, live system accent color, Windows 11 Mica backdrop (solid fallback on Windows 10), hover tooltips, `Escape` to close, and live visual/audio previews.

---

## Global Hotkeys

These are the default bindings; each can be changed in the Settings window.

| Global Hotkey | Action |
| --- | --- |
| `Ctrl + Shift + M` | Toggle the overlay Active / Inactive (restores the system cursor) |
| `Ctrl + Shift + P` | Toggle Presentation Mode (blocks left and right clicks while keeping animation and sound) |
| `Ctrl + Shift + H` | Toggle Show Hand (keep the normal System Cursor visible while Impact and Click Sound stay active) |
| `Ctrl + Shift + =` | Increase hand size by 10% |
| `Ctrl + Shift + -` | Decrease hand size by 10% |
| `Ctrl + Shift + Q` | Emergency quit and cursor restore |

---

## System Tray

Hover the tray icon to see the current Overlay State (Active/Inactive/Presentation Mode, Hand Style, Hand Size, Tap Effect, and Volume). Left-click the tray icon to open the Settings window directly, or right-click it to:

- Toggle Active, Presentation Mode, and Show Hand.
- Choose a hand size from the presets or the 10% increase/decrease items.
- Choose a Hand Style: Classic, Gingerbread, Kitsune, Ceramic, or Foam Finger.
- Choose a Tap Effect (Comic, Winter, Confetti, Sakura, or Ripple) and its Impact Intensity (Off, Low, Medium (Default), or High).
- Choose a Click Sound: Wood Knock, Click, Bell, Pop, or Jingle Bell.
- Choose a Volume: Off, Quiet (25%), 50%, 75%, or 100%. `Off` replaces the old Mute Audio item.
- Open the Settings window.
- Quit.

While the overlay is Active, Presentation Mode deliberately suppresses left and right mouse clicks across the desktop, so the tray cannot be used while it is on — use the hotkeys to leave that state or quit. Middle-click, the back/forward buttons, and scrolling are not suppressed. Toggling the overlay Inactive ends click suppression. If the Global Hotkey for Presentation Mode could not be registered, Presentation Mode turns itself off so the mouse stays usable.

Some windows run elevated (Task Manager, an administrator console), where Windows does not deliver mouse input aimed at them to TapTap's hook, and some Windows shell surfaces (Start Menu, Search, Quick Settings, Notification Center) sit in protected Z-order bands that Windows always draws above normal desktop overlays. While one of them is in front TapTap pauses: it restores the System Cursor and hides the Overlay until a normal window returns to the front. Global Hotkeys keep working during the pause.

---

## Settings

Show Hand, hand style, tap effect, impact intensity, hand size, click sound, and volume are saved to `%APPDATA%\taptap\settings.txt` (or `settings.txt` in the current directory if `APPDATA` is unset). The file uses simple `key=value` lines:

```text
show_hand=true
scale_pct=100
hand_style=classic
tap_effect=comic
impact_intensity=medium
sound=wood
volume=100
hotkey_toggle_active=6:77
hotkey_toggle_presentation=6:80
hotkey_toggle_hand=6:72
hotkey_quit=6:81
hotkey_scale_up=6:187
hotkey_scale_down=6:189
```

Missing or invalid values fall back to the defaults (`true`, `100`, `classic`, `comic`, `medium`, `wood`, `100`, and the default hotkeys); unknown keys are ignored. `show_hand` accepts `true` or `false`; `hand_style` accepts `classic`, `gingerbread`, `kitsune`, `ceramic`, or `foam`; `tap_effect` accepts `comic`, `winter`, `confetti`, `sakura`, or `ripple`; `impact_intensity` accepts `off`, `low`, `medium`, or `high`; `sound` also accepts `jingle`. Set `volume=0` (or pick **Off** in the tray) for silence. Hotkey values are `<modifiers>:<virtual-key>` in decimal, where modifiers are Alt `1`, Control `2`, Shift `4` and Win `8` combined; the Settings window writes these for you.

### Troubleshooting

Release builds run without a console, so failures also leave a record in `%APPDATA%\taptap\taptap.log` (next to `settings.txt`; `taptap.log` in the current directory if `APPDATA` is unset). Each line has a local timestamp, the short message shown in the error box, and the details the box leaves out: file paths, OS error text, and the Global Hotkey that could not be registered. The log is capped at 64 KB; the oldest entries are dropped first. Attach it to a bug report when something fails.

---

## Building from Source

### Prerequisites

- Rust toolchain via [rustup](https://rustup.rs/); the version is pinned in `rust-toolchain.toml` (1.100.0) and installed automatically
- MSVC toolchain on Windows (`rc.exe` is needed by `build.rs` for the embedded icon)
- Cargo (bundled with Rust)

### Compilation Steps

1. Clone the repository:

```bash
git clone https://github.com/nguyenjr/taptap.git
cd taptap
```

2. Build the release binary (speed optimizations, LTO and embedded Windows resources/icon):

```bash
cargo build --release
```

3. Find the standalone executable at:

```text
target\release\taptap.exe
```

Release builds run without a console window.

---

## Releasing

Releases are published automatically when a version tag is pushed:

```bash
git tag -a v0.2.0 -m "Release 0.2.0"
git push origin v0.2.0
```

The `release` workflow builds `taptap.exe` and attaches it to a GitHub Release with generated notes. Tag only commits that have passed CI on `main`.
