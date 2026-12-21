//! GPU-free WebGL2 command-buffer presentation surface and bounded JSON transport helper.

use serde::{Deserialize, Serialize};

use crate::error::PresentError;

/// Maximum number of commands permitted inside a transported [`WebGl2CommandSurface`].
pub const MAX_WEBGL2_SURFACE_COMMANDS: usize = 65_536;

/// Maximum serialized byte size permitted for a transported [`WebGl2CommandSurface`].
pub const MAX_WEBGL2_SURFACE_BYTES: usize = 8 * 1024 * 1024;

/// Maximum single texture upload payload size permitted inside a surface command (`4 MiB`).
pub const MAX_WEBGL2_TEX_UPLOAD_BYTES: usize = 4 * 1024 * 1024;

/// Maximum width or height permitted for a WebGL2 surface or `TexImage2D` upload.
pub const MAX_WEBGL2_TEX_DIM: u32 = 4096;

/// GPU-free serializable WebGL2 command carried across IPC from engine-core to the shell.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum WebGl2SurfaceCommand {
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
        /// Attachment bitmask (`COLOR_BUFFER_BIT`, `DEPTH_BUFFER_BIT`, `STENCIL_BUFFER_BIT`).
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
    /// Set the scissor clipping rectangle in framebuffer pixels.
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
    /// Enable a WebGL2 pipeline capability (`BLEND`, `DEPTH_TEST`, `STENCIL_TEST`, `SCISSOR_TEST`).
    Enable {
        /// Capability constant.
        cap: u32,
    },
    /// Disable a WebGL2 pipeline capability.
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
    /// Upload vertex float count metadata for the bound buffer.
    BufferData {
        /// Target constant.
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
        /// Texture identifier or `None`.
        texture: Option<u32>,
    },
    /// Upload 2D RGBA pixel data to the currently bound texture.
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
        /// Pixel data format.
        format: u32,
        /// Pixel component type.
        pixel_type: u32,
        /// Packed pixel payload bytes.
        data: Vec<u8>,
    },
    /// Set an integer texture parameter on `target`.
    TexParameteri {
        /// Target constant.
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
        /// Framebuffer identifier or `None` for the default target.
        framebuffer: Option<u32>,
    },
    /// Attach a texture to a framebuffer attachment point.
    FramebufferTexture2D {
        /// Target constant (`FRAMEBUFFER`).
        target: u32,
        /// Attachment constant (`COLOR_ATTACHMENT0`).
        attachment: u32,
        /// Texture target (`TEXTURE_2D`).
        textarget: u32,
        /// Texture identifier or `None`.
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

/// GPU-free presentation surface carrying bounded WebGL2 command buffers across IPC.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebGl2CommandSurface {
    /// Monotonic frame identifier assigned by the producer.
    pub frame_id: u64,
    /// Target surface width in physical pixels.
    pub width: u32,
    /// Target surface height in physical pixels.
    pub height: u32,
    /// Ordered WebGL2 command stream to replay on the GPU shell.
    pub commands: Vec<WebGl2SurfaceCommand>,
}

impl WebGl2CommandSurface {
    /// Construct a validated [`WebGl2CommandSurface`] enforcing command and payload caps.
    pub fn new(
        frame_id: u64,
        width: u32,
        height: u32,
        commands: Vec<WebGl2SurfaceCommand>,
    ) -> Result<Self, PresentError> {
        if width == 0 || height == 0 {
            return Err(PresentError::CanvasBudgetExceeded {
                width,
                height,
                bytes: 0,
                reason: "WebGL2 surface dimensions must be non-zero",
            });
        }
        if width > MAX_WEBGL2_TEX_DIM || height > MAX_WEBGL2_TEX_DIM {
            return Err(PresentError::CanvasBudgetExceeded {
                width,
                height,
                bytes: 0,
                reason: "WebGL2 surface dimensions exceed MAX_WEBGL2_TEX_DIM",
            });
        }
        if commands.len() > MAX_WEBGL2_SURFACE_COMMANDS {
            return Err(PresentError::Ipc(format!(
                "WebGL2 command count {} exceeds MAX_WEBGL2_SURFACE_COMMANDS ({MAX_WEBGL2_SURFACE_COMMANDS})",
                commands.len()
            )));
        }
        for cmd in &commands {
            if let WebGl2SurfaceCommand::TexImage2D {
                width: tw,
                height: th,
                data,
                ..
            } = cmd
            {
                if *tw > MAX_WEBGL2_TEX_DIM || *th > MAX_WEBGL2_TEX_DIM {
                    return Err(PresentError::Ipc(format!(
                        "WebGL2 TexImage2D dimensions {tw}x{th} exceed MAX_WEBGL2_TEX_DIM ({MAX_WEBGL2_TEX_DIM})"
                    )));
                }
                if data.len() > MAX_WEBGL2_TEX_UPLOAD_BYTES {
                    return Err(PresentError::Ipc(format!(
                        "WebGL2 TexImage2D payload {} bytes exceeds MAX_WEBGL2_TEX_UPLOAD_BYTES ({MAX_WEBGL2_TEX_UPLOAD_BYTES})",
                        data.len()
                    )));
                }
            }
        }
        Ok(Self {
            frame_id,
            width,
            height,
            commands,
        })
    }

