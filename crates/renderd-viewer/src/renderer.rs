//! Graphics renderer abstraction for swapchain management and frame presentation.

use crate::decoder::{DecodedFrame, PixelFormat};
use crate::error::ViewerError;
use std::fmt::Debug;

/// Surface dimensions for rendering viewport in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ViewportSize {
    /// Viewport width in physical pixels.
    pub width: u32,
    /// Viewport height in physical pixels.
    pub height: u32,
}

/// Trait abstraction for graphics renderers (e.g. `Direct3D12`, Vulkan, or Mock).
pub trait Renderer: Send + Sync {
    /// Attaches a native `winit` window to the renderer for software or hardware presentation.
    ///
    /// # Errors
    /// Returns [`ViewerError::Renderer`] if attaching window surface fails.
    fn attach_window(
        &mut self,
        _window: std::sync::Arc<winit::window::Window>,
    ) -> Result<(), ViewerError> {
        Ok(())
    }

    /// Initializes the graphics rendering context and swapchain for the window surface.
    ///
    /// # Errors
    /// Returns [`ViewerError::Renderer`] if graphics API initialization fails.
    fn initialize(&mut self, initial_size: ViewportSize) -> Result<(), ViewerError>;

    /// Handles window or viewport resize events, re-creating swapchain buffers as necessary.
    ///
    /// # Errors
    /// Returns [`ViewerError::Renderer`] if swapchain resize fails.
    fn resize(&mut self, new_size: ViewportSize) -> Result<(), ViewerError>;

    /// Renders an uncompressed [`DecodedFrame`] to the current back buffer.
    ///
    /// # Errors
    /// Returns [`ViewerError::Renderer`] if rendering fails.
    fn render_frame(&mut self, frame: &DecodedFrame) -> Result<(), ViewerError>;

    /// Presents the rendered back buffer to the display swapchain with vertical synchronization.
    ///
    /// # Errors
    /// Returns [`ViewerError::Renderer`] if presentation fails.
    fn present(&mut self) -> Result<(), ViewerError>;

    /// Sets a small BGRA picture to draw over the middle of every frame from
    /// the next [`Self::render_frame`] on, or removes it.
    fn set_overlay(&mut self, _picture: Option<DecodedFrame>) {}

    /// Shuts down the graphics renderer and releases GPU resources.
    ///
    /// # Errors
    /// Returns [`ViewerError::Renderer`] if shutdown fails.
    fn shutdown(&mut self) -> Result<(), ViewerError>;
}

static SOFT_RENDER_LOG_COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Copies the overlay picture over the middle of a `width` x `height` buffer,
/// or does nothing when it does not fit.
fn blit_overlay(overlay: &DecodedFrame, dest: &mut [u32], width: u32, height: u32) {
    let size = (overlay.width, overlay.height);
    let Some((x, y)) = crate::ui::overlay::centred(size, (width, height)) else {
        return;
    };
    let rows = overlay.buffer.chunks_exact(size.0 as usize * 4);
    for (row, dest_row) in rows.zip(dest.chunks_exact_mut(width as usize).skip(y as usize)) {
        for (d, s) in dest_row[x as usize..].iter_mut().zip(row.chunks_exact(4)) {
            *d = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
        }
    }
}

/// Nearest-neighbour scale of a BGRA frame into a sub-rectangle of `dest`.
///
/// Split out of `render_frame` so the 1:1 fast path stays a single tight loop; this
/// runs only when the window is not the exact size of the streamed framebuffer.
#[allow(clippy::too_many_arguments)]
fn scale_bgra(
    src: &[u8],
    dest: &mut [u32],
    frame_w: u32,
    frame_h: u32,
    target_w: u32,
    dst_x: u32,
    dst_y: u32,
    dst_w: u32,
    dst_h: u32,
) {
    let (fw, fh) = (frame_w as usize, frame_h as usize);
    let (tw, dx, dy) = (target_w as usize, dst_x as usize, dst_y as usize);
    for row in 0..dst_h as usize {
        let src_row = (row * fh) / dst_h as usize;
        let dst_row_base = (dy + row) * tw + dx;
        let src_row_base = src_row * fw;
        for col in 0..dst_w as usize {
            let src_col = (col * fw) / dst_w as usize;
            let s = (src_row_base + src_col) * 4;
            dest[dst_row_base + col] =
                u32::from_le_bytes([src[s], src[s + 1], src[s + 2], src[s + 3]]);
        }
    }
}

