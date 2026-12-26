//! `wgpu` zero-copy-style YUV420p video plane with GPU BT.709/BT.601 conversion.

use crate::error::ShellError;
use crate::gpu::COPY_BYTES_PER_ROW_ALIGNMENT;

/// WGSL shader that renders a quad in NDC, converts YUV420p `R8Unorm` planes to RGB,
/// and applies the shared content-pane SDF rounded-corner clip with premultiplied alpha.
pub const VIDEO_YUV_WGSL: &str = r#"
struct VideoPlaneUniform {
    dst_rect_ndc: vec4<f32>,
    color_params: vec4<f32>,
};

struct ContentClipUniform {
    rect_px: vec4<f32>,
    params: vec4<f32>,
};

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@group(0) @binding(0)
var y_tex: texture_2d<f32>;

@group(0) @binding(1)
var u_tex: texture_2d<f32>;

@group(0) @binding(2)
var v_tex: texture_2d<f32>;

@group(0) @binding(3)
var video_sampler: sampler;

@group(0) @binding(4)
var<uniform> params: VideoPlaneUniform;

@group(0) @binding(5)
var<uniform> content_clip: ContentClipUniform;

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VertexOut {
    let min_x = params.dst_rect_ndc.x;
    let min_y = params.dst_rect_ndc.y;
    let max_x = params.dst_rect_ndc.z;
    let max_y = params.dst_rect_ndc.w;

    var positions = array<vec2<f32>, 6>(
        vec2<f32>(min_x, min_y),
        vec2<f32>(max_x, min_y),
        vec2<f32>(max_x, max_y),
        vec2<f32>(min_x, min_y),
        vec2<f32>(max_x, max_y),
        vec2<f32>(min_x, max_y),
    );
    var uvs = array<vec2<f32>, 6>(
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 1.0),
        vec2<f32>(1.0, 0.0),
        vec2<f32>(0.0, 0.0),
    );

    var out: VertexOut;
    out.position = vec4<f32>(positions[idx], 0.0, 1.0);
    out.uv = uvs[idx];
    return out;
}

fn sdf_rounded_clip_alpha(frag_xy: vec2<f32>, rect: vec4<f32>, radius: f32) -> f32 {
    let half_size = rect.zw * 0.5;
    let center = rect.xy + half_size;
    let r = min(max(radius, 0.0), min(half_size.x, half_size.y));
    let q = abs(frag_xy - center) - (half_size - vec2<f32>(r));
    let dist = length(max(q, vec2<f32>(0.0))) + min(max(q.x, q.y), 0.0) - r;
    return clamp(0.5 - dist, 0.0, 1.0);
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let y = textureSample(y_tex, video_sampler, in.uv).r;
    let u = textureSample(u_tex, video_sampler, in.uv).r - 0.5;
    let v = textureSample(v_tex, video_sampler, in.uv).r - 0.5;

    var rgb: vec3<f32>;
    if (params.color_params.x >= 0.5) {
        // Full-range ITU-R BT.601
        rgb = vec3<f32>(
            y + 1.4020 * v,
            y - 0.344136 * u - 0.714136 * v,
            y + 1.7720 * u,
        );
    } else {
        // Full-range ITU-R BT.709
        rgb = vec3<f32>(
            y + 1.5748 * v,
            y - 0.1873 * u - 0.4681 * v,
            y + 1.8556 * u,
        );
    }
    let clamped = clamp(rgb, vec3<f32>(0.0), vec3<f32>(1.0));
    var out_rgb = clamped;
    if (params.color_params.y >= 0.5) {
        let low = clamped / 12.92;
        let high = pow((clamped + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
        out_rgb = select(high, low, clamped <= vec3<f32>(0.04045));
    }
    var clip_alpha = 1.0;
    if (content_clip.params.y >= 0.5 && content_clip.rect_px.z > 0.0 && content_clip.rect_px.w > 0.0) {
        clip_alpha = sdf_rounded_clip_alpha(in.position.xy, content_clip.rect_px, content_clip.params.x);
    }
    return vec4<f32>(out_rgb * clip_alpha, clip_alpha);
}
"#;

/// Color matrix selection for YUV420p-to-RGB conversion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VideoColorMatrix {
    /// ITU-R BT.709 (HD / web default).
    #[default]
    Bt709,
    /// ITU-R BT.601 (SD / legacy).
    Bt601,
}

impl VideoColorMatrix {
    /// Encode the color matrix selector for `VideoPlaneUniform::color_params[0]`.
    #[must_use]
    pub const fn as_uniform_param(self) -> f32 {
        match self {
            Self::Bt709 => 0.0,
            Self::Bt601 => 1.0,
        }
    }
}

/// Destination rectangle in normalized device coordinates (`-1.0..=1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoRectNdc {
    /// Left edge in NDC.
    pub min_x: f32,
    /// Bottom edge in NDC.
    pub min_y: f32,
    /// Right edge in NDC.
    pub max_x: f32,
    /// Top edge in NDC.
    pub max_y: f32,
}