    /// Return the number of commands in the carried command buffer.
    #[must_use]
    pub fn command_count(&self) -> usize {
        self.commands.len()
    }

    /// Return `true` when the command buffer contains zero commands.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.commands.is_empty()
    }

    /// Serialize this surface to bounded JSON bytes for cross-process transport.
    pub fn encode_json(&self) -> Result<Vec<u8>, PresentError> {
        let bytes = serde_json::to_vec(self)
            .map_err(|e| PresentError::Ipc(format!("WebGL2 surface encode error: {e}")))?;
        if bytes.len() > MAX_WEBGL2_SURFACE_BYTES {
            return Err(PresentError::Ipc(format!(
                "WebGL2 surface byte size {} exceeds MAX_WEBGL2_SURFACE_BYTES ({MAX_WEBGL2_SURFACE_BYTES})",
                bytes.len()
            )));
        }
        Ok(bytes)
    }

    /// Deserialize and validate a [`WebGl2CommandSurface`] from bounded JSON bytes.
    pub fn decode_json(bytes: &[u8]) -> Result<Self, PresentError> {
        if bytes.len() > MAX_WEBGL2_SURFACE_BYTES {
            return Err(PresentError::Ipc(format!(
                "WebGL2 surface byte size {} exceeds MAX_WEBGL2_SURFACE_BYTES ({MAX_WEBGL2_SURFACE_BYTES})",
                bytes.len()
            )));
        }
        let surface: Self = serde_json::from_slice(bytes)
            .map_err(|e| PresentError::Ipc(format!("WebGL2 surface decode error: {e}")))?;
        Self::new(
            surface.frame_id,
            surface.width,
            surface.height,
            surface.commands,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_webgl2_command_surface() {
        let commands = vec![
            WebGl2SurfaceCommand::ClearColor {
                r: 0.1,
                g: 0.2,
                b: 0.3,
                a: 1.0,
            },
            WebGl2SurfaceCommand::Clear { mask: 0x4000 },
            WebGl2SurfaceCommand::Enable { cap: 0x0BE2 },
            WebGl2SurfaceCommand::BlendFunc {
                sfactor: 0x0302,
                dfactor: 0x0303,
            },
            WebGl2SurfaceCommand::CreateTexture { id: 1 },
            WebGl2SurfaceCommand::BindTexture {
                target: 0x0DE1,
                texture: Some(1),
            },
            WebGl2SurfaceCommand::TexImage2D {
                target: 0x0DE1,
                level: 0,
                internal_format: 0x1908,
                width: 1,
                height: 1,
                format: 0x1908,
                pixel_type: 0x1401,
                data: vec![255, 0, 128, 255],
            },
            WebGl2SurfaceCommand::DrawElements {
                mode: 0x0004,
                count: 3,
                index_type: 0x1403,
                offset: 0,
            },
        ];
        let surface = WebGl2CommandSurface::new(9, 128, 64, commands).expect("valid surface");
        assert_eq!(surface.command_count(), 8);
        assert!(!surface.is_empty());

        let encoded = surface.encode_json().expect("encode");
        let decoded = WebGl2CommandSurface::decode_json(&encoded).expect("decode");
        assert_eq!(decoded, surface);
    }

    #[test]
    fn rejects_zero_dimensions_and_oversized_payloads() {
        assert!(WebGl2CommandSurface::new(1, 0, 10, Vec::new()).is_err());
        assert!(WebGl2CommandSurface::new(1, 10, 0, Vec::new()).is_err());
        let oversized = vec![0u8; MAX_WEBGL2_TEX_UPLOAD_BYTES + 1];
        assert!(
            WebGl2CommandSurface::new(
                2,
                8,
                8,
                vec![WebGl2SurfaceCommand::TexImage2D {
                    target: 0x0DE1,
                    level: 0,
                    internal_format: 0x1908,
                    width: 1,
                    height: 1,
                    format: 0x1908,
                    pixel_type: 0x1401,
                    data: oversized,
                }],
            )
            .is_err()
        );
        let too_big_json = vec![b' '; MAX_WEBGL2_SURFACE_BYTES + 1];
        assert!(WebGl2CommandSurface::decode_json(&too_big_json).is_err());
    }
}
