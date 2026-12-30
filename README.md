<p align="center">
  <img src="assets/brand/logo.svg" alt="Renderd Logo" width="480">
</p>

<h1 align="center">Use any laptop as a second monitor</h1>

<p align="center">
  Renderd turns a spare laptop into an extra display for a Mac, a Windows PC or a Linux computer.<br>
  Free and open source, with no account. An alternative to DeskIn, spacedesk, Duet Display and Sidecar.
</p>

<p align="center">
  <a href="https://renderd.adith.xyz">Website</a> ·
  <a href="https://renderd.adith.xyz/download/">Download</a> ·
  <a href="https://renderd.adith.xyz/two-laptops-dual-monitor/">Which setup do I have?</a>
</p>

<p align="center">
  <a href="https://github.com/Ad1th/Renderd/actions/workflows/ci.yml"><img src="https://github.com/Ad1th/Renderd/actions/workflows/ci.yml/badge.svg?branch=main" alt="CI"></a>
  <a href="https://github.com/Ad1th/Renderd/releases/latest"><img src="https://img.shields.io/github/v/release/Ad1th/Renderd" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-4CAF50.svg" alt="License: MIT"></a>
</p>

<p align="center">
  <img src="site/static/img/social-home.png" alt="A laptop and a second computer side by side, with one window dragged across both screens. Use any laptop as a second monitor." width="720">
</p>

You work on one computer, and another laptop or PC sits next to it. Renderd turns that one into an
extra display, over your own network. Drag windows across like on any monitor. There is no
account, no subscription and no cable to buy.

| You work on | Second screen | Extra display |
|---|---|---|
| Mac (Apple Silicon) | Mac, Windows or Linux | Yes |
| Windows 10 or 11 | Mac, Windows or Linux | With the free [Virtual Display Driver](docs/WINDOWS-HOST.md), otherwise it mirrors |
| Linux | Mac, Windows or Linux | On GNOME 44 or KDE Plasma 6.5 and later, otherwise it mirrors |

## Install

**Mac** (Apple Silicon, macOS 13 or later), in Terminal:

```bash
curl -fsSL https://renderd.adith.xyz/install.sh | sh
```

