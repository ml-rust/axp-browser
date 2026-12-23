//! WebGL2 constants and serializable command-buffer definitions.

use serde::{Deserialize, Serialize};

/// Maximum width or height allowed for a WebGL2 framebuffer in pixels.
pub const MAX_WEBGL_DIM: u32 = 2048;
/// Maximum byte size allowed for a WebGL2 RGBA8 framebuffer (16 MiB).
pub const MAX_WEBGL_BYTES: usize = 16 * 1024 * 1024;
/// Maximum number of GPU buffers allocated per WebGL2 context.
pub const MAX_BUFFERS: usize = 256;
/// Maximum number of textures allocated per WebGL2 context.
pub const MAX_TEXTURES: usize = 256;
/// Maximum number of framebuffers allocated per WebGL2 context.
pub const MAX_FRAMEBUFFERS: usize = 64;
/// Maximum number of vertex array objects allocated per WebGL2 context.
pub const MAX_VERTEX_ARRAYS: usize = 128;
/// Maximum number of shaders allocated per WebGL2 context.
pub const MAX_SHADERS: usize = 128;
/// Maximum number of linked programs allocated per WebGL2 context.
pub const MAX_PROGRAMS: usize = 64;
/// Maximum number of vertices allowed per `drawArrays` or `drawElements` call.
pub const MAX_VERTICES: usize = 65_536;
/// Maximum number of floats retained in a single buffer object (1 MiB).
pub(crate) const MAX_BUFFER_FLOATS: usize = 262_144;
/// Maximum byte size allowed for a single `texImage2D` upload (4 MiB).
pub(crate) const MAX_TEX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum total byte size retained across all buffers in one WebGL2 context (16 MiB).
pub(crate) const MAX_TOTAL_BUFFER_BYTES: usize = 16 * 1024 * 1024;
/// Maximum GLSL shader source length in bytes (64 KiB).
pub(crate) const MAX_SHADER_SOURCE_BYTES: usize = 64 * 1024;
/// Maximum number of vertex attribute slots per WebGL2 context.
pub(crate) const MAX_VERTEX_ATTRIBS: u32 = 16;
/// Maximum recorded commands kept per context before oldest entries are evicted.
pub(crate) const MAX_RECORDED_COMMANDS: usize = 4096;

/// WebGL2 `COLOR_BUFFER_BIT` mask constant.
pub const COLOR_BUFFER_BIT: u32 = 0x4000;
/// WebGL2 `DEPTH_BUFFER_BIT` mask constant.
pub const DEPTH_BUFFER_BIT: u32 = 0x0100;
/// WebGL2 `STENCIL_BUFFER_BIT` mask constant.
pub const STENCIL_BUFFER_BIT: u32 = 0x0400;
/// WebGL2 `ARRAY_BUFFER` binding target constant.
pub const ARRAY_BUFFER: u32 = 0x8892;
/// WebGL2 `ELEMENT_ARRAY_BUFFER` binding target constant.
pub const ELEMENT_ARRAY_BUFFER: u32 = 0x8893;
/// WebGL2 `TEXTURE_2D` target constant.
pub const TEXTURE_2D: u32 = 0x0DE1;
/// WebGL2 `FRAMEBUFFER` target constant.
pub const FRAMEBUFFER: u32 = 0x8D40;
/// WebGL2 `COLOR_ATTACHMENT0` constant.
pub const COLOR_ATTACHMENT0: u32 = 0x8CE0;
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
/// WebGL2 `UNSIGNED_SHORT` index type constant.
pub const UNSIGNED_SHORT: u32 = 0x1403;
/// WebGL2 `UNSIGNED_INT` index type constant.
pub const UNSIGNED_INT: u32 = 0x1405;
/// WebGL2 `COMPILE_STATUS` parameter constant.
pub const COMPILE_STATUS: u32 = 0x8B81;
/// WebGL2 `LINK_STATUS` parameter constant.
pub const LINK_STATUS: u32 = 0x8B82;
/// WebGL2 `BLEND` capability constant.
pub const BLEND: u32 = 0x0BE2;
/// WebGL2 `DEPTH_TEST` capability constant.
pub const DEPTH_TEST: u32 = 0x0B71;
/// WebGL2 `STENCIL_TEST` capability constant.
pub const STENCIL_TEST: u32 = 0x0B90;
/// WebGL2 `SCISSOR_TEST` capability constant.
pub const SCISSOR_TEST: u32 = 0x0C11;
/// WebGL2 `SRC_ALPHA` blend factor constant.
pub const SRC_ALPHA: u32 = 0x0302;
/// WebGL2 `ONE_MINUS_SRC_ALPHA` blend factor constant.
pub const ONE_MINUS_SRC_ALPHA: u32 = 0x0303;
/// WebGL2 `NEVER` depth comparison constant.
pub const NEVER: u32 = 0x0200;
/// WebGL2 `LESS` depth comparison constant.
pub const LESS: u32 = 0x0201;
/// WebGL2 `EQUAL` depth comparison constant.
pub const EQUAL: u32 = 0x0202;
/// WebGL2 `LEQUAL` depth comparison constant.
pub const LEQUAL: u32 = 0x0203;
/// WebGL2 `GREATER` depth comparison constant.
pub const GREATER: u32 = 0x0204;
/// WebGL2 `NOTEQUAL` depth comparison constant.
pub const NOTEQUAL: u32 = 0x0205;
/// WebGL2 `GEQUAL` depth comparison constant.
pub const GEQUAL: u32 = 0x0206;
/// WebGL2 `ALWAYS` depth comparison constant.
pub const ALWAYS: u32 = 0x0207;

