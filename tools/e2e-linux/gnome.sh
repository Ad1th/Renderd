#!/usr/bin/env bash
# End-to-end check on a real GNOME desktop, with no screen and no GPU. GNOME
# Shell runs headless, the host asks it for a virtual monitor, this script
# presses Share in GNOME's own dialog, and the viewer has to show what is on
# that monitor.
#
# The run passes when
#   1. GNOME gets a second monitor,
#   2. the viewer shows colours that are painted on that monitor only,
#   3. the monitor goes away after the viewer does, and
#   4. the next visit gets it back without another question.
#
# Usage: tools/e2e-linux/gnome.sh [--bin-dir DIR] [--out DIR]
#
# --out keeps the logs, and pictures of the desktop and of the viewer.
#
# Needs (Debian and Ubuntu packages): gnome-shell xdg-desktop-portal-gnome
# pipewire wireplumber xvfb imagemagick at-spi2-core gir1.2-atspi-2.0
# python3-gi
set -euo pipefail

bin_dir="target/debug"
out=""
port="${RENDERD_E2E_PORT:-47533}"

while [ $# -gt 0 ]; do
  case "$1" in
    --bin-dir) bin_dir="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    -h|--help) sed -n '2,19p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

for bin in "$bin_dir/renderd-host" "$bin_dir/renderd-viewer"; do
  [ -x "$bin" ] || { echo "missing binary: $bin (build it first)" >&2; exit 2; }
done
for tool in gnome-shell pipewire wireplumber Xvfb import dbus-run-session; do
  command -v "$tool" >/dev/null || { echo "$tool not found, see --help" >&2; exit 2; }
done

# Start again on a session bus and in a home directory of its own, so the run
# neither needs nor touches the desktop of whoever starts it. The bus starts
# the portals when they are first asked for, and hands them these variables.
# What they print goes to a log, and what this script prints to descriptor 3.
if [ -z "${RENDERD_E2E_HOME:-}" ]; then
  home="$(mktemp -d)"
  mkdir -m 700 "$home/run"
  out="${out:-$home/out}"
  mkdir -p "$out"
  status=0
  env -u DISPLAY RENDERD_E2E_HOME="$home" HOME="$home" XDG_RUNTIME_DIR="$home/run" \
    XDG_CONFIG_HOME="$home/config" XDG_CACHE_HOME="$home/cache" \
    XDG_DATA_HOME="$home/data" XDG_STATE_HOME="$home/state" \
    XDG_CURRENT_DESKTOP=GNOME XDG_SESSION_TYPE=wayland WAYLAND_DISPLAY=renderd-e2e \
    GSETTINGS_BACKEND=keyfile \
    dbus-run-session -- "$0" --bin-dir "$bin_dir" --out "$(cd "$out" && pwd)" \
    3>&1 >"$home/services.log" 2>&1 || status=$?
  [ "$status" -eq 0 ] || tail -n 30 "$home/services.log" | cut -c1-400
  # The document portal leaves a mount in there.
  fusermount3 -u "$home/run/doc" 2>/dev/null || true
  rm -rf "$home" || true
  exit "$status"
fi

exec >&3 2>&3
work="$RENDERD_E2E_HOME"
display=""
# shellcheck disable=SC2317,SC2329 # called through the EXIT trap
cleanup() {
  jobs -p | xargs -r kill 2>/dev/null || true
}
trap cleanup EXIT

# Runs JavaScript in GNOME Shell, which --unsafe-mode allows, and prints the
# result.
shell_eval() {
  gdbus call --session --timeout 5 --dest org.gnome.Shell --object-path /org/gnome/Shell \
    --method org.gnome.Shell.Eval "$1" 2>/dev/null | sed -n "s/^(true, '\(.*\)')$/\1/p"
}

shell_says() {
  [ "$(shell_eval "$1")" = "$2" ]
}

monitors_are() {
  shell_says "Main.layoutManager.monitors.length" "$1"
}

# Tries a command for up to $1 seconds.
wait_for() {
  local end=$((SECONDS + $1))
  shift
  until "$@"; do
    [ "$SECONDS" -lt "$end" ] || return 1
    sleep 0.2
  done
}

pictures() {
  DISPLAY="$display" import -window root "$out/$1-viewer.png" 2>/dev/null || true
  gdbus call --session --timeout 5 --dest org.gnome.Shell.Screenshot \
    --object-path /org/gnome/Shell/Screenshot \
    --method org.gnome.Shell.Screenshot.Screenshot false false "$out/$1-desktop.png" >/dev/null 2>&1 || true
}

