//! wgpu presenter for Linux (`renderd-viewer/src/render/wgpu_presenter.rs`).
//!
//! The software renderer converts every NV12 frame to RGB on the CPU, scales it
//! with nearest-neighbour sampling and copies it into a shared-memory buffer for
//! the compositor. At 1080p that is millions of pixels of CPU work per frame on
//! the UI thread, all of it on the glass-to-glass path.
//!
//! This presenter hands that work to the GPU. Each decoded frame is uploaded as
//! two plain textures (an `R8` luma plane and a half-size `RG8` chroma plane);
//! one full-screen triangle samples both, converts BT.709 limited-range YCbCr
//! to RGB with exactly the coefficients the software renderer uses, and scales
//! with linear filtering into an aspect-fit viewport. The rest of the target is
//! cleared to black, so letterboxing costs nothing extra. BGRA frames take the
//! same path with a second fragment entry point.
//!
//! Vulkan is the primary backend; OpenGL ES is the fallback for drivers that
//! have no Vulkan. `WGPU_BACKEND` still overrides both for debugging.
//!
//! Latency choices mirror the Windows presenter:
//! - `desired_maximum_frame_latency` 1, so at most one frame waits for the
//!   display;
//! - FIFO when `viewer.vsync` is on, otherwise mailbox (newest frame wins at
//!   the next refresh) or, where the driver has no mailbox, immediate.
//!
//! Errors the device reports asynchronously (out of memory, device loss, a
//! failed validation) are latched and returned from the next `render_frame` or
//! `present`, which is what makes the app fall back to the software renderer.

use std::borrow::Cow;
use std::sync::{Arc, Mutex};

use crate::decoder::{DecodedFrame, PixelFormat};
use crate::error::ViewerError;
use crate::renderer::{
    compute_aspect_fit_rect, Renderer, ViewportSize, YUV_B_CB, YUV_G_CB, YUV_G_CR, YUV_R_CR,
    YUV_Y_SCALE,
};

/// Backends tried, in wgpu's own preference order: Vulkan, then OpenGL ES.
const BACKENDS: wgpu::Backends = wgpu::Backends::VULKAN.union(wgpu::Backends::GL);

/// Byte layout of an NV12 frame as the decoders hand it over: a tight luma
/// plane of `width * height` bytes, then the interleaved chroma plane.
///
/// The chroma plane has one `(Cb, Cr)` pair per 2x2 block of luma. For an odd
/// width the last block is only one pixel wide but still has a full pair, so a
/// chroma row is `ceil(width / 2) * 2` bytes, and an odd height still carries a
/// final chroma row. This is the same layout the software renderer reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Nv12Layout {
    /// Bytes per luma row (one byte per pixel).
    pub luma_bytes_per_row: u32,
    /// Luma plane size in bytes; the chroma plane starts here.
    pub luma_len: usize,
    /// Chroma plane width in `RG8` texels.
    pub chroma_width: u32,
    /// Chroma plane height in rows.
    pub chroma_height: u32,
    /// Bytes per chroma row (two bytes per texel).
    pub chroma_bytes_per_row: u32,
    /// Bytes the whole frame needs.
    pub total_len: usize,
}

impl Nv12Layout {
    /// The layout of a `width` x `height` NV12 frame.
    #[must_use]
    pub const fn new(width: u32, height: u32) -> Self {
        let chroma_width = width.div_ceil(2);
        let chroma_height = height.div_ceil(2);
        let luma_len = width as usize * height as usize;
        let chroma_bytes_per_row = chroma_width * 2;
        Self {
            luma_bytes_per_row: width,
            luma_len,
            chroma_width,
            chroma_height,
            chroma_bytes_per_row,
            total_len: luma_len + chroma_bytes_per_row as usize * chroma_height as usize,
        }
    }
}

/// Picks the swapchain present mode.
///
/// FIFO is the only mode every driver has, and it is what `vsync` asks for.
/// Without vsync, mailbox shows the newest frame at the next refresh without
/// tearing and drops anything it supersedes; immediate tears but is the next
/// lowest latency; FIFO is the last resort.
#[must_use]
pub fn choose_present_mode(vsync: bool, supported: &[wgpu::PresentMode]) -> wgpu::PresentMode {
    if vsync {
        return wgpu::PresentMode::Fifo;
    }
    [wgpu::PresentMode::Mailbox, wgpu::PresentMode::Immediate]
        .into_iter()
        .find(|mode| supported.contains(mode))
        .unwrap_or(wgpu::PresentMode::Fifo)
}

/// Picks the swapchain format and the format the presenter renders through.
///
/// The shader writes the same 8-bit values the software renderer puts in its
/// buffer, and the compositor treats both as sRGB-encoded. An sRGB swapchain
/// format would encode them a second time and wash every colour out, so a
/// non-sRGB format is preferred. If the surface only offers sRGB formats, the
/// presenter renders through a non-sRGB view of it, which stores the values
/// untouched. Returns `(swapchain format, render view format)`.
#[must_use]
pub fn choose_surface_format(
    supported: &[wgpu::TextureFormat],
) -> Option<(wgpu::TextureFormat, wgpu::TextureFormat)> {
    let preferred = [
        wgpu::TextureFormat::Bgra8Unorm,
        wgpu::TextureFormat::Rgba8Unorm,
    ];
    if let Some(format) = preferred.into_iter().find(|f| supported.contains(f)) {
        return Some((format, format));
    }
    if let Some(&format) = supported.iter().find(|f| !f.is_srgb()) {
        return Some((format, format));
    }
    supported
        .first()
        .map(|&format| (format, format.remove_srgb_suffix()))
}

