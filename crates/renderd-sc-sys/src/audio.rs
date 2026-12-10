#![allow(unsafe_code)]

//! System audio capture through a dedicated `ScreenCaptureKit` stream.
//!
//! The separate audio-only stream leaves video capture untouched. `ScreenCaptureKit`
//! still requires a video size, so it uses 2x2 at 1 fps and drops the frames.
//! It requests 48 kHz stereo audio, excluding this process's own audio. Like video
//! capture, it requires Screen Recording permission.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc::channel, Mutex};
use std::time::Duration;

use block2::RcBlock;
use core_foundation::base::{CFRelease, CFTypeRef};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{declare_class, msg_send, msg_send_id, ClassType, DeclaredClass, Encode, Encoding};
use objc2_foundation::{NSError, NSObject, NSObjectProtocol};
use objc2_screen_capture_kit::{
    SCStream, SCStreamConfiguration, SCStreamDelegate, SCStreamOutput, SCStreamOutputType,
};

use crate::{ContentFilter, ScError};

#[repr(C)]
#[derive(Clone, Copy)]
struct RawTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

// SAFETY: This has the same fields and Objective-C encoding as CMTime.
unsafe impl Encode for RawTime {
    const ENCODING: Encoding = Encoding::Struct(
        "?",
        &[i64::ENCODING, i32::ENCODING, u32::ENCODING, i64::ENCODING],
    );
}

#[repr(C)]
struct AudioFormat {
    sample_rate: f64,
    format_id: u32,
    flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

#[repr(C)]
struct AudioBuffer {
    channels: u32,
    byte_size: u32,
    data: *const u8,
}

#[repr(C)]
struct AudioBufferList {
    count: u32,
    buffers: [AudioBuffer; 1],
}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMSampleBufferGetFormatDescription(sample: CFTypeRef) -> CFTypeRef;
    fn CMAudioFormatDescriptionGetStreamBasicDescription(format: CFTypeRef) -> *const AudioFormat;
    fn CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
        sample: CFTypeRef,
        needed: *mut usize,
        list: *mut AudioBufferList,
        list_size: usize,
        block_allocator: *const c_void,
        block_memory_allocator: *const c_void,
        flags: u32,
        block: *mut CFTypeRef,
    ) -> i32;
    fn dispatch_queue_create(label: *const i8, attr: *const c_void) -> *mut c_void;
    fn dispatch_release(queue: *mut c_void);
}

type Callback = Box<dyn FnMut(&[i16]) + Send + 'static>;

/// State shared between the output delegate and the stream owner.
pub struct AudioDelegateState {
    callback: Mutex<Callback>,
    stopped: AtomicBool,
    warned: AtomicBool,
    sample_rate: u32,
}

declare_class!(
    /// Receives audio buffers and discards the stream's low-rate video frames.
    pub struct RenderdAudioOutput;

    unsafe impl ClassType for RenderdAudioOutput {
        type Super = NSObject;
        type Mutability = objc2::mutability::InteriorMutable;
        const NAME: &'static str = "RenderdAudioOutput";
    }
    impl DeclaredClass for RenderdAudioOutput {
        type Ivars = AudioDelegateState;
    }
    unsafe impl NSObjectProtocol for RenderdAudioOutput {}
    unsafe impl SCStreamOutput for RenderdAudioOutput {
        #[method(stream:didOutputSampleBuffer:ofType:)]
        unsafe fn output(&self, _stream: &SCStream, sample: CFTypeRef, kind: SCStreamOutputType) {
            if kind != SCStreamOutputType::Audio || sample.is_null() {
                return;
            }
            let state = self.ivars();
            if state.stopped.load(Ordering::SeqCst) {
                return;
            }
            // SAFETY: ScreenCaptureKit supplies a valid sample buffer for this callback.
            let samples = unsafe { read_samples(sample, state.sample_rate) };
            match samples {
                Some(samples) if !samples.is_empty() => {
                    let mut callback = state.callback.lock().unwrap_or_else(|e| e.into_inner());
                    if !state.stopped.load(Ordering::SeqCst) {
                        callback(&samples);
                    }
                }
                None if !state.warned.swap(true, Ordering::Relaxed) => {
                    tracing::warn!("Skipping unsupported or unreadable ScreenCaptureKit audio buffer");
                }
                _ => {}
            }
        }
    }
    unsafe impl SCStreamDelegate for RenderdAudioOutput {}
);

#[derive(Clone, Copy)]
enum SampleFormat {
    Float,
    Signed16,
}

