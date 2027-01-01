# Coding Standards

Read during review. These are judgement calls; mechanical rules belong in `cargo fmt`, `cargo clippy`, or CI.

## Layers

- `src/app.rs` maps events to commands and emits effects. It holds no state of its own; event routing stays here.
- State rules and per-session bookkeeping live in `src/overlay_state.rs`.
- Win32 fan-out lives in `src/main.rs` and its focused window modules (`settings_dialog/`, `status_window.rs`, `tray.rs`, `render_loop.rs`, `theme.rs`).
- Win32/UI-thread facts (hotkey registration results, capture in progress) stay as statics in `src/main.rs`; `overlay_state.rs` holds only the user-visible Overlay State plus failure-message dedup.
- Match explicit `WM_COMMAND` notification codes (`BN_CLICKED`, `CBN_SELCHANGE`, `EN_KILLFOCUS`) rather than catch-all control-ID arms; when a `wnd_proc` handles a message synchronously, remove any duplicate async handler in the message loop.
- Reuse shared Win32 and `tiny-skia` helpers (`theme.rs` font lookup, `cursor.rs` `wide_text`, `status_window.rs` DIB/DPI/`rounded_rect_path_at`) instead of duplicating them in window modules.

## Language

- Name domain concepts with the exact terms in `GLOSSARY.md`, in code and in user-visible text.
- Derive displayed shortcut text from `HOTKEYS_REGISTRY`; never repeat a hotkey label in a string literal.

## Tests

- Assert observable behaviour at the pre-agreed seams: emitted effects via `FakePlatform`, pure functions for user-visible strings and pixel blending.
- Keep GUI rendering, native control behaviour and placement verification manual; do not add desktop-dependent assertions to CI, including combo-box drop-down sizing.
- When trimming physics/render tests, keep `dt` fixed (step multiple times and sample frames) rather than enlarging `dt`, and verify a deleted test is not the sole coverage for a pure helper.

## Documentation

- A change that alters a documented constant, release profile, table or user-visible behaviour updates its documentation (`AGENTS.md`, `README.md`, `GLOSSARY.md`, `docs/`) in the same change.

## Measurement

- Before/after numbers must come from the same instrumentation, and the numbers must record which instrument produced them. A mid-effort instrument change invalidates the comparison: remeasure the "before" or mark the numbers not comparable.
- After editing `.github/workflows/checks.yml`, compare CI wall time on a warm `rust-cache` run (new or renamed jobs hit a cold cache on their first run because `Swatinem/rust-cache@v2` keys by job ID).
