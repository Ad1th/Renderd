//! Windows screen capture with Windows Graphics Capture.
//!
//! Windows Graphics Capture (Windows 10 1903 and newer) hands over each new
//! picture of a monitor as a Direct3D 11 texture, on a thread of its own,
//! whenever the screen changes. Each picture is copied into a CPU-readable
//! texture, its rows are packed into a pooled buffer, and the frame goes to
//! the same [`super::sink::FrameSink`] the Linux sources use, which paces
//! it and hands it to the `FFmpeg` encoder.

#![allow(unsafe_code)]

use std::sync::{Arc, Mutex, PoisonError};

use windows::core::{factory, Interface};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{
    Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession,
};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Graphics::SizeInt32;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D, D3D11_CPU_ACCESS_READ,
    D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAPPED_SUBRESOURCE, D3D11_MAP_READ, D3D11_SDK_VERSION,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_STAGING,
};
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Direct3D11::{
    CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess,
};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

use super::pacing::monotonic_ns;
use super::pool::FramePool;
use crate::error::HostError;
use crate::frame::{RawFormat, RawFrame};
use crate::win_display::Monitor;

/// Pictures the capture pool keeps. Two lets Windows draw the next while
/// the host copies the last.
const BUFFERS: i32 = 2;

fn init_err(what: &str, e: &windows::core::Error) -> HostError {
    HostError::Initialization(format!("Windows Graphics Capture: {what} failed: {e}"))
}

/// What the frame callback needs, behind one lock: the callback is the only
/// user, but Windows may call it from more than one thread.
struct Copier {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    /// CPU-readable copy target, re-made when the picture's size changes.
    staging: Option<(ID3D11Texture2D, u32, u32)>,
    pool: FramePool,
    deliver: Box<dyn FnMut(&RawFrame) + Send>,
    /// Size the frame pool was made for.
    pool_size: SizeInt32,
    /// The device the frame pool draws with, for re-making it at a new size.
    winrt_device: IDirect3DDevice,
}

impl Copier {
    fn staging(&mut self, width: u32, height: u32) -> windows::core::Result<ID3D11Texture2D> {
        if let Some((texture, w, h)) = &self.staging {
            if *w == width && *h == height {
                return Ok(texture.clone());
            }
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            #[allow(clippy::cast_sign_loss)]
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut texture = None;
        // SAFETY: `desc` describes a plain staging texture; no initial data.
        unsafe {
            self.device
                .CreateTexture2D(&desc, None, Some(&mut texture))?;
        };
        let texture = texture.ok_or_else(windows::core::Error::empty)?;
        self.staging = Some((texture.clone(), width, height));
        Ok(texture)
    }

    /// Copies `source` out and delivers it as a frame.
    fn copy(&mut self, source: &ID3D11Texture2D) -> windows::core::Result<()> {
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        // SAFETY: `desc` is a writable descriptor.
        unsafe { source.GetDesc(&mut desc) };
        let (width, height) = (desc.Width, desc.Height);
        let staging = self.staging(width, height)?;
        let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
        // SAFETY: both textures belong to this device and have the same
        // size and format; the staging texture is CPU-readable and only
        // mapped here, and unmapped before this returns.
        unsafe {
            self.context.CopyResource(&staging, source);
            self.context
                .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
        }
        let row = width as usize * 4;
        let pitch = mapped.RowPitch as usize;
        if mapped.pData.is_null() || pitch < row {
            // SAFETY: mapped above.
            unsafe { self.context.Unmap(&staging, 0) };
            return Ok(());
        }
        let rows = height as usize;
        let mut buffer = self.pool.take(row * rows);
        // SAFETY: the mapping holds `rows` rows of `pitch` bytes, each with
        // at least `row` bytes of pixels, until Unmap.
        unsafe {
            let base = mapped.pData.cast::<u8>();
            for y in 0..rows {
                buffer.extend_from_slice(std::slice::from_raw_parts(base.add(y * pitch), row));
            }
            self.context.Unmap(&staging, 0);
        }
        let frame = RawFrame {
            width,
            height,
            stride: u32::try_from(row).unwrap_or(u32::MAX),
            // The desktop is opaque; the alpha byte carries nothing.
            format: RawFormat::Bgrx,
            data: self.pool.lend(buffer),
            pts_ns: monotonic_ns(),
        };
        (self.deliver)(&frame);
        Ok(())
    }
}

/// The copier, sendable to the capture thread.
///
/// Direct3D 11 devices are free-threaded, and the immediate context, the
/// one part that is not, is only used by whoever holds the lock around
/// this.
struct Shared(Copier);

// SAFETY: see above; every use goes through `Mutex<Shared>`.
#[allow(clippy::non_send_fields_in_send_ty)]
unsafe impl Send for Shared {}

/// A running capture of one monitor.
pub struct WgcCapture {
    session: GraphicsCaptureSession,
    frame_pool: Direct3D11CaptureFramePool,
    token: windows::Foundation::EventRegistrationToken,
}

impl std::fmt::Debug for WgcCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WgcCapture").finish_non_exhaustive()
    }
}

