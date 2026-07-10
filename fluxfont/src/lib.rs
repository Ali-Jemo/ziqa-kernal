//! FluxFont: Atlas-free, GPU-native font renderer.
//!
//! Renders text using compute-shader signed-distance fields — no textures, no atlases.
//!
//! # Quick start
//!
//! ```ignore
//! use fluxfont::{Font, TextLayout, Rasterizer};
//!
//! // Parse a TTF font
//! let font = Font::from_data(std::fs::read("font.ttf").unwrap()).unwrap();
//!
//! // Set up GPU resources (do once)
//! let instance = wgpu::Instance::default();
//! let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
//! let (device, queue) = pollster::block_on(adapter.request_device(&Default::default(), None)).unwrap();
//! let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
//!     label: None, source: wgpu::ShaderSource::Wgsl(include_str!("shaders/raster.wgsl").into()),
//! });
//! let mut rasterizer = Rasterizer::new(&device, &queue, &shader);
//!
//! // Layout text at pixel position
//! let layout = TextLayout::new(Some(&font), "Hello FluxFont!", 32.0, 10.0, 50.0);
//!
//! // Render into a texture view
//! let mut encoder = device.create_command_encoder(&Default::default());
//! layout.render_to(&mut rasterizer);
//! rasterizer.render(&mut encoder, &texture_view, width, height);
//! queue.submit(Some(encoder.finish()));
//! ```
//!
//! # Architecture
//!
//! 1. **Font parsing** ([`Font`]): reads TTF/OTF binary, extracts glyph outlines.
//! 2. **Text layout** ([`TextLayout`]): maps codepoints → positioned bezier segments.
//! 3. **Rasterizing** ([`Rasterizer`]): uploads segments to GPU, dispatches compute shader.
//! 4. **Shader** (`shaders/raster.wgsl`): signed-distance field via even-odd ray casting.

pub mod path;
pub mod compute;
pub mod raster;
pub mod font;
pub mod text;
pub mod cpu_raster;

pub use path::BezierSegment;
pub use path::Glyph;
pub use font::Font;
pub use text::TextLayout;
pub use text::GlyphPos;

use std::cmp;

/// Minimum GPU buffer size for path storage (64 KB = ~1638 segments).
const MIN_BUFFER_SIZE: u64 = 65536;

pub struct Rasterizer {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub pipeline: compute::ComputePipelineConfig,
    pub paths: Vec<BezierSegment>,
    pub paths_buffer: wgpu::Buffer,
    buffer_capacity: u64,
}

impl Rasterizer {
    pub fn new(device: &wgpu::Device, queue: &wgpu::Queue, shader: &wgpu::ShaderModule) -> Self {
        let pipeline = compute::create_pipeline(device, shader);
        let size = MIN_BUFFER_SIZE;
        let paths_buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Paths Buffer"),
            size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Self {
            device: device.clone(),
            queue: queue.clone(),
            pipeline,
            paths: Vec::new(),
            paths_buffer,
            buffer_capacity: size,
        }
    }

    /// Ensure the GPU buffer can hold `needed` bytes, resizing if necessary.
    fn ensure_buffer(&mut self, needed: u64) {
        if needed <= self.buffer_capacity {
            return;
        }
        let new_size = cmp::max(needed, MIN_BUFFER_SIZE).next_power_of_two();
        self.paths_buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Paths Buffer"),
            size: new_size,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        self.buffer_capacity = new_size;
    }

    fn compute_bounds(segment: &mut BezierSegment) {
        segment.pmin = [
            segment.p0[0].min(segment.p1[0]).min(segment.p2[0]),
            segment.p0[1].min(segment.p1[1]).min(segment.p2[1]),
        ];
        segment.pmax = [
            segment.p0[0].max(segment.p1[0]).max(segment.p2[0]),
            segment.p0[1].max(segment.p1[1]).max(segment.p2[1]),
        ];
    }


    /// Add paths without recomputing bounds (caller has already set them).
    pub fn add_paths_raw(&mut self, segments: &[BezierSegment]) {
        self.paths.extend_from_slice(segments);
    }
    pub fn add_path(&mut self, mut segment: BezierSegment) {
        Self::compute_bounds(&mut segment);
        self.paths.push(segment);
    }

    pub fn add_paths(&mut self, segments: &[BezierSegment]) {
        for mut segment in segments.iter().cloned() {
            Self::compute_bounds(&mut segment);
            self.paths.push(segment);
        }
    }

    /// Replace all paths with the given segments.
    pub fn set_paths(&mut self, segments: &[BezierSegment]) {
        self.paths.clear();
        self.paths.reserve(segments.len());
        for mut segment in segments.iter().cloned() {
            Self::compute_bounds(&mut segment);
            self.paths.push(segment);
        }
    }

    pub fn clear_paths(&mut self) {
        self.paths.clear();
    }

    /// Upload paths to GPU, resizing the buffer if needed.
    pub fn sync_paths(&mut self) {
        if self.paths.is_empty() {
            return;
        }
        let needed = (self.paths.len() * std::mem::size_of::<BezierSegment>()) as u64;
        self.ensure_buffer(needed);
        let bytes = bytemuck::cast_slice(&self.paths);
        self.queue.write_buffer(&self.paths_buffer, 0, bytes);
    }

    pub fn render(
        &mut self,
        encoder: &mut wgpu::CommandEncoder,
        output_view: &wgpu::TextureView,
        width: u32,
        height: u32,
    ) {
        self.sync_paths();
        raster::dispatch_raster(
            &self.device,
            &self.pipeline.pipeline,
            &self.pipeline.bind_group_layout,
            &self.paths_buffer,
            encoder,
            output_view,
            (width, height),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pipeline_creation() {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None)).unwrap();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/raster.wgsl").into()),
        });
        let _rasterizer = Rasterizer::new(&device, &queue, &shader);
    }

    #[test]
    fn test_buffer_resize() {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None)).unwrap();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/raster.wgsl").into()),
        });
        let mut r = Rasterizer::new(&device, &queue, &shader);
        assert!(r.buffer_capacity >= MIN_BUFFER_SIZE);
        let needed = (MIN_BUFFER_SIZE as usize / std::mem::size_of::<BezierSegment>()) + 10;
        let seg = BezierSegment::default();
        for _ in 0..needed {
            r.add_path(seg);
        }
        r.sync_paths();
        assert!(r.buffer_capacity > MIN_BUFFER_SIZE);
    }

    #[test]
    fn test_set_paths() {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None)).unwrap();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/raster.wgsl").into()),
        });
        let mut r = Rasterizer::new(&device, &queue, &shader);
        let segs = vec![BezierSegment::default(); 5];
        r.set_paths(&segs);
        assert_eq!(r.paths.len(), 5);
    }

    #[test]
    fn test_gpu_sync() {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default(), None)).unwrap();
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(include_str!("shaders/raster.wgsl").into()),
        });
        let mut r = Rasterizer::new(&device, &queue, &shader);
        r.add_path(BezierSegment {
            p0: [10.0, 10.0], p1: [32.0, 10.0], p2: [54.0, 10.0],
            pmin: [0.0; 2], pmax: [0.0; 2],
        });
        r.sync_paths();
        assert!(r.buffer_capacity >= MIN_BUFFER_SIZE);
        assert_eq!(r.paths.len(), 1);
        assert_eq!(r.paths[0].p0, [10.0, 10.0]);
    }
}
