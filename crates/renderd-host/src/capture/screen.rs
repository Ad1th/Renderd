//! Capturing the screen on Linux: the portal grants it, `PipeWire` streams
//! it.

use super::portal::PortalSession;
use super::stream::{StreamRequest, StreamThread};
use super::token::TokenKind;
use crate::error::HostError;
use crate::frame::RawFrame;

/// A screen being shared by the desktop and read by the host.
#[derive(Debug)]
pub struct ScreenCapture {
    // Declared first so that dropping stops the stream before the
    // session it reads from closes.
    stream: StreamThread,
    portal: PortalSession,
}

impl ScreenCapture {
    /// Asks the desktop for a monitor, or for a virtual monitor of `width`
    /// × `height` when `virtual_monitor`, and hands each new picture to
    /// `deliver`, asking the compositor for at most `fps` a second. With
    /// `remote_input` it asks for the keyboard and pointer in the same
    /// dialog, and replays the viewer's input on the shared screen.
    ///
    /// The first time, the desktop shows a dialog to pick what to share,
    /// and this waits for the user's answer.
    ///
    /// # Errors
    ///
    /// Returns [`HostError::Initialization`] if the desktop does not share
    /// a screen or its stream cannot be read.
    pub fn start(
        virtual_monitor: bool,
        remote_input: bool,
        width: u32,
        height: u32,
        fps: u32,
        deliver: impl FnMut(&RawFrame) + Send + 'static,
    ) -> Result<Self, HostError> {
        let (mut portal, grant) = PortalSession::open(virtual_monitor, remote_input)?;
        let request = StreamRequest {
            node_id: grant.node_id,
            width,
            height,
            fps,
            virtual_monitor: grant.kind == TokenKind::Virtual,
        };
        match StreamThread::start(grant.remote, request, deliver) {
            Ok(stream) => Ok(Self { stream, portal }),
            Err(e) => {
                portal.close();
                Err(e)
            }
        }
    }

    /// Stops reading the screen and ends the desktop's sharing; no frame
    /// is delivered after this returns.
    pub fn stop(&mut self) {
        self.stream.stop();
        self.portal.close();
    }
}