/// Typed command recorded into the WebGL2 command buffer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// Set the scissor test clipping rectangle in framebuffer pixels.
    Scissor {
        /// Left coordinate.
        x: i32,
        /// Bottom/top origin offset.
        y: i32,
        /// Scissor width in pixels.
        width: i32,
        /// Scissor height in pixels.
        height: i32,
    },
    /// Enable a WebGL2 capability (`BLEND`, `DEPTH_TEST`, `STENCIL_TEST`, `SCISSOR_TEST`).
    Enable {
        /// Capability constant.
        cap: u32,
    },
    /// Disable a WebGL2 capability.
    Disable {
        /// Capability constant.
        cap: u32,
    },
    /// Configure source and destination blend factors.
    BlendFunc {
        /// Source blend factor constant.
        sfactor: u32,
        /// Destination blend factor constant.
        dfactor: u32,
    },
    /// Configure depth comparison function.
    DepthFunc {
        /// Depth comparison constant.
        func: u32,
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
    /// Allocate a texture object handle.
    CreateTexture {
        /// Texture identifier.
        id: u32,
    },
    /// Bind or unbind a texture object on `target`.
    BindTexture {
        /// Target constant (`TEXTURE_2D`).
        target: u32,
        /// Texture identifier or `None` to unbind.
        texture: Option<u32>,
    },
    /// Upload 2D pixel data to the currently bound texture.
    TexImage2D {
        /// Target constant (`TEXTURE_2D`).
        target: u32,
        /// Mipmap level.
        level: i32,
        /// Internal texture format.
        internal_format: u32,
        /// Texture width in pixels.
        width: u32,
        /// Texture height in pixels.
        height: u32,
        /// Pixel data format (`RGBA`).
        format: u32,
        /// Pixel component type (`UNSIGNED_BYTE`).
        pixel_type: u32,
        /// Packed pixel payload bytes.
        data: Vec<u8>,
    },
    /// Set an integer texture parameter on `target`.
    TexParameteri {
        /// Target constant (`TEXTURE_2D`).
        target: u32,
        /// Parameter name constant.
        pname: u32,
        /// Parameter integer value.
        param: i32,
    },
    /// Allocate a framebuffer object handle.
    CreateFramebuffer {
        /// Framebuffer identifier.
        id: u32,
    },
    /// Bind or unbind a framebuffer object on `target`.
    BindFramebuffer {
        /// Target constant (`FRAMEBUFFER`).
        target: u32,
        /// Framebuffer identifier or `None` for the default framebuffer.
        framebuffer: Option<u32>,
    },
    /// Attach a texture image to a framebuffer attachment point.
    FramebufferTexture2D {
        /// Target constant (`FRAMEBUFFER`).
        target: u32,
        /// Attachment constant (`COLOR_ATTACHMENT0`).
        attachment: u32,
        /// Texture target (`TEXTURE_2D`).
        textarget: u32,
        /// Texture identifier or `None` to detach.
        texture: Option<u32>,
        /// Mipmap level.
        level: i32,
    },
    /// Allocate a vertex array object handle.
    CreateVertexArray {
        /// Vertex array identifier.
        id: u32,
    },
    /// Bind or unbind a vertex array object.
    BindVertexArray {
        /// Vertex array identifier or `None`.
        vao: Option<u32>,
    },
    /// Set a scalar `float` uniform value.
    Uniform1f {
        /// Uniform location handle.
        location: i32,
        /// Scalar value.
        v0: f32,
    },
    /// Set a `vec2` uniform value.
    Uniform2f {
        /// Uniform location handle.
        location: i32,
        /// X component.
        v0: f32,
        /// Y component.
        v1: f32,
    },
    /// Set a `vec4` uniform value.
    Uniform4f {
        /// Uniform location handle.
        location: i32,
        /// X/R component.
        v0: f32,
        /// Y/G component.
        v1: f32,
        /// Z/B component.
        v2: f32,
        /// W/A component.
        v3: f32,
    },
    /// Set a column-major `mat4` uniform value.
    UniformMatrix4fv {
        /// Uniform location handle.
        location: i32,
        /// Whether to transpose the matrix.
        transpose: bool,
        /// 16 float matrix elements.
        value: [f32; 16],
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
    /// Rasterize indexed primitives from the active vertex and element buffers.
    DrawElements {
        /// Primitive mode constant (`TRIANGLES`).
        mode: u32,
        /// Number of indices to process.
        count: usize,
        /// Index element type (`UNSIGNED_SHORT` or `UNSIGNED_INT`).
        index_type: u32,
        /// Byte offset into the bound element buffer.
        offset: usize,
    },
}

/// Compiled shader source state tracked inside `WebGl2Context`.
#[derive(Debug, Clone)]
pub(crate) struct ShaderObject {
    pub(crate) kind: u32,
    pub(crate) source: String,
    pub(crate) compiled: bool,
}

/// Linked shader program state tracked inside `WebGl2Context`.
#[derive(Debug, Clone, Default)]
pub(crate) struct ProgramObject {
    pub(crate) vertex_shader: Option<u32>,
    pub(crate) fragment_shader: Option<u32>,
    pub(crate) linked: bool,
    pub(crate) fragment_color: [f32; 4],
    pub(crate) mvp_matrix: Option<[f32; 16]>,
}
