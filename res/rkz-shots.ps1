# rkz: start the freshly built client on the build machine and save pictures of its windows,
# so the look can be reviewed before the build reaches a real computer. ASCII only: Windows
# PowerShell reads a file without BOM in the local code page.
$ErrorActionPreference = 'Continue'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public class RkzWin {
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint f, uint x, uint y, uint d, UIntPtr e);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32.dll")] public static extern bool MoveWindow(IntPtr h, int x, int y, int w, int hh, bool repaint);
}
'@

New-Item -ItemType Directory -Force shots | Out-Null

function Shot($name) {
    $b = [System.Windows.Forms.SystemInformation]::VirtualScreen
    $bmp = New-Object System.Drawing.Bitmap $b.Width, $b.Height
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($b.Left, $b.Top, 0, 0, $bmp.Size)
    $bmp.Save((Join-Path (Resolve-Path shots) "$name.png"), [System.Drawing.Imaging.ImageFormat]::Png)
    $g.Dispose(); $bmp.Dispose()
    Write-Host "shot $name"
}

function Click($x, $y) {
    [RkzWin]::SetCursorPos($x, $y) | Out-Null
    Start-Sleep -Milliseconds 250
    [RkzWin]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
    [RkzWin]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
}

function Open($arguments, $w, $h) {
    if ($arguments) { Start-Process -FilePath $exe -ArgumentList $arguments } else { Start-Process -FilePath $exe }
    $p = $null
    foreach ($i in 1..40) {
        Start-Sleep -Seconds 1
        $p = Get-Process rustdesk -ErrorAction SilentlyContinue |
            Where-Object { $_.MainWindowHandle -ne 0 } | Select-Object -First 1
        if ($p) { break }
    }
    if (-not $p) { Write-Host "no window ($arguments)"; return $false }
    Start-Sleep -Seconds 6
    if ($w) { [RkzWin]::MoveWindow($p.MainWindowHandle, 20, 20, $w, $h, $true) | Out-Null }
    [RkzWin]::SetForegroundWindow($p.MainWindowHandle) | Out-Null
    Start-Sleep -Seconds 3
    return $true
}

function CloseAll() {
    Get-Process rustdesk -ErrorAction SilentlyContinue | Stop-Process -Force -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 4
}

$cfg = Join-Path $env:APPDATA 'RustDesk\config'
New-Item -ItemType Directory -Force $cfg | Out-Null
$exe = (Resolve-Path '.\rustdesk\rustdesk.exe').Path

foreach ($theme in 'light', 'dark') {
    $opts = "[options]`ntheme = '$theme'`nlang = 'ru'`n"
    Set-Content -Path (Join-Path $cfg 'RustDesk_local.toml') -Value $opts -Encoding ascii
    Set-Content -Path (Join-Path $cfg 'RustDesk2.toml') -Value $opts -Encoding ascii

    # a plain start of a not installed copy opens the installation window
    if (Open $null 0 0) { Shot "install-$theme" } else { Shot "install-none-$theme" }
    CloseAll

    if (Open '--noinstall' 1000 700) {
        Shot "main-$theme"
    } else { Shot "main-none-$theme" }
    CloseAll
}
Get-ChildItem shots | Format-Table Name, Length