/// The swapchain configuration for a surface with `caps`, and the format the
/// presenter renders through.
fn surface_config(
    caps: &wgpu::SurfaceCapabilities,
    vsync: bool,
    size: ViewportSize,
) -> Result<(wgpu::SurfaceConfiguration, wgpu::TextureFormat), ViewerError> {
    let (format, view_format) = choose_surface_format(&caps.formats)
        .ok_or_else(|| ViewerError::Renderer("the wgpu surface offers no usable format".into()))?;
    let alpha_mode = if caps.alpha_modes.contains(&wgpu::CompositeAlphaMode::Opaque) {
        wgpu::CompositeAlphaMode::Opaque
    } else {
        caps.alpha_modes
            .first()
            .copied()
            .unwrap_or(wgpu::CompositeAlphaMode::Auto)
    };
    let config = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        color_space: wgpu::SurfaceColorSpace::Auto,
        width: size.width.max(1),
        height: size.height.max(1),
        present_mode: choose_present_mode(vsync, &caps.present_modes),
        desired_maximum_frame_latency: 1,
        alpha_mode,
        view_formats: if view_format == format {
            Vec::new()
        } else {
            vec![view_format]
        },
    };
    Ok((config, view_format))
}

/// Where a frame lands in a target, and whether it is shown at its own size.
///
/// Returns the aspect-fit rectangle `(x, y, width, height)` (the rest of the
/// target is the black letterbox) and `true` when the picture is not scaled,
/// in which case it is sampled with nearest filtering so every texel comes out
/// exactly instead of trusting interpolation weights to land on zero.
#[must_use]
pub fn frame_viewport(frame: (u32, u32), target: (u32, u32)) -> ((u32, u32, u32, u32), bool) {
    let rect = compute_aspect_fit_rect(frame.0, frame.1, target.0, target.1);
    (rect, rect.2 == frame.0 && rect.3 == frame.1)
}

/// The WGSL source for the presentation shader.
///
/// The conversion constants are generated from the software renderer's own
/// 16.16 fixed-point coefficients, so the two paths cannot drift apart.
#[must_use]
pub fn shader_source() -> String {
    let fixed = |name: &str, value: i32| format!("const {name}: f32 = {value}.0 / 65536.0;\n");
    let mut source = String::new();
    source.push_str(&fixed("Y_SCALE", YUV_Y_SCALE));
    source.push_str(&fixed("R_CR", YUV_R_CR));
    source.push_str(&fixed("G_CB", YUV_G_CB));
    source.push_str(&fixed("G_CR", YUV_G_CR));
    source.push_str(&fixed("B_CB", YUV_B_CB));
    source.push_str(SHADER_BODY);
    source
}

/// Everything in the shader but the conversion constants.
const SHADER_BODY: &str = r"
struct VsOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

// One triangle that covers the whole viewport: (-1, 1), (3, 1), (-1, -3) in
// clip space. The viewport is the aspect-fit rectangle, so uv runs 0..1 over
// exactly the picture.
@vertex
fn vs_main(@builtin(vertex_index) index: u32) -> VsOut {
    let x = f32((index << 1u) & 2u);
    let y = f32(index & 2u);
    var out: VsOut;
    out.position = vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
    out.uv = vec2<f32>(x, y);
    return out;
}

@group(0) @binding(0) var plane0: texture_2d<f32>;
@group(0) @binding(1) var plane1: texture_2d<f32>;
@group(0) @binding(2) var plane_sampler: sampler;

