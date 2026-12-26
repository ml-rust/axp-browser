//! Cross-OS `wgpu 30.0.2` GPU compositor with shared [`GpuSharedContext`],
//! per-window [`WindowGpuSurface`], zero-copy damage uploads, and single-pass
//! premultiplied-alpha compositing (`ChromeLayer` -> `ContentLayer` -> `OverlayLayer`).

use std::sync::Arc;

use axp_browser_present::{DamageRect, validate_canvas_budget};
use winit::window::Window;

use crate::error::ShellError;
use crate::gpu_video::{GpuVideoPlane, VideoColorMatrix, VideoRectNdc};
use crate::webgl2_wgpu::{WebGl2Vertex, WebGl2WgpuPipeline};

/// GPU-native instanced SDF, `R8Unorm` glyph/icon atlas, premultiplied `Rgba8UnormSrgb` icon atlas,
/// and unified [`sdf::SceneDrawList`] module.
#[path = "gpu_sdf/mod.rs"]
pub mod sdf;

pub use self::sdf::{
    COPY_BYTES_PER_ROW_ALIGNMENT, GpuDiagnostics, GpuSharedContext, PackedDamageUpload,
    PresentOutcome, align_bytes_per_row, clamp_damage_rect, direct_damage_layout,
    pack_damage_subrect, select_alpha_mode, select_present_mode, select_surface_format,
};
use self::sdf::{
    ContentClipRect, ContentLayerPipeline, LayerBatch, LayerGpuBuffers, SceneDrawList,
    repack_subrect_into_scratch, srgb_rgba_to_linear, viewport_uniform_bytes,
};

/// Sliding window length for adaptive `desired_maximum_frame_latency` escalation.
const LATENCY_WINDOW_FRAMES: u32 = 100;

impl GpuSharedContext {
    /// Initialize the process-wide [`GpuSharedContext`] together with the primary window's
    /// [`WindowGpuSurface`].
    pub fn new_for_window(
        window: Arc<Window>,
    ) -> Result<(Arc<Self>, WindowGpuSurface), ShellError> {
        let (shared, surface) = Self::init_with_surface(Arc::clone(&window))?;
        let win_surface = WindowGpuSurface::from_surface(Arc::clone(&shared), surface, &window)?;
        Ok((shared, win_surface))
    }

    /// Create an additional [`WindowGpuSurface`] for a secondary OS window sharing this device.
    pub fn create_window_surface(
        self: &Arc<Self>,
        window: Arc<Window>,
    ) -> Result<WindowGpuSurface, ShellError> {
        let surface = self
            .instance
            .create_surface(Arc::clone(&window))
            .map_err(|err| ShellError::Surface(err.to_string()))?;
        WindowGpuSurface::from_surface(Arc::clone(self), surface, &window)
    }
}

/// Per-window `wgpu` surface, retained content texture, shared clip uniform, and single-pass
/// renderer. Must drop strictly before its owning `Arc<Window>`.
pub struct WindowGpuSurface {
    shared: Arc<GpuSharedContext>,
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    pane_texture: wgpu::Texture,
    pane_bind_group: wgpu::BindGroup,
    tex_width: u32,
    tex_height: u32,
    viewport_buffer: wgpu::Buffer,
    viewport_uploaded_size: (u32, u32),
    sdf_viewport_bg: wgpu::BindGroup,
    glyph_bg: wgpu::BindGroup,
    rgba_icon_bg: wgpu::BindGroup,
    clip_uniform_buffer: Arc<wgpu::Buffer>,
    chrome_buffers: LayerGpuBuffers,
    overlay_buffers: LayerGpuBuffers,
    chrome_batches: Vec<LayerBatch>,
    overlay_batches: Vec<LayerBatch>,
    video_plane: GpuVideoPlane,
    damage_scratch: Vec<u8>,
    clear_color: wgpu::Color,
    window_frames: u32,
    window_missed_vsyncs: u32,
}

