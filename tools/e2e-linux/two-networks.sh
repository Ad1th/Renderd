#!/usr/bin/env bash
# Two computers in two homes connect with a connection code, on one Linux machine.
#
#   host 192.168.1.20 -- router 203.0.113.10 -- "internet" -- router 203.0.113.20 -- viewer 192.168.178.30
#                                             STUN 203.0.113.1
#
# Each router hides its network behind one address and drops what nobody inside asked for, as home
# routers do. The run goes the way a person does it: the code alone is not enough, the reply code
# opens the way, the host asks for a PIN, the person takes a while to type it, and the viewer
# connects with the PIN. It must not need a second reply code.
#
# With --remembering-routers, a router remembers a packet that nobody asked for. It then gives its
# own computer another port towards that packet's sender, and the two sides miss each other.
#
# Usage: tools/e2e-linux/two-networks.sh [--bin-dir DIR] [--remembering-routers]
# Needs: root through sudo, iproute2, iptables, xvfb-run and python3.
set -euo pipefail

bin_dir="target/debug"
unasked="DROP"
while [ $# -gt 0 ]; do
  case "$1" in
    --bin-dir) bin_dir="$2"; shift 2 ;;
    --remembering-routers) unasked="ACCEPT"; shift ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done
bin_dir="$(cd "$bin_dir" && pwd)"
work="$(mktemp -d)"

# shellcheck disable=SC2317,SC2329 # called through the EXIT trap
cleanup() {
  exec 3>&- || true
  for ns in rd-host rd-viewer rd-net; do
    sudo ip netns pids "$ns" 2>/dev/null | xargs -r sudo kill 2>/dev/null || true
  done
  sleep 0.5
  for ns in rd-host rd-viewer rd-net rd-router-a rd-router-b; do
    sudo ip netns del "$ns" 2>/dev/null || true
    sudo rm -rf "/etc/netns/$ns"
  done
}
trap cleanup EXIT

in_ns() { local ns="$1"; shift; sudo ip netns exec "$ns" "$@"; }
# Runs a program inside a network as the person who started this script.
as_me() {
  local ns="$1"; shift
  sudo ip netns exec "$ns" sudo -u "$(id -un)" env "XDG_DATA_HOME=$work/$ns" "XDG_STATE_HOME=$work/$ns" \
    "DBUS_SESSION_BUS_ADDRESS=unix:path=$work/no-bus" "$@"
}
link() { # link NS-A NAME-A ADDRESS-A NS-B NAME-B ADDRESS-B
  sudo ip link add "$2" netns "$1" type veth peer name "$5" netns "$4"
  in_ns "$1" ip addr add "$3" dev "$2"; in_ns "$1" ip link set "$2" up
  in_ns "$4" ip addr add "$6" dev "$5"; in_ns "$4" ip link set "$5" up
}
router() { # router NS: hides "lan" behind "wan" and lets in only answers
  in_ns "$1" sysctl -qw net.ipv4.ip_forward=1
  in_ns "$1" iptables -t nat -A POSTROUTING -o wan -j MASQUERADE
  in_ns "$1" iptables -P INPUT "$unasked"
  # The real internet is longer than this one: a packet with a short life never gets here.
  in_ns "$1" iptables -t raw -A PREROUTING -i wan -m ttl --ttl-lt 32 -j DROP
  in_ns "$1" iptables -P FORWARD DROP
  in_ns "$1" iptables -A FORWARD -i lan -j ACCEPT
  in_ns "$1" iptables -A FORWARD -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT
}

for ns in rd-host rd-viewer rd-net rd-router-a rd-router-b; do
  sudo ip netns add "$ns"
  in_ns "$ns" ip link set lo up
  in_ns "$ns" sysctl -qw net.ipv6.conf.all.disable_ipv6=1
  sudo mkdir -p "/etc/netns/$ns"
  printf '127.0.0.1 localhost %s\n203.0.113.1 stun.l.google.com stun.cloudflare.com\n' "$(hostname)" |
    sudo tee "/etc/netns/$ns/hosts" >/dev/null