// BT.709 limited range, the same arithmetic as the software renderer.
@fragment
fn fs_nv12(in: VsOut) -> @location(0) vec4<f32> {
    let luma_size = vec2<f32>(textureDimensions(plane0));
    let chroma_size = vec2<f32>(textureDimensions(plane1));
    // One chroma texel covers two luma pixels each way. Scaling by the real
    // sizes rather than reusing uv keeps that true for odd frame sizes, where
    // the chroma plane is rounded up.
    let chroma_uv = in.uv * luma_size / (2.0 * chroma_size);
    let luma = textureSample(plane0, plane_sampler, in.uv).r * 255.0 - 16.0;
    let chroma = textureSample(plane1, plane_sampler, chroma_uv).rg * 255.0 - vec2<f32>(128.0);
    let y = Y_SCALE * luma;
    let rgb = vec3<f32>(
        y + R_CR * chroma.y,
        y - G_CB * chroma.x - G_CR * chroma.y,
        y + B_CB * chroma.x,
    );
    return vec4<f32>(clamp(rgb / 255.0, vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}

// BGRA bytes are uploaded into an RGBA8 texture, which every backend can
// sample, and swizzled back here.
@fragment
fn fs_bgra(in: VsOut) -> @location(0) vec4<f32> {
    let texel = textureSample(plane0, plane_sampler, in.uv);
    return vec4<f32>(texel.b, texel.g, texel.r, 1.0);
}
";

/// The textures holding the current frame, and the bind groups that read them.
struct SourceTextures {
    format: PixelFormat,
    width: u32,
    height: u32,
    /// Luma for NV12, the whole picture for BGRA.
    plane0: wgpu::Texture,
    /// Chroma for NV12.
    plane1: Option<wgpu::Texture>,
    /// Bound with linear filtering, for a scaled picture.
    linear: wgpu::BindGroup,
    /// Bound with nearest filtering, for a picture shown 1:1 (exact texels).
    nearest: wgpu::BindGroup,
}

/// Uploads decoded frames and draws them into any render target.
///
/// Kept apart from the surface so the same code renders into a plain texture
/// in the headless test.
pub struct FramePipeline {
    layout: wgpu::BindGroupLayout,
    nv12: wgpu::RenderPipeline,
    bgra: wgpu::RenderPipeline,
    linear: wgpu::Sampler,
    nearest: wgpu::Sampler,
    source: Option<SourceTextures>,
}

impl FramePipeline {
    /// Builds the shader, both pipelines and the samplers for targets of
    /// `target_format`.
    #[must_use]
    pub fn new(device: &wgpu::Device, target_format: wgpu::TextureFormat) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("renderd present shader"),
            source: wgpu::ShaderSource::Wgsl(Cow::Owned(shader_source())),
        });
        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("renderd frame planes"),
            entries: &[
                texture_entry(0),
                texture_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("renderd present layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = |entry_point: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry_point),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs_main"),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    buffers: &[],
                },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry_point),
                    compilation_options: wgpu::PipelineCompilationOptions::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target_format,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let sampler = |filter, mipmap_filter, label| {
            device.create_sampler(&wgpu::SamplerDescriptor {
                label: Some(label),
                address_mode_u: wgpu::AddressMode::ClampToEdge,
                address_mode_v: wgpu::AddressMode::ClampToEdge,
                address_mode_w: wgpu::AddressMode::ClampToEdge,
                mag_filter: filter,
                min_filter: filter,
                mipmap_filter,
                ..Default::default()
            })
        };
        Self {
            nv12: pipeline("fs_nv12"),
            bgra: pipeline("fs_bgra"),
            layout,
            linear: sampler(
                wgpu::FilterMode::Linear,
                wgpu::MipmapFilterMode::Linear,
                "renderd linear",
            ),
            nearest: sampler(
                wgpu::FilterMode::Nearest,
                wgpu::MipmapFilterMode::Nearest,
                "renderd nearest",
            ),
            source: None,
        }
    }

    /// Whether a frame has been uploaded, so there is something to draw.
    #[must_use]
    pub const fn has_frame(&self) -> bool {
        self.source.is_some()
    }

    /// Copies `frame` into the source textures, re-creating them only when the
    /// frame's size or format changes.
    pub fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &DecodedFrame,
    ) -> Result<(), ViewerError> {
        let (width, height) = (frame.width, frame.height);
        let needed = match frame.format {
            PixelFormat::Nv12 => Nv12Layout::new(width, height).total_len,
            PixelFormat::Bgra8 => width as usize * height as usize * 4,
            PixelFormat::P010 => {
                return Err(ViewerError::Renderer(
                    "P010 frames are not supported by the wgpu presenter".into(),
                ))
            }
        };
        if width == 0 || height == 0 || frame.buffer.len() < needed {
            return Err(ViewerError::Renderer(format!(
                "{width}x{height} {:?} frame holds {} bytes, need {needed}",
                frame.format,
                frame.buffer.len()
            )));
        }
        let max = device.limits().max_texture_dimension_2d;
        if width > max || height > max {
            return Err(ViewerError::Renderer(format!(
                "{width}x{height} frame exceeds the GPU's {max} texture limit"
            )));
        }

        let reuse = self
            .source
            .as_ref()
            .is_some_and(|s| s.format == frame.format && s.width == width && s.height == height);
        if !reuse {
            self.source = Some(self.create_source(device, frame.format, width, height));
        }
        let Some(source) = self.source.as_ref() else {
            return Ok(());
        };

        let write = |texture: &wgpu::Texture, data: &[u8], bytes_per_row: u32, w: u32, h: u32| {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                data,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(bytes_per_row),
                    rows_per_image: Some(h),
                },
                wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
            );
        };
        match (frame.format, source.plane1.as_ref()) {
            (PixelFormat::Nv12, Some(chroma)) => {
                let layout = Nv12Layout::new(width, height);
                let (luma, rest) = frame.buffer.split_at(layout.luma_len);
                write(
                    &source.plane0,
                    luma,
                    layout.luma_bytes_per_row,
                    width,
                    height,
                );
                write(
                    chroma,
                    &rest[..layout.total_len - layout.luma_len],
                    layout.chroma_bytes_per_row,
                    layout.chroma_width,
                    layout.chroma_height,
                );
            }
            _ => write(
                &source.plane0,
                &frame.buffer[..needed],
                width * 4,
                width,
                height,
            ),
        }
        Ok(())
    }

    fn create_source(
        &self,
        device: &wgpu::Device,
        format: PixelFormat,
        width: u32,
        height: u32,
    ) -> SourceTextures {
        let texture = |label, format, w, h| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d {
                    width: w,
                    height: h,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            })
        };
        let (plane0, plane1) = if format == PixelFormat::Nv12 {
            let layout = Nv12Layout::new(width, height);
            (
                texture("renderd luma", wgpu::TextureFormat::R8Unorm, width, height),
                Some(texture(
                    "renderd chroma",
                    wgpu::TextureFormat::Rg8Unorm,
                    layout.chroma_width,
                    layout.chroma_height,
                )),
            )
        } else {
            (
                texture(
                    "renderd bgra",
                    wgpu::TextureFormat::Rgba8Unorm,
                    width,
                    height,
                ),
                None,
            )
        };
        let view0 = plane0.create_view(&wgpu::TextureViewDescriptor::default());
        // The BGRA shader reads only binding 0; binding the same view twice
        // lets both formats share one layout.
        let view1 = plane1.as_ref().map_or_else(
            || view0.clone(),
            |t| t.create_view(&wgpu::TextureViewDescriptor::default()),
        );
        let bind = |sampler: &wgpu::Sampler| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("renderd frame planes"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(&view0),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&view1),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            })
        };
        tracing::info!(width, height, format = ?format, "wgpu presenter source textures created");
        SourceTextures {
            format,
            width,
            height,
            linear: bind(&self.linear),
            nearest: bind(&self.nearest),
            plane0,
            plane1,
        }
    }

    /// Records a pass that clears `target` to black and draws the current
    /// frame into its aspect-fit rectangle.
    pub fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        target_size: (u32, u32),
    ) {
        let placed = self
            .source
            .as_ref()
            .map(|source| frame_viewport((source.width, source.height), target_size));
        self.record(
            encoder,
            target,
            wgpu::LoadOp::Clear(wgpu::Color::BLACK),
            placed,
        );
    }

    /// Records a pass that draws the current picture at its own size over the
    /// middle of what `target` already holds, if it fits.
    pub fn encode_over(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        target_size: (u32, u32),
    ) {
        let placed = self.source.as_ref().and_then(|source| {
            let size = (source.width, source.height);
            let (x, y) = crate::ui::overlay::centred(size, target_size)?;
            Some(((x, y, size.0, size.1), true))
        });
        if placed.is_some() {
            self.record(encoder, target, wgpu::LoadOp::Load, placed);
        }
    }

    /// Records a pass that draws the current picture into the rectangle in
    /// `placed`, sampled exactly when the flag beside it says it is unscaled.
    #[allow(clippy::cast_precision_loss)]
    fn record(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        load: wgpu::LoadOp<wgpu::Color>,
        placed: Option<((u32, u32, u32, u32), bool)>,
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("renderd present"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let (Some(source), Some(((x, y, w, h), unscaled))) = (self.source.as_ref(), placed) else {
            return;
        };
        let bind_group = if unscaled {
            &source.nearest
        } else {
            &source.linear
        };
        pass.set_pipeline(if source.format == PixelFormat::Nv12 {
            &self.nv12
        } else {
            &self.bgra
        });
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_viewport(x as f32, y as f32, w as f32, h as f32, 0.0, 1.0);
        pass.draw(0..3, 0..1);
    }
}

