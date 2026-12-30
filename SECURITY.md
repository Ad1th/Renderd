# Security Policy

## Security Overview

Renderd sends one computer's screen to another. The host is the computer that shares its screen,
and the viewer is the one that shows it. This is what the released version does:

- **Encryption.** Every session runs over QUIC with TLS 1.3. There is no unencrypted mode.
  ([`renderd-net`](crates/renderd-net/src/tls.rs))
- **Pairing.** The two computers check the 6-digit PIN with SPAKE2, a password-authenticated key
  exchange, and confirm the result in both directions with HMAC-SHA256. The PIN never crosses the
  network, and a recording of the exchange cannot be used to test guesses. The code uses the
  [`spake2`](https://crates.io/crates/spake2) crate with its Ed25519 group.
  ([`renderd-crypto`](crates/renderd-crypto/src/auth.rs))
- **After pairing.** Both computers keep a 32-byte secret. The host checks it on every connection
  and refuses a viewer that does not have it.
- **A fake host.** The viewer refuses a host that turns on control, clipboard, files or sound
  without pairing first, so one that skips the PIN cannot get what you type.
- **Interception.** The host makes a new self-signed certificate each time it starts, so the
  certificate alone proves nothing. The PIN and secret checks are tied to the TLS session instead,
  so the host refuses a connection that someone in the middle passes on. With
  `require_pairing = false` there is no such check.
- **Guessing the PIN.** A PIN expires after 60 seconds. After 5 failed attempts pairing locks for
  30 seconds, and each further failure doubles the wait, up to an hour.
- **Stored secrets.** They are in the macOS Keychain, Windows Credential Manager or the Linux
  Secret Service. A Linux computer without a Secret Service keeps them in a file that only its
  user can read.
- **Servers.** Renderd runs none. A connection code asks a public STUN server (Google or
  Cloudflare) for your public address. The [relay](docs/RELAY.md) is one you run yourself; it
  forwards encrypted packets and does not hold the keys.
- **Updates.** The desktop app installs an update only when the update manifest is signed with the
  project's key. ([`updater.rs`](crates/renderd-desktop/src/updater.rs))

---

## Supported Versions

Only the latest minor release receives security updates.

| Version         | Supported |
| --------------- | --------- |
| `1.4.x`         | ✅ Yes    |
| `1.3` and older | ❌ No     |

---

## Who Can See Your Screen

From version 1.4 the host asks every new viewer for the 6-digit PIN it shows, and refuses a
viewer that is not paired. Versions up to 1.3 did this only when control, clipboard, files,
audio, a connection code or a rendezvous server was on; with the picture alone, anyone on the
same network could open it. Update the host, or set `require_pairing = true` under `[crypto]`.

---

## Remote Input

Remote mouse and keyboard control (`host.remote_input`, `renderd-host --remote-input`, or
**Allow control from the PC** in the desktop app) gives the viewer full control of the host:
it can click, type and run anything the signed-in user can.

- It is **off by default**. Nothing is replayed on the host unless it is turned on.
- It **always needs PIN pairing**, even with `require_pairing = false`. A viewer must pair with the 6-digit PIN the host
  shows, which expires after 60 seconds, before it gets a session. Repeated wrong PINs lock
  pairing out for a growing time.
- The host drops every `InputEvent` when the session did not enable input
  (`SessionConfig.input_enabled = false`).
- On macOS the host also needs the Accessibility permission, which the user grants by hand.
- On Linux the host replays input only through the desktop's Remote Desktop portal, whose
  dialog the user answers; it has no other way to post input.
- Do not open UDP port 4433 to the internet. To connect across networks, use a connection code,
  your own [relay](docs/RELAY.md) or a VPN such as Tailscale.

---

## Reporting a Vulnerability

**Please do NOT report security vulnerabilities through public GitHub issues.**

Instead, [open a private report](https://github.com/Ad1th/Renderd/security/advisories/new) on
GitHub. Only you and the maintainers can read it.

### What to Include in Your Report

To help us investigate and resolve the issue quickly, please include:
- A description of the vulnerability and its potential impact.
- The specific crate or subsystem affected (e.g., `renderd-crypto`, `renderd-net`, `renderd-proto`).
- Step-by-step reproduction instructions or a minimal Proof of Concept (PoC).
- Any proposed remediation or patch, if available.
- The Renderd version and the operating system on both computers.

---

## Response & Disclosure Process

1. **Acknowledgement:** We will acknowledge receipt of your vulnerability report within **48 hours**.
2. **Triage:** We will assess the severity and impact within **7 days**.
3. **Remediation:** We will develop and test a fix.
4. **Fix & Release:** A patch release will be published along with a Security Advisory (GHSA).
5. **Public Credit:** Reporter(s) will be credited in the release notes and security advisory, unless anonymity is requested.

We follow a **90-day coordinated disclosure policy**.

---

## Audits and Dependency Checks

No independent security audit of Renderd has been published. The `spake2` crate's
[own page](https://docs.rs/spake2/0.4.0/spake2/) says that it has never had one either, and that it
is probably not constant-time. [`docs/CRYPTO-AUDIT.md`](docs/CRYPTO-AUDIT.md) is a design review
from before pairing was built, not an audit of the code that ships.

`cargo-deny` checks every pull request for known vulnerabilities, licenses and banned crates, and
checks `main` again every week.
