//! Bounded, sandboxed WebGL2 command buffer and software triangle rasterizer.
//!
//! Records typed WebGL2 draw/state commands and executes them directly into a
//! bounded RGBA8 framebuffer using barycentric triangle rasterization so
//! `<canvas>.getContext("webgl2")` composites cleanly into `CoreRenderer` captures
//! without GPU process access or `unsafe` code.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::error::CoreEngineError;
pub(crate) use crate::webgl2_commands::MAX_BUFFER_FLOATS;
pub use crate::webgl2_commands::{
    ALWAYS, ARRAY_BUFFER, BLEND, COLOR_ATTACHMENT0, COLOR_BUFFER_BIT, COMPILE_STATUS,
    DEPTH_BUFFER_BIT, DEPTH_TEST, DYNAMIC_DRAW, ELEMENT_ARRAY_BUFFER, EQUAL, FLOAT,
    FRAGMENT_SHADER, FRAMEBUFFER, LEQUAL, LESS, LINK_STATUS, MAX_BUFFERS, MAX_FRAMEBUFFERS,
    MAX_PROGRAMS, MAX_SHADERS, MAX_TEXTURES, MAX_VERTEX_ARRAYS, MAX_VERTICES, MAX_WEBGL_BYTES,
    MAX_WEBGL_DIM, ONE_MINUS_SRC_ALPHA, RGBA, SCISSOR_TEST, SRC_ALPHA, STATIC_DRAW,
    STENCIL_BUFFER_BIT, STENCIL_TEST, TEXTURE_2D, TRIANGLES, UNSIGNED_BYTE, UNSIGNED_INT,
    UNSIGNED_SHORT, VERTEX_SHADER, WebGl2Command,
};
use crate::webgl2_commands::{
    MAX_RECORDED_COMMANDS, MAX_SHADER_SOURCE_BYTES, MAX_TEX_IMAGE_BYTES, MAX_TOTAL_BUFFER_BYTES,
    MAX_VERTEX_ATTRIBS, ProgramObject, ShaderObject,
};
use crate::webgl2_raster::{
    AttribPointer, checked_webgl_bytes, clamp01, copy_rgba_rect, decode_vertices,
    index_element_stride, parse_fragment_vec4_color, rasterize_indexed_triangles,
    rasterize_triangle, to_u8, validate_tex_image_2d,
};

/// Bounded sandboxed WebGL2 rendering context backed by a software RGBA8 framebuffer.
#[derive(Debug, Clone)]
pub struct WebGl2Context {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    dirty: bool,
    clear_color: [f32; 4],
    viewport: (i32, i32, i32, i32),
    scissor: (i32, i32, i32, i32),
    enabled_caps: HashSet<u32>,
    blend_func: (u32, u32),
    depth_func: u32,
    next_buffer_id: u32,
    next_texture_id: u32,
    next_framebuffer_id: u32,
    next_vao_id: u32,
    next_shader_id: u32,
    next_program_id: u32,
    buffers: HashMap<u32, Vec<f32>>,
    textures: HashSet<u32>,
    framebuffers: HashSet<u32>,
    vaos: HashSet<u32>,
    bound_array_buffer: Option<u32>,
    bound_element_buffer: Option<u32>,
    bound_texture: Option<u32>,
    bound_framebuffer: Option<u32>,
    bound_vao: Option<u32>,
    shaders: HashMap<u32, ShaderObject>,
    programs: HashMap<u32, ProgramObject>,
    active_program: Option<u32>,
    attribs: HashMap<u32, AttribPointer>,
    commands: VecDeque<WebGl2Command>,
}

