# Win32 UI facts

Cached facts about the UI dependencies. Verify against the pinned versions only when a dependency changes.

## Text rendering

- `tiny-skia` 0.12 has no text API. Draw the panel with `tiny-skia` and draw text with GDI into a 32-bit DIB, then use the DIB's red channel as a coverage mask.
- GDI text APIs (`CreateFontW`, `DrawTextW`, `SetTextColor`, `SetBkMode`, `TRANSPARENT`, `DT_*`) are available under the already-enabled `Win32_Graphics_Gdi` feature.
- `Pixmap` data is premultiplied RGBA in byte order RGBA. Layered windows using `AC_SRC_ALPHA` expect premultiplied BGRA.

## Tray and notifications

- `tray-icon` 0.29 exposes `TrayIcon::set_tooltip(Option<S>)`; it truncates to 128 UTF-16 units.
- `tray-icon` has no balloon-notification API. Custom balloons require `Shell_NotifyIconW`, which needs the `Win32_UI_Shell` feature.
- `MessageBoxW` is available under the enabled `Win32_UI_WindowsAndMessaging` feature, with no console required.

## Monitors

- Use `MonitorFromWindow(None, MONITOR_DEFAULTTOPRIMARY)` for the primary monitor. A non-null window handle can resolve to that window's monitor instead.
- `GetMonitorInfoW` fills `MONITORINFO.rcWork` once `cbSize` is set. Use `rcWork` for a bottom-right position that clears the taskbar.
- The fixed `920×544` logical client two-column Settings window fits within standard 1366×768@100%, 1920×1080@125%, and 1920×1080@150% work areas; `center_window_in_work_area` still clamps `top` to `work.top` on smaller displays so the title bar stays reachable.
- Keep the combo box itself at its normal closed height; its `ComboLBox` popup owns the list height. On `CBN_DROPDOWN`, get the popup from `GetComboBoxInfo.hwndList`, use `CB_GETCOUNT` and `CB_GETITEMHEIGHT` to size it to at most 8 rows, set the dropped width with `CB_SETDROPPEDWIDTH`, then `InvalidateRect` the popup and combo. `CB_SETMINVISIBLE` is not reliable here. Verify the drop-down in a desktop session, since GUI placement is not covered by CI.

## Modeless dialogs

- `IsDialogMessageW` consumes the mouse messages native child ComboBoxes need to open their drop-downs. In the Settings window, handle Tab, Enter, and Escape explicitly (letting Escape and Enter pass through when a ComboBox drop-down is open via `CB_GETDROPPEDSTATE`) instead of passing every message through it.
- Route `WM_KEYDOWN` to the active Global Hotkey capture control before generic Tab/Enter focus movement; otherwise Tab moves focus while capture stays active and suppresses every Global Hotkey until another key cancels it.
- `WM_KEYDOWN` alone never reports a modifier being let go, so route `WM_KEYUP`/`WM_SYSKEYUP` to the capture too and drop released modifiers from the tracked set; otherwise Ctrl released before K still yields Ctrl+K.

## Theme

- `GetSysColor(COLOR_BTNFACE)` / `COLOR_BTNTEXT` / `COLOR_WINDOW` follow High Contrast mode (`SystemParametersInfoW` with `SPI_GETHIGHCONTRAST` / `HCF_HIGHCONTRASTON`), but ignore Windows 10/11 Light vs Dark mode. Use `GetSysColor` when High Contrast is active, and explicit Light/Dark flyout/surface palettes otherwise.
- `DwmSetWindowAttribute` with `DWMWA_USE_IMMERSIVE_DARK_MODE` takes a 4-byte `BOOL` and controls the title bar.
- `windows` 0.58 does not declare `ShouldAppsUseDarkMode`; resolve ordinal 132 from `uxtheme.dll` with `LoadLibraryW`/`GetProcAddress`. Ordinals 135 (`SetPreferredAppMode`) and 133 (`AllowDarkModeForWindow`) opt native child controls into dark mode; call `SetPreferredAppMode` before creating the tray icon or windows.
- `build.rs` embeds a `Microsoft.Windows.Common-Controls` v6 manifest so `DarkMode_Explorer` / `DarkMode_CFD` visual styles take effect. (If a parent window uses `BS_GROUPBOX`, omit `WS_CLIPCHILDREN` so `WM_ERASEBKGND` paints behind group boxes; Settings now paints rounded card surfaces instead of group boxes.)
- Native child controls also need `SetWindowTheme` (resolved by name from `uxtheme.dll`): `"DarkMode_CFD"` for `ComboBox` in Dark mode, `"DarkMode_Explorer"` for other native controls and `ComboLBox`, `"Explorer"` in Light mode, and `""` on all controls in High Contrast (and on `BS_GROUPBOX` in Dark mode if used).
- `SetWindowTheme` triggers `WM_THEMECHANGED` inside ComCtl32 v6 `Edit` controls and resets `EM_GETRECT` back to default, so apply `EM_SETRECT` *after* `SetWindowTheme`.
- Theme changes arrive as `WM_SETTINGCHANGE`, `WM_THEMECHANGED` or `WM_DWMCOLORIZATIONCOLORCHANGED`; Windows *sends* them directly to top-level window procedures rather than queuing them for `GetMessageW`, so `wnd_proc` (for the overlay window) and `settings_wnd_proc` forward them via `PostMessageW(hwnd, WM_APP + msg, 0, 0)` while still returning `DefWindowProcW`, and the UI loop reloads both the Windows Theme and system accent on those messages.
- System accent color is read via `RegGetValueW` (`Win32_System_Registry`) from `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Accent`: prefer `AccentPalette` (32-byte `REG_BINARY` of 8 × 4-byte RGBA entries: index `4` Dark1 for Light mode, index `1` Light2 for Dark mode), fall back to `AccentColorMenu` (`REG_DWORD` in `0xAABBGGRR` byte order), then `DwmGetColorizationColor` (`0xAARRGGBB`, which can return `E_ACCESSDENIED` in restricted sessions and returns glass-blended border colorization rather than WinUI Light/Dark shades), and finally default Windows blue. High Contrast never reads the user accent and always maps accent/text to `COLOR_HIGHLIGHT` / `COLOR_HIGHLIGHTTEXT`.
- `CreateFontW` silently substitutes `Arial` (not `Segoe UI`) when a requested face such as `"Segoe UI Variable Display"` or `"Segoe UI Variable Text"` is unavailable (Windows 10). Check availability with `EnumFontFamiliesExW` first (cached via `OnceLock`) and explicitly pass `"Segoe UI"` when absent.
- Passing a negative height `-(px * dpi).round()` to `CreateFontW` specifies character em height rather than total cell height. To vertically center single-line text in a multiline `Edit` via `EM_SETRECT`, compute top padding from `(client_height - tmAscent - tmInternalLeading) / 2` (and read back `EM_GETRECT` to compensate for any `WS_BORDER` inset).