/// Converts a full-resolution NV12 frame to BGRA in `dest`, one to one — no
/// scaling, no letterboxing.
///
/// Pulled out of `render_frame` so it can be exercised directly in a unit test,
/// same as `scale_nv12`; `softbuffer::Surface` needs a live window handle a test
/// cannot create headlessly, so `render_frame` itself is not directly testable.
fn convert_nv12_1to1(
    y_plane: &[u8],
    uv_plane: &[u8],
    uv_width: usize,
    frame_w: usize,
    frame_h: usize,
    dest: &mut [u32],
) {
    for row in 0..frame_h {
        let uv_row_base = (row / 2) * uv_width;
        let y_row_base = row * frame_w;
        let dst_row = &mut dest[y_row_base..y_row_base + frame_w];
        let y_row = &y_plane[y_row_base..y_row_base + frame_w];

        // Process horizontally adjacent pixels in pairs — 4:2:0 chroma means
        // every pair shares one (Cb, Cr) sample, so this halves the
        // chroma-term multiplications in what is the hottest loop in the
        // software render path.
        let mut col = 0usize;
        let mut pairs = dst_row.chunks_exact_mut(2);
        for chunk in &mut pairs {
            let uv_offset = uv_row_base + col;
            let (o0, o1) = chunk.split_at_mut(1);
            nv12_pair_to_bgra(
                y_row[col],
                y_row[col + 1],
                uv_plane[uv_offset],
                uv_plane[uv_offset + 1],
                &mut o0[0],
                &mut o1[0],
            );
            col += 2;
        }
        // Odd frame width: one trailing pixel shares the last chroma sample
        // with no partner to pair it with.
        if let [last] = pairs.into_remainder() {
            let uv_offset = uv_row_base + col;
            nv12_to_bgra(
                y_row[col],
                uv_plane[uv_offset],
                uv_plane[uv_offset + 1],
                last,
            );
        }
    }
}

/// Nearest-neighbour scale of an NV12 frame into a sub-rectangle of `dest`,
/// converting to BGRA as it goes.
#[allow(clippy::too_many_arguments)]
fn scale_nv12(
    y_plane: &[u8],
    uv_plane: &[u8],
    uv_width: usize,
    dest: &mut [u32],
    frame_w: u32,
    frame_h: u32,
    target_w: u32,
    dst_x: u32,
    dst_y: u32,
    dst_w: u32,
    dst_h: u32,
) {
    let (fw, fh) = (frame_w as usize, frame_h as usize);
    let (tw, dx, dy) = (target_w as usize, dst_x as usize, dst_y as usize);
    for row in 0..dst_h as usize {
        let src_row = (row * fh) / dst_h as usize;
        let dst_row_base = (dy + row) * tw + dx;
        let uv_row_base = (src_row / 2) * uv_width;
        let y_row_base = src_row * fw;
        for col in 0..dst_w as usize {
            let src_col = (col * fw) / dst_w as usize;
            let uv_offset = uv_row_base + (src_col & !1);
            nv12_to_bgra(
                y_plane[y_row_base + src_col],
                uv_plane[uv_offset],
                uv_plane[uv_offset + 1],
                &mut dest[dst_row_base + col],
            );
        }
    }
}

