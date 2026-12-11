//! Routes FFmpeg's own log messages into `tracing`.
//!
//! By default FFmpeg prints straight to stderr, bypassing the log filter and
//! format the rest of Renderd uses. Its messages are still worth having: when
//! VA-API refuses to start, the reason is only in FFmpeg's log.

#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
use std::ffi::{c_char, c_int, c_void, CStr};
use std::sync::Once;

use ffmpeg_sys_next as ff;

/// The `va_list` argument of FFmpeg's log callback as bindgen spells it on
/// x86_64 Linux, where the array type is passed as a pointer. Other targets
/// spell it differently and keep FFmpeg's own stderr logging, at WARNING.
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
type VaList = *mut ff::__va_list_tag;

/// Sends FFmpeg's log through `tracing`, once per process.
///
/// Errors and worse are logged at WARN or ERROR, warnings at DEBUG and
/// FFmpeg's chatter (encoder banners, stream info) at TRACE. Called by the
/// decoder and encoder constructors; calling it again does nothing.
pub fn route_logs_to_tracing() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: both calls only store a process-wide setting. The callback
        // below is safe to call from any thread, as FFmpeg requires.
        unsafe {
            ff::av_log_set_level(ff::AV_LOG_WARNING);
            #[cfg(all(target_arch = "x86_64", target_os = "linux"))]
            ff::av_log_set_callback(Some(forward));
        }
    });
}

/// FFmpeg log callback: formats the message and re-emits it as an event.
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
unsafe extern "C" fn forward(avcl: *mut c_void, level: c_int, fmt: *const c_char, vl: VaList) {
    // A custom callback receives every message; the level filter is ours.
    // SAFETY: reading the process-wide level has no preconditions.
    if level > unsafe { ff::av_log_get_level() } {
        return;
    }
    let mut line = [0 as c_char; 1024];
    let mut print_prefix: c_int = 1;
    // SAFETY: fmt and vl are the format string and arguments FFmpeg passed
    // to this callback, avcl is its context (or null), and `line` is
    // writable for the length passed. The result is always NUL-terminated.
    let written = unsafe {
        ff::av_log_format_line2(
            avcl,
            level,
            fmt,
            vl,
            line.as_mut_ptr(),
            c_int::try_from(line.len()).unwrap_or(c_int::MAX),
            &mut print_prefix,
        )
    };
    if written < 0 {
        return;
    }
    // SAFETY: av_log_format_line2 NUL-terminated `line`.
    let text = unsafe { CStr::from_ptr(line.as_ptr()) }.to_string_lossy();
    let text = text.trim_end();
    if text.is_empty() {
        return;
    }
    match level {
        l if l <= ff::AV_LOG_FATAL => tracing::error!(target: "ffmpeg", "{text}"),
        l if l <= ff::AV_LOG_ERROR => tracing::warn!(target: "ffmpeg", "{text}"),
        l if l <= ff::AV_LOG_WARNING => tracing::debug!(target: "ffmpeg", "{text}"),
        _ => tracing::trace!(target: "ffmpeg", "{text}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routing_is_idempotent_and_keeps_ffmpeg_quiet() {
        route_logs_to_tracing();
        route_logs_to_tracing();
        // SAFETY: reading the process-wide level has no preconditions.
        assert_eq!(unsafe { ff::av_log_get_level() }, ff::AV_LOG_WARNING);
        // A message through the callback must not crash or print.
        let msg = c"renderd-ffmpeg log bridge test %d\n";
        // SAFETY: a valid format string with one matching integer argument.
        unsafe { ff::av_log(std::ptr::null_mut(), ff::AV_LOG_ERROR, msg.as_ptr(), 7) };
    }
}
