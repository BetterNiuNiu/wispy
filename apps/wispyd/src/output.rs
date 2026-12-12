use anyhow::Result;
use raw_window_handle::{
    RawDisplayHandle, RawWindowHandle, Win32WindowHandle, WindowsDisplayHandle,
};
use serde_json::{json, Value};
use std::{
    collections::VecDeque,
    num::NonZeroIsize,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::Instant,
};
use wispy_platform::{Display, Platform, Target};
use wispy_render::{Gpu, Renderer};
struct Metrics {
    frames: u64,
    errors: u64,
    intervals: VecDeque<(Instant, f64)>,
    failure: Option<String>,
    vram_bytes: u64,
    gpu_ms: VecDeque<(Instant, f64)>,
}
pub struct Output {
    pub display: Display,
    pub target: Target,
    pub wallpaper: Option<String>,
    pub hidden: Option<&'static str>,
    target_hz: f64,
    stop: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    metrics: Arc<Mutex<Metrics>>,
    worker: Option<JoinHandle<()>>,
}
impl Output {
    pub fn new(
        display: Display,
        target: Target,
        wallpaper: Option<String>,
        root: Option<PathBuf>,
        gpu: Option<Arc<Gpu>>,
        fps_cap: u32,
    ) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(AtomicBool::new(true));
        let metrics = Arc::new(Mutex::new(Metrics {
            frames: 0,
            errors: 0,
            intervals: VecDeque::with_capacity(16384),
            failure: None,
            vram_bytes: 0,
            gpu_ms: VecDeque::with_capacity(16384),
        }));
        let worker = if let (Some(root), Some(gpu)) = (root, gpu) {
            let stop = stop.clone();
            let pause = pause.clone();
            let metrics = metrics.clone();
            let d = display.clone();
            Some(
                std::thread::Builder::new()
                    .name(format!("monitor-{}", d.id))
                    .spawn(move || {
                        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                            || -> Result<()> {
                                let package = wispy_scene::Package::open(&root)?;
                                let window = Win32WindowHandle::new(
                                    NonZeroIsize::new(target.handle)
                                        .ok_or_else(|| anyhow::anyhow!("null target"))?,
                                );
                                let mut renderer = unsafe {
                                    Renderer::new(
                                        gpu,
                                        RawDisplayHandle::Windows(WindowsDisplayHandle::new()),
                                        RawWindowHandle::Win32(window),
                                        d.size,
                                        &package,
                                    )
                                }?;
                                drop(package);
                                metrics.lock().unwrap_or_else(|e| e.into_inner()).vram_bytes =
                                    renderer.vram_estimate_bytes();
                                let rate = if fps_cap == 0 {
                                    d.refresh_hz
                                } else {
                                    d.refresh_hz.min(fps_cap as f64)
                                };
                                let mut pacer = wispy_platform::Pacer::new(rate)?;
                                let mut animation_previous = Instant::now();
                                let mut animation_time = 0_f32;
                                let mut previous: Option<Instant> = None;
                                while !stop.load(Ordering::Acquire) {
                                    if pause.load(Ordering::Acquire) {
                                        animation_previous = Instant::now();
                                        previous = None;
                                        pacer.reset();
                                        std::thread::park_timeout(
                                            std::time::Duration::from_millis(250),
                                        );
                                        continue;
                                    }
                                    pacer.wait()?;
                                    if stop.load(Ordering::Acquire) || pause.load(Ordering::Acquire)
                                    {
                                        continue;
                                    }
                                    let current = Instant::now();
                                    animation_time +=
                                        (current - animation_previous).as_secs_f32().min(0.1);
                                    animation_previous = current;
                                    let presented = renderer
                                        .frame(animation_time, wispy_platform::cursor_offset(&d))?;
                                    let now = Instant::now();
                                    let mut m = metrics.lock().unwrap_or_else(|e| e.into_inner());
                                    if let Some(ms) = renderer.gpu_ms() {
                                        if m.gpu_ms.len() == m.gpu_ms.capacity() {
                                            m.gpu_ms.pop_front();
                                        }
                                        m.gpu_ms.push_back((now, ms));
                                    }
                                    if presented {
                                        m.frames += 1;
                                        if let Some(p) = previous {
                                            if m.intervals.len() == m.intervals.capacity() {
                                                m.intervals.pop_front();
                                            }
                                            m.intervals
                                                .push_back((now, (now - p).as_secs_f64() * 1000.));
                                        }
                                        previous = Some(now);
                                    } else {
                                        m.errors += 1;
                                    }
                                }
                                Ok(())
                            },
                        ));
                        let error = match outcome {
                            Ok(Ok(())) => None,
                            Ok(Err(e)) => Some(format!("{e:#}")),
                            Err(_) => Some("render thread panicked; output stopped".into()),
                        };
                        if let Some(e) = error {
                            log::error!("monitor {}: {}", d.id, e);
                            metrics.lock().unwrap_or_else(|e| e.into_inner()).failure = Some(e);
                        }
                    })?,
            )
        } else {
            None
        };
        let target_hz = if fps_cap == 0 {
            display.refresh_hz
        } else {
            display.refresh_hz.min(fps_cap as f64)
        };
        Ok(Self {
            display,
            target,
            target_hz,
            wallpaper,
            hidden: Some("starting"),
            stop,
            pause,
            metrics,
            worker,
        })
    }
    pub fn matches(&self, display: &Display, wallpaper: Option<&str>, fps_cap: u32) -> bool {
        let rate = if fps_cap == 0 {
            display.refresh_hz
        } else {
            display.refresh_hz.min(fps_cap as f64)
        };
        self.display.same_output(display)
            && self.wallpaper.as_deref() == wallpaper
            && self.target_hz == rate
            && self.target.handle != 0
    }
    pub fn visibility(&mut self, platform: &impl Platform, manual: bool, pause_when_hidden: bool) {
        self.hidden = if manual {
            Some("manual")
        } else if !self.target.embedded {
            Some("embedding_unavailable")
        } else if pause_when_hidden {
            platform.hidden_reason(self.target, &self.display)
        } else {
            None
        };
        self.pause.store(self.hidden.is_some(), Ordering::Release);
        if let Some(t) = &self.worker {
            t.thread().unpark();
        }
    }
    pub fn report(&self, since: Instant, seconds: f64, baseline: u64) -> Value {
        let m = self.metrics.lock().unwrap_or_else(|e| e.into_inner());
        let samples: Vec<f64> = m
            .intervals
            .iter()
            .filter(|(t, _)| *t >= since)
            .map(|(_, v)| *v)
            .collect();
        let n = m.frames.saturating_sub(baseline);
        let now = Instant::now();
        let window = now.duration_since(since).as_secs_f64().min(2.);
        let recent = m
            .intervals
            .iter()
            .filter(|(t, _)| now.duration_since(*t).as_secs_f64() <= window)
            .count();
        let recent_fps = if self.hidden.is_some() || window == 0. {
            0.
        } else {
            recent as f64 / window
        };
        json!({"recent_fps":recent_fps,"vram_estimate_bytes":(m.vram_bytes>0).then_some(m.vram_bytes),"gpu_ms":wispy_platform::stats::stats(&m.gpu_ms.iter().filter(|(t,_)|*t>=since).map(|(_,v)|*v).collect::<Vec<_>>()),"monitor":self.display.id,"key":self.display.key,"refresh_hz":self.display.refresh_hz,"target_hz":self.target_hz,"frames_presented":n,"measurement_seconds":seconds,"average_fps":if seconds>0.{n as f64/seconds}else{0.},"frame_interval_ms":wispy_platform::stats::stats(&samples),"dropped_frames":wispy_platform::stats::dropped(&samples,self.target_hz),"surface_errors":m.errors,"error":m.failure.as_ref().map(|message|wispy_ipc::ApiError::new(wispy_ipc::ErrorCode::RenderError,message)),"paused":self.hidden,"wallpaper":self.wallpaper,"embedded":self.target.embedded,"present_path":if self.target.composition{"DirectComposition"}else{"HWND"},"pacing":"FIFO + DXGI latency wait + QPC high-resolution timer","complete":self.target.embedded && self.worker.is_some() && m.failure.is_none() && self.hidden.is_none() && !samples.is_empty()})
    }
    pub fn frames(&self) -> u64 {
        self.metrics
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .frames
    }
    pub fn finished(&self) -> bool {
        self.worker.as_ref().is_some_and(|w| w.is_finished())
    }
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.worker.take() {
            t.thread().unpark();
            if t.join().is_err() {
                log::error!("monitor {} join panic", self.display.id);
            }
        }
    }
}
impl Drop for Output {
    fn drop(&mut self) {
        self.stop();
    }
}
