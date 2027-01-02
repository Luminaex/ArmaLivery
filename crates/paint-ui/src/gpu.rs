//! Drawing with wgpu inside egui's own render pass: textured surfaces, glass and lines.

use std::ops::Range;
use std::sync::Arc;

use anyhow::{Result, bail, ensure};
use bytemuck::{Pod, Zeroable};
use eframe::egui::PaintCallbackInfo;
use eframe::egui_wgpu::{CallbackResources, CallbackTrait, ScreenDescriptor};
use eframe::wgpu::{self, util::DeviceExt};
use glam::{Mat4, Vec2, Vec3};

use crate::shine::Surface;
use paint_core::NO_DETAIL;

/// What eframe has to set up for the pipelines here to fit its render pass.
pub const SAMPLES: u32 = 4;
pub const DEPTH_BITS: u8 = 32;
const DEPTH_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Depth32Float;
const TEXTURE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8UnormSrgb;
const MASK_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R8Unorm;
const PAIR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rg8Unorm;
const NUMBERS_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

pub struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// The colour format of whatever is drawn to.
    target: wgpu::TextureFormat,
    surface: wgpu::RenderPipeline,
    blended: wgpu::RenderPipeline,
    shiny: wgpu::RenderPipeline,
    masks: wgpu::RenderPipeline,
    lines: wgpu::RenderPipeline,
    view_layout: wgpu::BindGroupLayout,
    material_layout: wgpu::BindGroupLayout,
    shiny_layout: wgpu::BindGroupLayout,
    white: Texture,
    /// For a slot that has no finish, or lacks one of the maps.
    no_finish: [Texture; 2],
    no_maps: NoMaps,
}

