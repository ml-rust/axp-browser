//! Hardware `wgpu` WebGL2 command-buffer execution pipeline.

use std::collections::HashMap;
use std::sync::Mutex;

use axp_browser_present::{WebGl2CommandSurface, WebGl2SurfaceCommand};

use crate::error::ShellError;

use super::gpu_helpers::{
    DrawKind, build_simple_pipeline, create_gpu_texture, index_element_stride,
    resolve_active_target, set_capability, upload_gpu_texture, validate_target_and_vertices,
};
use super::types::{
    GL_COLOR_BUFFER_BIT, GL_FRAMEBUFFER, GL_TEXTURE_2D, MAX_GPU_TEXTURES, MAX_WEBGL2_INDICES,
    MAX_WEBGL2_VERTICES, PipelineKey, ReplayState, WEBGL2_EXTENDED_WGSL, WEBGL2_TRIANGLE_WGSL,
    WEBGL2_VERTEX_STRIDE, WebGl2ExecReport, WebGl2Vertex, map_blend_factor, map_depth_compare,
    transpose_mat4,
};

struct VertexScratch {
    buffer: Option<(wgpu::Buffer, usize)>,
    index_buffer: Option<(wgpu::Buffer, usize)>,
    bytes: Vec<u8>,
    index_bytes: Vec<u8>,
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

    fn upload_indices(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        indices: &[u32],
    ) -> Result<usize, ShellError> {
        if indices.is_empty() {
            return Ok(0);
        }
        let required = indices
            .len()
            .checked_mul(4)
            .ok_or_else(|| ShellError::Present("WebGL2 index buffer overflow".to_owned()))?;
        self.index_bytes.clear();
        self.index_bytes.reserve(required);
        for &idx in indices {
            self.index_bytes.extend_from_slice(&idx.to_le_bytes());
        }
        let needs_alloc = !matches!(self.index_buffer, Some((_, cap)) if cap >= required);
        if needs_alloc {
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("axp-shell-webgl2-indices"),
                size: required as u64,
                usage: wgpu::BufferUsages::INDEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.index_buffer = Some((buffer, required));
        }
        if let Some((ref buf, _)) = self.index_buffer {
            queue.write_buffer(buf, 0, &self.index_bytes);
        }
        Ok(required)
    }
}

/// Hardware `wgpu` render pipeline executing WebGL2 triangles and full command buffers.
pub struct WebGl2WgpuPipeline {
    pipeline: wgpu::RenderPipeline,
    extended_shader: wgpu::ShaderModule,
    uniform_layout: wgpu::BindGroupLayout,
    uniform_pipeline_layout: wgpu::PipelineLayout,
    format: wgpu::TextureFormat,
    scratch: Mutex<VertexScratch>,
    pipeline_cache: Mutex<HashMap<PipelineKey, wgpu::RenderPipeline>>,
}

