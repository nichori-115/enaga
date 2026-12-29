# Uses the translation of a part of the screen as a person would: shows a slide, presses Ctrl+Alt+T, drags over it.
# Moves the mouse and downloads about 1.7 GB of models: meant for the build machine.
param([Parameter(Mandatory)][string]$Exe, [Parameter(Mandatory)][string]$Out)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type -Namespace Win -Name Input -MemberDefinition @'
[DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
[DllImport("user32.dll")] public static extern void mouse_event(uint flags, int dx, int dy, uint data, UIntPtr extra);
[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
[StructLayout(LayoutKind.Sequential)] public struct Rect { public int Left, Top, Right, Bottom; }
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindow(string cls, string title);
[DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect r);
[DllImport("user32.dll")] public static extern bool SystemParametersInfo(uint action, uint n, ref Rect r, uint flags);
'@
$null = New-Item -ItemType Directory -Force $Out
$data = Join-Path $Out 'data'
$null = New-Item -ItemType Directory -Force $data
'{"asrModel":"nano","asrAuto":false,"translateTo":"ja","splitSpeakers":false}' | Set-Content "$data/settings.json"
$log = "$data/enaga.log"

# The part of the screen without the taskbar.
function Get-Area {
  $r = [Win.Input+Rect]::new()
  if (-not [Win.Input]::SystemParametersInfo(0x30, 0, [ref]$r, 0)) { throw 'No work area' }
  $r
}
function Set-Area($r) {
  if (-not [Win.Input]::SystemParametersInfo(0x2F, 0, [ref]$r, 0)) { throw 'Work area not changed' }
}

function Photo($name) {
  $b = [Windows.Forms.SystemInformation]::VirtualScreen
  $bmp = [Drawing.Bitmap]::new($b.Width, $b.Height)
  $g = [Drawing.Graphics]::FromImage($bmp)
  $g.CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size)
  $bmp.Save("$Out/$name.png")
  $g.Dispose(); $bmp.Dispose()
}
function Hotkey {
  foreach ($k in 0x11, 0x12, 0x54) { [Win.Input]::keybd_event($k, 0, 0, [UIntPtr]::Zero) }
  foreach ($k in 0x54, 0x12, 0x11) { [Win.Input]::keybd_event($k, 0, 2, [UIntPtr]::Zero) }
}
function Wait-Log($pattern, $seconds) {
  for ($i = 0; $i -lt $seconds; $i++) {
    if ((Test-Path $log) -and (Select-String -Quiet $pattern $log)) { return }
    Start-Sleep 1
  }
  Photo 'failed'
  throw "Not in the log after $seconds s: $pattern"
}

$slide = (Resolve-Path "$PSScriptRoot/../src-tauri/tests/slide.png").Path
$show = "Add-Type -AssemblyName System.Windows.Forms; `$f = New-Object Windows.Forms.Form; `$f.FormBorderStyle = 'None'; `$f.WindowState = 'Maximized'; `$f.BackgroundImage = [Drawing.Image]::FromFile('$slide'); `$f.BackgroundImageLayout = 'Zoom'; [Windows.Forms.Application]::Run(`$f)"
$env:ENAGA_USER_DATA = $data
$app = $null
$viewer = $null
$area = $null
try {
  $viewer = Start-Process powershell '-NoProfile', '-WindowStyle', 'Hidden', '-EncodedCommand', ([Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($show))) -PassThru
  Start-Sleep 5
  $app = Start-Process $Exe -PassThru # over the slide: it has to get out of the way
  # A busy machine may take long to start it, and the shortcut does nothing before that.
  for ($i = 0; [Win.Input]::FindWindow([NullString]::Value, 'Enaga') -eq [IntPtr]::Zero; $i++) {
    if ($i -ge 90) { Photo 'failed'; throw 'No window after 90 s' }
    Start-Sleep 1
  }
  Start-Sleep 8
  Photo '0-before'
  $s = [Windows.Forms.Screen]::PrimaryScreen.Bounds
  Write-Host "Screen: $($s.Width) x $($s.Height)"
  if ($env:CI) {
    # As on a small or enlarged screen: less room than the result window would like.
    $area = Get-Area
    $small = $area
    $small.Bottom = $small.Top + 520
    Set-Area $small
  }
  Hotkey
  Start-Sleep 5
  Photo '1-choose'
  $null = [Win.Input]::SetCursorPos($s.Width - 4, $s.Height - 60)
  [Win.Input]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
  for ($i = 0; $i -le 10; $i++) {
    $null = [Win.Input]::SetCursorPos([int](($s.Width - 4) * (10 - $i) / 10 + 2), [int](($s.Height - 60) * (10 - $i) / 10 + 2))
    Start-Sleep -Milliseconds 60
  }
  Photo '2-dragged'
  [Win.Input]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
  Wait-Log 'screen text: 2 blocks' 180
  Photo '3-read'
  $r = [Win.Input+Rect]::new()
  $null = [Win.Input]::GetWindowRect([Win.Input]::FindWindow([NullString]::Value, '画面の翻訳 - Enaga'), [ref]$r)
  $a = Get-Area
  Write-Host "Result window: $($r.Left),$($r.Top) to $($r.Right),$($r.Bottom); free area: $($a.Left),$($a.Top) to $($a.Right),$($a.Bottom)"
  if ($r.Right -le $r.Left) { throw 'No result window' }
  if ($r.Left -lt $a.Left -or $r.Top -lt $a.Top -or $r.Right -gt $a.Right -or $r.Bottom -gt $a.Bottom) { throw 'The result window is partly outside the free area' }
  Wait-Log 'screen text: translated' 420
  Start-Sleep 1
  Photo '4-translated'
  $app.Refresh()
  if ($app.HasExited) { throw "Quit with code $($app.ExitCode)" }
}
finally {
  if ($null -ne $area) { Set-Area $area }
  if (Test-Path $log) { Get-Content $log }
  if ($viewer) { Stop-Process -Id $viewer.Id -Force -ErrorAction Ignore }
  if ($app) { Stop-Process -Id $app.Id -Force -ErrorAction Ignore }
}
