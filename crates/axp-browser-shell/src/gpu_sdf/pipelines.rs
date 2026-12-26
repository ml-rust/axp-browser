//! `wgpu` `sample_count: 1` premultiplied-alpha render pipelines for SDF chrome/overlays,
//! `R8Unorm` glyph/icon quads, premultiplied `Rgba8UnormSrgb` icons, and SDF-clipped content.

use std::ops::Range;

use super::draw_list::{
    GLYPH_INSTANCE_STRIDE, GlyphQuadInstance, LayerDrawList, RGBA_ICON_INSTANCE_STRIDE,
    RgbaIconQuadInstance, SDF_RECT_INSTANCE_STRIDE, SdfRectInstance,
};
use super::shaders::{CONTENT_LAYER_WGSL, GLYPH_ATLAS_WGSL, RGBA_ICON_WGSL, SDF_CHROME_WGSL};

/// Monotonically growing GPU vertex/instance buffer reusing its CPU staging `Vec<u8>`.
pub struct InstanceBuffer {
    label: &'static str,
    buffer: Option<wgpu::Buffer>,
    capacity_bytes: usize,
    bytes: Vec<u8>,
    count: u32,
}

impl InstanceBuffer {
    /// Create an empty reusable GPU instance buffer.
    #[must_use]
    pub const fn new(label: &'static str) -> Self {
        Self {
            label,
            buffer: None,
            capacity_bytes: 0,
            bytes: Vec::new(),
            count: 0,
        }
    }

    /// Number of instances uploaded in the most recent `upload_*` call.
    #[must_use]
    pub const fn count(&self) -> u32 {
        self.count
    }

    /// Borrow the uploaded GPU buffer slice if non-empty.
    #[must_use]
    pub fn slice(&self) -> Option<wgpu::BufferSlice<'_>> {
        if self.count == 0 {
            return None;
        }
        let len = self.bytes.len() as u64;
        self.buffer.as_ref().map(|b| b.slice(0..len))
    }

    /// Upload serialized instance bytes, reallocating the GPU buffer only when capacity grows.
    pub fn upload_bytes(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        count: usize,
        write_fn: impl FnOnce(&mut Vec<u8>),
    ) {
        self.bytes.clear();
        if count == 0 {
            self.count = 0;
            return;
        }
        write_fn(&mut self.bytes);
        let required = self.bytes.len();
        if required == 0 {
            self.count = 0;
            return;
        }
        if self.capacity_bytes < required {
            let alloc_size = required.next_power_of_two().max(256);
            let buf = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(self.label),
                size: alloc_size as u64,
                usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            self.buffer = Some(buf);
            self.capacity_bytes = alloc_size;
        }
        if let Some(buf) = self.buffer.as_ref() {
            queue.write_buffer(buf, 0, &self.bytes);
        }
        self.count = u32::try_from(count).unwrap_or(u32::MAX);
    }
}

/// Per-window GPU instance buffers for a single compositing layer (`Chrome` or `Overlay`).
pub struct LayerGpuBuffers {
    /// Uploaded [`SdfRectInstance`] buffer.
    pub sdf_rects: InstanceBuffer,
    /// Uploaded [`GlyphQuadInstance`] buffer.
    pub glyph_quads: InstanceBuffer,
    /// Uploaded [`RgbaIconQuadInstance`] buffer.
    pub rgba_icons: InstanceBuffer,
}

impl LayerGpuBuffers {
    /// Create empty reusable instance buffers for one compositing layer.
    #[must_use]
    pub const fn new(
        sdf_label: &'static str,
        glyph_label: &'static str,
        icon_label: &'static str,
    ) -> Self {
        Self {
            sdf_rects: InstanceBuffer::new(sdf_label),
            glyph_quads: InstanceBuffer::new(glyph_label),
            rgba_icons: InstanceBuffer::new(icon_label),
        }
    }

