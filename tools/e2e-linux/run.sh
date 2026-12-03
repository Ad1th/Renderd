#!/usr/bin/env bash
# End-to-end check of the Linux pipeline on one machine, with no screen and
# no GPU: the host streams its generated test pattern, the viewer connects
# over loopback under Xvfb, and the run passes when the viewer decodes and
# presents frames.
#
# Usage: tools/e2e-linux/run.sh [--bin-dir DIR] [--codec h264|hevc|auto]
#                               [--renderer auto|soft] [--seconds N]
#
# Needs: xvfb-run (package xvfb). For the GPU presenter without a GPU, a
# software Vulkan or OpenGL driver (package mesa-vulkan-drivers).
set -euo pipefail

bin_dir="target/debug"
codec="h264"
renderer="soft"
seconds=12
port="${RENDERD_E2E_PORT:-47533}"

while [ $# -gt 0 ]; do
  case "$1" in
    --bin-dir) bin_dir="$2"; shift 2 ;;
    --codec) codec="$2"; shift 2 ;;
    --renderer) renderer="$2"; shift 2 ;;
    --seconds) seconds="$2"; shift 2 ;;
    -h|--help) sed -n '2,12p' "$0"; exit 0 ;;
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
# shellcheck disable=SC2317 # called through the EXIT trap
cleanup() {
  if [ -n "$host_pid" ]; then
    kill "$host_pid" 2>/dev/null || true
  fi
  wait 2>/dev/null || true
}
trap cleanup EXIT

# Keep the host's state (portal tokens) out of the real home directory.
export XDG_STATE_HOME="$work/state"

echo "Starting the host with the test pattern on UDP port $port"
"$host_bin" --source test-pattern --mode mirror --port "$port" --log-format json \
  >"$host_log" 2>&1 &
host_pid=$!
sleep 2
kill -0 "$host_pid" 2>/dev/null || { echo "host exited early:"; cat "$host_log"; exit 1; }

echo "Running the viewer for $seconds s (codec $codec, renderer $renderer)"
set +e
timeout --signal=INT "$seconds" xvfb-run -a -s "-screen 0 1920x1080x24" \
  "$viewer_bin" --host "127.0.0.1:$port" --codec "$codec" --renderer "$renderer" \
  --width 1280 --height 720 --log-format json >"$viewer_log" 2>&1
set -e

status=0
python3 - "$host_log" "$viewer_log" "$codec" <<'PY' || status=$?
import json, sys

host_log, viewer_log, codec = sys.argv[1:4]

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