fail() {
  echo "FAIL: $*"
  pictures failed
  tail -n 30 "$out"/*.log | cut -c1-400
  exit 1
}

start_viewer() {
  env -u WAYLAND_DISPLAY DISPLAY="$display" XDG_SESSION_TYPE=x11 XDG_DATA_HOME="$work/viewer-data" \
    "$bin_dir/renderd-viewer" --host "127.0.0.1:$port" --codec h264 --renderer soft \
    --width 1280 --height 720 --log-format json "$@" >>"$out/viewer.log" 2>&1 &
  viewer_pid=$!
}

stop_viewer() {
  kill "$viewer_pid"
  wait "$viewer_pid" 2>/dev/null || true
}

# Presses Share the way a screen reader would. GNOME takes no other answer
# from a script.
press_share() {
  /usr/bin/python3 -W ignore - <<'PY'
import sys
import gi

gi.require_version("Atspi", "2.0")
from gi.repository import Atspi


def nodes(node):
    yield node
    for i in range(node.get_child_count()):
        child = node.get_child_at_index(i)
        if child is not None:
            yield from nodes(child)


for node in nodes(Atspi.get_desktop(0)):
    name = (node.get_name() or "").replace("_", "")
    if name == "Share" and "button" in node.get_role_name():
        sys.exit(0 if node.get_action_iface().do_action(0) else 1)
sys.exit(1)
PY
}

# Paints the second monitor, and only that one.
paint() {
  shell_eval "let m = Main.layoutManager.monitors[1];
    global.renderdE2e?.destroy();
    global.renderdE2e = new imports.gi.St.Widget({
      style: 'background-color: rgb($1, $2, $3);',
      x: m.x, y: m.y, width: m.width, height: m.height });
    Main.uiGroup.add_child(global.renderdE2e); 1" >/dev/null
}

# Whether the middle of the viewer has this colour, give or take what video
# compression changes.
viewer_shows() {
  local r g b
  read -r r g b < <(DISPLAY="$display" import -window root -crop 1x1+960+540 -depth 8 rgb:- | od -An -tu1)
  [ $(((r - $1) ** 2 + (g - $2) ** 2 + (b - $3) ** 2)) -lt 500 ]
}

check_colour() {
  paint "$@"
  wait_for 15 viewer_shows "$@" || fail "the second monitor is rgb($*), and the viewer does not show it"
}

echo "Starting GNOME Shell"
pipewire >"$out/pipewire.log" 2>&1 &
wireplumber >"$out/wireplumber.log" 2>&1 &
gnome-shell --headless --wayland --no-x11 --unsafe-mode --wayland-display "$WAYLAND_DISPLAY" \
  --virtual-monitor 1920x1080 >"$out/gnome-shell.log" 2>&1 &
wait_for 60 shell_says "Main.layoutManager._startingUp" false || fail "GNOME Shell did not start"
shell_eval "Main.overview.hide(); 1" >/dev/null
monitors_are 1 || fail "GNOME should start with one monitor"

Xvfb -displayfd 3 -screen 0 1920x1080x24 3>"$work/display" >"$out/xvfb.log" 2>&1 &
wait_for 20 test -s "$work/display" || fail "Xvfb did not start"
display=":$(cat "$work/display")"

echo "Pairing"
XDG_DATA_HOME="$work/host-data" "$bin_dir/renderd-host" --mode extend --port "$port" --log-format json \
  >"$out/host.log" 2>&1 &
start_viewer
wait_for 60 grep -q "needs a PIN" "$out/viewer.log" || fail "the host did not ask a new viewer for a PIN"
stop_viewer
pin="$(grep -oE 'Pairing PIN: [0-9]{6}' "$out/host.log" | tail -n 1 | grep -oE '[0-9]{6}')"
start_viewer --pin "$pin"

echo "Pressing Share in GNOME's dialog"
wait_for 60 press_share || fail "GNOME did not show its Share Screen dialog"
wait_for 20 monitors_are 2 || fail "GNOME did not get a second monitor"

echo "Looking for the second monitor's colours in the viewer"
check_colour 208 32 32
check_colour 32 160 64
pictures first

echo "Closing the viewer"
stop_viewer
wait_for 30 monitors_are 1 || fail "the second monitor stayed after the viewer left"

echo "Connecting again, which must not need another answer"
start_viewer
wait_for 30 monitors_are 2 || fail "the second visit got no monitor"
check_colour 32 64 208
pictures second

echo "PASS: GNOME shared an extra monitor, and the viewer showed it both times"
