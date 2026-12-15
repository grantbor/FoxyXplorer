//! S3.7: load exported geodata with the production geoio crate and draw a
//! transparent overlay. Scene assembly and drawing adapters use the shared
//! foxy-render geometry preparation and display-only LOD. Editing continues
//! to use the original session objects, not this projected scene.
use foxy_core::map::xyz::{Camera, Viewport, source_run_can_close};
pub use crate::Raster;
pub use crate::geometry::TRACK_LOD_PX;
use crate::geometry::{Bounds, EdgeBlock, Point, ProjectedSegment, GRID_CLIP_PAD,
    build_edge_blocks, clip_edge, clip_polygon_fill, project, project_segment, simplify_track};
use std::{collections::{HashMap, HashSet}, fmt::Write as _, fs::File, io::{self, Read}, path::{Path, PathBuf}, time::Instant};
use tiny_skia::{Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap, PixmapMut, PixmapPaint, Stroke, Transform};

const MAX_FILE: u64 = 256 * 1024 * 1024;
const MAX_VERTICES: usize = 5_000_000;

// A finite display limit keeps pathological imported widths and dash expansion
// bounded. This is not a change to the stored TrackProps or file format.
pub const MAX_LINE_WIDTH: f32 = 256.0;
pub(crate) fn render_line_width(width: f32) -> f32 {
    width.max(1.0).min(MAX_LINE_WIDTH)
}

// Keep at least the old clipping margin. Wider strokes need
// room for their actual radius (including the selection casing) outside the
// viewport; raster allocation itself stays independent of stroke width.
fn stroke_margin(width: f32, dpi: f64, selected: bool) -> f64 {
    let radius = (f64::from(width) * 0.5 + if selected { 1.0 } else { 0.0 }) * dpi;
    GRID_CLIP_PAD.max(radius + 2.0)
}

#[derive(Clone, Copy)]
struct Style { color: [u8; 3], fill: Option<([u8; 3], u8)>, width: f32, closed: bool, pattern: &'static [f32] }
struct Part { points: Vec<Point>, bounds: Bounds, style: Style, grid: bool }
#[derive(Clone, Copy)]
struct Marker { position: Point, color: [u8; 3], grid: bool }

#[derive(Default)]
pub struct Geometry {
    parts: Vec<Part>, markers: Vec<Marker>,
    selection_overlay: bool,
    pub tracks: usize, pub polygons: usize, pub waypoints: usize,
    pub grid_parts: usize, pub grid_nodes: usize, pub vertices: usize,
    pub skipped: usize, pub files: usize,
}

#[derive(Default, Debug, Clone, Copy)]
pub struct DrawStats {
    pub parts: usize, pub vertices: usize, pub markers: usize,
    pub polygon_parts: usize,
    pub clear_ms: f64,
    pub polygon_ms: f64, pub track_ms: f64, pub grid_line_ms: f64,
    pub track_lod_ms: f64,
    pub track_source_vertices: usize, pub track_drawn_vertices: usize,
    pub waypoint_ms: f64, pub grid_node_ms: f64,
    pub waypoint_markers: usize, pub grid_markers: usize,
    pub sprite_hits: usize, pub sprite_builds: usize, pub sprite_fallbacks: usize,
    pub sprite_bytes: usize,
    pub native_grid_ms: f64,
    pub native_grid_segments: usize,
    pub native_grid_bytes: usize,
    pub native_tracks_ms: f64,
    pub native_tracks_paths: usize,
    pub native_tracks_segments: usize,
    pub native_tracks_bytes: usize,
    pub track_cache_hits: usize,
    pub track_cache_rebuilds: usize,
    pub native_markers_ms: f64,
}

fn ext(path: &Path) -> String {
    path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase()
}
fn supported(path: &Path) -> bool {
    matches!(ext(path).as_str(), "gpx" | "plt" | "wpt" | "kml" | "klm" | "fit" | "trk" | "ms")
}
fn read(path: &Path) -> io::Result<geoio::GeoData> {
    let mut bytes = Vec::new();
    File::open(path)?.take(MAX_FILE + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE { return Err(io::Error::other("geodata file exceeds 256 MiB")); }
    match ext(path).as_str() {
        "gpx" => geoio::gpx::read(&bytes), "plt" => geoio::plt::read(&bytes),
        "wpt" => geoio::wpt::read(&bytes), "kml" | "klm" => geoio::kml::read(&bytes),
        "fit" => geoio::fit::read(&bytes), "trk" => geoio::trk::read(&bytes),
        "ms" => geoio::ms::read(&bytes),
        _ => return Err(io::Error::other("unsupported geodata extension")),
    }.map_err(io::Error::other)
}
fn bgr(c: u32) -> [u8;3] { [c as u8, (c >> 8) as u8, (c >> 16) as u8] }
fn paint(rgb: [u8;3], alpha: u8) -> Paint<'static> {
    let mut p = Paint::default(); p.set_color_rgba8(rgb[0], rgb[1], rgb[2], alpha); p.anti_alias = true; p
}
fn stroke(width: f32) -> Stroke {
    Stroke { width, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() }
}

// The raster sprite experiment and native marker mode share the same
// small images, with unchanged source order and effective raster DPI.
const MAX_SPRITES: usize = 256;
// Native Image repeaters have a bounded number of objects and styles.
// At the maximum accepted viewport DPI (16), a 149x149 RGBA8 sprite
// is at most 88,804 bytes, so 256 distinct images need under 22 MiB.
const MAX_NATIVE_MARKERS: usize = 4096;
pub type MarkerKey = ([u8; 3], bool);
const MAX_SPRITE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
pub struct MarkerSprites {
    dpi_bits: Option<u32>,
    entries: HashMap<([u8; 3], bool), Pixmap>,
    bytes: usize,
}

fn marker_radius(grid: bool, dpi: f32) -> f32 {
    ((if grid { 2.0 } else { 4.0 }) * dpi).max(0.5)
}

fn draw_marker(pixmap: &mut PixmapMut<'_>, m: &Marker, x: f32, y: f32, dpi: f32) -> bool {
    let Some(path) = PathBuilder::from_circle(x, y, marker_radius(m.grid, dpi)) else { return false; };
    let tx = Transform::identity();
    pixmap.fill_path(&path, &paint(m.color, 255), FillRule::Winding, tx, None);
    pixmap.stroke_path(&path, &paint([255,255,255], 255), &stroke(dpi.max(0.5)), tx, None);
    true
}

fn sprite_side(grid: bool, dpi: f32) -> u32 {
    let radius = marker_radius(grid, dpi);
    let pad = (radius + dpi.max(0.5) * 0.5).ceil() as u32 + 2;
    pad * 2 + 1
}

/// The same premultiplied RGBA sprite for both rendering strategies.
pub fn marker_sprite(key: MarkerKey, dpi: f32) -> Option<Pixmap> {
    let (color, grid) = key;
    let side = sprite_side(grid, dpi);
    let pad = (side / 2) as f32;
    let mut sprite = Pixmap::new(side, side)?;
    let m = Marker { position: (0.0, 0.0), color, grid };
    if !draw_marker(&mut sprite.as_mut(), &m, pad, pad, dpi) { return None; }
    Some(sprite)
}

pub struct NativeMarker {
    pub id: usize,
    pub key: MarkerKey,
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
}

impl MarkerSprites {
    fn prepare(&mut self, dpi: f32) {
        if self.dpi_bits != Some(dpi.to_bits()) {
            self.entries.clear();
            self.bytes = 0;
            self.dpi_bits = Some(dpi.to_bits());
        }
    }

    /// Some(true) = cache hit, Some(false) = built a sprite, None = fall back
    /// to the exact vector marker. Centers snap to the nearest physical pixel
    /// in this experimental mode (at most half a pixel per axis).
    fn draw(&mut self, pixmap: &mut PixmapMut<'_>, m: &Marker, x: f64, y: f64, dpi: f32) -> Option<bool> {
        let key = (m.color, m.grid);
        let hit = self.entries.contains_key(&key);
        if !hit {
            let side = sprite_side(m.grid, dpi);
            let bytes = side as usize * side as usize * 4;
            if self.entries.len() >= MAX_SPRITES || self.bytes.saturating_add(bytes) > MAX_SPRITE_BYTES {
                return None;
            }
            let sprite = marker_sprite(key, dpi)?;
            self.entries.insert(key, sprite);
            self.bytes += bytes;
        }
        let sprite = self.entries.get(&key)?;
        let pad = (sprite.width() / 2) as i32;
        pixmap.draw_pixmap(x.round() as i32 - pad, y.round() as i32 - pad,
            sprite.as_ref(), &PixmapPaint::default(), Transform::identity(), None);
        Some(hit)
    }
}

// Limit the size of the dynamic SVG command string and the native renderer's
// workload. Oversized grids continue through the existing raster path.
const MAX_NATIVE_GRID_VERTICES: usize = 50_000;
// Bound native Path model size as well as command generation. A mixed scene
// with areas, or an oversized native scene, uses the reference raster tracks.
const MAX_NATIVE_TRACK_VERTICES: usize = 100_000;
const MAX_NATIVE_TRACK_PARTS: usize = 2_048;

pub struct NativeTrack {
    pub part_id: usize,
    pub commands: String,
    pub color: [u8; 3],
    pub width: f32,
}


// S3.8: a bounded, camera-relative command cache. The existing native
// vertex/part limits still apply. Only one expanded view is retained.
const TRACK_CACHE_ZOOM_RADIUS: f64 = 0.5;
const TRACK_CACHE_MARGIN: f64 = 16.0;

pub struct TrackCacheFrame {
    viewport: Viewport,
    anchor: Camera,
    reference: Viewport,
    counts: DrawStats,
}

#[derive(Clone, Copy, Debug)]
pub struct TrackPlacement {
    pub left: f64, pub top: f64,
    pub width: f64, pub height: f64,
    pub reference_width: f64, pub reference_height: f64,
}

impl TrackCacheFrame {
    pub fn build(g: &Geometry, v: Viewport, c: Camera, r: Raster, lod: bool) -> (Self, Vec<NativeTrack>) {
        // Construct commands in a local coordinate system, twice the size
        // of the viewport. Simplify for the largest scale in the reuse band,
        // not the anchor scale: zooming in cannot exceed the LOD tolerance.
        let reference = Viewport { w: 2.0 * (v.w + TRACK_CACHE_MARGIN),
            h: 2.0 * (v.h + TRACK_CACHE_MARGIN),
            dpi: v.dpi.max(r.sx()).max(r.sy()) * TRACK_CACHE_ZOOM_RADIUS.exp2() };
        let mut counts = DrawStats::default();
        let paths = g.native_tracks(reference, c, r, lod, &mut counts);
        (Self { viewport: v, anchor: c, reference, counts }, paths)
    }

    pub fn placement(&self, v: Viewport, c: Camera) -> TrackPlacement {
        let scale = c.world_size() / self.anchor.world_size();
        let (ax, ay) = self.anchor.world_position();
        let (cx, cy) = c.world_position();
        let width = self.reference.w * scale;
        let height = self.reference.h * scale;
        TrackPlacement { left: (ax-cx)*c.world_size() + (v.w-width)/2.0,
            top: (ay-cy)*c.world_size() + (v.h-height)/2.0,
            width, height, reference_width: self.reference.w, reference_height: self.reference.h }
    }

    pub fn reusable(&self, v: Viewport, c: Camera) -> bool {
        if self.viewport != v || (self.anchor.zoom-c.zoom).abs() > TRACK_CACHE_ZOOM_RADIUS {
            return false;
        }
        let p = self.placement(v,c);
        // Keep clipping caps outside the actual viewport, even after pan
        // and zoom. This also ensures newly visible parts were in the cache.
        p.left <= -TRACK_CACHE_MARGIN && p.top <= -TRACK_CACHE_MARGIN
            && p.left+p.width >= v.w+TRACK_CACHE_MARGIN
            && p.top+p.height >= v.h+TRACK_CACHE_MARGIN
    }

