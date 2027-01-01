# Architecture

- `src/main.rs` — entrypoint and startup: module wiring, the overlay window, the low-level mouse hook, `Win32Platform` (the `Platform` impl and message loop), single-instance mutex `Local\TapTap_SingleInstance_Mutex` (second launch posts `WM_APP_OPEN_SETTINGS` to focus the running instance's Settings window, falling back to an "already running" message if the window is not yet created), the UI-thread statics and `fn main`. The window-area code lives in the focused modules below.
- `src/settings_dialog/` (`mod.rs`, `layout.rs`, `render.rs`, `tests.rs`) — the Settings dialog: `SettingsDialog`, 96-DPI card layout/typography (`layout.rs`), `tiny-skia`/GDI/DIB rendering and Mica-aware subclasses (`render.rs`), Global Hotkey capture, `settings_wnd_proc`, `settings_intent` and `SettingsDialog::handle_message` routing (`mod.rs`), and unit/desktop tests (`tests.rs`).
- `src/status_window.rs` — the Presentation Mode status pill (`StatusWindow`): layered click-through window, DIB + GDI text, pill shape and text composite rendered with tiny-skia and GDI `DrawTextW`, placed on the pointer's monitor at its DPI and re-placed on `WM_DPICHANGED`. `pointer_monitor_placement`, `monitor_dpi_scale`, `create_top_down_dib` and `rounded_rect_path_at` are the shared per-monitor DPI / DIB / rounded-rect helpers.
- `src/tray.rs` — the tray icon and menu: `MenuBinding`/`MenuGroup`/`menu_bindings`, `TrayControls`, `create_tray_icon`, `menu_action`, `format_tray_tooltip` (live hover tooltip), and `tray_icon_opens_settings` (left-click opens Settings).
- `src/render_loop.rs` — the render thread: `spawn_render_thread`/`run_render_thread`, frame pacing (`FrameDecision`, `frame_decision`, `TopmostSchedule`, `TOPMOST_PERIOD`, `RIGHT_CLICK_TOPMOST_FOLLOWUPS`, `IDLE_BACKSTOP`), topmost upkeep (`reassert_topmost`, `assert_topmost_and_record`) and the `TAPTAP_PROFILE` frame profiler (`FrameProfiler`, `frame_summary`).
- `src/theme.rs` — `ThemeMode`/`ThemePalette`/`palette_for_mode`/`active_palette`, `resolve_theme_mode` (system dark mode and high contrast), system accent lookup (`AccentPalette` / `AccentColorMenu` / `DwmGetColorizationColor`), the uxtheme/DWM helpers (`uxtheme_proc`, `allow_dark_mode`, `set_window_theme`, `set_title_bar_theme`, `window_chrome_for_mode`, `apply_window_chrome`) and `notify_user`/`notify_caption`.
- `src/overlay_state.rs` — Overlay State is the single authority for Active, Presentation Mode, Show Hand, Hand Style, Hand Size, Tap Effect, Impact Intensity, Click Sound, Volume and the hotkey map, plus per-session failure-notification bookkeeping; `snapshot()` / `apply(Command)` are its interface, with atomics hidden as implementation detail.
- `src/platform.rs` — `Platform` trait and `Event`/`Effect` enums are the seam; test-only `FakePlatform` lets logic be tested without Windows. State changes cross it as one `StateChanged` effect, not per-value writes; a control previewing a value (slider drag) emits `PreviewChanged`, which only wakes the render thread, and the final commit emits `StateChanged`.
- `src/app.rs` — maps events to commands and emits side effects; review rules live in `CODING_STANDARDS.md`.
- When adding or debugging native controls, notifications or UI, read `docs/notes/win32-ui-facts.md`.
- Hotkeys: `HOTKEYS_REGISTRY` in `platform.rs` is the single declaration of each Global Hotkey (action, `RegisterHotKey` id, settings-file key, display and tray label templates, default spec); `HOTKEYS`, `HOTKEY_IDS`, `HotkeyMap::default` and the settings-file keys are projections of its rows. A new/changed hotkey means editing one row, its command mapping in `app.rs` and the README table.
- Tray menu: `menu_bindings()` in `tray.rs` is the single source for item IDs, labels and `MenuAction`s (hand rows come from `HAND_STYLES`); `menu_action` is a table lookup with a direct unit test. Add menu items there.
- `src/hand_art.rs` is shared SVG markup: `#[path]`-included by `build.rs` (generates the .ico), rendered for the runtime hand (`physics_render.rs`) and tray icon (`tray.rs`). Edit it and all three change; no image assets. `HAND_STYLES` is the append-only registry (id, menu id, label, markup, silhouette, arm spec) for Classic, Gingerbread, Kitsune, Ceramic, Foam Finger, and future Hands — add a row, never reorder.
- `src/tap_effect.rs` is the append-only `TAP_EFFECTS` registry (id, menu id, label) for the Impact styles a Tap can draw — Comic, Winter, Confetti, Sakura, and Ripple — and `ImpactIntensity` / `IMPACT_INTENSITIES` (Off, Low, Medium, High) for Impact Intensity scaling. Adding an effect means a row here plus a draw branch in `physics_render.rs`.
- `src/audio.rs` synthesizes all five Click Sounds into in-memory `SamplesBuffer`s at startup (rodio, `playback` feature only); no audio assets. `CLICK_SOUNDS` in `settings.rs` is the append-only Click Sound registry (id, menu id, label, `samples` synthesis fn): `SoundPreset` is its index, so a new sound is a row there plus its synthesis function in `audio.rs`.
- `src/cursor.rs` swaps all 13 system cursors for a blank cursor and restores them on shutdown, panic, Ctrl-C and Ctrl-close; a hidden watchdog child process (`--restore-cursors`) restores them if the app is force-killed — don't leave cursors hidden while debugging.
- Settings: `%APPDATA%\taptap\settings.txt` (or `settings.txt` in cwd when `APPDATA` unset), `key=value` for `show_hand`/`scale_pct`/`hand_style`/`tap_effect`/`impact_intensity`/`sound`/`volume` and six `hotkey_*` entries in `<mods>:<vk>` decimal form; saved via temp file + rename. Scale clamps to 50–200, volume to 0–100.
- `src/error_log.rs` — release builds have no console, so failures are also appended to `%APPDATA%\taptap\taptap.log` (timestamp, short message, detail) and the log is capped at `MAX_LOG_BYTES` by dropping the oldest entries. `format_entry` and `append` are the pure/testable parts; `main.rs` supplies the timestamp and the failure sites.
- `src/fs_util.rs` — shared file-system helpers: `app_data_dir()` (`%APPDATA%\taptap`) and `atomic_write` (temp file + rename with per-stage error reporting), used by `settings.rs` and `error_log.rs`.
- `src/test_support.rs` — `#[cfg(test)]`-only shared test helpers (`TempDir`).

## main.rs landmarks

`src/main.rs` is the startup shell; these names anchor what remains (grep for them rather than reading by line number):

- `InputEvent` / `HookContext` / `HOOK_STATE` / `WakeEvent` / `mouse_hook_proc` — the low-level mouse hook, the wake event and the position atomics it publishes.
- `ForegroundWatch` / `process_is_elevated` / `window_band` / `pause_input` / `Win32Platform::set_input_paused` — pausing while an elevated window or a higher Windows Z-order band window (Start Menu, Search, Quick Settings) is in front. `WM_APP_PAUSE_INPUT` / `WM_APP_RESUME_INPUT` are declared in `render_loop.rs`.
- `Win32Platform` (`next_event`, `emit`, `set_input_paused`, `apply_theme`), `impl Platform`, `HookGuard`, `WinEventHookGuard` (`EVENT_SYSTEM_MENUPOPUPSTART` / `EVENT_SYSTEM_FOREGROUND` immediate topmost upkeep) and `register_hotkeys` — the `Platform` implementation and message loop.
- `HOTKEY_CAPTURE_ACTIVE` / `PRESENTATION_HOTKEY_REGISTERED` / `OVERLAY_HWND` / `INPUT_PAUSED` / `COMMON_CONTROLS` — the UI-thread statics (kept here per `CODING_STANDARDS.md`). `WM_DPICHANGED` is forwarded from `settings_wnd_proc` and `wnd_proc` as `WM_APP + WM_DPICHANGED` so the message loop runs `relayout` / `StatusWindow::dpi_changed`; `WM_APP_POINTER_MONITOR_CHANGED` moves the visible status pill when the pointer crosses monitors.
- `SINGLE_INSTANCE_MUTEX` and `fn main` — startup, single instance, watchdog dispatch.

The other regions moved out a step at a time: `settings_dialog/` (Settings window), `status_window.rs` (Presentation Mode pill), `tray.rs` (tray icon and menu), `render_loop.rs` (render thread and pacing) and `theme.rs` (theme detection and notifications).

## settings_dialog landmarks

`src/settings_dialog/` splits Win32 routing, layout, rendering, and tests; `git grep` these symbols rather than reading whole files:

- `mod.rs`: `settings_wnd_proc` (synchronous `WM_DRAWITEM`/`WM_NOTIFY`/`CBN_DROPDOWN` and forwarded messages), `settings_intent` (`WM_COMMAND` notification routing), `SettingsDialog::handle_message` (async commands, sliders, Tab/Enter/Escape, hotkey capture), `SettingsDialog::relayout`, `SettingsDialog::commit_and_close`.
- `layout.rs`: `settings_control_specs` (96-DPI card and control geometry), `resolve_font_face` / `font_spec`, `edit_vertical_padding`, `center_window_in_work_area`, `control_tooltip_text`.
- `render.rs`: `render_cards_pixmap` (cached Mica card surface), `render_button_pixmap` / `button_style`, `render_toggle_pixmap`, `render_combo_pixmap` / `combo_face_style`, `render_trackbar_pixmap`, `is_edit_direct_dc_message` (buffered-paint Edit subclass).
- `tests.rs`: `#[cfg(test)]` unit tests and `settings_edit_vertical_centering_probe` (`--ignored` desktop probe).

## Adding a Hand Style or Tap Effect

- Append a row to `HAND_STYLES` (`src/hand_art.rs`) or `TAP_EFFECTS` (`src/tap_effect.rs`); never reorder existing rows.
- Implement the matching `*_markup` / `*_silhouette` (keeping the fingertip anchored at `(90, 22)` inside `240×320` and matching **Classic**'s visual scale) or `draw_*_burst` branch in `src/physics_render.rs`.
- Update `GLOSSARY.md`, `README.md` (including counts/prose such as `"All five effects"`), and this file in the same change.
- For visual mockups, include **Classic** at 1:1 scale alongside candidate variations before writing Rust.