impl VideoRectNdc {
    /// Convert a top-left-origin viewport rectangle in pixels to NDC coordinates.
    #[must_use]
    pub fn from_viewport_px(
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        surface_w: f32,
        surface_h: f32,
    ) -> Self {
        if surface_w <= 0.0 || surface_h <= 0.0 {
            return Self {
                min_x: 0.0,
                min_y: 0.0,
                max_x: 0.0,
                max_y: 0.0,
            };
        }
        let min_x = (x / surface_w) * 2.0 - 1.0;
        let max_x = ((x + w) / surface_w) * 2.0 - 1.0;
        let max_y = 1.0 - (y / surface_h) * 2.0;
        let min_y = 1.0 - ((y + h) / surface_h) * 2.0;
        Self {
            min_x,
            min_y,
            max_x,
            max_y,
        }
    }
}

/// Uniform payload matching the 32-byte WGSL `VideoPlaneUniform` struct layout.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VideoPlaneUniform {
    /// Destination quad bounds `[min_x, min_y, max_x, max_y]` in NDC.
    pub dst_rect_ndc: [f32; 4],
    /// Color parameters (`[0]`: `0.0` = BT.709, `1.0` = BT.601).
    pub color_params: [f32; 4],
}

impl VideoPlaneUniform {
    /// Construct a uniform payload with explicit sRGB render-target linearization flag.
    #[must_use]
    pub const fn with_srgb_target(
        rect: VideoRectNdc,
        color_matrix: VideoColorMatrix,
        target_is_srgb: bool,
    ) -> Self {
        Self {
            dst_rect_ndc: [rect.min_x, rect.min_y, rect.max_x, rect.max_y],
            color_params: [
                color_matrix.as_uniform_param(),
                if target_is_srgb { 1.0 } else { 0.0 },
                0.0,
                0.0,
            ],
        }
    }

    /// Construct a uniform payload from destination bounds and color matrix.
    #[must_use]
    pub const fn new(rect: VideoRectNdc, color_matrix: VideoColorMatrix) -> Self {
        Self::with_srgb_target(rect, color_matrix, false)
    }

    /// Serialize this uniform to 32 little-endian bytes without `unsafe` or `bytemuck`.
    #[must_use]
    pub fn to_le_bytes(&self) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (i, val) in self.dst_rect_ndc.iter().enumerate() {
            let offset = i * 4;
            out[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
        }
        for (i, val) in self.color_params.iter().enumerate() {
            let offset = 16 + i * 4;
            out[offset..offset + 4].copy_from_slice(&val.to_le_bytes());
        }
        out
    }
}

