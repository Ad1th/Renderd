//! Runs a session's [`InputController`] on its own thread.
//!
//! Posting an event is quick but blocking, so it stays off the async
//! runtime. The control task hands events over a channel; when the session
//! ends the channel closes, the thread drops the controller, and that
//! releases every key and button the viewer still held.

use std::sync::mpsc;
use std::thread::JoinHandle;

use renderd_proto::generated::renderd::InputEvent;

use super::state::InputController;
use super::InputInjector;

/// The input thread of one session.
#[derive(Debug)]
pub struct InputWorker {
    events: Option<mpsc::Sender<InputEvent>>,
    thread: Option<JoinHandle<()>>,
}

impl InputWorker {
    /// Starts a thread that replays events through `controller`.
    ///
    /// # Errors
    /// Fails when the thread cannot be started.
    pub fn spawn<I>(mut controller: InputController<I>) -> std::io::Result<Self>
    where
        I: InputInjector + Send + 'static,
    {
        let (events, inbox) = mpsc::channel::<InputEvent>();
        let thread = std::thread::Builder::new()
            .name("renderd-input".to_string())
            .spawn(move || {
                for event in inbox {
                    controller.handle(&event);
                }
                // Dropping the controller releases whatever is still held.
            })?;
        Ok(Self {
            events: Some(events),
            thread: Some(thread),
        })
    }

    /// Queues `event` for replay. Returns `false` if the thread has stopped.
    pub fn send(&self, event: InputEvent) -> bool {
        self.events
            .as_ref()
            .is_some_and(|events| events.send(event).is_ok())
    }
}

impl Drop for InputWorker {
    /// Closes the channel and waits for the thread to release everything.
    fn drop(&mut self) {
        drop(self.events.take());
        if let Some(thread) = self.thread.take() {
            if thread.join().is_err() {
                tracing::error!("input thread panicked");
            }
        }
    }
}
