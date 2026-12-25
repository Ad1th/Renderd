#!/usr/bin/env bash
# End-to-end check of the Linux pipeline on one machine, with no screen and
# no GPU: the host streams its generated test pattern, the viewer connects
# over loopback under Xvfb, and the run passes when the viewer decodes and
# presents frames.
#
# It pairs like a new user does: the first viewer has no PIN and must be
# turned away, and the second one uses the PIN the host shows.
#
# Usage: tools/e2e-linux/run.sh [--bin-dir DIR] [--codec h264|hevc|auto]
#                               [--renderer auto|soft] [--seconds N]
#                               [--restart-host | --pause-host]
#
# --restart-host stops the host during the stream and starts it again at the
# same address. The viewer must then come back on its own.
#
# --pause-host freezes the host for 4 s, which looks like a pulled cable: no
# packet and no goodbye. The viewer must notice within 3 s, say so over the
# picture, and come back on its own.
#
# Needs: xvfb-run (package xvfb). For the GPU presenter without a GPU, a
# software Vulkan or OpenGL driver (package mesa-vulkan-drivers).
set -euo pipefail

bin_dir="target/debug"
codec="h264"
renderer="soft"
seconds=12
restart_host=0
pause_host=0
port="${RENDERD_E2E_PORT:-47533}"

while [ $# -gt 0 ]; do
  case "$1" in
    --bin-dir) bin_dir="$2"; shift 2 ;;
    --codec) codec="$2"; shift 2 ;;
    --renderer) renderer="$2"; shift 2 ;;
    --seconds) seconds="$2"; shift 2 ;;
    --restart-host) restart_host=1; shift ;;
    --pause-host) pause_host=1; shift ;;
    -h|--help) sed -n '2,23p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

host_bin="$bin_dir/renderd-host"
viewer_bin="$bin_dir/renderd-viewer"
for bin in "$host_bin" "$viewer_bin"; do
  [ -x "$bin" ] || { echo "missing binary: $bin (build it first)" >&2; exit 2; }
done
command -v xvfb-run >/dev/null || { echo "xvfb-run not found (install xvfb)" >&2; exit 2; }

work="$(mktemp -d)"
host_log="$work/host.jsonl"
viewer_log="$work/viewer.jsonl"
host_pid=""
# shellcheck disable=SC2317,SC2329 # called through the EXIT trap
cleanup() {
  if [ -n "$host_pid" ]; then
    kill "$host_pid" 2>/dev/null || true
  fi
  wait 2>/dev/null || true
}
trap cleanup EXIT

# Keep the host's state (portal tokens) and the pairings out of the real home
# directory and keyring. The host and the viewer get a pairing file each, as
# they would on two computers.
export XDG_STATE_HOME="$work/state"
export DBUS_SESSION_BUS_ADDRESS="unix:path=$work/no-bus"

echo "Starting the host with the test pattern on UDP port $port"
start_host() {
  XDG_DATA_HOME="$work/host-data" "$host_bin" --source test-pattern --mode mirror --port "$port" --log-format json \
    >>"$host_log" 2>&1 &
  host_pid=$!
}
start_host
sleep 2
kill -0 "$host_pid" 2>/dev/null || { echo "host exited early:"; cat "$host_log"; exit 1; }

# The viewer and Xvfb can take many seconds to start on a cold runner (seen
# on the arm64 runners). So the run time counts from the handshake, not from
# the launch, and the launch gets its own limit.
startup_limit="${RENDERD_E2E_STARTUP_LIMIT:-60}"

echo "Connecting without a PIN, which the host must refuse"
export XDG_DATA_HOME="$work/viewer-data"
timeout --signal=TERM "$startup_limit" xvfb-run -a -s "-screen 0 1920x1080x24" \
  "$viewer_bin" --host "127.0.0.1:$port" --renderer soft --log-format json \
  >"$work/no-pin.jsonl" 2>&1 &
no_pin_pid=$!
pin=""
for _ in $(seq 1 "$((startup_limit * 10))"); do
  if grep -q "needs a PIN" "$work/no-pin.jsonl"; then
    pin="$(grep -oE 'Pairing PIN: [0-9]{6}' "$host_log" | tail -n 1 | grep -oE '[0-9]{6}' || true)"
    break
  fi
  kill -0 "$no_pin_pid" 2>/dev/null || break
  sleep 0.1
done
kill -TERM "$no_pin_pid" 2>/dev/null || true
wait "$no_pin_pid" 2>/dev/null || true
if [ -z "$pin" ] || grep -q "Stream 0 handshake completed" "$work/no-pin.jsonl"; then
  echo "FAIL: the host did not ask a new viewer for a PIN"
  tail -n 40 "$host_log" "$work/no-pin.jsonl"
  exit 1
fi

echo "Running the viewer for $seconds s after the handshake (codec $codec, renderer $renderer)"
# TERM, not INT: a background job in a script starts with INT ignored.
timeout --signal=TERM "$((startup_limit + seconds + 40))" xvfb-run -a -s "-screen 0 1920x1080x24" \
  "$viewer_bin" --host "127.0.0.1:$port" --pin "$pin" --codec "$codec" --renderer "$renderer" \
  --width 1280 --height 720 --log-format json >"$viewer_log" 2>&1 &
