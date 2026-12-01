# Renderd on Linux

Renderd runs on Linux both as a viewer (it shows another computer's screen) and as a host (it shares this computer's screen). This guide covers what is supported, how to set up video acceleration, how the desktop asks for the screen, the firewall rules to open, and what to check when something does not work.

## Supported systems

| | |
|---|---|
| **Distributions** | Ubuntu 22.04 and newer, Debian 12 and newer, Fedora 39 and newer, Arch Linux. Other distributions with glibc 2.35 or newer should work too. |
| **CPUs** | x86_64 and aarch64 (64-bit ARM). |
| **Desktops** | GNOME and KDE Plasma on Wayland or X11, wlroots compositors such as Sway and Hyprland (with `xdg-desktop-portal-wlr`), and plain X11 sessions. |

The release builds are made on Ubuntu 22.04, so they run on anything with glibc 2.35 or newer. FFmpeg is built into the host and viewer binaries; you do not need an FFmpeg package.

## Installing

The quickest way is the install script. It puts Renderd under `~/.local` and does not touch system packages:

```bash
curl -fsSL https://renderd.xyz/install.sh | sh
```

Add `--system` to install under `/usr/local` for every user (it uses `sudo`), `--version v1.1.0` to pick a release, and run it again with `--uninstall` to remove everything it installed. If a library is missing the script prints the install command for your distribution and carries on.

Prefer your package manager? Each release has a `.deb` and an `.rpm` for both architectures:

```bash
sudo apt install ./renderd_1.1.0_amd64.deb          # Debian, Ubuntu
sudo dnf install ./renderd-1.1.0-1.x86_64.rpm       # Fedora
```

Use `arm64` in the `.deb` name and `aarch64` in the `.rpm` name on ARM. Check any download against `SHA256SUMS.txt` from the same release page:

```bash
sha256sum --check --ignore-missing SHA256SUMS.txt
```

You get three programs: `renderd` (the desktop app, with a menu entry), `renderd-host` and `renderd-viewer`. The desktop app starts the other two for you. Everything it does can also be done from a terminal.
