+++
title = "Use a Windows laptop as a second monitor for a Mac, free"
description = "How to use a Windows 10 or 11 laptop as a second monitor for a Mac: the free way with Renderd, step by step, and the other tools that can do it."
date = 2026-12-25
template = "guide.html"

[extra]
rail = "Mac and Windows laptop"
heading = "Use a Windows laptop as a second monitor for your Mac."
lede = "Renderd is a free app that turns the laptop into a real extra display for the Mac, over your own network. A cable from the Mac to the laptop's HDMI port shows nothing, because that port only sends a picture out."
+++

## What you need

- A Mac with Apple Silicon (M1 or later) on macOS 13 or later.
- A laptop or PC with Windows 10 or 11.
- Both on the same network. Ethernet or 5 GHz Wi-Fi gives the steadiest picture.

## Set it up with Renderd

1. On the Mac, paste this in Terminal, then open Renderd from Applications.

```sh
curl -fsSL https://renderd.adith.xyz/install.sh | sh
```

2. Press Start sharing. Allow Screen Recording when macOS asks, then open Renderd again.
3. On the Windows laptop, run the installer from the [download page](/download/) and press Find a computer.
4. The Mac shows a six-digit PIN. Press Cancel on the laptop, type the PIN and connect again. You do this once.
5. On the Mac, open System Settings, Displays, and drag Renderd Display to the side where the laptop sits.

You can now drag windows from the Mac onto the laptop. It is an extra display, not a copy of the first one.

## If the picture stutters

- Move both computers closer to the router, or use a cable for one of them.
- Use 5 GHz or 6 GHz Wi-Fi, not 2.4 GHz.
- A Thunderbolt or USB4 cable that makes a network link between the two also works.

## Other ways to do it

[All of them side by side](/second-monitor-apps-compared/), or in short:

- **BetterCast**, **OpenDisplay** and **Osplay** are free and open source too. OpenDisplay's Windows app is a beta.
- **DeskJoin Screen** is free too, and also runs on Intel Macs.
- **Duet Display** is a paid app with an account. It suits you if you want one product across phones, tablets and computers.
- **Deskreen** shows the Mac in a web browser, so the laptop needs no app. A true extra display needs a dummy display plug.
- **AirPlay receiver apps** for Windows can mirror or extend a Mac. Many are paid.
- **spacedesk** has a Mac version in beta, for macOS 14.4 or later.
