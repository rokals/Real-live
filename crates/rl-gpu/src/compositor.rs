use crate::readback::nv12_size;
use crate::source::{PixelLayout, SourceTexture};
use bytemuck::{Pod, Zeroable};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering::*};

/// Format des rendus : 8 bits, valeurs vidéo telles quelles (pas de conversion linéaire).
pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// Alignement garanti des décalages dynamiques d'uniformes.
const SLOT: u64 = 256;
/// Au-delà, le GPU est en retard : empiler des images ne ferait que gonfler la RAM.
const MAX_IN_FLIGHT: u32 = 3;

/// Rectangle normalisé : (0,0) en haut à gauche, (1,1) en bas à droite.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub const FULL: Self = Self { x: 0.0, y: 0.0, w: 1.0, h: 1.0 };
}

/// Plus grand rectangle centré au rapport `src` dans une sortie au rapport `dst`.
pub fn fit(src: f32, dst: f32) -> Rect {
    if !(src.is_finite() && src > 0.0) {
        return Rect::FULL;
    }
    let (w, h) = if src > dst { (1.0, dst / src) } else { (src / dst, 1.0) };
    Rect { x: (1.0 - w) / 2.0, y: (1.0 - h) / 2.0, w, h }
}

#[derive(Clone)]
pub enum Fill<'a> {
    /// Rendu d'une passe précédente.
    Target(&'a Target),
    Video {
        texture: &'a SourceTexture,
        quarter_turns: u8,
    },
    Bars {
        seconds: f32,
    },
    Color([f32; 4]),
}

/// Cadre et coins, en fraction de la hauteur de sortie.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Frame {
    pub width: f32,
    pub color: [u8; 3],
    pub radius: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Adjust {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub gamma: f32,
    /// En degrés.
    pub hue: f32,
}

impl Default for Adjust {
    fn default() -> Self {
        Self { brightness: 0.0, contrast: 1.0, saturation: 1.0, gamma: 1.0, hue: 0.0 }
    }
}

/// Partie de l'image rendue transparente.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Key {
    #[default]
    Off,
    /// Retire une couleur de fond ; `spill` atténue son reflet sur le sujet.
    Chroma { color: [u8; 3], tolerance: f32, softness: f32, spill: f32 },
    /// Retire ce qui est plus sombre que `tolerance`.
    Luma { tolerance: f32, softness: f32 },
}

#[derive(Clone)]
pub struct Draw<'a> {
    pub fill: Fill<'a>,
    pub rect: Rect,
    pub crop: Rect,
    pub opacity: f32,
    pub frame: Frame,
    pub adjust: Adjust,
    pub key: Key,
}

impl<'a> Draw<'a> {
    pub fn new(fill: Fill<'a>, rect: Rect) -> Self {
        Self {
            fill,
            rect,
            crop: Rect::FULL,
            opacity: 1.0,
            frame: Frame::default(),
            adjust: Adjust::default(),
            key: Key::Off,
        }
    }
}

/// Texture de destination (programme, vignette…).
#[derive(Clone)]
pub struct Target {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    group: wgpu::BindGroup,
}

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct Params {
    rect: [f32; 4],
    crop: [f32; 4],
    rot: [f32; 4],
    color: [f32; 4],
    yuv: [[f32; 4]; 3],
    misc: [f32; 4],
    shape: [f32; 4],
    border: [f32; 4],
    adjust: [f32; 4],
    key: [f32; 4],
    chroma: [f32; 4],
}

pub struct Compositor {
    pub(crate) device: wgpu::Device,
    pub(crate) queue: wgpu::Queue,
    pipeline: wgpu::RenderPipeline,
    /// Conversion pour les encodeurs ; absente des très vieilles cartes.
    nv12: Option<wgpu::ComputePipeline>,
    param_layout: wgpu::BindGroupLayout,
    texture_layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    blank: wgpu::TextureView,
    blank_group: wgpu::BindGroup,
    params: wgpu::Buffer,
    param_group: wgpu::BindGroup,
    scratch: Vec<u8>,
    in_flight: Arc<AtomicU32>,
}

