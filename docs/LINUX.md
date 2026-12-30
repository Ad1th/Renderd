# Renderd on Linux

Renderd runs on Linux both as a viewer (it shows another computer's screen) and as a host (it shares this computer's screen). This guide covers what is supported, how to set up video acceleration, how the desktop asks for the screen, the firewall rules to open, and what to check when something does not work.

## Supported systems

| | |
|---|---|
| **Distributions** | Ubuntu 22.04 and newer, Debian 12 and newer, Fedora 39 and newer, Arch Linux. Other distributions with glibc 2.35 or newer should work too. |
| **CPUs** | x86_64 and aarch64 (64-bit ARM). |
| **Desktops** | GNOME and KDE Plasma on Wayland or X11, wlroots compositors such as Sway and Hyprland (with `xdg-desktop-portal-wlr`), and plain X11 sessions. |

Sharing is tested on a real GNOME 46 desktop in CI (`tools/e2e-linux/gnome.sh`): GNOME adds a virtual monitor, the viewer shows it, and a second visit needs no new answer. The same steps passed on KDE Plasma 6.6 (Ubuntu 26.04) with version 1.4.0, in a single run on 30 December 2026 that is not part of CI. What this guide says about Plasma 5.25 to 6.5 comes from KDE's code.

The release builds are made on Ubuntu 22.04, so they run on anything with glibc 2.35 or newer. FFmpeg is built into the host and viewer binaries; you do not need an FFmpeg package.

## Installing

The quickest way is the install script. It puts Renderd under `~/.local` and does not touch system packages:

```bash
curl -fsSL https://renderd.adith.xyz/install.sh | sh
```

Add `--system` to install under `/usr/local` for every user (it uses `sudo`), `--version v1.1.0` to pick a release, and run it again with `--uninstall` to remove everything it installed. If a library is missing the script prints the install command for your distribution and carries on.

Prefer your package manager? Each release has a `.deb` and an `.rpm` for both architectures:

```bash
sudo apt install ./renderd-stream_1.1.0_amd64.deb   # Debian, Ubuntu
sudo dnf install ./renderd-stream-1.1.0-1.x86_64.rpm # Fedora
```

Use `arm64` in the `.deb` name and `aarch64` in the `.rpm` name on ARM. The package is called `renderd-stream`, because Debian and Ubuntu already have an unrelated `renderd` package (a map tile server). Remove it with `sudo apt remove renderd-stream` or `sudo dnf remove renderd-stream`. Check any download against `SHA256SUMS.txt` from the same release page:

```bash
sha256sum --check --ignore-missing SHA256SUMS.txt
```

You get three programs: `renderd` (the desktop app, with a menu entry), `renderd-host` and `renderd-viewer`. The desktop app starts the other two for you. Everything it does can also be done from a terminal.

## Video acceleration (VA-API)

Decoding on the viewer and encoding on the host use VA-API when the GPU supports it. Without it Renderd falls back to software, which works but uses much more CPU and adds latency at high resolutions.

Install the driver for your GPU, then check it with `vainfo` (package `vainfo` on Debian and Ubuntu, `libva-utils` on Fedora and Arch). The check works when the output lists profiles such as `VAProfileH264Main` and `VAProfileHEVCMain`, and fails with an error about a missing driver or device when it does not.

| GPU | Debian and Ubuntu | Fedora | Arch |
|---|---|---|---|
| **Intel** (Broadwell and newer) | `intel-media-va-driver` (or `intel-media-va-driver-non-free` for more codecs) | `intel-media-driver` | `intel-media-driver` |
| **Intel** (older than Broadwell) | `i965-va-driver` | `libva-intel-driver` | `libva-intel-driver` |
| **AMD** (Radeon) | `mesa-va-drivers` | `mesa-va-drivers` (from RPM Fusion `-freeworld` if H.264 or HEVC is missing) | `libva-mesa-driver` |
| **NVIDIA** | See the next section | | |

Fedora ships Mesa's VA-API drivers without the patent-encumbered codecs. If `vainfo` lacks H.264 and HEVC there, swap in the `-freeworld` build from RPM Fusion (`sudo dnf swap mesa-va-drivers mesa-va-drivers-freeworld`).

On a system with more than one GPU, `vainfo` shows the first device. To test another, pass it explicitly:

```bash
vainfo --display drm --device /dev/dri/renderD129
```

Your user needs access to the render device. On most distributions membership of the `render` group is enough (`sudo usermod -aG render $USER`, then log out and in), and a normal desktop login already has it.

### NVIDIA

NVIDIA does not provide VA-API itself.