impl WebGl2Context {
    /// Allocate a new zeroed RGBA8 WebGL2 context bounded by [`MAX_WEBGL_DIM`] and [`MAX_WEBGL_BYTES`].
    pub fn new(width: u32, height: u32) -> Result<Self, CoreEngineError> {
        let byte_len = checked_webgl_bytes(width, height, MAX_WEBGL_DIM, MAX_WEBGL_BYTES)?;
        Ok(Self {
            width,
            height,
            rgba: vec![0u8; byte_len],
            dirty: false,
            clear_color: [0.0, 0.0, 0.0, 0.0],
            viewport: (0, 0, width as i32, height as i32),
            scissor: (0, 0, width as i32, height as i32),
            enabled_caps: HashSet::new(),
            blend_func: (SRC_ALPHA, ONE_MINUS_SRC_ALPHA),
            depth_func: LESS,
            next_buffer_id: 1,
            next_texture_id: 1,
            next_framebuffer_id: 1,
            next_vao_id: 1,
            next_shader_id: 1,
            next_program_id: 1,
            buffers: HashMap::new(),
            textures: HashSet::new(),
            framebuffers: HashSet::new(),
            vaos: HashSet::new(),
            bound_array_buffer: None,
            bound_element_buffer: None,
            bound_texture: None,
            bound_framebuffer: None,
            bound_vao: None,
            shaders: HashMap::new(),
            programs: HashMap::new(),
            active_program: None,
            attribs: HashMap::new(),
            commands: VecDeque::new(),
        })
    }

