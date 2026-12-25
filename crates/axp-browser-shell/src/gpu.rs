//! Cross-OS `wgpu` GPU compositor with damage-rect partial texture uploads.

use std::sync::Arc;

use axp_browser_present::{DamageRect, validate_canvas_budget};
use winit::window::Window;

use crate::error::ShellError;
use crate::gpu_video::{GpuVideoPlane, VideoColorMatrix, VideoRectNdc};
use crate::webgl2_wgpu::{WebGl2Vertex, WebGl2WgpuPipeline};

/// Alignment required by `wgpu` for `bytes_per_row` in texture uploads.
pub const COPY_BYTES_PER_ROW_ALIGNMENT: u32 = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;

const FULLSCREEN_SHADER: &str = r#"
struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VertexOut {
    var positions = array<vec2<f32>, 3>(
        vec2<f32>(-1.0, -3.0),
        vec2<f32>(3.0, 1.0),
        vec2<f32>(-1.0, 1.0),
    );
    var uvs = array<vec2<f32>, 3>(
        vec2<f32>(0.0, 2.0),
        vec2<f32>(2.0, 0.0),
        vec2<f32>(0.0, 0.0),
    );
    var out: VertexOut;
    out.position = vec4<f32>(positions[idx], 0.0, 1.0);
    out.uv = uvs[idx];
    return out;
}

@group(0) @binding(0)
var pane_tex: texture_2d<f32>;

@group(0) @binding(1)
var pane_sampler: sampler;

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    return textureSample(pane_tex, pane_sampler, in.uv);
}
"#;

/// Packed dirty sub-rectangle buffer aligned for `wgpu::Queue::write_texture`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackedDamageUpload {
    /// Clamped damage rectangle inside the source image.
    pub rect: DamageRect,
    /// Aligned row stride in bytes (multiple of [`COPY_BYTES_PER_ROW_ALIGNMENT`]).
    pub bytes_per_row: u32,
    /// Contiguous packed RGBA8 rows ready for upload.
    pub data: Vec<u8>,
}

/// Clamp `damage` to `(width, height)`. Returns `None` when the clamped area is empty.
#[must_use]
pub fn clamp_damage_rect(damage: DamageRect, width: u32, height: u32) -> Option<DamageRect> {
    let x = damage.x.min(width);
    let y = damage.y.min(height);
    let max_w = width.saturating_sub(x);
    let max_h = height.saturating_sub(y);
    let w = damage.width.min(max_w);
    let h = damage.height.min(max_h);
    if w == 0 || h == 0 {
        return None;
    }
    Some(DamageRect {
        x,
        y,
        width: w,
        height: h,
    })
}

/// Round `row_bytes` up to the next multiple of [`COPY_BYTES_PER_ROW_ALIGNMENT`].
#[must_use]
pub fn align_bytes_per_row(row_bytes: u32) -> u32 {
    let align = COPY_BYTES_PER_ROW_ALIGNMENT;
    let rem = row_bytes % align;
    if rem == 0 {
        row_bytes
    } else {
        row_bytes.saturating_add(align - rem)
    }
}

