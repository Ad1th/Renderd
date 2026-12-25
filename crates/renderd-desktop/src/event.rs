//! What a log line means for the session.
//!
//! The daemons already log every step of a session. This module picks out the
//! handful of lines that change what the window should show.

use serde::{Deserialize, Serialize};

use crate::logline::LogLine;

/// The picture the two sides agreed on.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StreamInfo {
    /// Codec name, `hevc` or `h264`.
    pub codec: String,
    /// Picture width in pixels.
    pub width: u32,
    /// Picture height in pixels.
    pub height: u32,
    /// Frames per second the session asked for.
    pub fps: f64,
}

/// Live numbers from a running session.
///
/// Each log line carries only some of these, so every value is optional and a
/// later sample fills in what an earlier one left out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Metrics {
    /// Frames sent (host) or shown (viewer) per second.
    pub fps: Option<f64>,
    /// Video bitrate on the wire, in kbit/s.
    pub bitrate_kbps: Option<f64>,
    /// Round trip time to the other side, in milliseconds.
    pub rtt_ms: Option<f64>,
    /// Video waiting to be sent on the host, in kilobytes.
    pub send_queue_kb: Option<f64>,
    /// Time to decode one frame on the viewer, in milliseconds.
    pub decode_ms: Option<f64>,
    /// Frames the viewer gave up on since it connected.
    pub lost_frames: Option<f64>,
}

impl Metrics {
    /// Overlays `newer` on this sample, keeping old values it does not carry.
    #[must_use]
    pub fn merged(self, newer: Self) -> Self {
        Self {
            fps: newer.fps.or(self.fps),
            bitrate_kbps: newer.bitrate_kbps.or(self.bitrate_kbps),
            rtt_ms: newer.rtt_ms.or(self.rtt_ms),
            send_queue_kb: newer.send_queue_kb.or(self.send_queue_kb),
            decode_ms: newer.decode_ms.or(self.decode_ms),
            lost_frames: newer.lost_frames.or(self.lost_frames),
        }
    }
}

/// A display of this computer that the host can share.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Display {
    /// What the host calls it.
    pub id: u32,
    /// Name for the menu.
    pub name: String,
    /// Desktop width.
    pub width: u32,
    /// Desktop height.
    pub height: u32,
    /// Whether it is the one being shared.
    pub current: bool,
}

/// Something that happened in the child process that the window should react to.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// The host is listening for a viewer on this socket address.
    Listening {
        /// Address the QUIC server bound to.
        addr: String,
    },
    /// The address to type on the viewer machine.
    Address(String),
    /// The viewer is looking for a host on the network.
    Searching,
    /// The viewer is dialling a host.
    Connecting {
        /// Address being dialled.
        addr: String,
    },
    /// The other side connected.
    PeerConnected {
        /// Address of the other side.
        peer: String,
    },
    /// Both sides agreed on a picture format.
    Configured(StreamInfo),
    /// Video is flowing.
    Streaming,
    /// Fresh numbers from the running stream.
    Metrics(Metrics),
    /// The stream changed size to fit the link.
    Resized {
        /// New picture width.
        width: u32,
        /// New picture height.
        height: u32,
    },
    /// The displays the host can share, with the one it is sharing.
    Displays(Vec<Display>),
    /// The other side went away.
    PeerLost,
    /// A connection attempt failed and will be retried.
    ConnectFailed(String),
    /// Screen capture could not start.
    CaptureFailed(String),
    /// Host: the connection code to give a viewer on another network.
    /// Viewer: the reply code to give the host.
    Code(String),
    /// Extend mode could not add a display, so the host mirrors instead.
    ExtendFellBack(String),
    /// The host made a pairing PIN for a new viewer to type.
    PairingPin(String),
    /// The host let a viewer in, by its PIN or an earlier pairing.
    Authenticated,
    /// The host would not pair with the viewer: no PIN, or a wrong one.
    PairingFailed(String),
    /// The child was asked to stop and is shutting down.
    Stopping,
}

