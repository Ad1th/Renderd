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

use crate::decoder::{DecodedFrame, PixelFormat};
use crate::error::ViewerError;
use crate::renderer::{
    compute_aspect_fit_rect, YUV_B_CB, YUV_G_CB, YUV_G_CR, YUV_R_CR, YUV_Y_SCALE,
};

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
    #[allow(clippy::cast_precision_loss)]
    pub fn encode(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        target_size: (u32, u32),
    ) {
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("renderd present"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let Some(source) = self.source.as_ref() else {
            return;
        };
        let ((x, y, w, h), unscaled) = frame_viewport((source.width, source.height), target_size);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::nv12_to_bgra;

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
}