impl Compositor {
    pub fn new(device: wgpu::Device, queue: wgpu::Queue) -> Self {
        let shader = device.create_shader_module(wgpu::include_wgsl!("shader.wgsl"));
        let param_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("params"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: true,
                    min_binding_size: wgpu::BufferSize::new(size_of::<Params>() as u64),
                },
                count: None,
            }],
        });
        let texture = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let texture_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("planes"),
            entries: &[
                texture(0),
                texture(1),
                texture(2),
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("compositor"),
            bind_group_layouts: &[Some(&param_layout), Some(&texture_layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("compositor"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: FORMAT,
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let nv12 = (device.limits().max_compute_workgroups_per_dimension > 0).then(|| {
            let module = device.create_shader_module(wgpu::include_wgsl!("nv12.wgsl"));
            device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("NV12"),
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            })
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let blank = device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("blank"),
                size: wgpu::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::R8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default());
        let blank_group = texture_group(&device, &texture_layout, &sampler, [&blank; 3]);
        let (params, param_group) = param_buffer(&device, &param_layout, 64);
        Self {
            device,
            queue,
            pipeline,
            nv12,
            param_layout,
            texture_layout,
            sampler,
            blank,
            blank_group,
            params,
            param_group,
            scratch: Vec::new(),
            in_flight: Arc::default(),
        }
    }

    pub fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    pub fn device(&self) -> &wgpu::Device {
        &self.device
    }

    /// Cette carte sait préparer des images pour un encodeur.
    pub fn can_encode(&self) -> bool {
        self.nv12.is_some()
    }

    /// Convertit une cible en NV12 dans `to`, dont la taille est déjà la bonne.
    pub(crate) fn pack_nv12(&self, encoder: &mut wgpu::CommandEncoder, target: &Target, to: &wgpu::Buffer) {
        let Some(pipeline) = &self.nv12 else { return };
        let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("NV12"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&target.view),
                },
                wgpu::BindGroupEntry { binding: 1, resource: to.as_entire_binding() },
            ],
        });
        let (width, height) = nv12_size(target.texture.width(), target.texture.height());
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &group, &[]);
        pass.dispatch_workgroups((width / 4).div_ceil(8), (height * 3 / 2).div_ceil(8), 1);
    }

    pub(crate) fn texture_group(&self, views: [Option<&wgpu::TextureView>; 3]) -> wgpu::BindGroup {
        let views = views.map(|v| v.unwrap_or(&self.blank));
        texture_group(&self.device, &self.texture_layout, &self.sampler, views)
    }

    pub fn create_target(&self, width: u32, height: u32) -> Target {
        let texture = self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("target"),
            size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = texture.create_view(&Default::default());
        let group = self.texture_group([Some(&view), None, None]);
        Target { texture, view, group }
    }

    /// Faux si le GPU n'a pas digéré les images précédentes : sauter celle-ci.
    pub fn ready(&self) -> bool {
        // Libère aussi les tampons d'envoi déjà consommés.
        let _ = self.device.poll(wgpu::PollType::Poll);
        self.in_flight.load(Acquire) < MAX_IN_FLIGHT
    }

    /// Rend chaque passe (cible + calques, du fond vers l'avant) en un seul envoi.
    pub fn render(&mut self, passes: &[(&Target, Vec<Draw>)]) {
        let count: usize = passes.iter().map(|p| p.1.len()).sum();
        let bytes = count as u64 * SLOT;
        if bytes > self.params.size() {
            let slots = (count as u64).next_power_of_two();
            (self.params, self.param_group) = param_buffer(&self.device, &self.param_layout, slots);
        }
        self.scratch.clear();
        for (target, draws) in passes {
            let size = [target.texture.width() as f32, target.texture.height() as f32];
            for draw in draws {
                let start = self.scratch.len();
                self.scratch.extend_from_slice(bytemuck::bytes_of(&params(draw, size)));
                self.scratch.resize(start + SLOT as usize, 0);
            }
        }
        if count > 0 {
            self.queue.write_buffer(&self.params, 0, &self.scratch);
        }

        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut slot = 0u32;
        for (target, draws) in passes {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("composite"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipeline);
            for draw in draws {
                let group = match &draw.fill {
                    Fill::Video { texture, .. } => &texture.group,
                    Fill::Target(t) => &t.group,
                    _ => &self.blank_group,
                };
                pass.set_bind_group(0, &self.param_group, &[slot * SLOT as u32]);
                pass.set_bind_group(1, group, &[]);
                pass.draw(0..4, 0..1);
                slot += 1;
            }
        }
        self.queue.submit([encoder.finish()]);
        self.in_flight.fetch_add(1, AcqRel);
        let in_flight = self.in_flight.clone();
        self.queue.on_submitted_work_done(move || {
            in_flight.fetch_sub(1, AcqRel);
        });
    }
}

