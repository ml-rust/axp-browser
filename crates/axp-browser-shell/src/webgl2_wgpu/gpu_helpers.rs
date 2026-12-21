//! Low-level `wgpu` texture creation, upload, pipeline construction, and validation helpers.

use axp_browser_present::MAX_WEBGL2_TEX_DIM;

use crate::error::ShellError;

use super::types::{
    GL_BLEND, GL_DEPTH_TEST, GL_SCISSOR_TEST, GL_STENCIL_TEST, MAX_GPU_TEXTURES,
    MAX_WEBGL2_VERTICES, ReplayState, WEBGL2_VERTEX_STRIDE, WebGl2Vertex,
};

pub(crate) enum DrawKind {
    Arrays { first: u32, count: u32 },
    Indexed { first: u32, count: u32 },
}

pub(crate) fn set_capability(state: &mut ReplayState, cap: u32, enabled: bool) {
    match cap {
        GL_BLEND => state.blend_enabled = enabled,
        GL_DEPTH_TEST => state.depth_enabled = enabled,
        GL_STENCIL_TEST => state.stencil_enabled = enabled,
        GL_SCISSOR_TEST => state.scissor_enabled = enabled,
        _ => {}
    }
}

pub(crate) fn resolve_active_target<'a>(
    default_target: &'a wgpu::Texture,
    state: &'a ReplayState,
) -> &'a wgpu::Texture {
    if let Some(fbo_id) = state.bound_framebuffer
        && let Some(tex_id) = state.fbo_attachments.get(&fbo_id)
        && let Some(tex) = state.textures.get(tex_id)
    {
        return tex;
    }
    default_target
}

pub(crate) fn index_element_stride(index_type: u32) -> Option<usize> {
    match index_type {
        0x1401 => Some(1), // UNSIGNED_BYTE
        0x1403 => Some(2), // UNSIGNED_SHORT
        0x1405 => Some(4), // UNSIGNED_INT
        _ => None,
    }
}

pub(crate) fn create_gpu_texture(
    device: &wgpu::Device,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    label: &str,
) -> Result<wgpu::Texture, ShellError> {
    if width == 0 || height == 0 || width > MAX_WEBGL2_TEX_DIM || height > MAX_WEBGL2_TEX_DIM {
        return Err(ShellError::Present(format!(
            "WebGL2 GPU texture dimensions {width}x{height} out of bounds (1..={MAX_WEBGL2_TEX_DIM})"
        )));
    }
    Ok(device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_DST
            | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    }))
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn upload_gpu_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    state: &mut ReplayState,
    tex_id: u32,
    width: u32,
    height: u32,
    format: wgpu::TextureFormat,
    data: &[u8],
) -> Result<bool, ShellError> {
    if !state.textures.contains_key(&tex_id) && state.textures.len() >= MAX_GPU_TEXTURES {
        return Ok(false);
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| ShellError::Present("WebGL2 texture byte size overflow".to_owned()))?;
    let tex = create_gpu_texture(device, width, height, format, "axp-shell-webgl2-tex")?;
    if data.len() >= expected {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &data[..expected],
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(width.saturating_mul(4)),
                rows_per_image: Some(height),
            },
            wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
        );
    }
    state.textures.insert(tex_id, tex);
    Ok(true)
}

pub(crate) fn build_simple_pipeline(
    device: &wgpu::Device,
    layout: &wgpu::PipelineLayout,
    shader: &wgpu::ShaderModule,
    format: wgpu::TextureFormat,
) -> wgpu::RenderPipeline {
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
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("axp-shell-webgl2-pipeline"),
        layout: Some(layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some("vs_main"),
            buffers: &[Some(wgpu::VertexBufferLayout {
                array_stride: WEBGL2_VERTEX_STRIDE,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: &vertex_attrs,
            })],
            compilation_options: wgpu::PipelineCompilationOptions::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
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
    })
}

pub(crate) fn validate_target_and_vertices(
    target: &wgpu::Texture,
    expected_format: wgpu::TextureFormat,
    clear_color: [f64; 4],
    vertices: &[WebGl2Vertex],
) -> Result<(), ShellError> {
    if target.width() == 0 || target.height() == 0 {
        return Err(ShellError::Present(
            "WebGL2 render target dimensions must be non-zero".to_owned(),
        ));
    }
    if target.format() != expected_format {
        return Err(ShellError::Present(format!(
            "WebGL2 target format {:?} does not match pipeline format {:?}",
            target.format(),
            expected_format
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
    Ok(())
}
