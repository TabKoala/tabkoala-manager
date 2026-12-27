# Saves a picture of the Manager's window. Fails while there is no window with its title.
param([string]$Picture)
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Drawing
Add-Type -ReferencedAssemblies System.Drawing @'
using System;
using System.Runtime.InteropServices;
public static class Window {
    [StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr window, IntPtr target, uint flags);
}
'@
$app = Get-Process tabkoala-manager | Where-Object { $_.MainWindowTitle -eq "TabKoala Manager" } | Select-Object -First 1
if (-not $app) { exit 1 }
$rect = New-Object Window+Rect
[void][Window]::GetWindowRect($app.MainWindowHandle, [ref]$rect)
$image = New-Object System.Drawing.Bitmap ($rect.Right - $rect.Left), ($rect.Bottom - $rect.Top)
$graphics = [System.Drawing.Graphics]::FromImage($image)
$target = $graphics.GetHdc()
# 2: also what the web view draws.
[void][Window]::PrintWindow($app.MainWindowHandle, $target, 2)
$graphics.ReleaseHdc($target)
$image.Save((Join-Path (Get-Location) $Picture))
