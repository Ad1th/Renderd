//! Things that go wrong, in words a person can act on.

use serde::Serialize;

/// The kind of trouble, so the window can offer the right fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProblemKind {
    /// macOS has not allowed screen recording yet.
    ScreenRecording,
    /// The virtual display that extend mode needs could not be added.
    ExtendFailed,
    /// The screen could not be captured for another reason.
    CaptureFailed,
    /// Another program already uses the port.
    PortInUse,
    /// The host or viewer binary is not where the app expects it.
    MissingBinary,
    /// The viewer could not reach the host.
    HostUnreachable,
    /// The host asked for a pairing PIN and the viewer had none, as on every
    /// first connection.
    PinNeeded,
    /// The host refused the viewer's PIN: it was wrong or had expired.
    PairingFailed,
    /// The child process ended without being asked to.
    Crashed,
    /// Anything else. The detail carries the raw message.
    Other,
}

/// A problem with a short title and the detail behind it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// What kind of problem this is.
    pub kind: ProblemKind,
    /// One short sentence for the window.
    pub title: String,
    /// The underlying message, for the details view.
    pub detail: String,
}

impl Problem {
    /// Builds a problem of `kind` with its standard title.
    #[must_use]
    pub fn new(kind: ProblemKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            title: kind.title().to_string(),
            detail: detail.into(),
        }
    }
}

impl ProblemKind {
    /// The sentence shown for this kind of problem on this computer.
    #[must_use]
    pub const fn title(self) -> &'static str {
        self.title_on(!cfg!(target_os = "macos"))
    }

    /// The sentence shown for this kind of problem. Off macOS the other side
    /// may be any computer, not a Mac, so with `general` the wording stays
    /// general.
    #[must_use]
    pub const fn title_on(self, general: bool) -> &'static str {
        match self {
            Self::ScreenRecording => "Renderd needs permission to record the screen",
            Self::ExtendFailed if general => "The extra display could not be added",
            Self::ExtendFailed => "macOS did not bring up the extra display",
            Self::CaptureFailed => "The screen could not be captured",
            Self::PortInUse => "Another app is already using this port",
            Self::MissingBinary => "Part of Renderd is missing",
            Self::HostUnreachable => "Could not reach that computer",
            Self::PinNeeded if general => "The other computer asks for a PIN",
            Self::PinNeeded => "The Mac asks for a PIN",
            Self::PairingFailed if general => "The other computer did not accept the PIN",
            Self::PairingFailed => "The Mac did not accept the PIN",
            Self::Crashed => "Renderd stopped unexpectedly",
            Self::Other => "Something went wrong",
        }
    }
}

/// Whether a message says the host refused to pair with the viewer.
///
/// Matches the reasons `renderd-net` gives: no PIN, a wrong or expired PIN,
/// too many wrong PINs, and a viewer the host does not know.
#[must_use]
pub fn is_pairing_failure(message: &str) -> bool {
    let lowered = message.to_ascii_lowercase();
    [
        "pairing failed",
        "pairing_failed",
        "needs a pin",
        "wrong pin",
        "invalid pin",
        "it is not paired",
    ]
    .iter()
    .any(|needle| lowered.contains(needle))
}

/// The kind of a pairing failure: no PIN yet, or a refused one.
///
/// Only meaningful for a message [`is_pairing_failure`] accepts.
#[must_use]
pub fn pairing_kind(message: &str) -> ProblemKind {
    if message.to_ascii_lowercase().contains("needs a pin") {
        ProblemKind::PinNeeded
    } else {
        ProblemKind::PairingFailed
    }
}

/// Works out what kind of problem an error message describes.
#[must_use]
pub fn diagnose(message: &str) -> Problem {
    let lowered = message.to_ascii_lowercase();
    let kind = if lowered.contains("address already in use") || lowered.contains("os error 10048") {
        ProblemKind::PortInUse
    } else if is_pairing_failure(message) {
        pairing_kind(message)
    } else if lowered.contains("screen recording")
        || lowered.contains("screen capture")
        || lowered.contains("not authorized")
        || lowered.contains("tcc")
    {
        ProblemKind::ScreenRecording
    } else if lowered.contains("timed out") || lowered.contains("unreachable") {
        ProblemKind::HostUnreachable
    } else {
        ProblemKind::Other
    };
    Problem::new(kind, message.trim())
}

