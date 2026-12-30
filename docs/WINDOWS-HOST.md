# Sharing a Windows PC

From v1.3 the Windows build of Renderd can share its screen as well as show one. The
desktop app runs `renderd-host.exe` for this, as it does on macOS and Linux.

## What it uses

- Capture: Windows.Graphics.Capture (Windows 10 version 2004 or later). The yellow
  capture border is turned off where Windows allows it.
- Encode: FFmpeg 8.1, LGPL build, shipped as DLLs beside the programs. The host picks the
  first GPU encoder that works: NVIDIA NVENC, AMD AMF, Intel Quick Sync, then Media
  Foundation. There is no software x264 encoder, because that would make the build GPL.
- Input from the viewer: SendInput, mapped to the shared monitor.
- Discovery: the Windows mDNS API, so viewers find the PC by itself.

## Extend

Windows cannot add a display from an app; it needs an indirect display driver. Renderd
does not ship one, because a driver must be signed through Microsoft, which costs money.
The free, MIT licensed Virtual Display Driver is already signed:

1. Download it from https://github.com/VirtualDrivers/Virtual-Display-Driver/releases and
   install it (the installer or its control app). Windows then has an extra screen that you
   cannot see. Renderd takes it away in the next step.
2. In Renderd, pick Extend and press Start sharing.
3. The first time, Windows may ask whether Renderd can use the network. Allow it, or no
   other computer can connect.

The extra screen is there only while another computer shows it. When one connects, Renderd
puts the driver's monitor on the desktop: where it was last time, or to the right of your
own screens. It gets the largest of the driver's sizes that fits the other computer's
screen. When that computer leaves, or you stop sharing, the monitor goes, and Windows moves
its windows to your own screens. If the driver is missing, the host mirrors the main display
and the app shows a notice with a link to the driver.

- The driver mostly has 16:9 sizes. On a screen of another shape, such as a MacBook's, the
  picture has black bars at the top and bottom. To fill it, add that screen's size to the
  driver's `vdd_settings.xml`.
- Windows can bring the extra screen back while nobody shows it: when you plug in another
  monitor, press Windows+P, or the PC loses power while it shares. Start sharing once more to
  clear it. Or open Settings, System, Display, pick that screen and choose "Disconnect this
  display".
- Renderd takes any monitor of this driver, also one that another program uses, unless it is
  your main display.

## Mirror

Mirror captures one monitor. In settings, "Display to mirror" picks it: 0 is the main
display, 1 and up count all monitors in the order Windows lists them.

## Build it yourself

```powershell
.\tools\package-windows\get-ffmpeg.ps1 -Target x86_64-pc-windows-msvc
cargo build --release -p renderd-desktop -p renderd-viewer -p renderd-host
```

`get-ffmpeg.ps1` downloads FFmpeg into `target\ffmpeg` and prints the `FFMPEG_DIR` to set.
Copy `avcodec-*.dll`, `avutil-*.dll`, `swscale-*.dll` and `swresample-*.dll` from its `bin`
folder beside `renderd-host.exe`.

## What is tested

Every change is run on a Windows Server 2025 desktop: a viewer finds the PC, is asked for the
PIN, mirrors the screen without the driver and extends it with the driver
(`tools/e2e-windows/run.ps1`). Version 1.4.2 also passed on Windows 11 for ARM.

Those machines have no GPU, so the NVIDIA, AMD and Intel encoders are not covered. Please
report a GPU whose encoder fails, with the activity log from the app's settings.
