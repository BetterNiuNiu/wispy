//! Code-only counterpart. Not validated on a Mac; Windows cannot compile AppKit
//! without the Darwin std target. This is intentionally not a benchmark port.
use crate::{render::Renderer, Args};
use anyhow::{Context, Result};
use objc2::{rc::Retained, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEventMask, NSScreen,
    NSWindow, NSWindowCollectionBehavior, NSWindowOcclusionState, NSWindowStyleMask,
};
use objc2_core_graphics::kCGDesktopWindowLevel;
use objc2_foundation::{NSDate, NSDefaultRunLoopMode};
use raw_window_handle::{
    AppKitDisplayHandle, AppKitWindowHandle, RawDisplayHandle, RawWindowHandle,
};
use std::{
    ptr::NonNull,
    time::{Duration, Instant},
};

struct DesktopWindow {
    // Rust drops fields in declaration order: surface before its retained window.
    renderer: Renderer,
    window: Retained<NSWindow>,
    paused: bool,
}

pub fn run(args: Args) -> Result<()> {
    anyhow::ensure!(
        args.bench.is_none(),
        "macOS benchmark metrics are not implemented in this Windows spike"
    );
    let mtm = MainThreadMarker::new().context("AppKit must run on the main thread")?;
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    let screens = NSScreen::screens(mtm);
    let mut windows = Vec::new();
    for screen in screens.iter() {
        let rect = screen.frame();
        let scale = screen.backingScaleFactor();
        let size = [
            (rect.size.width * scale).round() as u32,
            (rect.size.height * scale).round() as u32,
        ];
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer_screen(
                NSWindow::alloc(mtm),
                rect,
                NSWindowStyleMask::Borderless,
                NSBackingStoreType::Buffered,
                false,
                Some(&screen),
            )
        };
        unsafe {
            window.setReleasedWhenClosed(false);
        }
        if !args.windowed {
            window.setLevel(kCGDesktopWindowLevel as isize);
        }
        window.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::IgnoresCycle,
        );
        window.setIgnoresMouseEvents(true);
        window.setOpaque(true);
        let view = window
            .contentView()
            .context("NSWindow has no content view")?;
        view.setWantsLayer(true);
        window.orderFrontRegardless();
        log::info!("screen rect={rect:?} backing scale={scale} pixels={size:?}");
        let raw = AppKitWindowHandle::new(NonNull::from(&*view).cast());
        let renderer = unsafe {
            Renderer::new(
                RawDisplayHandle::AppKit(AppKitDisplayHandle::new()),
                RawWindowHandle::AppKit(raw),
                size,
                args.layers,
                false,
                None,
                60.,
            )?
        };
        windows.push(DesktopWindow {
            renderer,
            window,
            paused: false,
        });
    }
    app.finishLaunching();
    let start = Instant::now();
    loop {
        if args
            .duration
            .is_some_and(|s| start.elapsed().as_secs_f64() >= s)
        {
            break;
        }
        // AppKit processes occlusion notifications while draining native events.
        while let Some(event) = app.nextEventMatchingMask_untilDate_inMode_dequeue(
            NSEventMask::Any,
            Some(&NSDate::distantPast()),
            unsafe { NSDefaultRunLoopMode },
            true,
        ) {
            app.sendEvent(&event);
        }
        let mut visible = false;
        for desktop in &mut windows {
            let paused = !args.no_pause
                && !desktop
                    .window
                    .occlusionState()
                    .contains(NSWindowOcclusionState::Visible);
            if paused != desktop.paused {
                log::info!(
                    "{}: NSWindow.occlusionState",
                    if paused { "pause" } else { "resume" }
                );
                desktop.paused = paused;
            }
            if !paused {
                visible = true;
                desktop
                    .renderer
                    .frame(start.elapsed().as_secs_f32(), false)?;
            }
        }
        if !visible {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    // Drop each Metal surface before closing/releasing the corresponding NSWindow.
    for desktop in windows {
        drop(desktop.renderer);
        unsafe {
            desktop.window.close();
        }
    }
    Ok(())
}
