//! S1: isolated desktop Slint / CPU raster experiment. No production state.

mod scene;

use scene::{Camera, Viewport};
use slint::{ComponentHandle, Image, Rgba8Pixel, SharedPixelBuffer, Timer, TimerMode};
use std::{cell::Cell, rc::Rc, time::{Duration, Instant}};

slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    let perf = std::env::args().skip(1).any(|arg| arg == "--perf");
    let requested_backend = std::env::var("SLINT_BACKEND").unwrap_or_else(|_| "auto".into());
    println!("[slint-s1] Slint 1.19.1; {} {}; requested backend={requested_backend}",
        std::env::consts::OS, std::env::consts::ARCH);

    let ui = MainWindow::new()?;
    let camera = Rc::new(Cell::new(Camera::default()));

    let pan_camera = camera.clone();
    ui.on_pan_by(move |dx, dy| {
        let mut next = pan_camera.get();
        next.pan_by(f64::from(dx), f64::from(dy));
        pan_camera.set(next);
    });
    let zoom_camera = camera.clone();
    let weak = ui.as_weak();
    ui.on_zoom_at(move |x, y, delta| {
        let Some(ui) = weak.upgrade() else { return };
        let mut next = zoom_camera.get();
        next.zoom_at(
            f64::from(ui.get_viewport_width()), f64::from(ui.get_viewport_height()),
            f64::from(x), f64::from(y), f64::from(delta),
        );
        zoom_camera.set(next);
    });
    let reset_camera = camera.clone();
    ui.on_reset_view(move || reset_camera.set(Camera::default()));

    // S1 deliberately uses a single UI-thread timer. Coalesce input / resize events
    // and allocate a raster only when the camera or viewport has changed.
    // S2 will evaluate scheduling separately from the map tile pipeline.
    let timer = Timer::default();
    let weak = ui.as_weak();
    let mut previous = None;
    let mut frames = 0u64;
    timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
        let Some(ui) = weak.upgrade() else { return };
        let Some(viewport) = Viewport::new(
            f64::from(ui.get_viewport_width()), f64::from(ui.get_viewport_height()),
            f64::from(ui.window().scale_factor()),
        ) else { return };
        let current = camera.get();
        let key = (viewport, current);
        if previous == Some(key) {
            return;
        }
        let started = Instant::now();
        let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(viewport.width, viewport.height);
        scene::draw(pixels.make_mut_bytes(), viewport, current);
        let image = Image::from_rgba8_premultiplied(pixels);
        ui.set_raster_image(image);
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        previous = Some(key);
        frames += 1;
        let limited = if viewport.limited() { " (лимит буфера)" } else { "" };
        ui.set_frame_info(format!(
            "{}×{} px{} · DPI {:.2}× · Масштаб {:.2}× · CPU {:.2} мс · Кадр {}",
            viewport.width, viewport.height, limited, viewport.dpi, current.zoom, ms, frames,
        ).into());
        if frames == 1 || (perf && frames % 30 == 0) {
            println!(
                "[perf] slint-s1 frame={frames} logical={:.1}x{:.1} buffer={}x{} dpi={:.2} limited={} center={:.1},{:.1} zoom={:.3} cpu_ms={ms:.3}",
                viewport.logical_width, viewport.logical_height, viewport.width, viewport.height,
                viewport.dpi, viewport.limited(), current.x, current.y, current.zoom,
            );
        }
    });
    ui.run()?;
    drop(timer);
    Ok(())
}
