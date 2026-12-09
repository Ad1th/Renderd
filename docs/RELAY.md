# Rendezvous and relay server

`renderd-relay` lets a Renderd host and viewer on different networks connect without a VPN.
It is two services in one program:

| Port | Service | What it does |
|---|---|---|
| 7300/udp | Rendezvous | Hosts register a short code. Viewers look up the code and get the host's addresses. |
| 7301/udp | Relay | Forwards packets between a host and a viewer when no direct path works. |

Most sessions go straight from the host to the viewer: the server only helps the two sides
find each other. The relay is the fallback for networks where hole punching fails (for
example, both sides behind strict or carrier-grade NAT).

There is no public server. You run your own.

## What you need

- A small Linux VPS (1 vCPU, 512 MB RAM is enough) with a public IPv4 address.
- UDP ports 7300 and 7301 open to the internet.
- Enough monthly transfer for relayed sessions. See [Bandwidth](#bandwidth).

## 1. Open the firewall

Open both UDP ports in the provider's firewall (security group) and on the server.

```bash
# ufw
sudo ufw allow 7300/udp
sudo ufw allow 7301/udp

# firewalld
sudo firewall-cmd --permanent --add-port=7300/udp --add-port=7301/udp
sudo firewall-cmd --reload
```

## 2. Install and run

Pick one: Docker or systemd. In both, set `--relay-public-addr` (or
`RENDERD_RELAY_PUBLIC_ADDR`) to the server's public IP and the relay port, for example
`203.0.113.7:7301`. The relay listens on `0.0.0.0`, so it cannot know its public address by
itself. Without this setting the server still works, but it offers no relay and logs a
warning.

### Docker

Build the image from the repository root:

```bash
git clone https://github.com/Ad1th/renderd.git
cd renderd
docker build -f crates/renderd-relay/Dockerfile -t renderd-relay .
```

Run it:

```bash
docker run -d --name renderd-relay --restart unless-stopped \
  --network host \
  -v renderd-relay-state:/var/lib/renderd-relay \
  renderd-relay --relay-public-addr 203.0.113.7:7301
```

Host networking is the simplest choice on Linux. Published ports
(`-p 7300:7300/udp -p 7301:7301/udp`) also work when Docker forwards with iptables (the
default), because the relay must see each side's real source address.

The image runs as a non-root user. The volume keeps the server certificate; keep it, or the
pin changes.

### systemd

Build the binary and install the unit:

```bash
cargo build --release -p renderd-relay
sudo install -m 0755 target/release/renderd-relay /usr/local/bin/
sudo install -m 0644 contrib/renderd-relay.service /etc/systemd/system/
sudo systemctl edit renderd-relay
```

In the editor, set the public address:

```ini
[Service]
Environment=RENDERD_RELAY_PUBLIC_ADDR=203.0.113.7:7301
```

Then start it:

```bash
sudo systemctl daemon-reload
sudo systemctl enable --now renderd-relay
```

The unit runs as a dynamic user with a read-only system, no capabilities and a
system call filter. It keeps its state in `/var/lib/renderd-relay`.

## 3. Copy the certificate pin

At start, the server logs the SHA-256 fingerprint ("pin") of its certificate:

```
Certificate SHA-256 pin: 3f1c…9a0e  (set network.rendezvous_pin_sha256 = "3f1c…9a0e" on hosts and viewers)
```

Read it with `docker logs renderd-relay` or `journalctl -u renderd-relay | grep pin`.

On first start the server makes a self-signed certificate and keeps it in its state
directory (`--state-dir`, default `./renderd-relay-state`; `/var/lib/renderd-relay` in
Docker and systemd). The key file is readable by its owner only. The pin stays the same as
long as that directory stays. If you delete it, the server makes a new certificate and you
must copy the new pin to every host and viewer.

To use your own certificate instead, give `--cert` and `--key` (PEM files). The pin is then
the fingerprint of that certificate.

## 4. Point the host and the viewer at the server

Set the server and the pin in the `[network]` section of the config file (`renderd.toml`) on
the host and on the viewer:

```toml
[network]
rendezvous = "203.0.113.7:7300"
rendezvous_pin_sha256 = "3f1c…9a0e"
```

You can also use environment variables: `RENDERD_RENDEZVOUS` for the server and
`RENDERD_NETWORK__RENDEZVOUS_PIN_SHA256` for the pin. With the pin set, the host and the
viewer talk only to your server. Without it they accept any certificate; the session is still
safe (see [Security](#security)), but another server could hand out wrong addresses.

Then follow [Connect over the internet](../README.md#connect-over-the-internet) in the README.

## Options

Every option can also be set with the environment variable in the second column.

| Flag | Variable | Default | Meaning |
|---|---|---|---|
| `--listen` | `RENDERD_RELAY_LISTEN` | `0.0.0.0:7300` | Rendezvous UDP address. |
| `--relay-listen` | `RENDERD_RELAY_RELAY_LISTEN` | `0.0.0.0:7301` | Relay UDP address. |
| `--relay-public-addr` | `RENDERD_RELAY_PUBLIC_ADDR` | none | Relay address told to hosts and viewers. Needed for the relay. |
| `--no-relay` | `RENDERD_RELAY_NO_RELAY` | off | Rendezvous only. Sessions that cannot go direct fail. |
| `--cert`, `--key` | `RENDERD_RELAY_CERT`, `RENDERD_RELAY_KEY` | none | PEM certificate chain and key. |
| `--state-dir` | `RENDERD_RELAY_STATE_DIR` | `./renderd-relay-state` | Where the generated certificate is kept. |
| `--max-sessions` | `RENDERD_RELAY_MAX_SESSIONS` | `64` | Relayed sessions at once. |
| `--max-pending` | `RENDERD_RELAY_MAX_PENDING` | `128` | Relay tokens handed out and not yet used. |
| `--session-bytes-per-sec` | `RENDERD_RELAY_SESSION_BYTES_PER_SEC` | `8000000` | Byte rate cap of one relayed session (8 MB/s, 64 Mbit/s). Extra packets are dropped. |
| `--idle-timeout-secs` | `RENDERD_RELAY_IDLE_TIMEOUT_SECS` | `30` | A relayed session with no traffic for this long ends. |
| `--max-datagram` | `RENDERD_RELAY_MAX_DATAGRAM` | `1500` | Largest packet the relay forwards. |
| `--binds-per-minute` | `RENDERD_RELAY_BINDS_PER_MINUTE` | `120` | Relay bind packets accepted per source IP per minute. |
| `--max-hosts` | `RENDERD_RELAY_MAX_HOSTS` | `10000` | Hosts registered at once. |
| `--log-level` | `RENDERD_RELAY_LOG_LEVEL` | `info` | Log filter, such as `debug`. |

A relay token that both sides do not use within 30 seconds expires.

## Bandwidth

The rendezvous service uses almost no bandwidth. The relay carries the **full video stream**
of each relayed session, in and out. A 20 Mbit/s stream for one hour is about 9 GB in and
9 GB out. Check the transfer allowance of your VPS plan, and lower `--max-sessions` or
`--session-bytes-per-sec` to fit it. When a session goes over its byte rate, the relay drops
packets and the host's adaptive bitrate lowers the stream quality.

To see which path a session took, read the viewer log: `direct-lan`, `direct-public` or
`relay`.

## Security

- **The server cannot read or take over a session.** The session is QUIC with TLS 1.3 from
  the host to the viewer. The relay only forwards the encrypted packets; it does not have
  the keys.
- **PIN pairing is always on with a rendezvous server.** A host that uses a rendezvous server
  requires PIN pairing, and pairing is bound to the session's encryption keys. A server in
  the middle cannot pass the pairing check.
- **The code is not a secret.** It only tells the server which host you want. The PIN is the
  secret.
- **The relay never answers.** It sends nothing back to a bind packet or to an unknown
  sender, so it cannot be used to amplify traffic. Only the first two addresses that bind a
  token are paired; a third address cannot join.
- **The server sees addresses.** It learns the public and LAN addresses of hosts and viewers
  that use it. Run it on a machine you trust.
- Rate limits per source IP protect both services from floods. Do not open the host's
  session port (4433/udp) to the internet; the rendezvous server makes that unnecessary.

## Troubleshooting

| Problem | Cause and fix |
|---|---|
| Log says "no relay is offered". | Set `--relay-public-addr` to the public IP and port 7301. |
| Host or viewer: certificate error. | The pin does not match. Copy the pin from the server log again. |
| The pin changed after a restart. | The state directory was lost. Keep the Docker volume or `/var/lib/renderd-relay`, or use `--cert` and `--key`. |
| Viewer: "the relay did not answer in time". | Port 7301/udp is blocked, or `--relay-public-addr` is wrong. |
| Sessions always use the relay. | Both sides are behind NATs that block hole punching. This is expected on some mobile and carrier-grade NAT networks. |
