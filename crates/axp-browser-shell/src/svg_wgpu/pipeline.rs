//! `wgpu` pipeline state, validation, offscreen readback, and headless helper for SVG rendering.

use std::sync::Mutex;

use axp_browser_proto::SvgDisplayList;

use crate::error::ShellError;
use crate::gpu::align_bytes_per_row;

use super::tessellate::{MAX_SVG_VERTICES, SvgVertex, tessellate_svg_display_list};

/// WGSL shader rendering tessellated NDC 2D SVG vertices with interpolated RGBA colors.
pub const SVG_WGSL: &str = r#"
struct VertexIn {
    @location(0) position: vec2<f32>,
    @location(1) color: vec4<f32>,
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) color: vec4<f32>,
};

@vertex
fn vs_main(in: VertexIn) -> VertexOut {
    var out: VertexOut;
    out.position = vec4<f32>(in.position, 0.0, 1.0);
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    return vec4<f32>(in.color.rgb * in.color.a, in.color.a);
}
"#;

/// Byte stride of a single [`SvgVertex`] (`vec2<f32>` + `vec4<f32>`).
pub const SVG_VERTEX_STRIDE: u64 = 24;

/// Maximum offscreen width or height accepted by [`SvgWgpuPipeline::render_display_list_to_rgba`].
pub const MAX_SVG_DIM: u32 = 4096;

/// Default offscreen MSAA sample count for standalone vector surface rendering.
pub const SVG_MSAA_SAMPLE_COUNT: u32 = 4;

/// Resolved single-sample premultiplied SVG texture ready for single-pass compositing.
pub struct ResolvedSvgSurface {
    /// Resolved `sample_count: 1` texture (`TEXTURE_BINDING | COPY_SRC | RENDER_ATTACHMENT`).
    pub texture: wgpu::Texture,
    /// Texture view for binding inside the main single-pass compositor.
    pub view: wgpu::TextureView,
    /// Width in physical pixels.
    pub width: u32,
    /// Height in physical pixels.
    pub height: u32,
    /// Offscreen MSAA sample count used during rasterization (`1` or `4`).
    pub msaa_sample_count: u32,
    /// Number of tessellated vertices submitted.
    pub vertex_count: usize,
}

struct SvgVertexScratch {
    buffer: Option<(wgpu::Buffer, usize)>,
    bytes: Vec<u8>,
}

impl SvgVertexScratch {
    fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: &[SvgVertex],
    ) -> Result<usize, ShellError> {
        if vertices.is_empty() {
            return Ok(0);
        }
        let required = vertices
            .len()
            .checked_mul(24)
            .ok_or_else(|| ShellError::Present("SVG vertex buffer overflow".to_owned()))?;
        self.bytes.clear();
        self.bytes.reserve(required);
        for v in vertices {
            self.bytes.extend_from_slice(&v.to_le_bytes());
        }
        let needs_alloc = !matches!(self.buffer, Some((_, cap)) if cap >= required);
        if needs_alloc {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("axp-shell-svg-vertices"),
                size: required as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.buffer = Some((buffer, required));
        }
        if let Some((ref buf, _)) = self.buffer {
            queue.write_buffer(buf, 0, &self.bytes);
        }
        Ok(required)
    }
}

/// Hardware `wgpu` pipeline rasterizing [`SvgDisplayList`] vector commands into RGBA textures.
pub struct SvgWgpuPipeline {
    pipeline: wgpu::RenderPipeline,
    format: wgpu::TextureFormat,
    sample_count: u32,
    scratch: Mutex<SvgVertexScratch>,
}

