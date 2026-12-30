<#
Shares a Windows desktop with a viewer on the same machine and checks what a person would
see: first without the Virtual Display Driver, which mirrors, then with it, which extends.

It installs the driver, trusts its certificate and changes the screens. Run it only on a
machine that can be thrown away, as CI does:

    cargo build -p renderd-host -p renderd-viewer
    tools\e2e-windows\run.ps1 -Out windows-desktop

FFmpeg's DLLs must be on PATH (tools\package-windows\get-ffmpeg.ps1 puts them there in CI).
Pictures of the screens and the logs go to -Out. The exit code is the number of failures.
#>
param([string]$Bin = "target\debug", [string]$Out = "windows-desktop", [switch]$ThisMachineIsDisposable)
$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
if (-not ($env:CI -or $ThisMachineIsDisposable)) { throw "This installs a driver. Read the comment at the top first." }

$Out = (New-Item -ItemType Directory -Force $Out).FullName
$work = Join-Path ([IO.Path]::GetTempPath()) "renderd-e2e-$PID"
$arm = [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -eq "Arm64"
$hostExe = (Resolve-Path "$Bin\renderd-host.exe").Path
$viewerExe = (Resolve-Path "$Bin\renderd-viewer.exe").Path
$port = 47533
# Paired viewers and the like are kept here, so every run starts as a new user.
$env:APPDATA = (New-Item -ItemType Directory -Force "$work\appdata").FullName

# The driver and the tool that installs it, with the SHA-256 of each file.
$driver = if ($arm) {
  @("VirtualDisplayDriver-ARM64.Driver.Only.zip", "7cab01391c58219fd37d04d01114a1f9b55241c321b3b0b074ffbaa3868c2274")
} else {
  @("VirtualDisplayDriver-x64.Driver.Only.zip", "9238068c6288e05445381e7bfb111d71e1a554d44f5f9293d5156d181c83c066")
}
$driverUrl = "https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/download/26.12.3/$($driver[0])"
$nefconUrl = "https://github.com/nefarius/nefcon/releases/download/v1.14.0/nefcon_v1.14.0.zip"
$nefconHash = "a15557da24a9efca203158de3b43b0eaf982db231f0194031f1ed428bc13e669"

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @"
using System; using System.Collections.Generic; using System.Runtime.InteropServices;
public class Monitor { public string Device, Adapter; public int X, Y, W, H; public bool Primary; public bool Virtual { get { return Adapter.Contains("Virtual Display Driver"); } } }
public static class Native {
  [StructLayout(LayoutKind.Sequential)] public struct RECT { public int L, T, R, B; }
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] struct INFO { public int Size; public RECT Area, Work; public int Flags; [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string Device; }
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] struct DEVICE { public int Size; [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string Name; [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string Text; public int State; [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string Id; [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 128)] public string Key; }
  [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)] struct MODE { [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string Name; public short Spec, Driver, Size, Extra; public int Fields, X, Y, Orientation, Fixed; public short Color, Duplex, YRes, TT, Collate; [MarshalAs(UnmanagedType.ByValTStr, SizeConst = 32)] public string Form; public short Log; public int Bits, W, H, Flags, Hz, a, b, c, d, e, f, g, h; }
  delegate bool Each(IntPtr monitor, IntPtr dc, IntPtr rect, IntPtr data);
  [DllImport("user32.dll")] static extern bool EnumDisplayMonitors(IntPtr dc, IntPtr clip, Each each, IntPtr data);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern bool GetMonitorInfoW(IntPtr monitor, ref INFO info);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern bool EnumDisplayDevicesW(string device, uint n, ref DEVICE d, uint flags);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern bool EnumDisplaySettingsW(string device, int n, ref MODE mode);
  [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int ChangeDisplaySettingsExW(string device, ref MODE mode, IntPtr window, uint flags, IntPtr param);
  [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr window, out RECT rect);
  [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr window, IntPtr dc, uint flags);
  [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
  public static List<Monitor> Monitors() {
    var list = new List<Monitor>();
    EnumDisplayMonitors(IntPtr.Zero, IntPtr.Zero, (m, dc, r, d) => {
      var i = new INFO(); i.Size = Marshal.SizeOf(i); if (!GetMonitorInfoW(m, ref i)) return true;
      var s = new Monitor { Device = i.Device, X = i.Area.L, Y = i.Area.T, W = i.Area.R - i.Area.L, H = i.Area.B - i.Area.T, Primary = (i.Flags & 1) != 0, Adapter = "" };
      for (uint n = 0; ; n++) { var a = new DEVICE(); a.Size = Marshal.SizeOf(a); if (!EnumDisplayDevicesW(null, n, ref a, 0)) break; if (a.Name == i.Device) s.Adapter = a.Text; }
      list.Add(s); return true; }, IntPtr.Zero);
    return list;
  }
  // Moves and sizes a monitor, as the Settings app does. 0 means that it worked.
  public static int Arrange(string device, int x, int y, int w, int h) {
    var m = new MODE(); m.Size = (short)Marshal.SizeOf(m); m.X = x; m.Y = y; m.W = w; m.H = h; m.Fields = 0x20 | 0x80000 | 0x100000;
    return ChangeDisplaySettingsExW(device, ref m, IntPtr.Zero, 1, IntPtr.Zero);
  }
}
"@
[void][Native]::SetProcessDPIAware()

$failures = 0
function Say($text) { Write-Host "$(Get-Date -Format HH:mm:ss) $text" }
function Check($what, $ok, $detail) {
  if (-not $ok) { $script:failures++ }
  Say "$(if ($ok) { 'PASS' } else { 'FAIL' })  $what$(if ($detail) { ": $detail" })"
}
function WaitFor([int]$Seconds, [scriptblock]$Test) {
  $end = (Get-Date).AddSeconds($Seconds)
  do { if (& $Test) { return $true }; Start-Sleep -Milliseconds 200 } while ((Get-Date) -lt $end)
  return $false
}
function LogHas($file, $text) { (Test-Path $file) -and (Select-String -Path $file -SimpleMatch $text -Quiet) }
function MainScreen { [Native]::Monitors() | Where-Object Primary }
function ExtraScreen { [Native]::Monitors() | Where-Object Virtual | Select-Object -First 1 }
function Describe($m) { if ($m) { "$($m.W)x$($m.H) at $($m.X),$($m.Y)" } else { "none" } }

# Starts sharing the way the app does. Closing its input is the app's "Stop sharing".
function StartHost($name) {
  $info = [Diagnostics.ProcessStartInfo]::new("cmd.exe")
  $info.Arguments = "/c `"`"$hostExe`" --mode extend --port $port --exit-with-parent > `"$Out\$name.log`" 2>&1`""
  $info.UseShellExecute = $false; $info.CreateNoWindow = $true; $info.RedirectStandardInput = $true
  $p = [Diagnostics.Process]::Start($info)
  Check "the host starts" (WaitFor 30 { LogHas "$Out\$name.log" "entering run loop" })
  return $p
}
function StopHost($p) {
  $p.StandardInput.Close()
  $ended = $p.WaitForExit(15000)
  Check "sharing stops by itself" ($ended -and $p.ExitCode -eq 0) "$(if ($ended) { "exit code $($p.ExitCode)" } else { 'still running after 15 s' })"
}
# No address: the viewer has to find the host by itself.
function StartViewer($name, $more) {
  Start-Process $viewerExe -NoNewWindow -PassThru -RedirectStandardOutput "$Out\$name.log" -RedirectStandardError "$Out\$name.err" `
    -ArgumentList "--codec h264 --renderer soft --width 640 --height 360 $more"
}
function CloseViewer($v) {
  $v.Refresh(); [void]$v.CloseMainWindow()
  if (-not $v.WaitForExit(10000)) { Say "the viewer did not close by itself"; Stop-Process -Id $v.Id -Force }
}

# Fills a screen with one colour, above everything else.
@'
$x, $y, $w, $h, $r, $g, $b = [int[]]($env:PAINT -split ' ')
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$f = New-Object System.Windows.Forms.Form
$f.FormBorderStyle = 'None'; $f.StartPosition = 'Manual'; $f.ShowInTaskbar = $false; $f.TopMost = $true
$f.Bounds = [Drawing.Rectangle]::new($x, $y, $w, $h)
$f.BackColor = [Drawing.Color]::FromArgb($r, $g, $b)
[Windows.Forms.Application]::Run($f)
'@ | Set-Content "$work\paint.ps1"
$painter = $null
function StopPainting { if ($script:painter) { Stop-Process -Id $script:painter.Id -Force -ErrorAction SilentlyContinue; $script:painter = $null } }
function Paint($m, $colour) {
  StopPainting
  $env:PAINT = "$($m.X) $($m.Y) $($m.W) $($m.H) $colour"
  $script:painter = Start-Process pwsh -NoNewWindow -PassThru -ArgumentList "-NoProfile -File `"$work\paint.ps1`""
}
# What the viewer's window shows, even while other windows cover it.
function ViewerPicture($v) {
  $v.Refresh(); $r = New-Object Native+RECT
  if ($v.HasExited -or $v.MainWindowHandle -eq 0 -or -not [Native]::GetClientRect($v.MainWindowHandle, [ref]$r) -or $r.R -eq 0) { return $null }
  $picture = [Drawing.Bitmap]::new($r.R, $r.B); $g = [Drawing.Graphics]::FromImage($picture)
  $dc = $g.GetHdc(); [void][Native]::PrintWindow($v.MainWindowHandle, $dc, 3); $g.ReleaseHdc($dc); $g.Dispose()
  return $picture
}
function Near($pixel, $colour) { [math]::Abs($pixel.R - $colour[0]) + [math]::Abs($pixel.G - $colour[1]) + [math]::Abs($pixel.B - $colour[2]) -lt 60 }
# Paints a screen and checks that the viewer shows the colour, in the screen's own shape.
function CheckViewerShows($v, $m, $name, $colour, $save) {
  Paint $m $colour
  $script:seen = "no window"
  $ok = WaitFor 25 {
    $picture = ViewerPicture $v; if (-not $picture) { return $false }
    # Not the very middle, where the mouse pointer is.
    $x = [int]($picture.Width * 0.4); $y = [int]($picture.Height * 0.4); $c = $picture.GetPixel($x, $y)
    $script:seen = "$($c.R),$($c.G),$($c.B)"
    $hit = Near $c $colour
    if ($hit) {
      $wide = @(0..($picture.Width - 1) | Where-Object { Near $picture.GetPixel($_, $y) $colour }).Count
      $high = @(0..($picture.Height - 1) | Where-Object { Near $picture.GetPixel($x, $_) $colour }).Count
      $script:shape = $wide / $high; $script:seen = "$wide x $high of the window's $($picture.Width) x $($picture.Height)"
    }
    $picture.Save("$Out\$save.png"); $picture.Dispose(); return $hit
  }
  Check "the viewer shows $name" $ok $script:seen
  if ($ok) {
    $real = $m.W / $m.H
    Check "in the screen's shape" ([math]::Abs($script:shape / $real - 1) -lt 0.03) ("{0:n2} for a {1}x{2} screen" -f $script:shape, $m.W, $m.H)
  }
}
function Photograph($name) {
  foreach ($m in [Native]::Monitors()) {
    try {
      $picture = [Drawing.Bitmap]::new($m.W, $m.H); $g = [Drawing.Graphics]::FromImage($picture)
      $g.CopyFromScreen($m.X, $m.Y, 0, 0, $picture.Size); $g.Dispose()
      $picture.Save("$Out\$name-$($m.Device -replace '\W').png"); $picture.Dispose()
    } catch { Say "no picture of $($m.Device): $_" }
  }
}
function Fetch($url, $hash, $folder) {
  $zip = "$work\$(Split-Path $url -Leaf)"
  Invoke-WebRequest $url -OutFile $zip
  if ((Get-FileHash $zip -Algorithm SHA256).Hash -ne $hash) { throw "$url is not the file this test was written for" }
  Expand-Archive $zip $folder
}
function InstallDriver {
  Fetch $driverUrl $driver[1] "$work\driver"; Fetch $nefconUrl $nefconHash "$work\nefcon"
  $catalog = Get-ChildItem "$work\driver" -Recurse -Filter *.cat | Select-Object -First 1
  $certs = [Security.Cryptography.X509Certificates.X509Certificate2Collection]::new(); $certs.Import([IO.File]::ReadAllBytes($catalog.FullName))
  foreach ($c in $certs) {
    [IO.File]::WriteAllBytes("$work\signer.cer", $c.Export('Cert'))
    [void](Import-Certificate "$work\signer.cer" -CertStoreLocation Cert:\LocalMachine\TrustedPublisher)
  }
  $inf = Get-ChildItem "$work\driver" -Recurse -Filter MttVDD.inf | Select-Object -First 1
  $tool = Get-ChildItem "$work\nefcon" -Recurse -Filter nefconw.exe | Where-Object FullName -Match $(if ($arm) { 'ARM64' } else { 'x64' }) | Select-Object -First 1
  $p = Start-Process $tool.FullName -ArgumentList "install `"$($inf.FullName)`" Root\MttVDD" -Wait -PassThru -NoNewWindow
  if ($p.ExitCode -ne 0) { throw "the driver was not installed: $($p.ExitCode)" }
}

$red = 208, 32, 32; $green = 32, 160, 64; $blue = 32, 64, 208
$sharing = $null; $viewer = $null
try {
  $os = Get-CimInstance Win32_OperatingSystem
  Say "$($os.Caption) $($os.Version), $(& $hostExe --version)"
  # Windows 11 asks about a program that listens, in a box above everything else.
  [void](New-NetFirewallRule -DisplayName "Renderd test" -Direction Inbound -Program $hostExe -Action Allow)
  # 5:4, which no size of the driver has, so that a stretched picture shows.
  $main = MainScreen
  if ([Native]::Arrange($main.Device, 0, 0, 1280, 1024) -ne 0) { Say "the main screen has no 1280x1024" }
  Start-Sleep 1; Say "main screen: $(Describe (MainScreen))"

  Say "--- Without the driver"
  $sharing = StartHost "host-mirror"
  $list = ""
  $listed = WaitFor 15 { $script:list = & $viewerExe --list-hosts 3 2>$null; $script:list -match ":$port" -and $script:list -notmatch '127\.0\.0\.1' }
  Check "a viewer lists this computer" $listed $script:list
  $viewer = StartViewer "viewer-refused" ""
  Check "the viewer finds it and is asked for a PIN" (WaitFor 40 { LogHas "$Out\viewer-refused.log" "needs a PIN" })
  Stop-Process -Id $viewer.Id -Force -ErrorAction SilentlyContinue
  $pin = (Select-String -Path "$Out\host-mirror.log" -Pattern 'Pairing PIN: (\d{6})' | Select-Object -Last 1).Matches.Groups[1].Value
  $viewer = StartViewer "viewer-mirror" "--pin $pin"
  CheckViewerShows $viewer (MainScreen) "the main screen" $red "1-mirror"
  Check "the host says why it mirrors" (LogHas "$Out\host-mirror.log" "Extend needs a virtual monitor")
  StopPainting; CloseViewer $viewer; StopHost $sharing

  Say "--- With the driver"
  InstallDriver
  if (-not (WaitFor 25 { ExtraScreen })) { throw "the driver added no screen" }
  Say "the driver's own screen: $(Describe (ExtraScreen))"
  $sharing = StartHost "host-extend"
  Check "no extra screen while nobody watches" (WaitFor 10 { -not (ExtraScreen) }) (Describe (ExtraScreen))

  $viewer = StartViewer "viewer-first" ""
  Check "an extra screen appears for the viewer" (WaitFor 40 { ExtraScreen }) (Describe (ExtraScreen))
  Start-Sleep 1
  CheckViewerShows $viewer (ExtraScreen) "the extra screen" $green "2-extend"
  Photograph "2-extend"
  StopPainting
  $extra = ExtraScreen
  $moved = [Native]::Arrange($extra.Device, -$extra.W, 0, $extra.W, $extra.H)
  Start-Sleep 1; Say "moved to the left ($moved): $(Describe (ExtraScreen))"
  CloseViewer $viewer
  Check "the extra screen goes when the viewer leaves" (WaitFor 20 { -not (ExtraScreen) }) (Describe (ExtraScreen))

  $viewer = StartViewer "viewer-second" ""
  Check "it comes back where it was, on the left" (WaitFor 40 { $m = ExtraScreen; $m -and $m.X -lt 0 }) (Describe (ExtraScreen))
  Start-Sleep 1
  CheckViewerShows $viewer (ExtraScreen) "the extra screen again" $blue "3-again"
  StopPainting
  StopHost $sharing
  Check "no extra screen after sharing stops" (WaitFor 5 { -not (ExtraScreen) }) (Describe (ExtraScreen))
} catch {
  $failures++
  Say "FAIL  $_"
  Write-Host $_.ScriptStackTrace
} finally {
  StopPainting
  foreach ($p in $viewer, $sharing) { if ($p -and -not $p.HasExited) { Stop-Process -Id $p.Id -Force -ErrorAction SilentlyContinue } }
  Get-Process renderd-host, renderd-viewer -ErrorAction SilentlyContinue | Where-Object Path -In $hostExe, $viewerExe | Stop-Process -Force -ErrorAction SilentlyContinue
}
if ($failures) {
  foreach ($log in Get-ChildItem $Out -Filter *.log) {
    Write-Host "::group::$($log.Name)"; Get-Content $log.FullName -Tail 60; Write-Host "::endgroup::"
  }
}
Say "$failures failure(s)"
exit $failures