/// Pack a single `R8Unorm` plane into rows aligned to `COPY_BYTES_PER_ROW_ALIGNMENT`.
pub fn pack_r8_plane(width: u32, height: u32, plane: &[u8]) -> Result<(Vec<u8>, u32), ShellError> {
    if width == 0 || height == 0 {
        return Err(ShellError::Present(format!(
            "R8 plane dimensions must be positive: got {width}x{height}"
        )));
    }
    let width_usize = usize::try_from(width)
        .map_err(|_| ShellError::Present("R8 plane width overflow".to_owned()))?;
    let height_usize = usize::try_from(height)
        .map_err(|_| ShellError::Present("R8 plane height overflow".to_owned()))?;
    let expected_len = width_usize
        .checked_mul(height_usize)
        .ok_or_else(|| ShellError::Present("R8 plane byte length overflow".to_owned()))?;
    if plane.len() != expected_len {
        return Err(ShellError::Present(format!(
            "R8 plane size mismatch for {width}x{height}: got {}, need {expected_len}",
            plane.len()
        )));
    }

    let align = COPY_BYTES_PER_ROW_ALIGNMENT;
    let rem = width % align;
    let aligned_stride = if rem == 0 {
        width
    } else {
        width
            .checked_add(align - rem)
            .ok_or_else(|| ShellError::Present("R8 plane aligned stride overflow".to_owned()))?
    };
    let stride_usize = usize::try_from(aligned_stride)
        .map_err(|_| ShellError::Present("R8 plane aligned stride overflow".to_owned()))?;
    let total_bytes = stride_usize
        .checked_mul(height_usize)
        .ok_or_else(|| ShellError::Present("packed R8 plane buffer overflow".to_owned()))?;

    let mut data = vec![0u8; total_bytes];
    for row in 0..height_usize {
        let src_start = row.saturating_mul(width_usize);
        let src_end = src_start.saturating_add(width_usize);
        let dst_start = row.saturating_mul(stride_usize);
        let dst_end = dst_start.saturating_add(width_usize);
        data[dst_start..dst_end].copy_from_slice(&plane[src_start..src_end]);
    }
    Ok((data, aligned_stride))
}

/// CPU reference YUV420p-to-RGB conversion matching [`VIDEO_YUV_WGSL`] coefficients.
#[must_use]
pub fn yuv_to_rgb_ref(y: f32, u: f32, v: f32, matrix: VideoColorMatrix) -> [f32; 3] {
    let cu = u - 0.5;
    let cv = v - 0.5;
    let (r, g, b) = match matrix {
        VideoColorMatrix::Bt601 => (
            y + 1.4020 * cv,
            y - 0.344_136 * cu - 0.714_136 * cv,
            y + 1.7720 * cu,
        ),
        VideoColorMatrix::Bt709 => (
            y + 1.5748 * cv,
            y - 0.1873 * cu - 0.4681 * cv,
            y + 1.8556 * cu,
        ),
    };
    [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]
}

/// GPU-side YUV420p video overlay plane with three `R8Unorm` textures.
pub struct GpuVideoPlane {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    uniform_buffer: wgpu::Buffer,
    clip_uniform_buffer: std::sync::Arc<wgpu::Buffer>,
    y_texture: wgpu::Texture,
    u_texture: wgpu::Texture,
    v_texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    video_width: u32,
    video_height: u32,
    target_is_srgb: bool,
    active: bool,
}

impl GpuVideoPlane {
    /// Create the YUV420p video plane pipeline with an owned content-clip uniform buffer.
    #[must_use]
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let clip_uniform_buffer =
            std::sync::Arc::new(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("axp-shell-video-clip-uniform"),
                size: 32,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        Self::new_with_clip_buffer(device, format, clip_uniform_buffer)
    }

    /// Create the YUV420p video plane pipeline sharing an existing 32-byte `ContentClipUniform`
    /// GPU buffer owned by the compositor's content layer.
    #[must_use]
    pub fn new_with_clip_buffer(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        clip_uniform_buffer: std::sync::Arc<wgpu::Buffer>,
    ) -> Self {
        let (bind_group_layout, sampler, pipeline) = create_video_pipeline(device, format);
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("axp-shell-video-uniform"),
            size: 32,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let (y_texture, u_texture, v_texture, bind_group) = create_yuv_textures(
            device,
            &bind_group_layout,
            &sampler,
            &uniform_buffer,
            &clip_uniform_buffer,
            2,
            2,
        );

        Self {
            pipeline,
            bind_group_layout,
            sampler,
            uniform_buffer,
            clip_uniform_buffer,
            y_texture,
            u_texture,
            v_texture,
            bind_group,
            video_width: 0,
            video_height: 0,
            target_is_srgb: format.is_srgb(),
            active: false,
        }
    }

