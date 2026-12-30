# Changelog

All notable changes to Renderd will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [1.4.3] - 2026-12-31

For connection codes, between two computers on different networks. Update both.

### Fixed
- **A connection code needs one reply code, not two.** Between two networks, the second screen got a
  new reply code once you typed the PIN, and you had to send that one back as well.
- **A connection code gets through more routers.** Some routers remember a stranger's packet and then
  send their own computer's answer from another port, so the two computers never met. The second
  screen now waits until it hears the sharing computer.

## [1.4.2] - 2026-12-31

**Update every computer.** Sharing did not start on macOS 15 in any version until now, nor on a
Windows PC since 1.3 added it. A Mac as the second screen could not connect to the computers in its
list.

### Changed
- **Renderd asks for the PIN when it needs it.** The second screen now asks for the six digits as
  soon as the other computer shows them. Before, you had to cancel, find the field and connect
  again.

### Fixed
- **Sharing starts on macOS 15.** The host ended itself while it added a menu bar icon. The icon
  never showed on any macOS and is gone. The PIN and the status are in the app's window.
- **Sharing starts on Windows.** The host ended itself because Windows refused its network
  announcement. Other computers now find the PC. If an announcement is ever refused again, sharing
  goes on and you can type the address.
- **A Mac connects to the computers in its list.** It listed each one it found under an address that
  means "this Mac".
- **A computer with several networks is listed under the right one.** WSL, a virtual machine or a
  VPN has addresses too, and the list could pick one that nobody else can reach.
- **Windows: the extra screen is there only while another computer shows it.** The Virtual Display
  Driver's screen stayed on the desktop, where windows and the mouse could end up out of sight.
  "Stop sharing" takes it away as well, and it comes back where you last put it.
- **Windows: the last change reaches the second screen at once.** On a PC without a graphics card
  that can encode video, the picture was always four steps behind. When the screen went still, the
  last change was missing until something moved again.
- **A screen keeps its shape when it is shared from Windows or Linux.** It was stretched to the
  second screen's shape. Now it gets black bars, as it does from a Mac.
- **The pointer lands where you point next to black bars.** With mouse control on, it was off when a
  mirrored screen had another shape.
- **No blank window while it connects.** The window for the picture opened at once and covered the
  app, and with it the line that asks for the PIN. Now it opens with the first picture.
- **The picture closes when Renderd does.** If Renderd crashed or was ended by force on the second
  screen, the window with the picture stayed open.
- **The window stays above the taskbar on a small laptop screen.** On 1366 by 768, or on a full-HD
  screen at 150%, the switches for Extend and Mirror were half hidden. The window now fits the
  screen, and opens in the middle of it.
- **A Mac as the second screen no longer calls the other computer a Mac.** It could be a Windows or
  Linux PC, so the window says "other computer" there too.

## [1.4.1] - 2026-12-30

**Update the computer that shows the picture.** From 1.2 to 1.4, someone on your network could pose
as the computer you connect to and skip the PIN. They could then receive what you typed in the
viewer window, and your clipboard or files if you had turned those on. A screen you share was not
exposed.

### Security
- **The viewer refuses a host that skips pairing.** A real host asks for a PIN or checks the saved
  pairing before it turns on control, clipboard, files or sound. The viewer took those from a host
  that did neither.
- **Linux: `zbus` is up to date.** Renderd uses it for screen sharing and saved pairings. Another
  program on the same computer could cut it off or make it use up memory.

### Fixed
- **A failed connection no longer stops the host from accepting others.** A viewer that gave up
  halfway, for example while the host was restarting, held up every viewer after it, and then the
  host accepted nobody until it was restarted itself.
- **A dropped link is noticed in 2 seconds instead of 10.** After a pulled cable, a Wi-Fi drop or a
  changed address, both computers end the old session quickly, so the viewer is not turned away as a
  second viewer when it comes back.
- **"Reconnecting to host..." shows over the picture.** It was only in the window title, which a
  fullscreen window does not have.
- **The install command works on busy networks.** GitHub limits API requests per network, and
  `install.sh` stopped when it refused one. It now reads the version from the release itself.
- **The site and README say that any two computers work.** They described a Mac with a Windows PC
  and left out that Mac, Windows and Linux work in any mix.
- **`SHA256SUMS.txt` can be checked with `sha256sum -c`.** Its Windows lines had Windows line ends.

## [1.4.0] - 2026-12-25

**Update the computer that shares its screen.** Up to 1.3, a host that shared only the picture did
not ask for a PIN, so anyone on the same network who ran Renderd could open it.

### Changed
- **A PIN is asked for by default.** The host now asks every new viewer for the 6-digit PIN it
  shows, also when only the picture is shared. Before, anyone on the same network who ran Renderd
  could open a shared screen unless control, clipboard, files, audio or a connection code was on.
  Each viewer types the PIN once; viewers that already paired are not asked again. Set
  `require_pairing = false` under `[crypto]` to go back.
- **A first connection asks for the PIN.** The desktop app used to say that the PIN was not
  accepted when none had been typed yet.
- **Sharp keeps native resolution in motion.** The bitrate now follows the size of the picture, up
  to 50 Mbps, and the picture shrinks only after four seconds of heavy congestion. `--smooth`
  keeps the old behavior.

### Fixed
- **Site and install address.** The site and `install.sh` are at `https://renderd.adith.xyz`; the
  old address did not resolve. The site build now publishes `install.sh`.
- **README and site say what the app does.** They offered the command line files, listed shipped
  features as missing, and quoted a latency nobody had measured.
- **Other traffic no longer lowers the picture size.** Congestion is measured from video alone, not
  from sound, input, clipboard or files.
- **Retina sizes on the extra display.** Its modes match the pixels the Mac draws, and the viewer
  reports the real size and refresh rate of its monitor.
- **The viewer reconnects to the same host.** After a dropped connection it used to take
  whichever host it saw first. It now keeps to the host it was showing, follows it to a new
  address, and says "Reconnecting to host..." in the window title.

## [1.3.0] - 2026-12-11