struct NoMaps {
    strength: Texture,
    bumps: Texture,
    shadow: Texture,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Globals {
    pub view_projection: Mat4,
    pub eye: Vec3,
    pub line_offset: f32,
    pub light: Vec3,
    pub lit: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct SurfaceVertex {
    pub position: Vec3,
    pub normal: Vec3,
    pub uv: Vec2,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct LineVertex {
    pub position: Vec3,
    pub colour: [u8; 4],
}

/// The camera values and texture filtering of one view on screen.
pub struct ViewBinding {
    globals: wgpu::Buffer,
    group: wgpu::BindGroup,
}

pub struct Material(wgpu::BindGroup);

/// What a surface that shines is drawn with.
#[derive(Clone)]
pub struct Shiny(wgpu::BindGroup);

/// What the surface is made of, which can be changed.
pub struct Values(wgpu::Buffer);

/// The textures of a surface that shines, laid out like its paint.
#[derive(Default)]
pub struct Maps {
    /// How strong (red) and how sharp (green) its lights are, from [`Gpu::pairs`].
    pub strength: Option<Texture>,
    /// Which way it faces: along the texture to the right (red) and down (green), from [`Gpu::pairs`]. One half is level.
    pub bumps: Option<Texture>,
    /// How much light from all around gets there, from [`Gpu::mask`].
    pub shadow: Option<Texture>,
}

/// What [`Pass::solid`] draws something with.
pub enum Solid<'m> {
    Plain(&'m Material),
    Shiny(Shiny),
}

/// A texture and its smaller versions.
pub struct Texture {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
}

pub struct Surfaces {
    vertices: wgpu::Buffer,
    indices: wgpu::Buffer,
}

pub struct Lines(wgpu::Buffer);

/// Somewhere to draw that is not in the window.
pub struct OffScreen {
    size: [u32; 2],
    /// Several samples per pixel, and the picture that they make.
    samples: wgpu::TextureView,
    depth: wgpu::TextureView,
    picture: wgpu::Texture,
    /// Takes the picture to where it can be read, rows padded to `row` bytes.
    bytes: wgpu::Buffer,
    row: u32,
    /// Where red, green and blue are in a pixel.
    channels: [usize; 3],
}

#[derive(Clone, Copy)]
pub enum Filter {
    /// Smooth at any distance and angle.
    Smooth,
    /// Shows single pixels when enlarged.
    Pixels,
}

impl Gpu {
    /// The graphics card, for problem reports.
    pub fn describe(&self) -> String {
        let info = self.device.adapter_info();
        let driver = [info.driver, info.driver_info].join(" ");
        format!("Graphics: {} ({:?}), {:?}, driver {}", info.name, info.device_type, info.backend, driver.trim())
    }

    pub fn new(device: wgpu::Device, queue: wgpu::Queue, target: wgpu::TextureFormat) -> Result<Self> {
        ensure!(!target.is_srgb(), "the window's colour format {target:?} is not supported");
        let shader = device.create_shader_module(wgpu::include_wgsl!("scene.wgsl"));
        let uniform = |visibility| wgpu::BindGroupLayoutEntry {
            binding: 0,
            visibility,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let fragment_entry = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty,
            count: None,
        };
        let layout = |label, entries: &[wgpu::BindGroupLayoutEntry]| {
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor { label: Some(label), entries })
        };
        let view_layout = layout(
            "view",
            &[
                uniform(wgpu::ShaderStages::VERTEX_FRAGMENT),
                fragment_entry(1, wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering)),
            ],
        );
        let texture = |binding| {
            let ty = wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            };
            fragment_entry(binding, ty)
        };
        let values = uniform(wgpu::ShaderStages::FRAGMENT);
        let material_layout = layout("material", &[values, texture(1)]);
        let shiny_layout = layout("shiny", &[vec![values], (1..=7).map(texture).collect()].concat());

        // `label` is also the name of the fragment stage
        let pipeline = |label: &str, layouts: &[Option<&wgpu::BindGroupLayout>], is_solid: bool| {
            let is_lines = label == "line";
            let stage = if is_lines { "line" } else { "surface" };
            let surface_attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Float32x2];
            let line_attributes = wgpu::vertex_attr_array![0 => Float32x3, 1 => Unorm8x4];
            let buffer = wgpu::VertexBufferLayout {
                array_stride: if is_lines { size_of::<LineVertex>() } else { size_of::<SurfaceVertex>() } as u64,
                step_mode: wgpu::VertexStepMode::Vertex,
                attributes: if is_lines { &line_attributes } else { &surface_attributes },
            };
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some(label),
                    bind_group_layouts: layouts,
                    immediate_size: 0,
                })),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: Some(&format!("{stage}_vertex")),
                    compilation_options: Default::default(),
                    buffers: &[Some(buffer)],
                },
                primitive: wgpu::PrimitiveState {
                    topology: if is_lines {
                        wgpu::PrimitiveTopology::LineList
                    } else {
                        wgpu::PrimitiveTopology::TriangleList
                    },
                    ..Default::default()
                },
                depth_stencil: Some(wgpu::DepthStencilState {
                    format: DEPTH_FORMAT,
                    depth_write_enabled: Some(is_solid),
                    depth_compare: Some(wgpu::CompareFunction::LessEqual),
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: wgpu::MultisampleState { count: SAMPLES, ..Default::default() },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(&format!("{label}_fragment")),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: target,
                        blend: (!is_solid).then_some(wgpu::BlendState::ALPHA_BLENDING),
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let surface_layouts = [Some(&view_layout), Some(&material_layout)];
        let surface = pipeline("surface", &surface_layouts, true);
        let blended = pipeline("surface", &surface_layouts, false);
        let shiny = pipeline("shiny", &[Some(&view_layout), Some(&shiny_layout)], true);
        let masks = pipeline("mask", &surface_layouts, false);
        let lines = pipeline("line", &surface_layouts[..1], false);
        let single = |format, texel: &[u8]| {
            let texture = create_texture(&device, [1, 1], 1, format);
            texture.write(&queue, 0, [0, 0], [1, 1], texel);
            texture
        };
        let white = single(TEXTURE_FORMAT, &[255; 4]);
        let no_finish = [[0; 4], NO_DETAIL].map(|texel| single(NUMBERS_FORMAT, &texel));
        let no_maps = NoMaps {
            strength: single(PAIR_FORMAT, &[255; 2]),
            bumps: single(PAIR_FORMAT, &[128; 2]),
            shadow: single(MASK_FORMAT, &[255]),
        };
        Ok(Self {
            device,
            queue,
            target,
            surface,
            blended,
            shiny,
            masks,
            lines,
            view_layout,
            material_layout,
            shiny_layout,
            white,
            no_finish,
            no_maps,
        })
    }

    pub fn view_binding(&self, filter: Filter) -> ViewBinding {
        let globals = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("globals"),
            size: size_of::<Globals>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let linear = wgpu::SamplerDescriptor {
            // UVs may lie outside 0 to 1; the texture repeats there in game too
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: 16,
            ..Default::default()
        };
        let sampler = self.device.create_sampler(&match filter {
            Filter::Smooth => linear,
            Filter::Pixels => {
                wgpu::SamplerDescriptor { mag_filter: wgpu::FilterMode::Nearest, anisotropy_clamp: 1, ..linear }
            }
        });
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("view"),
            layout: &self.view_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: globals.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&sampler) },
            ],
        });
        ViewBinding { globals, group }
    }

    /// `levels`: a texture and its smaller versions, as RGBA.
    pub fn texture(&self, levels: &[(&[u8], [u32; 2])]) -> Texture {
        let texture = create_texture(&self.device, levels[0].1, levels.len() as u32, TEXTURE_FORMAT);
        for (level, (rgba, size)) in levels.iter().enumerate() {
            texture.write(&self.queue, level as u32, [0, 0], *size, rgba);
        }
        texture
    }

    /// A texture with one number per texel, for [`Pass::masks`] and [`Maps`]. `levels`: it and its smaller versions.
    pub fn mask(&self, levels: &[(Vec<u8>, [u32; 2])]) -> Texture {
        self.numbers(levels, MASK_FORMAT)
    }

    /// As [`Self::mask`] with two numbers per texel, for [`Maps`].
    pub fn pairs(&self, levels: &[(Vec<u8>, [u32; 2])]) -> Texture {
        self.numbers(levels, PAIR_FORMAT)
    }

    fn numbers(&self, levels: &[(Vec<u8>, [u32; 2])], format: wgpu::TextureFormat) -> Texture {
        let texture = create_texture(&self.device, levels[0].1, levels.len() as u32, format);
        for (level, (mask, size)) in levels.iter().enumerate() {
            texture.write(&self.queue, level as u32, [0, 0], *size, mask);
        }
        texture
    }

    /// A texture without content yet, with all its smaller versions down to a single pixel.
    pub fn empty_texture(&self, size: [u32; 2]) -> Texture {
        create_texture(&self.device, size, size[0].max(size[1]).ilog2() + 1, TEXTURE_FORMAT)
    }

    /// As [`Self::empty_texture`], for four numbers per texel that are no colour. All texels are the same at first.
    pub fn even_numbers(&self, size: [u32; 2], texel: [u8; 4]) -> Texture {
        let levels = size[0].max(size[1]).ilog2() + 1;
        let texture = create_texture(&self.device, size, levels, NUMBERS_FORMAT);
        for level in 0..levels {
            let size = size.map(|side| (side >> level).max(1));
            texture.write(&self.queue, level, [0, 0], size, &texel.repeat(size[0] as usize * size[1] as usize));
        }
        texture
    }

    /// Replaces a part of a texture. `level`: 0 is the full size, 1 half of it and so on.
    pub fn write_texture(&self, texture: &Texture, level: u32, corner: [u32; 2], size: [u32; 2], rgba: &[u8]) {
        texture.write(&self.queue, level, corner, size, rgba);
    }

    /// Sends what was written so far, which frees the memory that holds it.
    pub fn flush(&self) {
        self.queue.submit([]);
    }

    /// `colour`: sRGB and alpha; it is multiplied with the texture. Pixels below `alpha_cutoff` are left out.
    pub fn material(&self, texture: Option<&Texture>, colour: [f32; 4], alpha_cutoff: f32) -> Material {
        let [r, g, b, a] = colour;
        let values = [to_linear(r), to_linear(g), to_linear(b), a, alpha_cutoff, 0.0, 0.0, 0.0];
        let uniform = self.buffer("material", &values, wgpu::BufferUsages::UNIFORM);
        let texture = wgpu::BindingResource::TextureView(&texture.unwrap_or(&self.white).view);
        Material(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("material"),
            layout: &self.material_layout,
            entries: &[
                wgpu::BindGroupEntry { binding: 0, resource: uniform.as_entire_binding() },
                wgpu::BindGroupEntry { binding: 1, resource: texture },
            ],
        }))
    }

    /// Nothing is in them yet.
    pub fn values(&self) -> Values {
        Values(self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("shiny"),
            size: size_of::<Surface>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        }))
    }

    pub fn write_values(&self, values: &Values, surface: &Surface) {
        self.queue.write_buffer(&values.0, 0, bytemuck::bytes_of(surface));
    }

    /// `finishes`: as [`paint_core::Layered::Finishes`] and [`paint_core::Layered::Details`] say. `patterns`: a pair of them, which
    /// [`Surface`] chooses from.
    pub fn shiny(
        &self,
        values: &Values,
        colours: &Texture,
        maps: &Maps,
        finishes: Option<&[Texture; 2]>,
        patterns: &Texture,
    ) -> Shiny {
        let none = &self.no_maps;
        let [finishes, details] = finishes.unwrap_or(&self.no_finish);
        let textures = [
            colours,
            finishes,
            maps.strength.as_ref().unwrap_or(&none.strength),
            maps.bumps.as_ref().unwrap_or(&none.bumps),
            maps.shadow.as_ref().unwrap_or(&none.shadow),
            details,
            patterns,
        ];
        let mut entries = vec![wgpu::BindGroupEntry { binding: 0, resource: values.0.as_entire_binding() }];
        entries.extend((1..).zip(textures).map(|(binding, texture)| wgpu::BindGroupEntry {
            binding,
            resource: wgpu::BindingResource::TextureView(&texture.view),
        }));
        Shiny(self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("shiny"),
            layout: &self.shiny_layout,
            entries: &entries,
        }))
    }

    pub fn surfaces(&self, vertices: &[SurfaceVertex], triangles: &[[u32; 3]]) -> Surfaces {
        Surfaces {
            vertices: self.buffer("surface vertices", vertices, wgpu::BufferUsages::VERTEX),
            indices: self.buffer("surface triangles", triangles, wgpu::BufferUsages::INDEX),
        }
    }

    /// Two vertices per line.
    pub fn lines(&self, vertices: &[LineVertex]) -> Lines {
        Lines(self.buffer("lines", vertices, wgpu::BufferUsages::VERTEX))
    }

    pub fn off_screen(&self, size: [u32; 2]) -> Result<OffScreen> {
        let channels = match self.target {
            wgpu::TextureFormat::Rgba8Unorm => [0, 1, 2],
            wgpu::TextureFormat::Bgra8Unorm => [2, 1, 0],
            other => bail!("pictures cannot be made in the window's colour format {other:?}"),
        };
        let texture = |format, sample_count, usage| {
            self.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("off screen"),
                size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | usage,
                view_formats: &[],
            })
        };
        let nothing_else = wgpu::TextureUsages::empty();
        let row = (size[0] * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        Ok(OffScreen {
            size,
            samples: texture(self.target, SAMPLES, nothing_else).create_view(&Default::default()),
            depth: texture(DEPTH_FORMAT, SAMPLES, nothing_else).create_view(&Default::default()),
            picture: texture(self.target, 1, wgpu::TextureUsages::COPY_SRC),
            bytes: self.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("off screen"),
                size: u64::from(row * size[1]),
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }),
            row,
            channels,
        })
    }

    /// Waits for the picture and returns its pixels, in sRGB as `background`.
    pub fn draw_off_screen(
        &self,
        screen: &OffScreen,
        view: &ViewBinding,
        globals: &Globals,
        background: [u8; 3],
        draw: impl FnOnce(&mut Pass<'_>),
    ) -> Result<Vec<[u8; 3]>> {
        self.queue.write_buffer(&view.globals, 0, bytemuck::bytes_of(globals));
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let [r, g, b] = background.map(|channel| f64::from(channel) / 255.0);
        let clear = wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a: 1.0 });
        let pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("off screen"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &screen.samples,
                depth_slice: None,
                resolve_target: Some(&screen.picture.create_view(&Default::default())),
                ops: wgpu::Operations { load: clear, store: wgpu::StoreOp::Discard },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &screen.depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: wgpu::StoreOp::Discard }),
                stencil_ops: None,
            }),
            ..Default::default()
        });
        let mut pass = pass.forget_lifetime();
        pass.set_bind_group(0, &view.group, &[]);
        draw(&mut Pass { pass: &mut pass, gpu: self });
        drop(pass);
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(screen.row), rows_per_image: None };
        let target = wgpu::TexelCopyBufferInfo { buffer: &screen.bytes, layout };
        encoder.copy_texture_to_buffer(screen.picture.as_image_copy(), target, screen.picture.size());
        let submitted = self.queue.submit([encoder.finish()]);

        let (sender, receiver) = std::sync::mpsc::channel();
        screen.bytes.map_async(wgpu::MapMode::Read, .., move |result| drop(sender.send(result)));
        self.device.poll(wgpu::PollType::Wait { submission_index: Some(submitted), timeout: None })?;
        receiver.recv()??;
        let bytes = screen.bytes.get_mapped_range(..)?;
        let rows = bytes.chunks(screen.row as usize).map(|row| &row[..screen.size[0] as usize * 4]);
        let pixels = rows.flat_map(|row| row.as_chunks::<4>().0).map(|pixel| screen.channels.map(|c| pixel[c]));
        let pixels = pixels.collect();
        drop(bytes);
        screen.bytes.unmap();
        Ok(pixels)
    }

    fn buffer<T: Pod>(&self, label: &str, contents: &[T], usage: wgpu::BufferUsages) -> wgpu::Buffer {
        let contents = bytemuck::cast_slice(contents);
        self.device.create_buffer_init(&wgpu::util::BufferInitDescriptor { label: Some(label), contents, usage })
    }
}

