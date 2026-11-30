#!/usr/bin/env pwsh
# Measure the Settings window's native ComboBoxes without driving the mouse.
# Run after launching the debug build with TAPTAP_OPEN_SETTINGS=1.
param(
    [string]$WindowTitle = 'TapTap Settings',
    [string]$WindowClass = 'TapTapSettingsWindowClass',
    [int]$AddItems = 0,
    [string]$Screenshot
)

$ErrorActionPreference = 'Stop'

Add-Type @"
using System;
using System.Runtime.InteropServices;
using System.Text;

public static class TapTapSettingsProbe
{
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left, Top, Right, Bottom; }

    public delegate bool EnumProc(IntPtr hwnd, IntPtr lParam);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern IntPtr FindWindow(string className, string windowName);

    [DllImport("user32.dll")]
    public static extern bool EnumChildWindows(IntPtr parent, EnumProc callback, IntPtr lParam);

    [DllImport("user32.dll")]
    public static extern bool EnumWindows(EnumProc callback, IntPtr lParam);

    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetClassName(IntPtr hwnd, StringBuilder name, int maxCount);

    [DllImport("user32.dll")]
    public static extern bool IsWindowVisible(IntPtr hwnd);

    [DllImport("user32.dll")]
    public static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);

    [DllImport("user32.dll", EntryPoint = "SendMessageW")]
    public static extern IntPtr SendMessage(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll", CharSet = CharSet.Unicode, EntryPoint = "SendMessageW")]
    public static extern IntPtr SendMessageString(IntPtr hwnd, uint msg, IntPtr wParam, string lParam);
}
"@

$CB_GETCOUNT = 326
$CB_GETITEMHEIGHT = 340
$CB_ADDSTRING = 323
$CB_SHOWDROPDOWN = 335

$dialog = [TapTapSettingsProbe]::FindWindow($WindowClass, $WindowTitle)
if ($dialog -eq [IntPtr]::Zero) {
    throw "Settings window not found: $WindowClass / $WindowTitle"
}

$script:combos = [System.Collections.Generic.List[IntPtr]]::new()
$childCallback = [TapTapSettingsProbe+EnumProc] {
    param($hwnd, $lParam)
    $name = [System.Text.StringBuilder]::new(64)
    [void][TapTapSettingsProbe]::GetClassName($hwnd, $name, 64)
    if ($name.ToString() -eq 'ComboBox') {
        $script:combos.Add($hwnd)
    }
    return $true
}
[void][TapTapSettingsProbe]::EnumChildWindows($dialog, $childCallback, [IntPtr]::Zero)

if ($script:combos.Count -eq 0) {
    throw 'No ComboBox children found in the Settings window'
}

for ($index = 0; $index -lt $script:combos.Count; $index++) {
    $combo = $script:combos[$index]
    if ($AddItems -gt 0) {
        for ($i = 0; $i -lt $AddItems; $i++) {
            [void][TapTapSettingsProbe]::SendMessageString($combo, $CB_ADDSTRING, [IntPtr]::Zero, "Probe $i")
        }
    }
    $count = [TapTapSettingsProbe]::SendMessage($combo, $CB_GETCOUNT, [IntPtr]::Zero, [IntPtr]::Zero).ToInt64()
    $itemHeight = [TapTapSettingsProbe]::SendMessage($combo, $CB_GETITEMHEIGHT, [IntPtr]::Zero, [IntPtr]::Zero).ToInt64()

    [void][TapTapSettingsProbe]::SendMessage($combo, $CB_SHOWDROPDOWN, [IntPtr]1, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 200
    $script:heights = [System.Collections.Generic.List[int]]::new()
    $listCallback = [TapTapSettingsProbe+EnumProc] {
        param($hwnd, $lParam)
        $name = [System.Text.StringBuilder]::new(64)
        [void][TapTapSettingsProbe]::GetClassName($hwnd, $name, 64)
        if ($name.ToString() -eq 'ComboLBox' -and [TapTapSettingsProbe]::IsWindowVisible($hwnd)) {
            $rect = [TapTapSettingsProbe+RECT]::new()
            [void][TapTapSettingsProbe]::GetWindowRect($hwnd, [ref]$rect)
            $script:heights.Add($rect.Bottom - $rect.Top)
        }
        return $true
    }
    [void][TapTapSettingsProbe]::EnumWindows($listCallback, [IntPtr]::Zero)
    Write-Output ("combo[{0}] count={1} itemHeight={2} visibleListHeight={3}" -f $index, $count, $itemHeight, ($script:heights -join ','))
    [void][TapTapSettingsProbe]::SendMessage($combo, $CB_SHOWDROPDOWN, [IntPtr]::Zero, [IntPtr]::Zero)
}

if ($Screenshot) {
    $last = $script:combos[$script:combos.Count - 1]
    [void][TapTapSettingsProbe]::SendMessage($last, $CB_SHOWDROPDOWN, [IntPtr]1, [IntPtr]::Zero)
    Start-Sleep -Milliseconds 300
    Add-Type -AssemblyName System.Windows.Forms
    Add-Type -AssemblyName System.Drawing
    $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $bitmap = [System.Drawing.Bitmap]::new($bounds.Width, $bounds.Height)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.CopyFromScreen($bounds.Location, [System.Drawing.Point]::Empty, $bounds.Size)
    $bitmap.Save($Screenshot, [System.Drawing.Imaging.ImageFormat]::Png)
    $graphics.Dispose()
    $bitmap.Dispose()
    [void][TapTapSettingsProbe]::SendMessage($last, $CB_SHOWDROPDOWN, [IntPtr]::Zero, [IntPtr]::Zero)
}
