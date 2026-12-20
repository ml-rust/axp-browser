//! Hardware `wgpu` WebGL2 WGSL shader pipeline for NDC vertex+color triangles.

use std::sync::Mutex;

use crate::error::ShellError;

/// WGSL shader executing NDC 2D vertex positions with interpolated RGBA colors.
pub const WEBGL2_TRIANGLE_WGSL: &str = r#"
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
    return in.color;
}
"#;

/// Byte stride of a single [`WebGl2Vertex`] (`vec2<f32>` + `vec4<f32>`).
pub const WEBGL2_VERTEX_STRIDE: u64 = 24;

/// Maximum vertex count permitted in a single WebGL2 draw submission.
pub const MAX_WEBGL2_VERTICES: usize = 65_536;

/// Interleaved NDC position and linear/sRGB RGBA vertex passed to [`WebGl2WgpuPipeline`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WebGl2Vertex {
    /// Normalized device coordinates `[x, y]` in `-1.0..=1.0`.
    pub position: [f32; 2],
    /// Vertex RGBA color components in `0.0..=1.0`.
    pub color: [f32; 4],
}

impl WebGl2Vertex {
    /// Serialize this vertex to 24 little-endian bytes without `unsafe` or `bytemuck`.
    #[must_use]
    pub fn to_le_bytes(&self) -> [u8; 24] {
        let mut out = [0u8; 24];
        out[0..4].copy_from_slice(&self.position[0].to_le_bytes());
        out[4..8].copy_from_slice(&self.position[1].to_le_bytes());
        out[8..12].copy_from_slice(&self.color[0].to_le_bytes());
        out[12..16].copy_from_slice(&self.color[1].to_le_bytes());
        out[16..20].copy_from_slice(&self.color[2].to_le_bytes());
        out[20..24].copy_from_slice(&self.color[3].to_le_bytes());
        out
    }
}

struct VertexScratch {
    buffer: Option<(wgpu::Buffer, usize)>,
    bytes: Vec<u8>,
}

