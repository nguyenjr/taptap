# taptap

Windows-only Rust app: Win32 overlay driven by the `windows` 0.58 crate. Requires Windows + MSVC toolchain pinned in `rust-toolchain.toml` (`winresource` in `build.rs` needs `rc.exe`). No rustfmt/clippy config, no `tests/`.

## Commands

- One-time setup: `git config core.hooksPath .githooks` enables `.githooks/pre-push`, which rejects direct pushes to `main`.
- `cargo build --release` — shippable binary at `target\release\taptap.exe`. Release enables `windows_subsystem = "windows"` (no console) and speed optimization (`opt-level = 3`), with LTO, `codegen-units = 1` and strip.
- `cargo run` / `cargo build` — debug keeps a console. `Effect::Notify` shows user-visible messages in a message box; debug builds also print failures to `eprintln!`.
- `cargo test` — all tests are inline `#[cfg(test)] mod tests` in `src/*.rs`; there are no integration tests.
  - `cargo test app::tests` — pure state-machine tests via `FakePlatform`; no GUI needed.
  - `cargo test settings::tests` — temp-dir files, safe.
  - `cargo test menu_quit_event_is_delivered_on_the_first_message` (`main.rs`) — real tray/message-loop test; needs a desktop session and posts `WM_QUIT` after 300 ms, so it can hang headless.
- Run `powershell -File scripts/check.ps1` for the full local check sequence (fmt, clippy, tests minus the desktop-only test, release build). `cargo fmt` / `cargo clippy` use tool defaults (no config files); `.github/workflows/checks.yml` runs those checks plus `cargo audit` and the desktop test in a separate 5-minute job.
- Content search: use the grep tool; `rg` is not installed on this host.
- PowerShell quirk: piped `cargo`/`git`/`gh` output can show `NativeCommandError` and a false exit code even when the command succeeded; trust `$LASTEXITCODE` or redirect to a file.
- Pushing a `v*` tag runs `.github/workflows/release.yml`, which builds and publishes `taptap.exe` as a GitHub Release.

## Architecture

- `src/main.rs` — entrypoint and all Win32: layered window, Presentation Mode status window, Settings dialog, low-level mouse hook, tray menu, render thread, message loop, single-instance mutex `Local\TapTap_SingleInstance_Mutex` (second launch shows an "already running" message then exits).
- `src/overlay_state.rs` — Overlay State is the single authority for Active, Presentation Mode, Hand Style, Hand Size, Tap Effect, Click Sound, Volume and the hotkey map, plus per-session failure-notification bookkeeping; `snapshot()` / `apply(Command)` are its interface, with atomics hidden as implementation detail.
- `src/platform.rs` — `Platform` trait and `Event`/`Effect` enums are the seam; test-only `FakePlatform` lets logic be tested without Windows. State changes cross it as one `StateChanged` effect, not per-value writes.
- `src/app.rs` — maps events to commands and emits side effects; review rules live in `CODING_STANDARDS.md`.
- When adding or debugging native controls, notifications or UI, read `docs/notes/win32-ui-facts.md`.
- Hotkeys: `HOTKEYS` and `HOTKEY_IDS` in `platform.rs` fix action order and IDs; `HOTKEY_BINDINGS` in `main.rs` holds display-label templates; registered bindings come from the hotkey map in `settings.rs`. A new/changed hotkey means editing those tables in the same order, the map defaults, `app.rs` mapping and the README table.
- Tray menu: `menu_bindings()` in `main.rs` is the single source for item IDs, labels and `MenuAction`s (hand rows come from `HAND_STYLES`); `menu_action` is a table lookup with a direct unit test. Add menu items there.
- `src/hand_art.rs` is shared SVG markup: `#[path]`-included by `build.rs` (generates the .ico), rendered for the runtime hand (`physics_render.rs`) and tray icon (`main.rs`). Edit it and all three change; no image assets. `HAND_STYLES` is the append-only registry (id, menu id, label, markup, silhouette, arm spec) for Classic/Gingerbread and future Hands — add a row, never reorder.
- `src/tap_effect.rs` is the append-only `TAP_EFFECTS` registry (id, menu id, label) for the Impact styles a Poke can draw — Comic and Winter today. Adding an effect means a row here plus a draw branch in `physics_render.rs`.
- `src/audio.rs` synthesizes all five WAVs in memory at startup (rodio, `wav` feature only); no audio assets.
- `src/cursor.rs` swaps all 13 system cursors for a blank cursor and restores them on shutdown, panic, Ctrl-C and Ctrl-close; a hidden watchdog child process (`--restore-cursors`) restores them if the app is force-killed — don't leave cursors hidden while debugging.
- Settings: `%APPDATA%\taptap\settings.txt` (or `settings.txt` in cwd when `APPDATA` unset), `key=value` for `scale_pct`/`hand_style`/`tap_effect`/`sound`/`volume` and five `hotkey_*` entries in `<mods>:<vk>` decimal form; saved via temp file + rename. Scale clamps to 50–200, volume to 0–100.

## Agent workflows

- Before committing, create a fresh `feature/<slug>` branch; never commit onto another feature's branch. Push that branch and merge it into `main`; never push directly to `main`.
- Run `gh auth switch --user nguyenjr` before `gh pr` or release commands.
- Issues/specs live under `.scratch/<feature-slug>/`: `spec.md` plus one `issues/NN-slug.md` per ticket, numbered from 01. `.scratch/` is gitignored — these files are local-only. See `docs/agents/issue-tracker.md`.
- Triage `Status:` roles: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`. See `docs/agents/triage-labels.md`.
- Before domain work, follow `docs/agents/domain.md`.