    /// Update the content-pane rounded-corner SDF clip rectangle in physical pixels.
    pub fn set_content_clip(
        &self,
        queue: &wgpu::Queue,
        x_px: f32,
        y_px: f32,
        width_px: f32,
        height_px: f32,
        radius_px: f32,
    ) {
        let vals = [
            x_px, y_px, width_px, height_px, radius_px, 1.0_f32, 0.0, 0.0,
        ];
        let mut bytes = [0u8; 32];
        for (i, val) in vals.iter().enumerate() {
            bytes[i * 4..(i + 1) * 4].copy_from_slice(&val.to_le_bytes());
        }
        queue.write_buffer(&self.clip_uniform_buffer, 0, &bytes);
    }

    /// Disable rounded-corner SDF clipping on the video plane.
    pub fn clear_content_clip(&self, queue: &wgpu::Queue) {
        queue.write_buffer(&self.clip_uniform_buffer, 0, &[0u8; 32]);
    }

    /// Upload a YUV420p frame and update the destination NDC rectangle and color matrix.
    #[allow(clippy::too_many_arguments)]
    pub fn upload_yuv420p(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        width: u32,
        height: u32,
        y: &[u8],
        u: &[u8],
        v: &[u8],
        color_matrix: VideoColorMatrix,
        rect_ndc: VideoRectNdc,
    ) -> Result<(), ShellError> {
        if width == 0 || height == 0 || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err(ShellError::Present(format!(
                "YUV420p dimensions must be positive and even: got {width}x{height}"
            )));
        }
        let chroma_w = width / 2;
        let chroma_h = height / 2;
        let (y_packed, y_stride) = pack_r8_plane(width, height, y)?;
        let (u_packed, u_stride) = pack_r8_plane(chroma_w, chroma_h, u)?;
        let (v_packed, v_stride) = pack_r8_plane(chroma_w, chroma_h, v)?;

        if self.video_width != width || self.video_height != height {
            let (yt, ut, vt, bg) = create_yuv_textures(
                device,
                &self.bind_group_layout,
                &self.sampler,
                &self.uniform_buffer,
                &self.clip_uniform_buffer,
                width,
                height,
            );
            self.y_texture = yt;
            self.u_texture = ut;
            self.v_texture = vt;
            self.bind_group = bg;
            self.video_width = width;
            self.video_height = height;
        }

        write_r8_texture(queue, &self.y_texture, width, height, y_stride, &y_packed);
        write_r8_texture(
            queue,
            &self.u_texture,
            chroma_w,
            chroma_h,
            u_stride,
            &u_packed,
        );
        write_r8_texture(
            queue,
            &self.v_texture,
            chroma_w,
            chroma_h,
            v_stride,
            &v_packed,
        );

        let uniform =
            VideoPlaneUniform::with_srgb_target(rect_ndc, color_matrix, self.target_is_srgb);
        queue.write_buffer(&self.uniform_buffer, 0, &uniform.to_le_bytes());
        self.active = true;
        Ok(())
    }

    /// Hide the video plane without deallocating textures.
    pub fn clear(&mut self) {
        self.active = false;
    }

    /// Draw the video plane into the active render pass if a frame is active.
    pub fn draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>) {
        if !self.active {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, &self.bind_group, &[]);
        pass.draw(0..6, 0..1);
    }
}

