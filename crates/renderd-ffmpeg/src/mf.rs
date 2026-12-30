//! Windows' own H.264 encoder.
//!
//! Every edition of Windows with its media features has it, so a PC without
//! a usable encoder on its graphics card shares its screen with this one.
//!
//! FFmpeg wraps the same encoder as `h264_mf`, but cannot switch it to its
//! low-latency mode: it passes the setting as a number, and the encoder only
//! takes a boolean. Outside that mode the encoder works on several pictures
//! at once and returns each one only after it was given four more. A desktop
//! that stops changing sends no more, so its last change stayed inside.

use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::ptr;
use std::sync::OnceLock;

use windows::core::{s, w, Interface, GUID, HRESULT, PCSTR, VARIANT};
use windows::Win32::Foundation::{E_POINTER, HANDLE, HMODULE};
use windows::Win32::Media::MediaFoundation::{
    eAVEncCommonRateControlMode_CBR, eAVEncH264VProfile_Base, eAVScenarioInfo_DisplayRemoting,
    CLSID_MSH264EncoderMFT, CODECAPI_AVEncCommonBufferSize, CODECAPI_AVEncCommonMaxBitRate,
    CODECAPI_AVEncCommonMeanBitRate, CODECAPI_AVEncCommonRateControlMode,
    CODECAPI_AVEncMPVDefaultBPictureCount, CODECAPI_AVEncMPVGOPSize,
    CODECAPI_AVEncVideoForceKeyFrame, CODECAPI_AVLowLatencyMode, CODECAPI_AVScenarioInfo,
    ICodecAPI, IMFMediaBuffer, IMFMediaType, IMFSample, IMFTransform, MFMediaType_Video,
    MFSampleExtension_CleanPoint, MFVideoFormat_H264, MFVideoFormat_NV12,
    MFVideoInterlace_Progressive, MFSTARTUP_LITE, MFT_MESSAGE_COMMAND_DRAIN,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_OF_STREAM,
    MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER, MF_E_TRANSFORM_NEED_MORE_INPUT,
    MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_MPEG2_PROFILE, MF_MT_SUBTYPE, MF_VERSION,
};
use windows::Win32::System::Com::{CoCreateInstance, CoIncrementMTAUsage, CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

use crate::encode::{Output, RateControl};
use crate::nv12::{self, Plane};
use crate::{EncoderConfig, Error};

/// Media Foundation counts time in steps of 100 ns.
const TICKS_PER_SECOND: i64 = 10_000_000;

/// An open encoder.
pub struct H264 {
    platform: &'static Platform,
    encoder: IMFTransform,
    settings: ICodecAPI,
    size: (usize, usize),
    frame_rate: i64,
    /// Where the encoder writes a packet, used again for each one.
    packet: (IMFSample, IMFMediaBuffer),
}

// SAFETY: the encoder and the media objects may be called from any thread of
// the multithreaded apartment, which `Platform::load` keeps alive and every
// thread without an apartment of its own belongs to. Ownership of this handle
// keeps the calls to one thread at a time.
#[allow(clippy::non_send_fields_in_send_ty)]
unsafe impl Send for H264 {}

impl H264 {
    /// Opens the encoder, for a keyframe at least every `keyframe_every`
    /// pictures.
    pub fn open(
        config: &EncoderConfig,
        rate: RateControl,
        keyframe_every: i32,
    ) -> Result<Self, Error> {
        let number = |v: i64| {
            u32::try_from(v).map_err(|_| Error::InvalidInput(format!("{v} is out of range")))
        };
        let platform = Platform::get()?;
        let frames = config.frame_rate.max(1);
        let size = pair(config.width, config.height);
        let frame_rate = pair(frames, 1);
        let bit_rate = number(rate.bit_rate)?;
        // SAFETY: plain calls on live objects, with arguments of the types
        // each setting and attribute is documented to have.
        unsafe {
            let encoder: IMFTransform =
                CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER)?;
            let settings: ICodecAPI = encoder.cast()?;
            // Before the media types, which fix most of these.
            set(&settings, "low latency", &CODECAPI_AVLowLatencyMode, true);
            for (name, id, value) in [
                (
                    "rate control",
                    &CODECAPI_AVEncCommonRateControlMode,
                    eAVEncCommonRateControlMode_CBR.0.unsigned_abs(),
                ),
                // Tuned for text and flat colours.
                (
                    "screen sharing",
                    &CODECAPI_AVScenarioInfo,
                    eAVScenarioInfo_DisplayRemoting.0.unsigned_abs(),
                ),
                ("bitrate", &CODECAPI_AVEncCommonMeanBitRate, bit_rate),
                (
                    "peak bitrate",
                    &CODECAPI_AVEncCommonMaxBitRate,
                    number(rate.max_rate)?,
                ),
                (
                    "buffer size",
                    &CODECAPI_AVEncCommonBufferSize,
                    number(rate.buffer_size.into())?,
                ),
                (
                    "keyframe distance",
                    &CODECAPI_AVEncMPVGOPSize,
                    number(keyframe_every.into())?,
                ),
                ("B-frames", &CODECAPI_AVEncMPVDefaultBPictureCount, 0),
            ] {
                set(&settings, name, id, value);
            }

            let output = platform.media_type(&MFVideoFormat_H264, size, frame_rate)?;
            output.SetUINT32(&MF_MT_AVG_BITRATE, bit_rate)?;
            output.SetUINT32(
                &MF_MT_MPEG2_PROFILE,
                eAVEncH264VProfile_Base.0.unsigned_abs(),
            )?;
            encoder.SetOutputType(0, &output, 0)?;
            let input = platform.media_type(&MFVideoFormat_NV12, size, frame_rate)?;
            encoder.SetInputType(0, &input, 0)?;
            encoder.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            encoder.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            // No packet is larger than the picture it holds.
            let picture = nv12::packed_len(config.width as usize, config.height as usize);
            let wanted = encoder.GetOutputStreamInfo(0)?.cbSize;
            let buffer = platform.buffer(wanted.max(len(picture)?))?;
            let sample = platform.sample()?;
            sample.AddBuffer(&buffer)?;
            Ok(Self {
                platform,
                encoder,
                settings,
                size: (config.width as usize, config.height as usize),
                frame_rate: i64::from(frames),
                packet: (sample, buffer),
            })
        }
    }

    /// Hands in picture number `index`; with `keyframe`, a decoder can start
    /// from it. Numbers go up by one from picture to picture.
    pub fn send(
        &mut self,
        luma: Plane<'_>,
        chroma: Plane<'_>,
        index: i64,
        keyframe: bool,
    ) -> Result<(), Error> {
        let (width, height) = self.size;
        let size = nv12::packed_len(width, height);
        // SAFETY: plain calls on live objects. The buffer was made `size`
        // bytes long, and is locked while it is written.
        unsafe {
            let buffer = self.platform.buffer(len(size)?)?;
            let mut start = ptr::null_mut();
            buffer.Lock(&raw mut start, None, None)?;
            let packed = std::slice::from_raw_parts_mut(start, size);
            let copied = nv12::pack_nv12_into(luma, chroma, width, height, packed);
            buffer.Unlock()?;
            copied?;
            buffer.SetCurrentLength(len(size)?)?;

            let sample = self.platform.sample()?;
            sample.AddBuffer(&buffer)?;
            let at = |index: i64| index * TICKS_PER_SECOND / self.frame_rate;
            sample.SetSampleTime(at(index))?;
            sample.SetSampleDuration(at(index + 1) - at(index))?;
            if keyframe {
                self.settings
                    .SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &VARIANT::from(1_u32))?;
            }
            self.encoder.ProcessInput(0, &sample, 0)?;
        }
        Ok(())
    }

    /// The next finished picture, or `None` while there is none.
    pub fn receive(&mut self) -> Result<Option<Output>, Error> {
        let (sample, buffer) = &self.packet;
        // SAFETY: plain calls on live objects. The encoder borrows the sample
        // for the length of one call, and the buffer is locked while the
        // bytes the encoder says it wrote are read.
        unsafe {
            sample.DeleteAllItems()?;
            buffer.SetCurrentLength(0)?;
            let mut outputs = [MFT_OUTPUT_DATA_BUFFER {
                pSample: ManuallyDrop::new(Some(sample.clone())),
                ..Default::default()
            }];
            let mut status = 0;
            let done = self.encoder.ProcessOutput(0, &mut outputs, &raw mut status);
            let [output] = &mut outputs;
            ManuallyDrop::drop(&mut output.pSample);
            ManuallyDrop::drop(&mut output.pEvents);
            match done {
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => return Ok(None),
                other => other?,
            }

            let (mut start, mut size) = (ptr::null_mut(), 0);
            buffer.Lock(&raw mut start, None, Some(&raw mut size))?;
            let data = std::slice::from_raw_parts(start, size as usize).to_vec();
            buffer.Unlock()?;
            let ticks = sample.GetSampleTime()?;
            Ok(Some(Output {
                data,
                // Only a keyframe has the mark.
                keyframe: sample
                    .GetUINT32(&MFSampleExtension_CleanPoint)
                    .is_ok_and(|mark| mark != 0),
                index: (ticks * self.frame_rate + TICKS_PER_SECOND / 2) / TICKS_PER_SECOND,
            }))
        }
    }

    /// Ends the stream, so that [`Self::receive`] returns whatever is left.
    pub fn end(&mut self) -> Result<(), Error> {
        // SAFETY: plain calls on a live encoder.
        unsafe {
            self.encoder
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.encoder.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        }
        Ok(())
    }
}

