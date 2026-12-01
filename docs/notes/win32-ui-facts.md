# Win32 UI facts

Cached facts about the UI dependencies. Verify against the pinned versions only when a dependency changes.

## Text rendering

- `tiny-skia` 0.11 has no text API. Draw the panel with `tiny-skia` and draw text with GDI into a 32-bit DIB, then use the DIB's red channel as a coverage mask.
- GDI text APIs (`CreateFontW`, `DrawTextW`, `SetTextColor`, `SetBkMode`, `TRANSPARENT`, `DT_*`) are available under the already-enabled `Win32_Graphics_Gdi` feature.
- `Pixmap` data is premultiplied RGBA in byte order RGBA. Layered windows using `AC_SRC_ALPHA` expect premultiplied BGRA.

## Tray and notifications

- `tray-icon` 0.19 exposes `TrayIcon::set_tooltip(Option<S>)`; it truncates to 128 UTF-16 units.
- `tray-icon` has no balloon-notification API. Custom balloons require `Shell_NotifyIconW`, which needs the `Win32_UI_Shell` feature.
- `MessageBoxW` is available under the enabled `Win32_UI_WindowsAndMessaging` feature, with no console required.

## Monitors

- Use `MonitorFromWindow(None, MONITOR_DEFAULTTOPRIMARY)` for the primary monitor. A non-null window handle can resolve to that window's monitor instead.
- `GetMonitorInfoW` fills `MONITORINFO.rcWork` once `cbSize` is set. Use `rcWork` for a bottom-right position that clears the taskbar.
- Keep the combo box itself at its normal closed height; its `ComboLBox` popup owns the list height. On `CBN_DROPDOWN`, get the popup from `GetComboBoxInfo.hwndList`, use `CB_GETCOUNT` and `CB_GETITEMHEIGHT` to size it to at most 8 rows, set the dropped width with `CB_SETDROPPEDWIDTH`, then `InvalidateRect` the popup and combo. `CB_SETMINVISIBLE` is not reliable here. Verify the drop-down in a desktop session, since GUI placement is not covered by CI.

## Modeless dialogs

- `IsDialogMessageW` consumes the mouse messages native child ComboBoxes need to open their drop-downs. In the Settings window, handle Tab and Enter explicitly instead of passing every message through it.
- Route `WM_KEYDOWN` to the active Global Hotkey capture control before generic Tab/Enter focus movement; otherwise Tab moves focus while capture stays active and suppresses every Global Hotkey until another key cancels it.

## Theme

- `GetSysColor(COLOR_BTNFACE)` / `COLOR_BTNTEXT` / `COLOR_WINDOW` follow High Contrast mode (`SystemParametersInfoW` with `SPI_GETHIGHCONTRAST` / `HCF_HIGHCONTRASTON`), but ignore Windows 10/11 Light vs Dark mode. Use `GetSysColor` when High Contrast is active, and explicit Light/Dark flyout/surface palettes otherwise.
- `DwmSetWindowAttribute` with `DWMWA_USE_IMMERSIVE_DARK_MODE` takes a 4-byte `BOOL` and controls the title bar.
- `windows` 0.58 does not declare `ShouldAppsUseDarkMode`; resolve ordinal 132 from `uxtheme.dll` with `LoadLibraryW`/`GetProcAddress`. Ordinals 135 (`SetPreferredAppMode`) and 133 (`AllowDarkModeForWindow`) opt native child controls into dark mode; call `SetPreferredAppMode` before creating the tray icon or windows.
- `build.rs` embeds a `Microsoft.Windows.Common-Controls` v6 manifest so `DarkMode_Explorer` / `DarkMode_CFD` visual styles take effect. Omit `WS_CLIPCHILDREN` on parent windows containing `BS_GROUPBOX` so `WM_ERASEBKGND` paints behind group boxes.
- Native child controls also need `SetWindowTheme` (resolved by name from `uxtheme.dll`): `"DarkMode_CFD"` for `ComboBox` in Dark mode, `"DarkMode_Explorer"` for buttons/trackbars/`Edit`/`ComboLBox`, `"Explorer"` in Light mode, and `""` on `BS_GROUPBOX` in Dark mode (so `WM_CTLCOLORSTATIC` colors the groupbox title) and on all controls in High Contrast.
- `SetWindowTheme` triggers `WM_THEMECHANGED` inside ComCtl32 v6 `Edit` controls and resets `EM_GETRECT` back to default, so apply `EM_SETRECT` *after* `SetWindowTheme`.
- Theme changes arrive as `WM_SETTINGCHANGE`, `WM_THEMECHANGED` or `WM_DWMCOLORIZATIONCOLORCHANGED`; re-read the theme on those messages rather than caching it only at startup.

## Debugging

- In debug builds, set `TAPTAP_NO_HIDE_CURSOR=1` to keep the System Cursor visible while exercising the Overlay. Release builds always hide it.
- Run `powershell -File scripts/check.ps1 -Desktop` (or `cargo test -- --ignored settings_edit_vertical_centering_probe --nocapture`) in a desktop session to exercise GUI and audio-output probes.
