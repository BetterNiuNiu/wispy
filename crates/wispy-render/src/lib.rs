//! Shared DX12 context, replaceable layer meshes and pre-recorded draws.
//! The surface/bundle setup and presentation policy are carried over from embed60.
use anyhow::{ensure, Context, Result};
use raw_window_handle::{RawDisplayHandle, RawWindowHandle};
use wispy_scene::Package;
pub struct Gpu {
    pub instance: wgpu::Instance,
    adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub info: wgpu::AdapterInfo,
    pub composition: bool,
    lost: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl Gpu {
    pub fn is_lost(&self) -> bool {
        self.lost.load(std::sync::atomic::Ordering::Acquire)
    }
    pub fn new(composition: bool) -> Result<Self> {
        let mut options = wgpu::BackendOptions::default();
        options.dx12.presentation_system = if composition {
            wgpu_types::Dx12SwapchainKind::DxgiFromVisual
        } else {
            wgpu_types::Dx12SwapchainKind::DxgiFromHwnd
        };
        options.dx12.latency_waitable_object = wgpu_types::Dx12UseFrameLatencyWaitableObject::Wait;
        let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
            backends: wgpu::Backends::DX12,
            backend_options: options,
            flags: wgpu::InstanceFlags::from_build_config(),
            ..Default::default()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))?;
        let info = adapter.get_info();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("Wispy shared GPU"),
                required_features: adapter.features() & wgpu::Features::TIMESTAMP_QUERY,
                required_limits: wgpu::Limits {
                    max_texture_dimension_2d: 8192,
                    ..Default::default()
                },
                ..Default::default()
            }))?;
        let lost = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let notify = lost.clone();
        device.set_device_lost_callback(move |reason, message| {
            log::warn!("GPU device lost: {reason:?}: {message}");
            notify.store(true, std::sync::atomic::Ordering::Release);
        });
        Ok(Self {
            lost,
            instance,
            adapter,
            device,
            queue,
            info,
            composition,
        })
    }
}
mod draw;
mod preview;
use draw::Draw;
pub use preview::*;
pub struct Renderer {
    surface: wgpu::Surface<'static>,
    gpu: std::sync::Arc<Gpu>,
    config: wgpu::SurfaceConfiguration,
    draw: Draw,
}
impl Renderer {
    /// # Safety
    /// The message thread must keep both native handles alive until this renderer is dropped.
    pub unsafe fn new(
        gpu: std::sync::Arc<Gpu>,
        display: RawDisplayHandle,
        window: RawWindowHandle,
        size: [u32; 2],
        package: &Package,
    ) -> Result<Self> {
        let surface = gpu
            .instance
            .create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
                raw_display_handle: display,
                raw_window_handle: window,
            })?;
        let caps = surface.get_capabilities(&gpu.adapter);
        ensure!(
            caps.present_modes.contains(&wgpu::PresentMode::Fifo),
            "FIFO unsupported"
        );
        let format = caps
            .formats
            .iter()
            .copied()
            .find(|f| !f.is_srgb())
            .context("no UNORM surface")?;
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
        surface.configure(&gpu.device, &config);
        let draw = Draw::new(&gpu, package, size, format)?;
        log::info!(
            "shared adapter={} path={} output={}x{} FIFO latency=1",
            gpu.info.name,
            if gpu.composition {
                "DirectComposition"
            } else {
                "HWND"
            },
            size[0],
            size[1]
        );
        Ok(Self {
            surface,
            gpu,
            config,
            draw,
        })
    }
    pub fn vram_estimate_bytes(&self) -> u64 {
        self.draw.vram_bytes + self.config.width as u64 * self.config.height as u64 * 4 * 3
    }
    pub fn gpu_ms(&self) -> Option<f64> {
        self.draw.gpu_ms()
    }
    pub fn frame(&mut self, time: f32, cursor: [f32; 2]) -> Result<bool> {
        let frame = match self.surface.get_current_texture() {
            Ok(f) => f,
            Err(wgpu::SurfaceError::Timeout) => return Ok(false),
            Err(wgpu::SurfaceError::Outdated | wgpu::SurfaceError::Lost) => {
                self.surface.configure(&self.gpu.device, &self.config);
                return Ok(false);
            }
            Err(e) => return Err(e.into()),
        };
        let view = frame.texture.create_view(&Default::default());
        self.gpu
            .queue
            .submit(Some(self.draw.encode(&self.gpu, &view, time, cursor)));
        self.draw.submitted(&self.gpu);
        frame.present();
        Ok(true)
    }
}