/// Changes one encoder setting. An encoder without it still works.
fn set(settings: &ICodecAPI, name: &str, id: &GUID, value: impl Into<VARIANT>) {
    // SAFETY: the encoder reads both during the call only.
    if let Err(e) = unsafe { settings.SetValue(id, &value.into()) } {
        tracing::warn!("Windows' H.264 encoder did not take the {name} setting: {e}");
    }
}

/// Two numbers in one, the way Media Foundation stores sizes and ratios.
fn pair(first: u32, second: u32) -> u64 {
    u64::from(first) << 32 | u64::from(second)
}

/// A length as Media Foundation takes it.
fn len(bytes: usize) -> Result<u32, Error> {
    u32::try_from(bytes).map_err(|_| Error::InvalidInput(format!("{bytes}-byte picture")))
}

/// Makes one Media Foundation object, or a memory buffer of the given size.
type Create = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
type CreateBuffer = unsafe extern "system" fn(u32, *mut *mut c_void) -> HRESULT;
type Startup = unsafe extern "system" fn(u32, u32) -> HRESULT;

/// The Media Foundation functions used here, looked up at run time: the "N"
/// editions of Windows come without the library, and a program linked to it
/// does not even start there.
struct Platform {
    media_type: Create,
    sample: Create,
    buffer: CreateBuffer,
}