fn create_texture(
    device: &wgpu::Device,
    [width, height]: [u32; 2],
    levels: u32,
    format: wgpu::TextureFormat,
) -> Texture {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("texture"),
        size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    Texture { texture, view }
}

impl Texture {
    fn write(&self, queue: &wgpu::Queue, level: u32, [x, y]: [u32; 2], [width, height]: [u32; 2], texels: &[u8]) {
        let mut destination = self.texture.as_image_copy();
        destination.mip_level = level;
        destination.origin = wgpu::Origin3d { x, y, z: 0 };
        let row = texels.len() as u32 / height;
        let layout = wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(row), rows_per_image: None };
        queue.write_texture(destination, texels, layout, wgpu::Extent3d { width, height, depth_or_array_layers: 1 });
    }
}

fn to_linear(srgb: f32) -> f32 {
    if srgb <= 0.04045 { srgb / 12.92 } else { ((srgb + 0.055) / 1.055).powf(2.4) }
}

/// One view's picture: what to draw, in order. Handed to egui, which draws it at its place in the window.
pub struct Picture<D> {
    pub gpu: Arc<Gpu>,
    pub view: Arc<ViewBinding>,
    pub globals: Globals,
    pub draw: D,
    /// Of whatever else is drawn at the same place.
    pub is_in_front: bool,
}