impl StreamInfo {
    /// Reads the stream description off a handshake line.
    fn from_line(line: &LogLine) -> Option<Self> {
        Some(Self {
            codec: line.text("codec")?.to_string(),
            width: line.integer("width")?,
            height: line.integer("height")?,
            fps: line.number("fps")?,
        })
    }
}

/// Text after `prefix` in a message that was built with `format!`.
fn after<'a>(message: &'a str, prefix: &str) -> Option<&'a str> {
    message.strip_prefix(prefix).map(str::trim)
}

/// Start of the host's message when it makes a pairing PIN.
///
/// The host writes `Pairing PIN: 123456. On the viewer, run: ...`, so the
/// PIN is the six digits right after this prefix.
const PIN_PREFIX: &str = "Pairing PIN:";

/// Reads the PIN out of the host's pairing line.
///
/// A `pin` field wins over the message text, so the host can move to a
/// structured field without breaking the app.
fn pairing_pin(line: &LogLine) -> Option<String> {
    let rest = after(&line.message, PIN_PREFIX)?;
    let pin = line.text("pin").unwrap_or(rest);
    let digits: String = pin.chars().take_while(char::is_ascii_digit).collect();
    (digits.len() == crate::pin::PIN_LENGTH).then_some(digits)
}

/// Interprets a line written by `renderd-host`.
#[must_use]
pub fn host_event(line: &LogLine) -> Option<Event> {
    let message = line.message.as_str();
    match message {
        "QUIC server endpoint listening for incoming viewer connections" => {
            return Some(Event::Listening {
                addr: line.text("listen_addr")?.to_string(),
            });
        }
        "HostSession state transition to CONNECTED" => {
            return Some(Event::PeerConnected {
                peer: line.text("remote_addr")?.to_string(),
            });
        }
        // The session is marked STREAMING before capture has started, and
        // capture can still fail. Video only flows once this line appears.
        "ScreenCaptureKit capture and VideoToolbox encoder active" => {
            return Some(Event::Streaming);
        }
        "HostSession state transition to IDLE" => return Some(Event::PeerLost),
        "Viewer authenticated" => return Some(Event::Authenticated),
        "Resizing the stream to fit the link" | "Sharing display" => {
            return Some(Event::Resized {
                width: line.integer("width")?,
                height: line.integer("height")?,
            });
        }
        "Displays that can be shared" => {
            return serde_json::from_str(line.text("displays")?)
                .ok()
                .map(Event::Displays);
        }
        "HOST METRICS: transmit throughput" => {
            return Some(Event::Metrics(Metrics {
                fps: line.number("fps"),
                bitrate_kbps: line.number("bitrate_kbps"),
                rtt_ms: line.number("rtt_ms"),
                send_queue_kb: line.number("send_queue_kb"),
                ..Metrics::default()
            }));
        }
        _ => {}
    }

    if let Some(addr) = after(message, "Connect the viewer with:  renderd-viewer --host") {
        return Some(Event::Address(addr.to_string()));
    }
    if message.starts_with("SessionConfig sent") {
        return StreamInfo::from_line(line).map(Event::Configured);
    }
    if message.starts_with("Connection code:") {
        return line.text("code").map(|code| Event::Code(code.to_string()));
    }
    // The macOS and the Windows host word this differently.
    if message.starts_with("Could not create a virtual display")
        || message.starts_with("Extend needs a virtual monitor")
    {
        let detail = line.text("error").unwrap_or(message);
        return Some(Event::ExtendFellBack(detail.to_string()));
    }
    if let Some(detail) = after(message, "Capture pipeline start failed:") {
        return Some(Event::CaptureFailed(detail.to_string()));
    }
    if message.starts_with("Received shutdown signal") {
        return Some(Event::Stopping);
    }
    if let Some(pin) = pairing_pin(line) {
        return Some(Event::PairingPin(pin));
    }
    None
}

