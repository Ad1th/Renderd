//! The VA-API device shared by hardware decode and encode.

use std::ffi::{CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::ptr;

use ffmpeg_sys_next as ff;

use crate::error::check;
use crate::Error;

/// Environment variable naming the DRM render node to use for VA-API, such
/// as `/dev/dri/renderD129` on a machine with more than one GPU. Unset, the
/// first render node that opens is used.
pub const VAAPI_DEVICE_ENV: &str = "RENDERD_VAAPI_DEVICE";

/// A reference to an open VA-API device context.
pub struct VaapiDevice {
    buf: *mut ff::AVBufferRef,
}

// SAFETY: the device context is reference counted with atomic counts and
// owned here; it is only used through `&mut` access of whichever decoder or
// encoder holds it, never from two threads at once.
unsafe impl Send for VaapiDevice {}

impl std::fmt::Debug for VaapiDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaapiDevice").finish_non_exhaustive()
    }
}

impl VaapiDevice {
    /// Opens the render node named by [`VAAPI_DEVICE_ENV`], or the first one
    /// that opens when it is unset.
    pub fn open() -> Result<Self, Error> {
        let path = std::env::var_os(VAAPI_DEVICE_ENV);
        Self::open_at(path.as_deref())
    }

    /// Opens the DRM render node at `path`, or the first one that opens.
    ///
    /// Only DRM is tried, never an X11 or Wayland connection: the device is
    /// used for video only, and a render node works the same whether or not
    /// there is a display server.
    pub fn open_at(path: Option<&OsStr>) -> Result<Self, Error> {
        crate::route_logs_to_tracing();
        let device = path
            .map(|p| CString::new(p.as_bytes()))
            .transpose()
            .map_err(|_| Error::InvalidInput("VA-API device path contains a NUL byte".into()))?;
        let mut opts: *mut ff::AVDictionary = ptr::null_mut();
        let mut buf: *mut ff::AVBufferRef = ptr::null_mut();
        // SAFETY: the key and value are NUL-terminated literals; `opts` starts
        // null and av_dict_set allocates it. av_hwdevice_ctx_create writes a
        // new reference to `buf` only on success and does not take ownership
        // of `opts`, which is freed straight after.
        let ret = unsafe {
            ff::av_dict_set(&mut opts, c"connection_type".as_ptr(), c"drm".as_ptr(), 0);
            let ret = ff::av_hwdevice_ctx_create(
                &mut buf,
                ff::AVHWDeviceType::AV_HWDEVICE_TYPE_VAAPI,
                device.as_ref().map_or(ptr::null(), |d| d.as_ptr()),
                opts,
                0,
            );
            ff::av_dict_free(&mut opts);
            ret
        };
        check("av_hwdevice_ctx_create", ret)?;
        Ok(Self { buf })
    }

    /// A new reference to the device, for a codec context to own.
    pub(crate) fn new_ref(&self) -> Result<*mut ff::AVBufferRef, Error> {
        // SAFETY: `self.buf` is a valid reference for as long as `self` lives.
        let r = unsafe { ff::av_buffer_ref(self.buf) };
        if r.is_null() {
            Err(Error::ffmpeg("av_buffer_ref", ff::AVERROR(ff::ENOMEM)))
        } else {
            Ok(r)
        }
    }
}

impl Drop for VaapiDevice {
    fn drop(&mut self) {
        // SAFETY: `self.buf` is the reference this value owns.
        unsafe { ff::av_buffer_unref(&mut self.buf) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_render_node_is_an_error() {
        let err = VaapiDevice::open_at(Some(OsStr::new("/nonexistent/renderD999"))).unwrap_err();
        assert!(err.code().is_some(), "{err}");
    }

    #[test]
    fn a_path_with_a_nul_byte_is_refused() {
        let err = VaapiDevice::open_at(Some(OsStr::from_bytes(b"/dev/dri/\0x"))).unwrap_err();
        assert!(matches!(err, Error::InvalidInput(_)), "{err}");
    }
}
