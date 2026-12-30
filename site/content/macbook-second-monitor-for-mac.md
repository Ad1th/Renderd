+++
title = "Use a MacBook as a second monitor for another Mac"
description = "How to use a spare MacBook as a second monitor for another Mac: AirPlay first, because it is built in, and Renderd step by step when AirPlay does not fit."
date = 2026-12-25
template = "guide.html"

[extra]
rail = "Mac and Mac"
heading = "Use a MacBook as a second monitor for another Mac."
lede = "A MacBook has no video input, so a cable from the other Mac shows nothing. The picture has to travel over the network, and there are two free ways to do that."
+++

## Try AirPlay first

Recent Macs can receive a screen without any app. Both need a recent macOS, and Apple limits this to newer models.

1. On the spare MacBook, open System Settings, General, AirDrop & Handoff (or AirDrop & Continuity), and turn on AirPlay Receiver.
2. On the Mac you work on, open Control Center, Screen Mirroring, and pick the MacBook.
3. Open Screen Mirroring again and choose to use it as a separate or extended display.

If that works well for you, you do not need Renderd.

## When Renderd fits better

- AirPlay stutters or drops on your network.
- You want one app that also works with a Windows or Linux laptop.
- You want to use the other computer's mouse and keyboard, or share files and the clipboard, in the same app.

Both Macs need Apple Silicon (M1 or later) and macOS 13 or later. Renderd does not run on Intel Macs.

## Set it up with Renderd

1. On both Macs, paste this in Terminal, then open Renderd from Applications.

```sh
curl -fsSL https://renderd.adith.xyz/install.sh | sh
```

2. On the Mac you work on, press Start sharing. Allow Screen Recording when macOS asks, then open Renderd again.
3. On the spare MacBook, open the settings in Renderd and choose Shows a screen under This computer. Then press Find a computer.
4. The first Mac shows a six-digit PIN. Press Cancel on the MacBook, type the PIN and connect again. You do this once.
5. On the first Mac, open System Settings, Displays, and drag Renderd Display to the side where the MacBook sits.

## What to expect

The MacBook decodes the video in hardware but draws it on the CPU for now, so a very high resolution can look less smooth than on a Windows or Linux computer. Mac to Mac has also had less testing than Mac to Windows. If something does not work, [tell us](https://github.com/Ad1th/Renderd/issues).