done
in_ns rd-net ip link add internet type bridge
in_ns rd-net ip addr add 203.0.113.1/24 dev internet
in_ns rd-net ip link set internet up
for side in "a 10 192.168.1 20 rd-host" "b 20 192.168.178 30 rd-viewer"; do
  read -r name public lan own computer <<<"$side"
  sudo ip link add wan netns "rd-router-$name" type veth peer name "to-$name" netns rd-net
  in_ns rd-net ip link set "to-$name" master internet up
  in_ns "rd-router-$name" ip addr add "203.0.113.$public/24" dev wan
  in_ns "rd-router-$name" ip link set wan up
  link "rd-router-$name" lan "$lan.1/24" "$computer" eth0 "$lan.$own/24"
  in_ns "$computer" ip route add default via "$lan.1"
  router "rd-router-$name"
done

# The smallest STUN server: it answers with the address a question came from.
cat >"$work/stun.py" <<'PY'
import socket, struct
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); s.bind(("203.0.113.1", 19302))
t = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); t.bind(("203.0.113.1", 3478))
import select
while True:
    for sock in select.select([s, t], [], [])[0]:
        data, (ip, port) = sock.recvfrom(2048)
        if len(data) < 20 or data[:2] != b"\0\1": continue
        cookie = 0x2112A442
        body = struct.pack("!HHBBHI", 0x20, 8, 0, 1, port ^ (cookie >> 16), struct.unpack("!I", socket.inet_aton(ip))[0] ^ cookie)
        sock.sendto(struct.pack("!HH", 0x0101, len(body)) + data[4:20] + body, (ip, port))
PY
in_ns rd-net python3 "$work/stun.py" &

fail() {
  echo "FAIL: $1"
  for log in "$work"/*.log; do echo "---- $(basename "$log") (tail) ----"; tail -n 40 "$log"; done
  exit 1
}
wait_for() { # wait_for SECONDS TEXT FILE
  for _ in $(seq 1 "$(($1 * 5))"); do grep -q "$2" "$3" 2>/dev/null && return 0; sleep 0.2; done
  return 1
}
find_code() { grep -oE "$1: RD[^ .]+" "$2" | tail -n 1 | sed 's/.*: //'; }
start_viewer() { # start_viewer LOG [MORE]
  local log="$1"; shift
  as_me rd-viewer xvfb-run -a -s "-screen 0 1280x720x24" "$bin_dir/renderd-viewer" --invite "$code" \
    --codec h264 --renderer soft --width 640 --height 360 "$@" >"$log" 2>&1 &
  wait_for 40 "Reply code for the host" "$log" || fail "the viewer showed no reply code"
}
stop_viewer() {
  sudo ip netns pids rd-viewer | xargs -r sudo kill 2>/dev/null || true
  sleep 1
}

mkfifo "$work/typed"
exec 3<>"$work/typed"
as_me rd-host "$bin_dir/renderd-host" --source test-pattern --mode mirror --invite \
  <"$work/typed" >"$work/host.log" 2>&1 &
wait_for 30 "Connection code" "$work/host.log" || fail "the host showed no connection code"
code="$(find_code "Connection code" "$work/host.log")"
echo "PASS  the host shows a connection code, ${#code} characters"

start_viewer "$work/viewer-1.log"
reply="$(find_code "Reply code for the host" "$work/viewer-1.log")"
if wait_for 10 "Reached the host" "$work/viewer-1.log"; then fail "the routers let a stranger in, so this proves nothing"; fi
echo "PASS  the code alone does not get through two routers"
echo "reply $reply" >&3
wait_for 30 "Reached the host" "$work/viewer-1.log" || fail "the reply code did not open the way"
echo "PASS  the reply code opens the way"
wait_for 10 "needs a PIN" "$work/viewer-1.log" || fail "the host did not ask for a PIN"
pin="$(grep -oE 'Pairing PIN: [0-9]{6}' "$work/host.log" | tail -n 1 | grep -oE '[0-9]{6}')"
stop_viewer
sleep 20 # a person reads the PIN over the phone

start_viewer "$work/viewer-2.log" --pin "$pin"
again="$(find_code "Reply code for the host" "$work/viewer-2.log")"
wait_for 25 "Reached the host" "$work/viewer-2.log" ||
  fail "with the PIN the viewer does not connect without another reply code (same code: $([ "$again" = "$reply" ] && echo yes || echo no))"
echo "PASS  the viewer connects with the PIN, without another reply code"
wait_for 20 "decoded first frame\|receive & decode throughput" "$work/viewer-2.log" || fail "no picture arrived"
echo "PASS  the picture arrives"
