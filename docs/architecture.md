# Architecture

- `src/main.rs` — entrypoint and startup: module wiring, the overlay window, the low-level mouse hook, `Win32Platform` (the `Platform` impl and message loop), single-instance mutex `Local\TapTap_SingleInstance_Mutex` (second launch shows an "already running" message then exits), the UI-thread statics and `fn main`. The window-area code lives in the focused modules below.
- `src/settings_dialog.rs` — the Settings dialog: `SettingsDialog`, its native child controls, Global Hotkey capture, the `ID_*` control ids, `settings_wnd_proc` and `settings_intent` routing. `Win32Platform::handle_settings_message` in `main.rs` feeds it window messages.
- `src/status_window.rs` — the Presentation Mode status pill (`StatusWindow`): layered click-through window, DIB + GDI text rendered with tiny-skia, placed on the pointer's monitor at its DPI. `query_monitor_dpi_scale` / `monitor_dpi_scale` are the shared per-monitor DPI helpers.
- `src/tray.rs` — the tray icon and menu: `MenuBinding`/`MenuGroup`/`menu_bindings`, `TrayControls`, `create_tray_icon`, `menu_action`, `hotkey_from_wparam`.
- `src/render_loop.rs` — the render thread: `spawn_render_thread`/`run_render_thread`, frame pacing (`FrameDecision`, `frame_decision`, `blocking_timeout`, `TOPMOST_PERIOD`, `IDLE_BACKSTOP`), topmost upkeep (`assert_topmost`) and the `TAPTAP_PROFILE` frame profiler (`FrameProfiler`, `frame_summary`).
- `src/theme.rs` — `ThemeMode`/`ThemePalette`/`palette_for_mode`/`active_palette`, `resolve_theme_mode` (system dark mode and high contrast), the uxtheme ordinal helpers (`uxtheme_proc`, `allow_dark_mode`, `set_window_theme`, `set_title_bar_theme`) and `notify_user`/`notify_caption`.
- `src/overlay_state.rs` — Overlay State is the single authority for Active, Presentation Mode, Hand Style, Hand Size, Tap Effect, Click Sound, Volume and the hotkey map, plus per-session failure-notification bookkeeping; `snapshot()` / `apply(Command)` are its interface, with atomics hidden as implementation detail.
- `src/platform.rs` — `Platform` trait and `Event`/`Effect` enums are the seam; test-only `FakePlatform` lets logic be tested without Windows. State changes cross it as one `StateChanged` effect, not per-value writes; a control previewing a value (slider drag) emits `PreviewChanged`, which only wakes the render thread, and the final commit emits `StateChanged`.
- `src/app.rs` — maps events to commands and emits side effects; review rules live in `CODING_STANDARDS.md`.
- When adding or debugging native controls, notifications or UI, read `docs/notes/win32-ui-facts.md`.
- Hotkeys: `HOTKEYS_REGISTRY` in `platform.rs` is the single declaration of each Global Hotkey (action, `RegisterHotKey` id, settings-file key, display and tray label templates, default spec); `HOTKEYS`, `HOTKEY_IDS`, `HotkeyMap::default` and the settings-file keys are projections of its rows. A new/changed hotkey means editing one row, its command mapping in `app.rs` and the README table.
- Tray menu: `menu_bindings()` in `tray.rs` is the single source for item IDs, labels and `MenuAction`s (hand rows come from `HAND_STYLES`); `menu_action` is a table lookup with a direct unit test. Add menu items there.
- `src/hand_art.rs` is shared SVG markup: `#[path]`-included by `build.rs` (generates the .ico), rendered for the runtime hand (`physics_render.rs`) and tray icon (`tray.rs`). Edit it and all three change; no image assets. `HAND_STYLES` is the append-only registry (id, menu id, label, markup, silhouette, arm spec) for Classic/Gingerbread and future Hands — add a row, never reorder.
- `src/tap_effect.rs` is the append-only `TAP_EFFECTS` registry (id, menu id, label) for the Impact styles a Poke can draw — Comic and Winter today. Adding an effect means a row here plus a draw branch in `physics_render.rs`.
- `src/audio.rs` synthesizes all five WAVs in memory at startup (rodio, `wav` feature only); no audio assets. `CLICK_SOUNDS` in `settings.rs` is the append-only Click Sound registry (id, menu id, label, `wav` synthesis fn): `SoundPreset` is its index, so a new sound is a row there plus its synthesis function in `audio.rs`.
- `src/cursor.rs` swaps all 13 system cursors for a blank cursor and restores them on shutdown, panic, Ctrl-C and Ctrl-close; a hidden watchdog child process (`--restore-cursors`) restores them if the app is force-killed — don't leave cursors hidden while debugging.
- Settings: `%APPDATA%\taptap\settings.txt` (or `settings.txt` in cwd when `APPDATA` unset), `key=value` for `scale_pct`/`hand_style`/`tap_effect`/`sound`/`volume` and five `hotkey_*` entries in `<mods>:<vk>` decimal form; saved via temp file + rename. Scale clamps to 50–200, volume to 0–100.
- `src/error_log.rs` — release builds have no console, so failures are also appended to `%APPDATA%\taptap\taptap.log` (timestamp, short message, detail) and the log is capped at `MAX_LOG_BYTES` by dropping the oldest entries. `format_entry` and `append` are the pure/testable parts; `main.rs` supplies the timestamp and the failure sites.

## main.rs landmarks

`src/main.rs` is the startup shell; these names anchor what remains (grep for them rather than reading by line number):

- `InputEvent` / `HookContext` / `HOOK_STATE` / `WakeEvent` / `mouse_hook_proc` — the low-level mouse hook, the wake event and the position atomics it publishes.
- `ForegroundWatch` / `process_is_elevated` / `pause_input` / `Win32Platform::set_input_paused` — pausing while an elevated window is in front. `WM_APP_PAUSE_INPUT` / `WM_APP_RESUME_INPUT` are declared in `render_loop.rs`.
- `Win32Platform` (`next_event`, `emit`, `set_input_paused`, `handle_settings_message`, `apply_theme`), `impl Platform`, `HookGuard` and `register_hotkeys` — the `Platform` implementation and message loop.
- `HOTKEY_CAPTURE_ACTIVE` / `PRESENTATION_HOTKEY_REGISTERED` / `COMMON_CONTROLS` / `DpiMessage` — the UI-thread statics and the re-posted DPI message (kept here per `CODING_STANDARDS.md`).
- `SINGLE_INSTANCE_MUTEX` and `fn main` — startup, single instance, watchdog dispatch.

The other regions moved out a step at a time: `settings_dialog.rs` (Settings window), `status_window.rs` (Presentation Mode pill), `tray.rs` (tray icon and menu), `render_loop.rs` (render thread and pacing) and `theme.rs` (theme detection and notifications).