// BT.709 limited-range (16-235) YUV->RGB coefficients in 16.16 fixed point, shared by
// both the per-pixel and per-pixel-pair conversion below. This is how the host tags
// its stream (`ScreenCaptureKit` `420v` capture, BT.709 matrix); decoding it as
// full-range BT.601 lifted every black to grey, dimmed every white and shifted hues.
/// 255/219 << 16: stretches limited-range luma to full range.
pub(crate) const YUV_Y_SCALE: i32 = 76_309;
/// 1.792741 << 16
pub(crate) const YUV_R_CR: i32 = 117_489;
/// 0.213249 << 16
pub(crate) const YUV_G_CB: i32 = 13_975;
/// 0.532909 << 16
pub(crate) const YUV_G_CR: i32 = 34_925;
/// 2.112402 << 16
pub(crate) const YUV_B_CB: i32 = 138_438;
/// 0.5 in 16.16 fixed point — added before the final `>> 16` so the divide rounds
/// to the nearest integer instead of always truncating toward zero. A plain
/// right-shift is a floor, which biased every reconstructed pixel darker by up to
/// one full level on every channel, every frame; harmless in isolation, but it
/// compounds with compression noise and makes fine detail — scrolling text most of
/// all — read as duller and muddier than the source.
const YUV_HALF: i32 = 1 << 15;

/// Converts one NV12 pixel to a `0RGB` word, writing it into `out`.
///
/// Returns 1 if the resulting pixel has any colour, 0 if it is pure black; the caller
/// uses this to report how much of a frame was non-blank.
///
/// Uses BT.709 limited-range coefficients in 16.16 fixed point. This runs once per pixel
/// per frame — over two million times per frame at 1080p — so the scalar float form it
/// replaces dominated the frame budget on the software path. Where two horizontally
/// adjacent pixels share one chroma sample (true for every pair in 4:2:0), prefer
/// [`nv12_pair_to_bgra`], which computes the chroma terms once instead of twice.
#[inline]
pub(crate) fn nv12_to_bgra(luma: u8, chroma_b: u8, chroma_r: u8, out: &mut u32) -> u8 {
    let luma = (i32::from(luma) - 16) * YUV_Y_SCALE;
    let chroma_b = i32::from(chroma_b) - 128;
    let chroma_r = i32::from(chroma_r) - 128;

    let red = ((luma + YUV_R_CR * chroma_r + YUV_HALF) >> 16).clamp(0, 255);
    let green = ((luma - YUV_G_CB * chroma_b - YUV_G_CR * chroma_r + YUV_HALF) >> 16).clamp(0, 255);
    let blue = ((luma + YUV_B_CB * chroma_b + YUV_HALF) >> 16).clamp(0, 255);

    #[allow(clippy::cast_sign_loss)]
    let pixel = 0xFF00_0000 | ((red as u32) << 16) | ((green as u32) << 8) | (blue as u32);
    *out = pixel;
    u8::from(pixel & 0x00FF_FFFF != 0)
}

/// Converts two horizontally adjacent NV12 pixels that share one chroma sample —
/// true for every pixel pair in 4:2:0 — to two `0RGB` words in one call.
///
/// The three chroma-derived terms in the BT.709 matrix depend only on `(chroma_b,
/// chroma_r)`, which is identical for both pixels of the pair; computing them once
/// here instead of once per pixel removes three of the six fixed-point
/// multiplications from what is the hottest loop in the software render path —
/// roughly half the multiply work for the same two pixels.
#[inline]
fn nv12_pair_to_bgra(
    luma0: u8,
    luma1: u8,
    chroma_b: u8,
    chroma_r: u8,
    out0: &mut u32,
    out1: &mut u32,
) {
    let chroma_b = i32::from(chroma_b) - 128;
    let chroma_r = i32::from(chroma_r) - 128;

    let r_term = YUV_R_CR * chroma_r + YUV_HALF;
    let g_term = -YUV_G_CB * chroma_b - YUV_G_CR * chroma_r + YUV_HALF;
    let b_term = YUV_B_CB * chroma_b + YUV_HALF;

    for (luma, out) in [(luma0, out0), (luma1, out1)] {
        let luma = (i32::from(luma) - 16) * YUV_Y_SCALE;
        let red = ((luma + r_term) >> 16).clamp(0, 255);
        let green = ((luma + g_term) >> 16).clamp(0, 255);
        let blue = ((luma + b_term) >> 16).clamp(0, 255);

        #[allow(clippy::cast_sign_loss)]
        let pixel = 0xFF00_0000 | ((red as u32) << 16) | ((green as u32) << 8) | (blue as u32);
        *out = pixel;
    }
}