viewer_pid=$!
started=0
for _ in $(seq 1 "$((startup_limit * 10))"); do
  if grep -q "Stream 0 handshake completed" "$viewer_log" 2>/dev/null; then
    started=1
    break
  fi
  kill -0 "$viewer_pid" 2>/dev/null || break
  sleep 0.1
done
if [ "$started" -eq 1 ] && [ "$restart_host" -eq 1 ]; then
  sleep 3
  echo "Stopping the host for 3 s"
  kill -KILL "$host_pid"
  wait "$host_pid" 2>/dev/null || true
  sleep 3
  start_host
  # The viewer notices a silent host after 2 s.
  for _ in $(seq 1 300); do
    [ "$(grep -c "Stream 0 handshake completed" "$viewer_log")" -ge 2 ] && break
    sleep 0.1
  done
fi
if [ "$started" -eq 1 ] && [ "$pause_host" -eq 1 ]; then
  sleep 3
  echo "Freezing the host for 4 s"
  kill -STOP "$host_pid"
  sleep 3
  if ! grep "Reconnecting message changed" "$viewer_log" | tail -n 1 | grep -q '"visible":true'; then
    kill -CONT "$host_pid"
    echo "FAIL: 3 s after the link went silent, the viewer had not said so"
    tail -n 40 "$viewer_log"
    exit 1
  fi
  sleep 1
  kill -CONT "$host_pid"
  for _ in $(seq 1 300); do
    [ "$(grep -c "Stream 0 handshake completed" "$viewer_log")" -ge 2 ] && break
    sleep 0.1
  done
fi
if [ "$started" -eq 1 ]; then
  sleep "$seconds"
else
  echo "the viewer did not complete the handshake in $startup_limit s"
fi
# timeout passes the signal on to the viewer, xvfb-run and Xvfb.
kill -TERM "$viewer_pid" 2>/dev/null || true
wait "$viewer_pid" 2>/dev/null || true

status=0
python3 - "$host_log" "$viewer_log" "$codec" "$((restart_host + pause_host))" <<'PY' || status=$?
import json, sys

host_log, viewer_log, codec, dropped = sys.argv[1:5]

def records(path):
    out = []
    with open(path, errors="replace") as f:
        for line in f:
            line = line.strip()
            if not line.startswith("{"):
                continue
            try:
                out.append(json.loads(line))
            except json.JSONDecodeError:
                pass
    return out

def fields(rec):
    f = dict(rec.get("fields", {}))
    f.setdefault("message", "")
    return f

viewer = [fields(r) for r in records(viewer_log)]
host = [fields(r) for r in records(host_log)]

def first(rows, text):
    return next((r for r in rows if text in r["message"]), None)

def as_float(value):
    try:
        return float(str(value).strip('"'))
    except ValueError:
        return 0.0

problems = []
if dropped != "0":
    # Only what happens after the second handshake counts.
    starts = [i for i, r in enumerate(viewer) if "Stream 0 handshake completed" in r["message"]]
    if len(starts) < 2:
        problems.append("the viewer did not reconnect after the link dropped")
    message = [r for r in viewer if "Reconnecting message changed" in r["message"]]
    if not message or str(message[-1].get("visible")).lower() != "false":
        problems.append("the reconnecting message did not go up and come down again")
    viewer = viewer[starts[-1]:] if starts else viewer
handshake = first(viewer, "Stream 0 handshake completed")
if handshake is None:
    problems.append("the viewer never completed the handshake")
elif codec != "auto" and str(handshake.get("codec", "")).strip('"') != codec:
    problems.append(f"negotiated codec {handshake.get('codec')} is not {codec}")

if first(host, "transmitted first encoded frame") is None:
    problems.append("the host never sent an encoded frame")

decoded = max((as_float(r.get("decoded_fps", 0)) for r in viewer
               if "receive & decode throughput" in r["message"]), default=0.0)
presented = max((as_float(r.get("present_fps", 0)) for r in viewer
                 if "VIEWER METRICS: presentation" in r["message"]), default=0.0)
if decoded < 10:
    problems.append(f"the viewer decoded only {decoded:.1f} frames per second")
if presented < 10:
    problems.append(f"the viewer presented only {presented:.1f} frames per second")

errors = [r["message"] for r in viewer if "panicked" in r["message"]]
problems += [f"viewer panic: {m}" for m in errors]

print(f"decoded_fps={decoded:.1f} presented_fps={presented:.1f}")
if problems:
    for p in problems:
        print("FAIL:", p)
    sys.exit(1)
print("PASS: frames went from the Linux host to the Linux viewer")
PY
if [ "$status" -ne 0 ]; then
  echo "---- host log (tail) ----"; tail -n 40 "$host_log"
  echo "---- viewer log (tail) ----"; tail -n 60 "$viewer_log"
fi
exit "$status"
