# taptap

Windows-only Rust app: Win32 overlay driven by the `windows` 0.58 crate. Requires Windows + MSVC toolchain pinned in `rust-toolchain.toml` (`winresource` in `build.rs` needs `rc.exe`). No rustfmt/clippy config, no `tests/`.

## Commands

- One-time setup: `git config core.hooksPath .githooks` enables `.githooks/pre-commit` (rejects direct commits on `main`) and `.githooks/pre-push` (rejects direct pushes to `main`).
- `cargo build --release` — shippable binary at `target\release\taptap.exe`. Release enables `windows_subsystem = "windows"` (no console) and speed optimization (`opt-level = 3`), with LTO, `codegen-units = 1` and strip.
- `cargo run` / `cargo build` — debug keeps a console. `Effect::Notify` shows user-visible messages in a message box; debug builds also print failures to `eprintln!`.
- `cargo test` — all tests are inline `#[cfg(test)] mod tests` in `src/**/*.rs`; there are no integration tests.
  - `cargo test app::tests` — pure state-machine tests via `FakePlatform`; no GUI needed.
  - `cargo test settings::tests` — temp-dir files, safe.
  - `cargo test menu_quit_event_is_delivered_on_the_first_message` (`tray.rs`) — real tray/message-loop test; needs a desktop session and posts `WM_QUIT` after 300 ms, so it can hang headless.
- Run `powershell -File scripts/check.ps1` for the full local check sequence (fmt, clippy, tests minus the desktop-only test, release build). `cargo fmt` / `cargo clippy` use tool defaults (no config files); `.github/workflows/checks.yml` runs fmt/clippy/tests/`cargo audit` in `verify`, the release build in a parallel `release build` job, and the desktop test in a separate 5-minute job.
- Tooling sandbox: `cargo fmt` runs sandboxed; `cargo clippy`, `cargo test`, `cargo build`, `scripts/check.ps1` (which need MSVC `link.exe`), `git` writes (`.git` lockfiles), and `gh` commands require `BypassSandbox: true` on this host.
- Content search: use the grep tool; `rg` is not installed on this host.
- PowerShell scripting and Win32 probes: read `docs/notes/powershell-facts.md` first (piped output, `$null` marshalling, `[ref]`, process leftovers).
- Pushing a `v*` tag runs `.github/workflows/release.yml`, which builds and publishes `taptap.exe` as a GitHub Release.

## Architecture

- File responsibilities, module boundaries and `main.rs` landmarks: `docs/architecture.md`.
- Native controls, notifications or UI: read `docs/notes/win32-ui-facts.md` first.

## Agent workflows

- Before committing, create a fresh `feature/<slug>` branch; never commit onto another feature's branch. Push that branch and merge it into `main`; never push directly to `main`.
- Run `gh auth switch --user nguyenjr` before `gh pr` or release commands.
- Watch CI with `gh pr checks <N> --watch --interval 15` before `gh pr merge` (auto-merge is disabled on this repo).
- Issues/specs live under `.scratch/<feature-slug>/`: `spec.md` plus one `issues/NN-slug.md` per ticket, numbered from 01. `.scratch/` is gitignored — these files are local-only. See `docs/agents/issue-tracker.md`.
- Triage `Status:` roles: `needs-triage`, `needs-info`, `ready-for-agent`, `ready-for-human`, `wontfix`. See `docs/agents/triage-labels.md`.
- Before domain work, follow `docs/agents/domain.md`.
- In fan-out triage workflows, treat `flash_lite` strictly as a first-pass filter with parent verification; use `flash` when trusting classification verdicts directly.
