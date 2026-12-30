//! Connection codes: reachable from another network with no server.
//!
//! The host asks free public STUN servers which public address its session
//! port has, and prints a connection code with that address, its LAN and
//! cable addresses and its IPv6 addresses. A viewer dials every address in
//! the code. When both computers are behind NAT the viewer prints a reply
//! code; once it is pasted here (one line on standard input), the host
//! punches towards the viewer, so both NATs let the session through.
//!
//! The host asks the STUN servers again every so often. That keeps the
//! NAT's mapping of the session port open, and prints a new code if the
//! public address changed.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use renderd_net::QuicServer;
use renderd_rendezvous::invite::candidates;
use renderd_rendezvous::{Invite, InviteKind};
use tokio::sync::mpsc;

/// Time the STUN servers get to answer.
const STUN_WAIT: Duration = Duration::from_secs(2);

/// How often the public address is asked for again. NATs drop an idle UDP
/// mapping after 30 seconds or more, so this stays under that.
const REFRESH_EVERY: Duration = Duration::from_secs(25);

/// How long the host keeps punching towards a viewer after its reply code. The viewer starts
/// again with the PIN, which is good for a minute, and dials only once it hears the host. So this
/// leaves time for a PIN that ran out or was mistyped.
const PUNCH_FOR: Duration = Duration::from_secs(300);

/// Gap between two rounds of punches towards a viewer.
const PUNCH_EVERY: Duration = Duration::from_secs(2);

/// Most reply codes acted on at once; one more takes the place of the oldest.
const MAX_PUNCHING: usize = 4;

/// Prefix the desktop app writes before a reply code on standard input.
pub const REPLY_PREFIX: &str = "reply ";

/// Reads one line of standard input as a reply code: `reply <code>` from the
/// desktop app, or the code alone when a person pastes it into a terminal.
#[must_use]
pub fn parse_reply(line: &str) -> Option<Invite> {
    let line = line.trim();
    let text = line.strip_prefix(REPLY_PREFIX.trim_end()).unwrap_or(line);
    match Invite::parse(text) {
        Ok(invite) if invite.kind == InviteKind::Viewer => Some(invite),
        Ok(_) => {
            tracing::warn!("That is a host's connection code; paste the viewer's reply code here");
            None
        }
        Err(e) => {
            if !line.is_empty() {
                tracing::warn!("Not a reply code: {e}");
            }
            None
        }
    }
}

/// Keeps the connection code current and punches towards each viewer whose
/// reply code arrives on `replies`. Runs until `replies` closes and the
/// server goes away.
pub async fn run(server: Arc<QuicServer>, port: u16, mut replies: mpsc::Receiver<Invite>) {
    let ipv6 = server.local_addr().is_ok_and(|addr| addr.is_ipv6());
    let mut shown: Option<Invite> = None;
    let mut punching: VecDeque<tokio::task::AbortHandle> = VecDeque::new();
    let mut replies_open = true;
    loop {
        let servers = renderd_net::public_servers(ipv6).await;
        let public = server.public_addrs(&servers, STUN_WAIT).await;
        if public.is_empty() {
            tracing::warn!(
                "No public STUN server answered; the connection code has only this computer's own addresses"
            );
        }
        let invite = Invite::new(InviteKind::Host, candidates(port, &public));
        if shown.as_ref() != Some(&invite) {
            tracing::info!(
                code = %invite,
                "Connection code: {invite}. On the other computer, paste it into Renderd, or run:  renderd-viewer --invite {invite}"
            );
            shown = Some(invite);
        }

        let refresh = tokio::time::sleep(REFRESH_EVERY);
        tokio::pin!(refresh);
        loop {
            tokio::select! {
                () = &mut refresh => break,
                reply = replies.recv(), if replies_open => {
                    let Some(reply) = reply else {
                        replies_open = false;
                        continue;
                    };
                    tracing::info!(addrs = ?reply.addrs, "Reply code received; opening the way to the viewer");
                    if punching.len() == MAX_PUNCHING {
                        if let Some(oldest) = punching.pop_front() {
                            oldest.abort();
                        }
                    }
                    let server = Arc::clone(&server);
                    let task = tokio::spawn(tokio::time::timeout(PUNCH_FOR, async move {
                        loop {
                            server.punch(&reply.addrs).await;
                            tokio::time::sleep(PUNCH_EVERY).await;
                        }
                    }));
                    punching.push_back(task.abort_handle());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply() -> Invite {
        Invite::new(InviteKind::Viewer, ["198.51.100.4:50000".parse().unwrap()])
    }

    #[test]
    fn a_reply_line_from_the_app_or_a_person_is_read() {
        let code = reply().to_string();
        assert_eq!(parse_reply(&format!("reply {code}\n")), Some(reply()));
        assert_eq!(parse_reply(&format!("  {code}  ")), Some(reply()));
    }

    #[test]
    fn other_lines_are_ignored() {
        assert_eq!(parse_reply(""), None);
        assert_eq!(parse_reply("hello"), None);
        let host = Invite::new(InviteKind::Host, ["198.51.100.4:4433".parse().unwrap()]);
        assert_eq!(parse_reply(&host.to_string()), None);
    }
}
