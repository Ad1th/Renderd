//! Which optional features (clipboard, files, audio) a session has on.

use crate::envelope::MessageKind;
use crate::generated::renderd::{SessionConfig, SessionHello};

/// The optional features of one session, as `SessionConfig` set them (or, in
/// a `SessionHello`, as the viewer asked for them).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SessionFeatures {
    /// Clipboard sync, both ways (`ClipboardUpdate` on Stream 0).
    pub clipboard: bool,
    /// File transfer, both ways (uni streams and `FileResult`).
    pub files: bool,
    /// Host audio to the viewer (audio datagrams).
    pub audio: bool,
}

impl SessionFeatures {
    /// The features the host turned on in `config`.
    #[must_use]
    pub const fn from_config(config: &SessionConfig) -> Self {
        Self {
            clipboard: config.clipboard_enabled,
            files: config.files_enabled,
            audio: config.audio_enabled,
        }
    }

    /// The features the viewer asked for in `hello`.
    #[must_use]
    pub const fn requested(hello: &SessionHello) -> Self {
        Self {
            clipboard: hello.wants_clipboard,
            files: hello.wants_files,
            audio: hello.wants_audio,
        }
    }

    /// The features on in both `self` and `other`. The viewer uses this so
    /// a host cannot turn on a feature the viewer did not ask for.
    #[must_use]
    pub const fn both(self, other: Self) -> Self {
        Self {
            clipboard: self.clipboard && other.clipboard,
            files: self.files && other.files,
            audio: self.audio && other.audio,
        }
    }

    /// Whether a control message of `kind` may be acted on this session.
    ///
    /// `ClipboardUpdate` needs clipboard on and `FileResult` needs files on.
    /// Every other kind is not gated here.
    #[must_use]
    pub const fn allows(self, kind: MessageKind) -> bool {
        match kind {
            MessageKind::ClipboardUpdate => self.clipboard,
            MessageKind::FileResult => self.files,
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_both_keeps_only_features_on_in_each() {
        let host = SessionFeatures {
            clipboard: true,
            files: true,
            audio: false,
        };
        let viewer = SessionFeatures {
            clipboard: false,
            files: true,
            audio: true,
        };
        assert_eq!(
            host.both(viewer),
            SessionFeatures {
                clipboard: false,
                files: true,
                audio: false,
            }
        );
        assert_eq!(
            host.both(SessionFeatures::default()),
            SessionFeatures::default()
        );
    }

    #[test]
    fn test_nothing_is_on_by_default() {
        let off = SessionFeatures::from_config(&SessionConfig::default());
        assert_eq!(off, SessionFeatures::default());
        assert!(!off.allows(MessageKind::ClipboardUpdate));
        assert!(!off.allows(MessageKind::FileResult));
        assert!(off.allows(MessageKind::Input), "input has its own gate");
        assert!(off.allows(MessageKind::VsyncReport));
    }

    #[test]
    fn test_each_flag_gates_only_its_messages() {
        let config = SessionConfig {
            clipboard_enabled: true,
            ..SessionConfig::default()
        };
        let clip = SessionFeatures::from_config(&config);
        assert!(clip.allows(MessageKind::ClipboardUpdate));
        assert!(!clip.allows(MessageKind::FileResult));

        let config = SessionConfig {
            files_enabled: true,
            audio_enabled: true,
            ..SessionConfig::default()
        };
        let files = SessionFeatures::from_config(&config);
        assert!(!files.allows(MessageKind::ClipboardUpdate));
        assert!(files.allows(MessageKind::FileResult));
        assert!(files.audio);
    }

    #[test]
    fn test_requested_reads_the_hello() {
        let hello = SessionHello {
            wants_clipboard: true,
            wants_audio: true,
            ..SessionHello::default()
        };
        assert_eq!(
            SessionFeatures::requested(&hello),
            SessionFeatures {
                clipboard: true,
                files: false,
                audio: true
            }
        );
    }
}