impl Platform {
    fn get() -> Result<&'static Self, Error> {
        static PLATFORM: OnceLock<Result<Platform, windows::core::Error>> = OnceLock::new();
        PLATFORM
            .get_or_init(Self::load)
            .as_ref()
            .map_err(|e| Error::Windows(e.clone()))
    }

    /// Loads Media Foundation and starts it, for as long as the process runs.
    fn load() -> windows::core::Result<Self> {
        // SAFETY: the library comes from Windows' own folder and is never
        // unloaded, and the types are the signatures its documentation gives.
        unsafe {
            CoIncrementMTAUsage()?;
            let library = LoadLibraryExW(
                w!("mfplat.dll"),
                HANDLE::default(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )?;
            let platform = Self {
                media_type: function(library, s!("MFCreateMediaType"))?,
                sample: function(library, s!("MFCreateSample"))?,
                buffer: function(library, s!("MFCreateMemoryBuffer"))?,
            };
            let start: Startup = function(library, s!("MFStartup"))?;
            start(MF_VERSION, MFSTARTUP_LITE).ok()?;
            Ok(platform)
        }
    }

    /// A video format of this kind, size and frame rate.
    fn media_type(&self, format: &GUID, size: u64, rate: u64) -> Result<IMFMediaType, Error> {
        // SAFETY: plain calls on a live object.
        unsafe {
            let media_type: IMFMediaType = created(|out| (self.media_type)(out))?;
            media_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            media_type.SetGUID(&MF_MT_SUBTYPE, format)?;
            media_type.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            media_type.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            media_type.SetUINT32(
                &MF_MT_INTERLACE_MODE,
                MFVideoInterlace_Progressive.0.unsigned_abs(),
            )?;
            Ok(media_type)
        }
    }

    fn sample(&self) -> Result<IMFSample, Error> {
        // SAFETY: the function was found in the library and writes one pointer.
        created(|out| unsafe { (self.sample)(out) })
    }

    fn buffer(&self, size: u32) -> Result<IMFMediaBuffer, Error> {
        // SAFETY: as in `sample`.
        created(|out| unsafe { (self.buffer)(size, out) })
    }
}

/// The function called `name` in `library`.
///
/// # Safety
/// `F` must be the type of a pointer to that function.
unsafe fn function<F: Copy>(library: HMODULE, name: PCSTR) -> windows::core::Result<F> {
    let found = GetProcAddress(library, name).ok_or_else(windows::core::Error::from_win32)?;
    // SAFETY: both are function pointers, which are all of one size.
    Ok(unsafe { std::mem::transmute_copy(&found) })
}

/// The object that `create` writes a pointer to.
fn created<T: Interface>(create: impl FnOnce(*mut *mut c_void) -> HRESULT) -> Result<T, Error> {
    let mut object = ptr::null_mut();
    create(&raw mut object).ok()?;
    if object.is_null() {
        return Err(Error::Windows(E_POINTER.into()));
    }
    // SAFETY: a call that succeeded hands over one reference to an object of
    // the kind the function makes, which is `T` for every caller.
    Ok(unsafe { T::from_raw(object) })
}