/// Computes destination rectangle `(dst_x, dst_y, dst_w, dst_h)` preserving source aspect ratio.
///
/// Ensures 100% of the remote framebuffer is displayed without horizontal or vertical cropping.
#[must_use]
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub fn compute_aspect_fit_rect(
    frame_w: u32,
    frame_h: u32,
    target_w: u32,
    target_h: u32,
) -> (u32, u32, u32, u32) {
    let frame_w = frame_w.max(1);
    let frame_h = frame_h.max(1);
    let target_w = target_w.max(1);
    let target_h = target_h.max(1);

    let scale_x = f64::from(target_w) / f64::from(frame_w);
    let scale_y = f64::from(target_h) / f64::from(frame_h);
    let scale = scale_x.min(scale_y);

    let dst_w = ((f64::from(frame_w) * scale).round() as u32).clamp(1, target_w);
    let dst_h = ((f64::from(frame_h) * scale).round() as u32).clamp(1, target_h);
    let dst_x = (target_w.saturating_sub(dst_w)) / 2;
    let dst_y = (target_h.saturating_sub(dst_h)) / 2;

    (dst_x, dst_y, dst_w, dst_h)
}

/// Software surface renderer using `softbuffer` for cross-platform pixel presentation.
pub struct SoftRenderer {
    surface: std::sync::Mutex<
        Option<
            softbuffer::Surface<
                std::sync::Arc<winit::window::Window>,
                std::sync::Arc<winit::window::Window>,
            >,
        >,
    >,
    initialized: bool,
    size: ViewportSize,
    overlay: Option<DecodedFrame>,
}

impl Debug for SoftRenderer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SoftRenderer")
            .field("initialized", &self.initialized)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

impl Default for SoftRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl SoftRenderer {
    /// Creates a new [`SoftRenderer`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            surface: std::sync::Mutex::new(None),
            initialized: false,
            size: ViewportSize {
                width: 0,
                height: 0,
            },
            overlay: None,
        }
    }
}

impl Renderer for SoftRenderer {
    fn attach_window(
        &mut self,
        window: std::sync::Arc<winit::window::Window>,
    ) -> Result<(), ViewerError> {
        let context = softbuffer::Context::new(window.clone()).map_err(|e| {
            ViewerError::Renderer(format!("Failed to create softbuffer context: {e}"))
        })?;
        let surface = softbuffer::Surface::new(&context, window).map_err(|e| {
            ViewerError::Renderer(format!("Failed to create softbuffer surface: {e}"))
        })?;
        if let Ok(mut guard) = self.surface.lock() {
            *guard = Some(surface);
        }
        Ok(())
    }

    fn initialize(&mut self, initial_size: ViewportSize) -> Result<(), ViewerError> {
        self.size = initial_size;
        self.initialized = true;
        tracing::info!(
            width = initial_size.width,
            height = initial_size.height,
            "SoftRenderer initialized successfully"
        );
        Ok(())
    }