    pub fn add_stats(&self, stats: &mut DrawStats, rebuilt: bool) {
        // These are counts of the cached (expanded) region, not just the
        // visible viewport. Report LOD work only when actually executed.
        stats.parts += self.counts.parts;
        stats.vertices += self.counts.vertices;
        stats.track_source_vertices += self.counts.track_source_vertices;
        stats.track_drawn_vertices += self.counts.track_drawn_vertices;
        stats.native_tracks_paths = self.counts.native_tracks_paths;
        stats.native_tracks_segments = self.counts.native_tracks_segments;
        stats.native_tracks_bytes = self.counts.native_tracks_bytes;
        if rebuilt {
            stats.track_lod_ms += self.counts.track_lod_ms;
            stats.track_cache_rebuilds += 1;
        } else { stats.track_cache_hits += 1; }
    }
}


#[derive(Default)]
pub struct NativeGrid {
    pub commands: String,
    pub parts: usize,
    pub vertices: usize,
    pub segments: usize,
}

// Match Iced's per-source-edge dash reset. Clip before expanding so a
// world-spanning edge cannot produce millions of offscreen dashes. All
// tiles compute the phase from the original endpoint, not the clip boundary.
pub(crate) fn for_patterned_edge(a: Point, b: Point, v: Viewport,
                         pattern: &[f32], dpi: f64, margin: f64,
                         mut emit: impl FnMut(Point,Point)) -> bool {
    if pattern.is_empty() || pattern.iter().any(|&p|!p.is_finite() || p<=0.0) {return false;}
    let Some((start, end, _, _)) = clip_edge(a, b, v, margin) else { return false; };
    let dx = b.0-a.0;
    let dy = b.1-a.1;
    let len = dx.hypot(dy);
    if len == 0.0 || !len.is_finite() { return false; }
    let (ux, uy) = (dx/len, dy/len);
    let length = (end.0-start.0).hypot(end.1-start.1);
    if length <= 0.0 || !length.is_finite() { return false; }
    let period = pattern.iter().map(|&p| f64::from(p)*dpi).sum::<f64>();
    if !period.is_finite() || period <= 0.0 { return false; }
    let mut phase = ((start.0-a.0)*ux + (start.1-a.1)*uy).max(0.0).rem_euclid(period);
    let mut index = 0;
    while index+1 < pattern.len() && phase >= f64::from(pattern[index])*dpi {
        phase -= f64::from(pattern[index])*dpi;
        index += 1;
    }
    let mut pos = 0.0;
    let mut any = false;
    while pos < length {
        let next = (pos + f64::from(pattern[index])*dpi - phase).min(length);
        if index % 2 == 0 && next > pos {
            emit((start.0+ux*pos,start.1+uy*pos),(start.0+ux*next,start.1+uy*next));
            any = true;
        }
        pos = next;
        index = (index+1)%pattern.len();
        phase = 0.0;
    }
    any
}

fn append_patterned_edge(path: &mut PathBuilder, a: Point, b: Point, v: Viewport,
                         pattern: &[f32], dpi: f64, margin: f64) -> bool {
    for_patterned_edge(a,b,v,pattern,dpi,margin,|a,b| {
        path.move_to(a.0 as f32,a.1 as f32);path.line_to(b.0 as f32,b.1 as f32);
    })
}

fn patterned_path(points: &[Point], pixel: &impl Fn(Point) -> Point, v: Viewport,
                  pattern: &[f32], dpi: f64, closed: bool, margin: f64) -> Option<tiny_skia::Path> {
    let mut path = PathBuilder::new();
    let mut any = false;
    for edge in points.windows(2) {
        any |= append_patterned_edge(&mut path, pixel(edge[0]), pixel(edge[1]), v, pattern, dpi, margin);
    }
    if closed && points.len() >= 2 {
        any |= append_patterned_edge(&mut path, pixel(*points.last().unwrap()), pixel(points[0]), v, pattern, dpi, margin);
    }
    if any { path.finish() } else { None }
}

fn patterned_stroke(width: f32) -> Stroke {
    Stroke { width, line_cap: LineCap::Butt, ..Stroke::default() }
}

// A casing follows exactly the same solid or patterned path as the stroke.
fn draw_line(pixmap: &mut PixmapMut<'_>, path: &tiny_skia::Path, style: Style, dpi: f32, selected: bool) {
    let make_stroke = |width: f32| {
        if style.pattern.is_empty() { stroke((width*dpi).max(0.5)) }
        else { patterned_stroke((width*dpi).max(0.5)) }
    };
    if selected {
        pixmap.stroke_path(path, &paint([255,255,255],255), &make_stroke(style.width+2.0), Transform::identity(), None);
    }
    pixmap.stroke_path(path, &paint(style.color,255), &make_stroke(style.width), Transform::identity(), None);
}

// Append clipped subpaths in source order. Never draw a chord through an
// excursion outside the padded viewport. Each new call starts a new path.
fn append_line_commands(commands: &mut String, points: &[Point], pixel: impl Fn(Point) -> Point, v: Viewport, margin: f64) -> usize {
    let mut segments = 0;
    let mut join = false;
    for edge in points.windows(2) {
        let Some((a, b, starts_at_vertex, ends_at_vertex)) = clip_edge(pixel(edge[0]), pixel(edge[1]), v, margin) else {
            join = false;
            continue;
        };
        if !join || !starts_at_vertex {
            write!(commands, "M {:.4} {:.4} ", a.0, a.1).expect("write to String");
        }
        write!(commands, "L {:.4} {:.4} ", b.0, b.1).expect("write to String");
        segments += 1;
        join = ends_at_vertex;
    }
    segments
}

fn closed_path(points: &[Point]) -> Option<tiny_skia::Path> {
    if points.len() < 3 { return None; }
    let mut b = PathBuilder::new();
    b.move_to(points[0].0 as f32,points[0].1 as f32);
    for &(x,y) in &points[1..] { b.line_to(x as f32,y as f32); }
    b.close();
    b.finish()
}
fn polygon_outline(points: &[Point], v: Viewport, margin: f64) -> Option<tiny_skia::Path> {
    // Rotate to an offscreen vertex when clipping is needed. A real join
    // inside the tile should not become two caps at the start/end of a ring.
    let outside = |(x,y): Point| x < -margin || x > v.w+margin
        || y < -margin || y > v.h+margin;
    let Some(start) = points.iter().position(|&p| outside(p)) else { return closed_path(points); };
    let mut b = PathBuilder::new();
    let mut join = false;
    for i in 0..points.len() {
        let a = points[(start+i)%points.len()];
        let z = points[(start+i+1)%points.len()];
        let Some((a,z,starts,ends)) = clip_edge(a,z,v,margin) else { join=false; continue; };
        if !join || !starts { b.move_to(a.0 as f32,a.1 as f32); }
        b.line_to(z.0 as f32,z.1 as f32);
        join = ends;
    }
    b.finish()
}

// S3.9/S3.11/S3.17: cached geometry and static grid symbols at a fixed,
// oversampled reference scale. LOD is applied once to whole parts, never
// independently per tile.
// S3.20: conservative bounds for consecutive open-path edges, built once
// after LOD. Blocks share their boundary vertex; they are not draw paths.
struct TileLine { points: Vec<Point>, bounds: Bounds, style: Style, blocks: Vec<EdgeBlock> }
#[derive(Default, Debug, Clone, Copy)]
pub(crate) struct TileWork { pub tested_edges: u64, pub skipped_edges: u64 }

fn append_tile_edges(path: &mut PathBuilder, points: &[Point], pixel: &impl Fn(Point) -> Point,
                     v: Viewport, join: &mut bool, any: &mut bool, pattern: &[f32], dpi: f64, margin: f64) {
    for edge in points.windows(2) {
        if !pattern.is_empty() {
            *any |= append_patterned_edge(path, pixel(edge[0]), pixel(edge[1]), v, pattern, dpi, margin);
            continue;
        }
        let Some((a,b,starts,ends)) = clip_edge(pixel(edge[0]),pixel(edge[1]),v,margin) else { *join=false; continue; };
        if !*join || !starts { path.move_to(a.0 as f32,a.1 as f32); }
        path.line_to(b.0 as f32,b.1 as f32);
        *any = true;
        *join = ends;
    }
}
pub struct LineTileScene { lines: Vec<TileLine>, grid_markers: Vec<Marker>, scale: f64, dpi: f64, counts: DrawStats, selection_overlay: bool }
impl LineTileScene {
    // Approximate owned heap storage, excluding allocator and Vec headers.
    pub(crate) fn heap_bytes(&self) -> usize {
        self.lines.capacity() * std::mem::size_of::<TileLine>()
            + self.lines.iter().map(|line| line.points.capacity() * std::mem::size_of::<Point>()).sum::<usize>()
            + self.lines.iter().map(|line| line.blocks.capacity() * std::mem::size_of::<EdgeBlock>()).sum::<usize>()
            + self.grid_markers.capacity() * std::mem::size_of::<Marker>()
    }
    pub(crate) fn build_edge_blocks(&mut self) {
        for line in &mut self.lines {
            // Polygon fill and outline must keep the original ring intact.
            if !line.style.closed {
                build_edge_blocks(&line.points, &mut line.blocks);
            }
        }
    }
    pub fn add_stats(&self, stats: &mut DrawStats) {
        // Counts refer to the whole cached input scene, not visible tiles.
        stats.parts += self.counts.parts;
        stats.polygon_parts += self.counts.polygon_parts;
        stats.vertices += self.counts.vertices;
        stats.track_source_vertices += self.counts.track_source_vertices;
        stats.track_drawn_vertices += self.counts.track_drawn_vertices;
    }
    pub fn render(&self, left: f64, top: f64, side: u32) -> Result<Option<Vec<u8>>, &'static str> {
        self.render_counted(left,top,side,&mut TileWork::default())
    }
    pub(crate) fn render_counted(&self, left: f64, top: f64, side: u32, work: &mut TileWork)
        -> Result<Option<Vec<u8>>, &'static str> {
        // Render into an expanded tile and crop the inner pixels. A cap or
        // join created by clipping cannot intrude into the displayed tile.
        let pad = ((if self.selection_overlay { 5.0 } else { 4.0 })*self.dpi).ceil() as u32+4;
        let dim = side+2*pad;
        let (x0,y0) = (left-f64::from(pad),top-f64::from(pad));
        let (x1,y1) = (x0+f64::from(dim),y0+f64::from(dim));
        let bounds = Bounds { min_x:x0/self.scale,min_y:y0/self.scale,max_x:x1/self.scale,max_y:y1/self.scale };
        let pixel = |(x,y): Point| (x*self.scale-x0,y*self.scale-y0);
        let v = Viewport { w:f64::from(dim),h:f64::from(dim),dpi:1.0 };
        let mut pixmap = None;
        for line in &self.lines {
            let margin = stroke_margin(line.style.width,self.dpi,self.selection_overlay);
            let extra = (margin-f64::from(pad)).max(0.0)/self.scale;
            if !line.bounds.intersects(bounds.expanded(extra)) { continue; }
            if line.style.closed {
                let mut points: Vec<_> = line.points.iter().copied().map(|p| pixel(p)).collect();
                if points.len() > 1 && points.first() == points.last() { points.pop(); }
                if points.len() < 3 { continue; }
                if let Some((fill, alpha)) = line.style.fill {
                    if let Some(path) = closed_path(&clip_polygon_fill(points.clone(),v)) {
                        if pixmap.is_none() { pixmap=Some(Pixmap::new(dim,dim).ok_or("polygon tile allocation failed")?); }
                        pixmap.as_mut().expect("tile pixels").fill_path(&path,&paint(fill,alpha),
                            FillRule::EvenOdd,Transform::identity(),None);
                    }
                }
                let outline = if line.style.pattern.is_empty() { polygon_outline(&points,v,margin) }
                    else { patterned_path(&points, &|p| p, v, line.style.pattern, self.dpi, true, margin) };
                if let Some(path) = outline {
                    if pixmap.is_none() { pixmap=Some(Pixmap::new(dim,dim).ok_or("polygon tile allocation failed")?); }
                    draw_line(&mut pixmap.as_mut().expect("tile pixels").as_mut(), &path,
                        line.style, self.dpi as f32, self.selection_overlay);
                }
                continue;
            }
            let mut path = PathBuilder::new();
            let mut join = false;
            let mut any = false;
            if line.blocks.is_empty() {
                work.tested_edges += line.points.len().saturating_sub(1) as u64;
                append_tile_edges(&mut path,&line.points,&pixel,v,&mut join,&mut any,line.style.pattern,self.dpi,margin);
            } else {
                // Match the exact pixel transform and clipping's extra
                // margin, not just the visible tile. One extra pixel makes
                // the coarse test conservative at floating-point boundaries.
                let block_margin = margin+1.0;
                for block in &line.blocks {
                    let b = block.bounds;
                    let (left,top) = pixel((b.min_x,b.min_y));
                    let (right,bottom) = pixel((b.max_x,b.max_y));
                    let edges = (block.end-block.start) as u64;
                    if right < -block_margin || bottom < -block_margin || left > v.w+block_margin || top > v.h+block_margin {
                        work.skipped_edges += edges;
                        // Every skipped edge would have reset this flag.
                        join = false;
                        continue;
                    }
                    work.tested_edges += edges;
                    append_tile_edges(&mut path,&line.points[block.start..=block.end],&pixel,v,&mut join,&mut any,line.style.pattern,self.dpi,margin);
                }
            }
            if !any { continue; }
            if let Some(path) = path.finish() {
                if pixmap.is_none() { pixmap=Some(Pixmap::new(dim,dim).ok_or("line tile allocation failed")?); }
                draw_line(&mut pixmap.as_mut().expect("tile pixels").as_mut(), &path,
                    line.style, self.dpi as f32, self.selection_overlay);
            }
        }
        // S3.11: optional static grid symbols share the same tile and padding
        // as the lines. Paint the whole symbol on either side of a tile edge,
        // then crop, so nodes on tile boundaries are not clipped or doubled.
        for marker in self.grid_markers.iter().filter(|m| bounds.contains(m.position)) {
            let (x,y) = pixel(marker.position);
            if pixmap.is_none() { pixmap=Some(Pixmap::new(dim,dim).ok_or("line tile allocation failed")?); }
            draw_marker(&mut pixmap.as_mut().expect("tile pixels").as_mut(), marker,
                x as f32, y as f32, self.dpi as f32);
        }
        let Some(pixmap) = pixmap else { return Ok(None); };
        let mut bytes = Vec::with_capacity(side as usize*side as usize*4);
        for y in pad..pad+side {
            let start = (y as usize*dim as usize+pad as usize)*4;
            bytes.extend_from_slice(&pixmap.data()[start..start+side as usize*4]);
        }
        if bytes.chunks_exact(4).any(|p| p[3]!=0) { Ok(Some(bytes)) } else { Ok(None) }
    }
}