impl WebGl2WgpuPipeline {
    /// Compile WebGL2 WGSL shaders and build render pipelines targeting `format`.
    #[must_use]
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("axp-shell-webgl2-triangle-shader"),
            source: wgpu::ShaderSource::Wgsl(WEBGL2_TRIANGLE_WGSL.into()),
        });
        let extended_shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("axp-shell-webgl2-extended-shader"),
            source: wgpu::ShaderSource::Wgsl(WEBGL2_EXTENDED_WGSL.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("axp-shell-webgl2-pipeline-layout"),
            bind_group_layouts: &[],
            immediate_size: 0,
        });
        let pipeline = build_simple_pipeline(device, &pipeline_layout, &shader, format);

        let uniform_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("axp-shell-webgl2-uniform-layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let uniform_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("axp-shell-webgl2-uniform-pipeline-layout"),
                bind_group_layouts: &[Some(&uniform_layout)],
                immediate_size: 0,
            });

        Self {
            pipeline,
            extended_shader,
            uniform_layout,
            uniform_pipeline_layout,
            format,
            scratch: Mutex::new(VertexScratch {
                buffer: None,
                index_buffer: None,
                bytes: Vec::new(),
                index_bytes: Vec::new(),
            }),
            pipeline_cache: Mutex::new(HashMap::new()),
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
        validate_target_and_vertices(target, self.format, clear_color, vertices)?;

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

    /// Execute a bounded [`WebGl2CommandSurface`] against `target`.
    pub fn execute_surface(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        surface: &WebGl2CommandSurface,
        vertices: &[WebGl2Vertex],
        indices: &[u32],
    ) -> Result<WebGl2ExecReport, ShellError> {
        self.execute_commands(device, queue, target, &surface.commands, vertices, indices)
    }

    /// Execute an ordered slice of [`WebGl2SurfaceCommand`] items with textures, FBOs, VAOs,
    /// uniforms, blend/depth/stencil states, and indexed draws.
    pub fn execute_commands(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::Texture,
        commands: &[WebGl2SurfaceCommand],
        vertices: &[WebGl2Vertex],
        indices: &[u32],
    ) -> Result<WebGl2ExecReport, ShellError> {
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
        if vertices.len() > MAX_WEBGL2_VERTICES || indices.len() > MAX_WEBGL2_INDICES {
            return Err(ShellError::Present(
                "WebGL2 vertex or index count exceeds maximum".to_owned(),
            ));
        }

        let mut scratch = self
            .scratch
            .lock()
            .map_err(|_| ShellError::Present("WebGL2 vertex scratch mutex poisoned".to_owned()))?;
        let v_bytes = scratch.upload(device, queue, vertices)?;
        let i_bytes = scratch.upload_indices(device, queue, indices)?;

        let mut state = ReplayState::default();
        let mut report = WebGl2ExecReport::default();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("axp-shell-webgl2-cmd-encoder"),
        });

        for cmd in commands {
            report.commands_executed = report.commands_executed.saturating_add(1);
            self.apply_command(
                device,
                queue,
                target,
                &mut encoder,
                &mut state,
                &scratch,
                v_bytes,
                i_bytes,
                vertices.len(),
                indices.len(),
                cmd,
                &mut report,
            )?;
        }

        drop(scratch);
        queue.submit(Some(encoder.finish()));
        Ok(report)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_command(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        default_target: &wgpu::Texture,
        encoder: &mut wgpu::CommandEncoder,
        state: &mut ReplayState,
        scratch: &VertexScratch,
        v_bytes: usize,
        i_bytes: usize,
        v_len: usize,
        i_len: usize,
        cmd: &WebGl2SurfaceCommand,
        report: &mut WebGl2ExecReport,
    ) -> Result<(), ShellError> {
        match cmd {
            WebGl2SurfaceCommand::ClearColor { .. }
            | WebGl2SurfaceCommand::Clear { .. }
            | WebGl2SurfaceCommand::Viewport { .. }
            | WebGl2SurfaceCommand::Scissor { .. }
            | WebGl2SurfaceCommand::Enable { .. }
            | WebGl2SurfaceCommand::Disable { .. }
            | WebGl2SurfaceCommand::BlendFunc { .. }
            | WebGl2SurfaceCommand::DepthFunc { .. }
            | WebGl2SurfaceCommand::Uniform4f { .. }
            | WebGl2SurfaceCommand::UniformMatrix4fv { .. } => {
                Self::apply_state_cmd(default_target, encoder, state, cmd);
            }
            WebGl2SurfaceCommand::CreateTexture { .. }
            | WebGl2SurfaceCommand::BindTexture { .. }
            | WebGl2SurfaceCommand::TexImage2D { .. }
            | WebGl2SurfaceCommand::CreateFramebuffer { .. }
            | WebGl2SurfaceCommand::BindFramebuffer { .. }
            | WebGl2SurfaceCommand::FramebufferTexture2D { .. }
            | WebGl2SurfaceCommand::CreateVertexArray { .. }
            | WebGl2SurfaceCommand::BindVertexArray { .. } => {
                self.apply_resource_cmd(device, queue, state, cmd, report)?;
            }
            WebGl2SurfaceCommand::DrawArrays { .. } | WebGl2SurfaceCommand::DrawElements { .. } => {
                self.apply_draw_cmd(
                    device,
                    queue,
                    default_target,
                    encoder,
                    state,
                    scratch,
                    v_bytes,
                    i_bytes,
                    v_len,
                    i_len,
                    cmd,
                    report,
                )?;
            }
            WebGl2SurfaceCommand::BindBuffer { .. }
            | WebGl2SurfaceCommand::BufferData { .. }
            | WebGl2SurfaceCommand::TexParameteri { .. }
            | WebGl2SurfaceCommand::Uniform1f { .. }
            | WebGl2SurfaceCommand::Uniform2f { .. }
            | WebGl2SurfaceCommand::UseProgram { .. } => {}
        }
        Ok(())
    }

    fn apply_state_cmd(
        default_target: &wgpu::Texture,
        encoder: &mut wgpu::CommandEncoder,
        state: &mut ReplayState,
        cmd: &WebGl2SurfaceCommand,
    ) {
        match cmd {
            WebGl2SurfaceCommand::ClearColor { r, g, b, a } => {
                state.clear_color = [
                    f64::from(r.clamp(0.0, 1.0)),
                    f64::from(g.clamp(0.0, 1.0)),
                    f64::from(b.clamp(0.0, 1.0)),
                    f64::from(a.clamp(0.0, 1.0)),
                ];
            }
            WebGl2SurfaceCommand::Clear { mask } => {
                if mask & GL_COLOR_BUFFER_BIT != 0 {
                    let tex = resolve_active_target(default_target, state);
                    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
                    let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                        label: Some("axp-shell-webgl2-clear-pass"),
                        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                            view: &view,
                            depth_slice: None,
                            resolve_target: None,
                            ops: wgpu::Operations {
                                load: wgpu::LoadOp::Clear(wgpu::Color {
                                    r: state.clear_color[0],
                                    g: state.clear_color[1],
                                    b: state.clear_color[2],
                                    a: state.clear_color[3],
                                }),
                                store: wgpu::StoreOp::Store,
                            },
                        })],
                        depth_stencil_attachment: None,
                        occlusion_query_set: None,
                        timestamp_writes: None,
                        multiview_mask: None,
                    });
                }
            }
            WebGl2SurfaceCommand::Viewport {
                x,
                y,
                width,
                height,
            } => {
                if *width > 0 && *height > 0 {
                    state.viewport = Some((
                        (*x).max(0) as f32,
                        (*y).max(0) as f32,
                        *width as f32,
                        *height as f32,
                    ));
                }
            }
            WebGl2SurfaceCommand::Scissor {
                x,
                y,
                width,
                height,
            } => {
                if *width > 0 && *height > 0 {
                    state.scissor = Some((
                        (*x).max(0) as u32,
                        (*y).max(0) as u32,
                        *width as u32,
                        *height as u32,
                    ));
                }
            }
            WebGl2SurfaceCommand::Enable { cap } => set_capability(state, *cap, true),
            WebGl2SurfaceCommand::Disable { cap } => set_capability(state, *cap, false),
            WebGl2SurfaceCommand::BlendFunc { sfactor, dfactor } => {
                state.blend_src = *sfactor;
                state.blend_dst = *dfactor;
            }
            WebGl2SurfaceCommand::DepthFunc { func } => state.depth_func = *func,
            WebGl2SurfaceCommand::Uniform4f { v0, v1, v2, v3, .. } => {
                state.color_tint = [*v0, *v1, *v2, *v3];
            }
            WebGl2SurfaceCommand::UniformMatrix4fv {
                transpose, value, ..
            } => {
                state.transform = if *transpose {
                    transpose_mat4(*value)
                } else {
                    *value
                };
            }
            _ => {}
        }
    }

    fn apply_resource_cmd(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        state: &mut ReplayState,
        cmd: &WebGl2SurfaceCommand,
        report: &mut WebGl2ExecReport,
    ) -> Result<(), ShellError> {
        match cmd {
            WebGl2SurfaceCommand::CreateTexture { id } => {
                if !state.textures.contains_key(id) && state.textures.len() < MAX_GPU_TEXTURES {
                    let tex =
                        create_gpu_texture(device, 1, 1, self.format, "axp-shell-webgl2-tex-init")?;
                    state.textures.insert(*id, tex);
                }
            }
            WebGl2SurfaceCommand::BindTexture { target, texture } => {
                if *target == GL_TEXTURE_2D {
                    state.bound_texture = *texture;
                }
            }
            WebGl2SurfaceCommand::TexImage2D {
                width,
                height,
                data,
                ..
            } => {
                if let Some(tex_id) = state.bound_texture
                    && *width > 0
                    && *height > 0
                    && upload_gpu_texture(
                        device,
                        queue,
                        state,
                        tex_id,
                        *width,
                        *height,
                        self.format,
                        data,
                    )?
                {
                    report.textures_uploaded = report.textures_uploaded.saturating_add(1);
                }
            }
            WebGl2SurfaceCommand::CreateFramebuffer { .. } => {
                report.framebuffers_created = report.framebuffers_created.saturating_add(1);
            }
            WebGl2SurfaceCommand::BindFramebuffer {
                target,
                framebuffer,
            } => {
                if *target == GL_FRAMEBUFFER {
                    state.bound_framebuffer = *framebuffer;
                }
            }
            WebGl2SurfaceCommand::FramebufferTexture2D { texture, .. } => {
                if let Some(fbo_id) = state.bound_framebuffer {
                    if let Some(tex_id) = texture {
                        state.fbo_attachments.insert(fbo_id, *tex_id);
                    } else {
                        state.fbo_attachments.remove(&fbo_id);
                    }
                }
            }
            WebGl2SurfaceCommand::CreateVertexArray { id } => {
                state.vaos.insert(*id);
                report.vaos_created = report.vaos_created.saturating_add(1);
            }
            WebGl2SurfaceCommand::BindVertexArray { vao } => state.bound_vao = *vao,
            _ => {}
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_draw_cmd(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        default_target: &wgpu::Texture,
        encoder: &mut wgpu::CommandEncoder,
        state: &ReplayState,
        scratch: &VertexScratch,
        v_bytes: usize,
        i_bytes: usize,
        v_len: usize,
        i_len: usize,
        cmd: &WebGl2SurfaceCommand,
        report: &mut WebGl2ExecReport,
    ) -> Result<(), ShellError> {
        match cmd {
            WebGl2SurfaceCommand::DrawArrays { first, count, .. } => {
                if v_bytes > 0 && *count > 0 && *first < v_len {
                    let safe_count = (*count).min(v_len - *first);
                    self.record_draw(
                        device,
                        queue,
                        default_target,
                        encoder,
                        state,
                        scratch,
                        v_bytes,
                        i_bytes,
                        DrawKind::Arrays {
                            first: *first as u32,
                            count: safe_count as u32,
                        },
                    )?;
                    report.draws_submitted = report.draws_submitted.saturating_add(1);
                }
            }
            WebGl2SurfaceCommand::DrawElements {
                count,
                index_type,
                offset,
                ..
            } => {
                let Some(stride) = index_element_stride(*index_type) else {
                    return Err(ShellError::Present(format!(
                        "unsupported WebGL2 index type {index_type:#x}"
                    )));
                };
                if !offset.is_multiple_of(stride) {
                    return Err(ShellError::Present(format!(
                        "WebGL2 DrawElements offset {offset} is not aligned to stride {stride}"
                    )));
                }
                let first_idx = *offset / stride;
                if v_bytes > 0 && i_bytes > 0 && *count > 0 && first_idx < i_len {
                    let safe_count = (*count).min(i_len - first_idx);
                    self.record_draw(
                        device,
                        queue,
                        default_target,
                        encoder,
                        state,
                        scratch,
                        v_bytes,
                        i_bytes,
                        DrawKind::Indexed {
                            first: first_idx as u32,
                            count: safe_count as u32,
                        },
                    )?;
                    report.draws_submitted = report.draws_submitted.saturating_add(1);
                }
            }
            _ => {}
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn record_draw(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        default_target: &wgpu::Texture,
        encoder: &mut wgpu::CommandEncoder,
        state: &ReplayState,
        scratch: &VertexScratch,
        v_bytes: usize,
        i_bytes: usize,
        kind: DrawKind,
    ) -> Result<(), ShellError> {
        let uniform_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("axp-shell-webgl2-draw-uniforms"),
            size: 80,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        queue.write_buffer(&uniform_buffer, 0, &state.uniforms_bytes());
        let uniform_bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("axp-shell-webgl2-draw-uniform-bg"),
            layout: &self.uniform_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform_buffer.as_entire_binding(),
            }],
        });
        let key = state.pipeline_key();
        let mut cache = self
            .pipeline_cache
            .lock()
            .map_err(|_| ShellError::Present("WebGL2 pipeline cache mutex poisoned".to_owned()))?;
        let pipeline = cache
            .entry(key)
            .or_insert_with(|| self.build_specialized_pipeline(device, key));

        let tex = resolve_active_target(default_target, state);
        let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("axp-shell-webgl2-draw-pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Load,
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            occlusion_query_set: None,
            timestamp_writes: None,
            multiview_mask: None,
        });
        if let Some((vx, vy, vw, vh)) = state.viewport {
            let max_w = tex.width() as f32;
            let max_h = tex.height() as f32;
            let safe_x = vx.clamp(0.0, (max_w - 1.0).max(0.0));
            let safe_y = vy.clamp(0.0, (max_h - 1.0).max(0.0));
            let safe_w = vw.clamp(1.0, (max_w - safe_x).max(1.0));
            let safe_h = vh.clamp(1.0, (max_h - safe_y).max(1.0));
            pass.set_viewport(safe_x, safe_y, safe_w, safe_h, 0.0, 1.0);
        }
        if state.scissor_enabled
            && let Some((sx, sy, sw, sh)) = state.scissor
        {
            let max_w = tex.width();
            let max_h = tex.height();
            let safe_x = sx.min(max_w.saturating_sub(1));
            let safe_y = sy.min(max_h.saturating_sub(1));
            let safe_w = sw.min(max_w.saturating_sub(safe_x)).max(1);
            let safe_h = sh.min(max_h.saturating_sub(safe_y)).max(1);
            pass.set_scissor_rect(safe_x, safe_y, safe_w, safe_h);
        }
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &uniform_bind_group, &[]);
        if let Some((ref vbuf, _)) = scratch.buffer {
            pass.set_vertex_buffer(0, vbuf.slice(0..v_bytes as u64));
            match kind {
                DrawKind::Arrays { first, count } => {
                    pass.draw(first..first.saturating_add(count), 0..1);
                }
                DrawKind::Indexed { first, count } => {
                    if let Some((ref ibuf, _)) = scratch.index_buffer {
                        pass.set_index_buffer(
                            ibuf.slice(0..i_bytes as u64),
                            wgpu::IndexFormat::Uint32,
                        );
                        pass.draw_indexed(first..first.saturating_add(count), 0, 0..1);
                    }
                }
            }
        }
        Ok(())
    }

    fn build_specialized_pipeline(
        &self,
        device: &wgpu::Device,
        key: PipelineKey,
    ) -> wgpu::RenderPipeline {
        let blend = key.blend_enabled.then(|| {
            let src = map_blend_factor(key.blend_src);
            let dst = map_blend_factor(key.blend_dst);
            wgpu::BlendState {
                color: wgpu::BlendComponent {
                    src_factor: src,
                    dst_factor: dst,
                    operation: wgpu::BlendOperation::Add,
                },
                alpha: wgpu::BlendComponent {
                    src_factor: src,
                    dst_factor: dst,
                    operation: wgpu::BlendOperation::Add,
                },
            }
        });
        let _depth_compare = map_depth_compare(key.depth_func);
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
            label: Some("axp-shell-webgl2-specialized-pipeline"),
            layout: Some(&self.uniform_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &self.extended_shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: WEBGL2_VERTEX_STRIDE,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &vertex_attrs,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &self.extended_shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: self.format,
                    blend,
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
}

#[cfg(test)]
mod tests {
    use super::super::types::{
        GL_BLEND, GL_DEPTH_TEST, GL_LEQUAL, GL_ONE_MINUS_SRC_ALPHA, GL_SRC_ALPHA,
    };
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

    fn request_test_device() -> Option<(wgpu::Device, wgpu::Queue)> {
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
        .ok()?;
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).ok()
    }

    #[test]
    fn headless_wgpu_executes_triangles_and_command_buffer() {
        let Some((device, queue)) = request_test_device() else {
            return;
        };

        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        let pipeline = WebGl2WgpuPipeline::new(&device, format);
        assert_eq!(pipeline.format(), format);

        let target = create_gpu_texture(&device, 8, 8, format, "webgl2-test-target")
            .expect("valid test target");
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

        let commands = vec![
            WebGl2SurfaceCommand::ClearColor {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
            WebGl2SurfaceCommand::Clear {
                mask: GL_COLOR_BUFFER_BIT,
            },
            WebGl2SurfaceCommand::Enable { cap: GL_BLEND },
            WebGl2SurfaceCommand::BlendFunc {
                sfactor: GL_SRC_ALPHA,
                dfactor: GL_ONE_MINUS_SRC_ALPHA,
            },
            WebGl2SurfaceCommand::Enable { cap: GL_DEPTH_TEST },
            WebGl2SurfaceCommand::DepthFunc { func: GL_LEQUAL },
            WebGl2SurfaceCommand::CreateTexture { id: 1 },
            WebGl2SurfaceCommand::BindTexture {
                target: GL_TEXTURE_2D,
                texture: Some(1),
            },
            WebGl2SurfaceCommand::TexImage2D {
                target: GL_TEXTURE_2D,
                level: 0,
                internal_format: 0x1908,
                width: 2,
                height: 2,
                format: 0x1908,
                pixel_type: 0x1401,
                data: vec![255; 16],
            },
            WebGl2SurfaceCommand::CreateFramebuffer { id: 1 },
            WebGl2SurfaceCommand::CreateVertexArray { id: 1 },
            WebGl2SurfaceCommand::BindVertexArray { vao: Some(1) },
            WebGl2SurfaceCommand::Viewport {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            },
            WebGl2SurfaceCommand::DrawElements {
                mode: 0x0004,
                count: 3,
                index_type: 0x1405,
                offset: 0,
            },
        ];
        let surface = WebGl2CommandSurface::new(1, 8, 8, commands).expect("valid surface");
        let report = pipeline
            .execute_surface(&device, &queue, &target, &surface, &tri, &[0, 1, 2])
            .expect("command buffer executes");
        assert_eq!(report.draws_submitted, 1);
        assert_eq!(report.textures_uploaded, 1);
        assert_eq!(report.framebuffers_created, 1);
        assert_eq!(report.vaos_created, 1);

        assert!(
            pipeline
                .render_triangles_to_texture(&device, &queue, &target, [0.0; 4], &tri[..2])
                .is_err()
        );
    }
}
