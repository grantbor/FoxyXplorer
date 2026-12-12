//! S2.1 / S3.7: local XYZ tiles plus an optional transparent geodata raster.
#[path = "../map.rs"]
mod map;
#[path = "../tile_cache.rs"]
mod tile_cache;
#[path = "../geometry.rs"]
mod geometry;
#[path = "../geometry_tiles.rs"]
mod geometry_tiles;
#[path = "../composite_tiles.rs"]
mod composite_tiles;

use geometry::{Geometry, DrawStats, Raster, MarkerSprites, MarkerKey, TrackCacheFrame};

use map::{Camera, ReplayMotion, TileId, Viewport, REPLAY_STEPS};
use tile_cache::{Cache, Source, Stats};
use slint::{ComponentHandle, Model, Timer, TimerMode, VecModel};
use std::{cell::{Cell, RefCell}, collections::HashMap, path::PathBuf, rc::Rc, time::{Duration, Instant}};

slint::include_modules!();

struct Options { root: PathBuf, source: Source, camera: Camera, perf: bool, perf_summary: bool, frame_probe: bool, data: Vec<PathBuf>, grids: Vec<PathBuf>, stress: Option<usize>, marker_sprites: bool, track_lod: bool, native_grid: bool, native_tracks: bool, cached_tracks: bool, native_markers: bool, tiled_lines: bool, tiled_grid_markers: bool, compact_line_tiles: bool, composited_tiles: bool, cold_line_cache: bool, multi_band_cache: bool, line_block_culling: bool, replay_motion: ReplayMotion, line_tile_size: geometry_tiles::TileSize, no_grid_markers: bool, fetch_missing: bool, allow_incomplete: bool }
fn options() -> Result<Option<Options>, String> {
    let mut root = dirs::cache_dir().map(|p| p.join("foxy"));
    let mut source = Source::Osm;
    let (mut lat, mut lon, mut zoom) = (54.888521, 83.065862, 13.0);
    let mut perf = false;
    let mut perf_summary = false;
    let mut frame_probe = false;
    let mut data = Vec::new();
    let mut grids = Vec::new();
    let mut stress = None;
    let mut marker_sprites = false;
    let mut track_lod = false;
    let mut native_grid = false;
    let mut native_tracks = false;
    let mut cached_tracks = false;
    let mut native_markers = false;
    let mut tiled_lines = false;
    let mut tiled_grid_markers = false;
    let mut compact_line_tiles = false;
    let mut composited_tiles = false;
    let mut cold_line_cache = false;
    let mut multi_band_cache = false;
    let mut line_block_culling = false;
    let mut replay_motion = ReplayMotion::Standard;
    let mut line_tile_size = None;
    let mut no_grid_markers = false;
    let mut fetch_missing = false;
    let mut allow_incomplete = false;
    let mut args = std::env::args_os().skip(1);
    let number = |arg: Option<std::ffi::OsString>, name: &str| -> Result<f64, String> {
        arg.and_then(|s| s.to_str().and_then(|s| s.parse().ok())).ok_or_else(|| format!("invalid {name}"))
    };
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                println!("slint-map [--cache FOXY_CACHE_ROOT] [--source osm|otm|s2|esri] [--center LAT LON] [--zoom 0..19] [--data FILE_OR_DIR]... [--grid FILE]... [--stress TRACK_VERTICES] [--marker-sprites] [--track-lod] [--native-grid] [--native-tracks] [--cached-tracks] [--native-markers] [--tiled-lines] [--tiled-grid-markers] [--compact-line-tiles] [--composited-tiles] [--cold-line-cache] [--wide-zoom-replay] [--multi-band-cache] [--line-block-culling] [--line-tile-size 512|256|128] [--no-grid-markers] [--fetch-missing] [--allow-incomplete] [--perf] [--frame-probe] [--perf-summary]");
                return Ok(None);
            }
            Some("--cache") => root = Some(args.next().map(PathBuf::from).ok_or("missing cache path")?),
            Some("--source") => source = args.next().and_then(|s| s.to_str().and_then(Source::parse)).ok_or("unknown source")?,
            Some("--center") => { lat = number(args.next(), "latitude")?; lon = number(args.next(), "longitude")?; }
            Some("--zoom") => zoom = number(args.next(), "zoom")?,
            Some("--data") => data.push(args.next().map(PathBuf::from).ok_or("missing data path")?),
            Some("--grid") => grids.push(args.next().map(PathBuf::from).ok_or("missing grid path")?),
            Some("--stress") => {
                let n: usize = args.next().and_then(|s| s.to_str().and_then(|s| s.parse().ok())).ok_or("invalid stress vertex count")?;
                if !(1_000..=1_000_000).contains(&n) || n % 1_000 != 0 {
                    return Err("--stress expects 1000..1000000, a multiple of 1000".into());
                }
                stress = Some(n);
            }
            Some("--marker-sprites") => marker_sprites = true,
            Some("--track-lod") => track_lod = true,
            Some("--native-grid") => native_grid = true,
            Some("--native-tracks") => native_tracks = true,
            Some("--cached-tracks") => cached_tracks = true,
            Some("--native-markers") => native_markers = true,
            Some("--tiled-lines") => tiled_lines = true,
            Some("--tiled-grid-markers") => tiled_grid_markers = true,
            Some("--compact-line-tiles") => compact_line_tiles = true,
            Some("--composited-tiles") => composited_tiles = true,
            Some("--cold-line-cache") => cold_line_cache = true,
            Some("--wide-zoom-replay") => replay_motion = ReplayMotion::WideZoom,
            Some("--multi-band-cache") => multi_band_cache = true,
            Some("--line-block-culling") => line_block_culling = true,
            Some("--line-tile-size") => {
                line_tile_size = Some(args.next().and_then(|s| s.to_str().and_then(geometry_tiles::TileSize::parse))
                    .ok_or("--line-tile-size expects 512, 256 or 128")?);
            }
            Some("--no-grid-markers") => no_grid_markers = true,
            Some("--fetch-missing") => fetch_missing = true,
            Some("--allow-incomplete") => allow_incomplete = true,
            Some("--perf") => perf = true,
            Some("--perf-summary") => { perf_summary = true; frame_probe = true; }
            Some("--frame-probe") => frame_probe = true,
            _ => return Err(format!("unknown argument {arg:?}; use --help")),
        }
    }
    if stress.is_some() && (!data.is_empty() || !grids.is_empty()) {
        return Err("--stress is a standalone fixture; do not combine with --data or --grid".into());
    }
    if tiled_grid_markers && (!tiled_lines || no_grid_markers) {
        return Err("--tiled-grid-markers requires --tiled-lines and conflicts with --no-grid-markers".into());
    }
    if composited_tiles && !(tiled_lines && tiled_grid_markers) {
        return Err("--composited-tiles requires --tiled-lines --tiled-grid-markers".into());
    }
    if replay_motion == ReplayMotion::WideZoom {
        if !tiled_lines || composited_tiles {
            return Err("--wide-zoom-replay requires --tiled-lines and conflicts with --composited-tiles".into());
        }
        // Keep the wide trajectory cold, including in multi-band mode.
        cold_line_cache = true;
    }
    if cold_line_cache && (!tiled_lines || composited_tiles) {
        return Err("--cold-line-cache requires --tiled-lines and conflicts with --composited-tiles".into());
    }
    if line_block_culling && (!tiled_lines || composited_tiles) {
        return Err("--line-block-culling requires --tiled-lines and conflicts with --composited-tiles".into());
    }
    if multi_band_cache && (!tiled_lines || composited_tiles) {
        return Err("--multi-band-cache requires --tiled-lines and conflicts with --composited-tiles".into());
    }
    if compact_line_tiles && !tiled_lines {
        return Err("--compact-line-tiles requires --tiled-lines".into());
    }
    if line_tile_size.is_some() && !tiled_lines {
        return Err("--line-tile-size requires --tiled-lines".into());
    }
    let line_tile_size = line_tile_size.unwrap_or_default();
    if !(0.0..=foxy_core::map::xyz::PROTOTYPE_MAX_ZOOM).contains(&zoom) { return Err("invalid coordinates or zoom".into()); }
    let camera = Camera::from_lat_lon(lat, lon, zoom).ok_or("invalid coordinates or zoom")?;
    let root = root.ok_or("no system cache directory; use --cache")?;
    if fetch_missing && !matches!(source, Source::Osm) {
        return Err("--fetch-missing is limited to OSM HOT in this experiment".into());
    }
    Ok(Some(Options { root, source, camera, perf, perf_summary, frame_probe, data, grids, stress, marker_sprites, track_lod,
        native_grid, native_tracks, cached_tracks, native_markers, tiled_lines, tiled_grid_markers, compact_line_tiles, composited_tiles, cold_line_cache, multi_band_cache, line_block_culling, replay_motion, line_tile_size, no_grid_markers, fetch_missing, allow_incomplete }))
}