    fn resize(&mut self, new_size: ViewportSize) -> Result<(), ViewerError> {
        self.size = new_size;
        Ok(())
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::suboptimal_flops,
        clippy::too_many_lines
    )]
    fn render_frame(&mut self, frame: &DecodedFrame) -> Result<(), ViewerError> {
        if !self.initialized {
            return Err(ViewerError::Renderer(
                "Renderer not initialized".to_string(),
            ));
        }

        let Ok(mut guard) = self.surface.lock() else {
            return Ok(());
        };
        let Some(surface) = guard.as_mut() else {
            return Ok(());
        };

        let target_w = if self.size.width > 0 {
            self.size.width
        } else {
            frame.width.max(1)
        };
        let target_h = if self.size.height > 0 {
            self.size.height
        } else {
            frame.height.max(1)
        };

        let (Some(w), Some(h)) = (
            std::num::NonZeroU32::new(target_w),
            std::num::NonZeroU32::new(target_h),
        ) else {
            return Ok(());
        };
        let _ = surface.resize(w, h);

        let Ok(mut buffer) = surface.buffer_mut() else {
            return Ok(());
        };

        let src = &frame.buffer;
        let dest: &mut [u32] = &mut buffer;
        let total_dest_pixels = (target_w * target_h) as usize;
        if dest.len() < total_dest_pixels {
            return Ok(());
        }

        let frame_w = frame.width.max(1);
        let frame_h = frame.height.max(1);

        let (dst_x, dst_y, dst_w, dst_h) =
            compute_aspect_fit_rect(frame_w, frame_h, target_w, target_h);

        // The common case with the host's extend-display mode: the window is exactly
        // the size of the streamed framebuffer, so there is no scaling and no
        // letterbox — just a format conversion straight into the presentation buffer.
        let is_1to1 = dst_w == frame_w
            && dst_h == frame_h
            && dst_x == 0
            && dst_y == 0
            && target_w == frame_w
            && target_h == frame_h;

        if !is_1to1 && (dst_w < target_w || dst_h < target_h) {
            dest[..total_dest_pixels].fill(0xFF00_0000);
        }

        match frame.format {
            PixelFormat::Bgra8 => {
                let num_src_pixels = (frame_w as usize) * (frame_h as usize);
                if src.len() >= num_src_pixels * 4 {
                    if is_1to1 {
                        // BGRA bytes in memory are [B, G, R, A]; read little-endian and
                        // the u32 is already 0xAARRGGBB, exactly softbuffer's layout.
                        // One tight, auto-vectorised loop instead of four shifts per pixel.
                        for (d, s) in dest[..num_src_pixels].iter_mut().zip(src.chunks_exact(4)) {
                            *d = u32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                        }
                    } else {
                        scale_bgra(
                            src, dest, frame_w, frame_h, target_w, dst_x, dst_y, dst_w, dst_h,
                        );
                    }
                }
            }
            PixelFormat::Nv12 | PixelFormat::P010 => {
                let y_len = (frame_w as usize) * (frame_h as usize);
                let uv_width = (frame_w as usize).div_ceil(2) * 2;
                let uv_rows = (frame_h as usize).div_ceil(2);
                let uv_len = uv_rows * uv_width;

                if src.len() >= y_len + uv_len {
                    let y_plane = &src[..y_len];
                    let uv_plane = &src[y_len..y_len + uv_len];

                    if is_1to1 {
                        convert_nv12_1to1(
                            y_plane,
                            uv_plane,
                            uv_width,
                            frame_w as usize,
                            frame_h as usize,
                            dest,
                        );
                    } else {
                        scale_nv12(
                            y_plane, uv_plane, uv_width, dest, frame_w, frame_h, target_w, dst_x,
                            dst_y, dst_w, dst_h,
                        );
                    }
                }
            }
        }

        if let Some(overlay) = &self.overlay {
            blit_overlay(overlay, &mut dest[..total_dest_pixels], target_w, target_h);
        }

        let count = SOFT_RENDER_LOG_COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if count <= 3 || count % 600 == 0 {
            tracing::info!(
                count = count,
                format = ?frame.format,
                frame = ?(frame_w, frame_h),
                viewport = ?(target_w, target_h),
                scaled = !is_1to1,
                "RENDER: SoftRenderer presented frame"
            );
        }

        let _ = buffer.present();
        Ok(())
    }

    fn set_overlay(&mut self, picture: Option<DecodedFrame>) {
        self.overlay = picture;
    }

    fn present(&mut self) -> Result<(), ViewerError> {
        if !self.initialized {
            return Err(ViewerError::Renderer(
                "Renderer not initialized".to_string(),
            ));
        }
        Ok(())
    }

    fn shutdown(&mut self) -> Result<(), ViewerError> {
        self.initialized = false;
        if let Ok(mut guard) = self.surface.lock() {
            *guard = None;
        }
        Ok(())
    }
}

