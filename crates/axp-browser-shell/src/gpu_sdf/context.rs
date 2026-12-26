//! Process-wide [`GpuSharedContext`] owning the shared `wgpu` instance, adapter, device,
//! queue, `sample_count: 1` premultiplied-alpha pipelines, and glyph/icon atlases.

use std::sync::{Arc, Mutex};

use winit::window::Window;

use crate::error::ShellError;
use crate::webgl2_wgpu::WebGl2WgpuPipeline;

use super::damage::{GpuDiagnostics, select_surface_format};
use super::icon_atlas::{DEFAULT_RGBA_ICON_ATLAS_DIM, RgbaIconAtlas};
use super::pipelines::{
    ContentLayerPipeline, GlyphAtlasPipeline, RgbaIconPipeline, SdfChromePipeline,
};
use super::text_cache::{ChromeGlyphAtlas, ChromeTextCache, DEFAULT_R8_ATLAS_DIM};

/// Process-wide GPU device, queues, `sample_count: 1` pipelines, and shared glyph/icon atlases
/// reused across all OS windows.
pub struct GpuSharedContext {
    pub(crate) instance: wgpu::Instance,
    pub(crate) adapter: wgpu::Adapter,
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pub(crate) surface_format: wgpu::TextureFormat,
    diagnostics: GpuDiagnostics,
    pub(crate) sdf_pipeline: SdfChromePipeline,
    pub(crate) glyph_pipeline: GlyphAtlasPipeline,
    pub(crate) rgba_icon_pipeline: RgbaIconPipeline,
    pub(crate) content_pipeline: ContentLayerPipeline,
    pub(crate) glyph_atlas: Mutex<ChromeGlyphAtlas>,
    pub(crate) rgba_icon_atlas: Mutex<RgbaIconAtlas>,
    pub(crate) text_cache: Mutex<ChromeTextCache>,
    webgl2_pipeline: WebGl2WgpuPipeline,
}

impl GpuSharedContext {
    /// Initialize the process-wide [`GpuSharedContext`] and return `(shared, primary_surface)`.
    pub(crate) fn init_with_surface(
        window: Arc<Window>,
    ) -> Result<(Arc<Self>, wgpu::Surface<'static>), ShellError> {
        let instance =
            wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle_from_env());
        let surface = instance
            .create_surface(window)
            .map_err(|err| ShellError::Surface(err.to_string()))?;
        let (adapter, is_software_fallback) = request_adapter_with_fallback(&instance, &surface)?;
        let info = adapter.get_info();
        let hardware_accelerated =
            !is_software_fallback && !matches!(info.device_type, wgpu::DeviceType::Cpu);
        let diagnostics = GpuDiagnostics {
            adapter_name: info.name,
            backend: info.backend,
            device_type: info.device_type,
            hardware_accelerated,
            is_software_fallback,
        };
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
                .map_err(|err| ShellError::GpuInit(err.to_string()))?;

        let caps = surface.get_capabilities(&adapter);
        let surface_format = select_surface_format(&caps.formats)
            .ok_or_else(|| ShellError::Surface("no supported surface formats".to_owned()))?;

        let shared = Arc::new(Self::from_device(
            instance,
            adapter,
            device,
            queue,
            surface_format,
            diagnostics,
        ));
        Ok((shared, surface))
    }

    fn from_device(
        instance: wgpu::Instance,
        adapter: wgpu::Adapter,
        device: wgpu::Device,
        queue: wgpu::Queue,
        surface_format: wgpu::TextureFormat,
        diagnostics: GpuDiagnostics,
    ) -> Self {
        let sdf_pipeline = SdfChromePipeline::new(&device, surface_format);
        let glyph_pipeline = GlyphAtlasPipeline::new(&device, surface_format);
        let rgba_icon_pipeline = RgbaIconPipeline::new(&device, surface_format);
        let content_pipeline = ContentLayerPipeline::new(&device, surface_format);
        let glyph_atlas =
            ChromeGlyphAtlas::new(&device, DEFAULT_R8_ATLAS_DIM, DEFAULT_R8_ATLAS_DIM);
        let rgba_icon_atlas = RgbaIconAtlas::new(
            &device,
            DEFAULT_RGBA_ICON_ATLAS_DIM,
            DEFAULT_RGBA_ICON_ATLAS_DIM,
        );
        let webgl2_pipeline = WebGl2WgpuPipeline::new(&device, surface_format);
        Self {
            instance,
            adapter,
            device,
            queue,
            surface_format,
            diagnostics,
            sdf_pipeline,
            glyph_pipeline,
            rgba_icon_pipeline,
            content_pipeline,
            glyph_atlas: Mutex::new(glyph_atlas),
            rgba_icon_atlas: Mutex::new(rgba_icon_atlas),
            text_cache: Mutex::new(ChromeTextCache::new()),
            webgl2_pipeline,
        }
    }

    /// Borrow the shared `wgpu::Device`.
    #[must_use]
    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    /// Borrow the shared `wgpu::Queue`.
    #[must_use]
    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// Return the sRGB surface format used by all shared pipelines.
    #[must_use]
    pub const fn surface_format(&self) -> wgpu::TextureFormat {
        self.surface_format
    }

    /// Borrow the adapter selection diagnostics.
    #[must_use]
    pub fn diagnostics(&self) -> &GpuDiagnostics {
        &self.diagnostics
    }

    /// Return `true` when running on a hardware-accelerated adapter.
    #[must_use]
    pub const fn is_hardware_accelerated(&self) -> bool {
        self.diagnostics.hardware_accelerated
    }

    /// Return `true` when hardware adapter creation failed and fell back to software rendering.
    #[must_use]
    pub const fn is_software_fallback(&self) -> bool {
        self.diagnostics.is_software_fallback
    }

    /// Borrow the shared `R8Unorm` glyph & monochrome icon atlas mutex.
    #[must_use]
    pub fn glyph_atlas(&self) -> &Mutex<ChromeGlyphAtlas> {
        &self.glyph_atlas
    }

    /// Borrow the shared premultiplied `Rgba8UnormSrgb` multi-color icon atlas mutex.
    #[must_use]
    pub fn rgba_icon_atlas(&self) -> &Mutex<RgbaIconAtlas> {
        &self.rgba_icon_atlas
    }

    /// Borrow the shared collision-safe shaped text cache mutex.
    #[must_use]
    pub fn text_cache(&self) -> &Mutex<ChromeTextCache> {
        &self.text_cache
    }

    /// Borrow the shared [`WebGl2WgpuPipeline`].
    #[must_use]
    pub fn webgl2_pipeline(&self) -> &WebGl2WgpuPipeline {
        &self.webgl2_pipeline
    }

    /// Evict all scale-dependent glyph, icon, and shaped-run caches (call on `ScaleFactorChanged`).
    pub fn evict_scale_dependent_caches(&self) {
        self.glyph_atlas
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .evict_for_scale_change();
        self.rgba_icon_atlas
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .evict_for_scale_change();
        self.text_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .evict_for_scale_change();
    }
}

fn request_adapter_with_fallback(
    instance: &wgpu::Instance,
    surface: &wgpu::Surface<'_>,
) -> Result<(wgpu::Adapter, bool), ShellError> {
    match pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        compatible_surface: Some(surface),
        force_fallback_adapter: false,
        ..Default::default()
    })) {
        Ok(adapter) => Ok((adapter, false)),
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
            .map(|adapter| (adapter, true))
            .map_err(|sw_err| {
                ShellError::GpuInit(format!(
                    "hardware adapter failed ({hw_err}); software fallback failed ({sw_err})"
                ))
            })
        }
    }
}