/// Only small premultiplied images, shared by all markers of a given style.
/// Geometry::native_markers_blocker bounds the number of styles and rows.
#[derive(Default)]
struct MarkerImages {
    dpi_bits: Option<u32>,
    entries: HashMap<MarkerKey, slint::Image>,
    bytes: usize,
}
impl MarkerImages {
    fn prepare(&mut self, dpi: f32) {
        if self.dpi_bits != Some(dpi.to_bits()) {
            self.entries.clear();
            self.bytes = 0;
            self.dpi_bits = Some(dpi.to_bits());
        }
    }
    fn image(&mut self, key: MarkerKey, dpi: f32) -> Option<(slint::Image, bool)> {
        if let Some(image) = self.entries.get(&key) { return Some((image.clone(), true)); }
        let sprite = geometry::marker_sprite(key, dpi)?;
        let mut pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(sprite.width(), sprite.height());
        pixels.make_mut_bytes().copy_from_slice(sprite.data());
        let image = slint::Image::from_rgba8_premultiplied(pixels);
        self.bytes += sprite.data().len();
        self.entries.insert(key, image.clone());
        Some((image, false))
    }
    fn rows(&mut self, geometry: &Geometry, v: Viewport, c: Camera, r: Raster, stats: &mut DrawStats, grid_in_tiles: bool)
        -> Option<(Vec<usize>, Vec<MarkerImageView>)> {
        let dpi = r.sprite_dpi();
        self.prepare(dpi);
        let markers = if grid_in_tiles { geometry.native_markers_filtered(v,c,r,stats,true) }
            else { geometry.native_markers(v,c,r,stats) };
        let mut keys = Vec::with_capacity(markers.len());
        let mut rows = Vec::with_capacity(markers.len());
        for marker in markers {
            let (picture, hit) = self.image(marker.key, dpi)?;
            if hit { stats.sprite_hits += 1; } else { stats.sprite_builds += 1; }
            keys.push(marker.id);
            rows.push(MarkerImageView { left: marker.left, top: marker.top,
                marker_width: marker.width, marker_height: marker.height, picture });
        }
        stats.sprite_bytes = self.bytes;
        Some((keys, rows))
    }
}

#[derive(Clone, Copy)]
struct OverlaySample { allocation: f64, clear: f64, draw: f64, publish: f64, rasterized: bool, stats: DrawStats, line_tiles: Option<geometry_tiles::FrameStats>, composed: bool }

struct Coverage { base: Camera, viewport: Viewport, ids: Vec<TileId>, motion: ReplayMotion }
struct Preparation { coverage: Coverage, started: Instant }

struct Replay {
    base: Camera,
    viewport: Viewport,
    motion: ReplayMotion,
    zoom_min: f64,
    zoom_max: f64,
    last_xyz_level: Option<u8>,
    xyz_level_switches: usize,
    step: u32,
    started: Instant,
    initial: Stats,
    samples: Vec<f64>,
    incomplete: u32,
    geometry_enabled: bool,
    geometry_available: bool,
    marker_sprites: bool,
    track_lod: bool,
    native_grid: bool,
    native_tracks: bool,
    cached_tracks: bool,
    tiled_lines: bool,
    tiled_grid_markers: bool,
    no_grid_markers: bool,
    composited_tiles: bool,
    cold_line_cache: bool,
    composite_warm: Option<composite_tiles::Sample>,
    composite_samples: Vec<composite_tiles::Sample>,
    overlay_samples: Vec<f64>,
    overlay_phases: Vec<OverlaySample>,
    total_samples: Vec<f64>,
    max_draw: DrawStats,
    raster: Raster,
}

fn timings(samples: &mut [f64]) -> (f64, f64, f64) {
    if samples.is_empty() { return (0.0, 0.0, 0.0); }
    samples.sort_by(f64::total_cmp);
    let count = samples.len();
    (samples.iter().sum::<f64>() / count.max(1) as f64,
        samples.get((count.saturating_sub(1) * 95) / 100).copied().unwrap_or(0.0),
        samples.last().copied().unwrap_or(0.0))
}

// Only active during the same measured interval as Replay. A completed
// renderer callback is not a displayed frame: swap/presentation happens later.
struct ReplayFrames {
    started: Instant,
    published_step: u32,
    last_rendered_step: u32,
    distinct_steps: u32,
    pending: Option<(Instant, u32)>,
    last_start: Option<Instant>,
    render_ms: Vec<f64>,
    interval_ms: Vec<f64>,
}

impl ReplayFrames {
    fn new(started: Instant) -> Self {
        Self {
            started, published_step: 0, last_rendered_step: 0, distinct_steps: 0,
            pending: None, last_start: None,
            render_ms: Vec::with_capacity(REPLAY_STEPS as usize),
            interval_ms: Vec::with_capacity(REPLAY_STEPS as usize),
        }
    }

    fn before(&mut self, now: Instant) {
        self.pending = Some((now, self.published_step));
    }

    fn after(&mut self, now: Instant) {
        let Some((start, step)) = self.pending.take() else { return; };
        self.render_ms.push(now.duration_since(start).as_secs_f64() * 1000.0);
        if let Some(last) = self.last_start.replace(start) {
            self.interval_ms.push(start.duration_since(last).as_secs_f64() * 1000.0);
        }
        if step > self.last_rendered_step {
            self.distinct_steps += 1;
            self.last_rendered_step = step;
        }
    }

    fn report(self, end: Instant) {
        println!("[perf] slint-frame-probe {}", self.summary(end, true));
    }

    fn summary(mut self, end: Instant, include_elapsed: bool) -> String {
        let elapsed = end.duration_since(self.started).as_secs_f64();
        let elapsed_field = if include_elapsed { format!(" elapsed_s={elapsed:.3}") } else { String::new() };
        let frames = self.render_ms.len();
        let (render_mean, render_p95, render_max) = timings(&mut self.render_ms);
        let (interval_mean, interval_p95, interval_max) = timings(&mut self.interval_ms);
        // The last update may still be awaiting its first redraw at replay end.
        // Keep this unobserved tail separate from confirmed coalesced steps.
        format!("status={}{elapsed_field} rendered_frames={frames} rendered_fps={:.2} published_updates={} distinct_rendered_updates={} coalesced_before_last={} tail_updates={} repeat_or_initial_frames={} render_wall_mean_ms={render_mean:.3} render_wall_p95_ms={render_p95:.3} render_wall_max_ms={render_max:.3} frame_interval_mean_ms={interval_mean:.3} frame_interval_p95_ms={interval_p95:.3} frame_interval_max_ms={interval_max:.3}",
            if frames == 0 { "no-frames" } else { "ok" }, frames as f64 / elapsed.max(0.001),
            self.published_step, self.distinct_steps,
            self.last_rendered_step.saturating_sub(self.distinct_steps),
            self.published_step.saturating_sub(self.last_rendered_step),
            frames.saturating_sub(self.distinct_steps as usize))
    }
}