impl WindowGpuSurface {
    fn from_surface(
        shared: Arc<GpuSharedContext>,
        surface: wgpu::Surface<'static>,
        window: &Window,
    ) -> Result<Self, ShellError> {
        let size = window.inner_size();
        let config = build_surface_config(&shared, &surface, size.width, size.height)?;
        if config.width > 0 && config.height > 0 {
            surface.configure(&shared.device, &config);
        }

        let (viewport_buffer, clip_uniform_buffer, sdf_viewport_bg, glyph_bg, rgba_icon_bg) =
            build_window_uniforms(&shared, config.width, config.height);

        let init_w = config.width.max(1);
        let init_h = config.height.max(1);
        let (pane_texture, pane_bind_group) = create_pane_texture(
            &shared.device,
            &shared.content_pipeline,
            &clip_uniform_buffer,
            init_w,
            init_h,
        );
        let video_plane = GpuVideoPlane::new_with_clip_buffer(
            &shared.device,
            config.format,
            Arc::clone(&clip_uniform_buffer),
        );

        let viewport_uploaded_size = (config.width, config.height);
        Ok(Self {
            shared,
            surface,
            config,
            pane_texture,
            pane_bind_group,
            tex_width: init_w,
            tex_height: init_h,
            viewport_buffer,
            viewport_uploaded_size,
            sdf_viewport_bg,
            glyph_bg,
            rgba_icon_bg,
            clip_uniform_buffer,
            chrome_buffers: LayerGpuBuffers::new(
                "axp-shell-chrome-sdf",
                "axp-shell-chrome-glyphs",
                "axp-shell-chrome-icons",
            ),
            overlay_buffers: LayerGpuBuffers::new(
                "axp-shell-overlay-sdf",
                "axp-shell-overlay-glyphs",
                "axp-shell-overlay-icons",
            ),
            chrome_batches: Vec::new(),
            overlay_batches: Vec::new(),
            video_plane,
            damage_scratch: Vec::new(),
            clear_color: wgpu::Color {
                r: 0.008,
                g: 0.009,
                b: 0.012,
                a: 1.0,
            },
            window_frames: 0,
            window_missed_vsyncs: 0,
        })
    }

    /// Borrow the process-wide [`GpuSharedContext`].
    #[must_use]
    pub fn shared(&self) -> &Arc<GpuSharedContext> {
        &self.shared
    }

    /// Return the current configured surface dimensions `(width, height)`.
    #[must_use]
    pub const fn surface_size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    /// Return the active `desired_maximum_frame_latency` (`1` default, `2` adaptive fallback).
    #[must_use]
    pub const fn frame_latency(&self) -> u32 {
        self.config.desired_maximum_frame_latency
    }

    /// Update the theme-matched linear clear color from sRGB `[r, g, b]` bytes.
    pub fn set_clear_color_srgb(&mut self, rgb: [u8; 3]) {
        let lin = srgb_rgba_to_linear([rgb[0], rgb[1], rgb[2], 255]);
        self.clear_color = wgpu::Color {
            r: f64::from(lin[0]),
            g: f64::from(lin[1]),
            b: f64::from(lin[2]),
            a: 1.0,
        };
    }

    /// Update the theme-matched linear clear color directly.
    pub fn set_clear_color_linear(&mut self, color: wgpu::Color) {
        self.clear_color = color;
    }

    /// Record frame pacing telemetry and adaptively widen `desired_maximum_frame_latency`
    /// from `1` to `2` if missed-vsync rate exceeds `1%` over a 100-frame window.
    pub fn record_frame_timing(&mut self, missed_vsync: bool) {
        self.window_frames = self.window_frames.saturating_add(1);
        if missed_vsync {
            self.window_missed_vsyncs = self.window_missed_vsyncs.saturating_add(1);
        }
        if self.window_frames >= LATENCY_WINDOW_FRAMES {
            if self.window_missed_vsyncs * 100 > self.window_frames
                && self.config.desired_maximum_frame_latency < 2
            {
                self.config.desired_maximum_frame_latency = 2;
                if self.config.width > 0 && self.config.height > 0 {
                    self.surface.configure(&self.shared.device, &self.config);
                }
            }
            self.window_frames = 0;
            self.window_missed_vsyncs = 0;
        }
    }

