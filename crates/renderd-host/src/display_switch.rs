//! Switching the captured display during a session.
//!
//! The desktop app shows this Mac's displays in the menu bar. The host tells
//! it which ones there are with a log line, like everything else the app
//! shows, and the app answers with `display <id>` on standard input.

#[cfg(target_os = "macos")]
pub use session::DisplaySwitch;

/// Reads the app's `display <id>` line.
#[must_use]
pub fn parse_command(line: &str) -> Option<u32> {
    line.trim().strip_prefix("display ")?.trim().parse().ok()
}

#[cfg(target_os = "macos")]
mod session {
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use renderd_proto::generated::renderd::SessionConfig;
    use renderd_sc_sys::{active_displays, main_display_id};

    use crate::app::HostApp;
    use crate::capture::{CapturePipeline, CaptureTarget};
    use crate::encode::EncodePipeline;
    use crate::error::HostError;
    use crate::input::worker::InputWorker;
    use crate::scale::{fitted, ResolutionGovernor, SizePolicy};

    /// How often to look for displays that were plugged in or pulled out.
    const REFRESH: Duration = Duration::from_secs(2);

    /// Everything a running session needs to move to another display.
    pub struct DisplaySwitch {
        pub conn: quinn::Connection,
        pub choices: tokio::sync::watch::Receiver<Option<u32>>,
        pub capture: Arc<Mutex<CapturePipeline>>,
        pub encode: Arc<EncodePipeline>,
        /// Replays the viewer's input on the captured display.
        pub input: Arc<Mutex<Option<InputWorker>>>,
        pub cfg: SessionConfig,
        pub fps: u32,
        /// Whether the session favours frame rate over pixels.
        pub smooth: bool,
        /// Picks the size the link can carry. Replaced on a switch.
        pub governor: Arc<Mutex<Option<ResolutionGovernor>>>,
        /// The display being captured.
        pub current: u32,
        /// The display added for this session, in extend mode.
        pub added: Option<u32>,
    }

    impl DisplaySwitch {
        /// The display `target` stands for.
        pub fn id_of(target: CaptureTarget) -> u32 {
            match target {
                CaptureTarget::MainDisplay => main_display_id(),
                CaptureTarget::Display(id) => id,
            }
        }

        /// Follows the app's choices until the connection closes.
        pub async fn run(mut self) {
            // A choice made during an earlier session is not for this one.
            self.choices.borrow_and_update();
            let mut refresh = tokio::time::interval(REFRESH);
            let mut told = String::new();
            loop {
                tokio::select! {
                    _ = self.conn.closed() => return,
                    changed = self.choices.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        let choice = *self.choices.borrow_and_update();
                        if let Some(id) = choice {
                            tokio::task::block_in_place(|| self.switch(id));
                        }
                    }
                    _ = refresh.tick() => {}
                }
                let displays = self.describe();
                if displays != told {
                    tracing::info!(%displays, "Displays that can be shared");
                    told = displays;
                }
            }
        }

        /// The displays as JSON, for the app.
        fn describe(&self) -> String {
            let main = main_display_id();
            let list: Vec<_> = active_displays()
                .into_iter()
                .enumerate()
                .map(|(i, display)| {
                    let name = if Some(display.id) == self.added {
                        "Extra display".to_string()
                    } else if display.id == main {
                        "Main display".to_string()
                    } else {
                        format!("Display {}", i + 1)
                    };
                    serde_json::json!({
                        "id": display.id,
                        "name": name,
                        "width": display.desktop.0,
                        "height": display.desktop.1,
                        "current": display.id == self.current,
                    })
                })
                .collect();
            serde_json::Value::from(list).to_string()
        }

        /// Captures display `id` from now on, or stays on the current one when
        /// that fails. The stream takes the shape of the new display, within
        /// the size agreed with the viewer.
        fn switch(&mut self, id: u32) {
            if id == self.current {
                return;
            }
            if !active_displays().iter().any(|display| display.id == id) {
                tracing::warn!(display_id = id, "That display is not connected");
                return;
            }
            let previous = self.current;
            match self.capture_from(id) {
                Ok(()) => self.current = id,
                Err(e) => {
                    tracing::warn!(display_id = id, "Could not switch the display: {e}");
                    let back = self.capture_from(previous);
                    if let Err(e) = back {
                        tracing::error!("Capture pipeline start failed: {e}");
                        self.conn
                            .close(quinn::VarInt::from_u32(1), b"display-switch-failed");
                        return;
                    }
                }
            }
            // The old worker lets go of everything the viewer holds before
            // the new one maps the pointer to the new display.
            let mut input = self.input.lock().expect("input mutex poisoned");
            drop(input.take());
            *input = HostApp::start_input(&self.cfg, CaptureTarget::Display(self.current));
            drop(input);
            let (width, height) = self.encode.encoded_size().unwrap_or_default();
            tracing::info!(display_id = self.current, width, height, "Sharing display");
        }

        fn capture_from(&self, id: u32) -> Result<(), HostError> {
            let native = active_displays()
                .into_iter()
                .find(|display| display.id == id)
                .map_or((self.cfg.width, self.cfg.height), |display| display.pixels);
            let size = fitted(native, (self.cfg.width, self.cfg.height));

            // Always the governor before the capture, as a resize for the link
            // takes them in that order too.
            let mut governor = self.governor.lock().expect("governor mutex poisoned");
            let mut capture = self.capture.lock().expect("CapturePipeline mutex poisoned");
            capture.stop()?;
            let encoded = governor.as_mut().map_or(size, |governor| {
                let policy = SizePolicy::for_motion(self.smooth);
                *governor =
                    ResolutionGovernor::new(size, self.fps, &self.cfg.selected_codec, policy);
                governor.start(self.encode.current_bitrate())
            });
            self.encode.reconfigure(encoded.0, encoded.1)?;
            drop(governor);
            capture.start(
                CaptureTarget::Display(id),
                size.0,
                size.1,
                self.fps,
                Arc::clone(&self.encode),
            )?;
            drop(capture);
            self.encode.force_keyframe();
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_command;

    #[test]
    fn only_a_display_line_with_a_number_is_a_choice() {
        assert_eq!(parse_command("display 7\n"), Some(7));
        assert_eq!(parse_command("  display   42 "), Some(42));
        for other in ["", "display", "display x", "display -1", "reply RD-1", "7"] {
            assert_eq!(parse_command(other), None, "{other:?}");
        }
    }
}