impl WgcCapture {
    /// Starts capturing `monitor`, handing each new picture to `deliver`.
    ///
    /// # Errors
    /// [`HostError::Initialization`] when Direct3D or Windows Graphics
    /// Capture is not available (Windows before 10 1903, or no GPU driver).
    #[allow(
        clippy::too_many_lines,
        reason = "one setup sequence, in the order Windows needs"
    )]
    pub fn start(
        monitor: &Monitor,
        deliver: impl FnMut(&RawFrame) + Send + 'static,
    ) -> Result<Self, HostError> {
        // SAFETY: initializing WinRT on this thread has no preconditions; a
        // thread that already initialized it gets an error that is ignored.
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };

        if !GraphicsCaptureSession::IsSupported().unwrap_or(false) {
            return Err(HostError::Initialization(
                "Windows Graphics Capture needs Windows 10 version 1903 or newer".into(),
            ));
        }

        let mut device = None;
        let mut context = None;
        // SAFETY: plain device creation with out-pointers to locals.
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                None,
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
        }
        .map_err(|e| init_err("D3D11CreateDevice", &e))?;
        let device: ID3D11Device =
            device.ok_or_else(|| HostError::Initialization("no Direct3D 11 device".into()))?;
        let context: ID3D11DeviceContext =
            context.ok_or_else(|| HostError::Initialization("no Direct3D 11 context".into()))?;

        let dxgi: IDXGIDevice = device.cast().map_err(|e| init_err("IDXGIDevice", &e))?;
        // SAFETY: `dxgi` is a live DXGI device.
        let inspectable = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }
            .map_err(|e| init_err("CreateDirect3D11DeviceFromDXGIDevice", &e))?;
        let winrt_device: IDirect3DDevice = inspectable
            .cast()
            .map_err(|e| init_err("IDirect3DDevice", &e))?;

        let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .map_err(|e| init_err("capture item factory", &e))?;
        // SAFETY: the handle names a monitor that was just enumerated.
        let item: GraphicsCaptureItem = unsafe { interop.CreateForMonitor(monitor.hmonitor()) }
            .map_err(|e| init_err("CreateForMonitor", &e))?;
        let size = item.Size().map_err(|e| init_err("item size", &e))?;

        let frame_pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &winrt_device,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            BUFFERS,
            size,
        )
        .map_err(|e| init_err("frame pool", &e))?;
        let session = frame_pool
            .CreateCaptureSession(&item)
            .map_err(|e| init_err("capture session", &e))?;
        // The viewer draws its own pointer only for the mouse it moves;
        // the host's pointer belongs in the picture.
        let _ = session.SetIsCursorCaptureEnabled(true);
        // Windows 11 can leave out the yellow border around a captured
        // screen; older versions do not have the setting.
        let _ = session.SetIsBorderRequired(false);

        let copier = Arc::new(Mutex::new(Shared(Copier {
            device,
            context,
            staging: None,
            pool: FramePool::default(),
            deliver: Box::new(deliver),
            pool_size: size,
            winrt_device: winrt_device.clone(),
        })));
        let handler_copier = Arc::clone(&copier);
        let handler =
            TypedEventHandler::<Direct3D11CaptureFramePool, windows::core::IInspectable>::new(
                move |pool, _| {
                    let Some(pool) = pool.as_ref() else {
                        return Ok(());
                    };
                    let frame = pool.TryGetNextFrame()?;
                    let picture_size = frame.ContentSize()?;
                    let surface = frame.Surface()?;
                    let access: IDirect3DDxgiInterfaceAccess = surface.cast()?;
                    // SAFETY: the surface of a capture frame is a D3D11 texture.
                    let texture: ID3D11Texture2D = unsafe { access.GetInterface()? };
                    let mut shared = handler_copier
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner);
                    let copier = &mut shared.0;
                    if let Err(e) = copier.copy(&texture) {
                        tracing::debug!("Dropped a captured picture: {e}");
                    }
                    // A monitor that changed size needs a pool of the new size;
                    // the next picture comes at that size.
                    if picture_size.Width != copier.pool_size.Width
                        || picture_size.Height != copier.pool_size.Height
                    {
                        tracing::info!(
                            width = picture_size.Width,
                            height = picture_size.Height,
                            "Captured monitor changed size"
                        );
                        copier.pool_size = picture_size;
                        let device = copier.winrt_device.clone();
                        drop(shared);
                        drop(frame);
                        pool.Recreate(
                            &device,
                            DirectXPixelFormat::B8G8R8A8UIntNormalized,
                            BUFFERS,
                            picture_size,
                        )?;
                    }
                    Ok(())
                },
            );
        let token = frame_pool
            .FrameArrived(&handler)
            .map_err(|e| init_err("FrameArrived", &e))?;
        session
            .StartCapture()
            .map_err(|e| init_err("StartCapture", &e))?;

        tracing::info!(
            device = %monitor.device,
            width = size.Width,
            height = size.Height,
            "Capturing the monitor with Windows Graphics Capture"
        );
        // The pool keeps its own copy of the device, so only the handler's
        // copier needs to live on.
        drop(copier);
        drop(winrt_device);
        Ok(Self {
            session,
            frame_pool,
            token,
        })
    }

    /// Stops capturing; no frame is delivered after this returns.
    #[allow(
        clippy::needless_pass_by_ref_mut,
        reason = "same signature as the Linux sources"
    )]
    pub fn stop(&mut self) {
        let _ = self.frame_pool.RemoveFrameArrived(self.token);
        let _ = self.session.Close();
        let _ = self.frame_pool.Close();
    }
}