    /// Resize and reconfigure the swapchain surface. Skips `surface.configure` when minimized (`0x0`).
    pub fn resize(&mut self, width: u32, height: u32) {
        self.config.width = width;
        self.config.height = height;
        if width == 0 || height == 0 {
            return;
        }
        self.surface.configure(&self.shared.device, &self.config);
        self.shared.queue.write_buffer(
            &self.viewport_buffer,
            0,
            &viewport_uniform_bytes(width, height),
        );
        self.viewport_uploaded_size = (width, height);
    }

    /// Update the shared content-pane SDF rounded-corner clip rectangle (applies to both
    /// `ContentLayer` and [`GpuVideoPlane`]).
    pub fn set_content_clip(&self, clip: ContentClipRect) {
        self.shared
            .queue
            .write_buffer(&self.clip_uniform_buffer, 0, &clip.to_le_bytes());
    }

    /// Zero-copy, zero-allocation partial damage upload directly from `rgba` (`memfd`/shm/slice)
    /// using `queue.write_texture` with full source image stride (`width * 4`).
    pub fn upload_damage(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        damage: DamageRect,
    ) -> Result<(), ShellError> {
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
            return Ok(());
        };
        let (offset, bytes_per_row) = direct_damage_layout(width, rect)
            .ok_or_else(|| ShellError::Present("damage layout byte offset overflow".to_owned()))?;
        self.ensure_pane_texture(width, height);
        self.shared.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.pane_texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: rect.x,
                    y: rect.y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            rgba,
            wgpu::TexelCopyBufferLayout {
                offset,
                bytes_per_row: Some(bytes_per_row),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: rect.width,
                height: rect.height,
                depth_or_array_layers: 1,
            },
        );
        Ok(())
    }

    /// Fallback repacked damage upload reusing persistent `damage_scratch` when repacking is required.
    pub fn upload_damage_repacked_fallback(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        damage: DamageRect,
    ) -> Result<(), ShellError> {
        let Some(rect) = clamp_damage_rect(damage, width, height) else {
            return Ok(());
        };
        let aligned_bpr = repack_subrect_into_scratch(width, rgba, rect, &mut self.damage_scratch)?;
        self.ensure_pane_texture(width, height);
        self.shared.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.pane_texture,
                mip_level: 0,
                origin: wgpu::Origin3d {
                    x: rect.x,
                    y: rect.y,
                    z: 0,
                },
                aspect: wgpu::TextureAspect::All,
            },
            &self.damage_scratch,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(aligned_bpr),
                rows_per_image: Some(rect.height),
            },
            wgpu::Extent3d {
                width: rect.width,
                height: rect.height,
                depth_or_array_layers: 1,
            },
        );
        Ok(())
    }

    /// Upload a YUV420p video frame to this window's GPU video plane.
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
            &self.shared.device,
            &self.shared.queue,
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

    /// Render a [`SceneDrawList`] in a single `sample_count: 1` premultiplied-alpha pass
    /// (`ChromeLayer` -> `ContentLayer` with SDF clip -> `OverlayLayer`), invoking
    /// `before_present` immediately before `queue.present(frame)` (for `window.pre_present_notify()`).
    pub fn render_scene(
        &mut self,
        scene: &SceneDrawList,
        before_present: impl FnOnce(),
    ) -> Result<PresentOutcome, ShellError> {
        if self.config.width == 0 || self.config.height == 0 {
            return Ok(PresentOutcome::SkippedZeroSize);
        }
        let (frame, suboptimal) = match self.acquire_surface_texture()? {
            AcquireResult::Frame(frame, suboptimal) => (frame, suboptimal),
            AcquireResult::Outcome(outcome) => return Ok(outcome),
        };
        let dims = (self.config.width, self.config.height);
        if self.viewport_uploaded_size != dims {
            self.shared.queue.write_buffer(
                &self.viewport_buffer,
                0,
                &viewport_uniform_bytes(dims.0, dims.1),
            );
            self.viewport_uploaded_size = dims;
        }
        self.set_content_clip(scene.content_clip);
        self.chrome_buffers
            .upload(&self.shared.device, &self.shared.queue, &scene.chrome);
        self.overlay_buffers
            .upload(&self.shared.device, &self.shared.queue, &scene.overlay);
        self.chrome_batches.clear();
        self.chrome_batches.extend_from_slice(&scene.chrome_batches);
        self.overlay_batches.clear();
        self.overlay_batches
            .extend_from_slice(&scene.overlay_batches);

        let clear = wgpu::Color {
            r: scene.clear_color_linear[0],
            g: scene.clear_color_linear[1],
            b: scene.clear_color_linear[2],
            a: scene.clear_color_linear[3],
        };
        self.encode_single_pass(&frame.texture, clear, scene.draw_content);
        before_present();
        self.shared.queue.present(frame);
        if suboptimal {
            self.surface.configure(&self.shared.device, &self.config);
            Ok(PresentOutcome::PresentedSuboptimal)
        } else {
            Ok(PresentOutcome::Presented)
        }
    }

    /// Render only the retained content pane + video plane with the configured theme clear color.
    pub fn render(&mut self) -> Result<PresentOutcome, ShellError> {
        if self.config.width == 0 || self.config.height == 0 {
            return Ok(PresentOutcome::SkippedZeroSize);
        }
        let (frame, suboptimal) = match self.acquire_surface_texture()? {
            AcquireResult::Frame(frame, suboptimal) => (frame, suboptimal),
            AcquireResult::Outcome(outcome) => return Ok(outcome),
        };
        self.encode_single_pass(&frame.texture, self.clear_color, true);
        self.shared.queue.present(frame);
        if suboptimal {
            self.surface.configure(&self.shared.device, &self.config);
            Ok(PresentOutcome::PresentedSuboptimal)
        } else {
            Ok(PresentOutcome::Presented)
        }
    }

    fn acquire_surface_texture(&mut self) -> Result<AcquireResult, ShellError> {
        match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(tex) => Ok(AcquireResult::Frame(tex, false)),
            wgpu::CurrentSurfaceTexture::Suboptimal(tex) => Ok(AcquireResult::Frame(tex, true)),
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                if self.config.width > 0 && self.config.height > 0 {
                    self.surface.configure(&self.shared.device, &self.config);
                }
                Ok(AcquireResult::Outcome(PresentOutcome::NeedsReconfigure))
            }
            wgpu::CurrentSurfaceTexture::Occluded => {
                Ok(AcquireResult::Outcome(PresentOutcome::SkippedOccluded))
            }
            wgpu::CurrentSurfaceTexture::Timeout => {
                Ok(AcquireResult::Outcome(PresentOutcome::SkippedTimeout))
            }
            wgpu::CurrentSurfaceTexture::Validation => {
                Err(ShellError::Surface("surface validation error".to_owned()))
            }
        }
    }

    fn encode_single_pass(
        &self,
        surface_tex: &wgpu::Texture,
        clear_color: wgpu::Color,
        draw_content: bool,
    ) {
        let view = surface_tex.create_view(&wgpu::TextureViewDescriptor::default());
        let mut encoder =
            self.shared
                .device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                    label: Some("axp-shell-frame"),
                });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("axp-shell-single-pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(clear_color),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
                multiview_mask: None,
            });
            self.draw_layer_batches(&mut pass, &self.chrome_buffers, &self.chrome_batches);
            if draw_content {
                self.shared
                    .content_pipeline
                    .draw(&mut pass, &self.pane_bind_group);
                self.video_plane.draw(&mut pass);
            }
            self.draw_layer_batches(&mut pass, &self.overlay_buffers, &self.overlay_batches);
        }
        self.shared.queue.submit(Some(encoder.finish()));
    }

    fn draw_layer_batches<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        buffers: &'a LayerGpuBuffers,
        batches: &[LayerBatch],
    ) {
        if batches.is_empty() {
            self.shared
                .sdf_pipeline
                .draw(pass, &self.sdf_viewport_bg, &buffers.sdf_rects);
            self.shared
                .glyph_pipeline
                .draw(pass, &self.glyph_bg, &buffers.glyph_quads);
            self.shared
                .rgba_icon_pipeline
                .draw(pass, &self.rgba_icon_bg, &buffers.rgba_icons);
            return;
        }
        for batch in batches {
            self.shared.sdf_pipeline.draw_range(
                pass,
                &self.sdf_viewport_bg,
                &buffers.sdf_rects,
                batch.sdf_range.clone(),
            );
            self.shared.glyph_pipeline.draw_range(
                pass,
                &self.glyph_bg,
                &buffers.glyph_quads,
                batch.glyph_range.clone(),
            );
            self.shared.rgba_icon_pipeline.draw_range(
                pass,
                &self.rgba_icon_bg,
                &buffers.rgba_icons,
                batch.icon_range.clone(),
            );
        }
    }

    fn ensure_pane_texture(&mut self, width: u32, height: u32) {
        if self.tex_width == width && self.tex_height == height {
            return;
        }
        let (tex, bg) = create_pane_texture(
            &self.shared.device,
            &self.shared.content_pipeline,
            &self.clip_uniform_buffer,
            width,
            height,
        );
        self.pane_texture = tex;
        self.pane_bind_group = bg;
        self.tex_width = width;
        self.tex_height = height;
    }
}

