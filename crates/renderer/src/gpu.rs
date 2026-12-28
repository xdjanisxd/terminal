use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytemuck::{Pod, Zeroable};

use crate::{
    FontSystem, ScrollbarGeometry, ScrollbarHit, ScrollbarRenderData, TerminalRenderData,
    diagnostics_enabled, emit_diagnostic,
};

const ATLAS_WIDTH: u32 = 1024;
const ATLAS_HEIGHT: u32 = 1024;
const ATLAS_SLOT_SIZE: u32 = 64;
const ATLAS_COLUMNS: u32 = ATLAS_WIDTH / ATLAS_SLOT_SIZE;
const ATLAS_CAPACITY: usize = (ATLAS_COLUMNS * (ATLAS_HEIGHT / ATLAS_SLOT_SIZE)) as usize;
// Mirrors terminal-core's total decoded graphics budget.
const GRAPHICS_CACHE_LIMIT: usize = 16 * 1024 * 1024;

#[cfg(test)]
#[path = "gpu_bench.rs"]
mod benchmarks;

const RECT_STYLE_SOLID: u32 = 0;
const RECT_STYLE_CURLY: u32 = 1;
const RECT_STYLE_DOTTED: u32 = 2;
const RECT_STYLE_DASHED: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct RectInstance {
    rect: [f32; 4],
    color: [f32; 4],
    style: u32,
}

impl RectInstance {
    fn solid(rect: [f32; 4], color: [f32; 4]) -> Self {
        Self {
            rect,
            color,
            style: RECT_STYLE_SOLID,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct GlyphInstance {
    rect: [f32; 4],
    uv: [f32; 4],
    color: [f32; 4],
    // 0: foreground mask, 1: encoded color, 2: linearize color for sRGB target.
    content: u32,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct GpuGlyphKey {
    face: crate::font::FaceCacheIdentity,
    glyph_id: u16,
    pixels_per_em: u32,
    bold: bool,
    italic: bool,
}

#[derive(Clone, Copy)]
struct AtlasEntry {
    slot: usize,
    width: u32,
    height: u32,
    bearing_x: i32,
    bearing_y: i32,
    is_color: bool,
}

#[derive(Clone, Copy)]
struct GlyphGeometrySample {
    row: u32,
    cell_y: f32,
    cell_height: f32,
    ascent: f32,
    descent: f32,
    baseline: f32,
    placement_top: i32,
    bitmap_height: u32,
    quad_y_start: f32,
    quad_y_end: f32,
}

struct GlyphAtlas {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    sampler: wgpu::Sampler,
    entries: HashMap<GpuGlyphKey, AtlasEntry>,
    lru: VecDeque<GpuGlyphKey>,
    slots: Vec<Option<GpuGlyphKey>>,
    pinned: [bool; ATLAS_CAPACITY],
}

impl GlyphAtlas {
    fn get(&mut self, key: &GpuGlyphKey) -> Option<AtlasEntry> {
        let entry = self.entries.get(key).copied()?;
        for slot in region_slots(entry.slot, tile_span(entry.width, entry.height)?) {
            self.pinned[slot] = true;
        }
        self.touch(key);
        Some(entry)
    }

    fn new(device: &wgpu::Device, layout: &wgpu::BindGroupLayout) -> Self {
        let texture_stage = crate::startup_stage("atlas-texture-create");
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("terminal glyph atlas"),
            size: wgpu::Extent3d {
                width: ATLAS_WIDTH,
                height: ATLAS_HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // Keep encoded color here; the fragment shader decodes when the
            // render target blends in linear light. Masks retain byte coverage.
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        drop(texture_stage);
        let bindings_stage = crate::startup_stage("atlas-view-sampler-bind-group");
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("terminal glyph atlas sampler"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("terminal glyph atlas bind group"),
            layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        drop(bindings_stage);
        Self {
            texture,
            bind_group,
            sampler,
            entries: HashMap::new(),
            lru: VecDeque::new(),
            slots: vec![None; ATLAS_CAPACITY],
            pinned: [false; ATLAS_CAPACITY],
        }
    }

    fn get_or_insert(
        &mut self,
        queue: &wgpu::Queue,
        key: GpuGlyphKey,
        bitmap: &crate::GlyphBitmap,
    ) -> Option<AtlasEntry> {
        let span = tile_span(bitmap.width(), bitmap.height())?;
        if let Some(entry) = self.get(&key) {
            return Some(entry);
        }
        let slot = self.allocate_region(span)?;
        let x = (slot as u32 % ATLAS_COLUMNS) * ATLAS_SLOT_SIZE;
        let y = (slot as u32 / ATLAS_COLUMNS) * ATLAS_SLOT_SIZE;
        let mask_rgba;
        let pixels = if bitmap.is_color() {
            bitmap.pixels()
        } else {
            mask_rgba = bitmap
                .pixels()
                .iter()
                .flat_map(|&a| [a; 4])
                .collect::<Vec<_>>();
            &mask_rgba
        };
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x, y, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            pixels,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(bitmap.width() * 4),
                rows_per_image: Some(bitmap.height()),
            },
            wgpu::Extent3d {
                width: bitmap.width(),
                height: bitmap.height(),
                depth_or_array_layers: 1,
            },
        );
        let entry = AtlasEntry {
            slot,
            width: bitmap.width(),
            height: bitmap.height(),
            bearing_x: bitmap.bearing_x(),
            bearing_y: bitmap.bearing_y(),
            is_color: bitmap.is_color(),
        };
        for occupied in region_slots(slot, span) {
            self.pinned[occupied] = true;
            self.slots[occupied] = Some(key.clone());
        }
        self.entries.insert(key.clone(), entry);
        self.lru.push_back(key);
        Some(entry)
    }

    // A submit orders all pending atlas writes before its draw. Only after that
    // submit may a later batch (or pane) overwrite the slots used by the draw.
    fn begin_batch(&mut self) {
        self.pinned.fill(false);
    }

    fn allocate_slot(&mut self) -> Option<usize> {
        if let Some(slot) = self.slots.iter().position(Option::is_none) {
            return Some(slot);
        }
        let index = self
            .lru
            .iter()
            .position(|key| !self.pinned[self.entries[key].slot])?;
        let oldest = self.lru[index].clone();
        Some(self.evict_entry(&oldest))
    }

    fn allocate_region(&mut self, span: (u32, u32)) -> Option<usize> {
        if span == (1, 1) {
            return self.allocate_slot();
        }
        let origin = find_atlas_region(&self.slots, &self.pinned, span)?;
        let occupants = region_slots(origin, span)
            .filter_map(|slot| self.slots[slot].clone())
            .collect::<std::collections::HashSet<_>>();
        for key in occupants {
            self.evict_entry(&key);
        }
        Some(origin)
    }

    fn evict_entry(&mut self, key: &GpuGlyphKey) -> usize {
        let entry = self.entries.remove(key).expect("atlas slots match entries");
        let span = tile_span(entry.width, entry.height).expect("atlas entry fits texture");
        for slot in region_slots(entry.slot, span) {
            self.slots[slot] = None;
        }
        let index = self
            .lru
            .iter()
            .position(|candidate| candidate == key)
            .expect("atlas LRU matches entries");
        self.lru.remove(index);
        entry.slot
    }

    fn touch(&mut self, key: &GpuGlyphKey) {
        if let Some(index) = self.lru.iter().position(|candidate| candidate == key) {
            self.lru.remove(index);
        }
        self.lru.push_back(key.clone());
    }
}

fn tile_span(width: u32, height: u32) -> Option<(u32, u32)> {
    if width == 0 || height == 0 || width > ATLAS_WIDTH || height > ATLAS_HEIGHT {
        return None;
    }
    Some((
        width.div_ceil(ATLAS_SLOT_SIZE),
        height.div_ceil(ATLAS_SLOT_SIZE),
    ))
}

fn region_slots(origin: usize, span: (u32, u32)) -> impl Iterator<Item = usize> {
    let x = origin as u32 % ATLAS_COLUMNS;
    let y = origin as u32 / ATLAS_COLUMNS;
    (0..span.1).flat_map(move |row| {
        (0..span.0).map(move |column| ((y + row) * ATLAS_COLUMNS + x + column) as usize)
    })
}

fn find_atlas_region<K>(
    slots: &[Option<K>],
    pinned: &[bool; ATLAS_CAPACITY],
    span: (u32, u32),
) -> Option<usize> {
    let rows = ATLAS_HEIGHT / ATLAS_SLOT_SIZE;
    let mut reusable = None;
    for y in 0..=rows.checked_sub(span.1)? {
        for x in 0..=ATLAS_COLUMNS.checked_sub(span.0)? {
            let origin = (y * ATLAS_COLUMNS + x) as usize;
            let mut occupied = false;
            let mut blocked = false;
            for slot in region_slots(origin, span) {
                if pinned[slot] {
                    blocked = true;
                    break;
                }
                occupied |= slots[slot].is_some();
            }
            if !blocked {
                if !occupied {
                    return Some(origin);
                }
                reusable.get_or_insert(origin);
            }
        }
    }
    reusable
}

struct CompositionResources {
    size: crate::SurfaceSize,
    view: wgpu::TextureView,
    bind_group: wgpu::BindGroup,
}

struct CompositionPipeline {
    layout: wgpu::BindGroupLayout,
    pipeline: wgpu::RenderPipeline,
}

struct CachedGraphics {
    _image: Arc<terminal_core::GraphicsImage>,
    _texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
    bytes: usize,
    last_used: u64,
}

pub(super) struct DrawResources {
    composition_pipeline: Option<CompositionPipeline>,
    composition: Option<CompositionResources>,
    background_pipeline: Option<wgpu::RenderPipeline>,
    format: wgpu::TextureFormat,
    rect_pipeline: wgpu::RenderPipeline,
    glyph_pipeline: wgpu::RenderPipeline,
    glyph_bind_group_layout: wgpu::BindGroupLayout,
    glyph_atlas: GlyphAtlas,
    rectangles: Vec<RectInstance>,
    glyphs: Vec<GlyphInstance>,
    graphics: Vec<GlyphInstance>,
    graphics_cache: HashMap<usize, CachedGraphics>,
    graphics_cache_bytes: usize,
    graphics_clock: u64,
    rectangle_buffer: Option<InstanceBuffer<RectInstance>>,
    glyph_buffer: Option<InstanceBuffer<GlyphInstance>>,
    graphics_buffer: Option<InstanceBuffer<GlyphInstance>>,
    overlay_buffer: Option<InstanceBuffer<RectInstance>>,
}

/// Per-frame draw inputs retained only for concise lifecycle diagnostics.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct RenderInstanceCounts {
    pub(super) backgrounds: usize,
    pub(super) glyphs: usize,
    pub(super) decorations: usize,
    pub(super) cursor: usize,
    pub(super) scrollbar: usize,
}

/// GPU work performed for one submitted terminal frame.
///
/// These counts deliberately describe resource churn rather than terminal
/// contents so a resize gesture can be diagnosed without retaining frames.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct RenderWork {
    pub(super) instances: RenderInstanceCounts,
    pub(super) buffer_allocations: usize,
    pub(super) buffer_writes: usize,
    pub(super) queue_submissions: usize,
    pub(super) buffer_bytes: usize,
    pub(super) shape_calls: usize,
    pub(super) shape_misses: usize,
    pub(super) raster_calls: usize,
    pub(super) atlas_lookups: usize,
    pub(super) instance_generation: Duration,
    pub(super) buffer_upload: Duration,
    pub(super) submission: Duration,
}

#[derive(Default)]
struct BatchWork {
    buffer_allocations: usize,
    buffer_writes: usize,
    queue_submissions: usize,
    buffer_bytes: usize,
    buffer_upload: Duration,
    submission: Duration,
}

impl BatchWork {
    fn add(&mut self, other: Self) {
        self.buffer_allocations += other.buffer_allocations;
        self.buffer_writes += other.buffer_writes;
        self.queue_submissions += other.queue_submissions;
        self.buffer_bytes += other.buffer_bytes;
        self.buffer_upload += other.buffer_upload;
        self.submission += other.submission;
    }
}

struct InstanceBuffer<T> {
    buffer: wgpu::Buffer,
    capacity: usize,
    previous: Vec<T>,
    marker: std::marker::PhantomData<T>,
}

#[derive(Default)]
struct UploadWork {
    allocated: bool,
    writes: usize,
    bytes: usize,
}

impl<T: Pod> InstanceBuffer<T> {
    fn upload(
        current: &mut Option<Self>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        label: &'static str,
        instances: &[T],
    ) -> UploadWork {
        if instances.is_empty() {
            return UploadWork::default();
        }
        let required = instances.len();
        let allocation_required = instance_buffer_requires_allocation(
            current.as_ref().map(|buffer| buffer.capacity),
            required,
        );
        if allocation_required {
            let _allocation_stage = crate::startup_stage("instance-buffer-allocation");
            let capacity = instance_buffer_capacity(required);
            *current = Some(Self {
                buffer: device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size: (capacity * std::mem::size_of::<T>()) as u64,
                    usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }),
                capacity,
                previous: Vec::new(),
                marker: std::marker::PhantomData,
            });
        }
        let buffer = current
            .as_mut()
            .expect("non-empty instances allocate a buffer");
        let ranges = changed_instance_ranges(&buffer.previous, instances);
        let mut work = UploadWork {
            allocated: allocation_required,
            ..UploadWork::default()
        };
        let write_stage = crate::startup_stage("instance-buffer-writes");
        for range in ranges {
            let bytes = bytemuck::cast_slice(&instances[range.clone()]);
            queue.write_buffer(
                &buffer.buffer,
                (range.start * std::mem::size_of::<T>()) as u64,
                bytes,
            );
            work.writes += 1;
            work.bytes += bytes.len();
        }
        drop(write_stage);
        buffer.previous.clear();
        buffer.previous.extend_from_slice(instances);
        work
    }
}

fn changed_instance_ranges<T: Pod>(previous: &[T], current: &[T]) -> Vec<std::ops::Range<usize>> {
    let mut ranges = Vec::new();
    let mut start = None;
    for (index, instance) in current.iter().enumerate() {
        let changed = previous
            .get(index)
            .is_none_or(|old| bytemuck::bytes_of(old) != bytemuck::bytes_of(instance));
        match (start, changed) {
            (None, true) => start = Some(index),
            (Some(begin), false) => {
                ranges.push(begin..index);
                start = None;
            }
            _ => {}
        }
    }
    if let Some(begin) = start {
        ranges.push(begin..current.len());
    }
    if ranges.len() > 8 {
        let merged = ranges[0].start..ranges.last().expect("non-empty ranges").end;
        ranges.clear();
        ranges.push(merged);
    }
    ranges
}