    /// Return framebuffer width in pixels.
    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    /// Return framebuffer height in pixels.
    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// Return framebuffer backing store length in bytes.
    #[must_use]
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }

    /// Return the number of recorded commands.
    #[must_use]
    pub fn command_count(&self) -> usize {
        self.commands.len()
    }

    /// Return the recorded command buffer queue.
    #[must_use]
    pub fn commands(&self) -> &VecDeque<WebGl2Command> {
        &self.commands
    }

    /// Drain and return all recorded commands for cross-process GPU execution.
    pub fn take_command_buffer(&mut self) -> Vec<WebGl2Command> {
        self.commands.drain(..).collect()
    }

    fn record(&mut self, cmd: WebGl2Command) {
        if self.commands.len() >= MAX_RECORDED_COMMANDS {
            self.commands.pop_front();
        }
        self.commands.push_back(cmd);
    }

    /// Set the clear color components clamped to `[0.0, 1.0]`.
    pub fn clear_color(&mut self, r: f32, g: f32, b: f32, a: f32) {
        let cr = clamp01(r);
        let cg = clamp01(g);
        let cb = clamp01(b);
        let ca = clamp01(a);
        self.clear_color = [cr, cg, cb, ca];
        self.record(WebGl2Command::ClearColor {
            r: cr,
            g: cg,
            b: cb,
            a: ca,
        });
    }

    /// Clear framebuffer attachments indicated by `mask`.
    pub fn clear(&mut self, mask: u32) {
        self.record(WebGl2Command::Clear { mask });
        if mask & COLOR_BUFFER_BIT != 0 {
            let px = [
                to_u8(self.clear_color[0]),
                to_u8(self.clear_color[1]),
                to_u8(self.clear_color[2]),
                to_u8(self.clear_color[3]),
            ];
            for chunk in self.rgba.as_chunks_mut::<4>().0 {
                chunk.copy_from_slice(&px);
            }
            self.dirty = true;
        }
    }

    /// Set the rasterization viewport rectangle.
    pub fn viewport(&mut self, x: i32, y: i32, width: i32, height: i32) {
        let w = width.max(0);
        let h = height.max(0);
        self.viewport = (x, y, w, h);
        self.record(WebGl2Command::Viewport {
            x,
            y,
            width: w,
            height: h,
        });
    }

    /// Set the scissor clipping rectangle.
    pub fn scissor(&mut self, x: i32, y: i32, width: i32, height: i32) {
        let w = width.max(0);
        let h = height.max(0);
        self.scissor = (x, y, w, h);
        self.record(WebGl2Command::Scissor {
            x,
            y,
            width: w,
            height: h,
        });
    }

    /// Enable a WebGL2 pipeline capability (`BLEND`, `DEPTH_TEST`, `STENCIL_TEST`, `SCISSOR_TEST`).
    pub fn enable(&mut self, cap: u32) {
        self.enabled_caps.insert(cap);
        self.record(WebGl2Command::Enable { cap });
    }

    /// Disable a WebGL2 pipeline capability.
    pub fn disable(&mut self, cap: u32) {
        self.enabled_caps.remove(&cap);
        self.record(WebGl2Command::Disable { cap });
    }

    /// Return whether a WebGL2 pipeline capability is enabled.
    #[must_use]
    pub fn is_enabled(&self, cap: u32) -> bool {
        self.enabled_caps.contains(&cap)
    }

    /// Set the active source and destination blend factors.
    pub fn blend_func(&mut self, sfactor: u32, dfactor: u32) {
        self.blend_func = (sfactor, dfactor);
        self.record(WebGl2Command::BlendFunc { sfactor, dfactor });
    }

    /// Set the active depth comparison function.
    pub fn depth_func(&mut self, func: u32) {
        self.depth_func = func;
        self.record(WebGl2Command::DepthFunc { func });
    }

    /// Allocate a new buffer object handle.
    pub fn create_buffer(&mut self) -> Result<u32, CoreEngineError> {
        if self.buffers.len() >= MAX_BUFFERS {
            return Err(CoreEngineError::Paint(format!(
                "WebGL2 buffer limit exceeded ({MAX_BUFFERS})"
            )));
        }
        let id = self.next_buffer_id;
        self.next_buffer_id = self.next_buffer_id.saturating_add(1);
        self.buffers.insert(id, Vec::new());
        Ok(id)
    }

    /// Bind `buffer` to `target` (`ARRAY_BUFFER` or `ELEMENT_ARRAY_BUFFER`).
    pub fn bind_buffer(&mut self, target: u32, buffer: Option<u32>) {
        match target {
            ARRAY_BUFFER => self.bound_array_buffer = buffer,
            ELEMENT_ARRAY_BUFFER => self.bound_element_buffer = buffer,
            _ => {}
        }
        self.record(WebGl2Command::BindBuffer { target, buffer });
    }

    /// Upload float data to the buffer currently bound at `target`.
    pub fn buffer_data(&mut self, target: u32, floats: Vec<f32>) -> Result<(), CoreEngineError> {
        if floats.len() > MAX_BUFFER_FLOATS {
            return Err(CoreEngineError::Paint(format!(
                "WebGL2 buffer upload {} floats exceeds maximum ({MAX_BUFFER_FLOATS})",
                floats.len()
            )));
        }
        let id = match target {
            ARRAY_BUFFER => self.bound_array_buffer,
            ELEMENT_ARRAY_BUFFER => self.bound_element_buffer,
            _ => None,
        }
        .ok_or_else(|| CoreEngineError::Paint("WebGL2 bufferData with no bound buffer".into()))?;
        let old_bytes = self
            .buffers
            .get(&id)
            .ok_or_else(|| CoreEngineError::Paint(format!("unknown WebGL2 buffer {id}")))?
            .len()
            .saturating_mul(std::mem::size_of::<f32>());
        let current_total = self.buffers.values().fold(0usize, |acc, buf| {
            acc.saturating_add(buf.len().saturating_mul(std::mem::size_of::<f32>()))
        });
        let new_bytes = floats.len().saturating_mul(std::mem::size_of::<f32>());
        let projected = current_total
            .saturating_sub(old_bytes)
            .saturating_add(new_bytes);
        if projected > MAX_TOTAL_BUFFER_BYTES {
            return Err(CoreEngineError::Paint(format!(
                "WebGL2 total buffer bytes {projected} exceeds maximum ({MAX_TOTAL_BUFFER_BYTES})"
            )));
        }
        let slot = self
            .buffers
            .get_mut(&id)
            .ok_or_else(|| CoreEngineError::Paint(format!("unknown WebGL2 buffer {id}")))?;
        let float_count = floats.len();
        *slot = floats;
        self.record(WebGl2Command::BufferData {
            target,
            float_count,
        });
        Ok(())
    }

    /// Allocate a new texture object handle.
    pub fn create_texture(&mut self) -> Result<u32, CoreEngineError> {
        if self.textures.len() >= MAX_TEXTURES {
            return Err(CoreEngineError::Paint(format!(
                "WebGL2 texture limit exceeded ({MAX_TEXTURES})"
            )));
        }
        let id = self.next_texture_id;
        self.next_texture_id = self.next_texture_id.saturating_add(1);
        self.textures.insert(id);
        self.record(WebGl2Command::CreateTexture { id });
        Ok(id)
    }

    /// Bind or unbind a texture object on `target`.
    pub fn bind_texture(&mut self, target: u32, texture: Option<u32>) {
        if target == TEXTURE_2D {
            self.bound_texture = texture;
        }
        self.record(WebGl2Command::BindTexture { target, texture });
    }

    /// Record a bounded 2D texture upload command.
    #[allow(clippy::too_many_arguments)]
    pub fn tex_image_2d(
        &mut self,
        target: u32,
        level: i32,
        internal_format: u32,
        width: u32,
        height: u32,
        format: u32,
        pixel_type: u32,
        data: Vec<u8>,
    ) -> Result<(), CoreEngineError> {
        validate_tex_image_2d(
            width,
            height,
            data.len(),
            MAX_WEBGL_DIM,
            MAX_TEX_IMAGE_BYTES,
        )?;
        self.record(WebGl2Command::TexImage2D {
            target,
            level,
            internal_format,
            width,
            height,
            format,
            pixel_type,
            data,
        });
        Ok(())
    }

    /// Record an integer texture parameter command.
    pub fn tex_parameteri(&mut self, target: u32, pname: u32, param: i32) {
        self.record(WebGl2Command::TexParameteri {
            target,
            pname,
            param,
        });
    }

    /// Allocate a new framebuffer object handle.
    pub fn create_framebuffer(&mut self) -> Result<u32, CoreEngineError> {
        if self.framebuffers.len() >= MAX_FRAMEBUFFERS {
            return Err(CoreEngineError::Paint(format!(
                "WebGL2 framebuffer limit exceeded ({MAX_FRAMEBUFFERS})"
            )));
        }
        let id = self.next_framebuffer_id;
        self.next_framebuffer_id = self.next_framebuffer_id.saturating_add(1);
        self.framebuffers.insert(id);
        self.record(WebGl2Command::CreateFramebuffer { id });
        Ok(id)
    }

    /// Bind or unbind a framebuffer object on `target`.
    pub fn bind_framebuffer(&mut self, target: u32, framebuffer: Option<u32>) {
        if target == FRAMEBUFFER {
            self.bound_framebuffer = framebuffer;
        }
        self.record(WebGl2Command::BindFramebuffer {
            target,
            framebuffer,
        });
    }

    /// Attach a texture image to a framebuffer attachment point.
    pub fn framebuffer_texture_2d(
        &mut self,
        target: u32,
        attachment: u32,
        textarget: u32,
        texture: Option<u32>,
        level: i32,
    ) {
        self.record(WebGl2Command::FramebufferTexture2D {
            target,
            attachment,
            textarget,
            texture,
            level,
        });
    }

    /// Allocate a new vertex array object handle.
    pub fn create_vertex_array(&mut self) -> Result<u32, CoreEngineError> {
        if self.vaos.len() >= MAX_VERTEX_ARRAYS {
            return Err(CoreEngineError::Paint(format!(
                "WebGL2 VAO limit exceeded ({MAX_VERTEX_ARRAYS})"
            )));
        }
        let id = self.next_vao_id;
        self.next_vao_id = self.next_vao_id.saturating_add(1);
        self.vaos.insert(id);
        self.record(WebGl2Command::CreateVertexArray { id });
        Ok(id)
    }

    /// Bind or unbind a vertex array object.
    pub fn bind_vertex_array(&mut self, vao: Option<u32>) {
        self.bound_vao = vao;
        self.record(WebGl2Command::BindVertexArray { vao });
    }

    /// Record a scalar `float` uniform update.
    pub fn uniform1f(&mut self, location: i32, v0: f32) {
        self.record(WebGl2Command::Uniform1f { location, v0 });
    }

    /// Record a `vec2` uniform update.
    pub fn uniform2f(&mut self, location: i32, v0: f32, v1: f32) {
        self.record(WebGl2Command::Uniform2f { location, v0, v1 });
    }

    /// Record a `vec4` uniform update.
    pub fn uniform4f(&mut self, location: i32, v0: f32, v1: f32, v2: f32, v3: f32) {
        self.record(WebGl2Command::Uniform4f {
            location,
            v0,
            v1,
            v2,
            v3,
        });
    }

    /// Record a column-major `mat4` uniform update.
    pub fn uniform_matrix4fv(&mut self, location: i32, transpose: bool, value: [f32; 16]) {
        self.record(WebGl2Command::UniformMatrix4fv {
            location,
            transpose,
            value,
        });
    }

    /// Allocate a shader object of type `VERTEX_SHADER` or `FRAGMENT_SHADER`.
    pub fn create_shader(&mut self, shader_type: u32) -> Result<u32, CoreEngineError> {
        if shader_type != VERTEX_SHADER && shader_type != FRAGMENT_SHADER {
            return Err(CoreEngineError::Paint(format!(
                "unsupported WebGL2 shader type {shader_type:#x}"
            )));
        }
        if self.shaders.len() >= MAX_SHADERS {
            return Err(CoreEngineError::Paint(format!(
                "WebGL2 shader limit exceeded ({MAX_SHADERS})"
            )));
        }
        let id = self.next_shader_id;
        self.next_shader_id = self.next_shader_id.saturating_add(1);
        self.shaders.insert(
            id,
            ShaderObject {
                kind: shader_type,
                source: String::new(),
                compiled: false,
            },
        );
        Ok(id)
    }

    /// Assign GLSL source text to `shader`.
    pub fn shader_source(&mut self, shader: u32, source: &str) -> Result<(), CoreEngineError> {
        if source.len() > MAX_SHADER_SOURCE_BYTES {
            return Err(CoreEngineError::Paint(format!(
                "WebGL2 shader source {} bytes exceeds maximum ({MAX_SHADER_SOURCE_BYTES})",
                source.len()
            )));
        }
        let obj = self
            .shaders
            .get_mut(&shader)
            .ok_or_else(|| CoreEngineError::Paint(format!("unknown WebGL2 shader {shader}")))?;
        obj.source = source.to_owned();
        obj.compiled = false;
        Ok(())
    }

    /// Compile `shader` after validating non-empty GLSL source.
    pub fn compile_shader(&mut self, shader: u32) -> Result<bool, CoreEngineError> {
        let obj = self
            .shaders
            .get_mut(&shader)
            .ok_or_else(|| CoreEngineError::Paint(format!("unknown WebGL2 shader {shader}")))?;
        obj.compiled = !obj.source.trim().is_empty();
        Ok(obj.compiled)
    }

    /// Return whether `shader` compiled cleanly.
    #[must_use]
    pub fn get_shader_compiled(&self, shader: u32) -> bool {
        self.shaders.get(&shader).is_some_and(|s| s.compiled)
    }

    /// Allocate a new program object handle.
    pub fn create_program(&mut self) -> Result<u32, CoreEngineError> {
        if self.programs.len() >= MAX_PROGRAMS {
            return Err(CoreEngineError::Paint(format!(
                "WebGL2 program limit exceeded ({MAX_PROGRAMS})"
            )));
        }
        let id = self.next_program_id;
        self.next_program_id = self.next_program_id.saturating_add(1);
        self.programs.insert(
            id,
            ProgramObject {
                fragment_color: [1.0, 1.0, 1.0, 1.0],
                ..ProgramObject::default()
            },
        );
        Ok(id)
    }

    /// Attach a shader object to `program`.
    pub fn attach_shader(&mut self, program: u32, shader: u32) -> Result<(), CoreEngineError> {
        let kind = self
            .shaders
            .get(&shader)
            .ok_or_else(|| CoreEngineError::Paint(format!("unknown WebGL2 shader {shader}")))?
            .kind;
        let prog = self
            .programs
            .get_mut(&program)
            .ok_or_else(|| CoreEngineError::Paint(format!("unknown WebGL2 program {program}")))?;
        if kind == VERTEX_SHADER {
            prog.vertex_shader = Some(shader);
        } else {
            prog.fragment_shader = Some(shader);
        }
        prog.linked = false;
        Ok(())
    }

    /// Link attached vertex and fragment shaders for `program`.
    pub fn link_program(&mut self, program: u32) -> Result<bool, CoreEngineError> {
        let (vs_id, fs_id) = {
            let prog = self.programs.get(&program).ok_or_else(|| {
                CoreEngineError::Paint(format!("unknown WebGL2 program {program}"))
            })?;
            (prog.vertex_shader, prog.fragment_shader)
        };
        let vs_ok = vs_id.is_some_and(|id| self.shaders.get(&id).is_some_and(|s| s.compiled));
        let fs_src = fs_id
            .and_then(|id| self.shaders.get(&id))
            .filter(|s| s.compiled)
            .map(|s| s.source.clone());
        let linked = vs_ok && fs_src.is_some();
        let frag_color = fs_src
            .as_deref()
            .and_then(parse_fragment_vec4_color)
            .unwrap_or([1.0, 1.0, 1.0, 1.0]);
        if let Some(prog) = self.programs.get_mut(&program) {
            prog.linked = linked;
            prog.fragment_color = frag_color;
        }
        Ok(linked)
    }

    /// Return whether `program` linked cleanly.
    #[must_use]
    pub fn get_program_linked(&self, program: u32) -> bool {
        self.programs.get(&program).is_some_and(|p| p.linked)
    }

    /// Bind `program` as the active shader program.
    pub fn use_program(&mut self, program: Option<u32>) -> Result<(), CoreEngineError> {
        if let Some(id) = program {
            let ok = self.programs.get(&id).is_some_and(|p| p.linked);
            if !ok {
                return Err(CoreEngineError::Paint(format!(
                    "WebGL2 program {id} is not linked"
                )));
            }
        }
        self.active_program = program;
        self.record(WebGl2Command::UseProgram { program });
        Ok(())
    }

    /// Enable a vertex attribute slot index.
    pub fn enable_vertex_attrib_array(&mut self, index: u32) {
        if index >= MAX_VERTEX_ATTRIBS {
            return;
        }
        self.attribs
            .entry(index)
            .and_modify(|a| a.enabled = true)
            .or_insert(AttribPointer {
                size: 2,
                stride_floats: 0,
                offset_floats: 0,
                enabled: true,
            });
    }

    /// Configure float layout for vertex attribute `index` (`stride` and `offset` in bytes).
    pub fn vertex_attrib_pointer(
        &mut self,
        index: u32,
        size: usize,
        stride_bytes: usize,
        offset_bytes: usize,
    ) {
        if index >= MAX_VERTEX_ATTRIBS {
            return;
        }
        let clamped_size = size.clamp(1, 4);
        let entry = AttribPointer {
            size: clamped_size,
            stride_floats: stride_bytes / 4,
            offset_floats: offset_bytes / 4,
            enabled: self.attribs.get(&index).is_some_and(|a| a.enabled),
        };
        self.attribs.insert(index, entry);
    }

    /// Rasterize `count` vertices starting at `first` from the bound `ARRAY_BUFFER`.
    pub fn draw_arrays(
        &mut self,
        mode: u32,
        first: usize,
        count: usize,
    ) -> Result<(), CoreEngineError> {
        if mode != TRIANGLES {
            return Err(CoreEngineError::Paint(format!(
                "unsupported WebGL2 draw mode {mode:#x}"
            )));
        }
        if count > MAX_VERTICES {
            return Err(CoreEngineError::Paint(format!(
                "WebGL2 drawArrays count {count} exceeds MAX_VERTICES ({MAX_VERTICES})"
            )));
        }
        self.record(WebGl2Command::DrawArrays { mode, first, count });
        let Some(prog_id) = self.active_program else {
            return Ok(());
        };
        let Some(prog) = self.programs.get(&prog_id).filter(|p| p.linked) else {
            return Ok(());
        };
        let default_color = prog.fragment_color;
        let Some(buf_id) = self.bound_array_buffer else {
            return Ok(());
        };
        let Some(data) = self.buffers.get(&buf_id) else {
            return Ok(());
        };
        let vertices = decode_vertices(data, &self.attribs, default_color, first, count);
        for tri in vertices.as_chunks::<3>().0 {
            rasterize_triangle(
                &mut self.rgba,
                self.width,
                self.height,
                self.viewport,
                tri[0],
                tri[1],
                tri[2],
            );
        }
        if vertices.len() >= 3 {
            self.dirty = true;
        }
        Ok(())
    }

    /// Record and rasterize indexed triangles from `ARRAY_BUFFER` and `ELEMENT_ARRAY_BUFFER`.
    pub fn draw_elements(
        &mut self,
        mode: u32,
        count: usize,
        index_type: u32,
        offset: usize,
    ) -> Result<(), CoreEngineError> {
        if mode != TRIANGLES {
            return Err(CoreEngineError::Paint(format!(
                "unsupported WebGL2 draw mode {mode:#x}"
            )));
        }
        let Some(stride) = index_element_stride(index_type) else {
            return Err(CoreEngineError::Paint(format!(
                "unsupported WebGL2 index type {index_type:#x}"
            )));
        };
        if !offset.is_multiple_of(stride) {
            return Err(CoreEngineError::Paint(format!(
                "WebGL2 drawElements offset {offset} is not aligned to stride {stride}"
            )));
        }
        if count > MAX_VERTICES {
            return Err(CoreEngineError::Paint(format!(
                "WebGL2 drawElements count {count} exceeds MAX_VERTICES ({MAX_VERTICES})"
            )));
        }
        self.record(WebGl2Command::DrawElements {
            mode,
            count,
            index_type,
            offset,
        });
        let Some(prog_id) = self.active_program else {
            return Ok(());
        };
        let Some(prog) = self.programs.get(&prog_id).filter(|p| p.linked) else {
            return Ok(());
        };
        let Some(vbuf_id) = self.bound_array_buffer else {
            return Ok(());
        };
        let Some(ebuf_id) = self.bound_element_buffer else {
            return Ok(());
        };
        let (Some(vdata), Some(edata)) = (self.buffers.get(&vbuf_id), self.buffers.get(&ebuf_id))
        else {
            return Ok(());
        };
        if rasterize_indexed_triangles(
            &mut self.rgba,
            self.width,
            self.height,
            self.viewport,
            vdata,
            edata,
            &self.attribs,
            prog.fragment_color,
            count,
            index_type,
            offset,
            MAX_VERTICES,
        ) {
            self.dirty = true;
        }
        Ok(())
    }

    /// Read an RGBA8 rectangle from the framebuffer into a contiguous byte vector.
    pub fn read_pixels(
        &self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> Result<Vec<u8>, CoreEngineError> {
        if width < 0 || height < 0 {
            return Err(CoreEngineError::Paint("negative readPixels size".into()));
        }
        let byte_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| CoreEngineError::Paint("WebGL2 readPixels overflow".into()))?;
        if byte_len > MAX_WEBGL_BYTES {
            return Err(CoreEngineError::Paint(format!(
                "WebGL2 readPixels {byte_len} bytes exceeds {MAX_WEBGL_BYTES}"
            )));
        }
        let mut out = vec![0u8; byte_len];
        copy_rgba_rect(
            &self.rgba,
            self.width,
            self.height,
            x,
            y,
            width,
            height,
            &mut out,
        );
        Ok(out)
    }

    /// Snapshot the RGBA8 framebuffer when any draw or clear command has dirtied it.
    #[must_use]
    pub fn snapshot_rgba(&self) -> Option<(u32, u32, Vec<u8>)> {
        self.dirty
            .then(|| (self.width, self.height, self.rgba.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_and_drains_extended_command_buffer() {
        let Ok(mut gl) = WebGl2Context::new(32, 32) else {
            return;
        };
        let tex = gl.create_texture();
        assert!(tex.is_ok());
        let Ok(tex_id) = tex else {
            return;
        };
        gl.bind_texture(TEXTURE_2D, Some(tex_id));
        assert!(
            gl.tex_image_2d(TEXTURE_2D, 0, RGBA, 1, 1, RGBA, UNSIGNED_BYTE, vec![255; 4])
                .is_ok()
        );
        gl.tex_parameteri(TEXTURE_2D, 0x2801, 0x2600);

        let Ok(fbo_id) = gl.create_framebuffer() else {
            return;
        };
        gl.bind_framebuffer(FRAMEBUFFER, Some(fbo_id));
        gl.framebuffer_texture_2d(FRAMEBUFFER, COLOR_ATTACHMENT0, TEXTURE_2D, Some(tex_id), 0);

        let Ok(vao_id) = gl.create_vertex_array() else {
            return;
        };
        gl.bind_vertex_array(Some(vao_id));
        gl.enable(BLEND);
        gl.enable(DEPTH_TEST);
        gl.blend_func(SRC_ALPHA, ONE_MINUS_SRC_ALPHA);
        gl.depth_func(LEQUAL);
        gl.scissor(0, 0, 16, 16);
        gl.uniform1f(0, 1.5);
        gl.uniform2f(1, 2.0, 3.0);
        gl.uniform4f(2, 1.0, 0.5, 0.25, 1.0);
        gl.uniform_matrix4fv(3, false, [1.0; 16]);
        gl.disable(STENCIL_TEST);

        let drained = gl.take_command_buffer();
        assert!(drained.len() >= 14);
        assert_eq!(gl.command_count(), 0);
        assert!(
            drained
                .iter()
                .any(|c| matches!(c, WebGl2Command::TexImage2D { .. }))
        );
        assert!(
            drained
                .iter()
                .any(|c| matches!(c, WebGl2Command::UniformMatrix4fv { .. }))
        );
        assert!(
            drained
                .iter()
                .any(|c| matches!(c, WebGl2Command::FramebufferTexture2D { .. }))
        );
    }

    #[test]
    fn draw_elements_rasterizes_indexed_triangle() {
        let Ok(mut gl) = WebGl2Context::new(16, 16) else {
            return;
        };
        let Ok(vs) = gl.create_shader(VERTEX_SHADER) else {
            return;
        };
        let Ok(fs) = gl.create_shader(FRAGMENT_SHADER) else {
            return;
        };
        assert!(gl.shader_source(vs, "void main() {}").is_ok());
        assert!(
            gl.shader_source(fs, "void main() { fragColor = vec4(1.0, 0.0, 0.0, 1.0); }")
                .is_ok()
        );
        assert_eq!(gl.compile_shader(vs).ok(), Some(true));
        assert_eq!(gl.compile_shader(fs).ok(), Some(true));
        let Ok(prog) = gl.create_program() else {
            return;
        };
        assert!(gl.attach_shader(prog, vs).is_ok());
        assert!(gl.attach_shader(prog, fs).is_ok());
        assert_eq!(gl.link_program(prog).ok(), Some(true));
        assert!(gl.use_program(Some(prog)).is_ok());

        let Ok(vbo) = gl.create_buffer() else {
            return;
        };
        gl.bind_buffer(ARRAY_BUFFER, Some(vbo));
        assert!(
            gl.buffer_data(ARRAY_BUFFER, vec![-1.0, -1.0, 1.0, -1.0, 0.0, 1.0])
                .is_ok()
        );
        let Ok(ebo) = gl.create_buffer() else {
            return;
        };
        gl.bind_buffer(ELEMENT_ARRAY_BUFFER, Some(ebo));
        assert!(
            gl.buffer_data(ELEMENT_ARRAY_BUFFER, vec![0.0, 1.0, 2.0])
                .is_ok()
        );
        assert!(gl.draw_elements(TRIANGLES, 3, UNSIGNED_SHORT, 0).is_ok());
        assert!(gl.snapshot_rgba().is_some());
    }
}
