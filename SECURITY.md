# Security Policy

## Security Overview

`Renderd` is a high-performance, peer-to-peer macOS host to Windows viewer display streaming system. Security and cryptographic integrity are primary design requirements. Renderd employs Noise Protocol Framework handshakes, AES-256-GCM authenticated payload encryption, and strictly validated control-plane Protobuf schemas.

We take security vulnerabilities seriously and appreciate the open-source community's help in disclosing issues responsibly.

---

## Supported Versions

Only the latest minor release and active pre-release branches receive security updates.

| Version | Supported | Security Maintenance |
| ------- | --------- | -------------------- |
| `0.3.x` | ✅ Yes    | Active development   |
| `0.2.x` | ✅ Yes    | Critical fixes only  |
| `0.1.x` | ❌ No     | Unsupported          |

---

## Who Can See Your Screen

From version 1.4 the host asks every new viewer for the 6-digit PIN it shows, and refuses a
viewer that is not paired. Versions up to 1.3 did this only when control, clipboard, files,
audio, a connection code or a rendezvous server was on; with the picture alone, anyone on the
same network could open it. Update the host, or set `require_pairing = true` under `[crypto]`.

---

## Remote Input

Remote mouse and keyboard control (`host.remote_input`, `renderd-host --remote-input`, or
**Allow control from the PC** in the desktop app) gives the viewer full control of the Mac:
it can click, type and run anything the signed-in user can.

- It is **off by default**. Nothing is replayed on the Mac unless it is turned on.
- It **always needs PIN pairing**, even with `require_pairing = false`. A viewer must pair with the 6-digit PIN the host
  shows, which expires after 60 seconds, before it gets a session. Repeated wrong PINs lock
  pairing out for a growing time.
- The host drops every `InputEvent` when the session did not enable input
  (`SessionConfig.input_enabled = false`).
- On macOS the host also needs the Accessibility permission, which the user grants by hand.
- On Linux the host replays input only through the desktop's Remote Desktop portal, whose
  dialog the user answers; it has no other way to post input.
- Renderd has no relay. Do not expose UDP port 4433 to the internet; use a VPN such as
  Tailscale between networks.

---

## Reporting a Vulnerability

**Please do NOT report security vulnerabilities through public GitHub issues.**

Instead, please report security issues using one of the following methods:

1. **GitHub Private Vulnerability Reporting (Preferred):**  
   Navigate to the [Security tab](https://github.com/Ad1th/renderd/security) of the repository and click **"Report a vulnerability"**.

2. **Security Email:**  
   Send an encrypted email detailing the vulnerability to `security@renderd.dev`.

### What to Include in Your Report

To help us investigate and resolve the issue quickly, please include:
- A description of the vulnerability and its potential impact.
- The specific crate or subsystem affected (e.g., `renderd-crypto`, `renderd-net`, `renderd-proto`).
- Step-by-step reproduction instructions or a minimal Proof of Concept (PoC).
- Any proposed remediation or patch, if available.
- Environment details (macOS host version, Windows viewer version, Rust compiler version).

---

## Response & Disclosure Process

1. **Acknowledgement:** We will acknowledge receipt of your vulnerability report within **48 hours**.
2. **Triage:** The Renderd maintainers and security team will assess the severity and impact within **7 days**.
3. **Remediation:** We will develop and test a fix. If necessary, we will coordinate a backport to supported release branches.
4. **Fix & Release:** A patch release will be published along with a Security Advisory (GHSA).
5. **Public Credit:** Reporter(s) will be credited in the release notes and security advisory, unless anonymity is requested.

We follow a **90-day coordinated disclosure policy**.

---

## Automated Security Audits

Renderd continuously validates dependency security through automated CI pipelines:
- **`cargo-deny`:** Audits dependency licenses, banned crates, and security advisories on every PR.
- **`cargo-audit`:** Scans `Cargo.lock` against the RustSec Advisory Database weekly.
- **Cryptographic Audit:** Formal audits are documented in [`docs/CRYPTO-AUDIT.md`](docs/CRYPTO-AUDIT.md).