pub(super) struct FrameContext<'a> {
    pub(super) target: &'a wgpu::TextureView,
    pub(super) surface_size: crate::SurfaceSize,
    pub(super) cell_metrics: crate::CellMetrics,
    pub(super) ui: &'a crate::UiRenderTheme,
}

pub(super) struct PaneDraw<'a> {
    pub text_offset: [f32; 2],
    pub rectangles: &'a [([f32; 4], crate::Rgba)],
    pub rect: [u32; 4],
    pub clear: bool,
    pub focused_border: bool,
}

impl DrawResources {
    pub(super) fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let shader_stage = crate::startup_stage("shader-and-layout");
        let module_stage = crate::startup_stage("shader-module-create");
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("terminal renderer shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("terminal.wgsl").into()),
        });
        drop(module_stage);
        let layout_stage = crate::startup_stage("glyph-bind-group-layout");
        let glyph_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("terminal glyph atlas layout"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            multisampled: false,
                            view_dimension: wgpu::TextureViewDimension::D2,
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                ],
            });
        drop(layout_stage);
        drop(shader_stage);
        let rect_stage = crate::startup_stage("rectangle-pipeline");
        let rect_pipeline = pipeline(
            device,
            &shader,
            "rect_vertex",
            "rect_fragment",
            format,
            &[],
            rect_layout(),
        );
        drop(rect_stage);
        let glyph_stage = crate::startup_stage("glyph-pipeline");
        let glyph_pipeline = pipeline(
            device,
            &shader,
            "glyph_vertex",
            "glyph_fragment",
            format,
            &[&glyph_bind_group_layout],
            glyph_vertex_layout(),
        );
        drop(glyph_stage);
        let atlas_stage = crate::startup_stage("glyph-atlas");
        let glyph_atlas = GlyphAtlas::new(device, &glyph_bind_group_layout);
        drop(atlas_stage);
        Self {
            composition_pipeline: None,
            composition: None,
            background_pipeline: None,
            format,
            rect_pipeline,
            glyph_pipeline,
            glyph_bind_group_layout,
            glyph_atlas,
            rectangles: Vec::new(),
            glyphs: Vec::new(),
            graphics: Vec::new(),
            graphics_cache: HashMap::new(),
            graphics_cache_bytes: 0,
            graphics_clock: 0,
            rectangle_buffer: None,
            glyph_buffer: None,
            graphics_buffer: None,
            overlay_buffer: None,
        }
    }

    /// Allocate only for translucent frames, retaining the opaque rendering path.
    fn build_composition(&self, device: &wgpu::Device, effect: &str) -> CompositionPipeline {
        let source = include_str!("composition.wgsl").replace("// EFFECT", effect);
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("terminal composition layout"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("terminal composition shader"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("terminal composition pipeline layout"),
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("terminal stored premultiplication"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vertex"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(if self.format.is_srgb() {
                    "srgb_fragment"
                } else {
                    "linear_fragment"
                }),
                targets: &[Some(wgpu::ColorTargetState {
                    format: self.format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview: None,
            cache: None,
        });
        CompositionPipeline { layout, pipeline }
    }

    /// Validate the complete pipeline before replacing the last usable effect.
    pub(super) fn set_effect(
        &mut self,
        device: &wgpu::Device,
        effect: Option<&str>,
    ) -> Result<(), String> {
        let next = if let Some(source) = effect {
            device.push_error_scope(wgpu::ErrorFilter::Validation);
            let pipeline = self.build_composition(device, source);
            if let Some(error) = pollster::block_on(device.pop_error_scope()) {
                return Err(error.to_string());
            }
            Some(pipeline)
        } else {
            None
        };
        self.composition_pipeline = next;
        self.composition = None;
        Ok(())
    }

    pub(super) fn composition_target(
        &mut self,
        device: &wgpu::Device,
        size: crate::SurfaceSize,
    ) -> wgpu::TextureView {
        if self.composition_pipeline.is_none() {
            self.composition_pipeline = Some(self.build_composition(device,
                "fn effect(rgb: vec3<f32>, pixel: vec2<f32>, size: vec2<f32>) -> vec3<f32> { return rgb; }"));
        }
        if self
            .composition
            .as_ref()
            .is_none_or(|current| current.size != size)
        {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("terminal linear composition target"),
                size: wgpu::Extent3d {
                    width: size.width(),
                    height: size.height(),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: self.format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("terminal composition input"),
                layout: &self.composition_pipeline.as_ref().unwrap().layout,
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                }],
            });
            self.composition = Some(CompositionResources {
                size,
                view,
                bind_group,
            });
        }
        self.composition.as_ref().unwrap().view.clone()
    }

    pub(super) fn compose(
        &self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        target: &wgpu::TextureView,
    ) {
        let composition = self.composition.as_ref().unwrap();
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("terminal native alpha composition"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_pipeline(&self.composition_pipeline.as_ref().unwrap().pipeline);
            pass.set_bind_group(0, &composition.bind_group, &[]);
            pass.draw(0..3, 0..1);
        }
        queue.submit(Some(encoder.finish()));
    }

    pub(super) fn prepare_graphics_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        images: &[Arc<terminal_core::GraphicsImage>],
    ) {
        self.graphics_clock = self.graphics_clock.wrapping_add(1);
        let visible = images
            .iter()
            .filter(|image| valid_graphics_image(image))
            .map(|image| Arc::as_ptr(image) as usize)
            .collect::<Vec<_>>();
        for image in images.iter().filter(|image| valid_graphics_image(image)) {
            self.ensure_graphics_texture(device, queue, Arc::clone(image));
        }
        self.trim_graphics_cache(&visible);
    }

    fn ensure_graphics_texture(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        image: Arc<terminal_core::GraphicsImage>,
    ) {
        let max_dimension = device.limits().max_texture_dimension_2d;
        if image.width > max_dimension || image.height > max_dimension {
            return;
        }
        let key = Arc::as_ptr(&image) as usize;
        if let Some(cached) = self.graphics_cache.get_mut(&key) {
            cached.last_used = self.graphics_clock;
            return;
        }
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Kitty graphics image"),
            size: wgpu::Extent3d {
                width: image.width,
                height: image.height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &image.rgba,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(image.width * 4),
                rows_per_image: Some(image.height),
            },
            wgpu::Extent3d {
                width: image.width,
                height: image.height,
                depth_or_array_layers: 1,
            },
        );
        let view = texture.create_view(&Default::default());
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Kitty graphics image binding"),
            layout: &self.glyph_bind_group_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&self.glyph_atlas.sampler),
                },
            ],
        });
        let bytes = image.rgba.len();
        self.graphics_cache_bytes = self.graphics_cache_bytes.saturating_add(bytes);
        self.graphics_cache.insert(
            key,
            CachedGraphics {
                _image: image,
                _texture: texture,
                bind_group,
                bytes,
                last_used: self.graphics_clock,
            },
        );
    }

    fn trim_graphics_cache(&mut self, visible: &[usize]) {
        let mut candidates = self
            .graphics_cache
            .iter()
            .filter(|(key, _)| !visible.contains(key))
            .map(|(key, image)| (*key, image.last_used))
            .collect::<Vec<_>>();
        candidates.sort_unstable_by_key(|(_, last_used)| *last_used);
        for (key, _) in candidates {
            if let Some(image) = self.graphics_cache.remove(&key) {
                self.graphics_cache_bytes = self.graphics_cache_bytes.saturating_sub(image.bytes);
            }
        }

        if self.graphics_cache_bytes > GRAPHICS_CACHE_LIMIT {
            let mut candidates = self
                .graphics_cache
                .iter()
                .filter(|(key, _)| !visible.contains(key))
                .map(|(key, image)| (*key, image.last_used))
                .collect::<Vec<_>>();
            candidates.sort_unstable_by_key(|(_, last_used)| *last_used);
            for (key, _) in candidates {
                if self.graphics_cache_bytes <= GRAPHICS_CACHE_LIMIT {
                    break;
                }
                if let Some(image) = self.graphics_cache.remove(&key) {
                    self.graphics_cache_bytes =
                        self.graphics_cache_bytes.saturating_sub(image.bytes);
                }
            }
        }
    }

    #[cfg(test)]
    pub(super) fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: FrameContext<'_>,
        data: &TerminalRenderData,
        font_system: &mut FontSystem,
    ) -> RenderWork {
        let pane = [
            0,
            0,
            frame.surface_size.width(),
            frame.surface_size.height(),
        ];
        self.draw_pane(
            device,
            queue,
            frame,
            data,
            font_system,
            PaneDraw {
                text_offset: [0.0; 2],
                rectangles: &[],
                rect: pane,
                clear: true,
                focused_border: false,
            },
        )
    }

    pub(super) fn draw_pane(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: FrameContext<'_>,
        data: &TerminalRenderData,
        font_system: &mut FontSystem,
        pane_draw: PaneDraw<'_>,
    ) -> RenderWork {
        let pane = pane_draw.rect;
        let transparent = data.surface_background.0[3] < 1.0;
        if transparent && self.background_pipeline.is_none() {
            let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("terminal background replacement shader"),
                source: wgpu::ShaderSource::Wgsl(include_str!("terminal.wgsl").into()),
            });
            self.background_pipeline = Some(pipeline(
                device,
                &shader,
                "rect_vertex",
                "background_fragment",
                self.format,
                &[],
                rect_layout(),
            ));
        }
        let generation_stage = crate::startup_stage("instance-generation");
        let generation_start = Instant::now();
        let mut shape_calls = 0;
        let mut shape_misses = 0;
        let mut raster_calls = 0;
        let mut atlas_lookups = 0;
        let mut background_count = 0;
        let cell_width = frame.cell_metrics.width() as f32;
        let cell_height = frame.cell_metrics.height() as f32;
        let content_y = pane[1] as f32 + (data.scroll_shift * cell_height).round();
        self.rectangles.clear();
        self.glyphs.clear();
        self.rectangles
            .reserve(data.cells.len().saturating_sub(self.rectangles.capacity()));
        let mut previous_geometry: Option<GlyphGeometrySample> = None;
        let mut geometry_pair_logged = false;
        if transparent {
            for cell in &data.cells {
                if cell.background != data.surface_background {
                    self.rectangles.push(RectInstance::solid(
                        to_clip_rect(
                            pane[0] as f32 + cell.column as f32 * cell_width,
                            content_y + cell.row as f32 * cell_height,
                            cell.width as f32 * cell_width,
                            cell_height,
                            frame.surface_size,
                        ),
                        cell.background.0,
                    ));
                    background_count += 1;
                }
            }
        }
        let replacement_count = background_count;
        for cell in &data.cells {
            let x = pane[0] as f32 + pane_draw.text_offset[0] + cell.column as f32 * cell_width;
            let y = content_y + pane_draw.text_offset[1] + cell.row as f32 * cell_height;
            let width = cell.width as f32 * cell_width;
            if !transparent && cell.background != data.surface_background {
                self.rectangles.push(RectInstance::solid(
                    to_clip_rect(x, y, width, cell_height, frame.surface_size),
                    cell.background.0,
                ));
                background_count += 1;
            }
            if cell.concealed {
                continue;
            }
            if cell.strikethrough {
                self.rectangles.push(RectInstance::solid(
                    to_clip_rect(
                        x,
                        y + (frame.cell_metrics.baseline() as f32 * 0.6).round(),
                        width,
                        1.0,
                        frame.surface_size,
                    ),
                    cell.foreground.0,
                ));
            }
            match cell.underline {
                terminal_core::UnderlineStyle::Disabled => {}
                terminal_core::UnderlineStyle::Enabled => {
                    self.rectangles.push(RectInstance::solid(
                        to_clip_rect(x, y + cell_height - 1.0, width, 1.0, frame.surface_size),
                        cell.underline_color.0,
                    ));
                }
                terminal_core::UnderlineStyle::Double => {
                    let bottom_y = y + cell_height - 1.0;
                    let top_y = (y + cell_height - 3.0).max(y);
                    self.rectangles.push(RectInstance::solid(
                        to_clip_rect(x, bottom_y, width, 1.0, frame.surface_size),
                        cell.underline_color.0,
                    ));
                    self.rectangles.push(RectInstance::solid(
                        to_clip_rect(x, top_y, width, 1.0, frame.surface_size),
                        cell.underline_color.0,
                    ));
                }
                terminal_core::UnderlineStyle::Curly => {
                    let curl_height = (cell_height * 0.22).clamp(3.0, 6.0).min(cell_height);
                    let curl_y = y + cell_height - curl_height;
                    for col_offset in 0..cell.width {
                        self.rectangles.push(RectInstance {
                            rect: to_clip_rect(
                                x + col_offset as f32 * cell_width,
                                curl_y,
                                cell_width,
                                curl_height,
                                frame.surface_size,
                            ),
                            color: cell.underline_color.0,
                            style: RECT_STYLE_CURLY,
                        });
                    }
                }
                terminal_core::UnderlineStyle::Dotted => {
                    for col_offset in 0..cell.width {
                        self.rectangles.push(RectInstance {
                            rect: to_clip_rect(
                                x + col_offset as f32 * cell_width,
                                y + cell_height - 1.0,
                                cell_width,
                                1.0,
                                frame.surface_size,
                            ),
                            color: cell.underline_color.0,
                            style: RECT_STYLE_DOTTED,
                        });
                    }
                }
                terminal_core::UnderlineStyle::Dashed => {
                    for col_offset in 0..cell.width {
                        self.rectangles.push(RectInstance {
                            rect: to_clip_rect(
                                x + col_offset as f32 * cell_width,
                                y + cell_height - 1.0,
                                cell_width,
                                1.0,
                                frame.surface_size,
                            ),
                            color: cell.underline_color.0,
                            style: RECT_STYLE_DASHED,
                        });
                    }
                }
            }
        }
        for (rect, color) in pane_draw.rectangles {
            self.rectangles.push(RectInstance::solid(
                to_clip_rect(
                    pane[0] as f32 + rect[0],
                    pane[1] as f32 + rect[1],
                    rect[2],
                    rect[3],
                    frame.surface_size,
                ),
                color.0,
            ));
        }
        let mut overlays = Vec::with_capacity(3);
        if let Some(cursor) = data.cursor {
            let (x, y, width, height) = match cursor.shape {
                terminal_core::CursorShape::Block => (0.0, 0.0, cell_width, cell_height),
                terminal_core::CursorShape::Beam => {
                    (0.0, 0.0, (cell_width * 0.08).max(1.0), cell_height)
                }
                terminal_core::CursorShape::Underline => (
                    0.0,
                    cell_height * 0.9,
                    cell_width,
                    (cell_height * 0.1).max(1.0),
                ),
            };
            overlays.push(RectInstance::solid(
                to_clip_rect(
                    pane[0] as f32 + (cursor.column as f32 + data.cursor_shift[0]) * cell_width + x,
                    pane[1] as f32 + (cursor.row as f32 + data.cursor_shift[1]) * cell_height + y,
                    width,
                    height,
                    frame.surface_size,
                ),
                data.cursor_color.0,
            ));
        }
        if let Some(scrollbar) = data.scrollbar
            && let Some(geometry) = scrollbar_geometry(
                scrollbar,
                crate::SurfaceSize::new(pane[2], pane[3]).unwrap(),
                cell_height,
            )
        {
            overlays.push(RectInstance::solid(
                to_clip_rect(
                    pane[0] as f32 + geometry.track[0],
                    pane[1] as f32 + geometry.track[1],
                    geometry.track[2],
                    geometry.track[3],
                    frame.surface_size,
                ),
                if data.scrollbar_hover.is_some() {
                    frame.ui.scrollbar_track_hover.0
                } else {
                    frame.ui.scrollbar_track.0
                },
            ));
            overlays.push(RectInstance::solid(
                to_clip_rect(
                    pane[0] as f32 + geometry.thumb[0],
                    pane[1] as f32 + geometry.thumb[1],
                    geometry.thumb[2],
                    geometry.thumb[3],
                    frame.surface_size,
                ),
                if data.scrollbar_hover == Some(ScrollbarHit::Thumb) {
                    frame.ui.scrollbar_thumb_hover.0
                } else {
                    frame.ui.scrollbar_thumb.0
                },
            ));
            for marker in data
                .search_markers
                .iter()
                .filter(|marker| !marker.active)
                .chain(data.search_markers.iter().filter(|marker| marker.active))
            {
                let y = geometry.marker_y(marker.row, scrollbar.visible_rows);
                overlays.push(RectInstance::solid(
                    to_clip_rect(
                        pane[0] as f32 + geometry.track[0],
                        pane[1] as f32 + y - 1.0,
                        geometry.track[2],
                        2.0,
                        frame.surface_size,
                    ),
                    if marker.active {
                        frame.ui.search_active_marker.0
                    } else {
                        frame.ui.search_marker.0
                    },
                ));
            }
        }
        if (pane_draw.focused_border || data.copy_mode_border) && pane[2] > 1 && pane[3] > 1 {
            let (color, thickness) = if data.copy_mode_border {
                let mut color = frame.ui.accent.0;
                color[3] *= 0.8;
                (color, 3_u32.min(pane[2]).min(pane[3]))
            } else {
                (frame.ui.focus_border.0, 2)
            };
            for rect in [
                [
                    pane[0] as f32,
                    pane[1] as f32,
                    pane[2] as f32,
                    thickness as f32,
                ],
                [
                    pane[0] as f32,
                    (pane[1] + pane[3] - thickness) as f32,
                    pane[2] as f32,
                    thickness as f32,
                ],
                [
                    pane[0] as f32,
                    pane[1] as f32,
                    thickness as f32,
                    pane[3] as f32,
                ],
                [
                    (pane[0] + pane[2] - thickness) as f32,
                    pane[1] as f32,
                    thickness as f32,
                    pane[3] as f32,
                ],
            ] {
                let instance =
                    RectInstance::solid(to_clip_rect_from_pixels(rect, frame.surface_size), color);
                if data.copy_mode_border {
                    self.rectangles.push(instance);
                } else {
                    overlays.push(instance);
                }
            }
        }
        // Projection/theme channels are encoded sRGB. sRGB attachments encode
        // shader output on write and blend in linear light, including the
        // translucent intermediate target. Leave non-sRGB targets unchanged.
        if self.format.is_srgb() {
            for instance in &mut self.rectangles {
                instance.color = crate::Rgba(instance.color).linearized().0;
            }
            for instance in &mut overlays {
                instance.color = crate::Rgba(instance.color).linearized().0;
            }
        }
        let clear_color = if self.format.is_srgb() {
            data.surface_background.linearized().0
        } else {
            data.surface_background.0
        };
        let rectangle_count = self.rectangles.len();
        self.graphics.clear();
        let mut graphics_keys = Vec::with_capacity(data.graphics.len());
        for placement in &data.graphics {
            let image = &placement.image;
            if !valid_graphics_image(image) {
                continue;
            }
            let (width, height) = match (placement.columns, placement.rows) {
                (0, 0) => (image.width as f32, image.height as f32),
                (columns, 0) => {
                    let width = columns as f32 * cell_width;
                    (width, width * image.height as f32 / image.width as f32)
                }
                (0, rows) => {
                    let height = rows as f32 * cell_height;
                    (height * image.width as f32 / image.height as f32, height)
                }
                (columns, rows) => (columns as f32 * cell_width, rows as f32 * cell_height),
            };
            let x = pane[0] as f32
                + placement.column as f32 * cell_width
                + placement.pixel_offset_x as f32;
            let y =
                content_y + placement.row as f32 * cell_height + placement.pixel_offset_y as f32;
            if x >= (pane[0] + pane[2]) as f32
                || y >= (pane[1] + pane[3]) as f32
                || x + width <= pane[0] as f32
                || y + height <= pane[1] as f32
            {
                continue;
            }
            let key = Arc::as_ptr(image) as usize;
            self.ensure_graphics_texture(device, queue, Arc::clone(image));
            graphics_keys.push(key);
            self.graphics.push(GlyphInstance {
                rect: to_clip_rect(x, y, width, height, frame.surface_size),
                uv: [0.0, 0.0, 1.0, 1.0],
                color: [1.0; 4],
                content: if self.format.is_srgb() { 2 } else { 1 },
            });
        }
        let graphics_draws = self.graphics.clone();
        let mut first_batch = true;
        let mut work = BatchWork::default();
        let mut glyph_count = 0;
        self.glyph_atlas.begin_batch();
        for cell in &data.cells {
            if cell.concealed {
                continue;
            }
            let x = pane[0] as f32 + pane_draw.text_offset[0] + cell.column as f32 * cell_width;
            let y = content_y + pane_draw.text_offset[1] + cell.row as f32 * cell_height;
            let width = cell.width as f32 * cell_width;
            if (cell.character == ' ' && cell.text.as_str().len() == 1) || cell.character == '\0' {
                continue;
            }
            let pixels_per_em = frame.cell_metrics.pixels_per_em();
            shape_calls += 1;
            let Ok((shaped, cache_hit)) = font_system.shape_text_cached_with_style(
                cell.text.as_str(),
                pixels_per_em,
                cell.bold,
                cell.italic,
            ) else {
                continue;
            };
            shape_misses += usize::from(!cache_hit);
            let advance: f32 = shaped.glyphs().iter().map(|glyph| glyph.advance()).sum();
            let mut pen = 0.0;
            for shaped_glyph in shaped.glyphs() {
                // Programming fonts can substitute several contextual glyphs
                // for an operator. Anchor each ASCII cluster to its grid column.
                let glyph_pen = if cell.width > 1 && cell.text.as_str().is_ascii() {
                    shaped_glyph.cluster_range().start as f32 * cell_width
                } else {
                    pen
                };
                pen += shaped_glyph.advance();
                let key = GpuGlyphKey {
                    face: shaped_glyph.face_cache_identity(),
                    glyph_id: shaped_glyph.glyph_id(),
                    pixels_per_em: pixels_per_em.to_bits(),
                    bold: cell.bold,
                    italic: cell.italic,
                };
                atlas_lookups += 1;
                let entry = if let Some(entry) = self.glyph_atlas.get(&key) {
                    Some(entry)
                } else {
                    raster_calls += 1;
                    font_system
                        .rasterize_glyph_with_style(
                            shaped_glyph,
                            pixels_per_em,
                            cell.bold,
                            cell.italic,
                        )
                        .ok()
                        .and_then(|bitmap| {
                            tile_span(bitmap.width(), bitmap.height())?;
                            if let Some(entry) =
                                self.glyph_atlas.get_or_insert(queue, key.clone(), &bitmap)
                            {
                                return Some(entry);
                            }
                            // All fitting regions contain glyphs pinned by this
                            // draw. Submit before reusing their atlas pixels.
                            work.add(self.submit_batch(
                                device,
                                queue,
                                &frame,
                                pane,
                                (first_batch && pane_draw.clear).then_some(clear_color),
                                if first_batch { rectangle_count } else { 0 },
                                if first_batch { replacement_count } else { 0 },
                                if first_batch { &graphics_draws } else { &[] },
                                &graphics_keys,
                                &[],
                            ));
                            glyph_count += self.glyphs.len();
                            self.glyphs.clear();
                            self.glyph_atlas.begin_batch();
                            first_batch = false;
                            self.glyph_atlas.get_or_insert(queue, key, &bitmap)
                        })
                };
                let Some(entry) = entry else {
                    continue;
                };
                let slot_x = (entry.slot as u32 % ATLAS_COLUMNS) * ATLAS_SLOT_SIZE;
                let slot_y = (entry.slot as u32 / ATLAS_COLUMNS) * ATLAS_SLOT_SIZE;
                let [mut glyph_x, mut glyph_y] = glyph_origin(
                    x + glyph_pen,
                    y,
                    frame.cell_metrics.baseline() as f32,
                    entry.bearing_x,
                    entry.bearing_y,
                    shaped_glyph.offset_x(),
                    shaped_glyph.offset_y(),
                );
                // Color fonts can have bitmap-strike metrics much larger than
                // the primary face. Fit ink to the terminal-owned cell span.
                let color_span = if advance > 0.0 {
                    width * shaped_glyph.advance() / advance
                } else {
                    width
                };
                let scale = if entry.is_color {
                    (color_span / entry.width as f32)
                        .min(cell_height / entry.height as f32)
                        .min(1.0)
                } else {
                    1.0
                };
                if entry.is_color {
                    let color_pen = if advance > 0.0 {
                        width * glyph_pen / advance
                    } else {
                        0.0
                    };
                    glyph_x = x + color_pen + (color_span - entry.width as f32 * scale) * 0.5;
                    glyph_y = y + (cell_height - entry.height as f32 * scale) * 0.5;
                }
                let Some((clipped_x, clipped_y, clipped_width, clipped_height)) = clip_rect_to_cell(
                    [
                        glyph_x,
                        glyph_y,
                        entry.width as f32 * scale,
                        entry.height as f32 * scale,
                    ],
                    [x, y, width, cell_height],
                ) else {
                    continue;
                };
                self.glyphs.push(GlyphInstance {
                    rect: to_clip_rect(
                        clipped_x,
                        clipped_y,
                        clipped_width,
                        clipped_height,
                        frame.surface_size,
                    ),
                    uv: [
                        (slot_x as f32 + (clipped_x - glyph_x) / scale) / ATLAS_WIDTH as f32,
                        (slot_y as f32 + (clipped_y - glyph_y) / scale) / ATLAS_HEIGHT as f32,
                        (slot_x as f32 + (clipped_x - glyph_x + clipped_width) / scale)
                            / ATLAS_WIDTH as f32,
                        (slot_y as f32 + (clipped_y - glyph_y + clipped_height) / scale)
                            / ATLAS_HEIGHT as f32,
                    ],
                    color: if self.format.is_srgb() {
                        cell.foreground.linearized().0
                    } else {
                        cell.foreground.0
                    },
                    content: if entry.is_color {
                        1 + u32::from(self.format.is_srgb())
                    } else {
                        0
                    },
                });
                if diagnostics_enabled() && !geometry_pair_logged {
                    let sample = GlyphGeometrySample {
                        row: cell.row as u32,
                        cell_y: y,
                        cell_height,
                        ascent: frame.cell_metrics.ascent(),
                        descent: frame.cell_metrics.descent(),
                        baseline: frame.cell_metrics.baseline() as f32,
                        placement_top: entry.bearing_y,
                        bitmap_height: entry.height,
                        quad_y_start: clipped_y,
                        quad_y_end: clipped_y + clipped_height,
                    };
                    if let Some(previous) = previous_geometry
                        && sample.row == previous.row + 1
                    {
                        emit_glyph_geometry_sample(previous);
                        emit_glyph_geometry_sample(sample);
                        geometry_pair_logged = true;
                    } else if previous_geometry.is_none_or(|previous| previous.row != sample.row) {
                        previous_geometry = Some(sample);
                    }
                }
            }
        }
        let instance_generation = generation_start
            .elapsed()
            .saturating_sub(work.buffer_upload + work.submission);
        drop(generation_stage);
        work.add(self.submit_batch(
            device,
            queue,
            &frame,
            pane,
            (first_batch && pane_draw.clear).then_some(clear_color),
            if first_batch { rectangle_count } else { 0 },
            if first_batch { replacement_count } else { 0 },
            if first_batch { &graphics_draws } else { &[] },
            &graphics_keys,
            &overlays,
        ));
        glyph_count += self.glyphs.len();
        RenderWork {
            instances: RenderInstanceCounts {
                backgrounds: background_count,
                glyphs: glyph_count,
                decorations: rectangle_count - background_count,
                cursor: usize::from(data.cursor.is_some()),
                scrollbar: usize::from(data.scrollbar.is_some()) * 2,
            },
            buffer_allocations: work.buffer_allocations,
            buffer_writes: work.buffer_writes,
            queue_submissions: work.queue_submissions,
            buffer_bytes: work.buffer_bytes,
            shape_calls,
            shape_misses,
            raster_calls,
            atlas_lookups,
            instance_generation,
            buffer_upload: work.buffer_upload,
            submission: work.submission,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn submit_batch(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        frame: &FrameContext<'_>,
        pane: [u32; 4],
        clear_color: Option<[f32; 4]>,
        rectangle_count: usize,
        replacement_count: usize,
        graphics: &[GlyphInstance],
        graphics_keys: &[usize],
        overlays: &[RectInstance],
    ) -> BatchWork {
        let glyph_count = self.glyphs.len();
        let buffer_stage = crate::startup_stage("buffer-create-upload");
        let upload_start = Instant::now();
        let rectangle_upload = InstanceBuffer::upload(
            &mut self.rectangle_buffer,
            device,
            queue,
            "terminal rectangle instances",
            &self.rectangles[..rectangle_count],
        );
        let glyph_upload = InstanceBuffer::upload(
            &mut self.glyph_buffer,
            device,
            queue,
            "terminal glyph instances",
            &self.glyphs,
        );
        let graphics_upload = if graphics.is_empty() {
            UploadWork::default()
        } else {
            InstanceBuffer::upload(
                &mut self.graphics_buffer,
                device,
                queue,
                "terminal graphics instances",
                graphics,
            )
        };
        let overlay_upload = if overlays.is_empty() {
            UploadWork::default()
        } else {
            InstanceBuffer::upload(
                &mut self.overlay_buffer,
                device,
                queue,
                "terminal overlay instances",
                overlays,
            )
        };
        let buffer_upload = upload_start.elapsed();
        drop(buffer_stage);
        let encoding_stage = crate::startup_stage("render-encoding");
        let submission_start = Instant::now();
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("terminal frame encoder"),
        });
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("terminal render pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: frame.target,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if let Some(clear_color) = clear_color {
                            wgpu::LoadOp::Clear(wgpu::Color {
                                r: (clear_color[0] * clear_color[3]) as f64,
                                g: (clear_color[1] * clear_color[3]) as f64,
                                b: (clear_color[2] * clear_color[3]) as f64,
                                a: clear_color[3] as f64,
                            })
                        } else {
                            wgpu::LoadOp::Load
                        },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
            });
            pass.set_scissor_rect(pane[0], pane[1], pane[2], pane[3]);
            if rectangle_count != 0 {
                pass.set_pipeline(&self.rect_pipeline);
                pass.set_vertex_buffer(
                    0,
                    self.rectangle_buffer
                        .as_ref()
                        .expect("rectangle instances have a buffer")
                        .buffer
                        .slice(..),
                );
                if replacement_count != 0 {
                    pass.set_pipeline(self.background_pipeline.as_ref().unwrap());
                    pass.draw(0..6, 0..replacement_count as u32);
                    pass.set_pipeline(&self.rect_pipeline);
                }
                pass.draw(0..6, replacement_count as u32..rectangle_count as u32);
            }
            if !graphics.is_empty() {
                pass.set_pipeline(&self.glyph_pipeline);
                pass.set_vertex_buffer(0, self.graphics_buffer.as_ref().unwrap().buffer.slice(..));
                for (index, key) in graphics_keys.iter().enumerate() {
                    if let Some(image) = self.graphics_cache.get(key) {
                        pass.set_bind_group(0, &image.bind_group, &[]);
                        pass.draw(0..6, index as u32..index as u32 + 1);
                    }
                }
            }
            if glyph_count != 0 {
                pass.set_pipeline(&self.glyph_pipeline);
                pass.set_bind_group(0, &self.glyph_atlas.bind_group, &[]);
                pass.set_vertex_buffer(
                    0,
                    self.glyph_buffer
                        .as_ref()
                        .expect("glyph instances have a buffer")
                        .buffer
                        .slice(..),
                );
                pass.draw(0..6, 0..glyph_count as u32);
            }
            if !overlays.is_empty() {
                pass.set_pipeline(&self.rect_pipeline);
                pass.set_vertex_buffer(
                    0,
                    self.overlay_buffer
                        .as_ref()
                        .expect("overlay instances have a buffer")
                        .buffer
                        .slice(..),
                );
                pass.draw(0..6, 0..overlays.len() as u32);
            }
        }
        let commands = encoder.finish();
        drop(encoding_stage);
        let submit_stage = crate::startup_stage("queue-submit");
        queue.submit(Some(commands));
        drop(submit_stage);
        let submission = submission_start.elapsed();
        BatchWork {
            buffer_allocations: usize::from(rectangle_upload.allocated)
                + usize::from(glyph_upload.allocated)
                + usize::from(graphics_upload.allocated)
                + usize::from(overlay_upload.allocated),
            buffer_writes: rectangle_upload.writes
                + glyph_upload.writes
                + graphics_upload.writes
                + overlay_upload.writes,
            queue_submissions: 1,
            buffer_bytes: rectangle_upload.bytes
                + glyph_upload.bytes
                + graphics_upload.bytes
                + overlay_upload.bytes,
            buffer_upload,
            submission,
        }
    }
}