    /// Upload all primitives from `layer` into this window's GPU instance buffers.
    pub fn upload(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, layer: &LayerDrawList) {
        self.sdf_rects
            .upload_bytes(device, queue, layer.sdf_rects.len(), |out| {
                out.reserve(layer.sdf_rects.len() * (SDF_RECT_INSTANCE_STRIDE as usize));
                for inst in &layer.sdf_rects {
                    out.extend_from_slice(&inst.to_le_bytes());
                }
            });
        self.glyph_quads
            .upload_bytes(device, queue, layer.glyph_quads.len(), |out| {
                out.reserve(layer.glyph_quads.len() * (GLYPH_INSTANCE_STRIDE as usize));
                for inst in &layer.glyph_quads {
                    out.extend_from_slice(&inst.to_le_bytes());
                }
            });
        self.rgba_icons
            .upload_bytes(device, queue, layer.rgba_icons.len(), |out| {
                out.reserve(layer.rgba_icons.len() * (RGBA_ICON_INSTANCE_STRIDE as usize));
                for inst in &layer.rgba_icons {
                    out.extend_from_slice(&inst.to_le_bytes());
                }
            });
    }
}

/// Serialize a 16-byte WGSL `ViewportUniform { size_px, inv_size_px }`.
#[must_use]
pub fn viewport_uniform_bytes(width_px: u32, height_px: u32) -> [u8; 16] {
    let w = width_px.max(1) as f32;
    let h = height_px.max(1) as f32;
    let vals = [w, h, 1.0 / w, 1.0 / h];
    let mut out = [0u8; 16];
    for (i, v) in vals.iter().enumerate() {
        out[i * 4..(i + 1) * 4].copy_from_slice(&v.to_le_bytes());
    }
    out
}

/// Instanced analytical SDF rounded-rect / border / shadow / clip pipeline (`sample_count: 1`).
pub struct SdfChromePipeline {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
}

impl SdfChromePipeline {
    /// Compile [`SDF_CHROME_WGSL`] and build a premultiplied-alpha render pipeline.
    #[must_use]
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("axp-shell-sdf-chrome-shader"),
            source: wgpu::ShaderSource::Wgsl(SDF_CHROME_WGSL.into()),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("axp-shell-sdf-viewport-layout"),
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
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("axp-shell-sdf-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let attrs = [
            vec4_attr(0, 0),
            vec4_attr(1, 16),
            vec4_attr(2, 32),
            vec4_attr(3, 48),
            vec4_attr(4, 64),
            vec4_attr(5, 80),
        ];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("axp-shell-sdf-chrome-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: SDF_RECT_INSTANCE_STRIDE,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attrs,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(premul_color_target(format))],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            bind_group_layout,
        }
    }

    /// Create a per-window viewport uniform bind group for this pipeline.
    #[must_use]
    pub fn create_viewport_bind_group(
        &self,
        device: &wgpu::Device,
        viewport_buffer: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("axp-shell-sdf-viewport-bg"),
            layout: &self.bind_group_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: viewport_buffer.as_entire_binding(),
            }],
        })
    }

    /// Draw all uploaded [`SdfRectInstance`] quads into `pass`.
    pub fn draw<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        viewport_bg: &'a wgpu::BindGroup,
        instances: &'a InstanceBuffer,
    ) {
        self.draw_range(pass, viewport_bg, instances, 0..instances.count());
    }

    /// Draw a contiguous range of uploaded [`SdfRectInstance`] quads into `pass`.
    pub fn draw_range<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        viewport_bg: &'a wgpu::BindGroup,
        instances: &'a InstanceBuffer,
        range: Range<u32>,
    ) {
        let start = range.start.min(instances.count());
        let end = range.end.min(instances.count());
        if start >= end {
            return;
        }
        let Some(slice) = instances.slice() else {
            return;
        };
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, viewport_bg, &[]);
        pass.set_vertex_buffer(0, slice);
        pass.draw(0..6, start..end);
    }
}

