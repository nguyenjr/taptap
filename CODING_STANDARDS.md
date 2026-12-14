# Coding Standards

Read during review. These are judgement calls; mechanical rules belong in `cargo fmt`, `cargo clippy`, or CI.

## Layers

- `src/app.rs` maps events to commands and emits effects. It holds no state of its own; event routing stays here.
- State rules and per-session bookkeeping live in `src/overlay_state.rs`.
- Win32 fan-out lives in `src/main.rs` and its focused window modules (`settings_dialog.rs`, `status_window.rs`, `tray.rs`, `render_loop.rs`, `theme.rs`).
- Win32/UI-thread facts (hotkey registration results, capture in progress) stay as statics in `src/main.rs`; `overlay_state.rs` holds only the user-visible Overlay State plus failure-message dedup.

## Language

- Name domain concepts with the exact terms in `GLOSSARY.md`, in code and in user-visible text.
- Derive displayed shortcut text from `HOTKEYS_REGISTRY`; never repeat a hotkey label in a string literal.

## Tests

- Assert observable behaviour at the pre-agreed seams: emitted effects via `FakePlatform`, pure functions for user-visible strings and pixel blending.
- Keep GUI rendering, native control behaviour and placement verification manual; do not add desktop-dependent assertions to CI, including combo-box drop-down sizing.

## Documentation

- A change that alters a documented constant, release profile, table or user-visible behaviour updates its documentation (`AGENTS.md`, `README.md`, `GLOSSARY.md`, `docs/`) in the same change.

## Measurement

- Before/after numbers must come from the same instrumentation, and the numbers must record which instrument produced them. A mid-effort instrument change invalidates the comparison: remeasure the "before" or mark the numbers not comparable.