## Mica and owner-drawn controls

- Windows 11 Mica and rounded corners use `DwmSetWindowAttribute` (`DWMWA_WINDOW_CORNER_PREFERENCE` = `DWMWCP_ROUND`, `DWMWA_SYSTEMBACKDROP_TYPE` = `DWMSBT_MAINWINDOW` in Light/Dark or `DWMSBT_NONE` in High Contrast) paired with `DwmExtendFrameIntoClientArea` (`-1` on all margins for Mica, `0` when High Contrast disables Mica). Ignore DWM errors so Windows 10 and High Contrast fall back cleanly to the solid `window_bg` palette.
- **Mica `alpha=0` trap**: With `DwmExtendFrameIntoClientArea(-1)` and `DWMSBT_MAINWINDOW`, DWM composites the client surface by its alpha byte (`0x00000000` / `BLACK_BRUSH` lets Mica show through), whereas plain GDI calls (`FillRect`, `DrawTextW`) zero the alpha byte, making dark text/fills over Mica bleed through or vanish (most visible in Light mode):
  - Paint opaque card surfaces into a cached 32-bit top-down DIB via `tiny-skia` (`RGBA(0, 0, 0, 0)` margins for Mica, `alpha = 255` card fills/borders/dividers; swap to BGRA and `BitBlt(..., SRCCOPY)`).
  - Paint `SS_OWNERDRAW` static labels over Mica with `BeginBufferedPaint(..., BPBF_TOPDOWNDIB)` + `BufferedPaintClear` + `DrawThemeTextEx(..., DTT_COMPOSITED | DTT_TEXTCOLOR)` (using `OpenThemeData(hwnd, "Window")`), and labels inside opaque cards with `BeginBufferedPaint` + `BufferedPaintSetAlpha(..., 255)` + `EndBufferedPaint(..., true)`.
  - Subclass native `Edit` controls over Mica on `WM_PAINT` to render via `BeginBufferedPaint` (`WM_ERASEBKGND` + `WM_PRINTCLIENT` into the buffered DC, falling back to `hdc` directly if `BeginBufferedPaint` fails) and `BufferedPaintSetAlpha(..., 255)` so edited text stays opaque, and invalidate on direct-DC edit/input messages (`WM_CHAR`, key/mouse/focus, `WM_PASTE`/`WM_CUT`/`WM_UNDO`, `EM_SETSEL`) so buffered `WM_PAINT` immediately restores `alpha = 255`. Pair `BufferedPaintInit` / `BufferedPaintUnInit` across the dialog's lifetime.