/// The device, queue and everything built on them.
struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    /// The format the presenter renders through (see [`choose_surface_format`]).
    view_format: wgpu::TextureFormat,
    pipeline: FramePipeline,
    /// Holds the overlay picture while there is one.
    overlay: Option<FramePipeline>,
}

/// A frame recorded by `render_frame`, waiting for `present`.
struct Pending {
    texture: wgpu::SurfaceTexture,
    commands: wgpu::CommandBuffer,
}

/// wgpu (Vulkan, or OpenGL ES) presenter.
pub struct WgpuPresenter {
    vsync: bool,
    window: Option<Arc<winit::window::Window>>,
    instance: Option<wgpu::Instance>,
    surface: Option<wgpu::Surface<'static>>,
    gpu: Option<Gpu>,
    size: ViewportSize,
    pending: Option<Pending>,
    /// The surface reported itself suboptimal; reconfigure after presenting.
    reconfigure: bool,
    /// The first error the device reported on its own (out of memory, device
    /// lost, validation). Returned from the next call so the app falls back.
    failure: Arc<Mutex<Option<String>>>,
}

impl std::fmt::Debug for WgpuPresenter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WgpuPresenter")
            .field("vsync", &self.vsync)
            .field("size", &self.size)
            .field("has_surface", &self.surface.is_some())
            .field("has_device", &self.gpu.is_some())
            .finish_non_exhaustive()
    }
}

impl WgpuPresenter {
    /// Creates a presenter. `vsync = false` presents through mailbox or
    /// immediate mode where the driver has one.
    #[must_use]
    pub fn new(vsync: bool) -> Self {
        Self {
            vsync,
            window: None,
            instance: None,
            surface: None,
            gpu: None,
            size: ViewportSize::default(),
            pending: None,
            reconfigure: false,
            failure: Arc::new(Mutex::new(None)),
        }
    }

    /// Returns the latched device error, if there is one.
    fn check_failure(&self) -> Result<(), ViewerError> {
        let failure = self.failure.lock().ok().and_then(|f| f.clone());
        failure.map_or(Ok(()), |e| {
            Err(ViewerError::Renderer(format!("GPU device error: {e}")))
        })
    }

    /// Latches errors the device reports on its own.
    ///
    /// wgpu's default for an uncaptured error is a panic. Latching it instead
    /// means the next call returns it and the app falls back to software.
    fn watch_device(&self, device: &wgpu::Device) {
        let failure = self.failure.clone();
        device.on_uncaptured_error(Arc::new(move |e: wgpu::Error| {
            tracing::error!("wgpu device error: {e}");
            if let Ok(mut slot) = failure.lock() {
                slot.get_or_insert_with(|| e.to_string());
            }
        }));
        let failure = self.failure.clone();
        device.set_device_lost_callback(move |reason, message| {
            // Dropping the device on shutdown reports it as destroyed.
            if reason == wgpu::DeviceLostReason::Destroyed {
                return;
            }
            tracing::error!(?reason, "wgpu device lost: {message}");
            if let Ok(mut slot) = failure.lock() {
                slot.get_or_insert_with(|| format!("device lost: {message}"));
            }
        });
    }

    /// Creates the surface for the attached window.
    fn create_surface(&mut self) -> Result<(), ViewerError> {
        let (Some(instance), Some(window)) = (self.instance.as_ref(), self.window.clone()) else {
            return Err(ViewerError::Renderer("no window attached".into()));
        };
        self.surface = None;
        let surface = instance
            .create_surface(window)
            .map_err(|e| ViewerError::Renderer(format!("wgpu surface creation failed: {e}")))?;
        self.surface = Some(surface);
        Ok(())
    }

    /// Applies the current configuration to the surface.
    fn configure(&mut self) {
        // A surface texture still held across `configure` is a wgpu panic.
        self.pending = None;
        self.reconfigure = false;
        if let (Some(surface), Some(gpu)) = (self.surface.as_ref(), self.gpu.as_ref()) {
            surface.configure(&gpu.device, &gpu.config);
        }
    }

    /// Gets the next swapchain image, recovering from an outdated or lost
    /// surface. `Ok(None)` means skip this frame.
    fn acquire(&mut self) -> Result<Option<wgpu::SurfaceTexture>, ViewerError> {
        for _ in 0..2 {
            let Some(surface) = self.surface.as_ref() else {
                return Ok(None);
            };
            match surface.get_current_texture() {
                wgpu::CurrentSurfaceTexture::Success(texture) => return Ok(Some(texture)),
                wgpu::CurrentSurfaceTexture::Suboptimal(texture) => {
                    self.reconfigure = true;
                    return Ok(Some(texture));
                }
                // The display was not ready in time, or the window is hidden:
                // nobody would see this frame anyway, and the next one is on
                // its way.
                wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => {
                    return Ok(None);
                }
                wgpu::CurrentSurfaceTexture::Outdated => {
                    tracing::debug!("wgpu surface outdated; reconfiguring");
                    self.configure();
                }
                wgpu::CurrentSurfaceTexture::Lost => {
                    tracing::warn!("wgpu surface lost; re-creating it");
                    self.create_surface()?;
                    self.configure();
                }
                wgpu::CurrentSurfaceTexture::Validation => {
                    self.check_failure()?;
                    return Err(ViewerError::Renderer(
                        "acquiring the swapchain image failed validation".into(),
                    ));
                }
            }
        }
        Ok(None)
    }