impl Replay {
    fn composite_fields(&self) -> String {
        let samples = &self.composite_samples;
        let warm = self.composite_warm.unwrap_or_default();
        let last = samples.last().copied().unwrap_or(warm);
        format!("composite_requested={} composite_updates={} composite_side=512 composite_warm_ms={:.3} composite_warm_builds={} composite_hits={} composite_builds={} composite_mean_baked={:.2} composite_mean_images={:.2} composite_cache_mib={:.2} composite_prepare_mean_ms={:.3} composite_lifetime_builds={} composite_lifetime_build_ms={:.3}",
            self.composited_tiles, samples.len(), warm.ms, warm.builds,
            samples.iter().map(|s|s.hits).sum::<usize>(), samples.iter().map(|s|s.builds).sum::<usize>(),
            samples.iter().map(|s|s.baked_rows).sum::<usize>() as f64/samples.len().max(1) as f64,
            samples.iter().map(|s|s.rows).sum::<usize>() as f64/samples.len().max(1) as f64,
            samples.iter().map(|s|s.bytes).max().unwrap_or(0).max(warm.bytes) as f64/1048576.0,
            samples.iter().map(|s|s.ms).sum::<f64>()/samples.len().max(1) as f64,
            last.lifetime_builds,last.lifetime_build_ms)
    }
    // Geometry-only cold replay statistics. Build counts include empty tile
    // entries. prepare_ms includes scene selection, tile generation and model
    // publication, not just rasterization.
    fn line_cache_fields(&self) -> Option<String> {
        let samples: Vec<_> = self.overlay_phases.iter().filter_map(|s| s.line_tiles).collect();
        let first = samples.first()?;
        let mut times: Vec<_> = samples.iter().map(|s| s.prepare_ms).collect();
        let (_, p95, max) = timings(&mut times);
        // The first sample is accounted for separately by line_first_ms.
        // Subsequent reference zoom changes can create or reuse a band.
        let (band_switches, band_switch_max_ms) = samples.windows(2)
            .filter(|pair| pair[0].reference_zoom != pair[1].reference_zoom)
            .fold((0usize, 0.0_f64), |(count, peak), pair| (count+1, peak.max(pair[1].prepare_ms)));
        Some(format!("line_cache={} line_first_ms={:.3} line_prepare_p95_ms={p95:.3} line_prepare_max_ms={max:.3} line_build_updates={} line_max_builds_per_update={} cpu_over_16ms={} line_band_switches={band_switches} line_band_switch_max_ms={band_switch_max_ms:.3} line_band_cache={} line_band_reuses={} line_peak_bands={} line_total_cache_mib={:.2} line_block_culling={} line_edges_tested={} line_edges_skipped={} line_build_work_ms={:.3}",
            if self.cold_line_cache { "cold" } else { "warm" }, first.prepare_ms,
            samples.iter().filter(|s| s.builds > 0).count(),
            samples.iter().map(|s| s.builds).max().unwrap_or(0),
            self.total_samples.iter().filter(|&&ms| ms > 16.0).count(),
            if first.multi_band { "multi" } else { "single" },
            samples.iter().filter(|s| s.band_reused).count(),
            samples.iter().map(|s| s.bands).max().unwrap_or(0),
            samples.iter().map(|s| s.total_bytes).max().unwrap_or(0) as f64 / 1048576.0,
            if first.block_culling { "on" } else { "off" },
            samples.iter().map(|s| s.tested_edges).sum::<u64>(),
            samples.iter().map(|s| s.skipped_edges).sum::<u64>(),
            samples.iter().filter(|s| s.builds>0).map(|s| s.ensure_ms).sum::<f64>()))
    }
    fn motion_fields(&self) -> String {
        format!("replay_path={} zoom_min={:.3} zoom_max={:.3} xyz_level_switches={}",
            self.motion.label(),self.zoom_min,self.zoom_max,self.xyz_level_switches)
    }
    // One copyable record for a complete measured pass. Do not mix warm-up
    // coverage with the measured interval or substitute zero FPS for an
    // unavailable rendering notifier. The verbose report remains available.
    fn compact_summary(mut self, end: Stats, ended: Instant, frames: Option<ReplayFrames>,
        requested_backend: &str, source: Source) -> String {
        let seconds = ended.duration_since(self.started).as_secs_f64();
        let count = self.samples.len();
        let (base_mean, _, _) = timings(&mut self.samples);
        let (overlay_mean, _, _) = timings(&mut self.overlay_samples);
        let (total_mean, total_p95, total_max) = timings(&mut self.total_samples);
        let (lat, lon) = self.base.lat_lon();
        let tile_samples: Vec<_> = self.overlay_phases.iter().filter_map(|s| s.line_tiles).collect();
        let rasterized = self.overlay_phases.iter().filter(|s| s.rasterized).count();
        let grid_markers = if self.no_grid_markers { "hidden" }
            else if self.tiled_grid_markers { "tiled" } else { "all" };
        let mode = if !self.geometry_enabled { "off" }
            else if rasterized > 0 && rasterized < self.overlay_phases.len() { "mixed-fallback" }
            else if rasterized > 0 { "raster" }
            else if !self.composite_samples.is_empty() { "xyz-composited" }
            else if !tile_samples.is_empty() { "line-tiles" }
            else if self.cached_tracks { "cached-tracks" }
            else if self.native_tracks { "native-tracks" } else { "raster" };
        let mut out = format!("[perf] slint-summary requested_backend={requested_backend:?} os={} source={} logical={:.1}x{:.1} dpi={:.2} center={lat:.6},{lon:.6} zoom={:.3} geometry={} mode={mode} grid_markers={grid_markers} updates={count} elapsed_s={seconds:.3} updates_per_s={:.2} cpu_base_mean_ms={base_mean:.3} overlay_mean_ms={overlay_mean:.3} total_mean_ms={total_mean:.3} total_p95_ms={total_p95:.3} total_max_ms={total_max:.3} max_vertices={} max_markers={} rasterized_updates={rasterized} incomplete_updates={} disk_reads={} disk_missing={} disk_invalid={} network_attempts={}",
            std::env::consts::OS, source.dir(), self.viewport.w, self.viewport.h, self.viewport.dpi,
            self.base.zoom, self.geometry_enabled, count as f64 / seconds.max(0.001),
            self.max_draw.vertices, self.max_draw.markers, self.incomplete,
            end.reads - self.initial.reads, end.missing - self.initial.missing,
            end.invalid - self.initial.invalid, end.net_attempts - self.initial.net_attempts);
        out.push(' ');
        out.push_str(&self.motion_fields());
        if let Some(first) = tile_samples.first() {
            let n = tile_samples.len() as f64;
            let full = tile_samples.iter().map(|s|s.full_quad_pixels).sum::<f64>();
            let shown = tile_samples.iter().map(|s|s.shown_quad_pixels).sum::<f64>();
            out.push_str(&format!(" side={} quads={} line_samples={} line_builds={} mean_images={:.2} shown_mean_mpix={:.3} full_mean_mpix={:.3} max_cache_mib={:.2} reference_zoom={:.3} line_prepare_mean_ms={:.3}",
                first.side, if first.compact { "compact" } else { "full" }, tile_samples.len(),
                tile_samples.iter().map(|s|s.builds).sum::<usize>(),
                tile_samples.iter().map(|s|s.rows as f64).sum::<f64>() / n,
                shown / n / 1e6, full / n / 1e6,
                tile_samples.iter().map(|s|s.bytes).max().unwrap_or(0) as f64 / 1048576.0,
                first.reference_zoom, tile_samples.iter().map(|s|s.prepare_ms).sum::<f64>() / n));
        }
        if let Some(fields) = self.line_cache_fields() { out.push(' '); out.push_str(&fields); }
        out.push_str(&format!(" max_track_drawn={} max_polygon_parts={}",
            self.overlay_phases.iter().map(|s|s.stats.track_drawn_vertices).max().unwrap_or(0),
            self.overlay_phases.iter().map(|s|s.stats.polygon_parts).max().unwrap_or(0)));
        if self.composited_tiles { out.push(' '); out.push_str(&self.composite_fields()); }
        if let Some(frames) = frames {
            out.push(' ');
            out.push_str(&frames.summary(ended, false));
        } else {
            out.push_str(" status=unavailable");
        }
        out
    }