### Added
- **Signed updates in the desktop app.** The app asks GitHub for a new release when it opens,
  checks the release's `latest.json` against an Ed25519 key built into the app and the file's
  SHA-256, and installs it with one click (Windows installer run silently, macOS app swapped in
  place). Off until a signing key is set up: see [SIGNING.md](docs/SIGNING.md). Windows
  releases are code signed through SignPath Foundation once it is set up; macOS stays free
  (ad-hoc or self-signed, no notarization).
- **One click start.** Hosts on the network show as chips on the viewer; the app starts again
  by itself after the first session (setting "Start when Renderd opens"); macOS warns before
  control is tried without the Accessibility permission. `renderd-viewer --list-hosts`.
- **Windows PCs can share their screen.** Windows.Graphics.Capture, GPU encode through FFmpeg
  8.1 (NVENC, AMF, Quick Sync, Media Foundation), input from the viewer, mDNS. Extend needs the
  free Virtual Display Driver; without it the PC mirrors. The Windows app gets the full host
  UI and the installer ships the host. See [WINDOWS-HOST.md](docs/WINDOWS-HOST.md).
- **Connection codes, no server.** `renderd-host --invite` / the app's "Connection code"
  setting prints a code with the host's LAN, cable, IPv6 and public (STUN) addresses;
  `renderd-viewer --invite` dials them all and prints a reply code for hole punching.

### Changed
- QUIC endpoints listen dual-stack (`[::]`) where the computer has IPv6.
- Off macOS the app no longer assumes the other computer is a Mac.

## [1.2.0] - 2026-12-11

### Added
- **Acceptance test suite** for Milestone 9 ([TESTING-0001](docs/TESTING-0001-acceptance.md)):
  network fault injection over real QUIC (loss, jitter, a 10 Mbps cap), an hour-long soak of
  the receive path with a heap check, the reconnect flow after a host IP change, display
  geometry across monitors, and `latency-bench report`, which checks per-frame stage times
  against the latency budget. The guide also lists the hardware runs and the final smoke test.
- **Remote mouse and keyboard control.** The PC can move the Mac's mouse, click, scroll and
  type. It is off by default: turn it on with `renderd-host --remote-input`,
  `host.remote_input = true`, or **Allow control from the PC** in the desktop app. Turning it
  on also turns on PIN pairing, and on macOS the host needs the Accessibility permission. The
  desktop app shows the Mac's pairing PIN, has a PIN field on the PC, and hands the PIN to the
  viewer in `RENDERD_PIN`. The protocol gains `InputEvent` and `SessionConfig.input_enabled`.

- **Connect over the internet without a VPN.** `renderd-host --rendezvous <host:port>`
  registers a short host code with a rendezvous server, and
  `renderd-viewer --rendezvous <host:port> --code <code>` finds the host by that code. Both
  sides punch through their NATs; the viewer tries the host's LAN and public addresses, and
  falls back to the server's relay when neither answers. The viewer logs the path it took
  (`direct-lan`, `direct-public` or `relay`). A host with a rendezvous server always requires
  PIN pairing. New `[network]` settings: `rendezvous`, `rendezvous_pin_sha256` and
  `relay_allowed`. The server is `renderd-relay`; see [docs/RELAY.md](docs/RELAY.md). The
  desktop app passes a `rendezvous` host setting to the host.
- **`renderd-relay`, a self-hosted rendezvous server and relay.** One binary runs the
  rendezvous server (7300/udp) and a UDP relay (7301/udp) that forwards a session's encrypted
  packets when no direct path works. It keeps a generated certificate so its pin stays the
  same, logs the pin at start, and limits sessions, byte rate and bind attempts. Ships with a
  Dockerfile and a hardened systemd unit; see [docs/RELAY.md](docs/RELAY.md).

### Changed
- **Minimum Rust version is now 1.90** (was 1.80). The desktop app's Tauri stack already
  needed it, and the viewer's audio playback (`cpal`) needs at least 1.85.

### Fixed
- **A failed handshake no longer ends another viewer's session.** When a second connection
  failed its handshake while a session was running, the host stopped capture and returned to
  idle, which ended the running session.