/// Instanced single-channel `R8Unorm` glyph & monochrome icon pipeline (`sample_count: 1`).
pub struct GlyphAtlasPipeline {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl GlyphAtlasPipeline {
    /// Compile [`GLYPH_ATLAS_WGSL`] and build a premultiplied-alpha render pipeline.
    #[must_use]
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("axp-shell-glyph-atlas-shader"),
            source: wgpu::ShaderSource::Wgsl(GLYPH_ATLAS_WGSL.into()),
        });
        let bind_group_layout = textured_viewport_layout(device, "axp-shell-glyph-atlas-layout");
        let sampler = linear_clamp_sampler(device, "axp-shell-glyph-atlas-sampler");
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("axp-shell-glyph-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let attrs = [
            vec4_attr(0, 0),
            vec4_attr(1, 16),
            vec4_attr(2, 32),
            vec4_attr(3, 48),
            vec4_attr(4, 64),
        ];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("axp-shell-glyph-atlas-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: GLYPH_INSTANCE_STRIDE,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attrs,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(premul_color_target(format))],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            bind_group_layout,
            sampler,
        }
    }

    /// Create a bind group pairing `viewport_buffer` with the shared `R8Unorm` atlas view.
    #[must_use]
    pub fn create_bind_group(
        &self,
        device: &wgpu::Device,
        viewport_buffer: &wgpu::Buffer,
        atlas_view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        textured_viewport_bind_group(
            device,
            &self.bind_group_layout,
            viewport_buffer,
            atlas_view,
            &self.sampler,
            "axp-shell-glyph-atlas-bg",
        )
    }

    /// Draw all uploaded [`GlyphQuadInstance`] quads into `pass`.
    pub fn draw<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        bind_group: &'a wgpu::BindGroup,
        instances: &'a InstanceBuffer,
    ) {
        self.draw_range(pass, bind_group, instances, 0..instances.count());
    }

    /// Draw a contiguous range of uploaded [`GlyphQuadInstance`] quads into `pass`.
    pub fn draw_range<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        bind_group: &'a wgpu::BindGroup,
        instances: &'a InstanceBuffer,
        range: Range<u32>,
    ) {
        let start = range.start.min(instances.count());
        let end = range.end.min(instances.count());
        if start >= end {
            return;
        }
        let Some(slice) = instances.slice() else {
            return;
        };
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_vertex_buffer(0, slice);
        pass.draw(0..6, start..end);
    }
}

/// Instanced premultiplied `Rgba8UnormSrgb` multi-color icon pipeline (`sample_count: 1`).
pub struct RgbaIconPipeline {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl RgbaIconPipeline {
    /// Compile [`RGBA_ICON_WGSL`] and build a premultiplied-alpha render pipeline.
    #[must_use]
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("axp-shell-rgba-icon-shader"),
            source: wgpu::ShaderSource::Wgsl(RGBA_ICON_WGSL.into()),
        });
        let bind_group_layout = textured_viewport_layout(device, "axp-shell-rgba-icon-layout");
        let sampler = linear_clamp_sampler(device, "axp-shell-rgba-icon-sampler");
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("axp-shell-rgba-icon-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let attrs = [
            vec4_attr(0, 0),
            vec4_attr(1, 16),
            vec4_attr(2, 32),
            vec4_attr(3, 48),
        ];
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("axp-shell-rgba-icon-pipeline"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: RGBA_ICON_INSTANCE_STRIDE,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &attrs,
                })],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(premul_color_target(format))],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            bind_group_layout,
            sampler,
        }
    }

    /// Create a bind group pairing `viewport_buffer` with the shared `Rgba8UnormSrgb` icon view.
    #[must_use]
    pub fn create_bind_group(
        &self,
        device: &wgpu::Device,
        viewport_buffer: &wgpu::Buffer,
        atlas_view: &wgpu::TextureView,
    ) -> wgpu::BindGroup {
        textured_viewport_bind_group(
            device,
            &self.bind_group_layout,
            viewport_buffer,
            atlas_view,
            &self.sampler,
            "axp-shell-rgba-icon-bg",
        )
    }

    /// Draw all uploaded [`RgbaIconQuadInstance`] quads into `pass`.
    pub fn draw<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        bind_group: &'a wgpu::BindGroup,
        instances: &'a InstanceBuffer,
    ) {
        self.draw_range(pass, bind_group, instances, 0..instances.count());
    }

    /// Draw a contiguous range of uploaded [`RgbaIconQuadInstance`] quads into `pass`.
    pub fn draw_range<'a>(
        &'a self,
        pass: &mut wgpu::RenderPass<'a>,
        bind_group: &'a wgpu::BindGroup,
        instances: &'a InstanceBuffer,
        range: Range<u32>,
    ) {
        let start = range.start.min(instances.count());
        let end = range.end.min(instances.count());
        if start >= end {
            return;
        }
        let Some(slice) = instances.slice() else {
            return;
        };
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.set_vertex_buffer(0, slice);
        pass.draw(0..6, start..end);
    }
}

