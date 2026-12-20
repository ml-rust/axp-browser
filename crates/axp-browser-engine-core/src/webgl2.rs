//! Bounded, sandboxed WebGL2 command buffer and software triangle rasterizer.
//!
//! Records typed WebGL2 draw/state commands and executes them directly into a
//! bounded RGBA8 framebuffer using barycentric triangle rasterization so
//! `<canvas>.getContext("webgl2")` composites cleanly into `CoreRenderer` captures
//! without GPU process access or `unsafe` code.

use std::collections::{HashMap, VecDeque};

use crate::error::CoreEngineError;
use crate::webgl2_raster::{
    AttribPointer, clamp01, decode_vertices, parse_fragment_vec4_color, rasterize_triangle, to_u8,
};

/// Maximum width or height allowed for a WebGL2 framebuffer in pixels.
pub const MAX_WEBGL_DIM: u32 = 2048;
/// Maximum byte size allowed for a WebGL2 RGBA8 framebuffer (16 MiB).
pub const MAX_WEBGL_BYTES: usize = 16 * 1024 * 1024;
/// Maximum number of GPU buffers allocated per WebGL2 context.
pub const MAX_BUFFERS: usize = 256;
/// Maximum number of shaders allocated per WebGL2 context.
pub const MAX_SHADERS: usize = 128;
/// Maximum number of linked programs allocated per WebGL2 context.
pub const MAX_PROGRAMS: usize = 64;
/// Maximum number of vertices allowed per `drawArrays` call.
pub const MAX_VERTICES: usize = 65_536;
/// Maximum number of floats retained in a single buffer object (1 MiB).
pub(crate) const MAX_BUFFER_FLOATS: usize = 262_144;
/// Maximum total byte size retained across all buffers in one WebGL2 context (16 MiB).
const MAX_TOTAL_BUFFER_BYTES: usize = 16 * 1024 * 1024;
/// Maximum GLSL shader source length in bytes (64 KiB).
const MAX_SHADER_SOURCE_BYTES: usize = 64 * 1024;
/// Maximum number of vertex attribute slots per WebGL2 context.
const MAX_VERTEX_ATTRIBS: u32 = 16;
/// Maximum recorded commands kept per context before oldest entries are evicted.
const MAX_RECORDED_COMMANDS: usize = 4096;

/// WebGL2 `COLOR_BUFFER_BIT` mask constant.
pub const COLOR_BUFFER_BIT: u32 = 0x4000;
/// WebGL2 `DEPTH_BUFFER_BIT` mask constant.
pub const DEPTH_BUFFER_BIT: u32 = 0x0100;
/// WebGL2 `ARRAY_BUFFER` binding target constant.
pub const ARRAY_BUFFER: u32 = 0x8892;
/// WebGL2 `ELEMENT_ARRAY_BUFFER` binding target constant.
pub const ELEMENT_ARRAY_BUFFER: u32 = 0x8893;
/// WebGL2 `TRIANGLES` primitive mode constant.
pub const TRIANGLES: u32 = 0x0004;
/// WebGL2 `VERTEX_SHADER` type constant.
pub const VERTEX_SHADER: u32 = 0x8B31;
/// WebGL2 `FRAGMENT_SHADER` type constant.
pub const FRAGMENT_SHADER: u32 = 0x8B30;
/// WebGL2 `STATIC_DRAW` buffer usage hint constant.
pub const STATIC_DRAW: u32 = 0x88E4;
/// WebGL2 `DYNAMIC_DRAW` buffer usage hint constant.
pub const DYNAMIC_DRAW: u32 = 0x88E8;
/// WebGL2 `FLOAT` data type constant.
pub const FLOAT: u32 = 0x1406;
/// WebGL2 `RGBA` pixel format constant.
pub const RGBA: u32 = 0x1908;
/// WebGL2 `UNSIGNED_BYTE` pixel type constant.
pub const UNSIGNED_BYTE: u32 = 0x1401;
/// WebGL2 `COMPILE_STATUS` parameter constant.
pub const COMPILE_STATUS: u32 = 0x8B81;
/// WebGL2 `LINK_STATUS` parameter constant.
pub const LINK_STATUS: u32 = 0x8B82;

/// Typed command recorded into the WebGL2 command buffer.
#[derive(Debug, Clone, PartialEq)]
pub enum WebGl2Command {
    /// Update the clear RGBA color in `[0.0, 1.0]`.
    ClearColor {
        /// Red channel.
        r: f32,
        /// Green channel.
        g: f32,
        /// Blue channel.
        b: f32,
        /// Alpha channel.
        a: f32,
    },
    /// Clear framebuffer attachments matching `mask`.
    Clear {
        /// Bitmask such as `COLOR_BUFFER_BIT`.
        mask: u32,
    },
    /// Set the viewport rectangle in framebuffer pixels.
    Viewport {
        /// Left coordinate.
        x: i32,
        /// Bottom/top origin offset.
        y: i32,
        /// Viewport width in pixels.
        width: i32,
        /// Viewport height in pixels.
        height: i32,
    },
    /// Bind or unbind a buffer object on `target`.
    BindBuffer {
        /// Target constant (`ARRAY_BUFFER` or `ELEMENT_ARRAY_BUFFER`).
        target: u32,
        /// Buffer identifier or `None` to unbind.
        buffer: Option<u32>,
    },
    /// Upload vertex float data to the currently bound buffer.
    BufferData {
        /// Target constant (`ARRAY_BUFFER` or `ELEMENT_ARRAY_BUFFER`).
        target: u32,
        /// Number of float elements uploaded.
        float_count: usize,
    },
    /// Activate a linked program for subsequent draws.
    UseProgram {
        /// Program identifier or `None`.
        program: Option<u32>,
    },
    /// Rasterize primitives from the active vertex array buffer.
    DrawArrays {
        /// Primitive mode constant (`TRIANGLES`).
        mode: u32,
        /// First vertex index.
        first: usize,
        /// Number of vertices to process.
        count: usize,
    },
}