enum AcquireResult {
    Frame(wgpu::SurfaceTexture, bool),
    Outcome(PresentOutcome),
}

/// Backwards-compatible single-window compositor wrapper owning a [`WindowGpuSurface`] backed
/// by a [`GpuSharedContext`].
pub struct GpuCompositor {
    surface: WindowGpuSurface,
}

impl GpuCompositor {
    /// Initialize a [`GpuSharedContext`] and [`WindowGpuSurface`] for `window`.
    pub fn new(window: Arc<Window>) -> Result<Self, ShellError> {
        let (_shared, surface) = GpuSharedContext::new_for_window(window)?;
        Ok(Self { surface })
    }

    /// Borrow the underlying shared [`GpuSharedContext`].
    #[must_use]
    pub fn shared_context(&self) -> &Arc<GpuSharedContext> {
        self.surface.shared()
    }

    /// Mutably borrow the underlying [`WindowGpuSurface`].
    #[must_use]
    pub fn surface_mut(&mut self) -> &mut WindowGpuSurface {
        &mut self.surface
    }

    /// Return `true` when the active `wgpu` adapter is hardware-accelerated.
    #[must_use]
    pub fn is_hardware_accelerated(&self) -> bool {
        self.surface.shared().is_hardware_accelerated()
    }

    /// Resize the presentation surface configuration.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.surface.resize(width, height);
    }

    /// Upload only the clamped dirty RGBA8 sub-rectangle to the pane texture (zero allocation).
    pub fn upload_damage(
        &mut self,
        width: u32,
        height: u32,
        rgba: &[u8],
        damage: DamageRect,
    ) -> Result<(), ShellError> {
        self.surface.upload_damage(width, height, rgba, damage)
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
        self.surface
            .upload_video_yuv420p(width, height, y, u, v, color_matrix, rect_ndc)
    }

    /// Clear the active GPU video overlay plane.
    pub fn clear_video_plane(&mut self) {
        self.surface.clear_video_plane();
    }

    /// Borrow the compositor's [`WebGl2WgpuPipeline`].
    #[must_use]
    pub fn webgl2_pipeline(&self) -> &WebGl2WgpuPipeline {
        self.surface.shared().webgl2_pipeline()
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
        let shared = self.surface.shared();
        let max_dim = shared.device().limits().max_texture_dimension_2d;
        if width > max_dim || height > max_dim {
            return Err(ShellError::Present(format!(
                "WebGL2 overlay dimensions {width}x{height} exceed device limit {max_dim}"
            )));
        }
        validate_canvas_budget(width, height)
            .map_err(|err| ShellError::Present(err.to_string()))?;
        let target = shared.device().create_texture(&wgpu::TextureDescriptor {
            label: Some("axp-shell-webgl2-overlay"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: shared.surface_format(),
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        shared.webgl2_pipeline().render_triangles_to_texture(
            shared.device(),
            shared.queue(),
            &target,
            clear_color,
            vertices,
        )?;
        Ok(target)
    }

    /// Render the current pane texture to the swapchain surface.
    pub fn render(&mut self) -> Result<(), ShellError> {
        let _ = self.surface.render()?;
        Ok(())
    }
}

fn build_surface_config(
    shared: &GpuSharedContext,
    surface: &wgpu::Surface<'_>,
    width: u32,
    height: u32,
) -> Result<wgpu::SurfaceConfiguration, ShellError> {
    let caps = surface.get_capabilities(&shared.adapter);
    let format = if caps.formats.contains(&shared.surface_format) {
        shared.surface_format
    } else {
        select_surface_format(&caps.formats)
            .ok_or_else(|| ShellError::Surface("no supported surface formats".to_owned()))?
    };
    Ok(wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        color_space: wgpu::SurfaceColorSpace::Auto,
        width,
        height,
        present_mode: select_present_mode(&caps.present_modes),
        alpha_mode: select_alpha_mode(&caps.alpha_modes),
        view_formats: Vec::new(),
        desired_maximum_frame_latency: 1,
    })
}

fn build_window_uniforms(
    shared: &GpuSharedContext,
    width: u32,
    height: u32,
) -> (
    wgpu::Buffer,
    Arc<wgpu::Buffer>,
    wgpu::BindGroup,
    wgpu::BindGroup,
    wgpu::BindGroup,
) {
    let viewport_buffer = shared.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("axp-shell-viewport-uniform"),
        size: 16,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    shared
        .queue
        .write_buffer(&viewport_buffer, 0, &viewport_uniform_bytes(width, height));

    let clip_uniform_buffer = Arc::new(shared.device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("axp-shell-content-clip-uniform"),
        size: 32,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    }));
    shared
        .queue
        .write_buffer(&clip_uniform_buffer, 0, &[0u8; 32]);

    let sdf_viewport_bg = shared
        .sdf_pipeline
        .create_viewport_bind_group(&shared.device, &viewport_buffer);
    let glyph_bg = {
        let atlas = shared
            .glyph_atlas
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        shared.glyph_pipeline.create_bind_group(
            &shared.device,
            &viewport_buffer,
            atlas.texture_view(),
        )
    };
    let rgba_icon_bg = {
        let atlas = shared
            .rgba_icon_atlas
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        shared.rgba_icon_pipeline.create_bind_group(
            &shared.device,
            &viewport_buffer,
            atlas.texture_view(),
        )
    };
    (
        viewport_buffer,
        clip_uniform_buffer,
        sdf_viewport_bg,
        glyph_bg,
        rgba_icon_bg,
    )
}