/// Issues the draw calls of a [`Picture`].
pub struct Pass<'a> {
    pass: &'a mut wgpu::RenderPass<'static>,
    gpu: &'a Gpu,
}

impl<D: Fn(&mut Pass<'_>) + Send + Sync> CallbackTrait for Picture<D> {
    fn prepare(
        &self,
        _device: &wgpu::Device,
        queue: &wgpu::Queue,
        _screen: &ScreenDescriptor,
        _encoder: &mut wgpu::CommandEncoder,
        _resources: &mut CallbackResources,
    ) -> Vec<wgpu::CommandBuffer> {
        queue.write_buffer(&self.view.globals, 0, bytemuck::bytes_of(&self.globals));
        Vec::new()
    }

    fn paint(&self, info: PaintCallbackInfo, pass: &mut wgpu::RenderPass<'static>, _resources: &CallbackResources) {
        if self.is_in_front {
            // all pictures of the window share their depths, and this is nearer than nearly all that another one can have
            let at = info.viewport_in_pixels();
            let [left, top, width, height] = [at.left_px, at.top_px, at.width_px, at.height_px].map(|side| side as f32);
            pass.set_viewport(left, top, width, height, 0.0, 0.01);
        }
        pass.set_bind_group(0, &self.view.group, &[]);
        (self.draw)(&mut Pass { pass, gpu: &self.gpu });
    }
}