impl Geometry {
    pub fn line_tile_scene(&self, scale: f64, dpi: f64, lod: bool, tiled_grid_markers: bool) -> LineTileScene {
        self.line_tile_scene_with_lod_scale(scale,dpi,scale,lod,tiled_grid_markers)
    }
    // A4.2: mobile tiles may use a lower raster sampling density while
    // retaining exactly the original full-density track simplification.
    pub(crate) fn line_tile_scene_with_lod_scale(&self, scale: f64, dpi: f64, lod_scale: f64,
        lod: bool, tiled_grid_markers: bool) -> LineTileScene {
        let mut lines = Vec::new();
        let mut counts = DrawStats::default();
        // Polygons first in source order, then grid lines and open tracks.
        // Optionally add static grid nodes above the lines;
        // ordinary waypoints remain in their independent native model, above
        // the cached grid nodes in this experimental mode.
        for (closed,grid) in [(true,false),(false,true),(false,false)] {
            for part in self.parts.iter().filter(|p| p.grid==grid && p.style.closed==closed) {
                let mut points = Vec::new();
                if lod && !self.selection_overlay && !grid && !closed && part.style.pattern.is_empty() { simplify_track(&part.points,TRACK_LOD_PX/lod_scale,&mut points); }
                else { points.extend_from_slice(&part.points); }
                counts.parts += 1;
                counts.vertices += part.points.len();
                if closed { counts.polygon_parts += 1; }
                if !grid && !closed {
                    counts.track_source_vertices += part.points.len();
                    counts.track_drawn_vertices += points.len();
                }
                lines.push(TileLine { points,bounds:part.bounds,style:part.style,blocks:Vec::new() });
            }
        }
        let grid_markers = if tiled_grid_markers {
            self.markers.iter().copied().filter(|m| m.grid).collect()
        } else { Vec::new() };
        LineTileScene { lines,grid_markers,scale,dpi,counts,selection_overlay:self.selection_overlay }
    }
    pub fn has_polygon_parts(&self) -> bool {
        self.parts.iter().any(|p| p.style.closed)
    }
    /// Skip the full-size raster only when native paths or geometry tiles
    /// already draw all other layers.
    pub fn native_markers_blocker(&self, other_layers_ready: bool) -> Option<&'static str> {
        if !other_layers_ready { return Some("native tracks or geometry tiles are required"); }
        if self.markers.len() > MAX_NATIVE_MARKERS {
            return Some("native marker count limit exceeded");
        }
        let mut styles = HashSet::new();
        for m in &self.markers {
            styles.insert((m.color, m.grid));
            if styles.len() > MAX_SPRITES { return Some("native marker style limit exceeded"); }
        }
        None
    }

    /// Same padded viewport, source order, pixel snapping and virtual raster
    /// scaling as the sprite raster mode. No full-size image is allocated.
    pub fn native_markers(&self, v: Viewport, c: Camera, r: Raster, stats: &mut DrawStats) -> Vec<NativeMarker> {
        self.native_markers_filtered(v,c,r,stats,false)
    }

    /// In tiled-grid mode count all visible source markers, but submit only
    /// the ordinary waypoints as individual Slint Image items.
    pub fn native_markers_filtered(&self, v: Viewport, c: Camera, r: Raster, stats: &mut DrawStats,
                                  grid_in_tiles: bool) -> Vec<NativeMarker> {
        let (cx, cy) = c.world_position();
        let size = c.world_size();
        let pad = 12.0;
        let bounds = Bounds { min_x: cx-(v.w/2.0+pad)/size, max_x: cx+(v.w/2.0+pad)/size,
            min_y: cy-(v.h/2.0+pad)/size, max_y: cy+(v.h/2.0+pad)/size };
        let dpi = r.sprite_dpi();
        let projection = c.projection(v);
        let mut rows = Vec::new();
        for (id, m) in self.markers.iter().enumerate().filter(|(_,m)| bounds.contains(m.position)) {
            stats.markers += 1;
            if m.grid { stats.grid_markers += 1; } else { stats.waypoint_markers += 1; }
            if grid_in_tiles && m.grid { continue; }
            let (x,y) = r.logical_to_pixel(projection.world_to_screen(m.position));
            let side = sprite_side(m.grid, dpi);
            let pad = f64::from(side / 2);
            rows.push(NativeMarker { id, key: (m.color, m.grid),
                left: ((x.round()-pad)/r.sx()) as f32,
                top: ((y.round()-pad)/r.sy()) as f32,
                width: (f64::from(side)/r.sx()) as f32,
                height: (f64::from(side)/r.sy()) as f32 });
        }
        rows
    }

    /// S3.6 deliberately tests only linear scenes. Preserve ordering rather
    /// than put raster polygons above native tracks, or raster grid lines
    /// above native tracks. The caller reports the fallback reason.
    pub fn native_tracks_blocker(&self, native_grid: bool) -> Option<&'static str> {
        if self.parts.iter().any(|p| p.style.closed) {
            return Some("scene contains polygon parts");
        }
        if self.parts.iter().any(|p| !p.style.pattern.is_empty()) {
            return Some("patterned lines require raster rendering");
        }
        if !native_grid && self.parts.iter().any(|p| p.grid) {
            return Some("grid lines require --native-grid and a supported native grid");
        }
        let mut vertices = 0usize;
        let mut parts = 0usize;
        for part in self.parts.iter().filter(|p| !p.grid && !p.style.closed) {
            vertices += part.points.len();
            parts += 1;
            if vertices > MAX_NATIVE_TRACK_VERTICES || parts > MAX_NATIVE_TRACK_PARTS {
                return Some("native track vertex/part limit exceeded");
            }
        }
        None
    }

    /// Separate styled paths per part, in exactly the source drawing order.
    /// Keep the same LOD tolerance and source/retained counters as the raster
    /// path; count clipped segments separately. Stats add to the raster stats.
    pub fn native_tracks(&self, v: Viewport, c: Camera, r: Raster, track_lod: bool, stats: &mut DrawStats) -> Vec<NativeTrack> {
        let (cx, cy) = c.world_position();
        let size = c.world_size();
        let pad = 12.0; // base part culling, extended for wide strokes below
        let bounds = Bounds { min_x: cx-(v.w/2.0+pad)/size, max_x: cx+(v.w/2.0+pad)/size,
            min_y: cy-(v.h/2.0+pad)/size, max_y: cy+(v.h/2.0+pad)/size };
        let projection = c.projection(v);
        let pixel = |p: Point| projection.world_to_screen(p);
        let tolerance = TRACK_LOD_PX / (size * v.dpi.max(r.sx()).max(r.sy()));
        let mut simplified = Vec::new();
        let mut paths = Vec::new();
        for (part_id, part) in self.parts.iter().enumerate().filter(|(_,p)| !p.grid && !p.style.closed && p.bounds.intersects(bounds.expanded((stroke_margin(p.style.width,1.0,false)-pad).max(0.0)/size))) {
            let points = if track_lod {
                let begin = Instant::now();
                simplify_track(&part.points, tolerance, &mut simplified);
                stats.track_lod_ms += begin.elapsed().as_secs_f64() * 1000.0;
                simplified.as_slice()
            } else { part.points.as_slice() };
            stats.track_source_vertices += part.points.len();
            stats.track_drawn_vertices += points.len();
            let mut commands = String::new();
            let segments = append_line_commands(&mut commands, points, pixel, v, stroke_margin(part.style.width,1.0,false));
            if segments == 0 { continue; }
            stats.parts += 1;
            stats.vertices += part.points.len();
            stats.native_tracks_segments += segments;
            stats.native_tracks_bytes += commands.len();
            paths.push(NativeTrack { part_id, commands, color: part.style.color, width: part.style.width });
        }
        stats.native_tracks_paths = paths.len();
        paths
    }

    pub fn native_grid_supported(&self) -> bool {
        self.parts.iter().filter(|p| p.grid).map(|p| p.points.len()).sum::<usize>() <= MAX_NATIVE_GRID_VERTICES
    }

    /// All grid lines have the same style. Keep each original run separate
    /// and never add a chord across an offscreen excursion. Commands use
    /// logical pixels, with Slint Path fit: preserve (no stroke inset).
    /// No source simplification; coordinates rounded to 0.0001 logical px.
    pub fn native_grid(&self, v: Viewport, c: Camera) -> NativeGrid {
        debug_assert!(self.native_grid_supported());
        let mut out = NativeGrid::default();
        let (cx, cy) = c.world_position();
        let size = c.world_size();
        let projection = c.projection(v);
        let pixel = |p: Point| projection.world_to_screen(p);
        let bounds = Bounds { min_x: cx-(v.w/2.0+GRID_CLIP_PAD)/size, max_x: cx+(v.w/2.0+GRID_CLIP_PAD)/size,
            min_y: cy-(v.h/2.0+GRID_CLIP_PAD)/size, max_y: cy+(v.h/2.0+GRID_CLIP_PAD)/size };
        for part in self.parts.iter().filter(|p| p.grid && p.bounds.intersects(bounds)) {
            let segments = append_line_commands(&mut out.commands, &part.points, pixel, v, GRID_CLIP_PAD);
            out.segments += segments;
            if segments != 0 {
                out.parts += 1;
                out.vertices += part.points.len();
            }
        }
        out
    }
    /// A deterministic mixed workload, independent of user files and RNGs.
    /// `track_vertices` counts only track vertices; the report also counts
    /// polygons/grid lines. Coordinates are sized relative to the initial
    /// zoom so the same logical scene is exercised on every platform.
    pub fn stress(c: Camera, track_vertices: usize) -> io::Result<Self> {
        if !(1_000..=1_000_000).contains(&track_vertices) || track_vertices % 1_000 != 0 {
            return Err(io::Error::other("--stress expects 1000..1000000, a multiple of 1000"));
        }
        let mut out = Self::default();
        let (cx, cy) = c.world_position();
        // Fit the fixture inside the single Mercator world even at z=0.
        let unit = (1.0 / c.world_size()).min(1.0 / 2048.0);
        let (cx, cy) = (cx.clamp(420.0 * unit, 1.0 - 420.0 * unit),
                        cy.clamp(300.0 * unit, 1.0 - 300.0 * unit));
        let point = |x: f64, y: f64| (cx + x * unit, cy + y * unit);
        let palette = [[28,107,197], [183,54,60], [48,136,68], [133,65,161]];
        let mut add_part = |points: Vec<Point>, style: Style, grid: bool| {
            let bounds = Bounds::of(&points).expect("nonempty fixture part");
            out.vertices += points.len();
            out.parts.push(Part { points, bounds, style, grid });
        };
        for i in 0..track_vertices / 1_000 {
            let col = i % 20;
            let row = (i / 20) % 12;
            let phase = i as f64 * 0.618_033_988_75;
            let x = -300.0 + col as f64 * 30.0;
            let y = -180.0 + row as f64 * 32.0;
            let points = (0..1_000).map(|j| {
                let t = j as f64 / 999.0;
                point(x + 95.0 * (t - 0.5) + 10.0 * (t * 13.0 + phase).sin(),
                      y + 34.0 * (t * 6.0 + phase).sin() + 8.0 * (t * 37.0 + phase).cos())
            }).collect();
            add_part(points, Style { color: palette[i % palette.len()], fill: None, width: 2.0, closed: false, pattern: &[] }, false);
        }
        for i in 0..12 {
            let x = -250.0 + (i % 4) as f64 * 160.0;
            let y = -145.0 + (i / 4) as f64 * 140.0;
            add_part(vec![point(x - 24.0, y - 25.0), point(x + 34.0, y - 20.0),
                          point(x + 26.0, y + 30.0), point(x - 30.0, y + 19.0)],
                     Style { color: [170,109,25], fill: Some(([220,159,47], 64)), width: 1.5, closed: true, pattern: &[] }, false);
        }
        let grid = Style { color: [70,95,95], fill: None, width: 1.0, closed: false, pattern: &[] };
        for i in 0..8 {
            let x = -350.0 + i as f64 * 100.0;
            add_part(vec![point(x, -250.0), point(x, 250.0)], grid, true);
        }
        for i in 0..6 {
            let y = -250.0 + i as f64 * 100.0;
            add_part(vec![point(-350.0, y), point(350.0, y)], grid, true);
        }
        out.tracks = track_vertices / 1_000;
        out.polygons = 12;
        out.grid_parts = 14;
        for i in 0..200 {
            let x = -300.0 + (i % 20) as f64 * 31.0;
            let y = -180.0 + (i / 20) as f64 * 39.0;
            out.markers.push(Marker { position: point(x, y), color: [185,50,45], grid: false });
        }
        out.waypoints = 200;
        for i in 0..8 {
            for j in 0..6 {
                out.markers.push(Marker { position: point(-350.0 + i as f64 * 100.0, -250.0 + j as f64 * 100.0),
                                          color: [70,95,95], grid: true });
            }
        }
        out.grid_nodes = 48;
        Ok(out)
    }

    /// A data input can be a file or a directory (non-recursive, sorted).
    /// Explicit --grid files use muted drawing styles, even if they also
    /// occur in a --data directory. Canonical paths prevent double loading.
    /// No guessing based on file names or point counts. All inputs read-only.
    pub fn load(inputs: &[PathBuf], grids: &[PathBuf]) -> io::Result<Self> {
        let mut out = Self::default();
        let mut seen = HashSet::new();
        let mut grid_files = Vec::new();
        for p in grids {
            if !supported(p) { return Err(io::Error::other("--grid expects a supported geodata file")); }
            if seen.insert(std::fs::canonicalize(p)?) { grid_files.push(p); }
        }
        for p in inputs {
            if p.is_dir() {
                let mut files = Vec::new();
                for e in std::fs::read_dir(p)? {
                    let e = e?; let path = e.path();
                    if e.file_type()?.is_file() && supported(&path) { files.push(path); }
                }
                files.sort();
                for path in files {
                    if seen.insert(std::fs::canonicalize(&path)?) { out.load_one(&path, false)?; }
                }
            } else if seen.insert(std::fs::canonicalize(p)?) { out.load_one(p, false)?; }
        }
        for p in grid_files { out.load_one(p, true)?; }
        Ok(out)
    }
    fn load_one(&mut self, path: &Path, grid: bool) -> io::Result<()> {
        let data = read(path).map_err(|e| io::Error::other(format!("{}: {e}", path.display())))?;
        if !data.warnings.is_empty() {
            eprintln!("[slint-s3] {}: {} geoio warnings; first: {}", path.display(), data.warnings.len(), data.warnings[0]);
        }
        self.add(data, grid)?;
        self.files += 1;
        Ok(())
    }
    fn add(&mut self, data: geoio::GeoData, grid: bool) -> io::Result<()> {
        // Bound total retained geometry, including points and singletons.
        let mut incoming = data.waypoints.len();
        for track in &data.tracks {
            for seg in &track.segments { incoming = incoming.saturating_add(seg.len()); }
        }
        if self.vertices.saturating_add(self.markers.len()).saturating_add(incoming) > MAX_VERTICES {
            return Err(io::Error::other("geometry exceeds 5,000,000 vertices/markers"));
        }
        for t in data.tracks {
            // Same PLT polygon flags as the production importer. For this
            // test no hatching or GPX-specific colour resolution is required.
            let closed = !grid && matches!(t.style.poly_flag, 10 | 20);
            let style = if grid {
                Style { color: [70,95,95], fill: None, width: 1.0, closed: false, pattern: &[] }
            } else {
                Style { color: bgr(t.style.color), fill: (closed && t.style.fill_style != 1).then(|| (bgr(t.style.fill_color), 64)),
                    width: render_line_width(t.style.width as f32), closed,
                    pattern: &[] }
            };
            if !grid { if closed { self.polygons += 1; } else { self.tracks += 1; } }
            for segment in t.segments {
                self.add_segment(segment.into_iter().map(|p| (p.lat, p.lon)), style, grid);
            }
        }
        for w in data.waypoints {
            if let Some(position) = project(w.lat, w.lon) {
                self.markers.push(Marker { position, color: if grid { [70,95,95] } else { w.bg_color }, grid });
                if grid { self.grid_nodes += 1; } else { self.waypoints += 1; }
            } else { self.skipped += 1; }
        }
        Ok(())
    }
    /// Read the already decoded session objects, not their original file paths.
    /// Visibility, line/fill colors and line styles are respected. Labels,
    /// grid and rich waypoint symbols remain deferred.
    #[allow(dead_code)] // Used by the desktop shell, not the benchmark binaries.
    pub fn from_session_objects(
        tracks: &[std::sync::Arc<foxy_core::domain::Track>],
        waypoints: &[std::sync::Arc<foxy_core::domain::Waypoint>],
    ) -> io::Result<Self> {
        use foxy_core::domain::{FillType, PolyType};
        let incoming = tracks.iter().filter(|t| t.visible)
            .flat_map(|t| t.segments.iter())
            .fold(waypoints.iter().filter(|w| w.visible).count(),
                |n, segment| n.saturating_add(segment.points.len()));
        if incoming > MAX_VERTICES {
            return Err(io::Error::other("geometry exceeds 5,000,000 vertices/markers"));
        }
        let mut out = Self::default();
        for t in tracks.iter().filter(|t| t.visible) {
            let closed = t.area.is_some() || t.props.poly_type == PolyType::Polygon;
            let style = Style {
                color: t.props.line_color,
                fill: (closed && t.props.fill_type != FillType::None).then(|| (t.props.fill_color, (t.props.fill_type.opacity() * 255.0).round() as u8)),
                width: render_line_width(t.props.line_width),
                closed, pattern: t.props.line_style.dash_pattern(),
            };
            if closed { out.polygons += 1; } else { out.tracks += 1; }
            for segment in t.segments.iter() {
                out.add_segment(segment.points.iter().map(|p| (p.lat, p.lon)), style, false);
            }
        }
        for w in waypoints.iter().filter(|w| w.visible) {
            if let Some(position) = project(w.lat, w.lon) {
                out.markers.push(Marker { position, color: w.bg_color, grid: false });
                out.waypoints += 1;
            } else { out.skipped += 1; }
        }
        Ok(out)
    }

    /// Selection uses the same source vertices and styles, but no polygon
    /// fills or markers. The independent layer draws a white casing followed
    /// by the original stroke, without mutating the normal scene.
    #[allow(dead_code)]
    pub fn from_selected_tracks(tracks: &[std::sync::Arc<foxy_core::domain::Track>]) -> io::Result<Self> {
        let mut out = Self::from_session_objects(tracks, &[])?;
        out.selection_overlay = true;
        out.markers.clear();
        for part in &mut out.parts { part.style.fill = None; }
        Ok(out)
    }

    /// Bounds of the actual selection paths (single-point markers are excluded).
    pub(crate) fn selection_bounds(&self) -> Option<Bounds> {
        self.parts.iter().map(|p| p.bounds).reduce(|a,b| Bounds {
            min_x:a.min_x.min(b.min_x),min_y:a.min_y.min(b.min_y),
            max_x:a.max_x.max(b.max_x),max_y:a.max_y.max(b.max_y),
        })
    }

    /// Logical-pixel margin for selection bounds checks, including white casing.
    pub(crate) fn selection_margin(&self) -> f64 {
        self.parts.iter().map(|p| stroke_margin(p.style.width,1.0,true)).fold(16.0,f64::max)
    }

    /// Separate the original polygon-first drawing passes without copying
    /// projected vertices. Broken rings may contribute to either pass.
    pub(crate) fn into_selection_passes(self) -> Vec<(u8,Self)> {
        let mut closed=Self {selection_overlay:true,..Self::default()};
        let mut open=Self {selection_overlay:true,..Self::default()};
        for part in self.parts {
            let dest=if part.style.closed {&mut closed} else {&mut open};
            dest.vertices+=part.points.len();
            dest.parts.push(part);
        }
        vec![(0,closed),(1,open)]
    }

    /// The caller verifies the source segment identity and polygon kind.
    /// A style preview can reuse the complete original projected geometry.
    pub(crate) fn restyle_selected_track(&mut self, track:&foxy_core::domain::Track) {
        for part in &mut self.parts {
            part.style.color=track.props.line_color;
            part.style.width=render_line_width(track.props.line_width);
            part.style.pattern=track.props.line_style.dash_pattern();
        }
    }

    fn add_segment(&mut self, segment: impl IntoIterator<Item = (f64, f64)>, style: Style, grid: bool) {
        let ProjectedSegment { runs, broken, skipped } = project_segment(segment);
        self.skipped += skipped;
        for run in runs {
            let points = run.points;
            if points.len() == 1 {
                self.markers.push(Marker { position: points[0], color: style.color, grid });
                continue;
            }
            let Some(bounds) = Bounds::of(&points) else { continue; };
            let closed = style.closed && source_run_can_close(&points, broken);
            self.vertices += points.len();
            if grid { self.grid_parts += 1; }
            self.parts.push(Part { points, bounds, style: Style { closed, fill: if closed { style.fill } else { None }, ..style }, grid });
        }
    }

    /// Diagnostic-only filter, applied once to the loaded in-memory scene.
    /// Keep all line parts and ordinary markers, including their source order.
    pub fn remove_grid_markers(&mut self) -> usize {
        let before = self.markers.len();
        self.markers.retain(|marker| !marker.grid);
        self.grid_nodes = 0;
        before - self.markers.len()
    }
    pub fn available(&self) -> bool { !self.parts.is_empty() || !self.markers.is_empty() }
    pub fn report(&self) {
        println!("[slint-s3] files={} tracks={} polygons={} waypoints={} grid_parts={} grid_nodes={} parts={} vertices={} markers={} skipped={} projected_mib={:.2}",
            self.files, self.tracks, self.polygons, self.waypoints, self.grid_parts, self.grid_nodes, self.parts.len(),
            self.vertices, self.markers.len(), self.skipped,
            (self.parts.iter().map(|p| p.points.capacity() * std::mem::size_of::<Point>()).sum::<usize>()
                + self.parts.capacity() * std::mem::size_of::<Part>() + self.markers.capacity() * std::mem::size_of::<Marker>()) as f64 / 1048576.0);
    }
    /// Render once per camera change. Source coordinates are preprojected in
    /// f64, so high zoom does not lose precision. Cull whole offscreen parts;
    /// The reference mode submits all vertices; the optional LOD is applied
    /// to the current projected scale only, never to polygons or grid lines.
    pub fn draw(&self, bytes: &mut [u8], r: Raster, v: Viewport, c: Camera,
                mut sprites: Option<&mut MarkerSprites>, track_lod: bool, native_grid: bool, native_tracks: bool) -> DrawStats {
        let clear_start = Instant::now();
        let mut pixmap = PixmapMut::from_bytes(bytes, r.width, r.height).expect("matching RGBA8 buffer");
        pixmap.fill(Color::from_rgba8(0,0,0,0));
        let clear_ms = clear_start.elapsed().as_secs_f64() * 1000.0;
        let (cx,cy) = c.world_position(); let size = c.world_size();
        let pad = 12.0;
        let bounds = Bounds { min_x: cx-(v.w/2.0+pad)/size, max_x: cx+(v.w/2.0+pad)/size,
            min_y: cy-(v.h/2.0+pad)/size, max_y: cy+(v.h/2.0+pad)/size };
        let projection = c.projection(v);
        let pixel = |p: Point| r.logical_to_pixel(projection.world_to_screen(p));
        let dpi = r.sx().min(r.sy()) as f32;
        let tx = Transform::identity(); let mut stats = DrawStats { clear_ms, ..DrawStats::default() };
        if let Some(cache) = sprites.as_deref_mut() { cache.prepare(dpi); }
        // If Raster caps the buffer size, use the actual screen DPI anyway:
        // the simplification error remains bounded in screen pixels after
        // Slint scales the image back to the viewport.
        let tolerance = TRACK_LOD_PX / (size * v.dpi.max(r.sx()).max(r.sy()));
        let mut simplified = Vec::new();
        // Draw polygon fills before line tracks, and marker symbols last.
        // Measure each object without changing the order (overlaps included).
        for closed in [true, false] {
            for part in self.parts.iter().filter(|p| p.style.closed == closed && !(native_grid && p.grid) && !(native_tracks && !p.grid && !closed) && p.bounds.intersects(bounds.expanded((stroke_margin(p.style.width,1.0,self.selection_overlay)-pad).max(0.0)/size))) {
                let part_start = Instant::now();
                let is_track = !closed && !part.grid;
                let points = if is_track && track_lod && !self.selection_overlay && part.style.pattern.is_empty() {
                    let lod_start = Instant::now();
                    simplify_track(&part.points, tolerance, &mut simplified);
                    stats.track_lod_ms += lod_start.elapsed().as_secs_f64() * 1000.0;
                    simplified.as_slice()
                } else { part.points.as_slice() };
                if is_track {
                    stats.track_source_vertices += part.points.len();
                    stats.track_drawn_vertices += points.len();
                }
                let mut b = PathBuilder::new();
                for (i,&p) in points.iter().enumerate() {
                    let (x,y) = pixel(p);
                    if i == 0 { b.move_to(x as f32,y as f32); } else { b.line_to(x as f32,y as f32); }
                }
                if closed { b.close(); }
                if let Some(path) = b.finish() {
                    if let Some((fill, alpha)) = part.style.fill { pixmap.fill_path(&path, &paint(fill, alpha), FillRule::EvenOdd, tx, None); }
                    if part.style.pattern.is_empty() {
                        draw_line(&mut pixmap, &path, part.style, dpi, self.selection_overlay);
                    } else {
                        let raster_v = Viewport { w:f64::from(r.width), h:f64::from(r.height), dpi:1.0 };
                        if let Some(outline) = patterned_path(points, &pixel, raster_v, part.style.pattern, f64::from(dpi), closed, stroke_margin(part.style.width,f64::from(dpi),self.selection_overlay)) {
                            draw_line(&mut pixmap, &outline, part.style, dpi, self.selection_overlay);
                        }
                    }
                    stats.parts += 1; stats.vertices += part.points.len();
                    if closed { stats.polygon_parts += 1; }
                }
                let ms = part_start.elapsed().as_secs_f64() * 1000.0;
                if part.grid { stats.grid_line_ms += ms; }
                else if closed { stats.polygon_ms += ms; }
                else { stats.track_ms += ms; }
            }
        }
        for m in self.markers.iter().filter(|m| bounds.contains(m.position)) {
            let marker_start = Instant::now();
            let (x,y) = pixel(m.position);
            let drawn = if let Some(cache) = sprites.as_deref_mut() {
                match cache.draw(&mut pixmap, m, x, y, dpi) {
                    Some(true) => { stats.sprite_hits += 1; true }
                    Some(false) => { stats.sprite_builds += 1; true }
                    None => { stats.sprite_fallbacks += 1; draw_marker(&mut pixmap, m, x as f32, y as f32, dpi) }
                }
            } else { draw_marker(&mut pixmap, m, x as f32, y as f32, dpi) };
            let ms = marker_start.elapsed().as_secs_f64() * 1000.0;
            if m.grid { stats.grid_node_ms += ms; } else { stats.waypoint_ms += ms; }
            if drawn {
                stats.markers += 1;
                if m.grid { stats.grid_markers += 1; } else { stats.waypoint_markers += 1; }
            }
        }
        if let Some(cache) = sprites { stats.sprite_bytes = cache.bytes; }
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::clip_grid_edge;

    #[test]
    fn display_width_keeps_wide_finite_styles_and_bounds_pathological_input() {
        for width in [1.0, 8.0, 9.0, 12.5, 64.0, MAX_LINE_WIDTH] {
            assert_eq!(render_line_width(width), width);
        }
        assert_eq!(render_line_width(0.0),1.0);
        assert_eq!(render_line_width(f32::NAN),1.0);
        assert_eq!(render_line_width(f32::INFINITY),MAX_LINE_WIDTH);
        assert_eq!(render_line_width(1000.0),MAX_LINE_WIDTH);
    }

    #[test]
    fn wide_strokes_keep_offscreen_centrelines_and_tile_seams() {
        use foxy_core::domain::LineStyle;
        // The entire centreline lies outside the tile. The old 8 px width
        // and fixed culling margin both lost this visible portion of the stroke.
        for dpi in [1.0,2.0] { for selected in [false,true] { for closed in [false,true] {
            for pattern in [LineStyle::Solid,LineStyle::Dash] {
                let mut g=Geometry::default();
                g.selection_overlay=selected;
                let mut points=vec![(-128.0,-20.0),(512.0,-20.0)];
                if closed { points.extend([(512.0,-100.0),(-128.0,-100.0)]); }
                g.parts.push(Part {bounds:Bounds::of(&points).unwrap(),points,
                    style:Style {color:[220,20,20],fill:None,width:64.0,closed,pattern:pattern.dash_pattern()},grid:false});
                let scene=g.line_tile_scene(dpi,dpi,false,false);
                let whole=scene.render(0.0,0.0,256).unwrap().unwrap();
                let pixel=|x:usize,y:usize| &whole[(y*256+x)*4..(y*256+x)*4+4];
                let x=(4.0*dpi) as usize;
                assert!(pixel(x,(4.0*dpi) as usize)[3]>200);
                assert_eq!(pixel(x,(16.0*dpi) as usize)[3],0);
                if selected && pattern==LineStyle::Solid {
                    assert_eq!(pixel(x,(12.0*dpi) as usize), &[255,255,255,255]);
                }
                for tx in 0..2usize {
                    let tile=scene.render((tx*128) as f64,0.0,128).unwrap().unwrap();
                    for y in 0..128usize {
                        let offset=(y*256+tx*128)*4;
                        assert_eq!(&tile[y*128*4..(y+1)*128*4],&whole[offset..offset+128*4],
                            "dpi={dpi} selected={selected} closed={closed} pattern={pattern:?} tile={tx} row={y}");
                    }
                }
            }
        }}}
    }

    #[test]
    fn wide_patterned_lines_keep_block_culling_equivalent() {
        let mut g=Geometry::default();
        g.selection_overlay=true;
        let points:Vec<_>=(0..=1024).map(|i|(-8192.0+16.0*i as f64,-20.0)).collect();
        g.parts.push(Part {bounds:Bounds::of(&points).unwrap(),points,
            style:Style {color:[20,40,220],fill:None,width:64.0,closed:false,
                pattern:foxy_core::domain::LineStyle::Dash.dash_pattern()},grid:false});
        let reference=g.line_tile_scene(1.0,1.0,false,false);
        let mut indexed=g.line_tile_scene(1.0,1.0,false,false);
        indexed.build_edge_blocks();
        let (mut original,mut optimized)=(TileWork::default(),TileWork::default());
        let a=reference.render_counted(0.0,0.0,256,&mut original).unwrap().unwrap();
        let b=indexed.render_counted(0.0,0.0,256,&mut optimized).unwrap().unwrap();
        assert_eq!(a,b);
        assert!(optimized.skipped_edges>0);
        assert_eq!(original.tested_edges,optimized.tested_edges+optimized.skipped_edges);
    }

    #[test]
    fn wide_line_survives_full_raster_and_native_path_culling() {
        let v=Viewport::new(128.0,128.0,1.0).unwrap();
        let c=Camera::from_lat_lon(55.0,37.0,13.0).unwrap();
        let projection=c.projection(v);
        let points=vec![projection.screen_to_world((-128.0,-20.0)),
            projection.screen_to_world((512.0,-20.0))];
        let mut g=Geometry::default();
        g.parts.push(Part {bounds:Bounds::of(&points).unwrap(),points,
            style:Style {color:[220,20,20],fill:None,width:64.0,closed:false,pattern:&[]},grid:false});
        let r=Raster::new(v);
        let mut bytes=vec![0;r.width as usize*r.height as usize*4];
        let stats=g.draw(&mut bytes,r,v,c,None,false,false,false);
        assert_eq!(stats.parts,1);
        assert!(bytes[(4*r.width as usize+4)*4+3]>200);
        assert_eq!(bytes[(16*r.width as usize+4)*4+3],0);
        let native=g.native_tracks(v,c,r,false,&mut DrawStats::default());
        assert_eq!(native.len(),1);
        assert_eq!(native[0].width,64.0);
    }

    fn load_gpx(text: &str) -> Geometry {
        let mut g = Geometry::default(); g.add(geoio::gpx::read(text.as_bytes()).unwrap(), false).unwrap(); g
    }
    #[test]
    fn tile_edge_blocks_preserve_pixels_and_skip_only_rejected_edges() {
        let mut g = Geometry::default();
        // Long, winding line with excursions and a return over its own bounds.
        // Some real joins lie on the shared vertices of adjacent blocks.
        let mut points: Vec<Point> = (0..=1024).map(|i| {
            let t = i as f64/1024.0;
            (0.05+0.9*t,0.5+0.3*(t*30.0).sin())
        }).collect();
        points.extend((0..=1024).rev().map(|i| {
            let t = i as f64/1024.0;
            (0.05+0.9*t,0.4+0.2*(t*33.0).cos())
        }));
        g.parts.push(Part { bounds:Bounds::of(&points).unwrap(),points,
            style:Style { color:[220,20,20],fill:None,width:3.0,closed:false, pattern: &[] },grid:false });
        for lod in [false,true] {
            let reference = g.line_tile_scene(4096.0,1.25,lod,false);
            let mut indexed = g.line_tile_scene(4096.0,1.25,lod,false);
            indexed.build_edge_blocks();
            let (mut original,mut optimized) = (TileWork::default(),TileWork::default());
            for (x,y) in [(0.0,1024.0),(512.0,512.0),(1024.0,2048.0),
                          (1792.0,1536.0),(3072.0,2560.0),(3584.0,1536.0)] {
                for side in [128,256,512] {
                    let a = reference.render_counted(x,y,side,&mut original).unwrap();
                    let b = indexed.render_counted(x,y,side,&mut optimized).unwrap();
                    assert_eq!(a,b,"lod={lod}, tile=({x},{y},{side})");
                }
            }
            assert_eq!(original.tested_edges,optimized.tested_edges+optimized.skipped_edges);
            if !lod { assert!(optimized.skipped_edges>0 && optimized.tested_edges>0); }
        }
    }
    #[test]
    fn line_tiles_keep_crossing_and_skip_empty_tiles() {
        let mut g = Geometry::default();
        let points = vec![(0.0,0.25),(1.0,0.25)];
        g.parts.push(Part { bounds:Bounds::of(&points).unwrap(),points,
            style:Style { color:[220,20,20],fill:None,width:3.0,closed:false, pattern: &[] },grid:false });
        let scene = g.line_tile_scene(1024.0,1.0,true,false);
        let a = scene.render(0.0,0.0,512).unwrap().unwrap();
        let b = scene.render(512.0,0.0,512).unwrap().unwrap();
        for y in 250..262 {
            assert_eq!(&a[(y*512+511)*4..(y*512+512)*4],&b[y*512*4..y*512*4+4]);
        }
        assert!(a[(256*512+511)*4+3]>0);
        assert!(b[256*512*4+3]>0);
        assert!(scene.render(0.0,512.0,512).unwrap().is_none());
    }
    #[test]
    fn patterned_tiles_match_larger_tile_at_every_boundary() {
        use foxy_core::domain::LineStyle;
        for style in [LineStyle::Dash, LineStyle::Dot, LineStyle::DashDot, LineStyle::DashDotDot] {
            for dpi in [1.0, 2.0] {
                let mut g = Geometry::default();
                // A long edge crosses several tiles; another starts at the
                // original vertex inside the image. No simplification allowed.
                let points = vec![(-1000.0,64.5),(173.0,64.5),(1000.0,64.5)];
                g.parts.push(Part { bounds:Bounds::of(&points).unwrap(),points,
                    style:Style {color:[220,20,20],fill:None,width:2.0,closed:false,pattern:style.dash_pattern()},grid:false });
                let scene = g.line_tile_scene(1.0,dpi,true,false);
                assert_eq!(scene.lines[0].points.len(),3);
                let whole = scene.render(0.0,0.0,256).unwrap().unwrap();
                let left = scene.render(0.0,0.0,128).unwrap().unwrap();
                let right = scene.render(128.0,0.0,128).unwrap().unwrap();
                for y in 0..128 {
                    let row = &whole[y*256*4..(y+1)*256*4];
                    assert_eq!(&row[..128*4], &left[y*128*4..(y+1)*128*4]);
                    assert_eq!(&row[128*4..], &right[y*128*4..(y+1)*128*4]);
                }
                let alpha = |x: usize| whole[(64*256+x)*4+3];
                assert!(alpha(173)>0); // Iced starts a new dash at each vertex.
                assert!((0..256).any(|x| alpha(x)==0));
                assert!((0..256).any(|x| alpha(x)>200));
            }
        }
    }
    #[test]
    fn patterned_outline_keeps_polygon_closing_edge_and_fill() {
        use foxy_core::domain::LineStyle;
        let mut g = Geometry::default();
        let points = vec![(16.0,16.0),(112.0,16.0),(112.0,112.0),(16.0,112.0)];
        g.parts.push(Part {bounds:Bounds::of(&points).unwrap(),points,
            style:Style {color:[220,20,20],fill: Some(([10,120,200], 64)),width:2.0,closed:true,pattern:LineStyle::Dash.dash_pattern()},grid:false});
        let pixels = g.line_tile_scene(1.0,1.0,true,false).render(0.0,0.0,128).unwrap().unwrap();
        let alpha = |x: usize,y: usize| pixels[(y*128+x)*4+3];
        assert_eq!(alpha(64,64),64);
        assert!(alpha(16,108)>200); // closing edge starts at y=112
        assert!(alpha(16,99)<100); // gap in the closing edge
    }
    #[test]
    fn session_polygon_fill_uses_core_opacity_and_type() {
        use foxy_core::domain::{AreaKind, FileSource, FillType, PolyType, Track, TrackPoint, TrackProps, TrackSegment};
        use std::sync::Arc;
        let points = [(-10.0,-10.0), (-10.0,10.0), (10.0,10.0), (10.0,-10.0)]
            .into_iter().map(|(lat,lon)| TrackPoint { lon, lat, ele: None, time: None,
                hdop: None, speed_m_s: None }).collect();
        let mut t = Track { id: 1, name: "polygon".into(), color: [200,0,0], visible: true,
            segments: vec![TrackSegment { points }].into(), source: FileSource::New,
            props: TrackProps { poly_type: PolyType::Polygon, fill_color: [10,120,200], ..Default::default() },
            area: None, needs_simplification: false, cached_points: 0, cached_distance_m: 0.0 };
        for (style, alpha) in [(FillType::None,0), (FillType::Solid,255), (FillType::Diagonal1,77),
            (FillType::Diagonal2,77), (FillType::CrossHatch,77), (FillType::DiagCross,77),
            (FillType::Horizontal,77), (FillType::Vertical,77)] {
            t.props.fill_type = style;
            let g = Geometry::from_session_objects(&[Arc::new(t.clone())], &[]).unwrap();
            let scene = g.line_tile_scene(1024.0,1.0,true,false);
            let tile = scene.render(496.0,496.0,32).unwrap();
            if alpha == 0 { assert!(tile.is_none()); }
            else { assert!(tile.unwrap().chunks_exact(4).all(|p| p[3] == alpha)); }
        }
        t.props.poly_type = PolyType::Line;
        t.props.fill_type = FillType::Solid;
        let g = Geometry::from_session_objects(&[Arc::new(t.clone())], &[]).unwrap();
        assert!(!g.parts[0].style.closed);
        assert!(g.parts[0].style.fill.is_none());
        t.area = Some(AreaKind::Circle { center_lon: 0.0, center_lat: 0.0, radius_m: 100.0 });
        let g = Geometry::from_session_objects(&[Arc::new(t)], &[]).unwrap();
        assert!(g.parts[0].style.closed);
        assert_eq!(g.parts[0].style.fill, Some(([10,120,200],255)));
    }
    #[test]
    fn selected_line_has_white_casing_and_keeps_pattern_gaps() {
        use foxy_core::domain::LineStyle;
        let mut g = Geometry::default();
        g.selection_overlay = true;
        let points = vec![(-1000.0,64.0),(173.0,64.0),(1000.0,64.0)];
        g.parts.push(Part { bounds:Bounds::of(&points).unwrap(),points,
            style:Style {color:[220,20,20],fill:None,width:2.0,closed:false,pattern:LineStyle::Dash.dash_pattern()},grid:false });
        let scene = g.line_tile_scene(1.0,1.0,true,false);
        assert_eq!(scene.lines[0].points.len(),3);
        let whole = scene.render(0.0,0.0,256).unwrap().unwrap();
        let left = scene.render(0.0,0.0,128).unwrap().unwrap();
        let right = scene.render(128.0,0.0,128).unwrap().unwrap();
        for y in 0..128 {
            let row = &whole[y*256*4..(y+1)*256*4];
            assert_eq!(&row[..128*4], &left[y*128*4..(y+1)*128*4]);
            assert_eq!(&row[128*4..], &right[y*128*4..(y+1)*128*4]);
        }
        assert!((0..256).any(|x| whole[(64*256+x)*4+3]==0));
        assert!(whole.chunks_exact(4).any(|p| p == [255,255,255,255]));
    }

    #[test]
    fn polygon_tiles_keep_fill_and_real_outline() {
        let mut g = Geometry::default();
        let points = vec![(0.125,0.125),(0.875,0.125),(0.875,0.875),(0.125,0.875)];
        g.parts.push(Part { bounds:Bounds::of(&points).unwrap(),points,
            style:Style { color:[220,20,20],fill: Some(([10,120,200], 64)),width:4.0,closed:true, pattern: &[] },grid:false });
        assert!(g.has_polygon_parts());
        let scene = g.line_tile_scene(1024.0,1.0,true,false);
        let mut stats = DrawStats::default();
        scene.add_stats(&mut stats);
        assert_eq!((stats.parts,stats.polygon_parts,stats.vertices,stats.track_source_vertices),(1,1,4,0));
        let interior = scene.render(384.0,384.0,256).unwrap().unwrap();
        assert!(interior.chunks_exact(4).all(|p| p[3]==64)); // no artificial border
        let edge = scene.render(0.0,384.0,256).unwrap().unwrap();
        assert_eq!(edge[(128*256+64)*4+3],0);
        assert_eq!(edge[(128*256+128)*4+3],255); // closing edge
        assert_eq!(edge[(128*256+200)*4+3],64);
        assert!(scene.render(0.0,0.0,64).unwrap().is_none());
        g.parts[0].style.fill=None;
        let hollow=g.line_tile_scene(1024.0,1.0,true,false);
        assert!(hollow.render(384.0,384.0,256).unwrap().is_none());
    }
    #[test]
    fn concave_polygon_fill_and_outline_cross_tile_edges() {
        let mut g=Geometry::default();
        let points=vec![(0.125,0.125),(0.875,0.125),(0.875,0.375),(0.375,0.375),
                        (0.375,0.875),(0.125,0.875),(0.125,0.125)];
        g.parts.push(Part {bounds:Bounds::of(&points).unwrap(),points,
            style:Style {color:[220,20,20],fill: Some(([10,120,200], 64)),width:4.0,closed:true, pattern: &[]},grid:false});
        let scene=g.line_tile_scene(1024.0,1.0,true,false);
        let whole=scene.render(0.0,0.0,1024).unwrap().unwrap();
        for ty in 0..4usize { for tx in 0..4usize {
            let part=scene.render((tx*256) as f64,(ty*256) as f64,256).unwrap();
            let part=part.unwrap_or_else(||vec![0;256*256*4]);
            for y in 0..256usize {
                let a=((ty*256+y)*1024+tx*256)*4;
                assert_eq!(&part[y*256*4..(y+1)*256*4],&whole[a..a+256*4]);
            }
        }}
    }
    #[test]
    fn tiled_grid_nodes_cross_tile_edges_and_waypoints_stay_native() {
        let mut g = Geometry::default();
        g.markers.push(Marker { position:(0.5,0.5),color:[70,95,95],grid:true });
        g.markers.push(Marker { position:(0.25,0.25),color:[220,20,20],grid:false });
        let old = g.line_tile_scene(1024.0,1.25,false,false);
        assert!(old.render(0.0,0.0,512).unwrap().is_none());
        let scene = g.line_tile_scene(1024.0,1.25,false,true);
        // The grid node is exactly at the intersection of four tiles.
        let whole = scene.render(0.0,0.0,1024).unwrap().unwrap();
        for ty in 0..2usize { for tx in 0..2usize {
            let part = scene.render((tx*512) as f64,(ty*512) as f64,512).unwrap().unwrap();
            assert!(part.chunks_exact(4).any(|p| p[3] != 0));
            for y in 0..512usize {
                let a = ((ty*512+y)*1024+tx*512)*4;
                assert_eq!(&part[y*512*4..(y+1)*512*4],&whole[a..a+512*4]);
            }
        }}
        assert_eq!(whole[(256*1024+256)*4+3],0); // waypoint not baked
        assert!(scene.render(1024.0,0.0,512).unwrap().is_none());
        let c = Camera::from_lat_lon(0.0,0.0,0.0).unwrap();
        let v = Viewport::new(300.0,300.0,1.25).unwrap();
        let r = Raster::new(v);
        let mut stats = DrawStats::default();
        let rows = g.native_markers_filtered(v,c,r,&mut stats,true);
        assert_eq!(rows.len(),1);
        assert_eq!(rows[0].id,1);
        assert_eq!((stats.markers,stats.grid_markers,stats.waypoint_markers),(2,1,1));
    }
    #[test]
    fn preserves_segments_and_rejects_dateline_chord() {
        let g = load_gpx("<gpx><trk><trkseg><trkpt lat='0' lon='179'/><trkpt lat='0' lon='-179'/></trkseg><trkseg><trkpt lat='1' lon='1'/><trkpt lat='2' lon='2'/></trkseg></trk></gpx>");
        assert_eq!(g.tracks,1); assert_eq!(g.parts.len(),1); assert_eq!(g.vertices,2); assert_eq!(g.markers.len(),2);
    }
    #[test]
    fn real_coordinates_overlay_and_offscreen_culling() {
        let g = load_gpx("<gpx><trk><trkseg><trkpt lat='54.888' lon='83.06'/><trkpt lat='54.889' lon='83.07'/></trkseg></trk><wpt lat='54.888' lon='83.06'><name>Test</name></wpt></gpx>");
        let v = Viewport::new(984.0,580.0,1.25).unwrap(); let r = Raster::new(v);
        let mut bytes = vec![0; r.width as usize*r.height as usize*4];
        let c = Camera::from_lat_lon(54.888521,83.065862,13.0).unwrap();
        let s = g.draw(&mut bytes,r,v,c,None,false,false,false); assert_eq!((s.parts,s.vertices,s.markers),(1,2,1));
        assert!(bytes.chunks_exact(4).any(|p| p[3]>0)); assert!(bytes.chunks_exact(4).any(|p| p[3]==0));
        let s = g.draw(&mut bytes,r,v,Camera::from_lat_lon(0.0,0.0,13.0).unwrap(),None,false,false,false);
        assert_eq!((s.parts,s.vertices,s.markers),(0,0,0)); assert!(bytes.iter().all(|&b| b==0));
    }
    #[test]
    fn close_zoom_geometry_remains_visible_in_frame_and_tile() {
        let g = load_gpx("<gpx><trk><trkseg><trkpt lat='55.0' lon='82.99998'/><trkpt lat='55.0' lon='83.00002'/></trkseg></trk></gpx>");
        let c = Camera::from_lat_lon(55.0,83.0,foxy_core::map::xyz::MAX_CAMERA_ZOOM).unwrap();
        let v = Viewport::new(512.0,512.0,1.25).unwrap();
        let r = Raster::new(v);
        let mut bytes = vec![0; r.width as usize*r.height as usize*4];
        let stats = g.draw(&mut bytes,r,v,c,None,true,false,false);
        assert_eq!((stats.parts,stats.vertices),(1,2));
        assert!(bytes.chunks_exact(4).any(|p| p[3]>0));
        let scale = c.world_size()*v.dpi;
        let (x,y) = c.world_position();
        let tile = g.line_tile_scene(scale,v.dpi,true,false)
            .render(x*scale-256.0,y*scale-256.0,512).unwrap().unwrap();
        assert!(tile.chunks_exact(4).any(|p| p[3]>0));
    }

    #[test]
    fn stress_fixture_counts_and_bounds() {
        for (lat, lon, zoom) in [(54.888521, 83.065862, 13.0), (0.0, 0.0, 0.0), (85.0, 180.0, 19.0)] {
            let c = Camera::from_lat_lon(lat, lon, zoom).unwrap();
            let g = Geometry::stress(c, 10_000).unwrap();
            assert_eq!((g.tracks,g.polygons,g.grid_parts,g.waypoints,g.grid_nodes), (10,12,14,200,48));
            assert_eq!(g.vertices, 10_000 + 12*4 + 14*2);
            assert_eq!(g.markers.len(), 248);
            assert_eq!(g.parts.len(), 36);
            assert!(g.parts.iter().flat_map(|p| &p.points).all(|&(x,y)| (0.0..=1.0).contains(&x) && (0.0..=1.0).contains(&y)));
            assert!(g.markers.iter().all(|m| (0.0..=1.0).contains(&m.position.0) && (0.0..=1.0).contains(&m.position.1)));
            let other = Geometry::stress(c, 10_000).unwrap();
            assert!(g.parts.iter().zip(&other.parts).all(|(a,b)| a.points == b.points));
        }
        let c = Camera::from_lat_lon(0.0,0.0,13.0).unwrap();
        for n in [0,999,1001,1_001_000] { assert!(Geometry::stress(c,n).is_err()); }
    }
    #[test]
    fn explicit_grid_inside_data_directory_is_loaded_once() {
        let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("foxy-slint-grid-{}-{unique}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let grid = dir.join("grid.gpx");
        let track = dir.join("track.gpx");
        let line = "<trk><trkseg><trkpt lat='54' lon='83'/><trkpt lat='54.01' lon='83.01'/></trkseg></trk>";
        std::fs::write(&grid, format!("<gpx>{line}<wpt lat='54' lon='83'><name>A1</name></wpt></gpx>")).unwrap();
        std::fs::write(&track, format!("<gpx>{line}</gpx>")).unwrap();
        let result = Geometry::load(&[dir.clone(), track], &[grid.clone(), grid]);
        std::fs::remove_dir_all(&dir).unwrap();
        let g = result.unwrap();
        assert_eq!((g.files,g.tracks,g.grid_parts,g.waypoints,g.grid_nodes),(2,1,1,0,1));
        assert_eq!(g.parts.iter().filter(|p| p.grid).count(),1);
        assert!(g.markers[0].grid);
    }
    #[test]
    fn marker_sprite_is_reused_and_invalidated_on_dpi_change() {
        let g = load_gpx("<gpx><wpt lat='54' lon='83'><name>A</name></wpt></gpx>");
        let c = Camera::from_lat_lon(54.0,83.0,13.0).unwrap();
        let mut cache = MarkerSprites::default();
        for (dpi, expected_hit) in [(1.0,0),(1.0,1),(2.0,0)] {
            let v = Viewport::new(100.0,100.0,dpi).unwrap();
            let r = Raster::new(v);
            let mut bytes = vec![0; r.width as usize*r.height as usize*4];
            let stats = g.draw(&mut bytes,r,v,c,Some(&mut cache),false,false,false);
            assert_eq!((stats.markers,stats.waypoint_markers,stats.grid_markers),(1,1,0));
            assert_eq!((stats.sprite_hits,stats.sprite_builds,stats.sprite_fallbacks),(expected_hit,1-expected_hit,0));
            assert_eq!(cache.entries.len(),1);
            assert!(cache.bytes <= MAX_SPRITE_BYTES);
            let center = ((r.height/2*r.width + r.width/2)*4) as usize;
            assert_eq!(bytes[center+3],255);
            assert!(bytes.chunks_exact(4).any(|p| p[3]==0));
        }
    }
    #[test]
    fn track_lod_does_not_change_source_or_grid_and_restores_detail_on_zoom() {
        let c = Camera::from_lat_lon(54.0, 83.0, 13.0).unwrap();
        let v = Viewport::new(200.0, 200.0, 1.25).unwrap(); let r = Raster::new(v);
        let (cx, cy) = c.world_position(); let unit = 1.0 / c.world_size();
        let pts = vec![(cx-0.8*unit, cy), (cx,cy+0.2*unit), (cx+0.8*unit,cy)];
        let style = Style {color: [10,100,200], fill: None, width: 2.0, closed: false, pattern: &[]};
        let part = |grid| Part { bounds: Bounds::of(&pts).unwrap(), points: pts.clone(), style, grid };
        let mut g = Geometry::default(); g.parts.extend([part(false),part(true)]); g.vertices=6;
        let mut bytes = vec![0; r.width as usize*r.height as usize*4];
        let baseline = g.draw(&mut bytes,r,v,c,None,false,false,false);
        let simplified = g.draw(&mut bytes,r,v,c,None,true,false,false);
        assert_eq!((baseline.track_source_vertices,baseline.track_drawn_vertices),(3,3));
        assert_eq!((simplified.track_source_vertices,simplified.track_drawn_vertices),(3,2));
        assert_eq!((simplified.parts,simplified.vertices),(2,6));
        let close = Camera::from_lat_lon(54.0,83.0,17.0).unwrap();
        let close = g.draw(&mut bytes,r,v,close,None,true,false,false);
        assert_eq!(close.track_drawn_vertices,3);
        assert_eq!(g.parts[0].points,pts);
        assert_eq!(g.parts[1].points,pts);
    }
    #[test]
    fn native_grid_clips_edges_without_joining_offscreen_excursions() {
        let v = Viewport::new(100.0, 100.0, 1.25).unwrap();
        let c = Camera::from_lat_lon(54.0, 83.0, 13.0).unwrap();
        let (a,b,starts,ends) = clip_grid_edge((-20.0, 20.0), (120.0, 20.0), v).unwrap();
        assert!((a.0 + 8.0).abs() < 1e-10 && (b.0 - 108.0).abs() < 1e-10);
        assert_eq!((a.1,b.1,starts,ends),(20.0,20.0,false,false));
        assert!(clip_grid_edge((-20.0, 5.0), (-20.0, 90.0), v).is_none());
        assert_eq!(clip_grid_edge((10.0, 10.0), (10.0, 10.0), v), Some(((10.0,10.0),(10.0,10.0),true,true)));
        let (cx,cy) = c.world_position(); let size = c.world_size();
        let world = |(x,y): Point| (cx+(x-v.w/2.0)/size, cy+(y-v.h/2.0)/size);
        let points: Vec<_> = [(10.0,10.0),(20.0,20.0),(-50.0,30.0),(-60.0,70.0),(40.0,70.0),(60.0,80.0)]
            .into_iter().map(world).collect();
        let mut g = Geometry::default();
        g.parts.push(Part {bounds: Bounds::of(&points).unwrap(), points, grid: true,
            style: Style {color: [70,95,95], fill: None, width: 1.0, closed: false, pattern: &[]}});
        let path = g.native_grid(v,c);
        assert_eq!((path.parts,path.vertices,path.segments), (1,6,4));
        assert_eq!(path.commands.matches("M ").count(),2);
        assert_eq!(path.commands.matches("L ").count(),4);
        let coords: Vec<_> = path.commands.split_whitespace().filter_map(|s| s.parse::<f64>().ok()).collect();
        assert!(coords.iter().all(|&x| (-8.001..=108.001).contains(&x)));
    }
    #[test]
    fn native_grid_omits_only_grid_lines_from_raster() {
        let c = Camera::from_lat_lon(54.0,83.0,13.0).unwrap();
        let v = Viewport::new(200.0,200.0,1.25).unwrap(); let r = Raster::new(v);
        let mut g = Geometry::default();
        let data = geoio::gpx::read(b"<gpx><trk><trkseg><trkpt lat='54' lon='83'/><trkpt lat='54.001' lon='83.001'/></trkseg></trk><wpt lat='54' lon='83'/></gpx>").unwrap();
        g.add(data, true).unwrap();
        let mut bytes = vec![0; r.width as usize*r.height as usize*4];
        let old = g.draw(&mut bytes,r,v,c,None,false,false,false);
        let new = g.draw(&mut bytes,r,v,c,None,false,true,false);
        assert_eq!((old.parts,old.vertices,old.grid_markers),(1,2,1));
        assert_eq!((new.parts,new.vertices,new.grid_markers),(0,0,1));
        assert_eq!(new.grid_line_ms,0.0);
        assert_eq!(g.native_grid(v,c).segments,1);
        assert!(g.native_grid_supported());
        g.parts[0].points.resize(MAX_NATIVE_GRID_VERTICES+1, (0.5,0.5));
        assert!(!g.native_grid_supported());
    }
    #[test]
    fn diagnostic_grid_marker_filter_preserves_lines_and_waypoints() {
        let c = Camera::from_lat_lon(54.0,83.0,13.0).unwrap();
        let v = Viewport::new(200.0,200.0,1.25).unwrap();
        let r = Raster::new(v);
        let mut g = load_gpx("<gpx><wpt lat='54' lon='83'/></gpx>");
        let grid = geoio::gpx::read(b"<gpx><trk><trkseg><trkpt lat='54' lon='83'/><trkpt lat='54.001' lon='83.001'/></trkseg></trk><wpt lat='54' lon='83'/></gpx>").unwrap();
        g.add(grid, true).unwrap();
        let commands = g.native_grid(v,c).commands;
        let mut before = DrawStats::default();
        assert_eq!(g.native_markers(v,c,r,&mut before).len(), 2);
        assert_eq!((before.waypoint_markers,before.grid_markers), (1,1));
        assert_eq!(g.remove_grid_markers(), 1);
        assert_eq!(g.remove_grid_markers(), 0);
        assert_eq!(g.native_grid(v,c).commands, commands);
        assert_eq!((g.parts.len(),g.grid_parts,g.vertices,g.waypoints,g.grid_nodes), (1,1,2,1,0));
        let mut after = DrawStats::default();
        assert_eq!(g.native_markers(v,c,r,&mut after).len(), 1);
        assert_eq!((after.waypoint_markers,after.grid_markers), (1,0));
        let mut bytes = vec![0; r.width as usize*r.height as usize*4];
        let raster = g.draw(&mut bytes,r,v,c,None,false,false,false);
        assert_eq!((raster.parts,raster.vertices,raster.waypoint_markers,raster.grid_markers), (1,2,1,0));
    }
    #[test]
    fn native_track_paths_keep_styles_parts_and_markers() {
        let c = Camera::from_lat_lon(54.0,83.0,13.0).unwrap();
        let v = Viewport::new(200.0,200.0,1.25).unwrap();
        let r = Raster::new(v);
        let (cx,cy) = c.world_position(); let size = c.world_size();
        let world = |(x,y): Point| (cx+(x-v.w/2.0)/size, cy+(y-v.h/2.0)/size);
        let make = |coords: &[Point], color, width, grid| {
            let points: Vec<_> = coords.iter().copied().map(world).collect();
            Part { bounds: Bounds::of(&points).unwrap(), points, grid,
                style: Style {color, fill: None, width, closed: false, pattern: &[]} }
        };
        let mut g = Geometry::default();
        g.parts.push(make(&[(10.0,10.0),(20.0,20.0),(-50.0,30.0),(-60.0,70.0),(40.0,70.0),(60.0,80.0)], [11,22,33], 3.0, false));
        g.parts.push(make(&[(100.0,100.0),(150.0,120.0)], [44,55,66], 5.0, false));
        g.parts.push(make(&[(0.0,50.0),(200.0,50.0)], [70,95,95], 1.0, true));
        g.markers.push(Marker {position: world((100.0,100.0)), color:[255,0,0], grid:false});
        assert_eq!(g.native_tracks_blocker(true), None);
        assert!(g.native_tracks_blocker(false).is_some());
        let mut bytes = vec![0; r.width as usize*r.height as usize*4];
        let old = g.draw(&mut bytes,r,v,c,None,false,true,false);
        let mut stats = g.draw(&mut bytes,r,v,c,None,false,true,true);
        assert_eq!((stats.parts, stats.vertices, stats.markers), (0,0,1));
        assert_eq!(stats.track_ms,0.0);
        let paths = g.native_tracks(v,c,r,false,&mut stats);
        assert_eq!(paths.len(),2);
        assert_eq!((paths[0].part_id, paths[0].color, paths[0].width), (0,[11,22,33],3.0));
        assert_eq!((paths[1].part_id, paths[1].color, paths[1].width), (1,[44,55,66],5.0));
        assert_eq!(paths[0].commands.matches("M ").count(),2);
        assert_eq!(paths[1].commands.matches("M ").count(),1);
        assert_eq!((stats.parts,stats.vertices,stats.markers),(old.parts,old.vertices,old.markers));
        assert_eq!((stats.track_source_vertices,stats.track_drawn_vertices),(8,8));
        assert_eq!(stats.native_tracks_segments,5);
        assert_eq!(stats.native_tracks_bytes,paths.iter().map(|p| p.commands.len()).sum::<usize>());
        // Fallback protects layer ordering and bounds native model size.
        g.parts[1].style.closed = true;
        assert!(g.native_tracks_blocker(true).is_some());
        g.parts[1].style.closed = false;
        g.parts[1].points.resize(MAX_NATIVE_TRACK_VERTICES+1, (cx,cy));
        assert!(g.native_tracks_blocker(true).is_some());
    }
    #[test]
    fn track_cache_covers_replay_and_preserves_projection() {
        let base = Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let v = Viewport::new(3000.0,1571.2,1.25).unwrap();
        let r = Raster::new(v);
        let (ax,ay) = base.world_position();
        let size = base.world_size();
        let points = vec![(ax-600.0/size,ay+300.0/size), (ax+900.0/size,ay-100.0/size)];
        let mut g = Geometry::default();
        g.parts.push(Part { bounds: Bounds::of(&points).unwrap(), points: points.clone(), grid:false,
            style: Style {color:[12,34,56],fill:None,width:3.0,closed:false, pattern: &[]} });
        let (cached,paths) = TrackCacheFrame::build(&g,v,base,r,true);
        assert_eq!(paths.len(),1);
        let vals: Vec<f64> = paths[0].commands.split_whitespace().filter_map(|s| s.parse().ok()).collect();
        assert_eq!(vals.len(),4);
        for step in 0..=crate::replay::REPLAY_STEPS {
            let c = crate::replay::replay_camera(base,v,step);
            assert!(cached.reusable(v,c));
            let p = cached.placement(v,c);
            let (cx,cy) = c.world_position();
            for (i,&(x,y)) in points.iter().enumerate() {
                let expected_x = (x-cx)*c.world_size()+v.w/2.0;
                let expected_y = (y-cy)*c.world_size()+v.h/2.0;
                assert!((p.left+vals[i*2]*p.width/p.reference_width-expected_x).abs()<0.001);
                assert!((p.top+vals[i*2+1]*p.height/p.reference_height-expected_y).abs()<0.001);
            }
        }
        assert!(!cached.reusable(Viewport { dpi: 2.0, ..v },base));
        assert!(!cached.reusable(v,Camera::from_lat_lon(55.518843,59.587983,13.6).unwrap()));
        let mut moved=base; moved.pan_by(3000.0,0.0);
        assert!(!cached.reusable(v,moved));
        let mut stats=DrawStats::default(); cached.add_stats(&mut stats,false);
        assert_eq!((stats.track_cache_hits,stats.track_cache_rebuilds,stats.track_source_vertices),(1,0,2));
        assert_eq!(stats.track_lod_ms,0.0);
    }

    #[test]
    fn track_cache_lod_uses_upper_zoom_bound() {
        let base = Camera::from_lat_lon(55.0,59.0,13.0).unwrap();
        let v = Viewport::new(200.0,200.0,1.25).unwrap();
        let (x,y) = base.world_position(); let s=base.world_size();
        let points=vec![(x-10.0/s,y), (x,y+0.5/s), (x+10.0/s,y)];
        let mut g=Geometry::default();
        g.parts.push(Part { bounds: Bounds::of(&points).unwrap(),points:points.clone(),grid:false,
            style:Style {color:[1,2,3],fill:None,width:1.0,closed:false, pattern: &[]} });
        let mut current=DrawStats::default();
        g.native_tracks(v,base,Raster::new(v),true,&mut current);
        assert_eq!(current.track_drawn_vertices,2);
        let (cached,_)=TrackCacheFrame::build(&g,v,base,Raster::new(v),true);
        assert_eq!(cached.counts.track_drawn_vertices,3);
        assert_eq!(g.parts[0].points,points);
    }
    #[test]
    fn native_track_lod_matches_raster_lod() {
        let c = Camera::from_lat_lon(54.0,83.0,13.0).unwrap();
        let v = Viewport::new(200.0,200.0,1.25).unwrap(); let r = Raster::new(v);
        let (cx,cy) = c.world_position(); let unit = 1.0/c.world_size();
        let points = vec![(cx-0.8*unit,cy), (cx,cy+0.2*unit), (cx+0.8*unit,cy)];
        let mut g = Geometry::default();
        g.parts.push(Part { bounds: Bounds::of(&points).unwrap(), points: points.clone(), grid:false,
            style: Style {color:[12,34,56],fill:None,width:2.0,closed:false, pattern: &[]} });
        let mut bytes = vec![0; r.width as usize*r.height as usize*4];
        for (camera, expected) in [(c,2), (Camera::from_lat_lon(54.0,83.0,17.0).unwrap(),3)] {
            let raster = g.draw(&mut bytes,r,v,camera,None,true,false,false);
            let mut native = DrawStats::default();
            let paths = g.native_tracks(v,camera,r,true,&mut native);
            assert_eq!(paths.len(),1);
            assert_eq!(raster.track_drawn_vertices,expected);
            assert_eq!(native.track_drawn_vertices,expected);
            assert_eq!(native.track_source_vertices,3);
            assert_eq!(native.native_tracks_segments,expected-1);
            assert_eq!(g.parts[0].points,points);
        }
    }
    #[test]
    fn native_marker_images_match_raster_sprite_positions_and_order() {
        let c = Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        for v in [Viewport::new(200.0,140.0,1.25).unwrap(), Viewport::new(1000.0,100.0,6.0).unwrap()] {
            let r = Raster::new(v);
            let (cx,cy) = c.world_position(); let size = c.world_size();
            let world = |(x,y): Point| (cx+(x-v.w/2.0)/size, cy+(y-v.h/2.0)/size);
            let mut g = Geometry::default();
            for (p,color,grid) in [((0.3,1.8),[20,40,60],false), ((0.3,1.8),[70,95,95],true),
                ((v.w/2.0,v.h/2.0),[20,40,60],false), ((v.w+25.0,0.0),[20,40,60],true)] {
                g.markers.push(Marker {position:world(p),color,grid});
            }
            let mut reference = vec![0; r.width as usize*r.height as usize*4];
            let mut sprites = MarkerSprites::default();
            let old = g.draw(&mut reference,r,v,c,Some(&mut sprites),false,false,false);
            let mut stats = DrawStats::default();
            let rows = g.native_markers(v,c,r,&mut stats);
            assert_eq!(rows.iter().map(|m| m.id).collect::<Vec<_>>(), vec![0,1,2]);
            assert_eq!((stats.markers,stats.waypoint_markers,stats.grid_markers), (old.markers,old.waypoint_markers,old.grid_markers));
            let mut rebuilt = Pixmap::new(r.width,r.height).unwrap();
            for m in rows {
                let sprite = marker_sprite(m.key,r.sprite_dpi()).unwrap();
                assert_eq!((f64::from(m.width)*r.sx()).round() as u32,sprite.width());
                assert_eq!((f64::from(m.height)*r.sy()).round() as u32,sprite.height());
                rebuilt.as_mut().draw_pixmap((f64::from(m.left)*r.sx()).round() as i32,
                    (f64::from(m.top)*r.sy()).round() as i32,sprite.as_ref(),
                    &PixmapPaint::default(),Transform::identity(),None);
            }
            assert!(reference.as_slice() == rebuilt.data());
        }
    }

    #[test]
    fn native_marker_mode_is_bounded() {
        let mut g = Geometry::default();
        assert!(g.native_markers_blocker(false).is_some());
        assert!(g.native_markers_blocker(true).is_none());
        for i in 0..=MAX_NATIVE_MARKERS {
            g.markers.push(Marker {position:(0.5,0.5),color:[i as u8,0,0],grid:false});
        }
        assert!(g.native_markers_blocker(true).is_some());
        g.markers.clear();
        for i in 0..=MAX_SPRITES {
            g.markers.push(Marker {position:(0.5,0.5),color:[i as u8,(i>>8) as u8,0],grid:false});
        }
        assert!(g.native_markers_blocker(true).is_some());
        g.markers.pop();
        assert!(g.native_markers_blocker(true).is_none());
    }

    #[test]
    fn bounded_buffer() {
        for (w,h,dpi) in [(984.0,580.0,1.25),(32768.0,32768.0,16.0),(32768.0,1.0,16.0)] {
            let r = Raster::new(Viewport::new(w,h,dpi).unwrap());
            assert!(r.width>0 && r.height>0 && r.width<=4096 && r.height<=4096);
            assert!(u64::from(r.width)*u64::from(r.height)<=8_388_608);
        }
    }
}