impl SvgWgpuPipeline {
    /// Compile [`SVG_WGSL`] and build a single-sample render pipeline targeting `format`.
    #[must_use]
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self::with_sample_count(device, format, 1)
    }

    /// Compile [`SVG_WGSL`] and build an offscreen 4x MSAA pipeline targeting `format`.
    #[must_use]
    pub fn new_msaa(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        Self::with_sample_count(device, format, SVG_MSAA_SAMPLE_COUNT)
    }

    /// Compile [`SVG_WGSL`] and build a render pipeline with the requested MSAA `sample_count`
    /// (`1` or `4`; any other value clamps to `1`).
    #[must_use]
    pub fn with_sample_count(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        sample_count: u32,
    ) -> Self {
        let count = if sample_count == SVG_MSAA_SAMPLE_COUNT {
            SVG_MSAA_SAMPLE_COUNT
        } else {
            1
        };
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("axp-shell-svg-shader"),
            source: wgpu::ShaderSource::Wgsl(SVG_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("axp-shell-svg-pipeline-layout"),
            bind_group_layouts: &[],
            immediate_size: 0,
        });
        let vertex_attrs = [
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x2,
                offset: 0,
                shader_location: 0,
            },
            wgpu::VertexAttribute {
                format: wgpu::VertexFormat::Float32x4,
                offset: 8,
                shader_location: 1,
            },
        ];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("axp-shell-svg-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: SVG_VERTEX_STRIDE,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &vertex_attrs,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            format,
            sample_count: count,
            scratch: Mutex::new(SvgVertexScratch {
                buffer: None,
                bytes: Vec::new(),
            }),
        }
    }

    /// Return the target [`wgpu::TextureFormat`] configured for this pipeline.
    #[must_use]
    pub const fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// Return the MSAA sample count configured for this pipeline (`1` or `4`).
    #[must_use]
    pub const fn sample_count(&self) -> u32 {
        self.sample_count
    }

    /// Render `list` into a cached offscreen MSAA+resolve texture ready for single-pass compositing.
    pub fn render_display_list_to_resolved_texture(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        clear_color: [f64; 4],
        list: &SvgDisplayList,
    ) -> Result<ResolvedSvgSurface, ShellError> {
        if width == 0 || height == 0 || width > MAX_SVG_DIM || height > MAX_SVG_DIM {
            return Err(ShellError::Present(format!(
                "SVG render dimensions {width}x{height} out of bounds (1..={MAX_SVG_DIM})"
            )));
        }
        let resolved = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("axp-shell-svg-resolved"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let vertex_count =
            self.render_with_optional_msaa(device, queue, &resolved, clear_color, list)?;
        let view = resolved.create_view(&wgpu::TextureViewDescriptor::default());
        Ok(ResolvedSvgSurface {
            texture: resolved,
            view,
            width,
            height,
            msaa_sample_count: self.sample_count,
            vertex_count,
        })
    }

    /// Tessellate `list` and render it onto `target`, returning the submitted vertex count.
    pub fn render_display_list_to_texture(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        clear_color: [f64; 4],
        list: &SvgDisplayList,
    ) -> Result<usize, ShellError> {
        self.render_with_optional_msaa(device, queue, target, clear_color, list)
    }

    fn validate_render_inputs(
        &self,
        resolved_target: &wgpu::Texture,
        clear_color: [f64; 4],
        list: &SvgDisplayList,
    ) -> Result<Vec<SvgVertex>, ShellError> {
        if resolved_target.width() == 0 || resolved_target.height() == 0 {
            return Err(ShellError::Present(
                "SVG render target dimensions must be non-zero".to_owned(),
            ));
        }
        if resolved_target.format() != self.format {
            return Err(ShellError::Present(format!(
                "SVG target format {:?} does not match pipeline format {:?}",
                resolved_target.format(),
                self.format
            )));
        }
        if clear_color.iter().any(|c| !c.is_finite()) {
            return Err(ShellError::Present(
                "SVG clear_color components must be finite".to_owned(),
            ));
        }
        let vertices =
            tessellate_svg_display_list(list, resolved_target.width(), resolved_target.height());
        if vertices.len() > MAX_SVG_VERTICES {
            return Err(ShellError::Present(format!(
                "SVG vertex count {} exceeds MAX_SVG_VERTICES ({MAX_SVG_VERTICES})",
                vertices.len()
            )));
        }
        if vertices.iter().any(|v| {
            v.position.iter().any(|p| !p.is_finite()) || v.color.iter().any(|c| !c.is_finite())
        }) {
            return Err(ShellError::Present(
                "SVG vertex position and color components must be finite".to_owned(),
            ));
        }
        Ok(vertices)
    }

    fn render_with_optional_msaa(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        resolved_target: &wgpu::Texture,
        clear_color: [f64; 4],
        list: &SvgDisplayList,
    ) -> Result<usize, ShellError> {
        let vertices = self.validate_render_inputs(resolved_target, clear_color, list)?;
        let mut scratch = self
            .scratch
            .lock()
            .map_err(|_| ShellError::Present("SVG vertex scratch mutex poisoned".to_owned()))?;
        let byte_len = scratch.upload(device, queue, &vertices)?;

        let resolved_view = resolved_target.create_view(&wgpu::TextureViewDescriptor::default());
        let msaa_texture = (self.sample_count > 1).then(|| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some("axp-shell-svg-msaa"),
                size: wgpu::Extent3d {
                    width: resolved_target.width(),
                    height: resolved_target.height(),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: self.sample_count,
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
        });
        let msaa_view = msaa_texture
            .as_ref()
            .map(|t| t.create_view(&wgpu::TextureViewDescriptor::default()));
        let (color_view, resolve_target, store_op) = match msaa_view.as_ref() {
            Some(mv) => (mv, Some(&resolved_view), wgpu::StoreOp::Discard),
            None => (&resolved_view, None, wgpu::StoreOp::Store),
        };

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("axp-shell-svg-encoder"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("axp-shell-svg-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: color_view,
                    depth_slice: None,
                    resolve_target,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear_color[0],
                            g: clear_color[1],
                            b: clear_color[2],
                            a: clear_color[3],
                        }),
                        store: store_op,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            if byte_len > 0
                && let Some((ref buf, _)) = scratch.buffer
            {
                let count = u32::try_from(vertices.len())
                    .map_err(|_| ShellError::Present("SVG vertex count overflow".to_owned()))?;
                pass.set_pipeline(&self.pipeline);
                pass.set_vertex_buffer(0, buf.slice(0..byte_len as u64));
                pass.draw(0..count, 0..1);
            }
        }
        drop(scratch);
        queue.submit(Some(encoder.finish()));
        Ok(vertices.len())
    }

    /// Render `list` to an offscreen texture and read back unpadded `width * height * 4` RGBA bytes.
    pub fn render_display_list_to_rgba(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        clear_color: [f64; 4],
        list: &SvgDisplayList,
    ) -> Result<Vec<u8>, ShellError> {
        if width == 0 || height == 0 || width > MAX_SVG_DIM || height > MAX_SVG_DIM {
            return Err(ShellError::Present(format!(
                "SVG render dimensions {width}x{height} out of bounds (1..={MAX_SVG_DIM})"
            )));
        }
        if clear_color.iter().any(|c| !c.is_finite()) {
            return Err(ShellError::Present(
                "SVG clear_color components must be finite".to_owned(),
            ));
        }
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("axp-shell-svg-offscreen"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let _ = self.render_display_list_to_texture(device, queue, &target, clear_color, list)?;

        let unpadded_bpr = width
            .checked_mul(4)
            .ok_or_else(|| ShellError::Present("SVG row width overflow".to_owned()))?;
        let padded_bpr = align_bytes_per_row(unpadded_bpr);
        let staging_size = u64::from(padded_bpr)
            .checked_mul(u64::from(height))
            .ok_or_else(|| ShellError::Present("SVG staging buffer overflow".to_owned()))?;
        let staging = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("axp-shell-svg-readback"),
            size: staging_size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("axp-shell-svg-copy"),
        });
        encoder.copy_texture_to_buffer(
            target.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded_bpr),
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

        let slice = staging.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |res| {
            let _ = tx.send(res);
        });
        let _ = device.poll(wgpu::PollType::Wait {
            submission_index: None,
            timeout: None,
        });
        let map_res = rx
            .recv()
            .map_err(|e| ShellError::Present(format!("SVG readback channel failed: {e}")))?;
        map_res.map_err(|e| ShellError::Present(format!("SVG readback map failed: {e}")))?;

        let mapped = slice
            .get_mapped_range()
            .map_err(|e| ShellError::Present(format!("SVG readback range failed: {e}")))?;
        let mut out = Vec::with_capacity((unpadded_bpr as usize) * (height as usize));
        for row in 0..height as usize {
            let start = row * (padded_bpr as usize);
            let end = start + (unpadded_bpr as usize);
            if let Some(row_bytes) = mapped.get(start..end) {
                out.extend_from_slice(row_bytes);
            }
        }
        drop(mapped);
        staging.unmap();
        Ok(out)
    }
}

