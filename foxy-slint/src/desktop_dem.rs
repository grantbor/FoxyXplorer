//! Slint adapter for the shared Copernicus DEM scheduler. No GUI handles
//! cross worker threads; the only published image belongs to the current view.
use crate::{DesktopDemTick, DesktopWindow};
use foxy_core::map::xyz::{Camera, Viewport};
use foxy_services::dem::{self, LoadMode, Rendered, State, View, legend};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::{io, path::PathBuf, rc::Rc, sync::Arc, time::Instant};
use tokio::{runtime::Runtime, task::JoinHandle};

type LoadResult = Result<Option<Arc<Rendered>>, String>;

fn terrain_view(v: Viewport, c: Camera) -> Option<View> {
    let m = c.to_mercator()?;
    Some(View::new(m.cx, m.cy, m.scale, v.w as f32, v.h as f32))
}

fn rgba_image(rendered: &Rendered) -> Image {
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(rendered.width, rendered.height);
    buffer.make_mut_bytes().copy_from_slice(&rendered.rgba);
    Image::from_rgba8(buffer)
}

fn palette_rgba(row: u32) -> [u8; 4] {
    let [r, g, b] = dem::palette(1.0 - row.min(255) as f32 / 255.0);
    [r, g, b, 255]
}

fn palette_image() -> Image {
    #[cfg(not(target_os = "android"))]
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(1, 256);
    #[cfg(target_os = "android")]
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(256, 1);
    for (row, pixel) in buffer.make_mut_bytes().chunks_exact_mut(4).enumerate() {
        #[cfg(not(target_os = "android"))]
        pixel.copy_from_slice(&palette_rgba(row as u32));
        #[cfg(target_os = "android")]
        pixel.copy_from_slice(&palette_rgba(255 - row as u32));
    }
    Image::from_rgba8(buffer)
}

pub(crate) struct DemDisplay {
    state: State<Image>,
    runtime: Runtime,
    client: reqwest::Client,
    jobs: Vec<(u64, JoinHandle<LoadResult>)>,
    view: Option<View>,
    error: Option<String>,
    ticks: Rc<VecModel<DesktopDemTick>>,
    cache: Option<PathBuf>,
}

impl DemDisplay {
    #[cfg(not(target_os = "android"))]
    pub(crate) fn new(ui: &DesktopWindow) -> io::Result<Self> {
        Self::create(ui, None)
    }

    #[cfg(target_os = "android")]
    pub(crate) fn new(ui: &DesktopWindow, cache: PathBuf) -> io::Result<Self> {
        Self::create(ui, Some(cache))
    }