fn emit_glyph_geometry_sample(sample: GlyphGeometrySample) {
    emit_diagnostic(format_args!(
        "renderer event=glyph-geometry row={} cell_y={} cell_height={} ascent={} descent={} baseline={} placement_top={} bitmap_height={} quad_y_start={} quad_y_end={}",
        sample.row,
        sample.cell_y,
        sample.cell_height,
        sample.ascent,
        sample.descent,
        sample.baseline,
        sample.placement_top,
        sample.bitmap_height,
        sample.quad_y_start,
        sample.quad_y_end,
    ));
}

fn valid_graphics_image(image: &terminal_core::GraphicsImage) -> bool {
    image.width != 0
        && image.height != 0
        && (image.width as usize)
            .checked_mul(image.height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            == Some(image.rgba.len())
}

fn instance_buffer_capacity(required: usize) -> usize {
    required
        .max(1)
        .checked_next_power_of_two()
        .unwrap_or(required)
}

fn instance_buffer_requires_allocation(current_capacity: Option<usize>, required: usize) -> bool {
    required != 0 && current_capacity.is_none_or(|capacity| capacity < required)
}

fn rect_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRIBUTES: [wgpu::VertexAttribute; 3] =
        wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Uint32];
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<RectInstance>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &ATTRIBUTES,
    }
}

