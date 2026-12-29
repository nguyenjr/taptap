# PowerShell facts

Cached quirks of scripting Win32 probes from PowerShell on this host.

- Piped native output (`cargo`, `git`, `gh`) can show `NativeCommandError` and a false exit code even when the command succeeded. Trust `$LASTEXITCODE`, or redirect to a file.
- `$null` passed to a P/Invoke `string` parameter marshals as an empty string, not NULL. Use `[NullString]::Value` - for example `FindWindow('TapTapOverlayWindowClass', [NullString]::Value)`; with `$null` the lookup silently fails.
- For C# `out` parameters, declare the exact managed type (`out uint`, `out int`) and pass `[ref]` of a matching variable. A mismatched type fails at call time with a conversion error.
- `Add-Type -MemberDefinition` compiles a new type per call. Declare each type once per script and reuse it; redeclaring the same name in one session errors.
- `Add-Type -AssemblyName System.Windows.Forms` gives cursor position, `Show`, and `Cursor.Position` for moving the pointer.
- Environment variables set with `$env:NAME` are inherited by `Start-Process` children; remove them after a run so later runs are not affected.
- A child process can outlive its parent; check for leftovers (`Get-CimInstance Win32_Process -Filter "Name='taptap.exe'"`) before starting another copy, since the app is single-instance.
- Prefer a scratch `.py` file over inline `python -c` in PowerShell 5.1 whenever the snippet contains pipes (`|`) or mixed quotes.