/// Extract and row-align a dirty RGBA8 sub-rectangle for `queue.write_texture`.
pub fn pack_damage_subrect(
    width: u32,
    height: u32,
    rgba: &[u8],
    damage: DamageRect,
) -> Result<Option<PackedDamageUpload>, ShellError> {
    let expected_len = usize::try_from(
        validate_canvas_budget(width, height)
            .map_err(|err| ShellError::Present(err.to_string()))?,
    )
    .map_err(|_| ShellError::Present("canvas byte length overflow".to_owned()))?;
    if rgba.len() < expected_len {
        return Err(ShellError::Present(format!(
            "rgba buffer too small: got {}, need {expected_len}",
            rgba.len()
        )));
    }
    let Some(rect) = clamp_damage_rect(damage, width, height) else {
        return Ok(None);
    };

    let src_stride = usize::try_from(width)
        .map_err(|_| ShellError::Present("width overflow".to_owned()))?
        .saturating_mul(4);
    let copy_row_bytes = rect.width.saturating_mul(4);
    let aligned_stride = align_bytes_per_row(copy_row_bytes);
    let aligned_stride_usize = usize::try_from(aligned_stride)
        .map_err(|_| ShellError::Present("aligned stride overflow".to_owned()))?;
    let copy_row_usize = usize::try_from(copy_row_bytes)
        .map_err(|_| ShellError::Present("copy row overflow".to_owned()))?;
    let rect_h_usize = usize::try_from(rect.height)
        .map_err(|_| ShellError::Present("height overflow".to_owned()))?;
    let rect_x_bytes = usize::try_from(rect.x)
        .map_err(|_| ShellError::Present("rect.x overflow".to_owned()))?
        .saturating_mul(4);
    let rect_y_usize =
        usize::try_from(rect.y).map_err(|_| ShellError::Present("rect.y overflow".to_owned()))?;

    let total_bytes = aligned_stride_usize
        .checked_mul(rect_h_usize)
        .ok_or_else(|| ShellError::Present("packed damage buffer size overflow".to_owned()))?;
    let mut data = vec![0u8; total_bytes];
    for row in 0..rect_h_usize {
        let src_start = (rect_y_usize + row)
            .saturating_mul(src_stride)
            .saturating_add(rect_x_bytes);
        let src_end = src_start.saturating_add(copy_row_usize);
        let dst_start = row.saturating_mul(aligned_stride_usize);
        let dst_end = dst_start.saturating_add(copy_row_usize);
        data[dst_start..dst_end].copy_from_slice(&rgba[src_start..src_end]);
    }

    Ok(Some(PackedDamageUpload {
        rect,
        bytes_per_row: aligned_stride,
        data,
    }))
}

/// Safe `wgpu` fullscreen textured-quad compositor for desktop shell pane surfaces.
pub struct GpuCompositor {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    pane_texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    tex_width: u32,
    tex_height: u32,
    hardware_accelerated: bool,
    video_plane: GpuVideoPlane,
    webgl2_pipeline: WebGl2WgpuPipeline,
}

fn request_adapter_with_fallback(
    instance: &wgpu::Instance,
    surface: &wgpu::Surface<'_>,
) -> Result<wgpu::Adapter, ShellError> {
    match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        compatible_surface: Some(surface),
        force_fallback_adapter: false,
        ..Default::default()
    })) {
        Ok(adapter) => Ok(adapter),
        Err(hw_err) => {
            eprintln!(
                "axp-browser-shell: hardware wgpu adapter unavailable ({hw_err}); retrying with software fallback adapter"
            );
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::LowPower,
                compatible_surface: Some(surface),
                force_fallback_adapter: true,
                ..Default::default()
            }))
            .map_err(|sw_err| {
                ShellError::GpuInit(format!(
                    "hardware adapter failed ({hw_err}); software fallback failed ({sw_err})"
                ))
            })
        }
    }
}

impl GpuCompositor {
    /// Initialize a `wgpu` surface, device, pipeline, and initial RGBA8 pane texture.
    pub fn new(window: Arc<Window>) -> Result<Self, ShellError> {
        let size = window.inner_size();
        let width = size.width.max(1);
        let height = size.height.max(1);

        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let surface = instance
            .create_surface(Arc::clone(&window))
            .map_err(|err| ShellError::Surface(err.to_string()))?;

        let adapter = request_adapter_with_fallback(&instance, &surface)?;
        let hardware_accelerated = !matches!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);

        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .map_err(|err| ShellError::GpuInit(err.to_string()))?;