#[derive(Debug, Clone)]
struct ShaderObject {
    kind: u32,
    source: String,
    compiled: bool,
}

#[derive(Debug, Clone, Default)]
struct ProgramObject {
    vertex_shader: Option<u32>,
    fragment_shader: Option<u32>,
    linked: bool,
    fragment_color: [f32; 4],
}

/// Bounded sandboxed WebGL2 rendering context backed by a software RGBA8 framebuffer.
#[derive(Debug, Clone)]
pub struct WebGl2Context {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    dirty: bool,
    clear_color: [f32; 4],
    viewport: (i32, i32, i32, i32),
    next_buffer_id: u32,
    next_shader_id: u32,
    next_program_id: u32,
    buffers: HashMap<u32, Vec<f32>>,
    bound_array_buffer: Option<u32>,
    bound_element_buffer: Option<u32>,
    shaders: HashMap<u32, ShaderObject>,
    programs: HashMap<u32, ProgramObject>,
    active_program: Option<u32>,
    attribs: HashMap<u32, AttribPointer>,
    commands: VecDeque<WebGl2Command>,
}

impl WebGl2Context {
    /// Allocate a new zeroed RGBA8 WebGL2 context bounded by [`MAX_WEBGL_DIM`] and [`MAX_WEBGL_BYTES`].
    pub fn new(width: u32, height: u32) -> Result<Self, CoreEngineError> {
        if width == 0 || height == 0 {
            return Err(CoreEngineError::Paint(
                "WebGL2 dimensions must be non-zero".to_owned(),
            ));
        }
        if width > MAX_WEBGL_DIM || height > MAX_WEBGL_DIM {
            return Err(CoreEngineError::Paint(format!(
                "WebGL2 dimensions {width}x{height} exceed MAX_WEBGL_DIM ({MAX_WEBGL_DIM})"
            )));
        }
        let byte_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| CoreEngineError::Paint("WebGL2 buffer size overflow".to_owned()))?;
        if byte_len > MAX_WEBGL_BYTES {
            return Err(CoreEngineError::Paint(format!(
                "WebGL2 buffer {byte_len} bytes exceeds MAX_WEBGL_BYTES ({MAX_WEBGL_BYTES})"
            )));
        }
        Ok(Self {
            width,
            height,
            rgba: vec![0u8; byte_len],
            dirty: false,
            clear_color: [0.0, 0.0, 0.0, 0.0],
            viewport: (0, 0, width as i32, height as i32),
            next_buffer_id: 1,
            next_shader_id: 1,
            next_program_id: 1,
            buffers: HashMap::new(),
            bound_array_buffer: None,
            bound_element_buffer: None,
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

    /// Read an RGBA8 rectangle from the framebuffer into a contiguous byte vector.
    pub fn read_pixels(
        &self,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> Result<Vec<u8>, CoreEngineError> {
        if width < 0 || height < 0 {
            return Err(CoreEngineError::Paint(
                "WebGL2 readPixels dimensions must be non-negative".to_owned(),
            ));
        }
        let uw = width as u32;
        let uh = height as u32;
        let byte_len = (uw as usize)
            .checked_mul(uh as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| CoreEngineError::Paint("WebGL2 readPixels overflow".to_owned()))?;
        if byte_len > MAX_WEBGL_BYTES {
            return Err(CoreEngineError::Paint(format!(
                "WebGL2 readPixels {byte_len} bytes exceeds MAX_WEBGL_BYTES ({MAX_WEBGL_BYTES})"
            )));
        }
        let mut out = vec![0u8; byte_len];
        for row in 0..height {
            let sy = y.saturating_add(row);
            if sy < 0 || sy >= self.height as i32 {
                continue;
            }
            for col in 0..width {
                let sx = x.saturating_add(col);
                if sx < 0 || sx >= self.width as i32 {
                    continue;
                }
                let src = ((sy as usize) * (self.width as usize) + (sx as usize)) * 4;
                let dst = ((row as usize) * (width as usize) + (col as usize)) * 4;
                out[dst..dst + 4].copy_from_slice(&self.rgba[src..src + 4]);
            }
        }
        Ok(out)
    }

    /// Snapshot the RGBA8 framebuffer when any draw or clear command has dirtied it.
    #[must_use]
    pub fn snapshot_rgba(&self) -> Option<(u32, u32, Vec<u8>)> {
        self.dirty
            .then(|| (self.width, self.height, self.rgba.clone()))
    }
}