    fn report(mut self, end: Stats) {
        println!("[perf] slint-replay motion {}", self.motion_fields());
        let seconds = self.started.elapsed().as_secs_f64();
        let count = self.samples.len();
        let (mean, p95, max) = timings(&mut self.samples);
        let (lat, lon) = self.base.lat_lon();
        println!("[perf] slint-s2 replay updates={count} elapsed_s={seconds:.3} updates_per_s={:.2} logical={:.1}x{:.1} dpi={:.2} center={lat:.6},{lon:.6} zoom={:.3} cpu_mean_ms={mean:.3} cpu_p95_ms={p95:.3} cpu_max_ms={max:.3} incomplete_updates={} disk_reads={} disk_loaded={} disk_missing={} disk_invalid={} worker_ms={:.3}",
            count as f64 / seconds.max(0.001), self.viewport.w, self.viewport.h, self.viewport.dpi, self.base.zoom,
            self.incomplete, end.reads - self.initial.reads, end.loaded - self.initial.loaded,
            end.missing - self.initial.missing, end.invalid - self.initial.invalid, end.worker_ms - self.initial.worker_ms);
        println!("[perf] slint-cache replay network_attempts={} network_loaded={}",
            end.net_attempts - self.initial.net_attempts, end.net_loaded - self.initial.net_loaded);
        if self.composited_tiles { println!("[perf] slint-s3 {}", self.composite_fields()); }
        if self.geometry_available {
            println!("[perf] slint-s3 diagnostic grid_markers={}",
                if self.no_grid_markers { "hidden" } else if self.tiled_grid_markers { "tiled" } else { "all" });
            let (gmean, gp95, gmax) = timings(&mut self.overlay_samples);
            let (tmean, tp95, tmax) = timings(&mut self.total_samples);
            let rasterized = self.overlay_phases.iter().filter(|s| s.rasterized).count();
            let native_markers = self.overlay_phases.len() - rasterized;
            let (buffer_w, buffer_h) = if rasterized > 0 { (self.raster.width, self.raster.height) } else { (0, 0) };
            let marker_mode = if native_markers > 0 {
                if rasterized > 0 { "mixed-fallback" } else { "slint-image" }
            } else if self.marker_sprites { "sprites" } else { "paths" };
            println!("[perf] slint-s3 replay geometry={} updates={count} elapsed_s={seconds:.3} updates_per_s={:.2} buffer={}x{} limited={} rasterized_updates={} max_parts={} max_vertices={} max_markers={} overlay_mean_ms={gmean:.3} overlay_p95_ms={gp95:.3} overlay_max_ms={gmax:.3} total_mean_ms={tmean:.3} total_p95_ms={tp95:.3} total_max_ms={tmax:.3} incomplete_updates={}",
                self.geometry_enabled, count as f64 / seconds.max(0.001), buffer_w, buffer_h,
                rasterized > 0 && self.raster.limited, rasterized, self.max_draw.parts, self.max_draw.vertices, self.max_draw.markers, self.incomplete);
            if !self.overlay_phases.is_empty() {
                let mut report = String::new();
                for (name, get) in [
                    ("allocate", (|s: &OverlaySample| s.allocation) as fn(&OverlaySample) -> f64),
                    ("clear", |s: &OverlaySample| s.clear),
                    ("draw", |s: &OverlaySample| s.draw),
                    ("publish", |s: &OverlaySample| s.publish),
                ] {
                    let mut values: Vec<f64> = self.overlay_phases.iter().map(get).collect();
                    let (mean, p95, max) = timings(&mut values);
                    report.push_str(&format!(" {name}_mean_ms={mean:.3} {name}_p95_ms={p95:.3} {name}_max_ms={max:.3}"));
                }
                println!("[perf] slint-s3 phases samples={} buffer={}x{} buffer_mib={:.2}{report}",
                    self.overlay_phases.len(), buffer_w, buffer_h,
                    f64::from(buffer_w) * f64::from(buffer_h) * 4.0 / 1048576.0);
                let mut categories = String::new();
                for (name, get) in [
                    ("tracks", (|s: &OverlaySample| s.stats.track_ms) as fn(&OverlaySample) -> f64),
                    ("polygons", |s: &OverlaySample| s.stats.polygon_ms),
                    ("grid_lines", |s: &OverlaySample| s.stats.grid_line_ms),
                    ("waypoint_markers", |s: &OverlaySample| s.stats.waypoint_ms),
                    ("grid_markers", |s: &OverlaySample| s.stats.grid_node_ms),
                ] {
                    let mut values: Vec<f64> = self.overlay_phases.iter().map(get).collect();
                    let (mean, p95, max) = timings(&mut values);
                    categories.push_str(&format!(" {name}_mean_ms={mean:.3} {name}_p95_ms={p95:.3} {name}_max_ms={max:.3}"));
                }
                println!("[perf] slint-s3 layers marker_mode={} max_waypoint_markers={} max_grid_markers={} sprite_hits={} sprite_builds={} sprite_fallbacks={} max_sprite_bytes={}{categories}",
                    marker_mode,
                    self.overlay_phases.iter().map(|s| s.stats.waypoint_markers).max().unwrap_or(0),
                    self.overlay_phases.iter().map(|s| s.stats.grid_markers).max().unwrap_or(0),
                    self.overlay_phases.iter().map(|s| s.stats.sprite_hits).sum::<usize>(),
                    self.overlay_phases.iter().map(|s| s.stats.sprite_builds).sum::<usize>(),
                    self.overlay_phases.iter().map(|s| s.stats.sprite_fallbacks).sum::<usize>(),
                    self.overlay_phases.iter().map(|s| s.stats.sprite_bytes).max().unwrap_or(0));
                // Vertex counts are per visible part (before pixel clipping),
                // summed over exactly the same overlay updates in both modes.
                let source_vertices: u64 = self.overlay_phases.iter().map(|s| s.stats.track_source_vertices as u64).sum();
                let drawn_vertices: u64 = self.overlay_phases.iter().map(|s| s.stats.track_drawn_vertices as u64).sum();
                let retained_pct = if source_vertices == 0 { 0.0 } else { 100.0 * drawn_vertices as f64 / source_vertices as f64 };
                let mut lod_values: Vec<f64> = self.overlay_phases.iter().map(|s| s.stats.track_lod_ms).collect();
                let (lod_mean, lod_p95, lod_max) = timings(&mut lod_values);
                println!("[perf] slint-s3 track_lod mode={} tolerance_px={:.2} source_vertices_sum={source_vertices} drawn_vertices_sum={drawn_vertices} retained_pct={retained_pct:.2} max_source_vertices={} max_drawn_vertices={} lod_mean_ms={lod_mean:.3} lod_p95_ms={lod_p95:.3} lod_max_ms={lod_max:.3}",
                    if self.track_lod { "simplified" } else { "full" },
                    if self.track_lod { geometry::TRACK_LOD_PX } else { 0.0 },
                    self.overlay_phases.iter().map(|s| s.stats.track_source_vertices).max().unwrap_or(0),
                    self.overlay_phases.iter().map(|s| s.stats.track_drawn_vertices).max().unwrap_or(0));
                let mut native_times: Vec<_> = self.overlay_phases.iter().map(|s| s.stats.native_grid_ms).collect();
                let (mean, p95, max) = timings(&mut native_times);
                println!("[perf] slint-s3 native_grid mode={} max_segments={} max_command_bytes={} prepare_mean_ms={mean:.3} prepare_p95_ms={p95:.3} prepare_max_ms={max:.3}",
                    if !self.composite_samples.is_empty() { "xyz-composited" } else if self.tiled_lines { "line-tiles" } else if self.native_grid { "slint-path" } else { "tiny-skia" },
                    self.overlay_phases.iter().map(|s| s.stats.native_grid_segments).max().unwrap_or(0),
                    self.overlay_phases.iter().map(|s| s.stats.native_grid_bytes).max().unwrap_or(0));
                let mut native_times: Vec<_> = self.overlay_phases.iter().map(|s| s.stats.native_tracks_ms).collect();
                let (mean, p95, max) = timings(&mut native_times);
                println!("[perf] slint-s3 native_tracks mode={} max_paths={} max_segments={} max_command_bytes={} prepare_mean_ms={mean:.3} prepare_p95_ms={p95:.3} prepare_max_ms={max:.3}",
                    if !self.composite_samples.is_empty() { "xyz-composited" } else if self.tiled_lines { "line-tiles" } else if self.cached_tracks { "cached-slint-path" } else if self.native_tracks { "slint-path" } else { "tiny-skia" },
                    self.overlay_phases.iter().map(|s| s.stats.native_tracks_paths).max().unwrap_or(0),
                    self.overlay_phases.iter().map(|s| s.stats.native_tracks_segments).max().unwrap_or(0),
                    self.overlay_phases.iter().map(|s| s.stats.native_tracks_bytes).max().unwrap_or(0));
                println!("[perf] slint-s3 track_cache mode={} hits={} rebuilds={} count_scope={}",
                    if self.tiled_lines { "off" } else if self.cached_tracks { "expanded-view" } else { "off" },
                    self.overlay_phases.iter().map(|s| s.stats.track_cache_hits).sum::<usize>(),
                    self.overlay_phases.iter().map(|s| s.stats.track_cache_rebuilds).sum::<usize>(),
                    if self.tiled_lines { "whole-tiled-scene" } else if self.cached_tracks { "cached-region" } else { "visible-parts" });
                let mut native_times: Vec<_> = self.overlay_phases.iter().filter(|s| !s.rasterized)
                    .map(|s| s.stats.native_markers_ms).collect();
                let (mean, p95, max) = timings(&mut native_times);
                println!("[perf] slint-s3 native_markers mode={marker_mode} native_updates={native_markers} max_images={} max_image_bytes={} reference={}x{} reference_limited={} prepare_mean_ms={mean:.3} prepare_p95_ms={p95:.3} prepare_max_ms={max:.3}",
                    self.overlay_phases.iter().filter(|s| !s.rasterized).map(|s| {
                        if self.tiled_grid_markers && (s.line_tiles.is_some() || s.composed) { s.stats.waypoint_markers }
                        else { s.stats.markers }
                    }).max().unwrap_or(0),
                    self.overlay_phases.iter().filter(|s| !s.rasterized).map(|s| s.stats.sprite_bytes).max().unwrap_or(0),
                    self.raster.width, self.raster.height, self.raster.limited);
                let tile_samples: Vec<_> = self.overlay_phases.iter().filter_map(|s| s.line_tiles).collect();
                let mut times: Vec<_> = tile_samples.iter().map(|s| s.prepare_ms).collect();
                let (mean,p95,max) = timings(&mut times);
                println!("[perf] slint-s3 line_tiles mode={} samples={} hits={} builds={} max_images={} max_entries={} max_cache_mib={:.2} reference_zoom={:.3} prepare_mean_ms={mean:.3} prepare_p95_ms={p95:.3} prepare_max_ms={max:.3}",
                    if self.tiled_lines && self.composite_samples.is_empty() { "cached-raster" } else { "off" }, tile_samples.len(),
                    tile_samples.iter().map(|s|s.hits).sum::<usize>(), tile_samples.iter().map(|s|s.builds).sum::<usize>(),
                    tile_samples.iter().map(|s|s.rows).max().unwrap_or(0), tile_samples.iter().map(|s|s.entries).max().unwrap_or(0),
                    tile_samples.iter().map(|s|s.bytes).max().unwrap_or(0) as f64/1048576.0,
                    tile_samples.first().map_or(0.0,|s|s.reference_zoom));
                if let Some(fields) = self.line_cache_fields() {
                    println!("[perf] slint-s3 line_cache {fields}");
                }
                if let Some(first) = tile_samples.first() {
                    let full = tile_samples.iter().map(|s|s.full_quad_pixels).sum::<f64>();
                    let shown = tile_samples.iter().map(|s|s.shown_quad_pixels).sum::<f64>();
                    let count = tile_samples.len() as f64;
                    let reduction = if full > 0.0 { (1.0-shown/full)*100.0 } else { 0.0 };
                    println!("[perf] slint-s3 line_tile_quads mode={} samples={} full_mean_mpix={:.3} shown_mean_mpix={:.3} reduction_pct={:.2} side={} mean_images={:.2}",
                        if first.compact { "compact" } else { "full" }, tile_samples.len(),
                        full/count/1e6,shown/count/1e6,reduction,first.side,
                        tile_samples.iter().map(|s|s.rows as f64).sum::<f64>()/count);
                }
            }
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Some(opts) = options().map_err(std::io::Error::other)? else { return Ok(()); };
    // Separate from the production cache even when --cache is overridden.
    let extra = dirs::cache_dir().map(|p| p.join("foxy-slint"))
        .unwrap_or_else(|| opts.root.join("slint-experiment"));
    if opts.fetch_missing && (opts.root == extra || std::fs::canonicalize(&opts.root).ok()
        .zip(std::fs::canonicalize(&extra).ok()).is_some_and(|(a, b)| a == b)) {
        return Err(std::io::Error::other("production and supplemental cache directories must differ").into());
    }
    println!("[slint-cache] supplemental={extra:?} online={} allow_incomplete={}", opts.fetch_missing, opts.allow_incomplete);
    let requested = std::env::var("SLINT_BACKEND").unwrap_or_else(|_| "auto".into());
    println!("[slint-s2] Slint 1.19.1; {} {}; requested backend={requested}; read-only {:?}; source={}",
        std::env::consts::OS, std::env::consts::ARCH, opts.root, opts.source.dir());
    let mut geometry = if let Some(n) = opts.stress {
        println!("[slint-s3] synthetic fixture track_vertices={n}; no imported files");
        Geometry::stress(opts.camera, n)?
    } else { Geometry::load(&opts.data, &opts.grids)? };
    if opts.stress.is_some() || !opts.data.is_empty() || !opts.grids.is_empty() {
        geometry.report();
        println!("[slint-s3] marker_mode={} track_lod={}", if opts.marker_sprites { "sprites" } else { "paths" }, if opts.track_lod { "simplified" } else { "full" });
        if !geometry.available() { eprintln!("[slint-s3] no drawable geometry in inputs"); }
    }
    // Diagnostic only: filter the in-memory scene before creating any
    // renderer or cache. Grid lines and ordinary waypoints are unchanged.
    let no_grid_markers = opts.no_grid_markers;
    if no_grid_markers {
        let removed = geometry.remove_grid_markers();
        println!("[slint-s3] diagnostic grid_markers=hidden removed={removed}");
    }
    // A mixed tile scene owns every static part. Disable native Path items
    // for this scene so the full raster fallback cannot omit any geometry.
    let mixed_tiled = opts.tiled_lines && geometry.has_polygon_parts();
    if mixed_tiled && opts.composited_tiles {
        return Err(std::io::Error::other("--composited-tiles is limited to linear scenes").into());
    }
    if mixed_tiled { println!("[slint-s3] mixed geometry: polygons, grid and tracks in transparent tiles"); }
    let native_grid = !mixed_tiled && opts.native_grid && geometry.native_grid_supported();
    if opts.native_grid && !native_grid && !mixed_tiled {
        eprintln!("[slint-s3] native grid exceeds vertex limit; keeping raster grid");
    }
    println!("[slint-s3] grid_mode={}", if native_grid { "slint-path" } else { "tiny-skia" });
    let native_tracks = if opts.native_tracks && !mixed_tiled {
        if let Some(reason) = geometry.native_tracks_blocker(native_grid) {
            eprintln!("[slint-s3] native tracks unavailable: {reason}; keeping raster tracks");
            false
        } else { true }
    } else { false };
    let cached_tracks = opts.cached_tracks && native_tracks;
    if opts.cached_tracks && !cached_tracks {
        eprintln!("[slint-s3] --cached-tracks requires a supported --native-tracks scene");
    }
    println!("[slint-s3] track_mode={}", if cached_tracks { "cached-slint-path" } else if native_tracks { "slint-path" } else { "tiny-skia" });
    let mut native_markers = if opts.native_markers {
        if let Some(reason) = geometry.native_markers_blocker(native_tracks || mixed_tiled) {
            eprintln!("[slint-s3] native markers unavailable: {reason}; keeping raster markers");
            false
        } else { true }
    } else { false };
    println!("[slint-s3] marker_image_mode={}", if native_markers { "slint-image" } else { "raster" });
    let tiled_lines = opts.tiled_lines;
    let composited_tiles = opts.composited_tiles;
    let tiled_grid_markers = opts.tiled_grid_markers;
    if tiled_lines && !(native_markers && (mixed_tiled || (native_grid && native_tracks))) {
        return Err(std::io::Error::other("--tiled-lines requires supported native markers and, for linear scenes, native grid/tracks").into());
    }
    if tiled_lines { println!("[slint-s3] line_tile_mode=cached-raster side={} zoom_radius=0.25 grid_markers={} quads={}",
        opts.line_tile_size.pixels(),
        if tiled_grid_markers { "tiled" } else { "native" },
        if opts.compact_line_tiles { "compact" } else { "full" }); }
    if composited_tiles { println!("[slint-s3] composite mode=xyz-composited side=512 cache_capacity=128"); }
    let has_geometry = geometry.available();
    let ui = TileWindow::new()?;
    // Opt-in observation only: the notifier never changes UI properties or
    // requests additional redraws, and owns no strong reference to the window.
    let frame_probe = Rc::new(RefCell::new(None::<ReplayFrames>));
    let frame_probe_enabled = if opts.frame_probe {
        let probe = frame_probe.clone();
        match ui.window().set_rendering_notifier(move |state, _api| {
            let mut active = probe.borrow_mut();
            let Some(sample) = active.as_mut() else { return; };
            match state {
                slint::RenderingState::BeforeRendering => sample.before(Instant::now()),
                slint::RenderingState::AfterRendering => sample.after(Instant::now()),
                slint::RenderingState::RenderingTeardown => sample.pending = None,
                _ => {}
            }
        }) {
            Ok(()) => {
                println!("[slint-frame-probe] enabled (before presentation)");
                true
            }
            Err(error) => {
                eprintln!("[slint-frame-probe] unavailable: {error:?}; ordinary replay remains available");
                false
            }
        }
    } else { false };
    ui.set_geometry_available(has_geometry);
    ui.set_native_grid(native_grid);
    ui.set_native_tracks(native_tracks);
    ui.set_cached_tracks(cached_tracks);
    ui.set_native_markers(native_markers);
    let (min_z, max_z) = opts.source.zoom_bounds();
    let source_info = format!("{} · {}", opts.source.dir(), if opts.fetch_missing { "догрузка при просмотре" } else { "только кеш" });
    ui.set_source_info(source_info.clone().into());
    ui.set_attribution(opts.source.attribution().into());
    let primary = opts.root.clone();
    let source = opts.source;
    let mut cache = Cache::new(opts.root, extra.clone(), source, opts.fetch_missing)?;
    let allow_incomplete = opts.allow_incomplete;
    let camera = Rc::new(Cell::new(opts.camera));
    let replay_requested = Rc::new(Cell::new(false));
    let replay_active = Rc::new(Cell::new(false));
    let pan_camera = camera.clone();
    let active = replay_active.clone();
    ui.on_pan_by(move |dx, dy| {
        if active.get() { return; }
        let mut c = pan_camera.get();
        c.pan_by(f64::from(dx), f64::from(dy));
        pan_camera.set(c);
    });
    let zoom_camera = camera.clone();
    let active = replay_active.clone();
    let weak = ui.as_weak();
    ui.on_zoom_at(move |x, y, d| {
        if active.get() { return; }
        let Some(ui) = weak.upgrade() else { return; };
        let Some(v) = Viewport::new(f64::from(ui.get_viewport_width()), f64::from(ui.get_viewport_height()), f64::from(ui.window().scale_factor())) else { return; };
        let mut c = zoom_camera.get();
        c.zoom_at_with_max(v, f64::from(x), f64::from(y), f64::from(d), foxy_core::map::xyz::PROTOTYPE_MAX_ZOOM);
        zoom_camera.set(c);
    });
    let reset_camera = camera.clone();
    let active = replay_active.clone();
    let initial_camera = opts.camera;
    ui.on_reset_view(move || { if !active.get() { reset_camera.set(initial_camera); } });
    let replay_button_request = replay_requested.clone();
    ui.on_run_replay(move || replay_button_request.set(true));
    let gap_requested = Rc::new(Cell::new(false));
    let gap_button = gap_requested.clone();
    ui.on_show_gap(move || gap_button.set(true));
    let model = Rc::new(VecModel::<TileView>::default());
    ui.set_tiles(model.clone().into());
    let track_model = Rc::new(VecModel::<TrackPathView>::default());
    ui.set_track_paths(track_model.clone().into());
    let mut shown_track_ids = Vec::<usize>::new();
    let mut track_cache: Option<TrackCacheFrame> = None;
    let marker_model = Rc::new(VecModel::<MarkerImageView>::default());
    ui.set_marker_images(marker_model.clone().into());
    let mut shown_marker_ids = Vec::<usize>::new();
    let mut marker_images = MarkerImages::default();
    let line_model = Rc::new(VecModel::<TileView>::default());
    ui.set_line_tiles(line_model.clone().into());
    let mut line_cache = geometry_tiles::LineTiles::new(tiled_grid_markers, opts.compact_line_tiles, opts.line_tile_size)
        .with_multi_band(opts.multi_band_cache)
        .with_block_culling(opts.line_block_culling);
    let mut shown_line_ids = Vec::<geometry_tiles::Id>::new();
    let mut showing_line_tiles = false;
    let mut composite_cache = composite_tiles::CompositeTiles::default();
    let mut showing_composed = false;
    let mut composite_error = None;
    let mut line_error = None;

    let timer = Timer::default();
    let weak = ui.as_weak();
    let perf = opts.perf;
    let perf_summary = opts.perf_summary;
    let cold_line_cache = opts.cold_line_cache;
    let replay_motion = opts.replay_motion;
    let mut previous = None;
    let mut previous_overlay = None;
    let mut draw_stats = DrawStats::default();
    let marker_sprites = opts.marker_sprites;
    let track_lod = opts.track_lod;
    let mut sprites = MarkerSprites::default();
    let mut tiles = Vec::new();
    let mut tile_zoom = 0;
    let mut shown_ids = Vec::<TileId>::new();
    let mut frames = 0u64;
    let mut replay: Option<Replay> = None;
    let mut preparing: Option<Preparation> = None;
    let mut gaps: Option<Coverage> = None;
    // Clicking a gap temporarily changes the view. Autotest returns to the
    // exact original failed replay centre (provided viewport is unchanged).
    let mut return_base: Option<(Camera, Viewport)> = None;
    timer.start(TimerMode::Repeated, Duration::from_millis(16), move || {
        let Some(ui) = weak.upgrade() else { return; };
        let Some(v) = Viewport::new(f64::from(ui.get_viewport_width()), f64::from(ui.get_viewport_height()), f64::from(ui.window().scale_factor())) else { return; };
        let changed_tiles = cache.poll();
        if gap_requested.replace(false) && replay.is_none() && preparing.is_none() {
            if let Some(plan) = &gaps {
                if plan.viewport == v {
                    if let Some(c) = map::gap_view(plan.base, v, min_z, max_z, plan.motion, |id| !cache.ready(id)) {
                        return_base = Some((plan.base, v));
                        camera.set(c);
                        previous = None;
                    }
                } else { gaps = None; ui.set_gap_available(false); }
            }
        }
        if replay_requested.replace(false) && replay.is_none() && preparing.is_none() {
            let base = return_base.take().filter(|(_, viewport)| *viewport == v).map_or(camera.get(), |(base, _)| base);
            let ids = map::replay_coverage(base, v, min_z, max_z, replay_motion);
            if ids.len() > tile_cache::MAX_ENTRIES {
                eprintln!("[slint-cache] replay needs {} distinct tiles, capacity={}; reduce viewport or choose integer zoom",
                    ids.len(), tile_cache::MAX_ENTRIES);
                ui.set_frame_info("Автотест: область превышает ёмкость кеша. Уменьшите окно или выберите целый зум.".into());
                return;
            }
            camera.set(base);
            gaps = None;
            ui.set_gap_available(false);
            replay_active.set(true);
            ui.set_replay_running(true);
            ui.set_preparing(true);
            ui.set_source_info(source_info.clone().into());
            cache.forget_missing();
            preparing = Some(Preparation { coverage: Coverage { base, viewport: v, ids, motion: replay_motion }, started: Instant::now() });
        }
        if preparing.as_ref().is_some_and(|p| p.coverage.viewport != v) {
            preparing = None;
            replay_active.set(false);
            ui.set_replay_running(false);
            ui.set_preparing(false);
            previous = None;
            println!("[slint-cache] preparation cancelled: viewport/DPI changed");
        }
        if let Some(p) = &preparing {
            // Preload only from disk. No HTTP, even if --fetch-missing is on.
            cache.update(&p.coverage.ids, false);
            let ready = p.coverage.ids.iter().filter(|&&id| cache.ready(id)).count();
            let checked = p.coverage.ids.iter().filter(|&&id| cache.known(id)).count();
            let total = p.coverage.ids.len();
            ui.set_frame_info(format!("Подготовка кеша: {checked}/{total} проверено, {ready} загружено").into());
            if (checked < total || cache.pending() != 0) && !cache.disconnected { return; }
            let p = preparing.take().expect("active preparation");
            ui.set_preparing(false);
            println!("[slint-cache] coverage required={total} ready={ready} missing={} prepare_s={:.3} network_attempts_total={} network_loaded_total={}",
                total - ready, p.started.elapsed().as_secs_f64(), cache.stats.net_attempts, cache.stats.net_loaded);
            if ready != total || cache.disconnected {
                for &id in &p.coverage.ids {
                    if !cache.ready(id) { println!("[slint-cache] gap {:?}; primary={:?}; supplemental={:?}",
                        id, source.path(&primary, id), source.path(&extra, id)); }
                }
                if !allow_incomplete || cache.disconnected {
                    replay_active.set(false);
                    ui.set_replay_running(false);
                    ui.set_gap_available(!cache.disconnected);
                    ui.set_source_info(format!("{} · пробелов автотеста: {}", source.dir(), total - ready).into());
                    gaps = Some(p.coverage);
                    previous = None;
                    return;
                }
            }
            let mut composite_warm = None;
            if tiled_lines && has_geometry && ui.get_geometry_visible() {
                if !native_markers {
                    replay_active.set(false);
                    ui.set_replay_running(false);
                    println!("[perf] slint-s3 replay cancelled: native marker mode unavailable");
                    return;
                }
                // Warm mode preloads geometry; cold mode measures a fresh
                // line cache from the first update, with XYZ coverage warm.
                let warm_result = if composited_tiles {
                    // The initial experiment only covers one XYZ level with
                    // all base tiles present and a camera close to that level.
                    let level_ok = p.coverage.ids.first().is_some_and(|id| {
                        (0..=REPLAY_STEPS).all(|step| {
                            composite_tiles::supported(v,p.coverage.motion.camera(p.coverage.base,v,step),id.z)
                        })
                    });
                    if !level_ok { Err("composite replay requires one nearby XYZ level and sufficient 512px resolution") }
                    else { composite_cache.ensure(&geometry,&cache,&p.coverage.ids,track_lod)
                        .map(|sample| { composite_warm=Some(sample); }) }
                } else if cold_line_cache { Ok(()) }
                else { line_cache.warm_replay(&geometry,v,p.coverage.base,track_lod) };
                if let Err(reason) = warm_result {
                    eprintln!("[slint-s3] line tile replay cancelled: {reason}");
                    replay_active.set(false);
                    ui.set_replay_running(false);
                    ui.set_frame_info(format!("Line tile replay cancelled: {reason}").into());
                    previous = None;
                    return;
                }
            }
            if !perf_summary {
                println!("[perf] slint-replay begin steps={REPLAY_STEPS} geometry={} tiled_lines={tiled_lines} grid_markers={} replay_path={}",
                    has_geometry && ui.get_geometry_visible(),
                    if no_grid_markers { "hidden" } else if tiled_grid_markers { "tiled" } else { "all" },
                    p.coverage.motion.label());
            }
            let started = Instant::now();
            if frame_probe_enabled {
                *frame_probe.borrow_mut() = Some(ReplayFrames::new(started));
            }
            replay = Some(Replay { base: p.coverage.base, viewport: v, motion: p.coverage.motion,
                zoom_min: p.coverage.base.zoom, zoom_max: p.coverage.base.zoom,
                last_xyz_level: None, xyz_level_switches: 0, step: 0, started, initial: cache.stats,
                samples: Vec::with_capacity(REPLAY_STEPS as usize), incomplete: 0,
                geometry_enabled: has_geometry && ui.get_geometry_visible(), geometry_available: has_geometry,
                marker_sprites, track_lod, native_grid, native_tracks, cached_tracks, tiled_lines, tiled_grid_markers, no_grid_markers,
                composited_tiles, cold_line_cache, composite_warm, composite_samples: Vec::with_capacity(REPLAY_STEPS as usize),
                overlay_samples: Vec::with_capacity(REPLAY_STEPS as usize), overlay_phases: Vec::with_capacity(REPLAY_STEPS as usize), total_samples: Vec::with_capacity(REPLAY_STEPS as usize),
                max_draw: DrawStats::default(), raster: Raster::new(v) });
        }
        if replay.as_ref().is_some_and(|r| r.viewport != v) {
            if let Some(r) = replay.take() { camera.set(r.base); }
            frame_probe.borrow_mut().take();
            replay_active.set(false);
            ui.set_replay_running(false);
            println!("[perf] slint-s2 replay cancelled: viewport/DPI changed");
        }
        let start = Instant::now();
        if let Some(r) = &mut replay {
            r.step += 1;
            camera.set(r.motion.camera(r.base, v, r.step));
        }
        let c = camera.get();
        let key = (v, c);
        let changed_view = previous != Some(key);
        if changed_view {
            (tile_zoom, tiles) = map::visible(c, v, min_z, max_z);
            previous = Some(key);
        }
        let geometry_enabled = has_geometry && ui.get_geometry_visible();
        let overlay_key = if geometry_enabled { Some(key) } else { None };
        let mut overlay_changed = previous_overlay != overlay_key;
        if !changed_view && !changed_tiles && !overlay_changed && replay.is_none() { return; }
        // Request central tiles first. Model ordering remains row-major.
        let mut wanted: Vec<_> = tiles.iter().collect();
        wanted.sort_by(|a, b| {
            let distance = |p: &map::Placement| {
                (f64::from(p.x + p.w / 2.0) - v.w / 2.0).powi(2) + (f64::from(p.y + p.h / 2.0) - v.h / 2.0).powi(2)
            };
            distance(a).total_cmp(&distance(b)).then(a.id.cmp(&b.id))
        });
        let ids: Vec<_> = wanted.into_iter().map(|p| p.id).collect();
        cache.update(&ids, replay.is_none());
        let mut rows = Vec::new();
        let mut keys = Vec::new();
        let mut missing = 0;
        for p in &tiles {
            if let Some(picture) = cache.image(p.id) {
                rows.push(TileView { left: p.x, top: p.y, tile_width: p.w, tile_height: p.h, picture });
                keys.push(p.id);
            } else if cache.known(p.id) && !cache.is_pending(p.id) { missing += 1; }
        }
        if let Some(plan) = &gaps {
            let missing_coverage = plan.ids.iter().filter(|&&id| !cache.ready(id)).count();
            ui.set_gap_available(missing_coverage > 0);
            ui.set_source_info(format!("{} · пробелов автотеста: {missing_coverage} · HTTP загружено {}", source.dir(), cache.stats.net_loaded).into());
        }
        // All-or-nothing publication: never mix baked and separate layers.
        // Missing/unsupported base tiles retain the old separate renderer.
        let mut composite_sample = None;
        if composited_tiles && geometry_enabled && native_markers {
            let result = if !composite_tiles::supported(v,c,tile_zoom) {
                Err("camera or DPI outside composite XYZ range")
            } else { composite_cache.frame(&geometry,&cache,&tiles,track_lod) };
            match result {
                Ok((composed_rows,sample)) => {
                    rows=composed_rows;
                    keys=tiles.iter().map(|p|p.id).collect();
                    composite_sample=Some(sample);
                    composite_error=None;
                }
                Err(reason) => {
                    if composite_error!=Some(reason) { eprintln!("[slint-s3] composite unavailable: {reason}; using separate layers"); }
                    composite_error=Some(reason);
                    if let Some(r)=replay.take() {
                        frame_probe.borrow_mut().take();
                        camera.set(r.base);
                        replay_active.set(false);
                        ui.set_replay_running(false);
                        previous=None;
                        previous_overlay=None;
                        println!("[perf] slint-s3 composite replay cancelled: {reason}");
                        return;
                    }
                }
            }
        }
        overlay_changed |= showing_composed!=composite_sample.is_some();
        showing_composed=composite_sample.is_some();
        let loaded = rows.len();
        let waiting = tiles.len().saturating_sub(loaded + missing);
        // Do not recreate the repeater when only positions change. Cloned Image
        // handles share decoded pixels; no new full-window raster is allocated.
        if keys == shown_ids {
            for (i, row) in rows.into_iter().enumerate() { model.set_row_data(i, row); }
        } else {
            model.set_vec(rows);
            shown_ids = keys;
        }
        let (lat, lon) = c.lat_lon();
        frames += 1;
        let mib = cache.pixel_bytes() as f64 / (1024.0 * 1024.0);
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        let mut overlay_ms = None;
        let mut overlay_sample = None;
        if overlay_changed || (geometry_enabled && replay.is_some()) {
            if geometry_enabled {
                let begin = Instant::now();
                let r = Raster::new(v);
                draw_stats = DrawStats::default();
                let mut line_sample = None;
                if composite_sample.is_some() {
                    composite_cache.add_stats(&mut draw_stats);
                    if !showing_line_tiles || !shown_line_ids.is_empty() {
                        line_model.set_vec(Vec::new());
                        shown_line_ids.clear();
                        ui.set_tiled_lines(true);
                        showing_line_tiles=true;
                        ui.set_grid_commands(slint::SharedString::default());
                        track_model.set_vec(Vec::new());
                        shown_track_ids.clear();
                        track_cache=None;
                    }
                } else if tiled_lines && native_markers {
                    let line_start = Instant::now();
                    if cold_line_cache {
                        if let Some(r) = replay.as_ref().filter(|r| r.step == 1) {
                            // Use the same reference scale as warm_replay.
                            // Include scene preparation and generation in the
                            // first measured update; do not clear disk caches.
                            line_cache.begin_cold_replay(&geometry,v,r.base,track_lod);
                        }
                    }
                    match line_cache.frame(&geometry,v,c,track_lod,&mut draw_stats) {
                        Ok((keys,rows,mut sample)) => {
                            if keys == shown_line_ids {
                                for (i,row) in rows.into_iter().enumerate() { line_model.set_row_data(i,row); }
                            } else { line_model.set_vec(rows); shown_line_ids=keys; }
                            if !showing_line_tiles {
                                ui.set_tiled_lines(true);
                                showing_line_tiles=true;
                                ui.set_grid_commands(slint::SharedString::default());
                                track_model.set_vec(Vec::new());
                                shown_track_ids.clear();
                                track_cache=None;
                            }
                            line_error=None;
                            sample.prepare_ms=line_start.elapsed().as_secs_f64()*1000.0;
                            line_sample=Some(sample);
                        }
                        Err(reason) => {
                            if line_error != Some(reason) { eprintln!("[slint-s3] line tiles unavailable: {reason}; using {}",
                                if mixed_tiled { "full raster" } else { "native paths" }); }
                            line_error=Some(reason);
                            if showing_line_tiles {
                                ui.set_tiled_lines(false);
                                showing_line_tiles=false;
                                line_model.set_vec(Vec::new());
                                shown_line_ids.clear();
                            }
                            // Do not silently include a fallback frame in
                            // a measured run advertised as tiled lines.
                            if let Some(r)=replay.take() {
                                frame_probe.borrow_mut().take();
                                camera.set(r.base);
                                replay_active.set(false);
                                ui.set_replay_running(false);
                                previous=None;
                                previous_overlay=None;
                                println!("[perf] slint-s3 replay cancelled: {reason}");
                                return;
                            }
                        }
                    }
                }
                // Mixed geometry cannot fall back to native paths: use a
                // complete raster if tile construction failed, and retry the
                // tile mode on the next view change without losing polygons.
                let mut frame_native_markers = native_markers && (!mixed_tiled || line_sample.is_some());
                if frame_native_markers {
                    let native_start = Instant::now();
                    if let Some((keys, rows)) = marker_images.rows(&geometry, v, c, r, &mut draw_stats,
                        tiled_grid_markers && (line_sample.is_some() || composite_sample.is_some())) {
                        if keys == shown_marker_ids {
                            for (i, row) in rows.into_iter().enumerate() { marker_model.set_row_data(i, row); }
                        } else {
                            marker_model.set_vec(rows);
                            shown_marker_ids = keys;
                        }
                        draw_stats.native_markers_ms = native_start.elapsed().as_secs_f64() * 1000.0;
                    } else {
                        // Never silently omit a marker if a small sprite cannot
                        // be created. Use the existing whole-layer raster path.
                        eprintln!("[slint-s3] native marker sprite creation failed; keeping raster markers");
                        native_markers = false;
                        frame_native_markers = false;
                        ui.set_native_markers(false);
                        marker_model.set_vec(Vec::new());
                        shown_marker_ids.clear();
                        marker_images = MarkerImages::default();
                        // The raster fallback draws all markers. Do not retain
                        // baked nodes or cached lines on top of that fallback.
                        if showing_line_tiles {
                            ui.set_tiled_lines(false);
                            showing_line_tiles=false;
                            line_model.set_vec(Vec::new());
                            shown_line_ids.clear();
                        }
                        line_sample=None;
                        if composite_sample.take().is_some() {
                            // Restore unmodified map rows before the raster
                            // fallback paints the geometry again.
                            for (i,id) in shown_ids.iter().enumerate() {
                                if let (Some(mut row),Some(picture))=(model.row_data(i),cache.image(*id)) {
                                    row.picture=picture;
                                    model.set_row_data(i,row);
                                }
                            }
                            showing_composed=false;
                            composite_cache.clear();
                        }
                        draw_stats=DrawStats::default();
                        if tiled_lines {
                            if let Some(replay) = replay.take() {
                                frame_probe.borrow_mut().take();
                                camera.set(replay.base);
                                replay_active.set(false);
                                ui.set_replay_running(false);
                                previous=None;
                                previous_overlay=None;
                                println!("[perf] slint-s3 replay cancelled: native marker allocation failed");
                                return;
                            }
                        }
                    }
                }
                if mixed_tiled { ui.set_native_markers(frame_native_markers); }
                let rasterized = !frame_native_markers;
                let (allocation, draw, publish) = if rasterized {
                    let allocation_start = Instant::now();
                    let mut pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::new(r.width, r.height);
                    let allocation = allocation_start.elapsed().as_secs_f64() * 1000.0;
                    let draw_start = Instant::now();
                    draw_stats = geometry.draw(pixels.make_mut_bytes(), r, v, c, marker_sprites.then_some(&mut sprites), track_lod, native_grid, native_tracks);
                    let draw = (draw_start.elapsed().as_secs_f64() * 1000.0 - draw_stats.clear_ms).max(0.0);
                    let publish_start = Instant::now();
                    ui.set_geometry_image(slint::Image::from_rgba8_premultiplied(pixels));
                    let publish = publish_start.elapsed().as_secs_f64() * 1000.0;
                    (allocation, draw, publish)
                } else { (0.0, 0.0, 0.0) };
                if native_grid && line_sample.is_none() && composite_sample.is_none() {
                    // Separate from raster draw time: string construction and
                    // publishing a Slint property, NOT native path rendering.
                    let native_start = Instant::now();
                    let path = geometry.native_grid(v, c);
                    draw_stats.native_grid_bytes = path.commands.len();
                    draw_stats.native_grid_segments = path.segments;
                    draw_stats.parts += path.parts;
                    draw_stats.vertices += path.vertices;
                    ui.set_grid_commands(path.commands.into());
                    draw_stats.native_grid_ms = native_start.elapsed().as_secs_f64() * 1000.0;
                }
                if native_tracks && line_sample.is_none() && composite_sample.is_none() {
                    let native_start = Instant::now();
                    let paths = if cached_tracks {
                        let rebuilt = !track_cache.as_ref().is_some_and(|cache| cache.reusable(v,c));
                        let paths = if rebuilt {
                            let (cache,paths) = TrackCacheFrame::build(&geometry,v,c,r,track_lod);
                            track_cache = Some(cache);
                            Some(paths)
                        } else { None };
                        let cache = track_cache.as_ref().expect("track cache built");
                        let p = cache.placement(v,c);
                        ui.set_track_left(p.left as f32);
                        ui.set_track_top(p.top as f32);
                        ui.set_track_fit_width(p.width as f32);
                        ui.set_track_fit_height(p.height as f32);
                        ui.set_track_reference_width(p.reference_width as f32);
                        ui.set_track_reference_height(p.reference_height as f32);
                        cache.add_stats(&mut draw_stats,rebuilt);
                        paths
                    } else { Some(geometry.native_tracks(v, c, r, track_lod, &mut draw_stats)) };
                    // Do not notify the model on cache hits. Only change the
                    // placement properties, leaving the commands untouched.
                    if let Some(paths) = paths {
                        let mut keys = Vec::with_capacity(paths.len());
                        let rows: Vec<_> = paths.into_iter().map(|path| {
                            keys.push(path.part_id);
                            TrackPathView { commands: path.commands.into(),
                                stroke_color: slint::Color::from_rgb_u8(path.color[0], path.color[1], path.color[2]),
                                line_width: path.width }
                        }).collect();
                        if keys == shown_track_ids {
                            for (i, row) in rows.into_iter().enumerate() { track_model.set_row_data(i, row); }
                        } else {
                            track_model.set_vec(rows);
                            shown_track_ids = keys;
                        }
                    }
                    draw_stats.native_tracks_ms = native_start.elapsed().as_secs_f64() * 1000.0;
                }
                overlay_sample = Some(OverlaySample { allocation, clear: draw_stats.clear_ms, draw, publish, rasterized, stats: draw_stats, line_tiles: line_sample, composed: composite_sample.is_some() });
                overlay_ms = Some(begin.elapsed().as_secs_f64() * 1000.0);
            } else {
                ui.set_geometry_image(slint::Image::default());
                ui.set_grid_commands(slint::SharedString::default());
                track_model.set_vec(Vec::new());
                shown_track_ids.clear();
                track_cache = None;
                marker_model.set_vec(Vec::new());
                shown_marker_ids.clear();
                line_model.set_vec(Vec::new());
                shown_line_ids.clear();
                ui.set_tiled_lines(false);
                showing_line_tiles=false;
                draw_stats = DrawStats::default();
            }
            previous_overlay = overlay_key;
        }
        let total_ms = start.elapsed().as_secs_f64() * 1000.0;
        let geometry_info = if geometry_enabled {
            format!(" · {} вершин, {} меток · CPU всего {total_ms:.2} мс", draw_stats.vertices, draw_stats.markers)
        } else { String::new() };
        ui.set_frame_info(format!("{lat:.6}, {lon:.6} · z {:.2}/{tile_zoom} · {loaded}/{} тайлов · нет {missing} · очередь {waiting} · {:.1} МиБ · тайлы {ms:.2} мс{}{geometry_info}",
            c.zoom, tiles.len(), mib, if cache.disconnected { " · сбой загрузчика" } else { "" }).into());
        if !perf_summary && (frames == 1 || (perf && frames % 30 == 0)) {
            println!("[perf] slint-s2 update={frames} logical={:.1}x{:.1} dpi={:.2} center={lat:.6},{lon:.6} zoom={:.3} z={tile_zoom} visible={} loaded={loaded} missing={missing} waiting={waiting} pending={} cache_entries={} cache_mib={mib:.2} disk_reads={} disk_loaded={} disk_missing={} disk_invalid={} worker_ms={:.3} cpu_ms={ms:.3}",
                v.w, v.h, v.dpi, c.zoom, tiles.len(), cache.pending(), cache.len(), cache.stats.reads,
                cache.stats.loaded, cache.stats.missing, cache.stats.invalid, cache.stats.worker_ms);
        }
        if let Some(r) = &mut replay {
            if frame_probe_enabled {
                if let Some(sample) = frame_probe.borrow_mut().as_mut() {
                    sample.published_step = r.step;
                }
            }
            r.zoom_min = r.zoom_min.min(c.zoom);
            r.zoom_max = r.zoom_max.max(c.zoom);
            if r.last_xyz_level.replace(tile_zoom).is_some_and(|last| last != tile_zoom) {
                r.xyz_level_switches += 1;
            }
            r.samples.push(ms);
            r.total_samples.push(total_ms);
            if let Some(ms) = overlay_ms { r.overlay_samples.push(ms); }
            if let Some(sample) = overlay_sample { r.overlay_phases.push(sample); }
            if let Some(sample) = composite_sample { r.composite_samples.push(sample); }
            r.max_draw.parts = r.max_draw.parts.max(draw_stats.parts);
            r.max_draw.vertices = r.max_draw.vertices.max(draw_stats.vertices);
            r.max_draw.markers = r.max_draw.markers.max(draw_stats.markers);
            if loaded != tiles.len() { r.incomplete += 1; }
            if r.step >= REPLAY_STEPS {
                let r = replay.take().expect("active replay");
                let ended = Instant::now();
                let measured_frames = frame_probe.borrow_mut().take();
                camera.set(r.base);
                if perf_summary {
                    println!("{}", r.compact_summary(cache.stats, ended, measured_frames, &requested, source));
                } else {
                    r.report(cache.stats);
                    if let Some(sample) = measured_frames { sample.report(ended); }
                    println!("[perf] slint-replay end");
                }
                replay_active.set(false);
                ui.set_replay_running(false);
            }
        }
    });
    ui.run()?;
    drop(timer);
    Ok(())
}

#[cfg(test)]
mod replay_frame_tests {
    use super::*;

    #[test]
    fn counts_distinct_steps_coalescing_and_repeated_frames() {
        let start = Instant::now();
        let mut sample = ReplayFrames::new(start);
        let at = |ms| start + Duration::from_millis(ms);
        sample.published_step = 2;
        sample.before(at(32));
        sample.after(at(35));
        sample.before(at(48));
        sample.after(at(51));
        sample.published_step = 5;
        sample.before(at(80));
        sample.after(at(84));
        sample.published_step = 6;
        // An unmatched AfterRendering is ignored; the final update has not
        // been drawn yet, so it remains separate from the coalesced steps.
        sample.after(at(90));
        assert_eq!(sample.render_ms, vec![3.0, 3.0, 4.0]);
        assert_eq!(sample.interval_ms, vec![16.0, 32.0]);
        assert_eq!(sample.distinct_steps, 2);
        assert_eq!(sample.last_rendered_step - sample.distinct_steps, 3);
        assert_eq!(sample.published_step - sample.last_rendered_step, 1);
        assert_eq!(sample.render_ms.len() - sample.distinct_steps as usize, 1);
        let report = sample.summary(at(100), false);
        assert!(report.starts_with("status=ok rendered_frames=3 rendered_fps=30.00 "));
        assert!(report.contains("published_updates=6 distinct_rendered_updates=2 coalesced_before_last=3 tail_updates=1"));
        assert!(!report.contains('\n'));
    }
}

#[cfg(test)]
mod marker_image_tests {
    use super::*;

    #[test]
    fn native_marker_image_cache_shares_styles_and_resets_on_dpi_change() {
        let mut cache = MarkerImages::default();
        let a = ([70,95,95], true);
        let b = ([70,95,95], false);
        cache.prepare(1.25);
        assert!(!cache.image(a,1.25).unwrap().1);
        let first = cache.bytes;
        assert!(first > 0);
        assert!(cache.image(a,1.25).unwrap().1);
        assert_eq!(cache.bytes,first);
        assert!(!cache.image(b,1.25).unwrap().1);
        assert_eq!(cache.entries.len(),2);
        assert!(cache.bytes > first);
        cache.prepare(1.25);
        assert_eq!(cache.entries.len(),2);
        cache.prepare(2.0);
        assert_eq!((cache.entries.len(),cache.bytes),(0,0));
        assert!(!cache.image(a,2.0).unwrap().1);
    }
}