/// Converts planar or interleaved samples to interleaved stereo i16 samples.
/// Reads bytes individually without assuming Core Media data alignment.
fn to_interleaved_i16(
    planes: &[&[u8]],
    channels: usize,
    planar: bool,
    format: SampleFormat,
) -> Option<Vec<i16>> {
    if !(1..=2).contains(&channels) || planes.len() != if planar { channels } else { 1 } {
        return None;
    }
    let size = match format {
        SampleFormat::Float => 4,
        SampleFormat::Signed16 => 2,
    };
    let frame_bytes = size * if planar { 1 } else { channels };
    let frames = planes.first()?.len() / frame_bytes;
    if planes
        .iter()
        .any(|p| p.len() % frame_bytes != 0 || p.len() / frame_bytes != frames)
    {
        return None;
    }
    let mut result = Vec::with_capacity(frames * 2);
    for frame in 0..frames {
        for channel in 0..2 {
            let channel = channel.min(channels - 1);
            let plane = planes[if planar { channel } else { 0 }];
            let offset = (frame * if planar { 1 } else { channels }
                + if planar { 0 } else { channel })
                * size;
            let value = match format {
                SampleFormat::Float => {
                    let f = f32::from_ne_bytes(plane[offset..offset + 4].try_into().ok()?);
                    #[allow(clippy::cast_possible_truncation)]
                    {
                        (f.clamp(-1.0, 1.0) * 32767.0) as i16
                    }
                }
                SampleFormat::Signed16 => {
                    i16::from_ne_bytes(plane[offset..offset + 2].try_into().ok()?)
                }
            };
            result.push(value);
        }
    }
    Some(result)
}

struct RetainedBlock(CFTypeRef);
impl Drop for RetainedBlock {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Core Media returned this block with a retained reference.
            unsafe { CFRelease(self.0) };
        }
    }
}

/// # Safety
/// `sample` must be a valid `CMSampleBuffer` for the duration of this call.
unsafe fn read_samples(sample: CFTypeRef, sample_rate: u32) -> Option<Vec<i16>> {
    // SAFETY: The caller guarantees that sample is valid; the returned description is borrowed.
    let description = unsafe { CMSampleBufferGetFormatDescription(sample) };
    if description.is_null() {
        return None;
    }
    // SAFETY: The sample is an audio sample and the description remains alive with it.
    let format =
        unsafe { CMAudioFormatDescriptionGetStreamBasicDescription(description).as_ref()? };
    let channels = usize::try_from(format.channels).ok()?;
    let planar = format.flags & (1 << 5) != 0;
    let sample_format = if format.flags & 1 != 0 && format.bits == 32 {
        SampleFormat::Float
    } else if format.flags & 1 == 0 && format.flags & (1 << 2) != 0 && format.bits == 16 {
        SampleFormat::Signed16
    } else {
        return None;
    };
    let bytes_per_sample = format.bits / 8;
    let expected_frame_bytes = bytes_per_sample * if planar { 1 } else { format.channels };
    if format.format_id != u32::from_be_bytes(*b"lpcm")
        || format.flags & (1 << 1) != 0
        || format.sample_rate.to_bits() != f64::from(sample_rate).to_bits()
        || !(1..=2).contains(&channels)
        || format.bytes_per_frame != expected_frame_bytes
    {
        return None;
    }
    let mut needed = 0;
    // SAFETY: A null list requests the required allocation size without writing a list.
    let _ = unsafe {
        CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sample,
            &mut needed,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            std::ptr::null(),
            1,
            std::ptr::null_mut(),
        )
    };
    if needed < std::mem::size_of::<AudioBufferList>() {
        return None;
    }
    let mut storage = vec![0usize; needed.div_ceil(std::mem::size_of::<usize>())];
    let list = storage.as_mut_ptr().cast::<AudioBufferList>();
    let mut block = RetainedBlock(std::ptr::null());
    // SAFETY: storage is properly aligned and at least `needed` bytes long; block owns the returned reference.
    let status = unsafe {
        CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sample,
            &mut needed,
            list,
            storage.len() * std::mem::size_of::<usize>(),
            std::ptr::null(),
            std::ptr::null(),
            1,
            &mut block.0,
        )
    };
    if status != 0 {
        return None;
    }
    // SAFETY: A successful Core Media call initialized the list header and its declared buffers.
    let count = unsafe { (*list).count as usize };
    let expected = if planar { channels } else { 1 };
    if count != expected
        || needed
            < std::mem::offset_of!(AudioBufferList, buffers)
                + count * std::mem::size_of::<AudioBuffer>()
    {
        return None;
    }
    // SAFETY: The size and count were checked against the allocated list above.
    let buffers = unsafe {
        std::slice::from_raw_parts(
            std::ptr::addr_of!((*list).buffers).cast::<AudioBuffer>(),
            count,
        )
    };
    let mut planes = Vec::with_capacity(count);
    for buffer in buffers {
        if buffer.data.is_null() || buffer.channels as usize != if planar { 1 } else { channels } {
            return None;
        }
        // SAFETY: Core Media supplies valid bytes for each buffer, kept alive by `block`.
        planes.push(unsafe { std::slice::from_raw_parts(buffer.data, buffer.byte_size as usize) });
    }
    to_interleaved_i16(&planes, channels, planar, sample_format)
}

