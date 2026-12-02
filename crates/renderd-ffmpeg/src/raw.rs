//! Owning handles for the FFmpeg objects the decoder and encoder hold, so
//! each is freed exactly once on every path, including early returns.

use std::ptr;

use ffmpeg_sys_next as ff;

use crate::error::check;
use crate::Error;

/// An `AVCodecContext`, freed on drop.
pub struct CodecContext(*mut ff::AVCodecContext);

impl CodecContext {
    /// Allocates a context for `codec`, with its defaults applied.
    pub fn alloc(codec: *const ff::AVCodec) -> Result<Self, Error> {
        // SAFETY: `codec` is a codec descriptor from avcodec_find_*, which
        // lives for the whole program; a null result is handled below.
        let ctx = unsafe { ff::avcodec_alloc_context3(codec) };
        if ctx.is_null() {
            return Err(Error::ffmpeg(
                "avcodec_alloc_context3",
                ff::AVERROR(ff::ENOMEM),
            ));
        }
        Ok(Self(ctx))
    }

    /// Opens the context with `codec` and the options in `opts`, which
    /// FFmpeg consumes the ones it recognises from.
    pub fn open(
        &mut self,
        codec: *const ff::AVCodec,
        opts: &mut *mut ff::AVDictionary,
    ) -> Result<(), Error> {
        // SAFETY: `self.0` is a live context allocated for `codec`, and
        // `opts` points at a dictionary pointer (possibly null) we own.
        check("avcodec_open2", unsafe {
            ff::avcodec_open2(self.0, codec, opts)
        })
        .map(|_| ())
    }

    /// The raw context, valid for as long as `self` is.
    pub const fn as_ptr(&self) -> *mut ff::AVCodecContext {
        self.0
    }
}

// SAFETY: an FFmpeg codec context may be used from any thread as long as
// only one uses it at a time, which ownership of this handle ensures.
unsafe impl Send for CodecContext {}

impl Drop for CodecContext {
    fn drop(&mut self) {
        // SAFETY: `self.0` was allocated by avcodec_alloc_context3 and is
        // owned here; avcodec_free_context also closes it if it was opened.
        unsafe { ff::avcodec_free_context(&mut self.0) };
    }
}

/// An `AVFrame`, freed on drop.
pub struct Frame(*mut ff::AVFrame);

impl Frame {
    /// Allocates an empty frame.
    pub fn alloc() -> Result<Self, Error> {
        // SAFETY: av_frame_alloc has no preconditions.
        let frame = unsafe { ff::av_frame_alloc() };
        if frame.is_null() {
            return Err(Error::ffmpeg("av_frame_alloc", ff::AVERROR(ff::ENOMEM)));
        }
        Ok(Self(frame))
    }

    /// The raw frame, valid for as long as `self` is.
    pub const fn as_ptr(&self) -> *mut ff::AVFrame {
        self.0
    }

    /// Releases the buffers the frame references, keeping the frame itself.
    pub fn unref(&mut self) {
        // SAFETY: `self.0` is a live frame owned here.
        unsafe { ff::av_frame_unref(self.0) };
    }
}

// SAFETY: a frame and the reference-counted buffers it points at may move
// between threads; the handle is its only owner.
unsafe impl Send for Frame {}

impl Drop for Frame {
    fn drop(&mut self) {
        // SAFETY: `self.0` was allocated by av_frame_alloc and is owned here.
        unsafe { ff::av_frame_free(&mut self.0) };
    }
}

/// An `AVPacket`, freed on drop.
pub struct Packet(*mut ff::AVPacket);

impl Packet {
    /// Allocates an empty packet.
    pub fn alloc() -> Result<Self, Error> {
        // SAFETY: av_packet_alloc has no preconditions.
        let packet = unsafe { ff::av_packet_alloc() };
        if packet.is_null() {
            return Err(Error::ffmpeg("av_packet_alloc", ff::AVERROR(ff::ENOMEM)));
        }
        Ok(Self(packet))
    }

    /// The raw packet, valid for as long as `self` is.
    pub const fn as_ptr(&self) -> *mut ff::AVPacket {
        self.0
    }

    /// Fills the packet with a reference-counted copy of `data`, padded the
    /// way FFmpeg's bitstream readers require.
    pub fn fill(&mut self, data: &[u8]) -> Result<(), Error> {
        let len = i32::try_from(data.len())
            .map_err(|_| Error::InvalidInput(format!("{}-byte packet", data.len())))?;
        // SAFETY: `self.0` is a live packet; av_new_packet allocates `len`
        // bytes plus zeroed padding, and exactly `len` bytes are copied in.
        unsafe {
            ff::av_packet_unref(self.0);
            check("av_new_packet", ff::av_new_packet(self.0, len))?;
            ptr::copy_nonoverlapping(data.as_ptr(), (*self.0).data, data.len());
        }
        Ok(())
    }

    /// The packet's payload.
    pub fn data(&self) -> &[u8] {
        // SAFETY: `self.0` is a live packet; when it holds data, `data`
        // points at `size` readable bytes that live until the next unref.
        unsafe {
            let p = &*self.0;
            match usize::try_from(p.size) {
                Ok(len) if !p.data.is_null() => std::slice::from_raw_parts(p.data, len),
                _ => &[],
            }
        }
    }

    /// Releases the data the packet references, keeping the packet itself.
    pub fn unref(&mut self) {
        // SAFETY: `self.0` is a live packet owned here.
        unsafe { ff::av_packet_unref(self.0) };
    }
}

// SAFETY: as for `Frame`.
unsafe impl Send for Packet {}

impl Drop for Packet {
    fn drop(&mut self) {
        // SAFETY: `self.0` was allocated by av_packet_alloc and is owned here.
        unsafe { ff::av_packet_free(&mut self.0) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packets_copy_their_payload_with_padding() {
        let mut packet = Packet::alloc().unwrap();
        packet.fill(&[0, 0, 1, 9, 0xF0]).unwrap();
        // SAFETY: a filled packet holds `size` bytes plus zeroed padding.
        let (size, bytes) = unsafe {
            let p = &*packet.as_ptr();
            (p.size, std::slice::from_raw_parts(p.data, 5 + 8))
        };
        assert_eq!(size, 5);
        assert_eq!(bytes, [0, 0, 1, 9, 0xF0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(packet.data(), [0, 0, 1, 9, 0xF0]);
        packet.unref();
        assert_eq!(packet.data(), [0_u8; 0]);
        // SAFETY: an unreferenced packet is still a valid AVPacket.
        assert_eq!(unsafe { (*packet.as_ptr()).size }, 0);
    }

    #[test]
    fn frames_and_contexts_allocate_and_free() {
        let mut frame = Frame::alloc().unwrap();
        frame.unref();
        // SAFETY: looking up a decoder descriptor has no preconditions.
        let codec = unsafe { ff::avcodec_find_decoder(ff::AVCodecID::AV_CODEC_ID_H264) };
        assert!(!codec.is_null());
        let ctx = CodecContext::alloc(codec).unwrap();
        assert!(!ctx.as_ptr().is_null());
    }
}