impl Pass<'_> {
    /// Surfaces that hide what is behind them. Of two in the same place the later one is seen.
    pub fn solid<'m>(&mut self, surfaces: &Surfaces, parts: impl IntoIterator<Item = (Range<usize>, Solid<'m>)>) {
        for (triangles, solid) in parts {
            match solid {
                Solid::Plain(material) => {
                    self.pass.set_pipeline(&self.gpu.surface);
                    self.triangles(surfaces, [(triangles, material)]);
                }
                Solid::Shiny(shiny) => {
                    self.pass.set_pipeline(&self.gpu.shiny);
                    self.triangles_with(surfaces, [(triangles, &shiny.0)]);
                }
            }
        }
    }

    /// See-through surfaces. Draw these last.
    pub fn blended<'m>(&mut self, surfaces: &Surfaces, parts: impl IntoIterator<Item = (Range<usize>, &'m Material)>) {
        self.pass.set_pipeline(&self.gpu.blended);
        self.triangles(surfaces, parts);
    }

    /// The edge of what the materials' textures (from [`Gpu::mask`]) mark, over surfaces that are drawn already. What is
    /// inside gets the material's colour.
    pub fn masks<'m>(&mut self, surfaces: &Surfaces, parts: impl IntoIterator<Item = (Range<usize>, &'m Material)>) {
        self.pass.set_pipeline(&self.gpu.masks);
        self.triangles(surfaces, parts);
    }

    fn triangles<'m>(&mut self, surfaces: &Surfaces, parts: impl IntoIterator<Item = (Range<usize>, &'m Material)>) {
        self.triangles_with(surfaces, parts.into_iter().map(|(triangles, material)| (triangles, &material.0)));
    }

    fn triangles_with<'m>(
        &mut self,
        surfaces: &Surfaces,
        parts: impl IntoIterator<Item = (Range<usize>, &'m wgpu::BindGroup)>,
    ) {
        self.pass.set_vertex_buffer(0, surfaces.vertices.slice(..));
        self.pass.set_index_buffer(surfaces.indices.slice(..), wgpu::IndexFormat::Uint32);
        for (triangles, material) in parts {
            self.pass.set_bind_group(1, material, &[]);
            self.pass.draw_indexed(triangles.start as u32 * 3..triangles.end as u32 * 3, 0, 0..1);
        }
    }

    /// `vertices`: which of them to draw, two per line.
    pub fn lines(&mut self, lines: &Lines, vertices: Range<u32>) {
        self.pass.set_pipeline(&self.gpu.lines);
        self.pass.set_vertex_buffer(0, lines.0.slice(..));
        self.pass.draw(vertices, 0..1);
    }
}
