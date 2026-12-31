+++
title = "Use a Mac as a second monitor for a Windows PC, free"
description = "How to use a MacBook or iMac as a second monitor for a Windows 10 or 11 PC: free, step by step, what to use with an Intel Mac, and why a cable does not work."
date = 2026-12-31
template = "guide.html"

[extra]
rail = "Windows PC and Mac"
heading = "Use a Mac as a second monitor for a Windows PC."
lede = "Windows and macOS have nothing built in for this, and a cable from the PC shows nothing on a Mac. A free app on both computers sends the picture over your own network instead."
+++

## Which app to use

| Your Mac | Try first |
|---|---|
| Apple Silicon (M1 or later) | Renderd, Osplay or DeskJoin Screen |
| Intel | DeskJoin Screen, or spacedesk in the Mac's web browser |

All four are free for personal use. Renderd can also use the Mac's trackpad and keyboard on the PC, and it works with Linux. Osplay and DeskJoin Screen install the display driver for you. [The comparison](/second-monitor-apps-compared/) has the limits of each.

## Set it up with Renderd

You need a PC with Windows 10 or 11 and a Mac with Apple Silicon on macOS 13 or later, both on the same network.

1. On the PC, install the free Virtual Display Driver once, because Windows does not let an app add a display. Download [Virtual Driver Control](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/latest), open it and choose Download & install under Display driver lifecycle.
2. On the PC, run the Renderd installer from the [download page](/download/). In its settings, choose Shares its screen under This computer.
3. Pick Extend and press Start sharing. If Windows asks whether Renderd may use the network, press Allow.
4. On the Mac, paste this in Terminal, then open Renderd from Applications.

```sh
curl -fsSL https://renderd.adith.xyz/install.sh | sh
```

5. On the Mac, choose Shows a screen in the settings, then press Find a computer. Press Allow if macOS asks about the local network.
6. The PC shows a six-digit PIN. Type it on the Mac and press Connect. You do this once.
7. On the PC, open Settings, System, Display, and drag the new screen to the side where the Mac stands.

You can now drag windows from the PC onto the Mac. The extra screen is there only while the Mac shows it.

Without the driver, Renderd still works, but the Mac shows a copy of the PC's screen.

## Black bars at the top and bottom

A MacBook's screen is taller than the driver's usual sizes, so the picture gets thin black bars. To fill the screen, add your Mac's size in Virtual Driver Control, then connect again.

## Can you use a cable?

- **HDMI or USB-C:** no. These ports on a Mac send a picture out and do not take one in.
- **An old iMac:** no. Apple's Target Display Mode turned some iMacs from 2009 to 2014 into a monitor, but [only for another Mac](https://support.apple.com/en-us/105126).
- **A USB capture card:** yes, with limits. The Mac shows the PC's HDMI picture in a window, usually with some delay.

## What we have tested

Every change to Renderd is tried on a real Windows desktop: it adds the screen, sends the picture and takes the screen away again. For version 1.4.2 we also clicked through the Mac app as a second screen, on macOS 15 and macOS 26. We also shared a Windows PC to a Mac over the internet, and the Mac showed the PC's screen. We have not yet tried a real PC and a real Mac side by side on one network. If something does not work, [tell us](https://github.com/Ad1th/Renderd/issues).