impl VertexScratch {
    fn upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        vertices: &[WebGl2Vertex],
    ) -> Result<usize, ShellError> {
        if vertices.is_empty() {
            return Ok(0);
        }
        let required = vertices
            .len()
            .checked_mul(24)
            .ok_or_else(|| ShellError::Present("WebGL2 vertex buffer overflow".to_owned()))?;
        self.bytes.clear();
        self.bytes.reserve(required);
        for v in vertices {
            self.bytes.extend_from_slice(&v.to_le_bytes());
        }
        let needs_alloc = !matches!(self.buffer, Some((_, cap)) if cap >= required);
        if needs_alloc {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("axp-shell-webgl2-vertices"),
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

/// Hardware `wgpu` render pipeline executing WebGL2 NDC vertex+color triangles onto a texture.
pub struct WebGl2WgpuPipeline {
    pipeline: wgpu::RenderPipeline,
    format: wgpu::TextureFormat,
    scratch: Mutex<VertexScratch>,
}

impl WebGl2WgpuPipeline {
    /// Compile [`WEBGL2_TRIANGLE_WGSL`] and build a render pipeline targeting `format`.
    #[must_use]
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("axp-shell-webgl2-triangle-shader"),
            source: wgpu::ShaderSource::Wgsl(WEBGL2_TRIANGLE_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("axp-shell-webgl2-pipeline-layout"),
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
            label: Some("axp-shell-webgl2-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: WEBGL2_VERTEX_STRIDE,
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
                    blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleList,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            format,
            scratch: Mutex::new(VertexScratch {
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

    /// Clear `target` to `clear_color` and draw `vertices` as triangles using `WEBGL2_TRIANGLE_WGSL`.
    pub fn render_triangles_to_texture(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        clear_color: [f64; 4],
        vertices: &[WebGl2Vertex],
    ) -> Result<(), ShellError> {
        if target.width() == 0 || target.height() == 0 {
            return Err(ShellError::Present(
                "WebGL2 render target dimensions must be non-zero".to_owned(),
            ));
        }
        if target.format() != self.format {
            return Err(ShellError::Present(format!(
                "WebGL2 target format {:?} does not match pipeline format {:?}",
                target.format(),
                self.format
            )));
        }
        if vertices.len() > MAX_WEBGL2_VERTICES {
            return Err(ShellError::Present(format!(
                "WebGL2 vertex count {} exceeds MAX_WEBGL2_VERTICES ({MAX_WEBGL2_VERTICES})",
                vertices.len()
            )));
        }
        if !vertices.len().is_multiple_of(3) {
            return Err(ShellError::Present(format!(
                "WebGL2 triangle vertex count must be a multiple of 3, got {}",
                vertices.len()
            )));
        }
        if clear_color.iter().any(|c| !c.is_finite()) {
            return Err(ShellError::Present(
                "WebGL2 clear_color components must be finite".to_owned(),
            ));
        }
        if vertices.iter().any(|v| {
            v.position.iter().any(|p| !p.is_finite()) || v.color.iter().any(|c| !c.is_finite())
        }) {
            return Err(ShellError::Present(
                "WebGL2 vertex position and color components must be finite".to_owned(),
            ));
        }

        let mut scratch = self
            .scratch
            .lock()
            .map_err(|_| ShellError::Present("WebGL2 vertex scratch mutex poisoned".to_owned()))?;
        let byte_len = scratch.upload(device, queue, vertices)?;

        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("axp-shell-webgl2-encoder"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("axp-shell-webgl2-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: clear_color[0],
                            g: clear_color[1],
                            b: clear_color[2],
                            a: clear_color[3],
                        }),
                        store: wgpu::StoreOp::Store,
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
                    .map_err(|_| ShellError::Present("WebGL2 vertex count overflow".to_owned()))?;
                pass.set_pipeline(&self.pipeline);
                pass.set_vertex_buffer(0, buf.slice(0..byte_len as u64));
                pass.draw(0..count, 0..1);
            }
        }
        drop(scratch);
        queue.submit(Some(encoder.finish()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vertex_serializes_24_le_bytes() {
        let v = WebGl2Vertex {
            position: [-0.5, 0.75],
            color: [1.0, 0.25, 0.5, 0.9],
        };
        let bytes = v.to_le_bytes();
        assert_eq!(bytes.len(), 24);
        assert_eq!(f32::from_le_bytes(bytes[0..4].try_into().expect("4")), -0.5);
        assert_eq!(f32::from_le_bytes(bytes[4..8].try_into().expect("4")), 0.75);
        assert_eq!(f32::from_le_bytes(bytes[8..12].try_into().expect("4")), 1.0);
        assert_eq!(
            f32::from_le_bytes(bytes[12..16].try_into().expect("4")),
            0.25
        );
        assert_eq!(
            f32::from_le_bytes(bytes[16..20].try_into().expect("4")),
            0.5
        );
        assert_eq!(
            f32::from_le_bytes(bytes[20..24].try_into().expect("4")),
            0.9
        );
    }

    #[test]
    fn headless_wgpu_validates_webgl2_shader_and_draw() {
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
        });
        let Ok(adapter) = adapter else {
            return;
        };
        let Ok((device, queue)) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
        else {
            return;
        };

        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let pipeline = WebGl2WgpuPipeline::new(&device, format);
        assert_eq!(pipeline.format(), format);

        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("webgl2-test-target"),
            size: wgpu::Extent3d {
                width: 8,
                height: 8,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });

        let tri = [
            WebGl2Vertex {
                position: [-0.8, -0.8],
                color: [1.0, 0.0, 0.0, 1.0],
            },
            WebGl2Vertex {
                position: [0.8, -0.8],
                color: [0.0, 1.0, 0.0, 1.0],
            },
            WebGl2Vertex {
                position: [0.0, 0.8],
                color: [0.0, 0.0, 1.0, 1.0],
            },
        ];
        pipeline
            .render_triangles_to_texture(&device, &queue, &target, [0.1, 0.2, 0.3, 1.0], &tri)
            .expect("webgl2 triangle draw succeeds");

        // Invalid vertex count (not multiple of 3) must fail cleanly.
        assert!(
            pipeline
                .render_triangles_to_texture(&device, &queue, &target, [0.0; 4], &tri[..2])
                .is_err()
        );
    }
}
