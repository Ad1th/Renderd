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
   install it (the installer or its control app).
2. In Renderd, pick Extend and press Start sharing.

When a viewer connects, Renderd asks the driver for one more monitor through its named pipe
(`\\.\pipe\MTTVirtualDisplayPipe`), sets it to the viewer's size, captures it, and puts the
monitor count back when the session ends. If the driver is missing, the host mirrors the
main display and the app shows a notice with a link to the driver.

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

## Not tested yet

This was built and checked on Windows build machines, not on real PCs with each GPU. Please
report a GPU whose encoder fails, with the activity log from the app's settings.