/// Null / Mock implementation of [`Renderer`] for testing and headless execution.
#[derive(Debug, Default)]
pub struct NullRenderer {
    initialized: bool,
    size: ViewportSize,
}

impl NullRenderer {
    /// Creates a new [`NullRenderer`].
    #[must_use]
    pub const fn new() -> Self {
        Self {
            initialized: false,
            size: ViewportSize {
                width: 0,
                height: 0,
            },
        }
    }

    /// Checks if the renderer is initialized.
    #[must_use]
    pub const fn is_initialized(&self) -> bool {
        self.initialized
    }

    /// Returns current viewport size.
    #[must_use]
    pub const fn viewport_size(&self) -> ViewportSize {
        self.size
    }
}

impl Renderer for NullRenderer {
    fn initialize(&mut self, initial_size: ViewportSize) -> Result<(), ViewerError> {
        self.size = initial_size;
        self.initialized = true;
        Ok(())
    }

    fn resize(&mut self, new_size: ViewportSize) -> Result<(), ViewerError> {
        self.size = new_size;
        Ok(())
    }

    fn render_frame(&mut self, _frame: &DecodedFrame) -> Result<(), ViewerError> {
        if !self.initialized {
            return Err(ViewerError::Renderer(
                "Renderer not initialized".to_string(),
            ));
        }
        Ok(())
    }

    fn present(&mut self) -> Result<(), ViewerError> {
        if !self.initialized {
            return Err(ViewerError::Renderer(
                "Renderer not initialized".to_string(),
            ));
        }
        Ok(())
    }

    fn shutdown(&mut self) -> Result<(), ViewerError> {
        self.initialized = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_overlay_covers_only_the_middle() {
        let overlay = DecodedFrame {
            frame_id: 0,
            pts_ns: 0,
            width: 2,
            height: 1,
            format: PixelFormat::Bgra8,
            buffer: vec![1, 2, 3, 0xFF, 4, 5, 6, 0xFF],
            decode_duration: std::time::Duration::ZERO,
            gpu: None,
        };
        let mut dest = vec![0u32; 4 * 3];
        blit_overlay(&overlay, &mut dest, 4, 3);
        let mut expected = vec![0u32; 4 * 3];
        expected[5] = 0xFF03_0201;
        expected[6] = 0xFF06_0504;
        assert_eq!(dest, expected);

        let mut narrow = vec![0u32; 3];
        blit_overlay(&overlay, &mut narrow, 1, 3);
        assert_eq!(narrow, vec![0u32; 3]);
    }

    #[test]
    fn test_null_renderer_lifecycle() {
        let mut renderer = NullRenderer::new();
        assert!(!renderer.is_initialized());
        assert!(renderer.present().is_err());

        let sz = ViewportSize {
            width: 1920,
            height: 1080,
        };
        renderer.initialize(sz).unwrap();
        assert!(renderer.is_initialized());
        assert_eq!(renderer.viewport_size(), sz);

        let new_sz = ViewportSize {
            width: 2560,
            height: 1440,
        };
        renderer.resize(new_sz).unwrap();
        assert_eq!(renderer.viewport_size(), new_sz);

        assert!(renderer.present().is_ok());
        renderer.shutdown().unwrap();
        assert!(!renderer.is_initialized());
    }

    /// The fixed-point BT.709 limited-range conversion must agree with the float form.
    #[test]
    fn test_nv12_to_bgra_matches_float_reference() {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::suboptimal_flops
        )]
        fn reference(luma: u8, chroma_b: u8, chroma_r: u8) -> (u32, u32, u32) {
            let luma = (f32::from(luma) - 16.0) * (255.0 / 219.0);
            let chroma_b = f32::from(chroma_b) - 128.0;
            let chroma_r = f32::from(chroma_r) - 128.0;
            (
                (luma + 1.792_741 * chroma_r).clamp(0.0, 255.0) as u32,
                (luma - 0.213_249 * chroma_b - 0.532_909 * chroma_r).clamp(0.0, 255.0) as u32,
                (luma + 2.112_402 * chroma_b).clamp(0.0, 255.0) as u32,
            )
        }

