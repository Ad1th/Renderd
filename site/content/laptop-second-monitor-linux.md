+++
title = "Use a laptop as a second monitor on Linux"
description = "Extend a Linux desktop onto a spare laptop for free: how to do it on GNOME and KDE Plasma, what both can do without an extra app, and what to use on Sway or Hyprland."
date = 2026-12-30
template = "guide.html"

[extra]
rail = "Linux and a spare laptop"
heading = "Use a laptop as a second monitor on Linux."
lede = "On GNOME and KDE Plasma, Renderd adds a second monitor and shows it on a spare laptop over your own network. The spare one can be a Linux or Windows laptop, or a Mac with Apple Silicon. Older versions and other desktops may need another tool, so find yours in the table."
+++

| Your desktop | Try first | Also possible |
|---|---|---|
| GNOME 44 or later | Renderd | GNOME's own Remote Desktop, Remio, Mirror Hall |
| GNOME 42 or 43 (Ubuntu 22.04, Debian 12) | GNOME's own Remote Desktop | Remio, or Renderd as a mirror |
| KDE Plasma 6.5 or later | Renderd | `krfb-virtualmonitor` from KDE, or Remio from Plasma 6.8 |
| KDE Plasma 5.25 to 6.4 | `krfb-virtualmonitor` from KDE | Renderd, if you pick New Virtual Output |
| Hyprland | OpenDisplay | Remio |
| Sway | Remio | Renderd as a mirror |

Renderd, OpenDisplay and Mirror Hall are free and open source. Remio is free for one extra screen. [The comparison](/second-monitor-apps-compared/) has the limits of each.

## With Renderd on GNOME or KDE Plasma

1. Install Renderd on both laptops. On Linux, run the command below, or take the [.deb or .rpm](/download/). The `renderd` package in Debian and Ubuntu is a map server, not this app.
2. On the laptop you work on, choose Shares its screen in the settings under This computer. Linux starts as the second screen, so do not skip this.
3. Press Start sharing there, and the Find button on the spare laptop. Type the six-digit PIN once.
4. Your desktop asks what to share. On GNOME, Virtual Monitor is already picked, so press Share. On KDE Plasma, click Share virtual screen, or New Virtual Output before Plasma 6.6.
5. In your desktop's display settings, drag the new screen to the side where the spare laptop stands.

```bash
curl -fsSL https://renderd.adith.xyz/install.sh | sh
```

<img src="/img/gnome-share-screen.png" width="720" height="560" loading="lazy" alt="GNOME's Share Screen window. Virtual Monitor is selected, Remember this selection is ticked, and the Share button is at the top right.">

Leave the box about remembering ticked, and your desktop does not ask again the next time. KDE starts the new screen at 1920 by 1080.

## What GNOME can do without an app

GNOME's Remote Desktop can add a monitor for whoever connects, instead of showing the one you have. The setting has been there since GNOME 42, but only in a terminal:

```bash
gsettings set org.gnome.desktop.remote-desktop.rdp screen-share-mode extend
```

Then open Settings, System, Remote Desktop, and switch on Desktop Sharing. Before GNOME 46, Remote Desktop is under Settings, Sharing. Connect from the spare laptop with a remote desktop app: Remote Desktop Connection on Windows, Windows App on a Mac, Connections on Linux. To go back, set the value to `mirror-primary`. We have not compared this way with Renderd.

## What KDE Plasma can do without an app

KDE has a small tool of its own, in the krfb package. It adds a monitor and shows it to a VNC viewer on the spare laptop:

```bash
krfb-virtualmonitor --resolution 1920x1080 --name spare --password choose-one
```

## On Sway and Hyprland

Their sharing window offers no virtual screen, so Renderd can only mirror there. Use Remio on either, or OpenDisplay on Hyprland. The spare laptop can run any desktop.

## What we have tested

Every change to Renderd is tried on a real GNOME 46 desktop, on Ubuntu 24.04. The test presses Share, checks that the second monitor's picture arrives, and checks that the next visit needs no new answer. On 30 December 2026 the same steps passed with version 1.4.0 on KDE Plasma 6.6, on Ubuntu 26.04. We have not tried Plasma 5.25 to 6.5.

All of this ran on one computer without a graphics chip, so it says nothing about delay between two laptops.

## When it does not work

- **Your desktop never asks.** Install `xdg-desktop-portal-gnome` on GNOME or `xdg-desktop-portal-kde` on KDE Plasma, then log out and in.
- **The spare laptop finds nothing.** Allow UDP ports 4433 and 5353 in the firewall of the laptop you work on, or type its address by hand.
- **The picture stutters.** Use 5 GHz Wi-Fi or a network cable, and check the [graphics drivers](https://github.com/Ad1th/Renderd/blob/main/docs/LINUX.md#video-acceleration-va-api).