fn texture_binding_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn create_video_pipeline(
    device: &wgpu::Device,
    format: wgpu::TextureFormat,
) -> (wgpu::BindGroupLayout, wgpu::Sampler, wgpu::RenderPipeline) {
    let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("axp-shell-video-yuv-shader"),
        source: wgpu::ShaderSource::Wgsl(VIDEO_YUV_WGSL.into()),
    });
    let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("axp-shell-video-layout"),
        entries: &[
            texture_binding_entry(0),
            texture_binding_entry(1),
            texture_binding_entry(2),
            wgpu::BindGroupLayoutEntry {
                binding: 3,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 5,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    });
    let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("axp-shell-video-sampler"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("axp-shell-video-pipeline-layout"),
        bind_group_layouts: &[Some(&bind_group_layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("axp-shell-video-pipeline"),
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
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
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

fn create_r8_texture(device: &wgpu::Device, label: &str, width: u32, height: u32) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: width.max(1),
            height: height.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn create_yuv_textures(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    uniform_buffer: &wgpu::Buffer,
    clip_uniform_buffer: &wgpu::Buffer,
    width: u32,
    height: u32,
) -> (wgpu::Texture, wgpu::Texture, wgpu::Texture, wgpu::BindGroup) {
    let chroma_w = (width / 2).max(1);
    let chroma_h = (height / 2).max(1);
    let y_tex = create_r8_texture(device, "axp-shell-video-y", width, height);
    let u_tex = create_r8_texture(device, "axp-shell-video-u", chroma_w, chroma_h);
    let v_tex = create_r8_texture(device, "axp-shell-video-v", chroma_w, chroma_h);
    let y_view = y_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let u_view = u_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let v_view = v_tex.create_view(&wgpu::TextureViewDescriptor::default());
    let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("axp-shell-video-bind-group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&y_view),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(&u_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::TextureView(&v_view),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: uniform_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 5,
                resource: clip_uniform_buffer.as_entire_binding(),
            },
        ],
    });
    (y_tex, u_tex, v_tex, bind_group)
}