/// A dedicated system-audio capture stream.
pub struct AudioStream {
    stream: Retained<SCStream>,
    delegate: Retained<RenderdAudioOutput>,
    queue: *mut c_void,
    started: AtomicBool,
}

// SAFETY: SCStream is used through thread-safe asynchronous methods; delegate state is synchronized.
#[allow(clippy::non_send_fields_in_send_ty)]
unsafe impl Send for AudioStream {}

impl AudioStream {
    /// Creates a stream with the requested output sample rate and channel count.
    ///
    /// # Errors
    /// Returns an error if the delegate or stream output cannot be created.
    pub fn new(
        filter: &ContentFilter,
        sample_rate: u32,
        channels: u32,
        callback: Callback,
    ) -> Result<Self, ScError> {
        let rate = isize::try_from(sample_rate)
            .map_err(|_| ScError::StreamFailed("Invalid audio sample rate".into()))?;
        let channel_count = isize::try_from(channels)
            .map_err(|_| ScError::StreamFailed("Invalid audio channel count".into()))?;
        // SAFETY: The configuration is newly allocated and the setters accept these values.
        let config = unsafe {
            let config = SCStreamConfiguration::new();
            config.setWidth(2);
            config.setHeight(2);
            config.setCapturesAudio(true);
            config.setSampleRate(rate);
            config.setChannelCount(channel_count);
            config.setExcludesCurrentProcessAudio(true);
            let _: () = msg_send![&config, setMinimumFrameInterval: RawTime { value: 1, timescale: 1, flags: 1, epoch: 0 }];
            config
        };
        // SAFETY: The delegate is initialized with its ivars before use.
        let delegate: Retained<RenderdAudioOutput> = unsafe {
            let partial = RenderdAudioOutput::alloc().set_ivars(AudioDelegateState {
                callback: Mutex::new(callback),
                stopped: AtomicBool::new(false),
                warned: AtomicBool::new(false),
                sample_rate,
            });
            let result: Option<Retained<RenderdAudioOutput>> = msg_send_id![super(partial), init];
            result.ok_or_else(|| {
                ScError::StreamFailed("Failed to initialize audio delegate".into())
            })?
        };
        // SAFETY: Filter, configuration and delegate remain valid for stream initialization.
        let stream = unsafe {
            SCStream::initWithFilter_configuration_delegate(
                SCStream::alloc(),
                filter.as_objc(),
                &config,
                Some(ProtocolObject::<dyn SCStreamDelegate>::from_ref(&*delegate)),
            )
        };
        // SAFETY: The label is a valid C string and a null attribute creates a serial queue.
        let queue =
            unsafe { dispatch_queue_create(c"dev.renderd.sc-audio".as_ptr(), std::ptr::null()) };
        if queue.is_null() {
            return Err(ScError::StreamFailed("Failed to create audio queue".into()));
        }
        // SAFETY: The created dispatch queue is a valid Objective-C dispatch object for this API.
        let queue_obj = unsafe { &*queue.cast::<NSObject>() };
        let output = ProtocolObject::<dyn SCStreamOutput>::from_ref(&*delegate);
        for kind in [SCStreamOutputType::Audio, SCStreamOutputType::Screen] {
            let mut error: *mut NSError = std::ptr::null_mut();
            // SAFETY: Stream, output and queue are valid; error points to writable storage.
            let added: bool = unsafe {
                msg_send![&stream, addStreamOutput: output, type: kind, sampleHandlerQueue: Some(queue_obj), error: &mut error]
            };
            if !added {
                let message = if error.is_null() {
                    "Failed to add audio stream output".into()
                } else {
                    // SAFETY: A non-null error returned by ScreenCaptureKit is a valid NSError.
                    unsafe { (*error).localizedDescription().to_string() }
                };
                // SAFETY: The queue owns one reference from dispatch_queue_create.
                unsafe { dispatch_release(queue) };
                return Err(ScError::StreamFailed(message));
            }
        }
        Ok(Self {
            stream,
            delegate,
            queue,
            started: AtomicBool::new(false),
        })
    }

