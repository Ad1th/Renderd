# TESTING-0001: Acceptance tests and the final smoke test

This guide covers the Milestone 9 validation issues, #131 to #136. Each issue has an
automated part that runs with `cargo test` on any machine, and a hardware part that needs a
Mac host and a viewer on the same LAN. Run the automated part first: it is fast and catches
most regressions. Then run the hardware part before a release.

## Automated suite

Run all of these from the repository root. None needs a display, a GPU or a second machine.

```sh
cargo test -p renderd-viewer --test reconnect_flow     # #131 reconnect after an IP change
cargo test -p renderd-host scale::display_geometry     # #132 display geometry (macOS)
cargo test -p renderd-net --test fault_injection       # #133 loss, jitter, 10 Mbps cap over QUIC
cargo test -p renderd-abr --test closed_loop           # #133 ABR under the same faults
cargo test -p latency-bench                            # #134 latency report and budget
cargo test -p renderd-frame --test soak --release      # #135 216,000 frames, heap stays flat
```

Longer runs:

- `RENDERD_FAULT_SECS=900 cargo test -p renderd-net --test fault_injection` holds each fault
  for 15 minutes, as #133 asks.
- `RENDERD_SOAK_FRAMES=2160000 cargo test -p renderd-frame --test soak --release` soaks ten
  hours of frames instead of one.

What the automated tests prove:

- **#131.** After a session, the viewer goes back to the same host only. It retries the last
  address, follows the host's UUID to a new one when mDNS shows it, and never connects to
  another host that took the old address. Its waits grow from 0.1 s to 5 s.
- **#132.** For Retina, 4K, 1440p, ultrawide, portrait and odd-sized displays, at every bitrate
  ceiling, the encoded picture keeps the display's shape, has even sides and never exceeds it.
- **#133.** A UDP proxy impairs a real QUIC session in both directions. Under 5 % and 15 % loss,
  0 to 50 ms jitter, a 10 Mbps cap, and all of them at once, the connection stays up, the
  reliable control stream keeps answering, and video returns at full frame rate once the link
  is clean. The test video does not adapt its bitrate, so few frames complete under the cap;
  the ABR side is covered by the closed-loop cases. The ABR cases check that heavy loss cuts the bitrate at once, a lossy link below
  the floor reaches the floor, and every case climbs back afterwards.
- **#134.** `latency-bench report` computes p50 and p95 per stage and for the total, and fails
  when a p95 is over the RFC-0002 §19 budget. `latency-bench merge` joins the host and viewer
  CSVs on `frame_id`, and the daemons' CSV rows have the documented format.
- **#135.** One hour of frames (216,000) goes through the viewer's receive window with loss and
  retransmits. The heap it holds after warm-up stays within 5 %, and it never holds more than a
  few frames.

## Hardware runs

You need: a Mac host running `renderd-host`, a viewer machine running `renderd-viewer`, both on
the same LAN, wired for the latency run.

### #131 Reconnect after a host IP change

1. Start a stream. Note the host address in the viewer log.
2. On the Mac, renew the DHCP lease (System Settings > Network > Details > TCP/IP > Renew DHCP
   Lease), or move the Mac to a second Wi-Fi network on the same LAN.
3. Pass: the viewer shows "Reconnecting to host..." and the picture returns within 3 s,
   without a click.

CI also restarts a real host during a stream (`tools/e2e-linux/run.sh --restart-host`) and
checks that the viewer comes back.

The message shows over the last picture and in the window title. Both sides end a session
after 2 s without a packet, so the rest of the 3 s is left for finding the host and
connecting again. CI covers that part by freezing a real host during a stream
(`tools/e2e-linux/run.sh --pause-host`).

### #132 More than one display

1. Attach a second display to the Mac (for example a 4K monitor next to a Retina panel).
2. Start the host with `--mode mirror --display-id <ID>` for each display in turn.
3. Pass: the viewer shows the chosen display with its own aspect ratio and no stretching.

4. Share from the desktop app, connect a viewer, and choose each display from Renderd's menu bar
   item in turn. In extend mode the added display is in the list too, so one real display is enough.
5. Pass: within a second or two the viewer shows the chosen display with its own aspect ratio, the
   tick in the menu follows, and the viewer log has no second handshake.

