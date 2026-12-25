//! What the window shows about the running session.

use serde::Serialize;

use crate::event::{Display, Event, Metrics, StreamInfo};
use crate::problem::{diagnose, diagnose_capture, pairing_kind, Problem, ProblemKind};
use crate::role::Role;

/// Where a session is in its life.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// Nothing is running.
    #[default]
    Stopped,
    /// The child process was started and has not reported in yet.
    Starting,
    /// The host is up and waiting for a viewer.
    Waiting,
    /// The two sides are finding each other or shaking hands.
    Connecting,
    /// Video is flowing.
    Streaming,
    /// The viewer lost the host and is trying to get it back.
    Reconnecting,
    /// The child was asked to stop.
    Stopping,
    /// The child ended on its own with a problem.
    Failed,
}

impl Phase {
    /// Whether a child process is expected to be alive in this phase.
    #[must_use]
    pub const fn is_running(self) -> bool {
        !matches!(self, Self::Stopped | Self::Failed)
    }
}

/// Everything the window needs to draw the current session.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Status {
    /// Which side this computer plays.
    pub role: Role,
    /// Where the session is.
    pub phase: Phase,
    /// Host: the address to give the viewer. Viewer: the address being dialled.
    pub address: Option<String>,
    /// Address of the other computer once it is connected.
    pub peer: Option<String>,
    /// The picture format in use.
    pub stream: Option<StreamInfo>,
    /// Latest live numbers.
    pub metrics: Metrics,
    /// The most recent problem, if it still applies.
    pub problem: Option<Problem>,
    /// Host only: the pairing PIN a new viewer has to type.
    ///
    /// Set when the host logs one, cleared once the viewer gets in or the
    /// session ends. The host makes a new PIN after 60 s, so the window also
    /// stops showing it after that long.
    pub pin: Option<String>,
    /// Host: the connection code for a viewer on another network. Viewer:
    /// the reply code for the host. Kept while the child runs.
    pub code: Option<String>,
    /// Host on a Mac: the displays it can share during this session.
    pub displays: Vec<Display>,
}

impl Status {
    /// A stopped session for `role`.
    #[must_use]
    pub fn new(role: Role) -> Self {
        Self {
            role,
            phase: Phase::Stopped,
            address: None,
            peer: None,
            stream: None,
            metrics: Metrics::default(),
            problem: None,
            pin: None,
            code: None,
            displays: Vec::new(),
        }
    }
}

impl Status {
    /// Marks the session as starting and forgets the previous run.
    pub fn begin(&mut self) {
        *self = Self::new(self.role);
        self.phase = Phase::Starting;
    }

    /// Records that the user asked the session to stop.
    pub fn begin_stop(&mut self) {
        if self.phase.is_running() {
            self.phase = Phase::Stopping;
        }
    }

    /// Forgets everything about the other side.
    fn clear_session(&mut self) {
        self.peer = None;
        self.stream = None;
        self.metrics = Metrics::default();
        self.displays.clear();
    }
}