fn params(d: &Draw, size: [f32; 2]) -> Params {
    let mut yuv = [[0.0; 4]; 3];
    let mut color = [0.0; 4];
    let mut seconds = 0.0;
    let mut turns = 0;
    let mode = match &d.fill {
        Fill::Video { texture, quarter_turns } => {
            yuv = texture.yuv;
            turns = *quarter_turns;
            match texture.key.2 {
                PixelLayout::Planar { .. } => 0.0,
                PixelLayout::Nv12 => 1.0,
                PixelLayout::Rgba => 2.0,
            }
        }
        Fill::Target(_) => 2.0,
        Fill::Bars { seconds: s } => {
            seconds = *s;
            3.0
        }
        Fill::Color(c) => {
            color = *c;
            4.0
        }
    };
    // Rotation horaire de l'image = rotation inverse des coordonnées de lecture.
    let rot = match turns % 4 {
        0 => [1.0, 0.0, 0.0, 1.0],
        1 => [0.0, 1.0, -1.0, 0.0],
        2 => [-1.0, 0.0, 0.0, -1.0],
        _ => [0.0, -1.0, 1.0, 0.0],
    };
    let rgb = |c: [u8; 3]| c.map(|v| v as f32 / 255.0);
    let shape = [d.rect.w * size[0], d.rect.h * size[1]];
    // Un cadre ou un arrondi ne peut pas dépasser la moitié de l'image.
    let most = shape[0].min(shape[1]) / 2.0;
    let [br, bg, bb] = rgb(d.frame.color);
    let (key, cbcr) = match d.key {
        Key::Off => ([0.0; 4], [0.0; 2]),
        Key::Chroma { color, tolerance, softness, spill } => {
            let [r, g, b] = rgb(color);
            let y = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            ([1.0, tolerance, softness, spill], [(b - y) / 1.8556, (r - y) / 1.5748])
        }
        Key::Luma { tolerance, softness } => ([2.0, tolerance, softness, 0.0], [0.0; 2]),
    };
    let (sin, cos) = d.adjust.hue.to_radians().sin_cos();
    let a = d.adjust;
    Params {
        rect: [d.rect.x, d.rect.y, d.rect.w, d.rect.h],
        crop: [d.crop.x, d.crop.y, d.crop.w, d.crop.h],
        rot,
        color,
        yuv,
        misc: [mode, d.opacity, seconds, 0.0],
        shape: [
            shape[0],
            shape[1],
            (d.frame.radius * size[1]).clamp(0.0, most),
            (d.frame.width * size[1]).clamp(0.0, most),
        ],
        border: [br, bg, bb, 1.0],
        adjust: [a.brightness, a.contrast, a.saturation, 1.0 / a.gamma.max(0.01)],
        key,
        chroma: [cbcr[0], cbcr[1], cos, sin],
    }
}

fn texture_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    sampler: &wgpu::Sampler,
    views: [&wgpu::TextureView; 3],
) -> wgpu::BindGroup {
    let view = |i: usize| wgpu::BindGroupEntry {
        binding: i as u32,
        resource: wgpu::BindingResource::TextureView(views[i]),
    };
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("planes"),
        layout,
        entries: &[
            view(0),
            view(1),
            view(2),
            wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::Sampler(sampler) },
        ],
    })
}

fn param_buffer(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    slots: u64,
) -> (wgpu::Buffer, wgpu::BindGroup) {
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("params"),
        size: slots * SLOT,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("params"),
        layout,
        entries: &[wgpu::BindGroupEntry {
            binding: 0,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &buffer,
                offset: 0,
                size: wgpu::BufferSize::new(size_of::<Params>() as u64),
            }),
        }],
    });
    (buffer, group)
}
