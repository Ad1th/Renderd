//! Error type shared by the decoder and encoder.

use std::ffi::CStr;

use thiserror::Error;

/// Errors from decoding, encoding or probing.
#[derive(Debug, Error)]
pub enum Error {
    /// An FFmpeg call failed.
    #[error("{call} failed: {message} ({code})")]
    Ffmpeg {
        /// The FFmpeg function that failed.
        call: &'static str,
        /// The negative `AVERROR` code it returned.
        code: i32,
        /// FFmpeg's description of `code`.
        message: String,
    },

    /// The linked FFmpeg has no codec or component by this name.
    #[error("FFmpeg has no {0}")]
    Missing(String),

    /// A frame or packet handed in does not describe valid data.
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// The decoder had to conceal damage in a picture, so it no longer
    /// matches what was encoded; it was dropped.
    #[error("decoded picture had concealed errors and was dropped")]
    Concealed,

    /// A call to Windows' own encoder failed.
    #[cfg(target_os = "windows")]
    #[error("Media Foundation: {0}")]
    Windows(#[from] windows::core::Error),

    /// No encoder for the codec could be opened on this machine.
    #[error("no {codec} encoder could be opened (tried: {tried})")]
    NoEncoder {
        /// The codec that was asked for.
        codec: &'static str,
        /// Each encoder tried, with why it failed.
        tried: String,
    },
}

impl Error {
    /// Wraps the `AVERROR` `code` that `call` returned.
    #[must_use]
    pub fn ffmpeg(call: &'static str, code: i32) -> Self {
        Self::Ffmpeg {
            call,
            code,
            message: describe(code),
        }
    }

    /// The `AVERROR` code, if this error came from an FFmpeg call.
    #[must_use]
    pub const fn code(&self) -> Option<i32> {
        match self {
            Self::Ffmpeg { code, .. } => Some(*code),
            _ => None,
        }
    }
}

/// FFmpeg's description of an `AVERROR` code.
fn describe(code: i32) -> String {
    let mut buf = [0 as std::ffi::c_char; 128];
    // SAFETY: `buf` is writable for its full length, which is what is passed,
    // and av_strerror always NUL-terminates within that length.
    let found = unsafe { ffmpeg_sys_next::av_strerror(code, buf.as_mut_ptr(), buf.len()) } == 0;
    if !found {
        return format!("unknown error {code}");
    }
    // SAFETY: av_strerror wrote a NUL-terminated string into `buf`.
    unsafe { CStr::from_ptr(buf.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

/// Turns a negative return value from `call` into an [`Error`].
pub fn check(call: &'static str, ret: i32) -> Result<i32, Error> {
    if ret < 0 {
        Err(Error::ffmpeg(call, ret))
    } else {
        Ok(ret)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_errors_carry_ffmpegs_own_description() {
        let err = Error::ffmpeg("avcodec_send_packet", ffmpeg_sys_next::AVERROR_INVALIDDATA);
        assert_eq!(err.code(), Some(ffmpeg_sys_next::AVERROR_INVALIDDATA));
        let text = err.to_string();
        assert!(text.starts_with("avcodec_send_packet failed: "), "{text}");
        assert!(text.contains("Invalid data"), "{text}");
    }
}
