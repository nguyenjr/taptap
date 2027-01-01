# taptap

Windows-only Rust app: Win32 overlay driven by the `windows` 0.58 crate. Requires Windows + MSVC toolchain pinned in `rust-toolchain.toml` (`winresource` in `build.rs` needs `rc.exe`). No rustfmt/clippy config, no `tests/`.

## Commands

- One-time setup: `git config core.hooksPath .githooks` (enables `.githooks/pre-commit` and `.githooks/pre-push` to protect `main`) and `git config fetch.prune true` (auto-prunes deleted remote branches).
- `cargo build --release` — shippable binary at `target\release\taptap.exe` (`windows_subsystem = "windows"`, no console). `cargo run` / `cargo build` keep a console and print failures to `eprintln!` alongside `Effect::Notify`.
- `cargo test` — unit tests under `src/`. `cargo test app::tests` (pure `FakePlatform` state machine) and `cargo test settings::tests` (temp-dir files) need no GUI. `menu_quit_event_is_delivered_on_the_first_message` (`tray.rs`) needs a desktop session and can hang headless.
- `powershell -File scripts/check.ps1` — full local check sequence (fmt, clippy, non-desktop tests, release build). Pass `-Desktop` when changing audio, tray, cursor, or Settings dialog code in a desktop session to also run the tray test and `--ignored` GUI/audio probes.
- Tooling sandbox: `cargo fmt`, `git ls-files`, and `git grep` run sandboxed; `cargo clippy`, `cargo test`, `cargo build`, `scripts/check.ps1` (MSVC `link.exe`), `git` writes (`.git` lockfiles), and `gh` commands require `BypassSandbox: true` on this host.
- File listing and content search: use `git ls-files` and `git grep` (both skip `target/`). `rg` is not installed, and repo-root `Get-ChildItem -Recurse` walks `target/`.
- PowerShell scripting and Win32 probes: read `docs/notes/powershell-facts.md` first (piped output, `$null` marshalling, `[ref]`, process leftovers).

## Architecture

- File responsibilities, module boundaries, and `main.rs` / `settings_dialog/` landmarks: `docs/architecture.md`.
- Native controls, notifications, Mica, or UI tests: read `docs/notes/win32-ui-facts.md` first.

## Agent workflows

- Work on a fresh `feature/<slug>` branch and merge via PR (`.githooks` blocks commits and pushes to `main`).
- Run `gh auth switch --user nguyenjr` before `gh pr` or release commands.
- Watch CI with `gh pr checks <N> --watch --interval 15` before `gh pr merge` (auto-merge is disabled on this repo).
- Local issues, specs (`.scratch/`), and triage labels: `docs/agents/issue-tracker.md`, `docs/agents/triage-labels.md`.
- Before domain work, follow `docs/agents/domain.md`.