impl Status {
    /// Applies one event from the child process.
    ///
    /// Once a stop has been requested the phase stays at stopping, so late
    /// lines from the child cannot make the window look alive again.
    pub fn apply(&mut self, event: &Event) {
        if self.phase == Phase::Stopping {
            return;
        }
        match event {
            Event::Listening { .. } => self.phase = Phase::Waiting,
            Event::Address(addr) => self.address = Some(addr.clone()),
            Event::Searching => self.phase = Phase::Connecting,
            Event::Connecting { addr } => {
                self.address = Some(addr.clone());
                if self.phase != Phase::Reconnecting {
                    self.phase = Phase::Connecting;
                }
            }
            Event::PeerConnected { peer } => {
                self.peer = Some(peer.clone());
                self.phase = Phase::Connecting;
            }
            Event::Configured(info) => self.stream = Some(info.clone()),
            Event::Streaming => {
                self.phase = Phase::Streaming;
                // A missing extra display stays on show while the host
                // mirrors instead; other problems are over once video flows.
                let kind = self.problem.as_ref().map(|problem| problem.kind);
                if kind != Some(ProblemKind::ExtendFailed) {
                    self.problem = None;
                }
                self.pin = None;
            }
            Event::Metrics(sample) => self.metrics = self.metrics.merged(*sample),
            Event::Resized { width, height } => {
                if let Some(stream) = self.stream.as_mut() {
                    stream.width = *width;
                    stream.height = *height;
                }
            }
            Event::Displays(displays) => self.displays.clone_from(displays),
            Event::PeerLost => self.peer_lost(),
            Event::ConnectFailed(detail) => {
                self.problem = Some(Problem::new(ProblemKind::HostUnreachable, detail.clone()));
            }
            Event::CaptureFailed(detail) => self.problem = Some(diagnose_capture(detail)),
            Event::ExtendFellBack(detail) => {
                self.problem = Some(Problem::new(ProblemKind::ExtendFailed, detail.clone()));
            }
            Event::PairingPin(pin) => self.pin = Some(pin.clone()),
            Event::Code(code) => self.code = Some(code.clone()),
            Event::Authenticated => self.pin = None,
            Event::PairingFailed(detail) => {
                let kind = pairing_kind(detail);
                // A typed PIN is used once, so the retry after a refused one
                // has none. Keep saying that the PIN was wrong.
                let refused = self
                    .problem
                    .as_ref()
                    .is_some_and(|p| p.kind == ProblemKind::PairingFailed);
                if !(refused && kind == ProblemKind::PinNeeded) {
                    self.problem = Some(Problem::new(kind, detail.clone()));
                }
            }
            Event::Stopping => self.phase = Phase::Stopping,
        }
    }

    /// The other side went away: the host waits again, the viewer retries.
    fn peer_lost(&mut self) {
        self.clear_session();
        self.phase = match self.role {
            Role::Host => Phase::Waiting,
            Role::Viewer => Phase::Reconnecting,
        };
    }
}

impl Status {
    /// Records that the child process ended.
    ///
    /// A child that was asked to stop, or that exited cleanly, leaves the
    /// session stopped. Anything else is a failure, explained by the last
    /// error the child logged when there is one.
    pub fn exited(&mut self, success: bool, last_error: Option<&str>) {
        let wanted = self.phase == Phase::Stopping;
        self.clear_session();
        self.address = None;
        self.pin = None;
        self.code = None;
        if wanted || success {
            self.phase = Phase::Stopped;
            self.problem = None;
            return;
        }
        self.phase = Phase::Failed;
        self.problem = Some(last_error.map_or_else(
            || {
                Problem::new(
                    ProblemKind::Crashed,
                    "The process ended without an error message.",
                )
            },
            diagnose,
        ));
    }