/// Content-pane textured quad pipeline with analytical SDF rounded-corner clip and
/// premultiplied linear alpha blending (`sample_count: 1`).
pub struct ContentLayerPipeline {
    pipeline: wgpu::RenderPipeline,
    bind_group_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
}

impl ContentLayerPipeline {
    /// Compile [`CONTENT_LAYER_WGSL`] and build a premultiplied-alpha content pipeline.
    #[must_use]
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("axp-shell-content-layer-shader"),
            source: wgpu::ShaderSource::Wgsl(CONTENT_LAYER_WGSL.into()),
        });
        let bind_group_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("axp-shell-content-layer-layout"),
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
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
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
        let sampler = linear_clamp_sampler(device, "axp-shell-content-layer-sampler");
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("axp-shell-content-pipeline-layout"),
            bind_group_layouts: &[Some(&bind_group_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("axp-shell-content-layer-pipeline"),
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
                targets: &[Some(premul_color_target(format))],
                compilation_options: wgpu::PipelineCompilationOptions::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self {
            pipeline,
            bind_group_layout,
            sampler,
        }
    }

    /// Create a bind group pairing `pane_view` with the shared `clip_uniform_buffer`.
    #[must_use]
    pub fn create_bind_group(
        &self,
        device: &wgpu::Device,
        pane_view: &wgpu::TextureView,
        clip_uniform_buffer: &wgpu::Buffer,
    ) -> wgpu::BindGroup {
        device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("axp-shell-content-layer-bg"),
            layout: &self.bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(pane_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: clip_uniform_buffer.as_entire_binding(),
                },
            ],
        })
    }

    /// Draw the SDF-clipped content pane quad into `pass`.
    pub fn draw<'a>(&'a self, pass: &mut wgpu::RenderPass<'a>, bind_group: &'a wgpu::BindGroup) {
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, bind_group, &[]);
        pass.draw(0..3, 0..1);
    }
}

const fn vec4_attr(shader_location: u32, offset: u64) -> wgpu::VertexAttribute {
    wgpu::VertexAttribute {
        format: wgpu::VertexFormat::Float32x4,
        offset,
        shader_location,
    }
}

const fn premul_color_target(format: wgpu::TextureFormat) -> wgpu::ColorTargetState {
    wgpu::ColorTargetState {
        format,
        blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
        write_mask: wgpu::ColorWrites::ALL,
    }
}

fn linear_clamp_sampler(device: &wgpu::Device, label: &str) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some(label),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    })
}

fn textured_viewport_layout(device: &wgpu::Device, label: &str) -> wgpu::BindGroupLayout {
    device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some(label),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 2,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    })
}

fn textured_viewport_bind_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    viewport_buffer: &wgpu::Buffer,
    texture_view: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    label: &str,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some(label),
        layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: viewport_buffer.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: wgpu::BindingResource::TextureView(texture_view),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: wgpu::BindingResource::Sampler(sampler),
            },
        ],
    })
}

#[allow(dead_code)]
fn _assert_instance_types_used(_: SdfRectInstance, _: GlyphQuadInstance, _: RgbaIconQuadInstance) {}