- **Capture cadence drift at 59.94 Hz and 144 Hz.** The capture interval was rounded to whole
  microseconds, so a 144 Hz rate, or a paced interval taken from a 59.94 Hz viewer's vsync,
  lost a fraction of a microsecond every frame and the capture phase slid against the display.
  The starting interval is now the exact `1/fps` of the negotiated whole rate, and a paced
  interval keeps nanosecond precision (or the exact fraction, such as `1001/60000`), never
  longer than asked. ([#147](https://github.com/Ad1th/Renderd/issues/147))

---

## [1.1.0] - 2026-12-03

> **Linux.** Renderd now runs on Linux as both host and viewer, on x86_64 and aarch64. Releases carry a tarball, a `.deb` and an `.rpm`, and `install.sh` installs the latest one.

### Added
- **Linux releases.** Each release now carries `renderd-stream-<version>-linux-<arch>.tar.gz`,
  a `.deb` and an `.rpm` (package `renderd-stream`, as Debian already has an unrelated
  `renderd`) for x86_64 and aarch64, built on Ubuntu 22.04 so they run on glibc
  2.35 or newer. The host and viewer link FFmpeg statically, so no FFmpeg package is needed.
  The checksums join `SHA256SUMS.txt`. (`tools/package-linux`)
- **`install.sh`.** `curl -fsSL https://renderd.adith.xyz/install.sh | sh` installs the latest
  Linux release under `~/.local` (or `/usr/local` with `--system`) after checking its
  SHA-256, and `--uninstall` removes exactly the files it wrote. It prints the package
  manager command for any missing library and never installs packages itself.
- **Linux CI.** Pull requests are built, linted (`clippy -D warnings`) and tested on
  Ubuntu 24.04 for x86_64 and aarch64, the Linux packages are built and smoke-tested on
  every pull request, and `cargo-deny` now checks the Linux dependency tree.
- **Desktop app on Linux.** The app can share a screen on Linux as well as view one. It
  starts as a viewer, offers Extend and Mirror when sharing, and its wording no longer assumes a Mac and
  a PC. The desktop portal asks which screen to share, so there is no permission step in
  the app. ([`renderd-desktop`](crates/renderd-desktop))
- **Linux guide.** [`docs/LINUX.md`](docs/LINUX.md) covers supported distributions and
  desktops, VA-API and NVIDIA setup, the screen sharing prompt, firewall rules for UDP
  4433 and 5353, connecting by address when mDNS is blocked, and troubleshooting.
- **Desktop app.** `renderd-desktop` is a small window for macOS and Windows that starts the
  host or viewer for you, so nobody has to open a terminal. It shows the address to type on
  the other machine, the frame rate, bitrate and ping while streaming, and explains common
  failures (port in use, Screen Recording permission, extend mode not coming up) in plain
  words. `tools/bundle-desktop/assemble.sh` builds `Renderd.app` with the host and viewer
  inside. ([`renderd-desktop`](crates/renderd-desktop))
- **`--exit-with-parent`** on `renderd-host` and `renderd-viewer`. The daemon stops when its
  standard input closes. The desktop app holds the other end of that pipe, so a daemon it
  started can never be left running after the app is gone.
- **`--log-format json`** on `renderd-host` and `renderd-viewer`. Each log line is written as
  one JSON object with the message and its fields, so a program can follow what the daemon
  is doing without scraping text. The default stays `text`.
- **`quality_probe`** (`cargo run -p renderd-vt-sys --example quality_probe`): runs scripted
  frames through the production `VideoToolbox` settings and writes the stream and per-frame
  sizes, so picture quality can be measured offline with ffmpeg. It can hold refinement passes
  back on a simulated link the way the host does.

### Changed
- **Full resolution by default, motion included.** On a slow link the encoder dropped below
  the session's size whenever the bitrate looked too small for it, within seconds of
  connecting and on a link that was keeping up, and the bitrate seldom climbs back on a
  desktop (it only probes while the encoder is busy). The picture was only sharp on a still
  screen, once sharpen on idle kicked in. The stream now stays at full size and drops only
  while the link is unstable: congestion reported for 2 s with no calm half-second in between.
  A shorter burst, such as a keyframe draining, does not count. It goes straight back to full
  size 8 s after the link was last unstable; a return the link loses within 30 s doubles the
  next wait, up to 64 s. On a link too slow for full-size motion,
  `--smooth` (or `host.smooth_motion = true`) brings back the old behaviour.
  ([`host::scale`](crates/renderd-host/src/scale.rs))

### Performance
- **Still screens refine to full detail.** The refiner stopped after two passes, but each pass
  codes what the last one left out, and the picture keeps sharpening well past that. It now runs
  until two passes in a row each come out under 20 ms of link time (or 24 have). Measured on a
  still 1080p text page after a scroll, with passes held back on a simulated link as the host
  does: HEVC at 2 Mbps goes from 38.2 to 47.4 dB PSNR, at 1.5 Mbps from 34.5 to 47.2 dB, and
  H.264 at 2 Mbps from 36.9 to 47.9 dB. Later passes are larger, and a frame of motion waits for
  one in flight, so only the first two run as soon as the screen stops; the rest wait until it
  has been still for a second. ([`host::refine`](crates/renderd-host/src/refine.rs))
- **No keyframe on the first frame after a pause.** The 20 s periodic keyframe interval was a
  duration, and a still desktop sends nothing, so the first frame after any 20 s pause was a
  keyframe: at 2 Mbps, 124 KB (half a second of link time) on the first scroll after reading a
  page, and the frames after it 6-12 dB worse while the encoder repaid it. The interval now counts
  20 s worth of frames, which only sustained motion reaches.
  ([`renderd-vt-sys` shim](crates/renderd-vt-sys/c-shims/videotoolbox_shim.c))
- **Sharpen on idle.** When the encoder runs below the display's resolution (with `--smooth`,
  or after the link has been unstable), a still screen stayed soft however long it sat there: no refinement pass restores pixels that were
  never encoded. Once the screen has been still for 200 ms the host now moves the encoder up to
  the display's native size for one full-resolution keyframe and its refinement passes, and drops
  back to the link's size when the screen moves again (four captures within 300 ms, so a blinking
  cursor does not undo it; 2 s cooldown before sharpening again). Skipped when the keyframe would
  take over 1.2 s to drain at the current bitrate. The low-resolution refinement passes are held
  back while a sharpen is coming, so nothing queues ahead of the full-size keyframe. ([`host::refine`](crates/renderd-host/src/refine.rs),
  [`EncodePipeline::sharpen`](crates/renderd-host/src/encode.rs))