    /// Records the current frame into the next swapchain image.
    fn draw(&mut self) -> Result<(), ViewerError> {
        // A frame recorded but never presented is superseded by this one.
        self.pending = None;
        if !self.gpu.as_ref().is_some_and(|g| g.pipeline.has_frame()) {
            return Ok(());
        }
        let Some(texture) = self.acquire()? else {
            return Ok(());
        };
        let Some(gpu) = self.gpu.as_ref() else {
            return Ok(());
        };
        let view = texture.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(gpu.view_format),
            ..Default::default()
        });
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("renderd present"),
            });
        let target = (gpu.config.width, gpu.config.height);
        gpu.pipeline.encode(&mut encoder, &view, target);
        if let Some(overlay) = &gpu.overlay {
            overlay.encode_over(&mut encoder, &view, target);
        }
        self.pending = Some(Pending {
            texture,
            commands: encoder.finish(),
        });
        Ok(())
    }

    /// Submits and presents the recorded frame, if there is one.
    fn present_now(&mut self) -> Result<(), ViewerError> {
        if let (Some(pending), Some(gpu)) = (self.pending.take(), self.gpu.as_ref()) {
            gpu.queue.submit(Some(pending.commands));
            gpu.queue.present(pending.texture);
        }
        if self.reconfigure {
            self.configure();
        }
        self.check_failure()
    }
}

impl Renderer for WgpuPresenter {
    fn attach_window(&mut self, window: Arc<winit::window::Window>) -> Result<(), ViewerError> {
        let mut desc = wgpu::InstanceDescriptor::new_with_display_handle(Box::new(window.clone()));
        desc.backends = BACKENDS;
        self.instance = Some(wgpu::Instance::new(desc.with_env()));
        self.window = Some(window);
        self.create_surface()
    }