fn glyph_vertex_layout() -> wgpu::VertexBufferLayout<'static> {
    const ATTRIBUTES: [wgpu::VertexAttribute; 4] =
        wgpu::vertex_attr_array![0 => Float32x4, 1 => Float32x4, 2 => Float32x4, 3 => Uint32];
    wgpu::VertexBufferLayout {
        array_stride: std::mem::size_of::<GlyphInstance>() as u64,
        step_mode: wgpu::VertexStepMode::Instance,
        attributes: &ATTRIBUTES,
    }
}

fn pipeline(
    device: &wgpu::Device,
    shader: &wgpu::ShaderModule,
    vertex: &str,
    fragment: &str,
    format: wgpu::TextureFormat,
    layouts: &[&wgpu::BindGroupLayout],
    vertex_layout: wgpu::VertexBufferLayout<'static>,
) -> wgpu::RenderPipeline {
    let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("terminal pipeline layout"),
        bind_group_layouts: layouts,
        push_constant_ranges: &[],
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("terminal pipeline"),
        layout: Some(&layout),
        vertex: wgpu::VertexState {
            module: shader,
            entry_point: Some(vertex),
            buffers: &[vertex_layout],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module: shader,
            entry_point: Some(fragment),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: (fragment != "background_fragment")
                    .then_some(wgpu::BlendState::ALPHA_BLENDING),
                write_mask: wgpu::ColorWrites::ALL,
            })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            ..Default::default()
        },
        depth_stencil: None,
        multisample: Default::default(),
        multiview: None,
        cache: None,
    })
}

fn to_clip_rect(x: f32, y: f32, width: f32, height: f32, surface: crate::SurfaceSize) -> [f32; 4] {
    let scale_x = 2.0 / surface.width() as f32;
    let scale_y = 2.0 / surface.height() as f32;
    [
        x * scale_x - 1.0,
        1.0 - y * scale_y,
        width * scale_x,
        height * scale_y,
    ]
}

fn scrollbar_geometry(
    data: ScrollbarRenderData,
    surface: crate::SurfaceSize,
    cell_height: f32,
) -> Option<ScrollbarGeometry> {
    ScrollbarGeometry::new(data, surface, cell_height)
}

fn to_clip_rect_from_pixels(rect: [f32; 4], surface: crate::SurfaceSize) -> [f32; 4] {
    to_clip_rect(rect[0], rect[1], rect[2], rect[3], surface)
}

fn glyph_origin(
    cell_x: f32,
    cell_y: f32,
    baseline: f32,
    placement_left: i32,
    placement_top: i32,
    offset_x: f32,
    offset_y: f32,
) -> [f32; 2] {
    [
        cell_x + placement_left as f32 + offset_x,
        cell_y + baseline - placement_top as f32 - offset_y,
    ]
}

fn clip_rect_to_cell(rect: [f32; 4], cell: [f32; 4]) -> Option<(f32, f32, f32, f32)> {
    let [x, y, width, height] = rect;
    let [cell_x, cell_y, cell_width, cell_height] = cell;
    let left = x.max(cell_x);
    let top = y.max(cell_y);
    let right = (x + width).min(cell_x + cell_width);
    let bottom = (y + height).min(cell_y + cell_height);
    (left < right && top < bottom).then_some((left, top, right - left, bottom - top))
}