        for luma in (0..=255u8).step_by(17) {
            for chroma_b in (0..=255u8).step_by(51) {
                for chroma_r in (0..=255u8).step_by(51) {
                    let mut out = 0u32;
                    nv12_to_bgra(luma, chroma_b, chroma_r, &mut out);
                    let got = ((out >> 16) & 0xFF, (out >> 8) & 0xFF, out & 0xFF);
                    let want = reference(luma, chroma_b, chroma_r);
                    assert!(
                        got.0.abs_diff(want.0) <= 1
                            && got.1.abs_diff(want.1) <= 1
                            && got.2.abs_diff(want.2) <= 1,
                        "luma={luma} cb={chroma_b} cr={chroma_r}: got {got:?} want {want:?}"
                    );
                    assert_eq!(out >> 24, 0xFF, "alpha must be opaque");
                }
            }
        }
    }

    /// Limited-range black (16) and white (235) must land on 0 and 255, not on
    /// grey: that was the whole point of leaving full-range BT.601.
    #[test]
    fn test_nv12_to_bgra_limited_range_black_and_white() {
        let mut out = 0u32;
        assert_eq!(nv12_to_bgra(16, 128, 128, &mut out), 0);
        assert_eq!(out & 0x00FF_FFFF, 0);

        assert_eq!(nv12_to_bgra(235, 128, 128, &mut out), 1);
        assert_eq!(out & 0x00FF_FFFF, 0x00FF_FFFF);

        // Below black clamps instead of wrapping.
        assert_eq!(nv12_to_bgra(0, 128, 128, &mut out), 0);
        assert_eq!(out & 0x00FF_FFFF, 0);
    }

    /// The pair fast path must produce byte-identical output to the per-pixel
    /// function it replaces — the whole point is that it is a pure speed
    /// optimization, not a different (even if close) approximation.
    #[test]
    fn test_nv12_pair_matches_per_pixel_exactly() {
        for luma0 in (0..=255u8).step_by(13) {
            for luma1 in (0..=255u8).step_by(23) {
                for chroma_b in (0..=255u8).step_by(37) {
                    for chroma_r in (0..=255u8).step_by(41) {
                        let mut want0 = 0u32;
                        let mut want1 = 0u32;
                        nv12_to_bgra(luma0, chroma_b, chroma_r, &mut want0);
                        nv12_to_bgra(luma1, chroma_b, chroma_r, &mut want1);

                        let mut got0 = 0u32;
                        let mut got1 = 0u32;
                        nv12_pair_to_bgra(luma0, luma1, chroma_b, chroma_r, &mut got0, &mut got1);

                        assert_eq!(
                            (got0, got1),
                            (want0, want1),
                            "luma0={luma0} luma1={luma1} cb={chroma_b} cr={chroma_r}"
                        );
                    }
                }
            }
        }
    }

    /// `convert_nv12_1to1`, exercised directly since `render_frame` itself needs a
    /// live window. Covers an odd width so the pair loop's remainder branch runs,
    /// and checks every pixel against the per-pixel reference function.
    #[test]
    fn test_convert_nv12_1to1_odd_width_matches_reference() {
        let (width, height) = (7usize, 3usize);
        let uv_width = width.div_ceil(2) * 2;
        let uv_rows = height.div_ceil(2);
        let y_len = width * height;
        let uv_len = uv_rows * uv_width;

        let mut y_plane = vec![0u8; y_len];
        for (i, y) in y_plane.iter_mut().enumerate() {
            *y = u8::try_from((i * 29) % 256).unwrap();
        }
        let mut uv_plane = vec![0u8; uv_len];
        for (i, c) in uv_plane.iter_mut().enumerate() {
            *c = u8::try_from((i * 53 + 17) % 256).unwrap();
        }

        let mut dest = vec![0u32; y_len];
        convert_nv12_1to1(&y_plane, &uv_plane, uv_width, width, height, &mut dest);

        for row in 0..height {
            let uv_row_base = (row / 2) * uv_width;
            for col in 0..width {
                let uv_offset = uv_row_base + (col & !1);
                let mut want = 0u32;
                nv12_to_bgra(
                    y_plane[row * width + col],
                    uv_plane[uv_offset],
                    uv_plane[uv_offset + 1],
                    &mut want,
                );
                assert_eq!(
                    dest[row * width + col],
                    want,
                    "mismatch at row {row} col {col}"
                );
            }
        }
    }

    /// An odd-sized NV12 frame must render without indexing past the chroma plane.
    /// The UV plane of an odd-width frame is padded to an even width, and an odd-height
    /// frame still carries a final half-height chroma row.
    #[test]
    fn test_odd_dimension_nv12_frame_is_within_bounds() {
        let (width, height) = (5usize, 3usize);
        let uv_width = width.div_ceil(2) * 2;
        let uv_rows = height.div_ceil(2);
        let y_len = width * height;
        let uv_len = uv_rows * uv_width;

        let src = vec![128u8; y_len + uv_len];
        let mut dest = vec![0u32; y_len];

        for row in 0..height {
            let uv_row_base = (row / 2) * uv_width;
            for col in 0..width {
                let y_idx = row * width + col;
                let uv_offset = uv_row_base + (col & !1);
                assert!(
                    y_len + uv_offset + 1 < src.len(),
                    "chroma read at row {row} col {col} is out of bounds"
                );
                nv12_to_bgra(
                    src[y_idx],
                    src[y_len + uv_offset],
                    src[y_len + uv_offset + 1],
                    &mut dest[y_idx],
                );
            }
        }
    }

    #[test]
    fn test_soft_renderer_uninitialized_error() {
        let mut renderer = SoftRenderer::new();
        let frame = DecodedFrame {
            frame_id: 1,
            pts_ns: 0,
            width: 100,
            height: 100,
            format: PixelFormat::Bgra8,
            buffer: vec![255u8; 40000],
            decode_duration: std::time::Duration::from_millis(1),
            gpu: None,
        };

        assert!(renderer.render_frame(&frame).is_err());
        assert!(renderer.present().is_err());
    }

    #[test]
    fn test_compute_aspect_fit_rect() {
        // 1:1 perfect match
        assert_eq!(
            compute_aspect_fit_rect(1920, 1080, 1920, 1080),
            (0, 0, 1920, 1080)
        );

        // Scaled down proportionally (720p window)
        assert_eq!(
            compute_aspect_fit_rect(1920, 1080, 1280, 720),
            (0, 0, 1280, 720)
        );

        // 16:10 screen (1920x1200) -> letterboxed top & bottom by 60px, full 1920 width visible
        assert_eq!(
            compute_aspect_fit_rect(1920, 1080, 1920, 1200),
            (0, 60, 1920, 1080)
        );

        // Ultrawide screen (3440x1440) -> pillarboxed left & right, full 1440 height visible
        let (x, y, w, h) = compute_aspect_fit_rect(1920, 1080, 3440, 1440);
        assert_eq!(y, 0);
        assert_eq!(h, 1440);
        assert_eq!(w, 2560);
        assert_eq!(x, (3440 - 2560) / 2);

        // 125% DPI client area (1536x864) -> exact 16:9 scale, 0 letterbox
        assert_eq!(
            compute_aspect_fit_rect(1920, 1080, 1536, 864),
            (0, 0, 1536, 864)
        );
    }
}