        let caps = surface.get_capabilities(&adapter);
        let format = caps
            .formats
            .iter()
            .copied()
            .find(wgpu::TextureFormat::is_srgb)
            .or_else(|| caps.formats.first().copied())
            .ok_or_else(|| ShellError::Surface("no supported surface formats".to_owned()))?;

        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            width,
            height,
            present_mode: wgpu::PresentMode::Fifo,
            alpha_mode: caps
                .alpha_modes
                .first()
                .copied()
                .unwrap_or(wgpu::CompositeAlphaMode::Auto),
            view_formats: Vec::new(),
            desired_maximum_frame_latency: 2,
        };
        surface.configure(&device, &config);

        let (bind_group_layout, sampler, pipeline) = create_pipeline(&device, format);
        let (pane_texture, bind_group) =
            create_pane_texture(&device, &bind_group_layout, &sampler, width, height);
        let video_plane = GpuVideoPlane::new(&device, format);
        let webgl2_pipeline = WebGl2WgpuPipeline::new(&device, format);

        Ok(Self {
            surface,
            device,
            queue,
            config,
            pipeline,
            bind_group_layout,
            sampler,
            pane_texture,
            bind_group,
            tex_width: width,
            tex_height: height,
            hardware_accelerated,
            video_plane,
            webgl2_pipeline,
        })
    }

    /// Return `true` when the active `wgpu` adapter is hardware-accelerated rather than CPU rasterization.
    #[must_use]
    pub fn is_hardware_accelerated(&self) -> bool {
        self.hardware_accelerated
    }

    /// Resize the presentation surface configuration.
    pub fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(&self.device, &self.config);
    }

    /// Upload only the clamped dirty RGBA8 sub-rectangle to the pane texture.
    pub fn upload_damage(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        damage: DamageRect,
    ) -> Result<(), ShellError> {
        let Some(packed) = pack_damage_subrect(width, height, rgba, damage)? else {
            return Ok(());
        };
        if self.tex_width != width || self.tex_height != height {
            let (tex, bg) = create_pane_texture(
                &self.device,
                &self.bind_group_layout,
                &self.sampler,
                width,
                height,
            );
            self.pane_texture = tex;
            self.bind_group = bg;
            self.tex_width = width;
            self.tex_height = height;
        }
        self.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.pane_texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: packed.rect.x,
                    y: packed.rect.y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &packed.data,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(packed.bytes_per_row),
                rows_per_image: Some(packed.rect.height),
            },
            wgpu::Extent3d {
                width: packed.rect.width,
                height: packed.rect.height,
                depth_or_array_layers: 1,
            },
        );
        Ok(())
    }

    /// Upload a YUV420p video frame to the GPU video overlay plane.
    #[allow(clippy::too_many_arguments)]
    pub fn upload_video_yuv420p(
        &mut self,
        width: u32,
        height: u32,
        y: &[u8],
        u: &[u8],
        v: &[u8],
        color_matrix: VideoColorMatrix,
        rect_ndc: VideoRectNdc,
    ) -> Result<(), ShellError> {
        self.video_plane.upload_yuv420p(
            &self.device,
            &self.queue,
            width,
            height,
            y,
            u,
            v,
            color_matrix,
            rect_ndc,
        )
    }

    /// Clear the active GPU video overlay plane.
    pub fn clear_video_plane(&mut self) {
        self.video_plane.clear();
    }

    /// Borrow the compositor's [`WebGl2WgpuPipeline`].
    #[must_use]
    pub fn webgl2_pipeline(&self) -> &WebGl2WgpuPipeline {
        &self.webgl2_pipeline
    }

    /// Render a WebGL2 triangle overlay into an offscreen `wgpu::Texture` matching the
    /// compositor surface format.
    pub fn render_webgl2_overlay(
        &self,
        vertices: &[WebGl2Vertex],
        clear_color: [f64; 4],
        width: u32,
        height: u32,
    ) -> Result<wgpu::Texture, ShellError> {
        if width == 0 || height == 0 {
            return Err(ShellError::Present(
                "WebGL2 overlay dimensions must be non-zero".to_owned(),
            ));
        }
        let max_dim = self.device.limits().max_texture_dimension_2d;
        if width > max_dim || height > max_dim {
            return Err(ShellError::Present(format!(
                "WebGL2 overlay dimensions {width}x{height} exceed device limit {max_dim}"
            )));
        }
        validate_canvas_budget(width, height)
            .map_err(|err| ShellError::Present(err.to_string()))?;
        let target = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("axp-shell-webgl2-overlay"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: self.config.format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        self.webgl2_pipeline.render_triangles_to_texture(
            &self.device,
            &self.queue,
            &target,
            clear_color,
            vertices,
        )?;
        Ok(target)
    }

    /// Render the current pane texture to the swapchain surface.
    pub fn render(&mut self) -> Result<(), ShellError> {
        let (frame, reconfigure_after) = match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex) => (tex, false),
            wgpu::CurrentSurfaceTexture::Suboptimal(tex) => (tex, true),
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                if self.config.width > 0 && self.config.height > 0 {
                    self.surface.configure(&self.device, &self.config);
                }
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Occluded | wgpu::CurrentSurfaceTexture::Timeout => {
                return Ok(());
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                return Err(ShellError::Surface("surface validation error".to_owned()));
            }
        };
        let view = frame
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("axp-shell-frame"),
            });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("axp-shell-quad"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.08,
                            g: 0.09,
                            b: 0.11,
                            a: 1.0,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.draw(0..3, 0..1);
            self.video_plane.draw(&mut pass);
        }
        self.queue.submit(Some(encoder.finish()));
        self.queue.present(frame);
        if reconfigure_after && self.config.width > 0 && self.config.height > 0 {
            self.surface.configure(&self.device, &self.config);
        }
        Ok(())
    }
}