    /// Starts capture, waiting for the completion handler.
    ///
    /// # Errors
    /// Returns an error if capture fails or does not start within five seconds.
    pub fn start(&self) -> Result<(), ScError> {
        if self.started.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        self.delegate.ivars().stopped.store(false, Ordering::SeqCst);
        let (tx, rx) = channel();
        let handler = RcBlock::new(move |error: *mut NSError| {
            let result = if error.is_null() {
                Ok(())
            } else {
                // SAFETY: ScreenCaptureKit supplies a valid NSError to its completion handler.
                Err(ScError::StreamFailed(unsafe {
                    (*error).localizedDescription().to_string()
                }))
            };
            let _ = tx.send(result);
        });
        // SAFETY: The stream and completion handler are valid for this asynchronous call.
        unsafe {
            self.stream
                .startCaptureWithCompletionHandler(Some(&handler));
        }
        let result = rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| ScError::StreamFailed("Timed out starting audio capture".into()))
            .and_then(|result| result);
        if result.is_err() {
            self.delegate.ivars().stopped.store(true, Ordering::SeqCst);
            self.started.store(false, Ordering::SeqCst);
        }
        result
    }

    /// Stops capture and waits for any callback in progress to finish.
    ///
    /// # Errors
    /// Returns an error if the stop operation fails or times out.
    pub fn stop(&self) -> Result<(), ScError> {
        let state = self.delegate.ivars();
        state.stopped.store(true, Ordering::SeqCst);
        drop(state.callback.lock().unwrap_or_else(|e| e.into_inner()));
        if !self.started.swap(false, Ordering::SeqCst) {
            return Ok(());
        }
        let (tx, rx) = channel();
        let handler = RcBlock::new(move |error: *mut NSError| {
            let result = if error.is_null() {
                Ok(())
            } else {
                // SAFETY: ScreenCaptureKit supplies a valid NSError to its completion handler.
                Err(ScError::StreamFailed(unsafe {
                    (*error).localizedDescription().to_string()
                }))
            };
            let _ = tx.send(result);
        });
        // SAFETY: The stream and completion handler are valid for this asynchronous call.
        unsafe {
            self.stream.stopCaptureWithCompletionHandler(Some(&handler));
        }
        rx.recv_timeout(Duration::from_secs(3))
            .map_err(|_| ScError::StreamFailed("Timed out stopping audio capture".into()))?
    }
}

impl Drop for AudioStream {
    fn drop(&mut self) {
        let _ = self.stop();
        // SAFETY: The queue is owned by this stream and was created with a +1 reference.
        unsafe { dispatch_release(self.queue) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn floats(values: &[f32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_ne_bytes()).collect()
    }
    fn ints(values: &[i16]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_ne_bytes()).collect()
    }

    #[test]
    fn converts_planar_stereo_and_clamps() {
        let left = floats(&[0.5, -2.0]);
        let right = floats(&[-0.5, 2.0]);
        assert_eq!(
            to_interleaved_i16(&[&left, &right], 2, true, SampleFormat::Float),
            Some(vec![16383, -16383, -32767, 32767])
        );
    }
    #[test]
    fn duplicates_mono() {
        let mono = floats(&[1.0, -1.0]);
        assert_eq!(
            to_interleaved_i16(&[&mono], 1, true, SampleFormat::Float),
            Some(vec![32767, 32767, -32767, -32767])
        );
    }
    #[test]
    fn converts_interleaved_float() {
        let input = floats(&[0.0, 1.0, -1.0, 0.5]);
        assert_eq!(
            to_interleaved_i16(&[&input], 2, false, SampleFormat::Float),
            Some(vec![0, 32767, -32767, 16383])
        );
    }
    #[test]
    fn preserves_i16() {
        let input = ints(&[i16::MIN, i16::MAX, 42, -42]);
        assert_eq!(
            to_interleaved_i16(&[&input], 2, false, SampleFormat::Signed16),
            Some(vec![i16::MIN, i16::MAX, 42, -42])
        );
    }
}