    /// Records a failure that happened before the child could even start.
    pub fn fail(&mut self, problem: Problem) {
        self.clear_session();
        self.address = None;
        self.pin = None;
        self.code = None;
        self.phase = Phase::Failed;
        self.problem = Some(problem);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{host_event, viewer_event};
    use crate::logline::LogLine;

    fn replay(role: Role, log: &str) -> Vec<Phase> {
        let interpret = match role {
            Role::Host => host_event,
            Role::Viewer => viewer_event,
        };
        let mut status = Status::new(role);
        status.begin();
        let mut phases = vec![status.phase];
        for line in log.lines() {
            if let Some(event) = interpret(&LogLine::parse(line)) {
                status.apply(&event);
                if phases.last() != Some(&status.phase) {
                    phases.push(status.phase);
                }
            }
        }
        phases
    }

    #[test]
    fn the_displays_go_with_the_session() {
        let mut status = Status::new(Role::Host);
        status.begin();
        status.apply(&Event::Streaming);
        status.apply(&Event::Displays(vec![Display {
            id: 1,
            name: "Main display".to_string(),
            width: 1512,
            height: 982,
            current: true,
        }]));
        assert_eq!(status.displays.len(), 1);
        status.apply(&Event::PeerLost);
        assert!(status.displays.is_empty());
    }

    #[test]
    fn host_fixture_walks_through_the_expected_phases() {
        let phases = replay(Role::Host, include_str!("../fixtures/host.jsonl"));
        assert_eq!(
            phases,
            [
                Phase::Starting,
                Phase::Waiting,
                Phase::Connecting,
                Phase::Streaming,
                Phase::Stopping,
            ]
        );
    }

    #[test]
    fn viewer_fixture_walks_through_the_expected_phases() {
        let phases = replay(Role::Viewer, include_str!("../fixtures/viewer.jsonl"));
        assert_eq!(
            phases,
            [Phase::Starting, Phase::Connecting, Phase::Streaming]
        );
    }

    #[test]
    fn a_missing_extra_display_stays_on_show_while_streaming() {
        let mut status = Status::new(Role::Host);
        status.begin();
        status.apply(&Event::ExtendFellBack("no driver".to_string()));
        status.apply(&Event::Streaming);
        assert_eq!(
            status.problem.as_ref().map(|problem| problem.kind),
            Some(ProblemKind::ExtendFailed)
        );
    }

    #[test]
    fn host_waits_again_after_the_viewer_leaves() {
        let mut status = Status::new(Role::Host);
        status.begin();
        status.apply(&Event::PeerConnected {
            peer: "10.0.0.2:5000".to_string(),
        });
        status.apply(&Event::Streaming);
        status.apply(&Event::PeerLost);
        assert_eq!(status.phase, Phase::Waiting);
        assert_eq!(status.peer, None);
        assert_eq!(status.metrics, Metrics::default());
    }

    #[test]
    fn viewer_reconnects_after_losing_the_host() {
        let mut status = Status::new(Role::Viewer);
        status.begin();
        status.apply(&Event::Streaming);
        status.apply(&Event::PeerLost);
        assert_eq!(status.phase, Phase::Reconnecting);
        status.apply(&Event::Connecting {
            addr: "10.0.0.1:4433".to_string(),
        });
        assert_eq!(status.phase, Phase::Reconnecting);
        status.apply(&Event::Streaming);
        assert_eq!(status.phase, Phase::Streaming);
    }

    #[test]
    fn streaming_clears_a_stale_problem() {
        let mut status = Status::new(Role::Viewer);
        status.begin();
        status.apply(&Event::ConnectFailed("timed out".to_string()));
        assert!(status.problem.is_some());
        status.apply(&Event::Streaming);
        assert!(status.problem.is_none());
    }

    #[test]
    fn events_after_a_stop_request_are_ignored() {
        let mut status = Status::new(Role::Host);
        status.begin();
        status.begin_stop();
        status.apply(&Event::Streaming);
        assert_eq!(status.phase, Phase::Stopping);
    }

    #[test]
    fn a_requested_stop_ends_cleanly_even_with_a_bad_exit_code() {
        let mut status = Status::new(Role::Host);
        status.begin();
        status.begin_stop();
        status.exited(false, Some("killed"));
        assert_eq!(status.phase, Phase::Stopped);
        assert!(status.problem.is_none());
    }

    #[test]
    fn an_unexpected_exit_is_a_failure_with_a_reason() {
        let mut status = Status::new(Role::Host);
        status.begin();
        status.exited(false, Some("Address already in use (os error 48)"));
        assert_eq!(status.phase, Phase::Failed);
        assert_eq!(status.problem.unwrap().kind, ProblemKind::PortInUse);
    }

    #[test]
    fn a_crash_without_output_is_reported_as_a_crash() {
        let mut status = Status::new(Role::Viewer);
        status.begin();
        status.exited(false, None);
        assert_eq!(status.problem.unwrap().kind, ProblemKind::Crashed);
    }

    #[test]
    fn a_resize_updates_the_stream_size() {
        let mut status = Status::new(Role::Host);
        status.begin();
        status.apply(&Event::Configured(StreamInfo {
            codec: "hevc".to_string(),
            width: 1920,
            height: 1080,
            fps: 60.0,
        }));
        status.apply(&Event::Resized {
            width: 1280,
            height: 720,
        });
        let stream = status.stream.unwrap();
        assert_eq!((stream.width, stream.height), (1280, 720));
    }

    #[test]
    fn begin_forgets_the_previous_run() {
        let mut status = Status::new(Role::Host);
        status.fail(Problem::new(ProblemKind::MissingBinary, "not found"));
        assert_eq!(status.phase, Phase::Failed);
        status.begin();
        assert_eq!(status.phase, Phase::Starting);
        assert!(status.problem.is_none());
    }

    #[test]
    fn serializes_with_lowercase_phase_and_role() {
        let mut status = Status::new(Role::Host);
        status.begin();
        let json = serde_json::to_value(&status).unwrap();
        assert_eq!(json["phase"], "starting");
        assert_eq!(json["role"], "host");
        assert!(json["metrics"]["fps"].is_null());
    }

    #[test]
    fn the_host_pin_shows_until_the_viewer_gets_in() {
        let mut status = Status::new(Role::Host);
        status.begin();
        status.apply(&Event::PairingPin("042917".to_string()));
        assert_eq!(status.pin.as_deref(), Some("042917"));
        // A wrong PIN drops the viewer, but the same PIN stays valid.
        status.apply(&Event::PeerLost);
        assert_eq!(status.pin.as_deref(), Some("042917"));
        status.apply(&Event::Streaming);
        assert_eq!(status.pin, None);
    }

    #[test]
    fn a_wrong_pin_stays_on_show_when_the_retry_has_none() {
        let needed = Event::PairingFailed("this host needs a PIN".to_string());
        let kind = |status: &Status| status.problem.as_ref().map(|p| p.kind);
        let mut status = Status::new(Role::Viewer);
        status.begin();
        status.apply(&needed);
        assert_eq!(kind(&status), Some(ProblemKind::PinNeeded));
        status.apply(&Event::PairingFailed("pairing failed: wrong".to_string()));
        assert_eq!(kind(&status), Some(ProblemKind::PairingFailed));
        status.apply(&needed);
        assert_eq!(kind(&status), Some(ProblemKind::PairingFailed));
    }

    #[test]
    fn a_refused_pairing_is_shown_while_the_viewer_retries() {
        let mut status = Status::new(Role::Viewer);
        status.begin();
        status.apply(&Event::PairingFailed(
            "pairing failed: the PIN is wrong or has expired".to_string(),
        ));
        let problem = status.problem.clone().unwrap();
        assert_eq!(problem.kind, ProblemKind::PairingFailed);
        assert_eq!(problem.title, ProblemKind::PairingFailed.title());
        assert!(problem.title.ends_with("did not accept the PIN"));
        assert!(status.phase.is_running());
        status.apply(&Event::Streaming);
        assert!(status.problem.is_none());
    }

    #[test]
    fn the_host_pin_goes_once_the_viewer_is_let_in() {
        let mut status = Status::new(Role::Host);
        status.begin();
        status.apply(&Event::PairingPin("042917".to_string()));
        status.apply(&Event::Authenticated);
        assert_eq!(status.pin, None);
    }

    #[test]
    fn the_host_pin_goes_when_the_session_ends() {
        let mut status = Status::new(Role::Host);
        status.begin();
        status.apply(&Event::PairingPin("042917".to_string()));
        status.exited(true, None);
        assert_eq!(status.pin, None);

        status.begin();
        status.apply(&Event::PairingPin("111111".to_string()));
        status.fail(Problem::new(ProblemKind::Crashed, "gone"));
        assert_eq!(status.pin, None);
    }

    #[test]
    fn a_new_run_starts_without_a_pin() {
        let mut status = Status::new(Role::Host);
        status.begin();
        status.apply(&Event::PairingPin("042917".to_string()));
        status.begin();
        assert_eq!(status.pin, None);
        assert!(serde_json::to_value(&status).unwrap()["pin"].is_null());
    }
}