fn create_pipeline(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
) -> (wgpu::BindGroupLayout, wgpu::Sampler, wgpu::RenderPipeline) {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("axp-shell-fullscreen-shader"),
        source: wgpu::ShaderSource::Wgsl(FULLSCREEN_SHADER.into()),
    });
    let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("axp-shell-pane-layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("axp-shell-pane-sampler"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("axp-shell-pipeline-layout"),
        bind_group_layouts: &[Some(&bind_group_layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("axp-shell-pipeline"),
        layout: Some(&pipeline_layout),
        vertex: wgpu::VertexState {
            module: &shader,
            entry_point: Some("vs_main"),
            buffers: &[],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: &shader,
            entry_point: Some("fs_main"),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: Some(wgpu::BlendState::REPLACE),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    });
    (bind_group_layout, sampler, pipeline)
}

fn create_pane_texture(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::BindGroup) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("axp-shell-pane-texture"),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("axp-shell-pane-bind-group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    });
    (texture, bind_group)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligns_bytes_per_row_to_256() {
        assert_eq!(align_bytes_per_row(4), 256);
        assert_eq!(align_bytes_per_row(256), 256);
        assert_eq!(align_bytes_per_row(260), 512);
    }

    #[test]
    fn clamps_damage_and_packs_subrect_rows() {
        let width = 4u32;
        let height = 4u32;
        let mut rgba = vec![0u8; (width * height * 4) as usize];
        // Paint pixel (2, 1) and (3, 1) with distinct markers.
        let p21 = ((width + 2) * 4) as usize;
        rgba[p21..p21 + 4].copy_from_slice(&[10, 20, 30, 255]);
        let p31 = ((width + 3) * 4) as usize;
        rgba[p31..p31 + 4].copy_from_slice(&[40, 50, 60, 255]);

        let packed = pack_damage_subrect(
            width,
            height,
            &rgba,
            DamageRect {
                x: 2,
                y: 1,
                width: 10,
                height: 2,
            },
        )
        .expect("pack ok")
        .expect("non-empty");

        assert_eq!(
            packed.rect,
            DamageRect {
                x: 2,
                y: 1,
                width: 2,
                height: 2
            }
        );
        assert_eq!(packed.bytes_per_row, 256);
        assert_eq!(packed.data.len(), 256 * 2);
        assert_eq!(&packed.data[0..4], &[10, 20, 30, 255]);
        assert_eq!(&packed.data[4..8], &[40, 50, 60, 255]);
    }

    #[test]
    fn returns_none_for_out_of_bounds_damage() {
        let rgba = vec![0u8; 4 * 4 * 4];
        let packed = pack_damage_subrect(
            4,
            4,
            &rgba,
            DamageRect {
                x: 10,
                y: 10,
                width: 2,
                height: 2,
            },
        )
        .expect("pack ok");
        assert!(packed.is_none());
    }
}
