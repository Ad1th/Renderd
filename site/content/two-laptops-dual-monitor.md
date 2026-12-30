+++
title = "Use two laptops as dual monitors"
description = "How to turn a second laptop into an extra monitor, for every mix of Mac, Windows and Linux: what is built in, and the free app that covers the rest."
date = 2026-12-25
template = "guide.html"

[extra]
rail = "Every mix of two laptops"
heading = "Use two laptops as dual monitors."
lede = "Renderd works between any two of Mac, Windows and Linux. For some pairs there is also something built in. Find yours in the table."
+++

| You work on | Spare screen | Renderd | Also built in |
|---|---|---|---|
| Mac | Windows laptop | [Extends](/windows-laptop-second-monitor-mac/) | Nothing |
| Mac | Linux laptop | Extends | Nothing |
| Mac | Another Mac | [Extends](/macbook-second-monitor-for-mac/) | AirPlay to Mac |
| Windows | Windows laptop | Extends with a free driver | Wireless Display |
| Windows | Mac | [Extends](/mac-second-monitor-windows-pc/) with a free driver | Nothing |
| Windows | Linux laptop | Extends with a free driver | Nothing |
| Linux | Any of them | [Extends](/laptop-second-monitor-linux/) on GNOME or KDE Plasma | GNOME's Remote Desktop |

Where something is built in, try that first. It needs no install. If your spare screen is an iPad and you work on a Mac, use Sidecar.

## How it goes with Renderd

1. [Install Renderd](/download/) on both computers. Macs need Apple Silicon.
2. On the computer you work on, choose Shares its screen in the settings under This computer. A Mac starts that way.
3. On the spare one, choose Shows a screen. Windows and Linux start that way.
4. Press Start sharing on the first and the Find button on the second.
5. Type the six-digit PIN once.

## Two Windows laptops

Windows can do this without another app when both laptops support Miracast.

1. On the spare laptop, open Settings, System, Projecting to this PC, and add the Wireless Display feature if Windows asks.
2. On the laptop you work on, press Windows and K, and pick the spare laptop.
3. Press Windows and P, and pick Extend.

When Miracast is missing or unstable, spacedesk and Renderd both do the job over your network.

## Extending a Windows laptop

Windows does not let an app add a display, so install the free [Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases) on the laptop you work on. Then pick Extend in Renderd. Without the driver, Renderd mirrors the main screen. The spare computer needs nothing extra.

Once the driver is installed, Windows has an extra screen that you cannot see. Renderd takes it away when you start sharing, and it comes back only while the spare laptop shows it.

## Extending a Linux laptop

Your desktop has to offer a virtual screen. GNOME does since version 44 and KDE Plasma since 6.5, and they ask you to allow it when you start sharing. Other desktops, such as Sway, mirror a screen instead. This only matters on the laptop you work on; the spare one can run any desktop. [The Linux guide](/laptop-second-monitor-linux/) has the steps and the alternatives.

## Can you use an HDMI cable?

Almost never. The HDMI or USB-C port on a laptop sends a picture out and does not take one in. To use a cable, you need a capture card, and it shows a copy with some delay. A Thunderbolt or USB4 cable between two computers can work as a fast network link, and Renderd uses it like any other network.
