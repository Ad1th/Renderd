+++
title = "Use two laptops as dual monitors"
description = "Which app to use to turn a second laptop into an extra monitor, for every mix of Mac, Windows and Linux. Built-in and free options first."
date = 2026-12-25
template = "guide.html"

[extra]
rail = "Every mix of two laptops"
heading = "Use two laptops as dual monitors."
lede = "Which tool fits depends on which laptop you work on and which one is the spare screen. Find your pair in the table."
+++

| You work on | Spare screen | Try first |
|---|---|---|
| Mac | Windows laptop | [Renderd](/windows-laptop-second-monitor-mac/) |
| Mac | Linux laptop | Renderd |
| Mac | Another Mac | AirPlay to Mac, built in on recent Macs |
| Mac | iPad | Sidecar, built in |
| Windows | Windows laptop | Wireless Display, built in. See below |
| Windows | Mac or Linux laptop | Renderd with the free Virtual Display Driver |
| Linux | Any | Renderd. Extending needs a recent GNOME or KDE Plasma |

## Two Windows laptops

Windows can do this without another app when both laptops support Miracast.

1. On the spare laptop, open Settings, System, Projecting to this PC, and add the Wireless Display feature if Windows asks.
2. On the laptop you work on, press Windows and K, and pick the spare laptop.
3. Press Windows and P, and pick Extend.

spacedesk is a good second choice when Miracast is missing or unstable.

## A Windows laptop with a Mac as the screen

Renderd shares a Windows PC since version 1.3. Windows does not let an app add a display, so install the free [Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases) first. Then open Renderd on both, choose Shares its screen on the Windows laptop, and pick Extend. Without the driver it mirrors the main screen.

## Can you use an HDMI cable?

Almost never. The HDMI or USB-C port on a laptop sends a picture out and does not take one in. To use a cable, you need a capture card, and it shows a copy with some delay. A Thunderbolt or USB4 cable between two computers can work as a fast network link, and Renderd uses it like any other network.