fn create_pane_texture(
    device: &wgpu::Device,
    content_pipeline: &ContentLayerPipeline,
    clip_uniform_buffer: &wgpu::Buffer,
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
    let bind_group = content_pipeline.create_bind_group(device, &view, clip_uniform_buffer);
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
    fn computes_zero_copy_direct_damage_layout() {
        let (offset, bpr) = direct_damage_layout(
            1280,
            DamageRect {
                x: 10,
                y: 20,
                width: 100,
                height: 50,
            },
        )
        .expect("layout ok");
        assert_eq!(bpr, 1280 * 4);
        assert_eq!(offset, ((20 * 1280 + 10) * 4) as u64);
    }

    #[test]
    fn selects_srgb_autovsync_and_opaque_alpha_modes() {
        assert_eq!(
            select_surface_format(&[
                wgpu::TextureFormat::Bgra8Unorm,
                wgpu::TextureFormat::Bgra8UnormSrgb,
            ]),
            Some(wgpu::TextureFormat::Bgra8UnormSrgb)
        );
        assert_eq!(
            select_present_mode(&[wgpu::PresentMode::Fifo, wgpu::PresentMode::AutoVsync]),
            wgpu::PresentMode::AutoVsync
        );
        assert_eq!(
            select_present_mode(&[wgpu::PresentMode::Immediate, wgpu::PresentMode::Fifo]),
            wgpu::PresentMode::Fifo
        );
        assert_eq!(
            select_alpha_mode(&[
                wgpu::CompositeAlphaMode::PreMultiplied,
                wgpu::CompositeAlphaMode::Opaque,
            ]),
            wgpu::CompositeAlphaMode::Opaque
        );
        assert_eq!(
            select_alpha_mode(&[wgpu::CompositeAlphaMode::PreMultiplied]),
            wgpu::CompositeAlphaMode::PreMultiplied
        );
    }

    #[test]
    fn clamps_damage_and_packs_subrect_rows() {
        let width = 4u32;
        let height = 4u32;
        let mut rgba = vec![0u8; (width * height * 4) as usize];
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