### Fixed
- **Start bitrate outside the ABR range.** `host.max_bitrate_kbps` is the bitrate the encoder
  starts at, and the ABR controller keeps it inside `[abr.min_bitrate_kbps,
  abr.max_bitrate_kbps]`. A start outside that range was clamped inside the controller without
  a word, and the viewer was told the unclamped value. The host now moves it into the range
  when the config loads and logs a warning, so the encoder and the viewer agree.
  ([#148](https://github.com/Ad1th/Renderd/issues/148))
- **Software renderer used the wrong colour maths.** The Windows software path (and the fallback
  when the D3D11 presenter cannot start) converted NV12 as full-range BT.601, but the stream is
  BT.709 limited range. Every black came out grey (16 instead of 0), every white dim (235 instead
  of 255) and hues shifted, which reads as washed-out text. It now converts BT.709 limited range,
  matching the D3D11 presenter.
- **Capture colour space is pinned.** `ScreenCaptureKit` is asked for sRGB with the BT.709 matrix
  instead of inheriting the display's colour space, so a wide-gamut Mac cannot send Display P3
  values the viewer reads as sRGB. The capture's colour tags are logged for the first frames, and
  `cargo run -p renderd-sc-sys --example colour_probe` prints them.

---

## [1.0.0] — 2026-10-05

> **First stable release.** Streaming now holds up end to end: low latency, clean quality across screen changes, and sessions that no longer stall after ~10 minutes. This release adds loss recovery by retransmit, resolution that follows the link, and a still screen that always ends on the current picture.

### Added
- **`Nack` control message** (`renderd.proto`): the viewer asks the host to resend specific lost fragments. Backward-compatible, so a minor bump.

### Performance
- **Lost fragments are resent, not paid for with a keyframe.** A lost fragment used to go
  unnoticed until four incomplete frames had piled up (on a mostly clean link, never) while the
  frames after it were decoded against a reference the decoder never got, smearing the picture
  until the next keyframe, which on a 3 Mbps link is a quarter of a second of link time. The
  viewer's new `ReceiveWindow` hands frames to the decoder strictly in order, notices a missing
  fragment as soon as anything after it arrives, and asks for exactly those fragments in a new
  `Nack` message; the host answers from the last second of datagrams it keeps, and resends the
  newest frame's last datagram after 100 ms of quiet so a lost tail is noticed too. Only a frame
  still missing two round trips plus 120 ms later costs a keyframe, and nothing that depends on
  it is decoded meanwhile. Over loopback QUIC with 5% loss every frame arrives in order with no
  keyframe request. ([`renderd-frame::receive`](crates/renderd-frame/src/receive.rs),
  [`host::network::retransmit`](crates/renderd-host/src/network/retransmit.rs))
- **Bitrate steers on real packet loss.** The ABR loop used the viewer's frame-loss rate per
  100 ms report (one lost frame among six read as 14%, two as 25%), which walked the bitrate
  down to the floor on any Wi-Fi link. The host now reads QUIC's own packet-loss counters over the
  last second; loss above `abr.loss_threshold` only stops probing, and the bitrate is cut at five
  times that (or on queuing delay, as before). A 4 Mbps link with 1-3% random loss now holds
  3 Mbps in simulation instead of sinking to 1.5.
- **Encoded resolution follows the link.** With the default 10 Mbps ceiling a 3 Mbps link still
  got 1080p, and at 2 Mbps a full-screen change of 1080p text is an 83 KB frame (a third of a
  second) against 25 KB at 544p, and no `VideoToolbox` setting bounds it with low-latency rate
  control. The host now steps the encoder down to 896, 720 or 544 lines when the bitrate falls
  below 75% of what the size needs for 2 s, and back up a rung after 8 s of room, without
  touching capture (`VideoToolbox` scales). The viewer follows from the stream. On by default;
  `host.adaptive_resolution = false` turns it off. ([`host::scale`](crates/renderd-host/src/scale.rs))
- **A still screen ends on the current picture.** After a big change the low-latency rate
  controller drops the frames that follow it (six of eight in a 2 Mbps measurement), so a scroll
  that stopped inside that window left the viewer on a stale frame until the next change. The
  host now re-encodes the newest captured surface after 60 ms of stillness until two passes come
  out of the encoder. ([`host::refine`](crates/renderd-host/src/refine.rs))
- **HEVC on Windows where the GPU decodes it.** `--codec auto` now offers HEVC first when the GPU
  has the HEVC Main profile and the Media Foundation HEVC decoder runs on it, H.264 otherwise.
- **Frames are presented on arrival.** The viewer presented through `request_redraw`, which on
  Windows is a WM_PAINT, the lowest-priority message. It now presents from the wake itself, and
  connects at `network.quic_mtu` instead of QUIC's 1200-byte minimum.

### Fixed
- **Keyframe loop on slow links.** Frames held up on the wire behind a large one arrive together
  and span more than the 150 ms backlog threshold; the viewer took that for decode falling behind,
  skipped them and asked for another keyframe, which bunched the next frames the same way. A pass
  now only counts as a backlog if the previous one spent 50 ms or more decoding.
- **Capture rate at session start.** The first vsync report rebuilt the `ScreenCaptureKit`
  pipeline at every session start and replaced the negotiated frame rate with the viewer's
  refresh rate, lifting a 30 fps session to 60. Vsync now only slows capture, and the rebuild runs
  off the async workers.

### Documentation
- README: refreshed status banner, Windows viewer description (DXVA decode, D3D11 presenter, `Nack` recovery), roadmap and release history.
- `release.yml`: the release-notes extraction used an awk regex that failed on the tag name, so `v0.9.2` and `v0.10.0` built but never published. It now matches the heading as a literal string.

---

## [0.10.0-low-bandwidth] — 2026-09-29

> Snappy streaming on links that top out around 6 Mbps.

### Performance
- **Encoder frame budget.** The `VideoToolbox` session now asks for the low-latency rate
  controller, falling back to the default one if the encoder refuses it. Measured on an M3 at
  6 Mbps with a text-heavy 1080p60 desktop: the largest P-frame went from ~420 KB to ~250 KB, and
  the modelled worst-case queue on a 6 Mbps link from ~1.8 s to ~1.1 s. Frames the controller
  skips for lack of budget are counted and reported (`encoder_skipped`).
  ([`renderd-vt-sys` shim](crates/renderd-vt-sys/c-shims/videotoolbox_shim.c))
- **Keyframe pacing.** Keyframe requests from the viewer, the ABR loop, the sender and the
  encoder ring now go through a `KeyframeGate` that holds each request until the previous IDR has
  drained (twice its transmit time at the current bitrate, 200 ms..1.5 s), then honours them all
  with a single IDR. This ends keyframe storms on slow links.
  ([`renderd-host::encode`](crates/renderd-host/src/encode.rs))
- **Periodic keyframe interval** raised from 5 s to 20 s. A mid-stream 1080p IDR is ~130 ms of
  link time at 6 Mbps, so a healthy stream no longer hitches every five seconds.
- **Send-queue backpressure.** While `quinn`'s datagram send queue holds more than 50 ms of
  video at the current bitrate, captured frames are skipped *before* encoding, resuming below
  25 ms. Skipping there costs no keyframe: the encoder just sees a lower frame rate, and the next
  frame out is fresh instead of queued behind stale ones. `send_queue_kb` and `capture_skipped`
  are reported in host metrics. ([`renderd-host::network::pressure`](crates/renderd-host/src/network/pressure.rs))
- **Delay-based bitrate control.** The ABR loop reacted to packet loss alone, which on a path
  that queues instead of dropping is the last symptom to appear. The viewer now estimates one-way
  queuing delay from frame capture timestamps (transit above its 10 s minimum, no clock sync
  needed), measures real RFC 3550 jitter, and reports both with its receive rate in
  `ReactiveStats`. The host combines them with its own send-queue depth: delay over 40 ms backs
  off 15% (capped at 95% of the receive rate), over 250 ms halves; probing needs delay under
  20 ms, grows 8% at a time, and pauses while the encoder is app-limited. Delay-driven panics no
  longer request a keyframe. A closed-loop simulation against a 6 Mbps bottleneck holds a
  ~40 ms steady queue at 98% link use and recovers from a 6 → 3 Mbps drop in 0.5 s.
  ([`renderd-abr`](crates/renderd-abr/src/engine.rs), [`viewer::abr::delay`](crates/renderd-viewer/src/abr/delay.rs))
- **Stream resolution follows the bitrate ceiling.** 1080p60 of desktop text needs ~10 Mbps; at
  6 Mbps the encoder overshot to 7.7–8.5 Mbps and dropped a quarter of its frames, while 900p60
  held the target cleanly. The host now picks the tallest standard height whose pixel rate
  `abr.max_bitrate_kbps` can feed (~0.069 bits per pixel per frame), overridable with the new
  `host.max_stream_height`. The virtual display keeps the viewer's native size; only the
  encoded picture is scaled. ([`renderd-host::scale`](crates/renderd-host/src/scale.rs))
- **Low-bandwidth defaults.** ABR floor lowered to 1.5 Mbps. The shipped host template, which
  still said start 30 / ceiling 60 / floor 5 Mbps, now matches the code defaults and a test
  keeps them in sync. The viewer reports its configured window size instead of a fixed
  1920×1080. README gains a slow-link section.
- **Arrival bunching no longer costs a keyframe.** The viewer treated any drain pass that
  completed more than one frame as a decode backlog, skipping every P-frame and requesting an
  IDR. On a slow or wireless link frames complete together routinely (a small frame right behind
  a large one), so each bunch cost 100–400 KB of keyframe and delayed the next frames enough to
  bunch them again. A pass is now a backlog only if it spans more than 150 ms of capture time.
- **GPU decode and presentation on Windows.** The Windows viewer decoded in software, converted
  NV12 to BGRA on the CPU and blitted through GDI. The stock Media Foundation H.264/HEVC decoders
  now get a shared D3D11 device and decode through DXVA; the new `D3d11Presenter` hands the
  decoder's own texture to the D3D11 video processor for colour conversion and scaling into a
  flip-model swap chain (frame latency 1, sync interval 0). No readback, no CPU conversion. If
  the presenter cannot start or later fails, the viewer falls back to the software renderer and
  system-memory frames on its own; `--renderer soft` forces that path.
  ([`viewer::render::d3d11_presenter`](crates/renderd-viewer/src/render/d3d11_presenter.rs))

---

## [0.9.2-latency-hardening] — 2026-09-29

### Fixed
- **Standing latency (viewer decode backlog).** The receive loop decoded every queued datagram
  strictly in arrival order with no way to catch up; software decode even slightly slower than
  real time (routine under sustained motion) meant the backlog never shrank, and the viewer fell
  further behind the live desktop the longer the stream ran. It now drains whatever `quinn` already
  has queued after each datagram (non-blocking poll, no extra task) and, once a backlog is found,
  skips non-keyframe decodes until the next keyframe instead of faithfully decoding stale frames.
  Added a QUIC-loopback regression test asserting the skip actually happens.
- **Standing latency (transport bufferbloat).** Congestion control switched from Cubic to BBR —
  Cubic only backs off on packet loss, so a path that queues instead of dropping (any home router,
  any Wi-Fi radio) let the send window grow without bound. The datagram queue bound was also
  shrunk `8 MiB -> 2 MiB`, since at the ABR ceiling the old value could hold over a second of
  already-stale video before dropping a single byte.
  ([`renderd-net::transport`](crates/renderd-net/src/transport.rs))
- **Video quality during motion (false loss signal).** The viewer's decode-backlog recovery signal
  fed the same counter as genuine network loss, so every local, CPU-bound backlog — common under
  scrolling, exactly when the software decoder is under the most pressure — was reported to the
  host as packet loss and pulled the encoder bitrate down for no network reason. Split into
  `RecoverySignal::DecodeBacklog` (requests a keyframe, never reported as loss) and
  `RecoverySignal::FragmentLoss` (real reassembly-window drops and parse errors — still counted).
- **Video quality (encoder speed/quality trade).** `PrioritizeEncodingSpeedOverQuality` was set on
  the theory that a slower motion search would add latency; measurement traced the actual latency
  to the two issues above instead. Flipped to prioritize quality — Apple Silicon's hardware encode
  block runs in well under a millisecond either way, so the setting was only trading away
  rate-distortion search quality (i.e. how clean fast motion looks) for nothing.
- **Video quality (rounding bias).** The fixed-point NV12→BGRA conversion in `SoftRenderer` (the
  only renderer currently wired up) used a plain `>> 16`, which floors instead of rounds — every
  reconstructed pixel, every frame, was biased up to one level darker on every channel. Added the
  standard rounding bias before the shift.

### Changed
- **Workspace version** bumped from `0.1.0` to `0.9.0-integration` to align `cargo metadata` with the
  CHANGELOG milestone tracking and release tag convention.
- **README.md** corrected: workspace member count (`16` → `15`), and the CI section now accurately
  lists each job with its runner OS rather than claiming a generic "Linux/macOS/Windows" matrix.
- **CI (`ci.yml`)**: Added JUnit XML artifact upload after nextest runs on both macOS and Windows
  jobs (enables GitHub Actions test summary UI). Added a new `deny` job so `cargo deny check`
  runs on every PR in addition to the weekly `security.yml` schedule.
- **Security (`security.yml`)**: Added documentation comment explaining the relationship between
  the per-PR `deny` job in `ci.yml` and the weekly advisory-db drift check in `security.yml`.

### Documentation
- **`docs/BENCHMARK-ROADMAP.md`**: Replaced stale Gantt chart (dates in the past) with an accurate
  status table distinguishing implemented benchmarks from hardware-gated deferred benchmarks.
  Added rationale for deferrals (live display session / GPU runner requirements).

### Tests
- **`renderd-crypto`**: Expanded unit tests from 1 to 9. New tests cover UUID cross-isolation
  (viewer UUID, host UUID), adjacent PIN isolation, output length invariants, non-zero output
  guarantee, and explicit `Zeroize::zeroize()` invocation for both `PairToken` and `SessionKey`.
- **`renderd-keychain`**: Expanded `MockKeychain` tests from 1 to 7. New tests cover
  `NotFound` error paths (load-missing, delete-missing, double-delete), overwrite semantics
  (save-twice deduplicates), empty-store list, multi-entry isolation, and `Arc<MockKeychain>`
  shared access pattern.

---

## [0.9.0-integration] — 2026-08-07

> Milestone 9 complete: First End-to-End macOS Display Streaming Milestone.

### Added / Milestone Achievements
- **First End-to-End macOS Display Streaming**: Achieved fully operational live desktop streaming from host capture to viewer presentation.
- **Hardware Decoder (`VideoToolboxDecoder`) Integration**: Implemented `renderd_VTDecompressionSessionCreateFromNAL` and `renderd_VTDecompressionSessionDecodeFrame` in `renderd-vt-sys`, replacing the placeholder decoder on macOS.
- **Bitstream NAL & Format Description Handling**: Added automated VPS (NAL 32), SPS (NAL 33), and PPS (NAL 34) parameter set extraction for HEVC streams to generate valid `CMVideoFormatDescriptionRef` objects for VideoToolbox decompression sessions.
- **Sample Buffer & Length Prefix Conversion**: Implemented Annex-B startcode conversion (`0x00000001` → 4-byte big-endian NAL length prefixes) matching VideoToolbox HVCC container expectations for hardware decompression.
- **Live Desktop Presentation**: Verified zero-copy `ScreenCaptureKit` capture, `VideoToolbox` HEVC hardware encoding, QUIC datagram transmission, sliding-window reassembly, `VideoToolbox` hardware decoding, BGRA pixel buffer extraction, and continuous rendering via `SoftRenderer`.

### Next Steps & Upcoming Roadmap
- **Cross-Platform Support**: Integrate Windows D3D12/MediaFoundation hardware decoding & swapchain presentation with macOS host daemon.
- **Input Forwarding**: Mouse, keyboard, and touch event injection from viewer to host.
- **Audio & Clipboard**: CoreAudio / WASAPI audio streaming and bidirectional pasteboard sync.
- **NAT Traversal**: STUN/TURN/ICE signaling fallbacks for WAN connections.

> Milestone 8 complete: Viewer Application (`renderd-viewer`).

### Added
- Scaffolded `renderd-viewer` application with native `winit` event loop, borderless
  fullscreen window management, and Per-Monitor v2 DPI awareness on Windows. (#089)
- Implemented DXGI Allow-Tearing feature check (`check_tearing_support()`) for safe swap
  chain creation. (#090)
- Implemented D3D12 swap chain and renderer with YUV-to-RGB HLSL pixel shader and
  conditional `DXGI_PRESENT_ALLOW_TEARING` presentation. (#091)
- Implemented `ID3D12VideoDecoder` hardware H.265/H.264 video decoder integration with
  GPU VRAM surface output. (#092)
- Implemented QUIC datagram receiver and sliding-window `ReassemblyWindow` task forwarding
  completed frames to the decoder. (#093)
- Implemented DWM vsync phase reporter querying `DwmGetCompositionTimingInfo` and
  transmitting `VsyncReport` over QUIC Stream 0. (#094)
- Implemented dual-timescale ABR feedback exporter: `ReactiveStats` at 100 ms,
  `PeriodicStats` at 500 ms, and immediate `KeyframeRequest` on loss. (#095)
- Implemented viewer pairing UI with SPAKE2+ prover handshake over QUIC Stream 0,
  storing derived `PairToken` in Windows Credential Manager on success. (#096)
- Implemented reconnect watchdog with mDNS re-discovery filtering by stored `host_uuid`
  for automatic recovery on host IP change. (#097)
- Implemented semi-transparent `Reconnecting...` status UI overlay during disconnect
  state without closing window. (#098)
- Implemented Windows system tray icon via `Shell_NotifyIcon` with context menu:
  "Connect to Host...", "Settings", "Disconnect", "Exit". (#099)
- Added Windows viewer release packaging CI workflow on `windows-2025` runner
  (`release-viewer.yml`) producing standalone installer artifact. (#100)
- Wired `HostApp::run()` with full subsystem initialization (capture, encode, clock,
  ABR, session, network, UI) and persistent SIGINT/SIGTERM signal handler loop
  replacing placeholder print-and-exit entrypoint. (#101)

---

## [0.7.0-host] — 2026-08-05

> Milestone 7 complete: Host Application (`renderd-host`).

### Added
- Scaffolded `renderd-host` application crate with `Info.plist`, entitlements, and macOS
  app bundle layout. (#076)
- Added macOS app bundle packaging script (`tools/bundle-host/assemble.sh`). (#077)
- Implemented app startup, CLI argument parsing, Figment config loading, and structured
  panic hook via `tracing-subscriber`. (#078)
- Implemented macOS login item auto-start using `SMAppService.mainApp` with enable,
  disable, and status query. (#079)
- Implemented `HostSession` state machine (`IDLE → PAIRING → CONNECTED → STREAMING`)
  with typed `SessionError` transitions. (#080)
- Implemented pairing handler with 6-digit PIN generation, SPAKE2+ verifier protocol,
  exponential failure lockout, and keychain storage. (#081)
- Implemented `DeviceRegistry` for paired viewer listing and keychain revocation. (#082)
- Implemented `CapturePipeline` and `EncodePipeline` wiring ScreenCaptureKit frames
  directly to VideoToolbox encoder via lock-free SPSC ring buffer. (#083)
- Implemented datagram burst sender task fragmenting NAL units and sending non-yielding
  QUIC datagram bursts per frame. (#084)
- Connected `ClockController` and `AbrManager` to host control loop processing
  `VsyncReport`, `ReactiveStats`, and `PeriodicStats` messages. (#085)
- Implemented macOS menu bar UI with status icon, pairing PIN display, paired device
  list, and quit action via `MenuBar`. (#086)
- Implemented `NotificationManager` posting macOS user notifications on session start
  and device pairing events. (#087)
- Added host release packaging CI workflow (`release-host.yml`) with code signing,
  notarization, stapling, and DMG artifact creation. (#088)

---

## [0.6.0-algorithms] — 2026-08-04

> Milestone 6 complete: Algorithm Layer (ABR & Clock Sync).

### Added
- Scaffolded `renderd-abr` crate with pure `RampPolicy` step-up/step-down bitrate math
  clamped to [5 Mbps, 50 Mbps]. (#064)
- Implemented `BandwidthEstimator` exponential moving average filter for receive bandwidth
  samples. (#065)
- Implemented `AbrEngine` dual-timescale state machine: reactive (100 ms, loss-triggered)
  and proactive (500 ms, bandwidth-degradation) bitrate adjustment. (#066)
- Added `proptest` property tests asserting `AbrEngine` bitrate decisions remain in
  configured bounds for arbitrary inputs. (#067)
- Added Criterion benchmark for `on_reactive` and `on_proactive` ABR decision calls. (#068)
- Scaffolded `renderd-clock` crate with `ClockOffset::compute()` for host/viewer clock
  domain translation using QUIC RTT. (#069)
- Implemented `JitterFilter` median-window outlier rejection for vsync phase reports. (#070)
- Implemented `ClockSync` state machine with 30-frame warmup, phase tracking, and
  capture pacing output. (#071)
- Added `proptest` property tests asserting pacing interval is bounded in [8 ms, 33 ms]. (#072)
- Added Criterion benchmark for `on_vsync_report` and `next_capture_time`. (#073)
- Created `tools/latency-bench` CLI skeleton with `--frames`, `--resolution`, and
  `--codec` flag support. (#074)
- Implemented pipeline microsecond stage telemetry with p50/p95/p99/max latency
  reporting across all pipeline stages. (#075)

---

## [0.5.0-services] — 2026-08-04

> Milestone 5 complete: Service Layer (Net, Keychain & Discovery).

### Added
- Implemented `ServerTlsConfig` and `ClientTlsConfig` with strict mutual TLS 1.3 and
  pinned certificate verification in `renderd-net`. (#048)
- Implemented `QuicServer` and QUIC connection listener in `renderd-net`. (#049)
- Implemented `QuicClient` with QUIC connection initiation and TLS handshake in
  `renderd-net`. (#050)
- Implemented 4-byte length-prefixed control stream framing (`send_control` /
  `recv_control`) in `renderd-net`. (#051)
- Implemented non-yielding `FragmentBurst::send_all()` datagram burst sender in
  `renderd-net`. (#052)
- Implemented RTT telemetry exporter via `quinn::ConnectionStats` in `renderd-net`. (#053)
- Scaffolded `renderd-keychain` crate with `KeychainStore` trait and `PairingEntry`
  struct. (#054)
- Implemented macOS Keychain Services backend (`MacosKeychain`) using
  `kSecClassGenericPassword`. (#055)
- Implemented Windows Credential Manager backend (`WindowsCredentialManager`) using
  `CredWrite` / `CredRead` / `CredDelete`. (#056)
- Implemented `MockKeychain` in-memory store for headless testing. (#057)
- Scaffolded `renderd-discovery` crate with `Advertiser` and `Browser` traits and
  `ServiceRecord` struct. (#058)
- Implemented macOS Bonjour discovery backend using `dns_sd.h` bindings. (#059)
- Implemented Windows Win32 mDNS backend using `DnsServiceRegister` / `DnsServiceBrowse`. (#060)
- Implemented `ManualBrowser` static IP fallback for corporate network environments. (#061)
- Implemented `DiscoveryError` hierarchy (`BindFailed`, `ServiceRegistrationFailed`,
  `BrowseFailed`). (#062)
- Implemented `MockConnection` in-memory transport for integration testing. (#063)

---

## [0.4.0-ffi] — 2026-08-04

> Milestone 4 complete: FFI Layer (VideoToolbox & ScreenCaptureKit shims).

### Added
- Scaffolded `renderd-vt-sys` crate with `build.rs` linking VideoToolbox, CoreMedia, and
  CoreFoundation frameworks. (#036)
- Implemented `renderd_VTCompressionSessionCreate` C bridge shim for Rust FFI callback
  compatibility. (#037)
- Implemented `CompressionSession` safe Rust wrapper with H.265 real-time hardware encoder
  initialization and `Drop` cleanup. (#038)
- Implemented dynamic bitrate control (`set_bitrate`) and force-keyframe trigger in
  `CompressionSession`. (#039)
- Implemented `IOSurface` Rust wrapper with `CFRetain`/`CFRelease` lifetime management. (#040)
- Implemented `VtError` OSStatus decoder with human-readable error messages. (#041)
- Scaffolded `renderd-sc-sys` crate with ObjC2 ScreenCaptureKit framework imports. (#042)
- Implemented `ScreenRecordingPermission::check()` TCC authorization query. (#043)
- Implemented `ContentFilter::main_display()` display enumeration and selection. (#044)
- Implemented `ScreenStream` wrapper with GPU-resident frame callback on
  `QOS_CLASS_USER_INTERACTIVE` GCD queue. (#045)
- Implemented dynamic `minimumFrameInterval` vsync pacing controls on `ScreenStream`. (#046)
- Implemented `ScError` hierarchy (`PermissionDenied`, `NoDisplaysFound`,
  `StreamFailed`). (#047)

---

## [0.3.0-primitives] — 2026-08-03

> Milestone 3 complete: Primitive Layer (Frame & Crypto).

### Added
- Added 16-byte fixed binary fragment header codec (`FragmentHeader`) in `renderd-frame`
  crate per RFC-0002 §12.1. (#023)
- Added type-safe fragment header bitfield flags (`FragmentFlags`) in `renderd-frame`
  crate. (#024)
- Added `Fragment` and `CompleteFrame` types in `renderd-frame` crate. (#025)
- Added sliding-window fragment reassembly buffer state machine (`ReassemblyWindow`) in
  `renderd-frame` crate per RFC-0002 §12.2. (#026)
- Added dynamic fragment deadline computer (`DeadlineComputer`) in `renderd-frame`. (#027)
- Added `proptest` property tests for reassembly window safety under arbitrary reordering. (#028)
- Added Criterion benchmark for reassembly window throughput. (#029)
- Scaffolded `renderd-crypto` crate with `PairToken` and `SessionKey` types with
  `Zeroize` on drop. (#030)
- Added RFC 9382 SPAKE2+ test vectors as unit test suite. (#031)
- Implemented SPAKE2+ `Prover` and `Verifier` state machines for P-256 pairing. (#032)
- Implemented HKDF-SHA256 key derivation helpers (`derive_pair_token`,
  `derive_session_key`) with canonical info strings. (#033)
- Implemented TLS certificate generator (`generate_cert`) using `rcgen` with pair token
  derived key material. (#034)
- Added Criterion benchmarks for crypto operations (`derive_pair_token`,
  `generate_cert`). (#035)

---

## [0.2.0-foundation] — 2026-08-03

> Milestone 2 complete: Foundation Layer.

### Added
- Added Protobuf protocol schema definition in `proto/renderd.proto` per RFC-0002 §11.
  (#013)
- Added `tools/proto-gen` code generator and generated `prost` Rust types in
  `renderd-proto` crate. (#014)
- Added protocol domain newtypes (`FrameId`, `FragmentId`, `BitrateKbps`,
  `VsyncPeriodNs`, `ViewerId`, `HostId`) in `renderd-proto` crate. (#015)
- Added envelope dispatch helpers (`MessageKind`) and message validation logic for
  `SessionHello` and `SessionConfig` in `renderd-proto` crate. (#016)
- Enabled proto freshness CI check step in `.github/workflows/ci.yml`. (#017)
- Added configuration schema structs (`RenderdConfig`, `HostConfig`, `ViewerConfig`,
  `NetworkConfig`, `CryptoConfig`, `AbrConfig`) in `renderd-config` crate. (#018)
- Added Figment-based layered config loader (`ConfigBuilder`) supporting defaults, TOML
  files, environment variables, and CLI overrides in `renderd-config` crate. (#019)
- Added configuration validation rules (`ValidateConfig` trait) for `RenderdConfig` in
  `renderd-config` crate. (#020)
- Added `ConfigError` enum hierarchy (`FileNotFound`, `ParseError`, `ValidationError`)
  and `Display` implementations in `renderd-config` crate. (#021)
- Added canonical host and viewer default configuration templates
  (`renderd-host.default.toml`, `renderd-viewer.default.toml`) and template validation
  integration tests. (#022)

---

## [0.1.0-bootstrap] — 2026-08-03

> Milestone 1 complete: Repository Bootstrap & Infrastructure.

### Added
- Initialized Cargo workspace root with resolver v2 and declared all 15 member crates
  across 5 DAG layers (`crates/renderd-*`, `tools/latency-bench`, `tools/proto-gen`)
  per REPO-0001. (#001)
- Added `rust-toolchain.toml` pinning Rust stable channel (MSRV 1.80) with
  `aarch64-apple-darwin`, `x86_64-pc-windows-msvc`, and `aarch64-pc-windows-msvc`
  target support. (#001)
- Configured workspace-level dependency versions, lint policies, and build profiles
  (`dev`, `release`, `bench`). (#001)
- Configured workspace-level `clippy.toml` setting `msrv = \"1.80\"`, disallowing
  `std::process::exit` and `std::env::var`, and restricting raw array pair-tokens.
  (#002)
- Added per-crate lint overrides: `unsafe_code = \"deny\"` for non-FFI crates;
  `unsafe_code = \"warn\"` for FFI crates (`renderd-vt-sys`, `renderd-sc-sys`) per
  REPO-0001 §9. (#002)
- Added root `.rustfmt.toml` workspace formatting configuration per REPO-0001 §10.
  (#003)
- Configured `cargo-deny` policy in `deny.toml` for license checking, dependency bans,
  and security advisory checking per REPO-0001 §9. (#004)
- Added test runner configuration in `nextest.toml` per REPO-0001 §14.7. (#005)
- Added primary CI workflow in `.github/workflows/ci.yml` per REPO-0001 §18.1. (#006)
- Added security audit workflow in `.github/workflows/security.yml` per
  REPO-0001 §18.2. (#007)
- Added nightly benchmark workflow in `.github/workflows/bench.yml` per
  REPO-0001 §18.3. (#008)
- Added code ownership rules in `.github/CODEOWNERS` per REPO-0001 §7.1. (#009)
- Added PR template and GitHub Issue forms for bug reports, latency regressions, and
  feature requests. (#010)
- Added spell-checking configuration in `_typos.toml` and
  `.github/workflows/typos.yml`. (#011)
- Added documentation deployment workflow in `.github/workflows/docs.yml` per
  REPO-0001 §18.5. (#012)

---

[Unreleased]: https://github.com/Ad1th/renderd/compare/v1.4.3...HEAD
[1.4.3]: https://github.com/Ad1th/renderd/compare/v1.4.2...v1.4.3
[1.4.2]: https://github.com/Ad1th/renderd/compare/v1.4.1...v1.4.2
[1.4.1]: https://github.com/Ad1th/renderd/compare/v1.4.0...v1.4.1
[1.4.0]: https://github.com/Ad1th/renderd/compare/v1.3.0...v1.4.0
[1.3.0]: https://github.com/Ad1th/renderd/compare/v1.2.0...v1.3.0
[1.2.0]: https://github.com/Ad1th/renderd/compare/v1.1.0...v1.2.0
[1.1.0]: https://github.com/Ad1th/renderd/compare/v1.0.0...v1.1.0
[0.9.0-integration]: https://github.com/Ad1th/renderd/compare/v0.8.0-viewer...v0.9.0-integration
[0.8.0-viewer]: https://github.com/Ad1th/renderd/compare/v0.7.0-host...v0.8.0-viewer
[0.7.0-host]: https://github.com/Ad1th/renderd/compare/v0.6.0-algorithms...v0.7.0-host
[0.6.0-algorithms]: https://github.com/Ad1th/renderd/compare/v0.5.0-services...v0.6.0-algorithms
[0.5.0-services]: https://github.com/Ad1th/renderd/compare/v0.4.0-ffi...v0.5.0-services
[0.4.0-ffi]: https://github.com/Ad1th/renderd/compare/v0.3.0-primitives...v0.4.0-ffi
[0.3.0-primitives]: https://github.com/Ad1th/renderd/compare/v0.2.0-foundation...v0.3.0-primitives
[0.2.0-foundation]: https://github.com/Ad1th/renderd/compare/v0.1.0-bootstrap...v0.2.0-foundation
[0.1.0-bootstrap]: https://github.com/Ad1th/renderd/releases/tag/v0.1.0-bootstrap
