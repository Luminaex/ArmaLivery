//! Draws a program's window without a display, for tests: they can click in it, read its texts and save pictures.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use eframe::egui::{self, Event, Pos2, Rect, vec2};
use eframe::{egui_wgpu, wgpu};

use crate::gpu::{DEPTH_BITS, Gpu, SAMPLES};

/// Stands in for the window's surface: the same renderer settings, drawing to a texture.
pub struct OffScreen {
    pub state: egui_wgpu::RenderState,
    picture: wgpu::Texture,
    size: [u32; 2],
    /// What was written where in the last frame.
    pub texts: RefCell<Vec<(String, Rect)>>,
    /// Onto the window, in the next frame.
    dropped: RefCell<Vec<Dropped>>,
}

#[derive(Debug)]
struct Dropped(PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        fs::read(&self.0).map_err(|error| error.to_string())
    }
}

impl OffScreen {
    pub fn new(size: [u32; 2]) -> Self {
        let config = egui_wgpu::WgpuConfiguration::default();
        let instance = pollster::block_on(config.wgpu_setup.new_instance());
        let options = egui_wgpu::RendererOptions {
            msaa_samples: SAMPLES,
            depth_stencil_format: egui_wgpu::depth_format_from_bits(DEPTH_BITS, 0),
            ..Default::default()
        };
        let state = pollster::block_on(egui_wgpu::RenderState::create(&config, &instance, None, options)).unwrap();
        let picture = texture(&state, size, state.target_format, 1);
        Self { state, picture, size, texts: RefCell::default(), dropped: RefCell::default() }
    }

    pub fn gpu(&self) -> Gpu {
        Gpu::new(self.state.device.clone(), self.state.queue.clone(), self.state.target_format).unwrap()
    }

    /// Drops files onto the window in the next frame.
    pub fn drop_files(&self, paths: &[&Path]) {
        self.dropped.replace(paths.iter().map(|path| Dropped(path.to_path_buf())).collect());
    }

    pub fn frame(&self, ctx: &egui::Context, mut show: impl FnMut(&mut egui::Ui), events: Vec<Event>) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(self.size[0] as f32, self.size[1] as f32))),
            events,
            dropped_files: self.dropped.take().into_iter().map(|file| Arc::new(file) as _).collect(),
            time: Some(ctx.input(|input| input.time) + 1.0 / 60.0),
            ..Default::default()
        };
        let output = ctx.run_ui(input, |ui| show(ui));
        let texts = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => {
                let rect = text.visual_bounding_rect();
                shape.clip_rect.intersects(rect).then(|| (text.galley.text().to_owned(), rect))
            }
            _ => None,
        });
        self.texts.replace(texts.collect());
        let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
        let screen =
            egui_wgpu::ScreenDescriptor { size_in_pixels: self.size, pixels_per_point: output.pixels_per_point };

        let (device, queue) = (&self.state.device, &self.state.queue);
        let mut renderer = self.state.renderer.write();
        for (id, deltas) in &output.textures_delta.set {
            deltas.iter().for_each(|delta| renderer.update_texture(device, queue, *id, delta));
        }
        let mut encoder = device.create_command_encoder(&Default::default());
        let extra = renderer.update_buffers(device, queue, &mut encoder, &jobs, &screen);
        assert!(extra.is_empty());
        let colour =
            texture(&self.state, self.size, self.state.target_format, SAMPLES).create_view(&Default::default());
        let depth = texture(&self.state, self.size, wgpu::TextureFormat::Depth32Float, SAMPLES)
            .create_view(&Default::default());
        let picture = self.picture.create_view(&Default::default());
        let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &colour,
                depth_slice: None,
                resolve_target: Some(&picture),
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        renderer.render(&mut pass.forget_lifetime(), &jobs, &screen);
        queue.submit([encoder.finish()]);
    }

    /// Writes the last frame as a PNG.
    pub fn save(&self, path: &Path) {
        let row = (self.size[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let buffer = self.state.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: u64::from(row * self.size[1]),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.state.device.create_command_encoder(&Default::default());
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None };
        let target = wgpu::TexelCopyBufferInfo { buffer: &buffer, layout };
        encoder.copy_texture_to_buffer(self.picture.as_image_copy(), target, self.picture.size());
        self.state.queue.submit([encoder.finish()]);
        buffer.slice(..).map_async(wgpu::MapMode::Read, |result| result.unwrap());
        self.state.device.poll(wgpu::PollType::wait_indefinitely()).unwrap();

        assert_eq!(self.state.target_format, wgpu::TextureFormat::Rgba8Unorm);
        let bytes = buffer.slice(..).get_mapped_range().unwrap();
        let lines = bytes.chunks(row as usize).map(|line| &line[..self.size[0] as usize * 4]);
        let rgb: Vec<u8> = lines.flat_map(|line| line.as_chunks::<4>().0).flat_map(|&[r, g, b, _]| [r, g, b]).collect();
        let mut png = png::Encoder::new(std::fs::File::create(path).unwrap(), self.size[0], self.size[1]);
        png.set_color(png::ColorType::Rgb);
        png.write_header().unwrap().write_image_data(&rgb).unwrap();
    }
}

fn texture(state: &egui_wgpu::RenderState, size: [u32; 2], format: wgpu::TextureFormat, samples: u32) -> wgpu::Texture {
    state.device.create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: samples,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | if samples == 1 { wgpu::TextureUsages::COPY_SRC } else { wgpu::TextureUsages::empty() },
        view_formats: &[],
    })
}
