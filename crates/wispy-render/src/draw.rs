use crate::Gpu;
use anyhow::{ensure, Result};
use std::sync::mpsc;
use wgpu::util::DeviceExt;
use wispy_anim::{Alpha, Chain, Motion, Wind};
use wispy_scene::{cover_fit, Package, Size};

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Effect {
    v: [[f32; 4]; 8],
}
struct Animated {
    motion: Motion,
    chain: Option<(Chain, usize)>,
    cursor: [f32; 2],
}
struct Timing {
    query: wgpu::QuerySet,
    resolve: wgpu::Buffer,
    read: wgpu::Buffer,
    tx: mpsc::SyncSender<bool>,
    rx: mpsc::Receiver<bool>,
    pending: bool,
    encoded: bool,
    ms: Option<f64>,
}
impl Timing {
    fn new(gpu: &Gpu) -> Option<Self> {
        if !gpu
            .device
            .features()
            .contains(wgpu::Features::TIMESTAMP_QUERY)
        {
            return None;
        }
        let query = gpu.device.create_query_set(&wgpu::QuerySetDescriptor {
            label: Some("GPU duration"),
            ty: wgpu::QueryType::Timestamp,
            count: 2,
        });
        let resolve = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 16,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let (tx, rx) = mpsc::sync_channel(1);
        Some(Self {
            query,
            resolve,
            read,
            tx,
            rx,
            pending: false,
            encoded: false,
            ms: None,
        })
    }
    fn poll(&mut self, gpu: &Gpu) {
        if !self.pending {
            return;
        }
        let _ = gpu.device.poll(wgpu::PollType::Poll);
        if let Ok(ok) = self.rx.try_recv() {
            if ok {
                let data = self.read.slice(..).get_mapped_range();
                let a = u64::from_le_bytes(data[0..8].try_into().unwrap());
                let b = u64::from_le_bytes(data[8..16].try_into().unwrap());
                self.ms = Some(
                    b.saturating_sub(a) as f64 * gpu.queue.get_timestamp_period() as f64 / 1e6,
                );
                drop(data);
                self.read.unmap();
            }
            self.pending = false;
        }
    }
}
pub(crate) struct Draw {
    globals: wgpu::Buffer,
    effects_buffer: wgpu::Buffer,
    nodes_buffer: wgpu::Buffer,
    effects: Vec<Effect>,
    animated: Vec<Animated>,
    nodes: Vec<[f32; 4]>,
    global_data: [[f32; 4]; 4],
    wind: Wind,
    previous_time: f64,
    bundle: wgpu::RenderBundle,
    clear: wgpu::Color,
    pub vram_bytes: u64,
    timing: Option<Timing>,
}
fn buffer(gpu: &Gpu, label: &str, bytes: &[u8], usage: wgpu::BufferUsages) -> wgpu::Buffer {
    gpu.device
        .create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some(label),
            contents: if bytes.is_empty() { &[0; 16] } else { bytes },
            usage,
        })
}
fn storage_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only: true },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}
fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    let mut e = storage_entry(binding);
    e.ty = wgpu::BindingType::Buffer {
        ty: wgpu::BufferBindingType::Uniform,
        has_dynamic_offset: false,
        min_binding_size: None,
    };
    e
}
fn image_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}
/// Crop transparent margins, retaining one texel for filtered alpha edges.
fn crop(image: &image::RgbaImage) -> (image::RgbaImage, [f32; 4]) {
    let (w, h) = image.dimensions();
    let mut bounds = [w, h, 0, 0];
    let mut any = false;
    for (x, y, p) in image.enumerate_pixels() {
        if p[3] != 0 {
            any = true;
            bounds[0] = bounds[0].min(x);
            bounds[1] = bounds[1].min(y);
            bounds[2] = bounds[2].max(x + 1);
            bounds[3] = bounds[3].max(y + 1);
        }
    }
    if !any {
        return (image::RgbaImage::new(1, 1), [0., 0., 1., 1.]);
    }
    let [x, y, r, b] = bounds;
    let x = x.saturating_sub(1);
    let y = y.saturating_sub(1);
    let cw = (r + 1).min(w) - x;
    let ch = (b + 1).min(h) - y;
    (
        image::imageops::crop_imm(image, x, y, cw, ch).to_image(),
        [
            -(x as f32) / cw as f32,
            -(y as f32) / ch as f32,
            w as f32 / cw as f32,
            h as f32 / ch as f32,
        ],
    )
}
fn texture(gpu: &Gpu, image: &image::RgbaImage, label: &str) -> (wgpu::TextureView, [f32; 4], u64) {
    let (mut image, uv) = crop(image);
    let levels = 32 - image.width().max(image.height()).leading_zeros();
    let t = gpu.device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d {
            width: image.width(),
            height: image.height(),
            depth_or_array_layers: 1,
        },
        mip_level_count: levels,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    let mut bytes = 0;
    for mip in 0..levels {
        bytes += image.width() as u64 * image.height() as u64 * 4;
        gpu.queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &t,
                mip_level: mip,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &image,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(image.width() * 4),
                rows_per_image: Some(image.height()),
            },
            wgpu::Extent3d {
                width: image.width(),
                height: image.height(),
                depth_or_array_layers: 1,
            },
        );
        if mip + 1 < levels {
            image = image::imageops::resize(
                &image,
                (image.width() / 2).max(1),
                (image.height() / 2).max(1),
                image::imageops::FilterType::Triangle,
            );
        }
    }
    (t.create_view(&Default::default()), uv, bytes)
}
impl Draw {
    pub fn new(
        gpu: &Gpu,
        package: &Package,
        size: [u32; 2],
        format: wgpu::TextureFormat,
    ) -> Result<Self> {
        ensure!(
            size.iter().all(|v| *v > 0 && *v <= 8192),
            "output dimensions must be 1..8192"
        );
        let selected = package.scene_for_screen(Size {
            width: size[0],
            height: size[1],
        })?;
        let scene = &selected;
        let canvas = [scene.canvas.width as f32, scene.canvas.height as f32];
        let fit = cover_fit(
            scene.canvas,
            Size {
                width: size[0],
                height: size[1],
            },
            scene.focus,
        )?;
        let global_data = [
            [0., canvas[0], canvas[1], 0.],
            [
                (fit.scale / size[0] as f64 * 2.) as f32,
                (-fit.scale / size[1] as f64 * 2.) as f32,
                (fit.x / size[0] as f64 * 2. - 1.) as f32,
                (1. - fit.y / size[1] as f64 * 2.) as f32,
            ],
            [0.; 4],
            [0.; 4],
        ];
        let mut warnings = Vec::new();
        let wind = scene.wind.validated(&mut warnings);
        let mut effects = Vec::new();
        let mut animated = Vec::new();
        let mut nodes = Vec::new();
        let mut ranges = Vec::new();
        let mut variants = vec![None; scene.layers.len()];
        let mut hidden = vec![false; scene.layers.len()];
        for (i, layer) in scene.layers.iter().enumerate() {
            let start = effects.len();
            let r = layer.rect;
            for b in &layer.behaviors {
                let motion = wispy_anim::parse(
                    &b.kind,
                    &b.params,
                    [r.x as f32, r.y as f32, r.w as f32, r.h as f32],
                    canvas,
                    &mut warnings,
                )?;
                let mut e = Effect { v: [[0.; 4]; 8] };
                let mut chain = None;
                match &motion {
                    Motion::Sway {
                        amplitude,
                        frequency,
                        seed,
                        ..
                    } => e.v[0] = [1., amplitude * canvas[0], *frequency, *seed as f32],
                    Motion::Spring {
                        segments,
                        stiffness,
                        damping,
                        gravity,
                        wind_response,
                        anchor,
                    } => {
                        let c = Chain::new(
                            *segments,
                            *stiffness,
                            *damping,
                            *gravity,
                            *wind_response,
                            anchor.clone(),
                        );
                        let offset = nodes.len();
                        nodes.resize(offset + c.node_count(), [0.; 4]);
                        e.v[0] = [2., offset as f32, *segments as f32, anchor.falloff];
                        e.v[1] = [
                            anchor.point[0],
                            anchor.point[1],
                            anchor.axis[0],
                            anchor.axis[1],
                        ];
                        e.v[2][0] = anchor.length;
                        chain = Some((c, offset));
                    }
                    Motion::Breathe {
                        period,
                        amount,
                        center,
                        radius,
                    } => {
                        e.v[0] = [3., *period, *amount, *radius];
                        e.v[1] = [center[0], center[1], 0., 0.];
                    }
                    Motion::Blink { variant, .. } => {
                        e.v[0][0] = 4.;
                        let v = scene.layers.iter().position(|l| l.id == *variant).unwrap();
                        variants[i] = Some(v);
                        hidden[v] = true;
                    }
                    Motion::Parallax {
                        strength,
                        smoothing,
                        idle_drift,
                    } => e.v[0] = [5., strength * canvas[0], *smoothing, idle_drift * canvas[0]],
                    Motion::Flow {
                        direction_deg,
                        speed,
                        scale,
                        distortion,
                    } => {
                        e.v[0] = [6., direction_deg.to_radians(), *speed, *scale];
                        e.v[1][0] = *distortion;
                    }
                    Motion::Particles {
                        kind,
                        count,
                        size,
                        speed,
                        wind_response,
                        layer_area,
                    } => {
                        e.v[0] = [7., *kind as f32, *count as f32, *wind_response];
                        e.v[1] = [size[0], size[1], speed[0], speed[1]];
                        e.v[2] = if *layer_area {
                            [r.x as f32, r.y as f32, r.w as f32, r.h as f32]
                        } else {
                            [0., 0., canvas[0], canvas[1]]
                        };
                        e.v[3][0] = effects.len() as f32;
                    }
                    Motion::Light {
                        mode,
                        color,
                        intensity,
                        period,
                    } => {
                        e.v[0] = [8., *mode as f32, *intensity, *period];
                        e.v[1] = [color[0], color[1], color[2], 0.];
                    }
                    Motion::Unknown => {}
                }
                effects.push(e);
                animated.push(Animated {
                    motion,
                    chain,
                    cursor: [0.; 2],
                });
            }
            ranges.push((start, effects.len() - start));
        }
        for w in warnings {
            log::warn!("{w}");
        }
        if effects.is_empty() {
            effects.push(Effect { v: [[0.; 4]; 8] });
        }
        if nodes.is_empty() {
            nodes.push([0.; 4]);
        }
        let globals = buffer(
            gpu,
            "clock and fit",
            bytemuck::cast_slice(&global_data),
            wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        );
        let effects_buffer = buffer(
            gpu,
            "behaviors",
            bytemuck::cast_slice(&effects),
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let nodes_buffer = buffer(
            gpu,
            "spring transforms",
            bytemuck::cast_slice(&nodes),
            wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
        );
        let global_layout = gpu
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("scene"),
                entries: &[uniform_entry(0), storage_entry(1), storage_entry(2)],
            });
        let global_group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &global_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: globals.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: effects_buffer.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: nodes_buffer.as_entire_binding(),
                },
            ],
        });
        let image_layout = gpu
            .device
            .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("layer"),
                entries: &[
                    uniform_entry(0),
                    image_entry(1),
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    storage_entry(3),
                    image_entry(4),
                ],
            });
        let sampler = gpu.device.create_sampler(&wgpu::SamplerDescriptor {
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        // Decode at load only. Drop all CPU pixels after weights and uploads.
        let decoded = scene
            .layers
            .iter()
            .map(|l| wispy_scene::decode_layer(&package.root, l))
            .collect::<Result<Vec<_>>>()?;
        let textures: Vec<_> = decoded
            .iter()
            .zip(&scene.layers)
            .map(|(im, l)| texture(gpu, im, &l.id))
            .collect();
        let shader = gpu
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("procedural animation"),
                source: wgpu::ShaderSource::Wgsl(include_str!("scene.wgsl").into()),
            });
        let layout = gpu
            .device
            .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: None,
                bind_group_layouts: &[&global_layout, &image_layout],
                push_constant_ranges: &[],
            });
        let attributes = wgpu::vertex_attr_array![0=>Float32x2,1=>Float32x2];
        let vertex_layouts = [wgpu::VertexBufferLayout {
            array_stride: 16,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &attributes,
        }];
        let make_pipeline = |particle: bool| {
            gpu.device
                .create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                    label: Some(if particle {
                        "instanced sprites"
                    } else {
                        "deformed layers"
                    }),
                    layout: Some(&layout),
                    vertex: wgpu::VertexState {
                        module: &shader,
                        entry_point: Some(if particle { "particle_vs" } else { "vs" }),
                        compilation_options: Default::default(),
                        buffers: if particle { &[] } else { &vertex_layouts },
                    },
                    fragment: Some(wgpu::FragmentState {
                        module: &shader,
                        entry_point: Some(if particle { "particle_fs" } else { "fs" }),
                        compilation_options: Default::default(),
                        targets: &[Some(wgpu::ColorTargetState {
                            format,
                            blend: Some(wgpu::BlendState::ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        })],
                    }),
                    primitive: wgpu::PrimitiveState::default(),
                    depth_stencil: None,
                    multisample: wgpu::MultisampleState::default(),
                    multiview: None,
                    cache: None,
                })
        };
        let pipeline = make_pipeline(false);
        let particles = make_pipeline(true);
        let mut encoder =
            gpu.device
                .create_render_bundle_encoder(&wgpu::RenderBundleEncoderDescriptor {
                    label: Some("prepared animation draws"),
                    color_formats: &[Some(format)],
                    depth_stencil: None,
                    sample_count: 1,
                    multiview: None,
                });
        encoder.set_bind_group(0, &global_group, &[]);
        let mut prepared = Vec::new();
        let mut vram_bytes = textures.iter().map(|t| t.2).sum::<u64>()
            + globals.size()
            + effects_buffer.size()
            + nodes_buffer.size();
        for (i, layer) in scene.layers.iter().enumerate() {
            if hidden[i] {
                continue;
            }
            let r = layer.rect;
            let image = &decoded[i];
            let (start, count) = ranges[i];
            // A blink can reveal pixels outside the open-eye alpha footprint.
            let union = variants[i].map(|variant| {
                let mut union = image.clone();
                for (dst, src) in union.pixels_mut().zip(decoded[variant].pixels()) {
                    dst[3] = dst[3].max(src[3]);
                }
                union
            });
            let mesh = wispy_anim::mesh(
                Alpha {
                    rgba: union.as_ref().unwrap_or(image),
                    width: r.w,
                    height: r.h,
                    origin: [r.x as f32, r.y as f32],
                },
                16.,
            );
            let vertices: Vec<_> = mesh
                .vertices
                .iter()
                .map(|v| [v.position[0], v.position[1], v.uv[0], v.uv[1]])
                .collect();
            let mut weights = Vec::with_capacity(vertices.len() * count.max(1));
            for vertex in &mesh.vertices {
                for a in &animated[start..start + count] {
                    weights.push(match &a.motion {
                        Motion::Sway { anchor, .. } | Motion::Spring { anchor, .. } => {
                            let pin = anchor
                                .pin_layer
                                .as_ref()
                                .and_then(|id| scene.layers.iter().position(|l| &l.id == id))
                                .map(|j| Alpha {
                                    rgba: &decoded[j],
                                    width: scene.layers[j].rect.w,
                                    height: scene.layers[j].rect.h,
                                    origin: [
                                        scene.layers[j].rect.x as f32,
                                        scene.layers[j].rect.y as f32,
                                    ],
                                });
                            wispy_anim::anchor_weight(vertex.position, anchor, pin)
                        }
                        Motion::Breathe { center, radius, .. } => {
                            wispy_anim::region_weight(vertex.position, *center, *radius, canvas)
                        }
                        _ => 0.,
                    });
                }
            }
            let v = buffer(
                gpu,
                "grid vertices",
                bytemuck::cast_slice(&vertices),
                wgpu::BufferUsages::VERTEX,
            );
            let ix = buffer(
                gpu,
                "alpha indices",
                bytemuck::cast_slice(&mesh.indices),
                wgpu::BufferUsages::INDEX,
            );
            let weight = buffer(
                gpu,
                "precomputed weights",
                bytemuck::cast_slice(&weights),
                wgpu::BufferUsages::STORAGE,
            );
            let variant = variants[i].unwrap_or(i);
            let layer_data = [
                [r.x as f32, r.y as f32, r.w as f32, r.h as f32],
                [start as f32, count as f32, layer.opacity, layer.depth],
                textures[i].1,
                textures[variant].1,
            ];
            let layer_buffer = buffer(
                gpu,
                "layer constants",
                bytemuck::cast_slice(&layer_data),
                wgpu::BufferUsages::UNIFORM,
            );
            let group = gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some(&layer.id),
                layout: &image_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: layer_buffer.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::TextureView(&textures[i].0),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: wgpu::BindingResource::Sampler(&sampler),
                    },
                    wgpu::BindGroupEntry {
                        binding: 3,
                        resource: weight.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 4,
                        resource: wgpu::BindingResource::TextureView(&textures[variant].0),
                    },
                ],
            });
            vram_bytes += v.size() + ix.size() + weight.size() + layer_buffer.size();
            prepared.push((v, ix, group, mesh.indices.len() as u32, start, count));
        }
        for (v, ix, group, index_count, start, count) in &prepared {
            encoder.set_pipeline(&pipeline);
            encoder.set_bind_group(1, group, &[]);
            encoder.set_vertex_buffer(0, v.slice(..));
            encoder.set_index_buffer(ix.slice(..), wgpu::IndexFormat::Uint32);
            encoder.draw_indexed(0..*index_count, 0, 0..1);
            for (j, a) in animated.iter().enumerate().skip(*start).take(*count) {
                if let Motion::Particles { count, .. } = a.motion {
                    encoder.set_pipeline(&particles);
                    encoder.draw(0..6, (j as u32) << 16..((j as u32) << 16) + count);
                }
            }
        }
        let bundle = encoder.finish(&wgpu::RenderBundleDescriptor {
            label: Some("layers and particles"),
        });
        let c = wispy_scene::background(scene)?;
        Ok(Self {
            globals,
            effects_buffer,
            nodes_buffer,
            effects,
            animated,
            nodes,
            global_data,
            wind,
            previous_time: 0.,
            bundle,
            clear: wgpu::Color {
                r: c[0],
                g: c[1],
                b: c[2],
                a: c[3],
            },
            vram_bytes,
            timing: Timing::new(gpu),
        })
    }
    pub fn gpu_ms(&self) -> Option<f64> {
        self.timing.as_ref().and_then(|t| t.ms)
    }
    pub fn encode(
        &mut self,
        gpu: &Gpu,
        view: &wgpu::TextureView,
        time: f32,
        cursor: [f32; 2],
    ) -> wgpu::CommandBuffer {
        let time = time as f64;
        let dt = (time - self.previous_time).max(0.) as f32;
        if time < self.previous_time {
            for a in &mut self.animated {
                a.cursor = [0.; 2];
            }
        }
        self.previous_time = time;
        self.global_data[0][0] = time as f32;
        self.global_data[2] = [
            self.wind.direction_deg.to_radians(),
            self.wind.strength,
            self.wind.gustiness,
            self.wind.speed,
        ];
        let w = self.wind.sample(time as f32, [0.; 2]);
        self.global_data[3] = [w[0], w[1], 0., 0.];
        for (i, a) in self.animated.iter_mut().enumerate() {
            if let Some((c, offset)) = &mut a.chain {
                c.advance(time, self.wind);
                c.write_offsets(time, &mut self.nodes[*offset..*offset + c.node_count()]);
            }
            match &a.motion {
                Motion::Blink {
                    interval,
                    duration,
                    double_chance,
                    ..
                } => {
                    self.effects[i].v[0][1] = wispy_anim::blink_alpha(
                        time as f32,
                        *interval,
                        *duration,
                        *double_chance,
                        i as u32,
                    )
                }
                Motion::Parallax { smoothing, .. } => {
                    let f = if *smoothing == 0. {
                        1.
                    } else {
                        1. - (-dt / smoothing).exp()
                    };
                    for (dst, input) in a.cursor.iter_mut().zip(cursor) {
                        *dst += (input - *dst) * f;
                    }
                    self.effects[i].v[1] = [a.cursor[0], a.cursor[1], 0., 0.];
                }
                _ => {}
            }
        }
        gpu.queue
            .write_buffer(&self.globals, 0, bytemuck::cast_slice(&self.global_data));
        gpu.queue
            .write_buffer(&self.effects_buffer, 0, bytemuck::cast_slice(&self.effects));
        gpu.queue
            .write_buffer(&self.nodes_buffer, 0, bytemuck::cast_slice(&self.nodes));
        if let Some(t) = &mut self.timing {
            t.poll(gpu);
            t.encoded = !t.pending;
        }
        let mut encoder = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("animated frame"),
            });
        {
            let timestamp_writes = self.timing.as_ref().filter(|t| t.encoded).map(|t| {
                wgpu::RenderPassTimestampWrites {
                    query_set: &t.query,
                    beginning_of_pass_write_index: Some(0),
                    end_of_pass_write_index: Some(1),
                }
            });
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("scene"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(self.clear),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes,
                occlusion_query_set: None,
            });
            pass.execute_bundles(std::iter::once(&self.bundle));
        }
        if let Some(t) = self.timing.as_ref().filter(|t| t.encoded) {
            encoder.resolve_query_set(&t.query, 0..2, &t.resolve, 0);
            encoder.copy_buffer_to_buffer(&t.resolve, 0, &t.read, 0, 16);
        }
        encoder.finish()
    }
    pub fn submitted(&mut self, _gpu: &Gpu) {
        if let Some(t) = self.timing.as_mut().filter(|t| t.encoded) {
            let tx = t.tx.clone();
            t.read
                .slice(..)
                .map_async(wgpu::MapMode::Read, move |result| {
                    let _ = tx.try_send(result.is_ok());
                });
            t.pending = true;
            t.encoded = false;
        }
    }
}