fn write_r8_texture(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
    bytes_per_row: u32,
    data: &[u8],
) {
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
            rows_per_image: Some(height),
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_rgb_close(actual: [f32; 3], expected: [f32; 3], eps: f32) {
        for i in 0..3 {
            assert!(
                (actual[i] - expected[i]).abs() <= eps,
                "channel {i}: actual {}, expected {}",
                actual[i],
                expected[i]
            );
        }
    }

    #[test]
    fn yuv_to_rgb_ref_matches_bt709_and_bt601() {
        // Neutral black, gray, white produce identical values in both matrices.
        for matrix in [VideoColorMatrix::Bt709, VideoColorMatrix::Bt601] {
            assert_rgb_close(yuv_to_rgb_ref(0.0, 0.5, 0.5, matrix), [0.0, 0.0, 0.0], 1e-5);
            assert_rgb_close(yuv_to_rgb_ref(0.5, 0.5, 0.5, matrix), [0.5, 0.5, 0.5], 1e-5);
            assert_rgb_close(yuv_to_rgb_ref(1.0, 0.5, 0.5, matrix), [1.0, 1.0, 1.0], 1e-5);
        }

        // Verify chroma differentiation between BT.709 and BT.601.
        let bt709 = yuv_to_rgb_ref(0.5, 0.7, 0.8, VideoColorMatrix::Bt709);
        assert_rgb_close(
            bt709,
            [
                0.5 + 1.5748 * 0.3,
                0.5 - 0.1873 * 0.2 - 0.4681 * 0.3,
                0.5 + 1.8556 * 0.2,
            ],
            1e-5,
        );
        let bt601 = yuv_to_rgb_ref(0.5, 0.7, 0.8, VideoColorMatrix::Bt601);
        assert_rgb_close(
            bt601,
            [
                0.5 + 1.4020 * 0.3,
                0.5 - 0.344_136 * 0.2 - 0.714_136 * 0.3,
                0.5 + 1.7720 * 0.2,
            ],
            1e-5,
        );

        // Verify output clamping.
        assert_rgb_close(
            yuv_to_rgb_ref(1.0, 1.0, 1.0, VideoColorMatrix::Bt709),
            [1.0, 1.0 - 0.1873 * 0.5 - 0.4681 * 0.5, 1.0],
            1e-5,
        );
        assert_rgb_close(
            yuv_to_rgb_ref(0.0, 0.0, 0.0, VideoColorMatrix::Bt601),
            [0.0, 0.344_136 * 0.5 + 0.714_136 * 0.5, 0.0],
            1e-5,
        );
    }

    #[test]
    fn video_plane_uniform_serializes_32_le_bytes() {
        let rect = VideoRectNdc {
            min_x: -0.5,
            min_y: -0.25,
            max_x: 0.75,
            max_y: 1.0,
        };
        let uniform = VideoPlaneUniform::new(rect, VideoColorMatrix::Bt601);
        let bytes = uniform.to_le_bytes();
        assert_eq!(bytes.len(), 32);

        let expected = [-0.5_f32, -0.25, 0.75, 1.0, 1.0, 0.0, 0.0, 0.0];
        for (i, exp) in expected.iter().enumerate() {
            let chunk: [u8; 4] = bytes[i * 4..(i + 1) * 4].try_into().expect("4 bytes");
            assert_eq!(f32::from_le_bytes(chunk), *exp);
        }
    }

    #[test]
    fn rect_ndc_converts_viewport_pixels() {
        let full = VideoRectNdc::from_viewport_px(0.0, 0.0, 1280.0, 720.0, 1280.0, 720.0);
        assert_eq!(
            full,
            VideoRectNdc {
                min_x: -1.0,
                min_y: -1.0,
                max_x: 1.0,
                max_y: 1.0,
            }
        );

        let top_left = VideoRectNdc::from_viewport_px(0.0, 0.0, 640.0, 360.0, 1280.0, 720.0);
        assert_eq!(
            top_left,
            VideoRectNdc {
                min_x: -1.0,
                min_y: 0.0,
                max_x: 0.0,
                max_y: 1.0,
            }
        );

        let deg = VideoRectNdc::from_viewport_px(10.0, 10.0, 100.0, 100.0, 0.0, 720.0);
        assert_eq!(deg.min_x, 0.0);
        assert_eq!(deg.max_x, 0.0);
    }

    #[test]
    fn pack_r8_plane_aligns_and_validates() {
        let plane = [1u8, 2, 3, 4, 5, 6];
        let (packed, stride) = pack_r8_plane(3, 2, &plane).expect("pack ok");
        assert_eq!(stride, 256);
        assert_eq!(packed.len(), 512);
        assert_eq!(&packed[0..3], &[1, 2, 3]);
        assert_eq!(&packed[256..259], &[4, 5, 6]);

        let exact = vec![42u8; 256 * 2];
        let (packed_exact, stride_exact) = pack_r8_plane(256, 2, &exact).expect("exact pack");
        assert_eq!(stride_exact, 256);
        assert_eq!(packed_exact.len(), 512);

        assert!(pack_r8_plane(0, 2, &[]).is_err());
        assert!(pack_r8_plane(2, 0, &[]).is_err());
        assert!(pack_r8_plane(3, 2, &[1, 2, 3]).is_err());
        assert!(pack_r8_plane(u32::MAX, 2, &[]).is_err());
    }

    #[test]
    fn headless_wgpu_validates_video_shader_and_upload() {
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

        let mut plane = GpuVideoPlane::new(&device, wgpu::TextureFormat::Rgba8UnormSrgb);
        let y = vec![128u8; 4 * 4];
        let u = vec![128u8; 2 * 2];
        let v = vec![128u8; 2 * 2];
        let rect = VideoRectNdc::from_viewport_px(0.0, 0.0, 4.0, 4.0, 4.0, 4.0);
        plane
            .upload_yuv420p(
                &device,
                &queue,
                4,
                4,
                &y,
                &u,
                &v,
                VideoColorMatrix::Bt709,
                rect,
            )
            .expect("upload succeeds");
        assert!(plane.active);

        // Odd dimensions must fail validation.
        assert!(
            plane
                .upload_yuv420p(
                    &device,
                    &queue,
                    3,
                    4,
                    &y,
                    &u,
                    &v,
                    VideoColorMatrix::Bt709,
                    rect,
                )
                .is_err()
        );

        plane.clear();
        assert!(!plane.active);
    }
}