/// Works out why screen capture failed from the host's message.
///
/// Extend mode fails in its own way, with a fix the user can apply (mirror
/// instead), so it is told apart from a missing permission.
#[must_use]
pub fn diagnose_capture(message: &str) -> Problem {
    let lowered = message.to_ascii_lowercase();
    let kind =
        if lowered.contains("did not become capturable") || lowered.contains("virtual display") {
            ProblemKind::ExtendFailed
        } else if diagnose(message).kind == ProblemKind::ScreenRecording
            || lowered.contains("permission")
            || lowered.contains("declined")
        {
            ProblemKind::ScreenRecording
        } else {
            ProblemKind::CaptureFailed
        };
    Problem::new(kind, message.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_pin_names_the_mac_only_on_a_mac() {
        assert_eq!(
            ProblemKind::PairingFailed.title_on(false),
            "The Mac did not accept the PIN"
        );
        let general = ProblemKind::PairingFailed.title_on(true);
        assert_eq!(general, "The other computer did not accept the PIN");
        for kind in [
            ProblemKind::ScreenRecording,
            ProblemKind::ExtendFailed,
            ProblemKind::PortInUse,
            ProblemKind::HostUnreachable,
            ProblemKind::PinNeeded,
            ProblemKind::PairingFailed,
            ProblemKind::Crashed,
        ] {
            let title = kind.title_on(true);
            assert!(!title.contains("Mac") && !title.contains("PC"), "{title}");
        }
    }

    #[test]
    fn a_taken_port_is_recognised() {
        let problem = diagnose(
            "Error: Initialization(\"Failed to bind UDP socket on 0.0.0.0:4433: Address already in use (os error 48)\")",
        );
        assert_eq!(problem.kind, ProblemKind::PortInUse);
        assert!(problem.detail.contains("0.0.0.0:4433"));
    }

    #[test]
    fn the_windows_port_error_is_recognised() {
        let problem = diagnose("Only one usage of each socket address (os error 10048)");
        assert_eq!(problem.kind, ProblemKind::PortInUse);
    }

    #[test]
    fn a_capture_permission_error_is_recognised() {
        let problem = diagnose("stream start failed: user is not authorized for screen capture");
        assert_eq!(problem.kind, ProblemKind::ScreenRecording);
    }

    #[test]
    fn a_timeout_means_the_host_is_unreachable() {
        let problem = diagnose("QUIC connection to 10.0.0.9:4433 failed: timed out");
        assert_eq!(problem.kind, ProblemKind::HostUnreachable);
    }

    #[test]
    fn unknown_errors_keep_their_text() {
        let problem = diagnose("  decoder exploded  ");
        assert_eq!(problem.kind, ProblemKind::Other);
        assert_eq!(problem.detail, "decoder exploded");
        assert_eq!(problem.title, ProblemKind::Other.title());
    }

    #[test]
    fn a_virtual_display_that_never_appears_is_an_extend_failure() {
        let problem = diagnose_capture(
            "initialization failed: Display 14 did not become capturable: No active displays found for screen capture",
        );
        assert_eq!(problem.kind, ProblemKind::ExtendFailed);
    }

    #[test]
    fn a_declined_capture_is_a_permission_problem() {
        let problem =
            diagnose_capture("The user declined TCCs for application, window, display capture");
        assert_eq!(problem.kind, ProblemKind::ScreenRecording);
    }

    #[test]
    fn other_capture_errors_stay_generic() {
        let problem = diagnose_capture("stream stopped: encoder went away");
        assert_eq!(problem.kind, ProblemKind::CaptureFailed);
    }

    #[test]
    fn pairing_refusals_are_recognised() {
        for message in [
            "Stream 0 negotiation failed: Network error: pairing failed: the PIN is wrong or has expired",
            "Stream 0 negotiation failed: Network error: too many wrong PINs: try again in 30 s",
            "Stream 0 negotiation failed: Network error: the host refused this viewer: it is not paired",
            "Network error: the peer refused authentication: PAIRING_FAILED: wrong PIN",
        ] {
            assert!(is_pairing_failure(message), "{message}");
            assert_eq!(diagnose(message).kind, ProblemKind::PairingFailed);
        }
    }

    #[test]
    fn a_missing_pin_is_not_a_refused_one() {
        let message = "Stream 0 negotiation failed: Network error: this host needs a PIN: start the viewer with --pin and the 6-digit PIN shown on the host";
        assert!(is_pairing_failure(message));
        assert_eq!(diagnose(message).kind, ProblemKind::PinNeeded);
        assert_eq!(
            ProblemKind::PinNeeded.title_on(false),
            "The Mac asks for a PIN"
        );
    }

    #[test]
    fn other_handshake_errors_are_not_pairing_failures() {
        assert!(!is_pairing_failure(
            "Stream 0 negotiation failed: Network error: Failed to read SessionConfig: closed"
        ));
        assert!(!is_pairing_failure("Paired with host; pair token stored"));
    }
}