**Windows 10 or 11:** run `renderd-setup-…-x86_64-pc-windows-msvc.exe` from the
[latest release](https://github.com/Ad1th/Renderd/releases/latest) (`aarch64` for an ARM PC). It
is not code signed yet, so SmartScreen may ask: click More info, then Run anyway.

**Linux:** the same command as on the Mac, or a `.deb` or `.rpm`. See [Linux](#linux).

Then open Renderd on both. Press **Start sharing** on the computer you work on and the **Find**
button on the other. A Mac starts as the one that shares, Windows and Linux as the second screen;
switch with **This computer** in the settings. The first time, macOS asks for Screen Recording
permission and may ask about devices on your local network; allow both.

The computer that shares then shows a 6-digit PIN. Type it on the other one and press **Connect**.
Each computer does this once.

> [!IMPORTANT]
> Version 1.3 and earlier do not ask for a PIN when you only share the picture: anyone on the same
> network who runs Renderd can open the screen you share. Update the computer that shares its
> screen. To go back to no PIN, set `require_pairing = false` under `[crypto]` in the host config.

## What it does

- **Extends or mirrors** your desktop, with hardware video encoding and decoding where the
  computers have it.
- **Works in any mix** of Mac, Windows and Linux, in both directions.
- **Adapts to the network.** Bitrate and resolution drop when the link is poor and come back after.
- **Optional extras,** each off until you turn it on: [mouse and keyboard control](#control-the-mac-from-the-pc),
  [clipboard, files and audio](#clipboard-files-and-audio).
- **Crosses networks** with a [connection code](#connect-with-a-connection-code-no-server), with no server or account.
- **Updates itself** from signed releases.

There is no published delay figure yet. The [measuring tool](docs/TESTING-0001-acceptance.md) is in
the repository, and results will go here once they come from real hardware.

## Is it the right tool for you?

| You have | Consider |
|---|---|
| Two computers of different kinds: Mac, Windows, Linux | **Renderd** |
| Two Linux laptops | **Renderd** |
| Two Macs | AirPlay to Mac, built in on newer models, or **Renderd** ([guide](https://renderd.adith.xyz/macbook-second-monitor-for-mac/)) |
| A Mac and an iPad | Sidecar, built into macOS |
| A Mac and an iPhone, or an Android phone or tablet | [OpenDisplay](https://github.com/peetzweg/opendisplay) or [BetterCast](https://github.com/StephenLovino/BetterCast) |
| Two Windows laptops | Wireless Display (Miracast), built into Windows, or **Renderd** or spacedesk |
| Games streamed from a Windows PC | [Sunshine](https://github.com/LizardByte/Sunshine) and [Moonlight](https://github.com/moonlight-stream/moonlight-qt) |
| A second device with only a web browser | [Deskreen](https://github.com/pavlobu/deskreen) |

[All of them side by side](https://renderd.adith.xyz/second-monitor-apps-compared/), with prices and limits.

Not to be confused with [renderd](https://github.com/openstreetmap/mod_tile), the OpenStreetMap tile server.

The rest of this file is the technical reference.

---

## Architecture Overview

`Renderd` separates control plane signaling (QUIC Stream 0 with Protobuf framing) from data plane frame delivery (QUIC Datagrams with 16-byte fixed headers).

```mermaid
flowchart LR
    subgraph macOS Host ["macOS Host (Renderd Host Daemon)"]
        SCK["ScreenCaptureKit\n(Zero-Copy Frame Capture)"] --> VT["VideoToolbox\n(HEVC / H.264 HW Encoder)"]
        VT --> FRAG["Frame Fragmenter\n(Sliding-Window Datagrams)"]
        FRAG --> QUIC_H["QUIC Engine (quinn)\n(Stream 0 Control + Datagrams)"]
    end

    subgraph Transport ["Network Layer (Peer-to-Peer UDP)"]
        QUIC_H <== "Control Envelopes (Proto3)" ==> QUIC_V["QUIC Engine (quinn)"]
        QUIC_H -. "Video Datagrams" .-> QUIC_V
    end

    subgraph Windows Viewer ["Windows 10+ Viewer (Renderd Viewer Client)"]
        QUIC_V --> REASS["Fragment Reassembler\n(Sliding-Window, W=4 Frames)"]
        REASS --> MF["MediaFoundation\n(Hardware Video Decoder)"]
        MF --> D3D12["Direct3D12 Renderer\n(Zero-Copy Swapchain Present)"]
    end
```

On Linux the same transport and protocol sit on a different media pipeline. The host asks the desktop for a screen through `xdg-desktop-portal` and receives frames from PipeWire, then encodes them with FFmpeg (VA-API or NVENC when the GPU has them, software otherwise). The viewer decodes with FFmpeg (VA-API when available, software otherwise) and presents through `wgpu`. FFmpeg is linked statically in the release builds, so no system FFmpeg is needed.

### Protocol Layering

```
┌──────────────────────────────────────────────────────────────────┐
│  Stream 0 (Control Plane): [u32 length][Protobuf Envelope]       │
├──────────────────────────────────────────────────────────────────┤
│  Datagrams (Data Plane):   [16-byte Fragment Header][Payload]   │
└──────────────────────────────────────────────────────────────────┘
```

---

## Key Features

- **`renderd-proto`:** Shared Protobuf definitions, envelope validation, and domain newtypes (`FrameId`, `FragmentId`, `BitrateKbps`).
- **`renderd-config`:** Layered configuration loader with TOML template defaults, environment variable overrides (`RENDERD_*`), and CLI flag parsing.
- **`renderd-frame`:** Low-overhead 16-byte fragment header codec and out-of-order sliding-window reassembly state machine.
- **`renderd-clock`:** Presentation clock estimation, rolling network statistics, and monotonic instant tracking for vsync phase alignment.
- **`renderd-abr`:** Adaptive Bitrate control algorithm with AIMD state transitions, panic state keyframe requests, and bandwidth probing.
- **`renderd-crypto`:** PIN pairing with SPAKE2 (the `spake2` crate, Ed25519 group), HKDF-SHA256 key derivation, and HMAC-SHA256 proofs tied to the TLS session.
- **`renderd-vt-sys`:** Safe C/FFI bindings to Apple's `VideoToolbox` framework for hardware video encoding.
- **`renderd-sc-sys`:** Safe C/FFI bindings to Apple's `ScreenCaptureKit` framework for zero-copy GPU frame capture.
- **`renderd-net`:** QUIC transport engine (`QuicServer` / `QuicClient`), 4-byte length-prefixed control stream framing, non-yielding datagram burst sender, and smooth path RTT telemetry exporter.
- **`renderd-keychain`:** Platform-agnostic `KeychainStore` interface with macOS Keychain Services (`kSecClassGenericPassword`), Windows Credential Manager (`CredWriteW`/`CredReadW`), and headless mock stores.
- **`renderd-discovery`:** mDNS peer discovery with macOS Bonjour (`dns_sd.h`), Windows Win32 mDNS (`DnsServiceRegister`/`DnsServiceBrowse`), and static IP resolution fallbacks.
- **`renderd-host`:** host daemon for macOS, Linux and (from v1.3) Windows, orchestrating all subsystems via `HostApp::run()`: `CapturePipeline` (zero-copy ScreenCaptureKit frames), `EncodePipeline` (VideoToolbox HEVC hardware encoder with SPSC ring buffer), `ClockController` (vsync pacing from `VsyncReport`), `AbrManager` (dual-timescale bitrate decisions), `HostSession` (`IDLE → PAIRING → CONNECTED → STREAMING` state machine), `NetworkManager`, and `UiManager` (macOS menu bar and user notifications). Runs persistently via SIGINT/SIGTERM signal handler.
- **`renderd-viewer`:** Windows viewer display application featuring native `winit` event loop management, Per-Monitor v2 DPI awareness, DXVA hardware decode through Media Foundation (HEVC offered first when the GPU decodes it) with a zero-copy `D3d11Presenter` (software renderer fallback), in-order `ReceiveWindow` that recovers lost fragments via `Nack` retransmit, one-way queuing-delay and jitter estimation, DWM vsync phase reporter (`VsyncReport` via QUIC Stream 0), dual-timescale ABR feedback exporter (`ReactiveStats` at 100 ms / `PeriodicStats` at 500 ms), SPAKE2 pairing UI with PIN entry, reconnect watchdog with mDNS re-discovery, Windows system tray icon via `Shell_NotifyIcon`, and CI release packaging workflow.

---

## Repository Layout

```text
renderd/
├── Cargo.toml                  # Workspace root manifest (16 members: 14 crates + 2 tools)
├── rust-toolchain.toml         # Rust toolchain pinning (MSRV 1.90+)
├── clippy.toml                 # Workspace Clippy lint rules
├── .rustfmt.toml               # Code formatting rules
├── deny.toml                   # Security audit & license policies (cargo-deny)
├── nextest.toml                # Test runner configuration (cargo-nextest)
├── proto/
│   └── renderd.proto           # Control plane Protobuf schema
├── templates/
│   ├── renderd-host.default.toml   # Canonical macOS host daemon configuration
│   └── renderd-viewer.default.toml # Canonical Windows viewer configuration
├── tools/
│   ├── proto-gen/              # Code generator tool compiling renderd.proto → Rust
│   ├── latency-bench/          # Frame capture & network round-trip benchmark CLI
│   ├── bundle-host/            # Assembles and signs the macOS .app bundle
│   ├── bundle-desktop/         # Assembles Renderd.app with the host and viewer inside
│   ├── package-linux/          # Builds the Linux tarball, .deb and .rpm
│   └── install-tests/          # Tests for install.sh against a fake release
├── crates/
│   ├── renderd-proto/          # Protobuf types, newtypes, and envelope validation
│   ├── renderd-config/         # Layered config loader, schemas, and validators
│   ├── renderd-frame/          # Fragment header codec & reassembly state machine
│   ├── renderd-clock/          # Presentation clock synchronization (vsync phase)
│   ├── renderd-abr/            # Adaptive Bitrate control algorithm
│   ├── renderd-crypto/         # SPAKE2 PIN pairing, HKDF key derivation
│   ├── renderd-vt-sys/         # VideoToolbox hardware encoder FFI bindings
│   ├── renderd-sc-sys/         # ScreenCaptureKit capture FFI bindings
│   ├── renderd-net/            # QUIC socket transport, framing & datagram pipeline
│   ├── renderd-keychain/       # macOS Keychain & Windows Credential Manager
│   ├── renderd-discovery/      # mDNS / Bonjour peer discovery
│   ├── renderd-host/           # macOS Host daemon executable binary
│   ├── renderd-viewer/         # Windows Viewer display client architecture
│   └── renderd-desktop/        # Desktop app that starts and watches the two above
└── docs/                       # Specifications and architecture docs
```

---

## Roadmap & Implementation Status

`Renderd` is executing across an engineering roadmap defined in [`ISSUES-0001-milestones.md`](docs/ISSUES-0001-milestones.md) (Milestones 1–8) and [`ISSUES-0002-integration.md`](docs/ISSUES-0002-integration.md) (Milestone 9).

- [x] **Milestone 1: Repository Bootstrap & Infrastructure** (`v0.1.0-bootstrap`)
- [x] **Milestone 2: Foundation Layer** (`v0.2.0-foundation`)
- [x] **Milestone 3: Primitive Layer (Frame & Crypto)** (`v0.3.0-primitives`)
- [x] **Milestone 4: FFI Layer (VideoToolbox & ScreenCaptureKit)** (`v0.4.0-ffi`)
- [x] **Milestone 5: Service Layer (Net, Keychain & Discovery)** (`v0.5.0-services`)
- [x] **Milestone 6: Algorithm Layer (ABR & Clock Sync)** (`v0.6.0-algorithms`)
- [x] **Milestone 7: Host Application (`renderd-host`)** (`v0.7.0-host`)
- [x] **Milestone 8: Viewer Application (`renderd-viewer`)** (`v0.8.0-viewer`)
- [x] **Milestone 9: End-to-End macOS Integration & Validation** (`v0.9.0-integration`)
- [x] **Hardening & performance releases:** `v0.9.1-viewer-stabilization`, `v0.9.2-latency-hardening`, `v0.10.0-low-bandwidth`, `v1.0.0` (first stable release)
- [x] **Feature releases:** `v1.1.0` (Windows installer, Linux), `v1.2.0` (control from the viewer, clipboard, files, audio, rendezvous across networks)

### Project Feature Roadmap

- [x] **End-to-end macOS streaming** (`ScreenCaptureKit` → `VideoToolbox` HW Encode → QUIC → `VideoToolbox` HW Decode → `SoftRenderer`)
- [x] **Cross-platform support** (macOS host ↔ Windows MediaFoundation/D3D11 viewer, GPU decode and presentation)
- [x] **Low-bandwidth & lossy links** (delay-based ABR, adaptive resolution, `Nack` loss recovery, still-screen refinement) (`v0.10.0-low-bandwidth`, `v1.0.0`)
- [x] **Sharp text on a still screen** (re-encode passes and a full-resolution keyframe once the screen stops moving, on every host)
- [ ] **Full-colour (4:4:4) text** (needs HEVC 4:4:4 decode, which many PCs lack)
- [x] **Mouse and keyboard control** (off by default, PIN pairing; see [Control the Mac from the PC](#control-the-mac-from-the-pc))
- [ ] **Touch and pen input** from the viewer
- [x] **Audio streaming** (host capture on Linux through PipeWire and macOS through ScreenCaptureKit, with playback on every viewer. See [Clipboard, files and audio](#clipboard-files-and-audio))
- [x] **Clipboard sync** (text and images, both ways; see [Clipboard, files and audio](#clipboard-files-and-audio))
- [x] **File transfer** (drop a file on the viewer window; host outbox folder; see [Sending files](#sending-files))
- [x] **Across networks** (connection codes with free public STUN and hole punching, IPv6, or your own rendezvous server and relay; see [Connect with a connection code](#connect-with-a-connection-code-no-server))
- [x] **Windows host** (Windows.Graphics.Capture, GPU encode through FFmpeg, extend with the Virtual Display Driver; see [docs/WINDOWS-HOST.md](docs/WINDOWS-HOST.md))
- [x] **Signed updates** (the app checks GitHub, verifies an Ed25519 signature, installs; see [docs/SIGNING.md](docs/SIGNING.md))
- [ ] **Performance optimization** (Zero-copy GPU texture sharing & sub-10ms latency tuning)

---

## Supported Platforms

| Component | Operating System | Target Architecture |
|---|---|---|
| **Renderd Host and Viewer** | macOS 13.0+ (Ventura / Sonoma / Sequoia) | `aarch64-apple-darwin` (Apple Silicon) |
| **Renderd Viewer, and Host from v1.3** | Windows 10 or later (host needs version 2004+) | `x86_64-pc-windows-msvc`, `aarch64-pc-windows-msvc` |
| **Renderd Host and Viewer** | Linux with glibc 2.35 or newer (Ubuntu 22.04+, Debian 12+, Fedora 39+, Arch) | `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` |

---

## Linux

Linux can show another computer's screen (viewer) or share its own (host). The full guide, with GPU setup, firewall rules and troubleshooting, is [docs/LINUX.md](docs/LINUX.md).

### Install with one command

```bash
curl -fsSL https://renderd.adith.xyz/install.sh | sh
```

The script picks the build for your CPU (x86_64 or aarch64), checks it against the published `SHA256SUMS.txt` and installs under `~/.local`. It never installs system packages: if a library is missing it prints the `apt`, `dnf` or `pacman` command and leaves the choice to you. Options go after `sh -s --`:

```bash
# A specific release
curl -fsSL https://renderd.adith.xyz/install.sh | sh -s -- --version v1.2.0

# For all users, under /usr/local (asks for sudo)
curl -fsSL https://renderd.adith.xyz/install.sh | sh -s -- --system

# Remove what it installed
curl -fsSL https://renderd.adith.xyz/install.sh | sh -s -- --uninstall
```

The same script is also at `https://raw.githubusercontent.com/Ad1th/Renderd/main/install.sh`.

### Install a .deb or .rpm

Each release also carries packages for both architectures. Download one from the [releases page](https://github.com/Ad1th/Renderd/releases) and check it against `SHA256SUMS.txt`.

```bash
# Debian, Ubuntu and derivatives
sudo apt install ./renderd-stream_1.1.0_amd64.deb

# Fedora and derivatives
sudo dnf install ./renderd-stream-1.1.0-1.x86_64.rpm
```

Use `arm64` (deb) or `aarch64` (rpm) on ARM machines. The package manager pulls in `libva`, PipeWire, GTK and WebKitGTK. Both packages put `renderd`, `renderd-host` and `renderd-viewer` in `/usr/bin` and add a menu entry. The package is named `renderd-stream` because Debian and Ubuntu already have an unrelated `renderd` package (a map tile server); the two cannot be installed together.

### Build from source on Linux

Install the build dependencies first.

```bash
# Debian and Ubuntu
sudo apt install build-essential pkg-config clang libclang-dev \
  libgtk-3-dev libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev \
  libavcodec-dev libavutil-dev libavformat-dev libswscale-dev \
  libva-dev libdrm-dev libpipewire-0.3-dev libdbus-1-dev libasound2-dev \
  libxkbcommon-dev libwayland-dev
```

On Fedora the equivalents are `gcc pkgconf-pkg-config clang clang-devel gtk3-devel webkit2gtk4.1-devel libappindicator-gtk3-devel librsvg2-devel ffmpeg-free-devel libva-devel libdrm-devel pipewire-devel dbus-devel alsa-lib-devel libxkbcommon-devel wayland-devel`. On Arch: `base-devel clang gtk3 webkit2gtk-4.1 libayatana-appindicator librsvg ffmpeg libva libdrm libpipewire dbus alsa-lib libxkbcommon wayland`.

Then build. This links the FFmpeg your distribution ships:

```bash
cargo build --release -p renderd-desktop -p renderd-host -p renderd-viewer
```

To get binaries that carry their own FFmpeg, like the release builds, build the small static FFmpeg first (it needs `nasm` as well):

```bash
bash tools/ffmpeg-linux/build.sh "$HOME/ffmpeg-static"
export FFMPEG_DIR="$HOME/ffmpeg-static"
cargo build --release -p renderd-viewer --features static-ffmpeg
cargo build --release -p renderd-host --features static-ffmpeg
cargo build --release -p renderd-desktop
```

On Ubuntu 22.04 the host does not build against the system's PipeWire 0.3.48 headers. Install newer headers, which still link the system's PipeWire library, and point the host build at them:

```bash
bash tools/pipewire-headers/install.sh "$HOME/pipewire-headers"
PKG_CONFIG_PATH="$HOME/pipewire-headers/lib/pkgconfig" cargo build --release -p renderd-host
```

`tools/package-linux/package.sh <version> <arch>` turns the three binaries in `target/release` into the tarball, `.deb` and `.rpm` that releases carry.

---

## Continuous Integration (CI)

Our GitHub Actions CI pipeline validates every commit using the following jobs:

| Job | Runner | Checks |
|---|---|---|
| `build-and-test-host` | `macos-15` | `cargo fmt`, `cargo clippy`, `cargo nextest` (host + shared crates) |
| `build-and-test-viewer` | `windows-2025` | `cargo fmt`, `cargo clippy`, `cargo nextest` (viewer + shared crates) |
| `build-and-test-linux` | `ubuntu-24.04`, `ubuntu-24.04-arm` | `cargo fmt`, `cargo clippy`, `cargo nextest` (every crate that builds on Linux), and end-to-end runs of a host and a viewer, one of them on a real GNOME desktop |
| `package-linux` | `ubuntu-22.04`, `ubuntu-22.04-arm` | Builds static FFmpeg and the three binaries, packs the tarball, `.deb` and `.rpm`, installs the `.deb` and checks the binaries run and do not load FFmpeg dynamically |
| `linux-scripts` | `ubuntu-24.04` | Shellchecks `install.sh` and the packaging scripts and runs their tests |
| `proto-check` | `ubuntu-latest` | Regenerates `renderd.proto` and verifies no diff in generated code |
| `typos` | `ubuntu-latest` | Spell-checks the entire repository |
| `deny` / `audit` | `ubuntu-latest` | Dependency license and security advisory checks (weekly + on Cargo changes) |

---

## Build Instructions & Development Setup

### Prerequisites

- **Rust:** Stable toolchain 1.90+ (`rustup toolchain install stable`)
- **macOS (Host Development):** Xcode Command Line Tools (`xcode-select --install`)
- **Windows (Viewer Development):** Visual Studio 2022 C++ Workload (Windows 10 / 11 SDK)

### Building the Workspace

```bash
# Clone repository
git clone https://github.com/Ad1th/renderd.git
cd renderd

# Check workspace compilation across all targets
cargo check --workspace

# Run code generator tool for Protobuf types
cargo run --manifest-path tools/proto-gen/Cargo.toml

# Build release binaries
cargo build --workspace --release
```

### Running Verification & Tests

```bash
# Code formatting check
cargo fmt --check

# Strict workspace Clippy lints
cargo clippy --workspace --all-targets -- -D warnings

# Execute test suite (preferred: cargo-nextest)
cargo nextest run --workspace

# Fallback if cargo-nextest is not installed
cargo test --workspace
```

### The Desktop App

The easiest way to use Renderd is the desktop app. It is one window with one button, and
it starts the host or viewer for you.

**Install on Windows.** From the [latest release](https://github.com/Ad1th/Renderd/releases/latest),
download `renderd-setup-v<version>-x86_64-pc-windows-msvc.exe` (or the `aarch64` one for an
ARM64 PC) and run it. It installs for your user without administrator rights, adds Renderd
to the Start menu and opens the app. Pick "all users" on the first page to install into
Program Files; that install also lets the viewer and the host through Windows Firewall on
private networks. Remove it from Settings, Apps. If you prefer not to install anything,
`renderd-windows-v<version>-<target>.zip` holds the same programs. Releases are code
signed once the free SignPath Foundation signing is set up (see [docs/SIGNING.md](docs/SIGNING.md));
until then Windows SmartScreen may ask: click More info, then Run anyway.

**Share a Windows PC.** Since v1.3 a Windows PC can also share its screen. Open settings,
pick "Shares its screen" under This computer, and press **Start sharing**. Mirror works on
any PC. Extend needs the free [Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases)
(MIT license); without it the PC mirrors its main screen and the window says so. Details
are in [docs/WINDOWS-HOST.md](docs/WINDOWS-HOST.md).

```bash
cargo build --release -p renderd-desktop -p renderd-host -p renderd-viewer
```

**On the Mac**, wrap it up as an app and open it:

```bash
tools/bundle-desktop/assemble.sh
open target/bundle/Renderd.app
```

Press **Start sharing**. The window shows the address of the Mac while it waits, and the
frame rate, bitrate and ping once the PC connects. macOS asks for Screen Recording
permission the first time; the app has a button that takes you to the right page of
System Settings.

**On the Windows PC**, run `renderd.exe` (keep `renderd-viewer.exe` in the same folder,
or use `tools\package-desktop\package.ps1` to zip the two together). Press **Find a
computer**, or type the address the Mac shows if the two machines cannot see each other's
mDNS traffic.

**On Linux**, open Renderd from the application menu (or run `renderd`). It starts as a
viewer; switch to **Shares its screen** in settings to share instead. The desktop asks
which screen to share when sharing starts, so there is nothing to allow beforehand. Extend
asks the desktop for a virtual screen (GNOME 44 and KDE Plasma 6.5 or later offer one) and mirrors a
screen when it does not; Mirror lets you pick the screen in the desktop's dialog.

The two switches at the bottom cover the options most people change: Extend or Mirror,
Sharp or Smooth on the Mac, and Window or Fullscreen plus the codec on the PC. The port,
the display to mirror, **Allow control from the PC** and an activity log are behind the
settings button. When the Mac shows a pairing PIN, type it in the PIN field on the PC before
you connect.

`renderd --start` opens the app and starts straight away, which is handy as a login item.

The app runs the same `renderd-host` and `renderd-viewer` binaries described below, so
everything in the rest of this section still applies if you prefer a terminal.

### Control the Mac from the PC

The PC can also use the Mac's mouse and keyboard. This is off by default, because it gives
the PC full control of the Mac.

**Turn it on** in one of three ways:

- In the desktop app on the Mac, open settings and set **Allow control from the PC** to On.
- From a terminal, start the host with `renderd-host --remote-input`.
- In the host config file, set `remote_input = true` under `[host]`.

**Allow Accessibility.** macOS only lets an app move the mouse and type if it has the
Accessibility permission. Allow Renderd under System Settings, Privacy & Security,
Accessibility (the app has a button that opens this page), then stop and start the host so
the permission takes effect.

**On a Linux host** control goes through the desktop's Remote Desktop portal, on GNOME and
KDE Plasma. The desktop asks once for the screen and the mouse and keyboard together; allow
remote interaction in that dialog. wlroots compositors and X11 sessions without a portal
cannot take remote input. See [docs/LINUX.md](docs/LINUX.md#control-from-the-viewer-remote-input).

**Pair with a PIN.** Control always needs PIN pairing. When a new PC connects, the Mac
shows a 6-digit PIN in the app window and its log. The PIN works for 60
seconds. Type it into the app on the PC when it asks, or start the viewer with it:

```bash
renderd-viewer --pin 123456
```

The viewer also reads the PIN from the `RENDERD_PIN` environment variable. A PC pairs once;
after that it connects without a PIN.

**Control the real screen.** In Extend, the PC is an extra display, so you control that
extra display. To control the Mac's own screen, use Mirror (`extend_display = false`, or
**Mirror** in the app).

**Keys.** The Windows key works as Command. Windows keeps a few key combinations for itself
and never passes them on, such as Ctrl+Alt+Del and Win+L, and in some cases Alt+Tab.
On a macOS viewer, Command acts as the host's GUI/Windows key. Cmd+Q quits the viewer,
Cmd+Tab stays on the Mac, and Cmd+W goes to the host. Each Caps Lock toggle is sent to
the host.

**Across networks.** See [Connect over the internet](#connect-over-the-internet). Never
open UDP port 4433 to the internet.

### Connect with a connection code (no server)

Two computers on different networks can connect with no server of your own, no account and
no VPN. In the app on the sharing computer, open settings and turn on **Connection code**,
then start sharing. The window shows a code that starts with `RD`. Send it to the other
computer in any chat, paste it into the address field there and press connect.

The code lists every address the host has: LAN, a cable link between the two computers,
IPv6, and its public IPv4 address as a free public STUN server (Google or Cloudflare) sees
it. The viewer dials them all at once. If both computers are behind NAT and nothing answers
in a few seconds, the viewer shows a **reply code**: send it back and paste it under the
host's code. The host then punches through both NATs and the session opens. A code only
carries addresses; the session still needs the PIN the host shows.

On the command line: `renderd-host --invite` prints the code and reads reply codes on
standard input; `renderd-viewer --invite <code>` dials it and prints the reply code.

Two strict (symmetric) NATs cannot be crossed this way. Then use IPv6 if both networks
have it, or a rendezvous server with a relay, below.

**A cable between two computers.** Connect a Thunderbolt or USB-C cable that makes a network
link (a Thunderbolt Bridge on a Mac, a USB4 network on Windows). The computers find each
other on it like on any network, and the connection code includes the cable's address.

### Connect over the internet

A host and a viewer on different networks can find each other through a rendezvous server,
with no VPN and no open port on either side. The host registers a short code, such as
`7K3M-Q9TD`, with the server. The viewer asks the server for that code, both sides punch a
hole through their NATs, and the viewer opens the normal session straight to the host. When
no direct path works (for example, both sides are behind strict NATs), the session goes
through a relay instead.

**Run your own server.** `renderd-relay` is the rendezvous server and the relay in one
program. Run it on any machine with a public IP address and open two UDP ports:

| Port | Use |
|---|---|
| 7300/udp | Rendezvous: hosts register, viewers look up codes. |
| 7301/udp | Relay: forwards packets when no direct path works. |

[docs/RELAY.md](docs/RELAY.md) tells how to install it, run it as a service, and read its
certificate fingerprint.

**Start the host** with the server's address:

```bash
renderd-host --rendezvous relay.example.com:7300
```

or set it in the host config file:

```toml
[network]
rendezvous = "relay.example.com:7300"
# Optional: the server certificate's SHA-256 fingerprint, from docs/RELAY.md.
# rendezvous_pin_sha256 = "..."
# Set to false to allow only direct paths.
relay_allowed = true
```

The host prints its code and the command for the viewer:

```
Host code: 7K3M-Q9TD. From another network, connect the viewer with:  renderd-viewer --rendezvous relay.example.com:7300 --code 7K3M-Q9TD
```

The code stays the same across restarts.

**Start the viewer** with that command. It also reads `RENDERD_RENDEZVOUS` and
`RENDERD_CODE`. The viewer logs which path it took: `direct-lan`, `direct-public` or
`relay`.

**Security.** A host with a rendezvous server always asks for a PIN. The code is not a
secret: it only tells the server which host you want. The PIN is the secret. The first time
a viewer connects, enter the 6-digit PIN the host shows (`--pin`, or the PIN field in the
app); after that the viewer is paired. Pairing is bound to the session's encryption keys, so
the rendezvous server and the relay cannot read the stream or take over the session. They
only see addresses and encrypted packets.

### Clipboard, files and audio

The host can also share its clipboard with the viewer, exchange files with it, and stream its
audio to it. Each one is off by default, and each one needs both sides to turn it on:

| Feature | Host | Viewer |
|---|---|---|
| Clipboard, both ways | `--clipboard` or `clipboard_sync = true` under `[host]` | `--clipboard` or `clipboard = true` under `[viewer]` |
| Files, both ways | `--file-transfer` or `file_transfer = true` | `--file-transfer` or `file_transfer = true` |
| Audio, host to viewer | `--audio` or `audio = true` | `--audio` or `audio = true` |

Like remote input, any of them always needs PIN pairing, and the host turns a feature
on for a session only for a viewer that paired with its PIN.

`max_file_bytes` (default 2 GiB) limits the size of one file.

Audio is what the host computer plays, sent as uncompressed 48 kHz stereo 16-bit PCM in 5 ms
datagrams, about 1.5 Mbit/s on top of the video. The viewer holds about 40 ms of it to ride out
network jitter (at most 200 ms; it drops the oldest audio past that) and plays silence for a
lost packet.

| | Linux | macOS | Windows |
|---|---|---|---|
| Host captures audio | Yes, the default output through PipeWire | Yes, what the Mac plays through ScreenCaptureKit (needs Screen Recording permission, like the screen) | No host |
| Viewer plays audio | Yes, through ALSA (PipeWire and PulseAudio serve it too) | Yes, through Core Audio | Yes, through WASAPI |

The viewer plays on the default output device, at 48 kHz stereo when the device takes it; it
mixes and resamples for a device that does not. With no output device it logs a warning and
the session goes on without sound.

**How clipboard sync works.** When the session starts, each side checks its clipboard about
every 300 ms for text and about once a second for an image. It sends a change to the other
side on the control stream, and the other side puts it on its own clipboard. Only what you
copy during the session is sent, not what was already on the clipboard. Content that came
from the other side is not sent back. Limits:

- Text and images only. Files, rich text and HTML are not synced.
- One update is at most 60 KiB: the UTF-8 text, or the image as a PNG file. A larger copy is
  not sent (it is logged at debug level). `clipboard_max_bytes` on the host can set a lower
  limit, but not a higher one.
- An image must be at most 8192 x 8192 pixels and 64 MiB as RGBA. Each side checks every
  update it receives against these limits and drops one that breaks them.
- If both sides copy at the same moment, each one can keep the other's copy.
- If the clipboard cannot be opened (for example, a Linux computer with no display), that
  side logs a warning and the session continues without clipboard sync.
- On Linux, content from the other side can go away when the session ends, unless a
  clipboard manager keeps it.

#### Sending files

With file transfer on at both ends and the viewer paired with the PIN:

- **Viewer to host.** Drop a file on the viewer window. The viewer sends one file per drop
  and refuses folders and files over its own `max_file_bytes`. Up to 32 dropped files wait
  in line; they go out one at a time. On Linux this needs an X11 session (or XWayland): the
  window toolkit does not report dropped files on native Wayland.
- **Host to viewer.** Set `file_outbox` under `[host]` to a folder. The host looks at it
  every second and sends each file whose size and time did not change since the last look,
  then moves it to `sent/` inside the outbox. Hidden files, folders, symbolic links and
  files in subfolders are not sent. A file that fails is tried again only after it changes.

Received files go to `Downloads/Renderd` in the home folder; set `file_inbox` under
`[host]` or `[viewer]` to change that. On macOS and Linux a new inbox folder is created
private to the user (`0700`) and each file is private too (`0600`). The receiver:

- keeps only the file's own name (never a path) and removes characters that are not safe
  on macOS, Linux or Windows;
- never replaces a file: when the name is taken it saves `name (1).ext`, `name (2).ext`;
- refuses a file over its own `max_file_bytes` before it writes anything;
- writes to a hidden `.part` file and keeps it only if exactly the announced size arrived
  and its SHA-256 matches, else deletes it;
- takes at most 4 files at a time and gives up on a sender that stops for 30 seconds.

Each side logs the other side's result for every file it sends.

### Running the Applications

**On the macOS host**, start the daemon. It grants itself no permissions — macOS will
prompt for Screen Recording access on first run, and the daemon must be restarted after
you grant it.

```bash
cargo run -p renderd-host
```

On startup it prints the exact command to run on the viewer machine, for example:

```
INFO renderd_host::app: QUIC server endpoint listening for incoming viewer connections listen_addr=0.0.0.0:4433
INFO renderd_host::app: Connect the viewer with:  renderd-viewer --host 10.219.217.235:4433
```

**On the Windows viewer**, either let mDNS find the host:

```bash
cargo run -p renderd-viewer
```

…or, if the two machines cannot see each other's multicast traffic — different subnets, a
VPN, or a firewall that blocks mDNS — pass the address the host printed:

```bash
cargo run -p renderd-viewer -- --host 10.219.217.235:4433
```

`--host` is the path that always works; discovery is a convenience on top of it.

#### Viewer options

| Flag | Default | What it does |
|---|---|---|
| `--host <ADDR>` | — | Connect straight to this address, skipping discovery. A bare IP uses port 4433. |
| `--codec <auto\|h264\|hevc>` | `auto` | `auto` offers H.264 first on Windows, HEVC first elsewhere. Pin one if the other misbehaves. |
| `--decoder <mf\|d3d12>` | `mf` | `mf` uses a Media Foundation decoder MFT, on the GPU (DXVA through D3D11) when `viewer.hw_accel` is on and the MFT supports it. `d3d12` is a development path that does not yet supply DXVA picture parameters. |
| `--renderer <auto\|soft>` | `auto` | `auto` presents on the GPU through a D3D11 flip-model swap chain and falls back to the CPU renderer if that fails. `soft` forces the CPU renderer. |
| `--rendezvous <HOST:PORT>` | none | Rendezvous server to find the host through, with `--code`. Also read from `RENDERD_RENDEZVOUS`. See [Connect over the internet](#connect-over-the-internet). |
| `--code <CODE>` | none | The code the host shows. Skips discovery. Also read from `RENDERD_CODE`. |
| `--pin <PIN>` | none | The 6-digit PIN a host that requires pairing shows. Also read from `RENDERD_PIN`. |
| `--clipboard` | off | Ask the host to share the clipboard. See [Clipboard, files and audio](#clipboard-files-and-audio). |
| `--file-transfer` | off | Ask the host to exchange files: drop a file on the window to send it. See [Sending files](#sending-files). |
| `--audio` | off | Ask the host for its audio. |
| `--fullscreen` | off | Start borderless fullscreen. |
| `--exit-with-parent` | off | Close when standard input closes. The desktop app uses this so the viewer never outlives it. |
| `--width`, `--height` | 1920×1080 | Initial window size. The viewer reports the monitor’s physical pixels to the host. |
| `--log-level <LEVEL>` | `info` | `trace`, `debug`, `info`, `warn`, `error`. |
| `--log-format <text\|json>` | `text` | `json` writes one object per line, for tools that read the logs. |

#### Host options

| Flag | Default | What it does |
|---|---|---|
| `--port <PORT>` | 4433 | UDP port to listen on. |
| `--display-id <ID>` | 0 | Which display to capture. |
| `--config <PATH>` | — | TOML config file. |
| `--log-level <LEVEL>` | `info` | Logging verbosity. |
| `--log-format <text\|json>` | `text` | `json` writes one object per line, for tools that read the logs. |
| `--smooth` | off | Favour smooth motion over a sharp picture on a slow link (see below). |
| `--remote-input` | off | Let the viewer control the mouse and keyboard. Always needs PIN pairing. Same as `host.remote_input = true`. See [Control the Mac from the PC](#control-the-mac-from-the-pc). |
| `--clipboard` | off | Share the clipboard with a viewer that asks for it. Always needs PIN pairing. Same as `host.clipboard_sync = true`. See [Clipboard, files and audio](#clipboard-files-and-audio). |
| `--file-transfer` | off | Exchange files with a viewer that asks for it. Always needs PIN pairing. Same as `host.file_transfer = true`. See [Sending files](#sending-files). |
| `--audio` | off | Stream audio to a viewer that asks for it. Always needs PIN pairing. Same as `host.audio = true`. |
| `--rendezvous <HOST:PORT>` | none | Register with this rendezvous server so viewers on other networks can connect by code. Always needs PIN pairing. Also read from `RENDERD_RENDEZVOUS`. Same as `network.rendezvous`. |
| `--exit-with-parent` | off | Stop when standard input closes. The desktop app uses this so the daemon never outlives it. |

#### If nothing appears

1. **Check the two agree on a codec.** The host logs `Encoder configured codec=…`; the
   viewer logs `handshake completed with host … codec=…`. A stock Windows install has no
   HEVC decoder unless the *HEVC Video Extensions* are installed from the Microsoft
   Store, which is why the viewer asks for H.264 there by default.
2. **Confirm frames are leaving the host.** It logs `DataSender: datagram burst
   checkpoint` every 100 frames. If that is silent, capture never started — check the
   Screen Recording permission.
3. **Confirm frames are arriving.** The viewer logs `DatagramReceiver: first QUIC
   datagram received from host`, then `first frame reassembled`. If datagrams arrive but
   no frame reassembles, packets are being lost or reordered beyond the window.
4. **Turn on the VideoToolbox traces** on macOS with `RENDERD_VT_TRACE=1`, which reports
   every CoreMedia call in the encode and decode paths. They are off by default because
   they write to unbuffered stderr on every frame.

#### On a slow or shared link

By default, Renderd captures and streams at the viewer's physical resolution, including
while scrolling. It adjusts the video bitrate first and skips capture when video queues
up. Only sustained congestion at a very low bitrate can reduce the picture size. It
tries full size again after one second of stability, waiting longer if that fails.
Set `host.adaptive_resolution = false` to keep every frame at the negotiated size.

1. **Set a bitrate ceiling.** The default `abr.max_bitrate_kbps` is 50000. Sharp mode
   raises the starting rate from the `host.max_bitrate_kbps` baseline to suit the
   picture, up to the ABR ceiling or the viewer's decoding limit. For a link that
   sustains 3 Mbps of video, set the ceiling to `3000`. Use `host.max_stream_height`
   to cap the picture height explicitly.
2. **Choose smooth over sharp.** Run the host with `--smooth` to size the session
   from the bitrate ceiling and let motion resolution follow the available bitrate.
   For example, a 6 Mbps ceiling gives a 1080p60 display a 900p session. The host
   sharpens still screens up to the session size when bandwidth permits.
3. **Read the lag off the logs.** Each second the host logs `HOST METRICS` with
   `send_queue_kb` (video waiting on the host), and every half-second `VIEWER TELEMETRY`
   with `capture_skipped` and `encoder_skipped`. A `send_queue_kb` that stays high means
   the link is the bottleneck. Run the host with `--log-level debug` to see the ABR
   decisions with the viewer's measured `queue_delay_ms`. `Resizing the stream to fit the
   link` marks each resolution change; on the viewer, `nacked_frags`, `recovered_total`
   and `lost_total` show how much loss retransmits absorbed.

---

## Documentation Index

- [RFC-0002: System Architecture Specification](docs/RFC-0002-architecture.md) — Comprehensive technical architecture, control/data plane specs, and security design.
- [RELAY: Rendezvous and relay server](docs/RELAY.md) — Running `renderd-relay` so hosts and viewers can connect across networks.
- [REPO-0001: Engineering & Repository Guidelines](docs/REPO-0001-repository.md) — Coding standards, DAG dependencies, crate boundaries, and CI rules.
- [ISSUES-0001: Milestones 1–8 Component Roadmap](docs/ISSUES-0001-milestones.md) — 100-issue breakdown covering component implementation across Milestones 1–8.
- [ISSUES-0002: Milestone 9 Integration & Validation Roadmap](docs/ISSUES-0002-integration.md) — 18-issue breakdown for end-to-end integration and system validation.
- [BRAND.md](assets/brand/BRAND.md) — Renderd visual identity specification, design system, colors, and typography guidelines.
- [CHANGELOG.md](CHANGELOG.md) — Detailed version history adhering to Keep a Changelog standards.
- [CONTRIBUTING.md](CONTRIBUTING.md) — Quick-start guide for contributors.

---

## Contributing

Contributions are welcome! Please read [`CONTRIBUTING.md`](CONTRIBUTING.md) for the quick-start guide and [`docs/REPO-0001-repository.md`](docs/REPO-0001-repository.md) for the complete engineering standards before submitting code.

1. Ensure all code passes `cargo fmt`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo nextest run`.
2. Follow Conventional Commits format (`feat(...)`, `fix(...)`, `ci(...)`, `docs(...)`).
3. Check [`CODEOWNERS`](.github/CODEOWNERS) for domain-specific review routing.
4. See §21 of REPO-0001 for the full pull request checklist and what not to contribute.

---

## License

Distributed under the MIT License. See [`LICENSE`](LICENSE) for details.

---

## Acknowledgements

- [Prost](https://github.com/tokio-rs/prost) for Protocol Buffer codegen.
- [Quinn](https://github.com/quinn-rs/quinn) for QUIC transport implementation.
- [Figment](https://github.com/SergioBenitez/Figment) for layered configuration parsing.