- **Host (encoding):** NVENC is the hardware encoder for NVIDIA cards. It comes with the proprietary driver, so there is no VA-API setup for it. If the host cannot open the hardware encoder it logs why and falls back to a software encoder (run with `RUST_LOG=debug` to see which one it chose).
- **Viewer (decoding):** install [`nvidia-vaapi-driver`](https://github.com/elFarto/nvidia-vaapi-driver) (packaged by RPM Fusion and Arch, and by some Debian and Ubuntu releases; otherwise build it from the project page) and set `NVD_BACKEND=direct` and `LIBVA_DRIVER_NAME=nvidia` in the environment. Check with `vainfo`. Without it the viewer decodes in software.
- The open source `nouveau` driver has no video acceleration. Renderd falls back to software on it.

The driver needs `nvidia-drm.modeset=1` on the kernel command line. Most distributions set it already when they install the driver.

## Wayland and X11

The viewer opens an ordinary window on either, so there is nothing to configure. On Wayland, fullscreen and window placement are decided by the compositor.

Sharing a screen goes through the desktop portal on both Wayland and X11, so the same steps apply. Your session needs:

- `xdg-desktop-portal`, plus the backend for your desktop: `xdg-desktop-portal-gnome` on GNOME, `xdg-desktop-portal-kde` on KDE Plasma, `xdg-desktop-portal-wlr` on Sway and other wlroots compositors, or `xdg-desktop-portal-hyprland` on Hyprland. A generic `xdg-desktop-portal-gtk` alone cannot share a screen.
- PipeWire running (`pipewire` and `wireplumber` services, the default on current distributions).

Check that the portal is up with `systemctl --user status xdg-desktop-portal`.

Tools that start Renderd outside a normal login (a systemd service, an SSH session) usually lack the session variables the portal needs, such as `DBUS_SESSION_BUS_ADDRESS` and `WAYLAND_DISPLAY`. Start it from the desktop session instead, or use the desktop app's `--start` option as a login item.

## The screen sharing prompt

When the host starts, your desktop shows its own screen sharing dialog and asks which screen or window to share. Renderd cannot capture anything until you choose, and it never chooses for you. This is why the desktop app has no "allow screen recording" step on Linux, unlike macOS.

Depending on the desktop, the dialog may offer to remember your choice. When you accept, the portal gives Renderd a restore token. Renderd keeps it in `$XDG_STATE_HOME/renderd/` (usually `~/.local/state/renderd/`), in `portal-restore-token` for a monitor and `portal-restore-token-virtual` for a virtual screen, so the next start can reuse the same choice without asking again. If the saved choice no longer works (for example the monitor was unplugged) the dialog simply appears again. To forget a remembered choice, revoke it in your desktop's settings (on GNOME, Settings, Privacy, Screen Sharing; on KDE, System Settings, Permissions), or delete the token file. The prompt appears again after that.

### Extend and mirror

The host has the same two modes as on macOS, set with `--mode extend` or `--mode mirror` (or the Extend and Mirror switch in the desktop app).

- **Extend** (the default) asks the portal for a virtual monitor, so the viewer works as an extra display. GNOME sizes it to the viewer's screen, and KDE starts it at 1920x1080. This needs a portal that offers virtual monitors: GNOME 44 or later and KDE Plasma 6.5 or later do. Ubuntu 22.04 and Debian 12 come with an older GNOME. When the portal has none, the host logs a warning and mirrors a monitor instead. On Plasma 5.25 to 6.4 the dialog still lists **New Virtual Output** next to your monitors: pick it to extend.
- **Mirror** asks the portal for a monitor, and the portal's dialog lets you pick which one. `--display-id` does not apply on Linux because of this; it is a macOS option.

## Control from the viewer (remote input)

A Linux host can let the viewer use its mouse and keyboard. Turn it on as on macOS: **Allow control from the other computer** in the desktop app's settings, `renderd-host --remote-input`, or `remote_input = true` under `[host]`. It is off by default and always turns on PIN pairing.

Input goes through the desktop's Remote Desktop portal, the same way GNOME's and KDE's own remote desktop tools work. With control on, the host asks for the screen and for the keyboard and pointer together, so the desktop shows one dialog, not two. Leave **Allow remote interaction** (the wording varies by desktop) turned on in that dialog, or the viewer can only watch. Your choice can be remembered like a screen choice; the token goes in `remote-desktop-restore-token` (or `remote-desktop-restore-token-virtual` in extend mode) next to the screen sharing ones.

This needs a portal backend with a Remote Desktop interface: `xdg-desktop-portal-gnome` on GNOME or `xdg-desktop-portal-kde` on KDE Plasma. The wlroots and Hyprland backends have none, and a plain X11 session without a portal cannot take remote input. When the desktop has no Remote Desktop portal, the host logs why, shares the screen only, and tells the viewer that input is off.

The pointer lands on the shared screen, in mirror and in extend mode. Keys are sent as physical keys, so the host's keyboard layout decides the characters, and the host's desktop does the key repeat.

## Network and firewall

Renderd uses two UDP ports:

| Port | Used for | Needed on |
|---|---|---|
| **UDP 4433** | The video stream and its control channel (QUIC). Change it with `--port` on the host or in the app's settings. | The host (incoming) |
| **UDP 5353** | mDNS, which lets the viewer find the host by itself. | Both (incoming) |

A viewer only makes outgoing connections, so the stream itself needs no open port on the viewer. It does need to receive mDNS answers to find hosts automatically.

Most desktop Linux installs have no firewall rules blocking this. If yours does, open the ports on the host.

**ufw** (Ubuntu, Debian):

```bash
sudo ufw allow 4433/udp
sudo ufw allow 5353/udp
```

**firewalld** (Fedora and others):

```bash
sudo firewall-cmd --permanent --add-port=4433/udp
sudo firewall-cmd --permanent --add-service=mdns
sudo firewall-cmd --reload
```

`--add-service=mdns` opens UDP 5353. To limit this to your home network, put the interface in a trusted zone or use `--add-rich-rule` with a source address instead of opening the ports to everyone.

### When discovery does not work

mDNS does not cross subnets and is often blocked by VPNs, guest Wi-Fi and some routers. If the viewer says it is looking for a computer and never finds one, connect by address instead. The host prints the address when it starts. In a terminal:

```bash
renderd-viewer --host 192.168.1.20:4433
```

A bare IP address uses port 4433. In the desktop app, type the address into the field above the **Find a computer** button. Connecting by address always works if the two machines can reach each other, and discovery is only a convenience on top of it.

If `avahi-daemon` is not running or you use `systemd-resolved` with mDNS turned off, discovery can still work, because Renderd does its own mDNS rather than going through those services. A firewall on either machine that drops UDP 5353 is the usual cause when it does not.

## Troubleshooting

### Get more detail

Both programs read the standard `RUST_LOG` variable. It overrides `--log-level`.

```bash
RUST_LOG=debug renderd-host
RUST_LOG=debug renderd-viewer --host 192.168.1.20:4433
RUST_LOG=renderd_viewer=trace,renderd_net=debug renderd-viewer
```

The desktop app shows the same log under **Settings, Activity**, and has a Copy button for pasting it into a bug report. Please include it, the output of `vainfo`, and your distribution and desktop.

### Common problems

| What you see | Likely cause and fix |
|---|---|
| `error while loading shared libraries: libva.so.2` (or `libva-drm.so.2`, `libdrm.so.2`, `libpipewire-0.3.so.0`, `libasound.so.2`, `libxkbcommon-x11.so.0`) | A runtime library is missing. Install `libva2 libva-drm2 libdrm2 libpipewire-0.3-0 libasound2 libxkbcommon-x11-0` on Debian and Ubuntu, `libva libdrm pipewire-libs alsa-lib libxkbcommon-x11` on Fedora, `libva libdrm libpipewire alsa-lib libxkbcommon-x11` on Arch. |
| The desktop app does not start, with a message about `libwebkit2gtk-4.1` or GTK | Install `libwebkit2gtk-4.1-0` and `libgtk-3-0` (Debian, Ubuntu), `webkit2gtk4.1 gtk3` (Fedora) or `webkit2gtk-4.1 gtk3` (Arch). `renderd-host` and `renderd-viewer` do not need them. |
| `vainfo` reports `failed to initialize display` or no driver | Install the driver for your GPU (see above) and make sure you can open `/dev/dri/renderD128`. |
| The picture is smooth but the CPU is busy | Decoding or encoding is in software. Check `vainfo`, and look for a line about falling back to software in the log (`RUST_LOG=debug`). |
| The host never shows a screen picker | The desktop portal is not running or has no backend for your desktop. See the Wayland and X11 section. Look at `journalctl --user -u xdg-desktop-portal -b`. |
| Remote input is on but the mouse and keyboard do nothing | The portal backend has no Remote Desktop interface (wlroots, Hyprland, plain X11), or remote interaction was turned off in the sharing dialog. The host log says which. Use GNOME or KDE Plasma, and allow remote interaction when asked. |
| The picker appears but the viewer shows nothing | PipeWire may not be running (`systemctl --user status pipewire wireplumber`). |
| `Address already in use` on start | Another program holds UDP 4433, often an old `renderd-host`. Stop it, or choose another port with `--port`. |
| The viewer stays at "Looking for a computer" | mDNS is blocked or the machines are on different subnets. Use `--host`, see above. |
| Connects, then drops after a few seconds | The network blocks or rate limits UDP. Try a wired connection, or check that UDP 4433 is open on the host. |

### Checking a headless machine

A host can run without a screen to check that the pipeline works end to end, for example in CI or on a server:

```bash
renderd-host --source test-pattern
```

It streams a generated picture instead of capturing a screen, so no portal or display is needed. Setting `RENDERD_HOST_SOURCE=test-pattern` does the same, and the default source is `screen`.

### Reporting a bug

Open an issue at <https://github.com/Ad1th/Renderd/issues> with the version (`renderd-host --version`), your distribution, desktop and GPU, whether you are on Wayland or X11, and a debug log.

## Building from source

The README has the package lists and commands for [building on Linux](../README.md#build-from-source-on-linux). In short: install the development packages, run `cargo build --release -p renderd-desktop -p renderd-host -p renderd-viewer`, and for binaries that carry their own FFmpeg build it first with `tools/ffmpeg-linux/build.sh` and add `--features static-ffmpeg` to the host and viewer builds.