/// Interprets a line written by `renderd-viewer`.
#[must_use]
pub fn viewer_event(line: &LogLine) -> Option<Event> {
    let message = line.message.as_str();
    if message.starts_with("Reply code for the host:") {
        return line.text("reply").map(|code| Event::Code(code.to_string()));
    }
    match message {
        "Connecting to discovered host..." => {
            return Some(Event::Connecting {
                addr: line.text("host_addr")?.to_string(),
            });
        }
        "QUIC connection established with host" => {
            return Some(Event::PeerConnected {
                peer: line.text("peer")?.to_string(),
            });
        }
        "Stream 0 handshake completed with host" => {
            return StreamInfo::from_line(line).map(Event::Configured);
        }
        "DatagramReceiver: first decoded frame pushed into FrameQueue" => {
            return Some(Event::Streaming);
        }
        "VIEWER METRICS: presentation" => {
            return Some(Event::Metrics(Metrics {
                fps: line.number("present_fps"),
                decode_ms: line.number("decode_ms"),
                ..Metrics::default()
            }));
        }
        "VIEWER METRICS: network receive & decode throughput" => {
            return Some(Event::Metrics(Metrics {
                bitrate_kbps: line.number("recv_bitrate_kbps"),
                lost_frames: line.number("lost_total"),
                ..Metrics::default()
            }));
        }
        "Network connection lost; attempting reconnect to cached IP"
        | "Cached IP failed; initiating mDNS re-discovery" => return Some(Event::PeerLost),
        "Close requested by user; shutting down viewer app" => return Some(Event::Stopping),
        _ => {}
    }

    if message.starts_with("mDNS browser started") {
        return Some(Event::Searching);
    }
    if message.starts_with("Host stream ended") {
        return Some(Event::PeerLost);
    }
    if message.starts_with("QUIC connection to ") {
        return Some(Event::ConnectFailed(message.to_string()));
    }
    if crate::problem::is_pairing_failure(message) {
        return Some(Event::PairingFailed(message.to_string()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOST_LOG: &str = include_str!("../fixtures/host.jsonl");
    const VIEWER_LOG: &str = include_str!("../fixtures/viewer.jsonl");

    fn events(log: &str, interpret: fn(&LogLine) -> Option<Event>) -> Vec<Event> {
        log.lines()
            .filter_map(|line| interpret(&LogLine::parse(line)))
            .collect()
    }

    #[test]
    fn host_session_starts_by_listening() {
        let events = events(HOST_LOG, host_event);
        assert_eq!(
            events.first(),
            Some(&Event::Listening {
                addr: "0.0.0.0:44999".to_string()
            })
        );
    }

    #[test]
    fn codes_are_read_from_both_sides() {
        let host = LogLine::parse(
            r#"{"level":"INFO","fields":{"message":"Connection code: RD-1. On the other computer...","code":"RD-1"}}"#,
        );
        assert_eq!(host_event(&host), Some(Event::Code("RD-1".to_string())));
        let viewer = LogLine::parse(
            r#"{"level":"INFO","fields":{"message":"Reply code for the host: RD-2. If...","reply":"RD-2"}}"#,
        );
        assert_eq!(viewer_event(&viewer), Some(Event::Code("RD-2".to_string())));
    }

    #[test]
    fn the_displays_are_read_from_the_host() {
        let line = LogLine::parse(
            r#"{"level":"INFO","fields":{"message":"Displays that can be shared","displays":"[{\"id\":3,\"name\":\"Main display\",\"width\":1512,\"height\":982,\"current\":true}]"}}"#,
        );
        assert_eq!(
            host_event(&line),
            Some(Event::Displays(vec![Display {
                id: 3,
                name: "Main display".to_string(),
                width: 1512,
                height: 982,
                current: true,
            }]))
        );
    }

    #[test]
    fn another_display_brings_its_own_size() {
        let line = LogLine::parse(
            r#"{"level":"INFO","fields":{"message":"Sharing display","display_id":3,"width":1080,"height":1920}}"#,
        );
        assert_eq!(
            host_event(&line),
            Some(Event::Resized {
                width: 1080,
                height: 1920
            })
        );
    }

    #[test]
    fn a_missing_extra_display_is_reported_on_macos_and_windows() {
        let mac = LogLine::parse(
            r#"{"level":"WARN","fields":{"message":"Could not create a virtual display; mirroring the main display instead","error":"timed out"}}"#,
        );
        assert_eq!(
            host_event(&mac),
            Some(Event::ExtendFellBack("timed out".to_string()))
        );
        let windows = LogLine::parse(
            r#"{"level":"WARN","fields":{"message":"Extend needs a virtual monitor, and the driver is missing. Mirroring the main display instead."}}"#,
        );
        assert!(matches!(
            host_event(&windows),
            Some(Event::ExtendFellBack(_))
        ));
    }

    #[test]
    fn host_reports_the_address_to_share() {
        let events = events(HOST_LOG, host_event);
        assert!(events.contains(&Event::Address("192.168.1.20:44999".to_string())));
    }

    #[test]
    fn host_session_connects_then_streams_then_goes_idle() {
        let events = events(HOST_LOG, host_event);
        let position = |wanted: fn(&Event) -> bool| events.iter().position(wanted).unwrap();
        let connected = position(|e| matches!(e, Event::PeerConnected { .. }));
        let streaming = position(|e| matches!(e, Event::Streaming));
        let metrics = position(|e| matches!(e, Event::Metrics(_)));
        let lost = position(|e| matches!(e, Event::PeerLost));
        assert!(connected < streaming);
        assert!(streaming < metrics);
        assert!(metrics < lost);
    }

    #[test]
    fn host_reports_the_negotiated_stream() {
        let events = events(HOST_LOG, host_event);
        let info = events
            .iter()
            .find_map(|e| match e {
                Event::Configured(info) => Some(info.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(info.codec, "hevc");
        assert_eq!((info.width, info.height), (640, 360));
        assert!((info.fps - 60.0).abs() < f64::EPSILON);
    }

    #[test]
    fn host_metrics_carry_fps_and_bitrate() {
        let events = events(HOST_LOG, host_event);
        let sample = events
            .iter()
            .find_map(|e| match e {
                Event::Metrics(m) => Some(*m),
                _ => None,
            })
            .unwrap();
        assert!(sample.fps.unwrap() > 1.0);
        assert!(sample.bitrate_kbps.unwrap() > 1.0);
        assert!(sample.rtt_ms.is_some());
        assert!(sample.decode_ms.is_none());
    }

    #[test]
    fn host_shutdown_is_reported() {
        let events = events(HOST_LOG, host_event);
        assert!(events.contains(&Event::Stopping));
    }

    #[test]
    fn viewer_session_dials_connects_and_streams() {
        let events = events(VIEWER_LOG, viewer_event);
        let position = |wanted: fn(&Event) -> bool| events.iter().position(wanted).unwrap();
        let dialling = position(|e| matches!(e, Event::Connecting { .. }));
        let connected = position(|e| matches!(e, Event::PeerConnected { .. }));
        let configured = position(|e| matches!(e, Event::Configured(_)));
        let streaming = position(|e| matches!(e, Event::Streaming));
        assert!(dialling < connected);
        assert!(connected < configured);
        assert!(configured < streaming);
    }

    #[test]
    fn viewer_metrics_cover_both_kinds_of_sample() {
        let merged = events(VIEWER_LOG, viewer_event)
            .into_iter()
            .filter_map(|e| match e {
                Event::Metrics(m) => Some(m),
                _ => None,
            })
            .fold(Metrics::default(), Metrics::merged);
        assert!(merged.fps.is_some());
        assert!(merged.bitrate_kbps.is_some());
        assert!(merged.decode_ms.is_some());
        assert!(merged.lost_frames.is_some());
        assert!(merged.rtt_ms.is_none());
    }

    #[test]
    fn merging_keeps_values_the_new_sample_lacks() {
        let old = Metrics {
            fps: Some(60.0),
            rtt_ms: Some(2.0),
            ..Metrics::default()
        };
        let new = Metrics {
            fps: Some(30.0),
            ..Metrics::default()
        };
        let merged = old.merged(new);
        assert_eq!(merged.fps, Some(30.0));
        assert_eq!(merged.rtt_ms, Some(2.0));
    }

    #[test]
    fn viewer_reconnect_lines_mean_the_host_was_lost() {
        for message in [
            "Network connection lost; attempting reconnect to cached IP",
            "Cached IP failed; initiating mDNS re-discovery",
            "Host stream ended, clearing stale frames",
        ] {
            let line = LogLine::plain(message);
            assert_eq!(viewer_event(&line), Some(Event::PeerLost), "{message}");
        }
    }

    #[test]
    fn viewer_failed_dial_keeps_the_reason() {
        let line = LogLine::plain("QUIC connection to 10.0.0.9:4433 failed: timed out");
        match viewer_event(&line) {
            Some(Event::ConnectFailed(detail)) => assert!(detail.contains("timed out")),
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn viewer_pairing_failure_is_reported() {
        let line = LogLine::parse(
            r#"{"level":"WARN","fields":{"message":"Stream 0 negotiation failed: Network error: pairing failed: the PIN is wrong or has expired"},"target":"renderd_viewer::app"}"#,
        );
        match viewer_event(&line) {
            Some(Event::PairingFailed(detail)) => assert!(detail.contains("wrong or has expired")),
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn other_negotiation_failures_are_not_pairing_failures() {
        let line = LogLine::plain("Stream 0 negotiation failed: Network error: stream closed");
        assert_eq!(viewer_event(&line), None);
    }

    #[test]
    fn host_capture_failure_keeps_the_reason() {
        let line = LogLine::plain("Capture pipeline start failed: permission denied");
        assert_eq!(
            host_event(&line),
            Some(Event::CaptureFailed("permission denied".to_string()))
        );
    }

    const PIN_LINE: &str = r#"{"timestamp":"2026-12-08T10:10:10.1Z","level":"WARN","fields":{"message":"Pairing PIN: 042917. On the viewer, run: renderd-viewer --pin 042917 (valid 60 s)"},"target":"renderd_host::app"}"#;

    #[test]
    fn host_pairing_pin_is_read_from_the_log() {
        let line = LogLine::parse(PIN_LINE);
        assert_eq!(
            host_event(&line),
            Some(Event::PairingPin("042917".to_string()))
        );
    }

    #[test]
    fn host_pairing_pin_works_as_plain_text_too() {
        let line = LogLine::plain(
            "Pairing PIN: 123456. On the viewer, run: renderd-viewer --pin 123456 (valid 60 s)",
        );
        assert_eq!(
            host_event(&line),
            Some(Event::PairingPin("123456".to_string()))
        );
    }

    #[test]
    fn a_pin_field_is_preferred_over_the_message() {
        let line = LogLine::parse(
            r#"{"level":"INFO","fields":{"message":"Pairing PIN: shown in the menu bar","pin":"654321"},"target":"t"}"#,
        );
        assert_eq!(
            host_event(&line),
            Some(Event::PairingPin("654321".to_string()))
        );
    }

    #[test]
    fn a_malformed_pin_is_ignored() {
        for message in ["Pairing PIN: 12345.", "Pairing PIN: abcdef", "Pairing PIN:"] {
            assert_eq!(host_event(&LogLine::plain(message)), None, "{message}");
        }
    }

    #[test]
    fn host_reports_an_authenticated_viewer() {
        let line = LogLine::parse(
            r#"{"level":"INFO","fields":{"message":"Viewer authenticated","viewer_id":"5f0c"},"target":"renderd_host::network::control"}"#,
        );
        assert_eq!(host_event(&line), Some(Event::Authenticated));
    }

    #[test]
    fn the_viewer_never_reports_a_pin() {
        assert_eq!(viewer_event(&LogLine::parse(PIN_LINE)), None);
    }

    #[test]
    fn unrelated_lines_produce_no_event() {
        let line = LogLine::plain("Encode pipeline ready");
        assert_eq!(host_event(&line), None);
        assert_eq!(viewer_event(&line), None);
    }
}