- `WM_DRAWITEM` and `WM_NOTIFY` (`NM_CUSTOMDRAW`) must be handled synchronously inside `settings_wnd_proc` — never forwarded via `PostMessageW(WM_APP + msg)`, because their `lparam` pointers (`DRAWITEMSTRUCT`, `NMHDR`/`NMCUSTOMDRAW`) expire immediately on return. Return `LRESULT(1)` for handled `WM_DRAWITEM`.
- `BS_OWNERDRAW` (`0x0B`) shares the low 4-bit `BS_TYPEMASK` with `BS_DEFPUSHBUTTON` (`0x01`); never OR them together (handle Enter explicitly in the dialog's message handler).
- `DRAWITEMSTRUCT.itemState` does not reliably carry `ODS_HOTLIGHT` on native `Button` controls. Subclass owner-drawn buttons (`GWLP_WNDPROC`) to call `TrackMouseEvent(TME_LEAVE)` on `WM_MOUSEMOVE`, clear hover state on `WM_MOUSELEAVE` / `WM_NCDESTROY`, and store the hovered `HWND` in dialog state.
- Custom-drawn trackbars use `TBS_NOTICKS` and handle `NM_CUSTOMDRAW` in a single pass on `CDDS_PREPAINT`: read `TBM_GETTHUMBRECT`, `TBM_GETPOS`, focus (`GetFocus()` + `WM_QUERYUISTATE` `UISF_HIDEFOCUS`), hover and capture state, render the entire trackbar (opaque `card_bg`, channel, accent fill, circular thumb, and crisp opaque focus indicator) onto one `alpha = 255` 32-bit DIB, blit once, and return `CDRF_SKIPDEFAULT` (avoiding both double-blitting and ComCtl32's post-item XOR `DrawFocusRect` alpha inversion over Mica). Invalidate the slider on `WM_HSCROLL` so the filled channel tracks thumb movement cleanly.
- Clearing or changing text on a transparent `SS_OWNERDRAW` static over Mica (such as `ID_WARNING`) leaves ghost text unless the parent window also invalidates the static's rect mapped into parent client coordinates (`MapWindowPoints` + `InvalidateRect(parent, Some(&rect), true)`).

## Debugging

- In debug builds, set `TAPTAP_NO_HIDE_CURSOR=1` to keep the System Cursor visible while exercising the Overlay. Release builds always hide it.
- Run `powershell -File scripts/check.ps1 -Desktop` (or `cargo test -- --ignored settings_edit_vertical_centering_probe --nocapture`) in a desktop session to exercise GUI and audio-output probes.
- In headless `settings_dialog` tests, both `GetFocus()` and `dummy_dialog()` control handles are `HWND::default()` (null); guard `GetFocus() == self.<ctrl>` checks with `!focused.0.is_null()`.

## Desktop session

- Context menus and flyouts are created as `HWND_TOPMOST` after `WM_RBUTTONUP` leaves the low-level mouse hook, so asserting topmost at `t = 0 ms` runs before the menu exists. TapTap registers out-of-context WinEvent hooks (`WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS`) on the UI thread for `EVENT_SYSTEM_MENUPOPUPSTART` and `EVENT_SYSTEM_FOREGROUND` to call `SetWindowPos(..., HWND_TOPMOST, ...)` on the owning thread the instant a menu or flyout opens, paired with a bounded post-right-click follow-up schedule (`30 ms`, `100 ms`, `250 ms`) in `TopmostSchedule` for custom non-MSAA popups. Never hook `EVENT_OBJECT_SHOW` globally — it triggers heavy cross-process IPC and accessibility-tree activation in browsers and UIA apps.
- Task Manager and administrator consoles run elevated, and Windows Shell surfaces (Start Menu, Search, Quick Settings, Notification Center, Jump Lists) run in protected `ZBID_IMMERSIVE_*` Z-order bands (`band > 1`) that DWM always composites above normal `HWND_TOPMOST` (`ZBID_DESKTOP = 1`) windows. `GetWindow(..., GW_HWNDPREV)` and `EnumWindows` hide `CoreWindow` immersive bands from non-uiAccess processes, so `ForegroundWatch` queries `GetWindowBand` (resolved from `user32.dll`) alongside token elevation once per foreground switch and pauses (`Win32Platform::set_input_paused`), restoring the System Cursors and hiding the Overlay until a normal window returns to the front. `EVENT_SYSTEM_FOREGROUND` wakes the render thread so keyboard-triggered transitions (`Win` key, `Alt+Tab`) pause/resume immediately.
- `SetForegroundWindow` from a background process is rejected by the foreground lock. Switch windows from the user's session instead of scripting it.
- `GetCursor()` is thread-scoped and can stay stale after `SetSystemCursor` updates the table elsewhere. Do not use it to assert global cursor state; check `SetSystemCursor` results or ask the user.
- `SystemParametersInfoW(SPI_SETCURSORS)` can fail with `ERROR_INVALID_HANDLE` (6). Reinstalling the 13 System Cursors with `LoadCursorW` + `CopyIcon` + `SetSystemCursor` works; `src/cursor.rs` does both and also re-sets the current cursor.
- TapTap's hidden watchdog (`taptap.exe --restore-cursors ...`) exits and restores the System Cursors when the main process dies. Never kill it while debugging, and restore cursors in a `finally` in any script that hides them.
- Injected mouse input (`mouse_event`) reaches the app's hook while the foreground window has the same integrity, so it is fine for load tests. Injected keystrokes did not toggle the app's Global Hotkeys in this session - drive state another way or ask the user.