    fn create(ui: &DesktopWindow, cache: Option<PathBuf>) -> io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2)
            .enable_all().thread_name("foxy-desktop-dem").build()?;
        let ticks = Rc::new(VecModel::default());
        ui.set_dem_ticks(ticks.clone().into());
        ui.set_dem_palette(palette_image());
        #[cfg(not(target_os = "android"))]
        {
            ui.set_dem_legend_top(legend::LEGEND_TOP);
            ui.set_dem_legend_width(legend::LEGEND_WIDTH);
            ui.set_dem_legend_bar_width(legend::LEGEND_BAR_WIDTH);
        }
        Ok(Self {
            state: State::default(), runtime,
            client: foxy_services::online_tiles::client(option_env!("FOXY_APP_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"))),
            jobs: Vec::new(), view: None, error: None, ticks, cache,
        })
    }

    fn clear(ui: &DesktopWindow) {
        if ui.get_dem_ready() {
            ui.set_dem_ready(false);
            ui.set_dem_image(Image::default());
        }
        #[cfg(not(target_os = "android"))]
        if !ui.get_dem_elevation().as_str().is_empty() { ui.set_dem_elevation("".into()); }
    }

    /// Also used by Garmin's immediate camera presentation. No IO, image
    /// construction or task polling in the input callback.
    pub(crate) fn observe(&mut self, ui: &DesktopWindow, v: Viewport, c: Camera, refresh: bool) {
        let enabled = ui.get_show_dem();
        // Match Iced: enabling the layer starts the shared cache-first
        // scheduler. Its stationary-view delay still applies to HTTP.
        if self.state.enabled != enabled || (refresh && enabled) {
            self.state.set_enabled(enabled);
            self.view = None;
            self.error = None;
            Self::clear(ui);
        }
        if !enabled {
            if !ui.get_dem_status().as_str().is_empty() { ui.set_dem_status("".into()); }
            return;
        }
        let Some(view) = terrain_view(v,c) else {
            self.state.set_enabled(false);
            self.view = None;
            self.error = None;
            Self::clear(ui);
            if !ui.get_dem_status().as_str().is_empty() { ui.set_dem_status("".into()); }
            return;
        };
        if self.view != Some(view) {
            self.state.sync(view);
            self.view = Some(view);
            self.error = None;
            // Same policy as Iced: no old heights, colours or legend during
            // movement. An adaptive scale belongs to exactly one viewport.
            Self::clear(ui);
        }
    }

    pub(crate) fn update(&mut self, ui: &DesktopWindow, v: Viewport, c: Camera, refresh: bool) {
        self.observe(ui,v,c,refresh);
        // Poll even after disable: obsolete workers retain their slots until
        // blocking TIFF work actually finishes, as required by shared State.
        let mut i = 0;
        while i < self.jobs.len() {
            if !self.jobs[i].1.is_finished() { i += 1; continue; }
            let (generation, job) = self.jobs.swap_remove(i);
            let result = self.runtime.block_on(job)
                .unwrap_or_else(|e| Err(format!("DEM worker: {e}")));
            if let Some(error) = self.state.complete(generation, result, rgba_image) {
                eprintln!("[desktop-dem] {error}");
                self.error = Some(error);
            }
        }
        let Some(view) = self.view else { return; };
        if let Some((generation, view, mode)) = self.state.begin_if_ready(Instant::now()) {
            let cancel = self.state.cancellation(generation).expect("new DEM load has cancellation");
            let client = self.client.clone();
            let cache = self.cache.clone();
            let task = self.runtime.spawn(async move {
                match (mode, cache.as_deref()) {
                    (LoadMode::CacheOnly, Some(dir)) => dem::load_and_render_cached_in(dir, view, cancel).await,
                    (LoadMode::Network, Some(dir)) => dem::load_and_render_in(dir, view, client, cancel).await.map(Some),
                    (LoadMode::CacheOnly, None) => dem::load_and_render_cached(view, cancel).await,
                    (LoadMode::Network, None) => dem::load_and_render(view, client, cancel).await.map(Some),
                }
            });
            self.jobs.push((generation, task));
        }
        if let Some(ready) = self.state.visible(view) {
            if !ui.get_dem_ready() {
                ui.set_dem_image(ready.image.clone());
                #[cfg(not(target_os = "android"))]
                let ticks = {
                    let height = legend::legend_height(v.h as f32).unwrap_or(0.0);
                    ui.set_dem_legend_height(height);
                    legend::legend_ticks(ready.lower, ready.upper, height)
                };
                #[cfg(target_os = "android")]
                let ticks = legend::horizontal_ticks(ready.lower, ready.upper, (v.w as f32 - 80.0).max(0.0));
                self.ticks.set_vec(ticks
                    .into_iter().map(|(elevation, fraction)| DesktopDemTick {
                        fraction, text: legend::elevation_label(elevation, ready.upper - ready.lower).into(),
                    }).collect::<Vec<_>>());
                ui.set_dem_ready(true);
                println!("[desktop-dem] ready {}x{} {:.1}..{:.1} m", view.width, view.height, ready.lower, ready.upper);
            }
        }
        // Do not sample stale images or request disk/network IO on mouse move.
        #[cfg(not(target_os = "android"))]
        {
            let elevation = if ui.get_map_hover() {
                // The common service rounds logical dimensions to integer pixels.
                // Map the actual logical cursor into those rounded dimensions.
                let x = ui.get_map_mouse_x() * view.width as f32 / v.w as f32;
                let y = ui.get_map_mouse_y() * view.height as f32 / v.h as f32;
                let en = ui.get_english();
                self.state.elevation_at(view,(x,y)).map(|h| {
                    crate::desktop_i18n::text("status.elevation", en).replace("{height}", &format!("{h:.0}"))
                }).unwrap_or_else(|| crate::desktop_i18n::text("status.unavailable", en).to_owned())
            } else { String::new() };
            if ui.get_dem_elevation().as_str() != elevation.as_str() { ui.set_dem_elevation(elevation.into()); }
        }
        #[cfg(not(target_os = "android"))]
        let en = ui.get_english();
        #[cfg(target_os = "android")]
        let en = false;
        let status = if self.state.visible(view).is_some() { String::new() }
            else if let Some(error) = self.error.as_ref() {
                #[cfg(target_os = "android")]
                {
                    match error.as_str() {
                        "DEM pilot: zoom in to an area of at most four 1-degree tiles" =>
                            "DEM: увеличьте масштаб карты".into(),
                        "DEM pilot: viewport outside supported geographic limits" =>
                            "DEM: область вне диапазона покрытия".into(),
                        _ => format!("DEM: {error}"),
                    }
                }
                #[cfg(not(target_os = "android"))]
                { format!("DEM: {error}") }
            }
            else if self.state.is_loading() {
                if en { "DEM: loading elevation…".into() } else { "DEM: загрузка высот…".into() }
            } else {
                if en { "DEM: waiting for stationary view…".into() } else { "DEM: ожидание остановки карты…".into() }
            };
        if ui.get_dem_status().as_str() != status.as_str() { ui.set_dem_status(status.into()); }
    }
}

impl Drop for DemDisplay {
    fn drop(&mut self) {
        self.state.set_enabled(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terrain_uses_mercator_logical_pixels_not_dpi() {
        let camera = Camera::from_lat_lon(55.0,83.0,15.25).unwrap();
        let logical = Viewport::new(800.0,600.0,1.0).unwrap();
        let hidpi = Viewport::new(800.0,600.0,2.5).unwrap();
        let view = terrain_view(logical,camera).unwrap();
        let expected = camera.to_mercator().unwrap();
        assert_eq!(view, terrain_view(hidpi,camera).unwrap());
        assert_eq!((view.cx,view.cy,view.scale),(expected.cx,expected.cy,expected.scale));
        assert_eq!((view.width,view.height),(800,600));
        let mut moved = camera;
        moved.pan_by(20.0,-10.0);
        let next = terrain_view(logical,moved).unwrap();
        assert!((next.cx - view.cx + 20.0 * view.scale).abs() < 1e-7);
        assert!((next.cy - view.cy + 10.0 * view.scale).abs() < 1e-7);
    }

    #[test]
    fn palette_legend_has_shared_high_and_low_colors() {
        let [r,g,b] = dem::palette(1.0);
        assert_eq!(palette_rgba(0),[r,g,b,255]);
        let [r,g,b] = dem::palette(0.0);
        assert_eq!(palette_rgba(255),[r,g,b,255]);
        let [r,g,b] = dem::palette(1.0 - 127.0/255.0);
        assert_eq!(palette_rgba(127),[r,g,b,255]);
    }
}