    fn initialize(&mut self, initial_size: ViewportSize) -> Result<(), ViewerError> {
        let (Some(instance), Some(surface)) = (self.instance.as_ref(), self.surface.as_ref())
        else {
            return Err(ViewerError::Renderer("no window attached".into()));
        };
        // The adapter must be able to present to this window. Low power is the
        // right preference: the integrated GPU usually drives the display, and
        // showing a dGPU's output there costs a copy per frame.
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: Some(surface),
            ..Default::default()
        }))
        .map_err(|e| ViewerError::Renderer(format!("no wgpu adapter for this window: {e}")))?;
        let info = adapter.get_info();
        tracing::info!(
            adapter = %info.name,
            backend = %info.backend,
            device_type = ?info.device_type,
            driver = %info.driver,
            driver_info = %info.driver_info,
            "wgpu adapter selected"
        );
        if info.device_type == wgpu::DeviceType::Cpu {
            tracing::warn!(
                adapter = %info.name,
                "wgpu adapter is a software rasterizer; presentation will cost CPU time"
            );
        }

        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("renderd viewer"),
            required_features: wgpu::Features::empty(),
            // The lowest common limits (OpenGL ES included), with texture size
            // raised to what this adapter can do so a 4K or 5K frame fits.
            required_limits:
                wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }))
        .map_err(|e| ViewerError::Renderer(format!("wgpu device creation failed: {e}")))?;

        self.watch_device(&device);
        let (config, view_format) = surface_config(
            &surface.get_capabilities(&adapter),
            self.vsync,
            initial_size,
        )?;
        let (format, present_mode) = (config.format, config.present_mode);
        let pipeline = FramePipeline::new(&device, view_format);
        self.gpu = Some(Gpu {
            device,
            queue,
            config,
            view_format,
            pipeline,
            overlay: None,
        });
        self.size = initial_size;
        self.configure();
        self.check_failure()?;
        tracing::info!(
            width = initial_size.width,
            height = initial_size.height,
            format = ?format,
            view_format = ?view_format,
            present_mode = ?present_mode,
            vsync = self.vsync,
            "wgpu presenter initialized (frame latency 1)"
        );
        Ok(())
    }

    fn resize(&mut self, new_size: ViewportSize) -> Result<(), ViewerError> {
        if new_size.width == 0 || new_size.height == 0 {
            // Minimised: keep the old swapchain until the window comes back.
            return Ok(());
        }
        self.size = new_size;
        let Some(gpu) = self.gpu.as_mut() else {
            return Ok(());
        };
        if gpu.config.width == new_size.width && gpu.config.height == new_size.height {
            return Ok(());
        }
        gpu.config.width = new_size.width;
        gpu.config.height = new_size.height;
        self.configure();
        // Redraw what was on screen at the new size rather than waiting for the
        // next frame, which on a still desktop might be seconds away.
        self.draw()?;
        self.present_now()
    }

    fn render_frame(&mut self, frame: &DecodedFrame) -> Result<(), ViewerError> {
        self.check_failure()?;
        let Some(gpu) = self.gpu.as_mut() else {
            return Err(ViewerError::Renderer(
                "Renderer not initialized".to_string(),
            ));
        };
        gpu.pipeline.upload(&gpu.device, &gpu.queue, frame)?;
        self.draw()
    }

    fn set_overlay(&mut self, picture: Option<DecodedFrame>) {
        let Some(gpu) = self.gpu.as_mut() else {
            return;
        };
        gpu.overlay = picture.and_then(|picture| {
            let mut overlay = FramePipeline::new(&gpu.device, gpu.view_format);
            match overlay.upload(&gpu.device, &gpu.queue, &picture) {
                Ok(()) => Some(overlay),
                Err(e) => {
                    tracing::warn!("Overlay not shown: {e}");
                    None
                }
            }
        });
    }

    fn present(&mut self) -> Result<(), ViewerError> {
        if self.gpu.is_none() {
            return Err(ViewerError::Renderer(
                "Renderer not initialized".to_string(),
            ));
        }
        self.present_now()
    }

    fn shutdown(&mut self) -> Result<(), ViewerError> {
        self.pending = None;
        self.gpu = None;
        self.surface = None;
        self.instance = None;
        self.window = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::nv12_to_bgra;

    /// `copy_texture_to_buffer` needs every row padded to 256 bytes.
    const fn padded_bytes_per_row(bytes: u32) -> u32 {
        bytes.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT
    }

    #[test]
    fn test_nv12_layout_even_frame() {
        let layout = Nv12Layout::new(1920, 1080);
        assert_eq!(layout.luma_bytes_per_row, 1920);
        assert_eq!(layout.luma_len, 1920 * 1080);
        assert_eq!((layout.chroma_width, layout.chroma_height), (960, 540));
        assert_eq!(layout.chroma_bytes_per_row, 1920);
        assert_eq!(layout.total_len, 1920 * 1080 * 3 / 2);
    }

    /// Odd sizes round the chroma plane up, exactly as the software renderer
    /// indexes it: a full `(Cb, Cr)` pair for the last column and a last row.
    #[test]
    fn test_nv12_layout_odd_frame_rounds_chroma_up() {
        let layout = Nv12Layout::new(7, 5);
        assert_eq!(layout.luma_len, 35);
        assert_eq!((layout.chroma_width, layout.chroma_height), (4, 3));
        assert_eq!(layout.chroma_bytes_per_row, 8);
        assert_eq!(layout.total_len, 35 + 8 * 3);
        // The same numbers the software renderer derives.
        let uv_width = 7usize.div_ceil(2) * 2;
        let uv_rows = 5usize.div_ceil(2);
        assert_eq!(layout.total_len, 35 + uv_width * uv_rows);
    }

    #[test]
    fn test_padded_bytes_per_row() {
        assert_eq!(padded_bytes_per_row(4), 256);
        assert_eq!(padded_bytes_per_row(256), 256);
        assert_eq!(padded_bytes_per_row(257), 512);
        assert_eq!(padded_bytes_per_row(1920 * 4), 7680);
        assert_eq!(padded_bytes_per_row(33 * 4), 256);
    }

    #[test]
    fn test_present_mode_follows_vsync() {
        use wgpu::PresentMode::{Fifo, Immediate, Mailbox};
        assert_eq!(choose_present_mode(true, &[Fifo, Mailbox, Immediate]), Fifo);
        assert_eq!(
            choose_present_mode(false, &[Fifo, Mailbox, Immediate]),
            Mailbox
        );
        assert_eq!(choose_present_mode(false, &[Fifo, Immediate]), Immediate);
        assert_eq!(choose_present_mode(false, &[Fifo]), Fifo);
        assert_eq!(choose_present_mode(false, &[]), Fifo);
    }

    #[test]
    fn test_surface_format_avoids_srgb() {
        use wgpu::TextureFormat::{
            Bgra8Unorm, Bgra8UnormSrgb, Rgb10a2Unorm, Rgba8Unorm, Rgba8UnormSrgb,
        };
        assert_eq!(
            choose_surface_format(&[Bgra8UnormSrgb, Bgra8Unorm]),
            Some((Bgra8Unorm, Bgra8Unorm))
        );
        assert_eq!(
            choose_surface_format(&[Rgba8UnormSrgb, Rgba8Unorm]),
            Some((Rgba8Unorm, Rgba8Unorm))
        );
        assert_eq!(
            choose_surface_format(&[Bgra8UnormSrgb, Rgb10a2Unorm]),
            Some((Rgb10a2Unorm, Rgb10a2Unorm))
        );
        // Only sRGB on offer: render through a plain view of it.
        assert_eq!(
            choose_surface_format(&[Bgra8UnormSrgb]),
            Some((Bgra8UnormSrgb, Bgra8Unorm))
        );
        assert_eq!(choose_surface_format(&[]), None);
    }

    #[test]
    fn test_frame_viewport_letterbox_and_filtering() {
        // Same size: no bars, nearest sampling.
        assert_eq!(
            frame_viewport((1920, 1080), (1920, 1080)),
            ((0, 0, 1920, 1080), true)
        );
        // Taller window at the same width: bars top and bottom, not scaled.
        assert_eq!(
            frame_viewport((1920, 1080), (1920, 1200)),
            ((0, 60, 1920, 1080), true)
        );
        assert_eq!(
            frame_viewport((1920, 1080), (1280, 1024)),
            ((0, 152, 1280, 720), false)
        );
        // Wider window: bars left and right.
        assert_eq!(
            frame_viewport((1920, 1080), (3440, 1440)),
            ((440, 0, 2560, 1440), false)
        );
    }

    /// The shader's constants are the software renderer's fixed-point ones.
    #[test]
    fn test_shader_constants_come_from_soft_renderer() {
        let source = shader_source();
        for (name, value) in [
            ("Y_SCALE", YUV_Y_SCALE),
            ("R_CR", YUV_R_CR),
            ("G_CB", YUV_G_CB),
            ("G_CR", YUV_G_CR),
            ("B_CB", YUV_B_CB),
        ] {
            let line = format!("const {name}: f32 = {value}.0 / 65536.0;");
            assert!(source.contains(&line), "missing `{line}`");
        }
        assert!(source.contains("fn fs_nv12"));
        assert!(source.contains("fn fs_bgra"));
    }

    /// The shader's arithmetic, replayed in f32 on the CPU with the GPU's
    /// round-to-nearest unorm store, agrees with the software renderer to
    /// within one level on every channel.
    #[test]
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        clippy::suboptimal_flops
    )]
    fn test_shader_math_matches_soft_renderer() {
        let k = |v: i32| v as f32 / 65536.0;
        let unorm = |v: f32| ((v / 255.0).clamp(0.0, 1.0) * 255.0).round() as u32;
        let sampled = |v: u8| f32::from(v) / 255.0 * 255.0;
        for luma in 0..=255u8 {
            for chroma_b in (0..=255u8).step_by(5) {
                for chroma_r in (0..=255u8).step_by(7) {
                    let y = k(YUV_Y_SCALE) * (sampled(luma) - 16.0);
                    let cb = sampled(chroma_b) - 128.0;
                    let cr = sampled(chroma_r) - 128.0;
                    let gpu = (
                        unorm(y + k(YUV_R_CR) * cr),
                        unorm(y - k(YUV_G_CB) * cb - k(YUV_G_CR) * cr),
                        unorm(y + k(YUV_B_CB) * cb),
                    );
                    let mut soft = 0u32;
                    nv12_to_bgra(luma, chroma_b, chroma_r, &mut soft);
                    let soft = ((soft >> 16) & 0xFF, (soft >> 8) & 0xFF, soft & 0xFF);
                    assert!(
                        gpu.0.abs_diff(soft.0) <= 1
                            && gpu.1.abs_diff(soft.1) <= 1
                            && gpu.2.abs_diff(soft.2) <= 1,
                        "y={luma} cb={chroma_b} cr={chroma_r}: gpu {gpu:?} soft {soft:?}"
                    );
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // Headless GPU tests. These need a wgpu adapter (any Vulkan or GL
    // driver; Mesa's lavapipe software Vulkan is enough), which CI runners
    // do not have, so they are ignored by default. Run them with:
    //   cargo test -p renderd-viewer wgpu_presenter -- --ignored
    // ------------------------------------------------------------------

    /// A device with no surface, from any adapter wgpu can find.
    fn headless_device() -> (wgpu::Device, wgpu::Queue) {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = BACKENDS;
        let instance = wgpu::Instance::new(desc.with_env());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            force_fallback_adapter: false,
            compatible_surface: None,
            ..Default::default()
        }))
        .expect("no wgpu adapter; install a Vulkan driver such as mesa-vulkan-drivers");
        let info = adapter.get_info();
        eprintln!("headless test adapter: {} ({})", info.name, info.backend);
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("renderd test"),
            required_limits:
                wgpu::Limits::downlevel_webgl2_defaults().using_resolution(adapter.limits()),
            ..Default::default()
        }))
        .expect("wgpu device")
    }

    /// Uploads `frame`, draws it into a `width` x `height` BGRA texture with
    /// the presenter's own pipeline, and reads the pixels back as `0xAARRGGBB`
    /// words, the same layout the software renderer writes.
    fn render_offscreen(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipeline: &mut FramePipeline,
        frame: &DecodedFrame,
        width: u32,
        height: u32,
    ) -> Vec<u32> {
        render_with_overlay(device, queue, pipeline, frame, None, (width, height))
    }

    /// [`render_offscreen`], with `overlay`'s picture drawn over the middle.
    fn render_with_overlay(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        pipeline: &mut FramePipeline,
        frame: &DecodedFrame,
        overlay: Option<&FramePipeline>,
        (width, height): (u32, u32),
    ) -> Vec<u32> {
        pipeline.upload(device, queue, frame).expect("upload");
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("renderd test target"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let row = padded_bytes_per_row(width * 4);
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("renderd test readback"),
            size: u64::from(row) * u64::from(height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder =
            device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None });
        pipeline.encode(&mut encoder, &view, (width, height));
        if let Some(overlay) = overlay {
            overlay.encode_over(&mut encoder, &view, (width, height));
        }
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: Some(height),
                },
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
        queue.submit(Some(encoder.finish()));
        readback.map_async(wgpu::MapMode::Read, .., |r| r.expect("map readback"));
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .expect("poll");
        let data = readback.get_mapped_range(..).expect("mapped range");
        let mut pixels = Vec::with_capacity((width * height) as usize);
        for y in 0..height as usize {
            let start = y * row as usize;
            pixels.extend(
                data[start..start + width as usize * 4]
                    .chunks_exact(4)
                    .map(|p| u32::from_le_bytes([p[0], p[1], p[2], p[3]])),
            );
        }
        pixels
    }

    fn nv12_frame(width: u32, height: u32, buffer: Vec<u8>) -> DecodedFrame {
        DecodedFrame {
            frame_id: 1,
            pts_ns: 0,
            width,
            height,
            format: PixelFormat::Nv12,
            buffer,
            decode_duration: std::time::Duration::ZERO,
            gpu: None,
        }
    }

    /// A busy NV12 test pattern, different in every pixel and chroma pair.
    fn nv12_pattern(width: u32, height: u32) -> Vec<u8> {
        let layout = Nv12Layout::new(width, height);
        let mut buffer = vec![0u8; layout.total_len];
        for (i, v) in buffer[..layout.luma_len].iter_mut().enumerate() {
            *v = u8::try_from((i * 29 + 7) % 256).unwrap_or(0);
        }
        for (i, v) in buffer[layout.luma_len..].iter_mut().enumerate() {
            *v = u8::try_from((i * 53 + 17) % 256).unwrap_or(0);
        }
        buffer
    }

    /// Byte offset of the chroma pair for pixel `(x, y)`.
    fn chroma_offset(layout: &Nv12Layout, x: u32, y: u32) -> usize {
        layout.luma_len
            + (y / 2) as usize * layout.chroma_bytes_per_row as usize
            + (x & !1) as usize
    }

    /// The software renderer's colour for pixel `(x, y)` of an NV12 frame.
    fn soft_pixel(frame: &DecodedFrame, x: u32, y: u32) -> u32 {
        let layout = Nv12Layout::new(frame.width, frame.height);
        let luma = frame.buffer[(y * frame.width + x) as usize];
        let uv = chroma_offset(&layout, x, y);
        let mut out = 0;
        nv12_to_bgra(luma, frame.buffer[uv], frame.buffer[uv + 1], &mut out);
        out
    }

    fn assert_close(got: u32, want: u32, tolerance: u32, at: &str) {
        let channel = |v: u32, shift: u32| (v >> shift) & 0xFF;
        for shift in [0, 8, 16] {
            assert!(
                channel(got, shift).abs_diff(channel(want, shift)) <= tolerance,
                "{at}: got {got:#010x}, want {want:#010x}"
            );
        }
        assert_eq!(got >> 24, 0xFF, "{at}: alpha must be opaque");
    }

    /// Every pixel of a 1:1 NV12 frame, including an odd-sized one so the
    /// rounded-up chroma plane is exercised, matches the software renderer
    /// within one level.
    #[test]
    #[ignore = "needs a wgpu adapter (for example Mesa lavapipe)"]
    fn test_gpu_nv12_one_to_one_matches_soft_renderer() {
        let (device, queue) = headless_device();
        let mut pipeline = FramePipeline::new(&device, wgpu::TextureFormat::Bgra8Unorm);
        for (width, height) in [(64, 36), (33, 17)] {
            let frame = nv12_frame(width, height, nv12_pattern(width, height));
            let pixels = render_offscreen(&device, &queue, &mut pipeline, &frame, width, height);
            for y in 0..height {
                for x in 0..width {
                    assert_close(
                        pixels[(y * width + x) as usize],
                        soft_pixel(&frame, x, y),
                        1,
                        &format!("{width}x{height} at ({x}, {y})"),
                    );
                }
            }
        }
    }

    /// A scaled frame lands in the aspect-fit rectangle with black bars
    /// around it, and keeps its colours.
    #[test]
    #[ignore = "needs a wgpu adapter (for example Mesa lavapipe)"]
    fn test_gpu_nv12_scaled_is_letterboxed() {
        let (device, queue) = headless_device();
        let mut pipeline = FramePipeline::new(&device, wgpu::TextureFormat::Bgra8Unorm);
        // Four solid quadrants (BT.709 limited range): red, green, blue, white.
        let (width, height) = (32u32, 16u32);
        let quadrant = |x: u32, y: u32| match (x < width / 2, y < height / 2) {
            (true, true) => (63u8, 102u8, 240u8),
            (false, true) => (173, 42, 26),
            (true, false) => (32, 240, 118),
            (false, false) => (235, 128, 128),
        };
        let layout = Nv12Layout::new(width, height);
        let mut buffer = vec![0u8; layout.total_len];
        for y in 0..height {
            for x in 0..width {
                let (luma, cb, cr) = quadrant(x, y);
                buffer[(y * width + x) as usize] = luma;
                let uv = chroma_offset(&layout, x, y);
                buffer[uv] = cb;
                buffer[uv + 1] = cr;
            }
        }
        let frame = nv12_frame(width, height, buffer);

        // Twice the width and four times the height: scaled 2x with 16-row
        // bars above and below.
        let (target_w, target_h) = (64u32, 64u32);
        let pixels = render_offscreen(&device, &queue, &mut pipeline, &frame, target_w, target_h);
        let ((left, top, w, h), unscaled) = frame_viewport((width, height), (target_w, target_h));
        assert!(!unscaled);
        assert_eq!((left, top, w, h), (0, 16, 64, 32));
        for y in 0..target_h {
            for x in 0..target_w {
                let got = pixels[(y * target_w + x) as usize];
                let at = format!("({x}, {y})");
                if y < top || y >= top + h {
                    assert_eq!(got, 0xFF00_0000, "{at} should be letterbox black");
                    continue;
                }
                // Linear filtering blends the quadrants for a few pixels either
                // side of each seam (chroma is half resolution, so its blend is
                // twice as wide). Everywhere else must be the solid colour.
                let row = y - top;
                if x.abs_diff(w / 2) <= 4 || row.abs_diff(h / 2) <= 4 {
                    continue;
                }
                assert_close(got, soft_pixel(&frame, x / 2, row / 2), 2, &at);
            }
        }
    }

    /// BGRA frames come through untouched.
    #[test]
    #[ignore = "needs a wgpu adapter (for example Mesa lavapipe)"]
    fn test_gpu_bgra_one_to_one_is_exact() {
        let (device, queue) = headless_device();
        let mut pipeline = FramePipeline::new(&device, wgpu::TextureFormat::Bgra8Unorm);
        let (width, height) = (19u32, 11u32);
        let buffer: Vec<u8> = (0..width * height)
            .flat_map(|i| {
                let v = |m: u32| u8::try_from((i * m) % 256).unwrap_or(0);
                [v(7), v(13), v(31), 255]
            })
            .collect();
        let frame = DecodedFrame {
            format: PixelFormat::Bgra8,
            ..nv12_frame(width, height, buffer.clone())
        };
        let pixels = render_offscreen(&device, &queue, &mut pipeline, &frame, width, height);
        for (i, (got, src)) in pixels.iter().zip(buffer.chunks_exact(4)).enumerate() {
            assert_eq!(
                *got,
                u32::from_le_bytes([src[0], src[1], src[2], 0xFF]),
                "pixel {i}"
            );
        }
        // Switching back to NV12 at another size re-creates the textures.
        let frame = nv12_frame(8, 8, nv12_pattern(8, 8));
        let pixels = render_offscreen(&device, &queue, &mut pipeline, &frame, 8, 8);
        let coords = (0..8).flat_map(|y| (0..8).map(move |x| (x, y)));
        for (got, (x, y)) in pixels.iter().zip(coords) {
            assert_close(*got, soft_pixel(&frame, x, y), 1, "nv12 after bgra");
        }
    }

    /// The reconnecting message covers the middle and leaves the rest alone.
    #[test]
    #[ignore = "needs a wgpu adapter (for example Mesa lavapipe)"]
    fn test_gpu_overlay_covers_only_the_middle() {
        let (device, queue) = headless_device();
        let solid = |width: u32, height: u32, pixel: [u8; 4]| DecodedFrame {
            format: PixelFormat::Bgra8,
            ..nv12_frame(width, height, pixel.repeat((width * height) as usize))
        };
        let new_pipeline = || FramePipeline::new(&device, wgpu::TextureFormat::Bgra8Unorm);
        let mut overlay = new_pipeline();
        overlay
            .upload(&device, &queue, &solid(4, 2, [9, 8, 7, 255]))
            .expect("upload");
        let mut picture = new_pipeline();
        let below = solid(10, 6, [1, 2, 3, 255]);
        let pixels = render_with_overlay(
            &device,
            &queue,
            &mut picture,
            &below,
            Some(&overlay),
            (10, 6),
        );
        for (i, got) in pixels.iter().enumerate() {
            let (x, y) = (i % 10, i / 10);
            let covered = (3..7).contains(&x) && (2..4).contains(&y);
            let want = if covered { 0xFF07_0809 } else { 0xFF03_0201 };
            assert_eq!(*got, want, "pixel {x},{y}");
        }
    }

    /// Frames the presenter cannot show are errors, not panics.
    #[test]
    #[ignore = "needs a wgpu adapter (for example Mesa lavapipe)"]
    fn test_gpu_rejects_short_and_p010_frames() {
        let (device, queue) = headless_device();
        let mut pipeline = FramePipeline::new(&device, wgpu::TextureFormat::Bgra8Unorm);
        let short = nv12_frame(16, 16, vec![0; 16 * 16]);
        assert!(pipeline.upload(&device, &queue, &short).is_err());
        let p010 = DecodedFrame {
            format: PixelFormat::P010,
            ..nv12_frame(16, 16, vec![0; 16 * 16 * 3])
        };
        assert!(pipeline.upload(&device, &queue, &p010).is_err());
        assert!(!pipeline.has_frame());
    }
}
