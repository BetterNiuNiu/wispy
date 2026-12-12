//! All scene resources and draw commands are created before entering the frame loop.
use anyhow::{Context, Result};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use wgpu::util::DeviceExt;

const MAX_GPU_SAMPLES: u32 = wgpu::QUERY_SET_MAX_QUERIES / 2;

pub struct Renderer {
    // Surface must be dropped before the UI thread destroys its HWND/NSView.
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    uniform: wgpu::Buffer,
    bundle: wgpu::RenderBundle,
    query: Option<wgpu::QuerySet>,
    query_used: u32,
    gpu_sample_stride: u64,
    measured_frames: u64,
    pub info: wgpu::AdapterInfo,
    pub path: String,
}

impl Renderer {
    /// # Safety
    /// Both raw handles must remain valid until this renderer has been dropped.
    pub unsafe fn new(
        display: RawDisplayHandle,
        window: RawWindowHandle,
        size: [u32; 2],
        layers: u32,
        composition: bool,
        bench_seconds: Option<f64>,
        refresh: f64,
    ) -> Result<Self> {
        let mut options = wgpu::BackendOptions::default();
        options.dx12.presentation_system = if composition {
            wgpu_types::Dx12SwapchainKind::DxgiFromVisual
        } else {
            wgpu_types::Dx12SwapchainKind::DxgiFromHwnd
        };
        options.dx12.latency_waitable_object = wgpu_types::Dx12UseFrameLatencyWaitableObject::Wait;
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: if cfg!(windows) {
                wgpu::Backends::DX12
            } else {
                wgpu::Backends::METAL
            },
            backend_options: options,
            // Validation is enabled in debug builds; benchmark release avoids its overhead.
            flags: wgpu::InstanceFlags::from_build_config(),
            ..Default::default()
        });
        let surface = instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_display_handle: display,
            raw_window_handle: window,
        })?;
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(&surface),
            force_fallback_adapter: false,
        }))?;
        let info = adapter.get_info();
        let timestamps =
            bench_seconds.is_some() && adapter.features().contains(wgpu::Features::TIMESTAMP_QUERY);
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("embed60"),
                required_features: if timestamps {
                    wgpu::Features::TIMESTAMP_QUERY
                } else {
                    wgpu::Features::empty()
                },
                required_limits: wgpu::Limits::default(),
                ..Default::default()
            }))?;
        let caps = surface.get_capabilities(&adapter);
        anyhow::ensure!(
            caps.present_modes.contains(&wgpu::PresentMode::Fifo),
            "FIFO unsupported"
        );
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| !f.is_srgb())
            .context("no UNORM surface format")?;
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size[0],
            height: size[1],
            present_mode: wgpu::PresentMode::Fifo,
            desired_maximum_frame_latency: 1,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
        };
        surface.configure(&device, &config);
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("time"),
            contents: bytemuck::cast_slice(&[0_f32; 4]),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let clock_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("clock"),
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
        let clock = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("clock"),
            layout: &clock_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let image_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("image"),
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
            ],
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("linear"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let mut images = Vec::with_capacity(layers as usize);
        // One reusable CPU allocation, all native-resolution texture uploads happen here.
        let mut pixels = vec![0_u8; size[0] as usize * size[1] as usize * 4];
        for layer in 0..layers {
            generate_texture(&mut pixels, size, layer);
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("procedural RGBA8 layer"),
                size: wgpu::Extent3d {
                    width: size[0],
                    height: size[1],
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
                texture.as_image_copy(),
                &pixels,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(size[0] * 4),
                    rows_per_image: Some(size[1]),
                },
                texture.size(),
            );
            let view = texture.create_view(&Default::default());
            images.push(device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("layer"),
                layout: &image_layout,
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
            }));
        }
        let vertices: Vec<[f32; 2]> = (0..64)
            .flat_map(|y| (0..64).map(move |x| [x as f32 / 63., y as f32 / 63.]))
            .collect();
        let indices: Vec<u16> = (0..63_u16)
            .flat_map(|y| {
                (0..63_u16).flat_map(move |x| {
                    let a = y * 64 + x;
                    [a, a + 64, a + 1, a + 1, a + 64, a + 65]
                })
            })
            .collect();
        let vb = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("64x64 vertices"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });
        let ib = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("grid indices"),
            contents: bytemuck::cast_slice(&indices),
            usage: wgpu::BufferUsages::INDEX,
        });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("wind + alpha"),
            source: wgpu::ShaderSource::Wgsl(include_str!("scene.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[&clock_layout, &image_layout],
            push_constant_ranges: &[],
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("straight alpha back to front"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[wgpu::VertexBufferLayout {
                    array_stride: 8,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x2],
                }],
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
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
        });
        let mut encoder =
            device.create_render_bundle_encoder(&wgpu::RenderBundleEncoderDescriptor {
                label: Some("all layer commands"),
                color_formats: &[Some(format)],
                depth_stencil: None,
                sample_count: 1,
                multiview: None,
            });
        encoder.set_pipeline(&pipeline);
        encoder.set_bind_group(0, &clock, &[]);
        encoder.set_vertex_buffer(0, vb.slice(..));
        encoder.set_index_buffer(ib.slice(..), wgpu::IndexFormat::Uint16);
        for (i, image) in images.iter().enumerate() {
            encoder.set_bind_group(1, image, &[]);
            encoder.draw_indexed(0..indices.len() as u32, 0, i as u32..i as u32 + 1);
        }
        let bundle = encoder.finish(&wgpu::RenderBundleDescriptor {
            label: Some("layers"),
        });
        let query = timestamps.then(|| {
            device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("GPU render pass times"),
                ty: wgpu::QueryType::Timestamp,
                count: MAX_GPU_SAMPLES * 2,
            })
        });
        let gpu_sample_stride =
            ((bench_seconds.unwrap_or(0.) * refresh * 1.25 / MAX_GPU_SAMPLES as f64).ceil() as u64)
                .max(1);
        let path = if cfg!(target_os = "macos") {
            "Metal"
        } else if composition {
            "DirectComposition"
        } else {
            "HWND"
        }
        .to_owned();
        log::info!("adapter={} backend={:?} path={} size={}x{} layers={} FIFO latency=1 timestamp_queries={}",
            info.name, info.backend, path, size[0], size[1], layers, timestamps);
        Ok(Self {
            surface,
            device,
            queue,
            config,
            uniform,
            bundle,
            query,
            query_used: 0,
            gpu_sample_stride,
            measured_frames: 0,
            info,
            path,
        })
    }

    pub fn frame(&mut self, seconds: f32, measure: bool) -> Result<bool> {
        let frame = match self.surface.get_current_texture() {
            Ok(f) => f,
            Err(wgpu::SurfaceError::Timeout) => return Ok(false),
            Err(wgpu::SurfaceError::Outdated | wgpu::SurfaceError::Lost) => {
                self.surface.configure(&self.device, &self.config);
                return Ok(false);
            }
            Err(e) => return Err(e.into()),
        };
        self.queue.write_buffer(
            &self.uniform,
            0,
            bytemuck::cast_slice(&[seconds, 0., 0., 0.]),
        );
        let view = frame.texture.create_view(&Default::default());
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("frame"),
            });
        let sample = measure
            && self.measured_frames.is_multiple_of(self.gpu_sample_stride)
            && self.query_used < MAX_GPU_SAMPLES * 2;
        let timestamps = if sample {
            self.query
                .as_ref()
                .map(|query| wgpu::RenderPassTimestampWrites {
                    query_set: query,
                    beginning_of_pass_write_index: Some(self.query_used),
                    end_of_pass_write_index: Some(self.query_used + 1),
                })
        } else {
            None
        };
        let recorded = timestamps.is_some();
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("layers"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    depth_slice: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color {
                            r: 0.015,
                            g: 0.025,
                            b: 0.05,
                            a: 1.,
                        }),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: timestamps,
                occlusion_query_set: None,
            });
            pass.execute_bundles(std::iter::once(&self.bundle));
        }
        self.queue.submit(std::iter::once(encoder.finish()));
        frame.present();
        if recorded {
            self.query_used += 2;
        }
        if measure {
            self.measured_frames += 1;
        }
        Ok(true)
    }

    /// Once, outside measurement; no per-frame map/readback or GPU synchronization.
    pub fn gpu_times(&self) -> Result<Vec<f64>> {
        let Some(query) = &self.query else {
            return Ok(vec![]);
        };
        if self.query_used == 0 {
            return Ok(vec![]);
        }
        let bytes = self.query_used as u64 * 8;
        let resolve = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: bytes,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.resolve_query_set(query, 0..self.query_used, &resolve, 0);
        encoder.copy_buffer_to_buffer(&resolve, 0, &readback, 0, bytes);
        self.queue.submit(Some(encoder.finish()));
        let (send, recv) = std::sync::mpsc::sync_channel(1);
        readback.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = send.send(r);
        });
        self.device.poll(wgpu::PollType::wait_indefinitely())?;
        recv.recv()??;
        let mapped = readback.slice(..).get_mapped_range();
        let period = self.queue.get_timestamp_period() as f64;
        let times = bytemuck::cast_slice::<u8, u64>(&mapped)
            .chunks_exact(2)
            .map(|p| p[1].saturating_sub(p[0]) as f64 * period / 1_000_000.)
            .collect();
        drop(mapped);
        readback.unmap();
        Ok(times)
    }
}

fn generate_texture(pixels: &mut [u8], size: [u32; 2], layer: u32) {
    let phase = layer as f32 * 2.399_963;
    let color = [
        phase.sin() * 0.35 + 0.6,
        (phase + 2.1).sin() * 0.35 + 0.6,
        (phase + 4.2).sin() * 0.35 + 0.6,
    ];
    for y in 0..size[1] {
        let v = y as f32 / size[1] as f32;
        let center = 0.5 + 0.22 * (v * 4. + phase).sin();
        for x in 0..size[0] {
            let u = x as f32 / size[0] as f32;
            let d = ((u - center) / 0.32).powi(2) + ((v - 0.55) / 0.55).powi(2);
            let alpha = ((1. - d).clamp(0., 1.) * 0.65 + 0.025) * 255.;
            let i = ((y * size[0] + x) * 4) as usize;
            pixels[i..i + 4].copy_from_slice(&[
                (color[0] * 255.) as u8,
                (color[1] * 255.) as u8,
                (color[2] * 255.) as u8,
                alpha as u8,
            ]);
        }
    }
}