The viewer's window keeps its size, and a picture of another shape gets bars at its sides.

### #133 Network faults

On Linux, impair the viewer's link with `tc netem`. On macOS, use Network Link Conditioner.

```sh
sudo tc qdisc add dev eth0 root netem loss 5%
sudo tc qdisc change dev eth0 root netem loss 15%
sudo tc qdisc change dev eth0 root netem delay 5ms 50ms
sudo tc qdisc replace dev eth0 root tbf rate 10mbit burst 32kbit latency 50ms
sudo tc qdisc del dev eth0 root
```

Hold each for 15 minutes. Pass: neither daemon exits or freezes, the host's `HOST METRICS`
bitrate drops under the fault, and the stream recovers within a few seconds of `del`.

### #134 Glass-to-glass latency

1. Sync both system clocks (NTP or PTP, e.g. `chronyc tracking` shows the offset; aim for
   well under 1 ms), or run both daemons on one machine over loopback.
2. Stream 1080p60 over Gigabit Ethernet with both daemons writing per-frame CSVs:
   `renderd-host --latency-csv host.csv` and `renderd-viewer --latency-csv viewer.csv`.
3. Join them and check the budget:

   ```sh
   cargo run -p latency-bench -- merge host.csv viewer.csv --assume-zero capture > frames.csv
   cargo run -p latency-bench -- report frames.csv
   ```

   Pass: `report` exits with status 0. `merge` says on standard error how many frames it
   skipped and why.

What each stage measures:

| Stage | Written by | From | To |
|---|---|---|---|
| capture | host | (not measured, empty) | |
| encode | host | submission to the encoder | encoder output |
| transport | merge | encoder output (host `queue_ms`) and host `send_unix_us` | viewer `recv_unix_us`, first datagram read |
| reassembly | viewer | first datagram read | hand-off to the decoder |
| decode | viewer | hand-off to the decoder | decoded picture collected |
| present | viewer | decoded picture | renderer `present` returns |

Limits, so the numbers are not over-read:

- **capture is empty.** On macOS the capture timestamp is on the host-time clock the host
  cannot read yet; on Linux the frame is stamped after the `PipeWire` copy. Without
  `--assume-zero capture` every frame is skipped; with it the total leaves capture out.
- **transport depends on the two clocks.** The viewer cannot compute it: nothing on the
  wire says when the host sent a frame, and the daemons run no clock-offset exchange. An
  offset between the clocks lands in transport one for one. Frames that appear to arrive
  before they were sent are skipped and counted as clock skew.
- **Display scanout is not measured.** present ends when the `present` call returns.
- Only frames sent (host) and presented (viewer) get a row. If the writer thread falls
  behind, rows are dropped rather than waited for, and each daemon logs how many at exit.

For a check of the whole path, including capture and scanout, film the host screen and the
viewer screen together at 240 fps with a millisecond clock on the host, and read the
difference frame by frame.

### #135 One hour, flat memory

1. Stream 1080p60 for one hour.
2. Sample the resident memory of both daemons every minute:
   `ps -o rss= -p $(pgrep renderd-host)` on the Mac, Task Manager or
   `Get-Process renderd-viewer | Select WorkingSet64` on Windows.
3. Pass: after the first five minutes, RSS varies by less than 5 %, and the handle or file
   descriptor count does not grow (`lsof -p <pid> | wc -l`, or the Handles column on Windows).

### #136 Final smoke test

Run each step and tick it off. Any error, warning dialog or visible hitch is a fail.

1. Start `renderd-host` on the Mac.
2. Start `renderd-viewer` on the Windows PC.
3. The viewer finds the host through mDNS, with no address typed.
4. Pairing: the viewer asks for the 6-digit PIN the host shows, and the pairing completes.
5. The stream starts by itself. The host desktop shows on the viewer at 60 fps; the viewer's
   `VIEWER METRICS` line shows `present_fps` near 60.
6. Resize the viewer window and move it to a display with other DPI scaling. The picture
   follows without distortion.
7. Pull the network cable. The viewer shows "Reconnecting to host...". Plug it back in. The
   stream resumes without a click.
8. Quit the viewer. The host menu bar goes back to "Idle".

Record the date, the two machines, the build, and the result of each step in the release
issue.