// Older Linux Vulkan loaders race across independent instances; see docs/GPU_CONCURRENT_VALIDATION.md.
#[cfg(all(test, target_os = "linux"))]
fn native_gpu_test_guard() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    // Each test owns its GPU state, so a failed assertion must not block later tests.
    LOCK.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::{
        ATLAS_CAPACITY, ATLAS_COLUMNS, DrawResources, FrameContext, GpuGlyphKey, PaneDraw,
        changed_instance_ranges, clip_rect_to_cell, find_atlas_region, glyph_origin,
        instance_buffer_capacity, instance_buffer_requires_allocation, scrollbar_geometry,
        tile_span, to_clip_rect,
    };
    use crate::{FontRequest, FontSystem, ScrollbarRenderData, SurfaceSize, TerminalRenderData};
    use terminal_core::{CellColor, TerminalDimensions, TerminalState, UnderlineStyle};

    #[test]
    fn glyph_tile_spans_cover_large_bitmaps_and_reject_invalid_sizes() {
        assert_eq!(tile_span(1, 1), Some((1, 1)));
        assert_eq!(tile_span(64, 64), Some((1, 1)));
        assert_eq!(tile_span(65, 64), Some((2, 1)));
        assert_eq!(tile_span(64, 65), Some((1, 2)));
        assert_eq!(tile_span(128, 129), Some((2, 3)));
        assert_eq!(tile_span(1024, 1024), Some((16, 16)));
        assert_eq!(tile_span(0, 64), None);
        assert_eq!(tile_span(64, 0), None);
        assert_eq!(tile_span(1025, 64), None);
        assert_eq!(tile_span(64, 1025), None);
    }

    #[test]
    fn atlas_region_search_prefers_empty_contiguous_regions() {
        let slots = vec![None::<u8>; ATLAS_CAPACITY];
        let pinned = [false; ATLAS_CAPACITY];
        assert_eq!(find_atlas_region(&slots, &pinned, (2, 3)), Some(0));
        assert_eq!(find_atlas_region(&slots, &pinned, (16, 16)), Some(0));
        assert_eq!(find_atlas_region(&slots, &pinned, (17, 1)), None);
        assert_eq!(find_atlas_region(&slots, &pinned, (1, 17)), None);

        let mut only_row_edge_tiles = [true; ATLAS_CAPACITY];
        only_row_edge_tiles[ATLAS_COLUMNS as usize - 2] = false;
        only_row_edge_tiles[ATLAS_COLUMNS as usize - 1] = false;
        only_row_edge_tiles[ATLAS_COLUMNS as usize] = false;
        assert_eq!(
            find_atlas_region(&slots, &only_row_edge_tiles, (2, 1)),
            Some(ATLAS_COLUMNS as usize - 2)
        );
        only_row_edge_tiles[ATLAS_COLUMNS as usize - 2] = true;
        assert_eq!(
            find_atlas_region(&slots, &only_row_edge_tiles, (2, 1)),
            None
        );

        assert_eq!(
            find_atlas_region(&slots, &[true; ATLAS_CAPACITY], (1, 1)),
            None
        );
    }

    #[test]
    fn atlas_region_search_skips_pinned_tiles_and_can_reuse_unpinned_regions() {
        let mut slots = vec![None::<u8>; ATLAS_CAPACITY];
        let mut pinned = [false; ATLAS_CAPACITY];
        pinned[0] = true;
        assert_eq!(find_atlas_region(&slots, &pinned, (2, 1)), Some(1));

        slots.fill(Some(1));
        pinned[0] = false;
        let origin = find_atlas_region(&slots, &pinned, (2, 1));
        assert_eq!(origin, Some(0));
        assert_eq!(origin.unwrap() as u32 % ATLAS_COLUMNS, 0);

        pinned[1] = true;
        assert_ne!(find_atlas_region(&slots, &pinned, (2, 1)), Some(0));
    }

    #[test]
    fn scrollbar_geometry_tracks_history_position_growth_and_resize() {
        let surface = SurfaceSize::new(100, 100).unwrap();
        let mut data = ScrollbarRenderData {
            history_rows: 5,
            visible_rows: 5,
            viewport_offset: 0,
        };
        let bottom = scrollbar_geometry(data, surface, 20.0).unwrap();
        assert_eq!(bottom.track, [92.0, 2.0, 8.0, 96.0]);
        assert_eq!(bottom.thumb, [92.0, 50.0, 8.0, 48.0]);
        data.viewport_offset = 5;
        let top = scrollbar_geometry(data, surface, 20.0).unwrap();
        assert_eq!(top.thumb[1], 2.0);
        data.viewport_offset = 2;
        let middle = scrollbar_geometry(data, surface, 20.0).unwrap();
        assert!(top.thumb[1] < middle.thumb[1] && middle.thumb[1] < bottom.thumb[1]);

        data.history_rows = 15;
        let grown = scrollbar_geometry(data, surface, 20.0).unwrap();
        assert!(grown.thumb[3] < middle.thumb[3]);
        data.visible_rows = 3;
        let resized = scrollbar_geometry(data, SurfaceSize::new(100, 60).unwrap(), 20.0).unwrap();
        assert!(resized.thumb[1] + resized.thumb[3] <= 60.0);
        assert!(resized.thumb[3] >= 18.0);
        data.history_rows = 0;
        assert_eq!(scrollbar_geometry(data, surface, 20.0), None);
    }

    #[test]
    fn clips_cell_rectangles_to_surface_coordinates() {
        assert_eq!(
            to_clip_rect(0.0, 0.0, 50.0, 25.0, SurfaceSize::new(100, 50).unwrap()),
            [-1.0, 1.0, 1.0, 1.0]
        );
    }

    #[test]
    fn glyph_rectangles_are_clipped_to_their_own_cell_bounds() {
        assert_eq!(
            clip_rect_to_cell([8.0, -2.0, 10.0, 20.0], [10.0, 0.0, 8.0, 12.0]),
            Some((10.0, 0.0, 8.0, 12.0))
        );
        assert_eq!(
            clip_rect_to_cell([20.0, 0.0, 3.0, 3.0], [10.0, 0.0, 8.0, 12.0]),
            None
        );
    }

    #[test]
    fn glyph_origin_uses_the_font_baseline_instead_of_the_cell_bottom() {
        assert_eq!(glyph_origin(4.0, 20.0, 15.0, 2, 11, 0.5, 0.0), [6.5, 24.0]);
    }

    #[test]
    fn glyph_origins_keep_terminal_rows_one_cell_height_apart() {
        let first = glyph_origin(0.0, 0.0, 15.0, 0, 11, 0.0, 0.0);
        let second = glyph_origin(0.0, 20.0, 15.0, 0, 11, 0.0, 0.0);
        assert_eq!(second[1] - first[1], 20.0);
    }

    #[test]
    fn adjacent_row_glyph_quads_remain_in_their_respective_cell_bounds() {
        let first = clip_rect_to_cell([0.0, -3.0, 8.0, 24.0], [0.0, 0.0, 8.0, 20.0]).unwrap();
        let second = clip_rect_to_cell([0.0, 17.0, 8.0, 24.0], [0.0, 20.0, 8.0, 20.0]).unwrap();

        assert_eq!(first.1 + first.3, 20.0);
        assert_eq!(second.1, 20.0);
        assert!(first.1 + first.3 <= second.1);
    }

    #[test]
    fn reusable_instance_buffers_grow_geometrically_instead_of_per_frame() {
        assert_eq!(instance_buffer_capacity(1), 1);
        assert_eq!(instance_buffer_capacity(1_920), 2_048);
        assert_eq!(instance_buffer_capacity(2_048), 2_048);
        assert_eq!(instance_buffer_capacity(2_049), 4_096);

        assert!(!instance_buffer_requires_allocation(None, 0));
        assert!(instance_buffer_requires_allocation(None, 1_920));
        assert!(!instance_buffer_requires_allocation(Some(2_048), 1_920));
        assert!(!instance_buffer_requires_allocation(Some(2_048), 2_048));
        assert!(instance_buffer_requires_allocation(Some(2_048), 2_049));
    }

    #[test]
    fn instance_upload_ranges_cover_only_changed_spans_and_new_tail() {
        let previous = [1_u32, 2, 3, 4, 5];
        assert!(changed_instance_ranges(&previous, &previous).is_empty());
        assert_eq!(
            changed_instance_ranges(&previous, &[1, 9, 8, 4, 5]),
            vec![1..3]
        );
        assert_eq!(
            changed_instance_ranges(&previous, &[1, 2, 3, 4, 5, 6]),
            vec![5..6]
        );
        assert!(changed_instance_ranges(&previous, &[1, 2, 3]).is_empty());
    }

    #[test]
    #[ignore = "requires a GPU and a system monospace font"]
    fn native_gpu_large_glyph_atlas_accepts_and_reuses_over_64px_bitmap() {
        #[cfg(target_os = "linux")]
        let _gpu_test = super::native_gpu_test_guard();
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&crate::renderer_device_descriptor()))
                .unwrap();
        let mut resources = DrawResources::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut fonts = FontSystem::load_system(FontRequest::default()).unwrap();
        let shaped = fonts.shape_text("W", 128.0).unwrap();
        let glyph = &shaped.glyphs()[0];
        let bitmap = fonts.rasterize_glyph(glyph, 128.0).unwrap();
        assert!(bitmap.width() > 64 || bitmap.height() > 64);
        let key = GpuGlyphKey {
            face: glyph.face_cache_identity(),
            glyph_id: glyph.glyph_id(),
            pixels_per_em: 128.0f32.to_bits(),
            bold: false,
            italic: false,
        };

        let inserted = resources
            .glyph_atlas
            .get_or_insert(&queue, key.clone(), &bitmap)
            .expect("large bitmap fits in the glyph atlas");
        assert_eq!(
            resources.glyph_atlas.get(&key).map(|entry| entry.slot),
            Some(inserted.slot)
        );
    }

    #[test]
    #[ignore = "requires a GPU, system monospace font, and Noto Color Emoji"]
    fn native_gpu_color_emoji_dpi_and_warm_cache() {
        #[cfg(target_os = "linux")]
        let _gpu_test = super::native_gpu_test_guard();
        const WIDTH: u32 = 256;
        const HEIGHT: u32 = 128;
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        eprintln!("emoji GPU: {:?}", adapter.get_info());
        let (device, queue) =
            pollster::block_on(adapter.request_device(&crate::renderer_device_descriptor()))
                .unwrap();
        for format in [
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        ] {
            for scale in [1.0, 1.25, 2.0] {
                for opacity in [1.0, 0.5] {
                    let emoji = match (scale, opacity) {
                        (1.0, 1.0) => "🚀",
                        (1.0, _) => "👩‍💻",
                        (1.25, 1.0) => "🇺🇸",
                        (1.25, _) => "👍🏽",
                        (2.0, 1.0) => "1️⃣",
                        _ => "👨‍👩‍👧‍👦",
                    };
                    let texture = device.create_texture(&wgpu::TextureDescriptor {
                        label: Some("emoji regression target"),
                        size: wgpu::Extent3d {
                            width: WIDTH,
                            height: HEIGHT,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: wgpu::TextureDimension::D2,
                        format,
                        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                            | wgpu::TextureUsages::COPY_SRC,
                        view_formats: &[],
                    });
                    let view = texture.create_view(&Default::default());
                    let mut resources = DrawResources::new(&device, format);
                    let mut fonts = FontSystem::load_system(FontRequest::default()).unwrap();
                    let metrics = fonts.cell_metrics(scale, 16.0).unwrap();
                    let mut state = TerminalState::new(TerminalDimensions::new(8, 2).unwrap());
                    terminal_core::TerminalParser::new()
                        .advance(&mut state, format!("A{emoji}B").as_bytes())
                        .unwrap();
                    let mut data = TerminalRenderData::from_terminal_with_opacity(
                        &state,
                        &Default::default(),
                        opacity,
                        true,
                    );
                    data.cursor = None;
                    let target = if opacity < 1.0 {
                        resources
                            .composition_target(&device, SurfaceSize::new(WIDTH, HEIGHT).unwrap())
                    } else {
                        view.clone()
                    };
                    let ui = crate::UiRenderTheme::default();
                    let frame = || FrameContext {
                        target: &target,
                        surface_size: SurfaceSize::new(WIDTH, HEIGHT).unwrap(),
                        cell_metrics: metrics,
                        ui: &ui,
                    };
                    let cold = resources.draw(&device, &queue, frame(), &data, &mut fonts);
                    assert_eq!(cold.raster_calls, 3);
                    let color = resources
                        .glyphs
                        .iter()
                        .find(|g| g.content != 0)
                        .expect("visible color emoji quad");
                    let x = (color.rect[0] + 1.0) * WIDTH as f32 * 0.5;
                    let right = x + color.rect[2] * WIDTH as f32 * 0.5;
                    assert!(x >= metrics.width() as f32 - 0.01);
                    assert!(right <= 3.0 * metrics.width() as f32 + 0.01);
                    let start = std::time::Instant::now();
                    for _ in 0..100 {
                        let warm = resources.draw(&device, &queue, frame(), &data, &mut fonts);
                        assert_eq!(warm.raster_calls, 0);
                        assert_eq!(warm.shape_misses, 0);
                        assert_eq!(warm.buffer_allocations, 0);
                        assert_eq!(warm.buffer_writes, 0);
                    }
                    eprintln!(
                        "emoji warm 100 frames: {:?}, {format:?}, scale={scale}, opacity={opacity}",
                        start.elapsed()
                    );
                    if opacity < 1.0 {
                        resources.compose(&device, &queue, &view);
                    }
                    let pixels = read_rgba(&device, &queue, &texture);
                    let mut colored = 0;
                    let mut ink = 0;
                    for y in 0..metrics.height() {
                        for x in metrics.width()..3 * metrics.width() {
                            let p = &pixels[((y * WIDTH + x) * 4) as usize..][..4];
                            if p[0].abs_diff(p[1]) > 30 || p[1].abs_diff(p[2]) > 30 {
                                colored += 1;
                            }
                            ink += usize::from(p[..3].iter().any(|c| *c > 100));
                        }
                    }
                    assert!(ink > 10, "visible emoji ink: {emoji}");
                    // Recent Noto releases intentionally draw family artwork
                    // in grayscale. Its RGBA content and tint invariance are
                    // still checked; chroma applies to the colorful fixtures.
                    assert!(
                        colored > 10 || emoji == "👨‍👩‍👧‍👦",
                        "color pixels={colored}, emoji={emoji}, scale={scale}, format={format:?}"
                    );
                    // Foreground changes must not tint cached intrinsic color.
                    for cell in &mut data.cells {
                        cell.foreground = crate::Rgba([1.0, 0.0, 0.0, 1.0]);
                    }
                    let tinted = resources.draw(&device, &queue, frame(), &data, &mut fonts);
                    assert_eq!(tinted.raster_calls, 0);
                    if opacity < 1.0 {
                        resources.compose(&device, &queue, &view);
                    }
                    let tinted = read_rgba(&device, &queue, &texture);
                    for y in 0..metrics.height() {
                        let start = ((y * WIDTH + metrics.width()) * 4) as usize;
                        let end = start + (metrics.width() * 2 * 4) as usize;
                        assert_eq!(&pixels[start..end], &tinted[start..end]);
                    }
                    // Selection still owns the full two-column cell span.
                    state.begin_selection(0, 1);
                    state.extend_selection(0, 3);
                    assert_eq!(
                        state.selected_text().as_deref(),
                        Some(format!("{emoji}B").as_str())
                    );
                    let mut selected = TerminalRenderData::from_terminal_with_opacity(
                        &state,
                        &Default::default(),
                        opacity,
                        true,
                    );
                    selected.cursor = None;
                    resources.draw(&device, &queue, frame(), &selected, &mut fonts);
                    assert!(resources.glyphs.iter().any(|g| g.content != 0));
                }
            }
        }
    }

    #[test]
    #[ignore = "requires a GPU and a system monospace font"]
    fn native_gpu_atlas_batches_preserve_glyphs_and_panes() {
        #[cfg(target_os = "linux")]
        let _gpu_test = super::native_gpu_test_guard();
        const WIDTH: u32 = 768; // RGBA copy rows are 256-byte aligned.
        const ROW_HEIGHT: u32 = 24;
        const HEIGHT: u32 = ROW_HEIGHT * 8;
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&crate::renderer_device_descriptor()))
                .unwrap();
        let mut fonts = FontSystem::load_system(FontRequest::default()).unwrap();
        let metrics = crate::CellMetrics::from_physical(8, ROW_HEIGHT, 16.0);
        let mut terminal = TerminalState::new(TerminalDimensions::new(94, 4).unwrap());
        for row in 0..4 {
            terminal.set_cursor_position(row, 0).unwrap();
            for character in '!'..='~' {
                terminal.print_character(character).unwrap();
            }
        }
        for format in [
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        ] {
            for opacity in [1.0, 0.5] {
                let theme = crate::RenderTheme::default();
                let mut data = TerminalRenderData::from_terminal_with_opacity(
                    &terminal, &theme, opacity, true,
                );
                for cell in &mut data.cells {
                    // Four styles make 376 atlas keys using portable ASCII.
                    cell.bold = cell.row & 1 != 0;
                    cell.italic = cell.row & 2 != 0;
                    cell.underline = if cell.column % 7 == 0 {
                        UnderlineStyle::Enabled
                    } else {
                        UnderlineStyle::Disabled
                    };
                    cell.strikethrough = cell.column % 11 == 0;
                    if cell.column % 5 == 0 {
                        cell.background = crate::Rgba([0.2, 0.3, 0.4, opacity]);
                    }
                }
                let targets: Vec<_> = (0..2)
                    .map(|_| {
                        device.create_texture(&wgpu::TextureDescriptor {
                            label: Some("atlas batch regression target"),
                            size: wgpu::Extent3d {
                                width: WIDTH,
                                height: HEIGHT,
                                depth_or_array_layers: 1,
                            },
                            mip_level_count: 1,
                            sample_count: 1,
                            dimension: wgpu::TextureDimension::D2,
                            format,
                            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                                | wgpu::TextureUsages::COPY_SRC,
                            view_formats: &[],
                        })
                    })
                    .collect();
                let mut batched = DrawResources::new(&device, format);
                let mut reference = DrawResources::new(&device, format);
                // Repeat with warm resources, then draw a second pane without
                // waiting for the GPU: later writes must preserve prior draws.
                for _ in 0..2 {
                    for pane in 0..2 {
                        let view = targets[0].create_view(&Default::default());
                        let work = batched.draw_pane(
                            &device,
                            &queue,
                            FrameContext {
                                target: &view,
                                surface_size: SurfaceSize::new(WIDTH, HEIGHT).unwrap(),
                                cell_metrics: metrics,
                                ui: &theme.ui,
                            },
                            &data,
                            &mut fonts,
                            super::PaneDraw {
                                rect: [0, pane * 4 * ROW_HEIGHT, WIDTH, 4 * ROW_HEIGHT],
                                clear: pane == 0,
                                focused_border: false,
                                text_offset: [0.0; 2],
                                rectangles: &[],
                            },
                        );
                        assert!(
                            work.queue_submissions >= 2,
                            "fixture must exceed atlas capacity"
                        );
                        assert_eq!(batched.glyph_atlas.entries.len(), super::ATLAS_CAPACITY);
                        assert!(work.instances.glyphs > super::ATLAS_CAPACITY);
                        let mut reference_glyphs = 0;
                        // Each reference draw fits in the atlas. Pixel equality
                        // catches slot reuse, clears, background and cursor order.
                        for row in 0..4 {
                            let mut line = data.clone();
                            line.rows = 1;
                            line.cells.retain(|cell| cell.row == row);
                            for cell in &mut line.cells {
                                cell.row = 0;
                            }
                            line.cursor =
                                data.cursor
                                    .filter(|cursor| cursor.row == row)
                                    .map(|mut cursor| {
                                        cursor.row = 0;
                                        cursor
                                    });
                            let view = targets[1].create_view(&Default::default());
                            let reference_work = reference.draw_pane(
                                &device,
                                &queue,
                                FrameContext {
                                    target: &view,
                                    surface_size: SurfaceSize::new(WIDTH, HEIGHT).unwrap(),
                                    cell_metrics: metrics,
                                    ui: &theme.ui,
                                },
                                &line,
                                &mut fonts,
                                super::PaneDraw {
                                    rect: [
                                        0,
                                        (pane * 4 + row as u32) * ROW_HEIGHT,
                                        WIDTH,
                                        ROW_HEIGHT,
                                    ],
                                    clear: pane == 0 && row == 0,
                                    focused_border: false,
                                    text_offset: [0.0; 2],
                                    rectangles: &[],
                                },
                            );
                            reference_glyphs += reference_work.instances.glyphs;
                        }
                        // A font's ink may be clipped entirely out of a cell;
                        // compare emitted glyphs with the small-draw reference.
                        assert_eq!(work.instances.glyphs, reference_glyphs);
                    }
                    let actual = read_rgba(&device, &queue, &targets[0]);
                    let expected = read_rgba(&device, &queue, &targets[1]);
                    let mismatch = actual.iter().zip(&expected).position(|(a, b)| a != b);
                    assert_eq!(
                        mismatch, None,
                        "format={format:?}, opacity={opacity}, first differing byte"
                    );
                }
            }
        }
    }

    fn read_rgba(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture) -> Vec<u8> {
        // Callers use RGBA targets with 256-byte-aligned copy rows.
        let width = texture.width();
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("emoji readback"),
            size: u64::from(width * texture.height() * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(width * 4),
                    rows_per_image: Some(texture.height()),
                },
            },
            texture.size(),
        );
        queue.submit(Some(encoder.finish()));
        let (sender, receiver) = std::sync::mpsc::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                sender.send(result).unwrap()
            });
        device.poll(wgpu::PollType::wait()).unwrap();
        receiver.recv().unwrap().unwrap();
        let pixels = buffer.slice(..).get_mapped_range().to_vec();
        buffer.unmap();
        pixels
    }

    #[test]
    #[ignore = "requires a native GPU adapter"]
    fn native_gpu_effects_preserve_alpha_and_reject_invalid_reloads() {
        #[cfg(target_os = "linux")]
        let _guard = super::native_gpu_test_guard();
        let instance = wgpu::Instance::new(&Default::default());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&crate::renderer_device_descriptor()))
                .unwrap();
        for format in [
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        ] {
            let mut resources = DrawResources::new(&device, format);
            let size = SurfaceSize::new(64, 8).unwrap();
            let output = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("effect readback"),
                size: wgpu::Extent3d {
                    width: 64,
                    height: 8,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = output.create_view(&Default::default());
            let render = |resources: &mut DrawResources| {
                let draw = resources.composition_target(&device, size);
                crate::clear_background(
                    &device,
                    &queue,
                    &draw,
                    [0.75, 0.65, 0.55, 0.5],
                    format,
                    false,
                );
                resources.compose(&device, &queue, &view);
                read_rgba(&device, &queue, &output)
            };
            let plain = render(&mut resources);
            for source in [
                include_str!("../../../shaders/scanlines.wgsl"),
                include_str!("../../../shaders/crt.wgsl"),
                include_str!("../../../shaders/glow.wgsl"),
                "fn effect(rgb: vec3<f32>, pixel: vec2<f32>, size: vec2<f32>) -> vec3<f32> { return rgb.bgr; }",
            ] {
                resources.set_effect(&device, Some(source)).unwrap();
                let filtered = render(&mut resources);
                assert!(plain != filtered);
                assert!(filtered.as_chunks::<4>().0.iter().all(|p| p[3] == plain[3]));
                assert!(resources.set_effect(&device, Some("invalid WGSL")).is_err());
                assert!(render(&mut resources) == filtered);
            }
            resources.set_effect(&device, None).unwrap();
            assert!(render(&mut resources) == plain);
        }
    }

    #[test]
    #[ignore = "requires a native GPU adapter"]
    fn native_gpu_validates_terminal_pipelines() {
        #[cfg(target_os = "linux")]
        let _gpu_test = super::native_gpu_test_guard();
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: if cfg!(target_os = "windows") {
                wgpu::Backends::DX12
            } else {
                wgpu::Backends::all()
            },
            ..Default::default()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: None,
            ..Default::default()
        }))
        .expect("native GPU adapter");
        let (device, _) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("terminal renderer native smoke device"),
            ..crate::renderer_device_descriptor()
        }))
        .expect("native GPU device");

        let _resources = DrawResources::new(&device, wgpu::TextureFormat::Bgra8UnormSrgb);
    }

    #[test]
    #[ignore = "requires a GPU and JetBrainsMono Nerd Font Mono"]
    fn native_gpu_operator_and_motion_pixels() {
        #[cfg(target_os = "linux")]
        let _gpu_test = super::native_gpu_test_guard();
        const WIDTH: u32 = 128;
        const HEIGHT: u32 = 128;
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&crate::renderer_device_descriptor()))
                .unwrap();
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("operator and motion target"),
            size: wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target = texture.create_view(&Default::default());
        let mut fonts =
            FontSystem::load_system(FontRequest::Family("JetBrainsMono Nerd Font Mono".into()))
                .unwrap();
        let theme = crate::RenderTheme::default();
        let mut resources = DrawResources::new(&device, format);
        let metrics = fonts.cell_metrics(1., 16.).unwrap();
        let mut render = |data: &TerminalRenderData| {
            resources.draw(
                &device,
                &queue,
                FrameContext {
                    target: &target,
                    surface_size: SurfaceSize::new(WIDTH, HEIGHT).unwrap(),
                    cell_metrics: metrics,
                    ui: &theme.ui,
                },
                data,
                &mut fonts,
            );
            read_rgba(&device, &queue, &texture)
        };
        let mut state = TerminalState::new(TerminalDimensions::new(8, 4).unwrap());
        terminal_core::TerminalParser::new()
            .advance(&mut state, b" =>")
            .unwrap();
        let mut data = TerminalRenderData::from_terminal(&state);
        let plain = render(&data);
        crate::ligatures::group(&mut data.cells);
        let joined = render(&data);
        assert!(plain != joined);
        let w = metrics.width();
        let h = metrics.height();
        let pixel = |frame: &[u8], x, y| {
            let i = ((y * WIDTH + x) * 4) as usize;
            <[u8; 4]>::try_from(&frame[i..i + 4]).unwrap()
        };
        let bg = pixel(&joined, 0, 0);
        for col in [1, 2] {
            assert!((0..h).any(|y| (col * w..(col + 1) * w).any(|x| pixel(&joined, x, y) != bg)));
        }
        data.cursor_shift = [0.5, 0.5];
        let moved = render(&data);
        assert_ne!(pixel(&joined, 3 * w, 0), bg);
        assert_eq!(pixel(&moved, 3 * w, 0), bg);
        assert_ne!(pixel(&moved, 4 * w, h), bg);
        data.cursor = None;
        data.scroll_shift = -0.5;
        let shifted = render(&data);
        let dy = (h as f32 * 0.5).round() as u32;
        for y in 0..h - dy {
            for x in w..3 * w {
                assert_eq!(pixel(&shifted, x, y), pixel(&joined, x, y + dy));
            }
        }
    }

    #[test]
    #[ignore = "requires a GPU and JetBrainsMono Nerd Font Mono Regular, Bold, Italic and Bold Italic"]
    fn native_gpu_italic_styles_share_baseline_and_clip_to_cells() {
        #[cfg(target_os = "linux")]
        let _gpu_test = super::native_gpu_test_guard();
        const WIDTH: u32 = 128;
        const HEIGHT: u32 = 128;
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&crate::renderer_device_descriptor()))
                .unwrap();
        let format = wgpu::TextureFormat::Rgba8Unorm;
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("italic clipping and baseline target"),
            size: wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let target = texture.create_view(&Default::default());
        let mut fonts =
            FontSystem::load_system(FontRequest::Family("JetBrainsMono Nerd Font Mono".into()))
                .unwrap();
        let mut state = TerminalState::new(TerminalDimensions::new(8, 4).unwrap());
        terminal_core::TerminalParser::new()
            .advance(&mut state, b"\x1b[0mH \x1b[1mH \x1b[0;3mH \x1b[1mH\r\n\r\n\x1b[0mf \x1b[1mf \x1b[0;3mf \x1b[1mf\x1b[0m")
            .unwrap();
        let theme = crate::RenderTheme::default();
        let mut data = TerminalRenderData::from_terminal_with_theme(&state, &theme);
        data.cursor = None;
        let mut resources = DrawResources::new(&device, format);
        for scale in [1.0, 1.25] {
            let metrics = fonts.cell_metrics(scale, 16.0).unwrap();
            let frame = || FrameContext {
                target: &target,
                surface_size: SurfaceSize::new(WIDTH, HEIGHT).unwrap(),
                cell_metrics: metrics,
                ui: &theme.ui,
            };
            assert_eq!(
                resources
                    .draw(&device, &queue, frame(), &data, &mut fonts)
                    .raster_calls,
                8
            );
            let warm = resources.draw(&device, &queue, frame(), &data, &mut fonts);
            assert_eq!(warm.raster_calls, 0);
            assert_eq!(warm.shape_misses, 0);
            let pixels = read_rgba(&device, &queue, &texture);
            let background = &pixels[..4];
            let has_ink = |x, y| {
                let red = pixels[((y * WIDTH + x) * 4) as usize];
                red.abs_diff(background[0]) > 32
            };
            let width = metrics.width();
            let height = metrics.height();
            let mut cap_bottom = None;
            for column in [0, 2, 4, 6] {
                let span = column * width..(column + 1) * width;
                let bottom = (0..height).rfind(|y| span.clone().any(|x| has_ink(x, *y)));
                assert!(bottom.is_some());
                assert_eq!(*cap_bottom.get_or_insert(bottom), bottom);
                assert!((2 * height..3 * height).any(|y| span.clone().any(|x| has_ink(x, y))));
                let gap = (column + 1) * width..(column + 2) * width;
                assert!(!(0..4 * height).any(|y| gap.clone().any(|x| has_ink(x, y))));
            }
            assert!(!(height..2 * height).any(|y| (0..8 * width).any(|x| has_ink(x, y))));
            assert!(!(3 * height..4 * height).any(|y| (0..8 * width).any(|x| has_ink(x, y))));
        }
    }

    #[test]
    #[ignore = "requires a GPU and JetBrains Mono variable font, or FONTCONFIG_FILE pointing to fixtures"]
    fn native_gpu_atlas_separates_variable_weight_instances() {
        #[cfg(target_os = "linux")]
        let _gpu_test = super::native_gpu_test_guard();
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&crate::renderer_device_descriptor()))
                .unwrap();
        let mut resources = DrawResources::new(&device, wgpu::TextureFormat::Bgra8UnormSrgb);
        let mut fonts = FontSystem::load_system(FontRequest::Family("JetBrains Mono".into()))
            .unwrap()
            .with_bold_intensity(0.75);
        let light = fonts
            .shape_text_cached_with_bold("A", 20.0, true)
            .unwrap()
            .0;
        let light_bitmap = fonts
            .rasterize_glyph_with_bold(&light.glyphs()[0], 20.0, true)
            .unwrap();
        fonts = fonts.with_bold_intensity(1.25);
        let heavy = fonts
            .shape_text_cached_with_bold("A", 20.0, true)
            .unwrap()
            .0;
        let heavy_bitmap = fonts
            .rasterize_glyph_with_bold(&heavy.glyphs()[0], 20.0, true)
            .unwrap();
        assert_eq!(light.glyphs()[0].glyph_id(), heavy.glyphs()[0].glyph_id());
        assert_ne!(light_bitmap, heavy_bitmap);
        let key = |glyph: &crate::font::ShapedGlyph| super::GpuGlyphKey {
            face: glyph.face_cache_identity(),
            glyph_id: glyph.glyph_id(),
            pixels_per_em: 20.0f32.to_bits(),
            bold: true,
            italic: false,
        };
        let light_key = key(&light.glyphs()[0]);
        let heavy_key = key(&heavy.glyphs()[0]);
        assert_ne!(light_key, heavy_key);
        let a = resources
            .glyph_atlas
            .get_or_insert(&queue, light_key.clone(), &light_bitmap)
            .unwrap();
        let b = resources
            .glyph_atlas
            .get_or_insert(&queue, heavy_key.clone(), &heavy_bitmap)
            .unwrap();
        assert_ne!(a.slot, b.slot);
        assert_eq!(resources.glyph_atlas.get(&light_key).unwrap().slot, a.slot);
        assert_eq!(resources.glyph_atlas.get(&heavy_key).unwrap().slot, b.slot);
        let glyph = &light.glyphs()[0];
        let mut italic_key = light_key.clone();
        italic_key.italic = true;
        let italic_bitmap = fonts
            .rasterize_glyph_with_style(glyph, 20.0, true, true)
            .unwrap();
        let italic = resources
            .glyph_atlas
            .get_or_insert(&queue, italic_key.clone(), &italic_bitmap)
            .unwrap();
        assert_ne!(italic.slot, a.slot);
        assert_ne!(italic.slot, b.slot);
        assert_eq!(resources.glyph_atlas.get(&light_key).unwrap().slot, a.slot);
        assert_eq!(
            resources.glyph_atlas.get(&italic_key).unwrap().slot,
            italic.slot
        );
    }

    #[test]
    #[ignore = "requires a native GPU adapter and system monospace font"]
    fn native_gpu_renders_backgrounds_glyphs_underlines_and_cursor() {
        #[cfg(target_os = "linux")]
        let _gpu_test = super::native_gpu_test_guard();
        render_native_frame(1.0, wgpu::TextureFormat::Rgba8Unorm);
    }

    #[test]
    #[ignore = "requires a native GPU adapter"]
    fn native_gpu_background_opacity_and_srgb_premultiplication() {
        #[cfg(target_os = "linux")]
        let _gpu_test = super::native_gpu_test_guard();
        for format in [
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        ] {
            for opacity in [0.0, 0.5, 0.85, 1.0] {
                render_native_frame(opacity, format);
            }
        }
    }

    #[test]
    #[ignore = "requires a native GPU adapter"]
    fn native_gpu_kitty_graphics_alpha_scale_and_pane_clip() {
        #[cfg(target_os = "linux")]
        let _gpu_test = super::native_gpu_test_guard();
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor::default());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&crate::renderer_device_descriptor()))
                .unwrap();
        let size = SurfaceSize::new(32, 16).unwrap();
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("Kitty graphics readback target"),
            size: wgpu::Extent3d {
                width: size.width(),
                height: size.height(),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let terminal = TerminalState::new(TerminalDimensions::new(4, 2).unwrap());
        let mut data = TerminalRenderData::from_terminal(&terminal);
        data.surface_background = crate::Rgba([0.0, 0.0, 0.0, 0.0]);
        data.cells.clear();
        data.cursor = None;
        data.graphics.push(terminal_core::GraphicsPlacement {
            image: std::sync::Arc::new(terminal_core::GraphicsImage {
                width: 1,
                height: 1,
                rgba: [255, 0, 0, 128].as_slice().into(),
            }),
            column: 0,
            row: 0,
            pixel_offset_x: 4,
            pixel_offset_y: 0,
            columns: 2,
            rows: 2,
        });
        let mut resources = DrawResources::new(&device, wgpu::TextureFormat::Rgba8Unorm);
        let mut fonts = FontSystem::load_system(FontRequest::default()).unwrap();
        resources.draw_pane(
            &device,
            &queue,
            FrameContext {
                target: &view,
                surface_size: size,
                cell_metrics: crate::CellMetrics::from_physical(8, 8, 8.0),
                ui: &crate::RenderTheme::default().ui,
            },
            &data,
            &mut fonts,
            PaneDraw {
                rect: [0, 0, 8, 8],
                clear: true,
                focused_border: false,
                text_offset: [0.0; 2],
                rectangles: &[],
            },
        );
        let row_bytes = size.width().div_ceil(64) * 256;
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Kitty graphics readback buffer"),
            size: (row_bytes * size.height()) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: Some(size.height()),
                },
            },
            texture.size(),
        );
        queue.submit(Some(encoder.finish()));
        let slice = readback.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            sender.send(result).unwrap()
        });
        device.poll(wgpu::PollType::wait()).unwrap();
        receiver.recv().unwrap().unwrap();
        let bytes = slice.get_mapped_range();
        let pixel = |x: usize, y: usize| {
            let offset = (y * row_bytes as usize) + x * 4;
            [
                bytes[offset],
                bytes[offset + 1],
                bytes[offset + 2],
                bytes[offset + 3],
            ]
        };
        assert_eq!(pixel(3, 3), [0, 0, 0, 0]);
        assert_eq!(pixel(4, 3), [128, 0, 0, 128]);
        assert_eq!(pixel(7, 7), [128, 0, 0, 128]);
        assert_eq!(pixel(9, 3), [0, 0, 0, 0]);
        drop(bytes);
        readback.unmap();
        assert_eq!(resources.graphics_cache.len(), 1);
        resources.prepare_graphics_frame(&device, &queue, &[]);
        assert!(resources.graphics_cache.is_empty());
        assert_eq!(resources.graphics_cache_bytes, 0);

        let mut cleared_data = TerminalRenderData::from_terminal(&terminal);
        cleared_data.surface_background = crate::Rgba([0.0, 0.0, 0.0, 0.0]);
        cleared_data.cells.clear();
        cleared_data.cursor = None;
        resources.draw_pane(
            &device,
            &queue,
            FrameContext {
                target: &view,
                surface_size: size,
                cell_metrics: crate::CellMetrics::from_physical(8, 8, 8.0),
                ui: &crate::RenderTheme::default().ui,
            },
            &cleared_data,
            &mut fonts,
            PaneDraw {
                rect: [0, 0, size.width(), size.height()],
                clear: true,
                focused_border: false,
                text_offset: [0.0; 2],
                rectangles: &[],
            },
        );
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: Some(size.height()),
                },
            },
            texture.size(),
        );
        queue.submit(Some(encoder.finish()));
        let slice = readback.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            sender.send(result).unwrap()
        });
        device.poll(wgpu::PollType::wait()).unwrap();
        receiver.recv().unwrap().unwrap();
        let bytes = slice.get_mapped_range();
        assert_eq!(
            &bytes[(4 * row_bytes + 4 * 4) as usize..][..4],
            &[0, 0, 0, 0]
        );
        drop(bytes);
        readback.unmap();

        let large_image = std::sync::Arc::new(terminal_core::GraphicsImage {
            width: 2048,
            height: 2048,
            rgba: [0, 255, 0, 255].repeat(2048 * 2048).into(),
        });
        let second_image = std::sync::Arc::new(terminal_core::GraphicsImage {
            width: 1,
            height: 1,
            rgba: [0, 0, 255, 255].as_slice().into(),
        });
        let mut first_pane = TerminalRenderData::from_terminal(&terminal);
        first_pane.surface_background = crate::Rgba([0.0, 0.0, 0.0, 0.0]);
        first_pane.cells.clear();
        first_pane.cursor = None;
        first_pane.graphics.push(terminal_core::GraphicsPlacement {
            image: large_image.clone(),
            column: 0,
            row: 0,
            pixel_offset_x: 0,
            pixel_offset_y: 0,
            columns: 1,
            rows: 1,
        });
        let mut second_pane = TerminalRenderData::from_terminal(&terminal);
        second_pane.surface_background = crate::Rgba([0.0, 0.0, 0.0, 0.0]);
        second_pane.cells.clear();
        second_pane.cursor = None;
        second_pane.graphics.push(terminal_core::GraphicsPlacement {
            image: second_image.clone(),
            column: 0,
            row: 0,
            pixel_offset_x: 0,
            pixel_offset_y: 0,
            columns: 1,
            rows: 1,
        });
        resources.prepare_graphics_frame(&device, &queue, &[large_image, second_image]);
        assert_eq!(resources.graphics_cache.len(), 2);
        assert!(resources.graphics_cache_bytes > super::GRAPHICS_CACHE_LIMIT);
        let graphics_metrics = crate::CellMetrics::from_physical(8, 8, 8.0);
        for (pane_data, rect, clear) in [
            (&first_pane, [0, 0, 8, 8], true),
            (&second_pane, [8, 0, 8, 8], false),
        ] {
            resources.draw_pane(
                &device,
                &queue,
                FrameContext {
                    target: &view,
                    surface_size: size,
                    cell_metrics: graphics_metrics,
                    ui: &crate::RenderTheme::default().ui,
                },
                pane_data,
                &mut fonts,
                PaneDraw {
                    rect,
                    clear,
                    focused_border: false,
                    text_offset: [0.0; 2],
                    rectangles: &[],
                },
            );
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes),
                    rows_per_image: Some(size.height()),
                },
            },
            texture.size(),
        );
        queue.submit(Some(encoder.finish()));
        let slice = readback.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            sender.send(result).unwrap()
        });
        device.poll(wgpu::PollType::wait()).unwrap();
        receiver.recv().unwrap().unwrap();
        let bytes = slice.get_mapped_range();
        let pixel = |x: usize| {
            let offset = 4 * row_bytes as usize + x * 4;
            [
                bytes[offset],
                bytes[offset + 1],
                bytes[offset + 2],
                bytes[offset + 3],
            ]
        };
        assert_eq!(pixel(4), [0, 255, 0, 255]);
        assert_eq!(pixel(12), [0, 0, 255, 255]);
        drop(bytes);
        readback.unmap();
    }

    #[test]
    #[ignore = "requires a native GPU adapter and system monospace font"]
    fn native_gpu_mixed_cell_background_alpha_in_single_and_split_panes() {
        #[cfg(target_os = "linux")]
        let _gpu_test = super::native_gpu_test_guard();
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: if cfg!(target_os = "windows") {
                wgpu::Backends::DX12
            } else {
                wgpu::Backends::all()
            },
            ..Default::default()
        });
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&crate::renderer_device_descriptor()))
                .unwrap();
        let mut fonts = FontSystem::load_system(FontRequest::default()).unwrap();
        let metrics = crate::CellMetrics::from_physical(8, 8, 8.0);
        let size = SurfaceSize::new(128, 16).unwrap();
        let mut terminal = TerminalState::new(TerminalDimensions::new(6, 2).unwrap());
        terminal_core::TerminalParser::new()
            .advance(
                &mut terminal,
                b"\x1b[?25l \x1b[48;2;32;64;96m \x1b[X\x1b[C\x1b[0;7m \x1b[0;44m \x1b[0m",
            )
            .unwrap();
        terminal.begin_selection(0, 4);
        terminal.extend_selection(0, 5);
        let rgba = |[red, green, blue]: [u8; 3]| {
            crate::Rgba([
                red as f32 / 255.0,
                green as f32 / 255.0,
                blue as f32 / 255.0,
                1.0,
            ])
        };
        let theme = crate::RenderTheme {
            background: rgba([32, 64, 96]),
            foreground: rgba([160, 192, 224]),
            selection_background: rgba([16, 112, 48]),
            ..Default::default()
        };
        for format in [
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        ] {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("terminal mixed alpha readback"),
                size: wgpu::Extent3d {
                    width: size.width(),
                    height: size.height(),
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            let view = texture.create_view(&Default::default());
            let mut resources = DrawResources::new(&device, format);
            for opacity in [0.0, 0.55, 1.0] {
                let target = if opacity < 1.0 {
                    resources.composition_target(&device, size)
                } else {
                    view.clone()
                };
                for transparent in [true, false] {
                    for pane_count in [1, 2] {
                        let pane_width = size.width() / pane_count;
                        let panes: Vec<_> = (0..pane_count)
                            .map(|index| crate::PaneRenderInput {
                                terminal: &terminal,
                                rect: [index * pane_width, 0, pane_width, size.height()],
                                focused: index == 0,
                                scrollbar_hover: None,
                            })
                            .collect();
                        let data = crate::project_panes_with_opacity(
                            &panes,
                            None,
                            &theme,
                            opacity,
                            transparent,
                            None,
                        );
                        for (index, (data, rect, focused_border)) in data.iter().enumerate() {
                            resources.draw_pane(
                                &device,
                                &queue,
                                FrameContext {
                                    target: &target,
                                    surface_size: size,
                                    cell_metrics: metrics,
                                    ui: &theme.ui,
                                },
                                data,
                                &mut fonts,
                                PaneDraw {
                                    rect: *rect,
                                    clear: index == 0,
                                    focused_border: *focused_border,
                                    text_offset: [0.0; 2],
                                    rectangles: &[],
                                },
                            );
                        }
                        if opacity < 1.0 {
                            resources.compose(&device, &queue, &view);
                        }
                        let pixels = read_rgba(&device, &queue, &texture);
                        let cell_alpha = if transparent { opacity } else { 1.0 };
                        for pane in panes {
                            for (column, (rgb, alpha)) in [
                                ([32, 64, 96], opacity),       // default
                                ([32, 64, 96], cell_alpha),    // painted with matching RGB
                                ([32, 64, 96], cell_alpha),    // erased with matching RGB
                                ([160, 192, 224], cell_alpha), // inverse defaults
                                ([16, 112, 48], 1.0),          // selection over indexed background
                            ]
                            .into_iter()
                            .enumerate()
                            {
                                let x = pane.rect[0] as usize + column * 8 + 4;
                                let byte = (4 * size.width() as usize + x) * 4;
                                let pixel = &pixels[byte..byte + 4];
                                let [r, g, b] = rgb;
                                for (&actual, channel) in pixel.iter().zip([r, g, b, 255]) {
                                    assert!(
                                        (f32::from(actual) - channel as f32 * alpha).abs() <= 2.0,
                                        "format={format:?}, opacity={opacity}, transparent={transparent}, panes={pane_count}, x={x}, rgba={pixel:?}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    fn render_native_frame(opacity: f32, format: wgpu::TextureFormat) {
        render_native_frame_with_palette(opacity, format, false);
    }

    #[test]
    #[ignore = "requires a native GPU adapter and system monospace font"]
    fn native_gpu_palette_preserves_surrounding_alpha() {
        #[cfg(target_os = "linux")]
        let _gpu_test = super::native_gpu_test_guard();
        for format in [
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        ] {
            for opacity in [0.0, 0.5, 0.85, 1.0] {
                render_native_frame_with_palette(opacity, format, true);
            }
        }
    }

    #[test]
    #[ignore = "requires a native GPU adapter and system monospace font"]
    fn native_gpu_url_hints_preserve_surrounding_alpha() {
        #[cfg(target_os = "linux")]
        let _gpu_test = super::native_gpu_test_guard();
        for format in [
            wgpu::TextureFormat::Rgba8Unorm,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        ] {
            for opacity in [0.0, 0.85, 1.0] {
                render_native_frame_with_overlay(opacity, format, false, true);
            }
        }
    }

    fn render_native_frame_with_palette(opacity: f32, format: wgpu::TextureFormat, palette: bool) {
        render_native_frame_with_overlay(opacity, format, palette, false);
    }

    fn render_native_frame_with_overlay(
        opacity: f32,
        format: wgpu::TextureFormat,
        palette: bool,
        hints: bool,
    ) {
        const WIDTH: u32 = 768;
        const HEIGHT: u32 = 600;
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: if cfg!(target_os = "windows") {
                wgpu::Backends::DX12
            } else {
                wgpu::Backends::all()
            },
            ..Default::default()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: None,
            ..Default::default()
        }))
        .expect("native GPU adapter");
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("terminal renderer native frame smoke device"),
            ..crate::renderer_device_descriptor()
        }))
        .expect("native GPU device");
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("terminal renderer native frame smoke texture"),
            size: wgpu::Extent3d {
                width: WIDTH,
                height: HEIGHT,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut terminal = TerminalState::new(TerminalDimensions::new(8, 24).unwrap());
        terminal.set_background_color(CellColor::Rgb {
            red: 15,
            green: 45,
            blue: 120,
        });
        terminal.set_foreground_color(CellColor::Rgb {
            red: 230,
            green: 20,
            blue: 20,
        });
        terminal.print_character('A').unwrap();
        terminal.set_foreground_color(CellColor::Rgb {
            red: 20,
            green: 230,
            blue: 20,
        });
        terminal.set_underline_style(UnderlineStyle::Enabled);
        terminal.print_character('B').unwrap();
        terminal.set_underline_style(UnderlineStyle::Disabled);
        terminal.set_foreground_color(CellColor::Rgb {
            red: 230,
            green: 30,
            blue: 230,
        });
        terminal.print_character('界').unwrap();
        terminal.set_foreground_color(CellColor::Rgb {
            red: 230,
            green: 200,
            blue: 40,
        });
        terminal.print_character('e').unwrap();
        terminal.print_character('\u{301}').unwrap();
        terminal.line_feed();
        terminal.carriage_return();
        terminal.print_character('A').unwrap();
        terminal.set_text_intensity(terminal_core::TextIntensity::Bold);
        terminal.print_character('A').unwrap();
        terminal.set_text_intensity(terminal_core::TextIntensity::Normal);
        terminal.print_character('A').unwrap();

        // Normal / italic / normal exercises atlas identity after a reset.
        // Further columns cover dim, conceal, and strike-through in the GPU path.
        terminal.set_cursor_position(3, 0).unwrap();
        terminal.reset_rendition();
        terminal_core::TerminalParser::new()
            .advance(
                &mut terminal,
                b"A\x1b[3mA\x1b[23mA\x1b[2mA\x1b[22;8mA\x1b[28;9mA",
            )
            .unwrap();
        terminal.reset_rendition();
        assert_eq!(terminal.screen().cell(0, 2).unwrap().character(), '界');
        let swatches = [(32, 32, 32), (57, 57, 57), (68, 68, 68), (120, 169, 255)];
        for (row, &(red, green, blue)) in swatches.iter().enumerate() {
            terminal.set_cursor_position(row + 16, 0).unwrap();
            terminal.set_background_color(CellColor::Rgb { red, green, blue });
            terminal.print_character(' ').unwrap();
        }
        let theme = crate::RenderTheme {
            background: crate::Rgba([0.2, 0.3, 0.4, 1.0]),
            ..Default::default()
        };
        let mut data =
            TerminalRenderData::from_terminal_with_opacity(&terminal, &theme, opacity, true);
        if palette {
            crate::palette::dim(&mut data, &theme);
        }
        let wide_cell = data
            .cells
            .iter()
            .find(|cell| cell.character == '界')
            .expect("wide lead cell");
        assert_eq!(wide_cell.width, 2);
        if !palette {
            assert_eq!(
                wide_cell.foreground.0,
                [230.0 / 255.0, 30.0 / 255.0, 230.0 / 255.0, 1.0]
            );
        }
        let mut resources = DrawResources::new(&device, format);
        let mut fonts =
            FontSystem::load_system(FontRequest::default()).expect("system monospace font");
        let pixels_per_em = HEIGHT as f32 / data.rows as f32;
        let wide_shaped = fonts.shape_text("界", pixels_per_em).unwrap();
        let wide_glyph = wide_shaped.glyphs().first().expect("wide shaped glyph");
        let wide_bitmap = fonts.rasterize_glyph(wide_glyph, pixels_per_em).unwrap();
        assert!(wide_bitmap.width() <= 64 && wide_bitmap.height() <= 64);
        assert!(
            resources
                .glyph_atlas
                .get_or_insert(
                    &queue,
                    GpuGlyphKey {
                        face: wide_glyph.face_cache_identity(),
                        glyph_id: wide_bitmap.glyph_id(),
                        pixels_per_em: pixels_per_em.to_bits(),
                        bold: false,
                        italic: false,
                    },
                    &wide_bitmap,
                )
                .is_some()
        );
        let target = if opacity < 1.0 {
            resources.composition_target(&device, SurfaceSize::new(WIDTH, HEIGHT).unwrap())
        } else {
            view.clone()
        };
        resources.draw(
            &device,
            &queue,
            FrameContext {
                target: &target,
                surface_size: SurfaceSize::new(WIDTH, HEIGHT).unwrap(),
                cell_metrics: crate::CellMetrics::from_physical(96, 25, 25.0),
                ui: &crate::UiRenderTheme::default(),
            },
            &data,
            &mut fonts,
        );

        if hints {
            let labels = [crate::HintLabel {
                row: 10,
                start: 0,
                end: 1,
                text: "AJ".into(),
            }];
            let drawing = crate::hints::drawings(
                &labels,
                [0, 0, WIDTH, HEIGHT],
                crate::CellMetrics::from_physical(96, 25, 25.0),
                fonts.cell_metrics(1.0, 11.0).unwrap(),
                &theme,
                opacity,
            )
            .remove(0);
            resources.draw_pane(
                &device,
                &queue,
                FrameContext {
                    target: &target,
                    surface_size: SurfaceSize::new(WIDTH, HEIGHT).unwrap(),
                    cell_metrics: drawing.metrics,
                    ui: &theme.ui,
                },
                &drawing.data,
                &mut fonts,
                super::PaneDraw {
                    rect: drawing.rect,
                    clear: false,
                    focused_border: false,
                    text_offset: drawing.text_offset,
                    rectangles: &drawing.rectangles,
                },
            );
        }
        if palette {
            let panel = crate::PalettePanel {
                title: "Command Palette",
                placeholder: "Search commands…",
                empty_message: "No matching commands",
                footer: "↑↓ Navigate   Enter Run   Esc Close",
                query: "terminal".into(),
                entries: vec!["New Tab".into(), "Split Vertical".into()],
                selected: 1,
                ..crate::PalettePanel::default()
            };
            let drawing = crate::palette::drawing(
                &panel,
                [WIDTH, HEIGHT],
                32,
                1.0,
                fonts.cell_metrics(1.0, 13.0).unwrap(),
                &theme,
                opacity,
            )
            .unwrap();
            resources.draw_pane(
                &device,
                &queue,
                FrameContext {
                    target: &target,
                    surface_size: SurfaceSize::new(WIDTH, HEIGHT).unwrap(),
                    cell_metrics: drawing.metrics,
                    ui: &theme.ui,
                },
                &drawing.data,
                &mut fonts,
                super::PaneDraw {
                    rect: drawing.rect,
                    clear: false,
                    focused_border: false,
                    text_offset: drawing.text_offset,
                    rectangles: &drawing.rectangles,
                },
            );
        }
        if opacity < 1.0 {
            resources.compose(&device, &queue, &view);
        }
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("terminal renderer native frame smoke readback"),
            size: (WIDTH * HEIGHT * 4) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("terminal renderer native frame smoke copy"),
        });
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &readback,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(WIDTH * 4),
                    rows_per_image: Some(HEIGHT),
                },
            },
            texture.size(),
        );
        queue.submit(Some(encoder.finish()));
        let slice = readback.slice(..);
        let (sender, receiver) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| {
            sender.send(result).unwrap()
        });
        device.poll(wgpu::PollType::wait()).expect("device poll");
        receiver
            .recv()
            .expect("map callback")
            .expect("readback map");
        let bytes = slice.get_mapped_range();
        let (pixels, remainder) = bytes.as_chunks::<4>();
        assert!(remainder.is_empty(), "RGBA readback must have whole pixels");
        // Theme and terminal channels are encoded sRGB, so stored flat pixels
        // must retain their byte values on both linear and sRGB targets.
        let expected = [
            0.2 * opacity * 255.0,
            0.3 * opacity * 255.0,
            0.4 * opacity * 255.0,
            opacity * 255.0,
        ];
        let background = pixels[(HEIGHT as usize - 1) * WIDTH as usize + WIDTH as usize - 1];
        for (actual, expected) in background.into_iter().zip(expected) {
            assert!(
                (f32::from(actual) - expected).abs() <= 2.0,
                "format={format:?} opacity={opacity} background={background:?} expected={expected}"
            );
        }
        if !palette && !hints {
            for (row, &(red, green, blue)) in swatches.iter().enumerate() {
                let pixel = pixels[(row + 16) * 25 * WIDTH as usize];
                for (actual, channel) in pixel[..3].iter().zip([red, green, blue]) {
                    assert!(
                        (f32::from(*actual) - f32::from(channel) * opacity).abs() <= 2.0,
                        "RGB swatch {red},{green},{blue} format={format:?} opacity={opacity}: {pixel:?}"
                    );
                }
            }
            // Underline coverage is solid: foreground must retain RGB and alpha
            // independently of the terminal background opacity.
            let underline = pixels[24 * WIDTH as usize + 100];
            for (actual, expected) in underline.into_iter().zip([20, 230, 20, 255]) {
                assert!(
                    (i32::from(actual) - expected).abs() <= 2,
                    "underline {underline:?}"
                );
            }
        }
        // Colored cell background replaces the clear; alpha must not accumulate.
        let colored = pixels[0];
        assert!((f32::from(colored[3]) - opacity * 255.0).abs() <= 1.0);
        if hints {
            let label_background = pixels[260 * WIDTH as usize + 98];
            let expected_alpha = (opacity.max(0.94) + opacity * (1.0 - opacity.max(0.94))) * 255.0;
            assert!(
                (f32::from(label_background[3]) - expected_alpha).abs() <= 2.0,
                "hint alpha {label_background:?}, opacity={opacity}"
            );
        }
        if palette {
            let panel_background = pixels[50 * WIDTH as usize + 120];
            let expected_alpha = (opacity.max(0.94) + opacity * (1.0 - opacity.max(0.94))) * 255.0;
            assert!(
                (f32::from(panel_background[3]) - expected_alpha).abs() <= 2.0,
                "palette background {panel_background:?}, opacity {opacity}"
            );
            assert!(
                pixels[80 * WIDTH as usize + 114..180 * WIDTH as usize + 650]
                    .iter()
                    .any(|p| p[3] > panel_background[3])
                    || opacity == 1.0
            );
        }
        assert!(
            pixels
                .iter()
                .any(|pixel| pixel[3] > (opacity * 255.0) as u8)
                || opacity == 1.0,
            "foreground coverage must remain independent of background opacity"
        );
        if opacity == 1.0 && !palette {
            // Same glyph and color, normal / bold / normal. This exercises both
            // atlas weights and proves the reset cannot reuse the bold bitmap.
            let coverage = |column: usize| {
                (25..50)
                    .flat_map(|row| {
                        (column * 96..(column + 1) * 96)
                            .map(move |x| pixels[row * WIDTH as usize + x])
                    })
                    .map(|p| u64::from(p[0]) + u64::from(p[1]))
                    .sum::<u64>()
            };

            let cell_pixels = |column: usize| {
                (75..100)
                    .flat_map(|row| {
                        (column * 96..(column + 1) * 96)
                            .map(move |x| pixels[row * WIDTH as usize + x])
                    })
                    .collect::<Vec<_>>()
            };
            let normal = cell_pixels(0);
            assert_ne!(normal, cell_pixels(1), "italic must change drawn pixels");
            assert_eq!(
                normal,
                cell_pixels(2),
                "italic reset must reuse upright pixels"
            );
            let brightness = |cell: Vec<[u8; 4]>| cell.iter().map(|p| u64::from(p[0])).sum::<u64>();
            assert!(
                brightness(cell_pixels(3)) < brightness(normal.clone()),
                "faint must reduce brightness"
            );
            assert!(
                cell_pixels(4)
                    .iter()
                    .all(|p| *p == pixels[75 * WIDTH as usize + 4 * 96]),
                "conceal must suppress glyphs"
            );
            assert!(
                brightness(cell_pixels(5)) > brightness(normal),
                "strike-through must add pixels"
            );
            assert!(coverage(1) > coverage(0));
            assert_eq!(coverage(0), coverage(2));
            assert!(pixels.iter().any(|pixel| pixel[2] > 80));
            assert!(
                pixels
                    .iter()
                    .any(|pixel| i16::from(pixel[0]) > i16::from(pixel[1]) * 2)
            );
            assert!(
                pixels
                    .iter()
                    .any(|pixel| i16::from(pixel[1]) > i16::from(pixel[0]) * 2)
            );
            assert!(pixels.iter().any(|pixel| {
                pixel[0] > 70
                    && pixel[1] > 70
                    && pixel[2] > 70
                    && (pixel[0] as i16 - pixel[1] as i16).abs() < 20
                    && (pixel[1] as i16 - pixel[2] as i16).abs() < 20
            }));
            assert!(
                pixels
                    .iter()
                    .any(|pixel| pixel[0] > 150 && pixel[1] < 100 && pixel[2] > 150)
            );
        }
        drop(bytes);
        readback.unmap();
        if !palette && !hints {
            // The no-pane/empty-frame clear must agree with normal drawing,
            // both directly to a surface and through translucent composition.
            for intermediate in [false, true] {
                let target = if intermediate {
                    resources.composition_target(&device, SurfaceSize::new(WIDTH, HEIGHT).unwrap())
                } else {
                    view.clone()
                };
                crate::clear_background(
                    &device,
                    &queue,
                    &target,
                    [0.2, 0.3, 0.4, opacity],
                    format,
                    !intermediate,
                );
                if intermediate {
                    resources.compose(&device, &queue, &view);
                }
                let mut encoder = device.create_command_encoder(&Default::default());
                encoder.copy_texture_to_buffer(
                    texture.as_image_copy(),
                    wgpu::TexelCopyBufferInfo {
                        buffer: &readback,
                        layout: wgpu::TexelCopyBufferLayout {
                            offset: 0,
                            bytes_per_row: Some(WIDTH * 4),
                            rows_per_image: Some(HEIGHT),
                        },
                    },
                    texture.size(),
                );
                queue.submit(Some(encoder.finish()));
                let slice = readback.slice(..);
                let (sender, receiver) = std::sync::mpsc::channel();
                slice.map_async(wgpu::MapMode::Read, move |result| {
                    sender.send(result).unwrap()
                });
                device.poll(wgpu::PollType::wait()).unwrap();
                receiver.recv().unwrap().unwrap();
                let bytes = slice.get_mapped_range();
                for (actual, expected) in bytes[..4].iter().zip(expected) {
                    assert!(
                        (f32::from(*actual) - expected).abs() <= 2.0,
                        "empty clear format={format:?} opacity={opacity} intermediate={intermediate}: {:?}",
                        &bytes[..4]
                    );
                }
                drop(bytes);
                readback.unmap();
            }
        }
    }
}