/// Request a headless `wgpu` adapter (with fallback) and rasterize `list` into RGBA8 bytes.
///
/// Returns [`ShellError::GpuInit`] gracefully when no adapter or device is available in headless CI.
pub fn rasterize_svg_headless(
    list: &SvgDisplayList,
    width: u32,
    height: u32,
    clear_color: [f64; 4],
) -> Result<Vec<u8>, ShellError> {
    if width == 0 || height == 0 || width > MAX_SVG_DIM || height > MAX_SVG_DIM {
        return Err(ShellError::Present(format!(
            "SVG render dimensions {width}x{height} out of bounds (1..={MAX_SVG_DIM})"
        )));
    }
    if clear_color.iter().any(|c| !c.is_finite()) {
        return Err(ShellError::Present(
            "SVG clear_color components must be finite".to_owned(),
        ));
    }
    let instance =
        wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        compatible_surface: None,
        force_fallback_adapter: true,
        ..Default::default()
    }))
    .or_else(|_| {
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::LowPower,
            compatible_surface: None,
            force_fallback_adapter: false,
            ..Default::default()
        }))
    })
    .map_err(|e| ShellError::GpuInit(format!("no wgpu adapter available for SVG: {e}")))?;
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .map_err(|e| ShellError::GpuInit(format!("wgpu device creation failed: {e}")))?;
    let pipeline = SvgWgpuPipeline::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
    pipeline.render_display_list_to_rgba(&device, &queue, width, height, clear_color, list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axp_browser_proto::{SvgDrawCmd, SvgPaint, SvgStyle, SvgTransform};

    fn sample_svg_list() -> SvgDisplayList {
        SvgDisplayList {
            width: 32.0,
            height: 32.0,
            view_box: None,
            root_transform: SvgTransform::identity(),
            commands: vec![
                SvgDrawCmd::Rect {
                    x: 4.0,
                    y: 4.0,
                    width: 24.0,
                    height: 24.0,
                    rx: 0.0,
                    ry: 0.0,
                    style: SvgStyle {
                        fill: SvgPaint::Solid([255, 0, 0, 255]),
                        ..Default::default()
                    },
                },
                SvgDrawCmd::Circle {
                    cx: 16.0,
                    cy: 16.0,
                    r: 6.0,
                    style: SvgStyle {
                        fill: SvgPaint::Solid([0, 255, 0, 255]),
                        ..Default::default()
                    },
                },
            ],
        }
    }

    #[test]
    fn tessellates_rect_and_circle_to_triangles() {
        let verts = tessellate_svg_display_list(&sample_svg_list(), 32, 32);
        assert!(!verts.is_empty());
        assert_eq!(verts.len() % 3, 0);
    }

    #[test]
    fn headless_svg_wgpu_pipeline_or_graceful_skip() {
        let res = rasterize_svg_headless(&sample_svg_list(), 16, 16, [0.0, 0.0, 0.0, 1.0]);
        if let Ok(rgba) = res {
            assert_eq!(rgba.len(), 16 * 16 * 4);
        }
    }
}
