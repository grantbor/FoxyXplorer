//! Source vertex decoration for TrackList. No GUI types, no display-line LOD,
//! no editable geometry or session ownership. One source projection can serve
//! both independently rendered marker passes and many cameras.
use crate::{geometry::{Bounds, Point}, raster::Raster, tiles::{PlacedTile, RawPixels}};
use foxy_core::{domain::{Track, TrackSegment}, map::{hit::VertexRef, xyz::{Camera, Viewport, project_world}}};
use std::{collections::HashMap, sync::{Arc, Weak, mpsc},thread,time::Instant};
use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, PixmapMut, PixmapPaint, Stroke, Transform};

const BLOCK_POINTS: usize = 256;

/// Derived display mask in source row order, including invalid fixes and
/// empty segment offsets. It is not the application's authoritative selection.
#[derive(Clone, Debug)]
pub enum VertexMask { None, All, Bits(Arc<[u64]>) }
impl VertexMask {
    /// `count` is the number of distinct valid rows in the reconciled view.
    pub fn from_rows(len: usize, count: usize, rows: impl Iterator<Item=usize>) -> Self {
        if count == 0 { return Self::None; }
        if count == len { return Self::All; }
        let mut words = vec![0u64; len.div_ceil(64)];
        for row in rows.filter(|&row| row < len) { words[row / 64] |= 1u64 << (row % 64); }
        Self::Bits(words.into())
    }
    fn contains(&self, row: usize) -> bool {
        match self { Self::None => false, Self::All => true,
            Self::Bits(bits) => bits.get(row / 64).is_some_and(|word| word & (1u64 << (row % 64)) != 0) }
    }
    fn any_in(&self, start: usize, end: usize) -> bool {
        if start >= end { return false; }
        match self { Self::None => false, Self::All => true,
            // Conservative at partial boundary words, followed by exact membership.
            Self::Bits(bits) => bits.get(start / 64..=(end - 1) / 64)
                .is_some_and(|words| words.iter().any(|&word| word != 0)) }
    }
}

struct Block { start: usize, end: usize, bounds: Bounds }

/// Scale-independent projection of original vertices, with conservative
/// block bounds. Retain the index of even an unprojectable source fix.
pub struct PreparedVertices {
    id: u64,
    source: Weak<Vec<TrackSegment>>,
    points: Vec<Point>,
    blocks: Vec<Block>,
}
impl PreparedVertices {
    pub fn new(track: &Track) -> Self {
        let count = track.segments.iter().map(|s| s.points.len()).sum();
        let mut points = Vec::with_capacity(count);
        for segment in &track.segments {
            for p in &segment.points {
                points.push(project_world(p.lat, p.lon).unwrap_or((f64::NAN, f64::NAN)));
            }
        }
        let mut blocks = Vec::with_capacity(points.len().div_ceil(BLOCK_POINTS));
        for (i, chunk) in points.chunks(BLOCK_POINTS).enumerate() {
            let mut valid = chunk.iter().copied().filter(|p| p.0.is_finite() && p.1.is_finite());
            let Some((x,y)) = valid.next() else { continue; };
            let mut bounds = Bounds { min_x:x, min_y:y, max_x:x, max_y:y };
            for (x,y) in valid {
                bounds.min_x = bounds.min_x.min(x); bounds.max_x = bounds.max_x.max(x);
                bounds.min_y = bounds.min_y.min(y); bounds.max_y = bounds.max_y.max(y);
            }
            let start = i * BLOCK_POINTS;
            blocks.push(Block { start, end: start + chunk.len(), bounds });
        }
        Self { id:track.id, source:track.segments.downgrade(), points, blocks }
    }
    pub fn track_id(&self)->u64 {self.id}
    pub fn matches(&self, track: &Track) -> bool {
        self.id == track.id && self.source.as_ptr() == track.segments.identity()
    }

    /// Draw one independently invalidated pass: white all-fix markers or
    /// blue selected-fix markers. Bounding blocks only cull; selection is
    /// resolved against the unsimplified source rows. Identical rounded
    /// physical centers are stamped once (display only, never hit-testing).
    pub fn render(&self, v: Viewport, c: Camera, color: [u8;3], selected: Option<&VertexMask>)
        -> Option<PlacedTile<RawPixels>> {
        Self::render_batch(v,c,std::iter::once((self,color,selected)))
    }

    /// Composite each source in session order into ONE bounded raster per
    /// pass. Deduplicate rounded centers within a source, not across colors.
    pub fn render_batch<'a>(v:Viewport,c:Camera,
        sources:impl IntoIterator<Item=(&'a Self,[u8;3],Option<&'a VertexMask>)>)
        -> Option<PlacedTile<RawPixels>> {
        let r = Raster::new(v);
        let projection = c.projection(v);
        let dpi = r.sprite_dpi();
        let pad = (10.0*dpi).ceil() as i32 + 2;
        let w = r.width as i32; let h = r.height as i32;
        let margin = f64::from(pad + 1);
        let a = projection.screen_to_world((-margin/r.sx(), -margin/r.sy()));
        let b = projection.screen_to_world((v.w+margin/r.sx(), v.h+margin/r.sy()));
        let view = Bounds { min_x:a.0.min(b.0), min_y:a.1.min(b.1), max_x:a.0.max(b.0), max_y:a.1.max(b.1) };
        let stride = (w + 2*pad) as usize;
        let cells = stride * (h + 2*pad) as usize;
        let mut seen: Vec<u64> = Vec::new();
        let mut pixels: Vec<u8> = Vec::new();
        let (mut left,mut top,mut right,mut bottom) = (w,h,0,0);
        for (prepared,color,selected) in sources {
            if prepared.points.is_empty() || matches!(selected,Some(VertexMask::None)) {continue;}
            // Avoid clearing the scratch bitmap for an offscreen source.
            let mut first_visible=true;
            let sprite=diamond_sprite(color,selected.is_some(),dpi)?;
            for block in &prepared.blocks {
                if !block.bounds.intersects(view) || selected.is_some_and(|mask| !mask.any_in(block.start, block.end)) { continue; }
                for row in block.start..block.end {
                    if selected.is_some_and(|mask| !mask.contains(row)) { continue; }
                    let point = prepared.points[row];
                    if !view.contains(point) { continue; }
                    let (x,y) = r.logical_to_pixel(projection.world_to_screen(point));
                    let (x,y) = (x.round() as i32,y.round() as i32);
                    if x < -pad || y < -pad || x >= w+pad || y >= h+pad { continue; }
                    if first_visible {
                        if pixels.is_empty() {
                            pixels.resize(r.width as usize * r.height as usize * 4, 0);
                            seen.resize(cells.div_ceil(64), 0);
                        } else {seen.fill(0);}
                        first_visible=false;
                    }
                    let cell = (y+pad) as usize * stride + (x+pad) as usize;
                    let bit = 1u64 << (cell % 64);
                    if seen[cell/64] & bit != 0 { continue; }
                    seen[cell/64] |= bit;
                    PixmapMut::from_bytes(&mut pixels,r.width,r.height)?.draw_pixmap(x-pad,y-pad,
                        sprite.as_ref(), &PixmapPaint::default(),Transform::identity(),None);
                    left = left.min((x-pad).max(0)); top = top.min((y-pad).max(0));
                    right = right.max((x+pad+1).min(w)); bottom = bottom.max((y+pad+1).min(h));
                }
            }
        }
        if left >= right || top >= bottom { return None; }
        let (cw,ch) = ((right-left) as u32,(bottom-top) as u32);
        // Crop the native upload to the marker extent. The raster work and
        // temporary storage remain bounded by Raster's existing pixel cap.
        let bytes = if cw == r.width && ch == r.height { pixels } else {
            let mut cropped = Vec::with_capacity(cw as usize * ch as usize * 4);
            for y in top..bottom {
                let begin = (y as usize * r.width as usize + left as usize) * 4;
                cropped.extend_from_slice(&pixels[begin..begin+cw as usize*4]);
            }
            cropped
        };
        Some(PlacedTile { left:(f64::from(left)/r.sx()) as f32, top:(f64::from(top)/r.sy()) as f32,
            tile_width:(f64::from(cw)/r.sx()) as f32, tile_height:(f64::from(ch)/r.sy()) as f32,
            picture:RawPixels::from_rgba(cw,ch,bytes) })
    }
}

fn paint(rgb: [u8;3]) -> Paint<'static> {
    let mut p = Paint::default(); p.set_color_rgba8(rgb[0],rgb[1],rgb[2],255); p.anti_alias=true; p
}
fn stroke(width: f32) -> Stroke { Stroke { width, ..Stroke::default() } }

fn diamond_sprite(color: [u8;3], selected: bool, dpi: f32) -> Option<Pixmap> {
    // Iced: radius 8 logical px, 2 px outline, white or #2a7fff fill.
    let pad = (10.0*dpi).ceil() as u32 + 2;
    let mut image = Pixmap::new(2*pad+1,2*pad+1)?;
    let p = pad as f32; let r = 8.0*dpi;
    let mut path = PathBuilder::new();
    path.move_to(p,p-r); path.line_to(p+r,p); path.line_to(p,p+r); path.line_to(p-r,p); path.close();
    let path = path.finish()?;
    let fill = if selected { [42,127,255] } else { [255;3] };
    image.fill_path(&path,&paint(fill),FillRule::Winding,Transform::identity(),None);
    image.stroke_path(&path,&paint(color),&stroke(2.0*dpi),Transform::identity(),None);
    Some(image)
}

/// Last active row, independent of whether it is still selected. Match Iced's
/// crosshair even when a track has been hidden (the table remains inspectable).
/// Source indices must have been validated by the caller against the live table.
pub fn crosshair_position(track: &Track, vertex: VertexRef, v: Viewport, c: Camera) -> Option<Point> {
    let point = vertex.resolve(track)?;
    let (x,y) = c.projection(v).world_to_screen(project_world(point.lat,point.lon)?);
    (x >= -26.0 && y >= -26.0 && x <= v.w+26.0 && y <= v.h+26.0).then_some((x,y))
}

pub const CROSSHAIR_SIZE: f32 = 52.0;
/// Red/white Iced crosshair, reused by the GUI at the original anchor.
pub fn crosshair_sprite(dpi: f64) -> Option<RawPixels> {
    if !(0.1..=16.0).contains(&dpi) { return None; }
    let side = (f64::from(CROSSHAIR_SIZE)*dpi).ceil() as u32;
    let scale = side as f32 / CROSSHAIR_SIZE;
    let p = side as f32/2.0;
    let mut image = Pixmap::new(side,side)?;
    let circle = PathBuilder::from_circle(p,p,16.0*scale)?;
    let mut lines = PathBuilder::new();
    let r = 24.0*scale;
    lines.move_to(p-r,p); lines.line_to(p+r,p); lines.move_to(p,p-r); lines.line_to(p,p+r);
    let lines = lines.finish()?;
    image.stroke_path(&circle,&paint([255;3]),&stroke(3.0*scale),Transform::identity(),None);
    image.stroke_path(&circle,&paint([255,51,51]),&stroke(2.0*scale),Transform::identity(),None);
    image.stroke_path(&lines,&paint([255;3]),&stroke(3.0*scale),Transform::identity(),None);
    image.stroke_path(&lines,&paint([255,51,51]),&stroke(1.5*scale),Transform::identity(),None);
    Some(RawPixels::from_rgba(side,side,image.data().to_vec()))
}

// A single long-lived, GUI-independent raster worker. The desktop controller
// owns invalidation, backpressure, current view and native image publication.
pub struct VertexSource {
    pub track: Arc<Track>,
    pub color: [u8;3],
    pub mask: Option<VertexMask>,
}
pub struct VertexJob<K> {
    pub key: K,
    pub sources: Vec<VertexSource>,
    pub v: Viewport,
    pub c: Camera,
    pub prepared: Vec<PreparedVertices>,
}
pub struct VertexDone<K> {
    pub key: K,
    pub v: Viewport,
    pub c: Camera,
    pub prepared: Vec<PreparedVertices>,
    pub tile: Option<PlacedTile<RawPixels>>,
}
pub struct VertexWorker<K> {
    tx: mpsc::Sender<VertexJob<K>>,
    rx: mpsc::Receiver<VertexDone<K>>,
}
impl<K: Send + 'static> VertexWorker<K> {
    pub fn new(trace: bool) -> std::io::Result<Self> {
        let (tx,jobs)=mpsc::channel::<VertexJob<K>>();
        let (results,rx)=mpsc::channel();
        thread::Builder::new().name("foxy-vertices".into()).spawn(move || {
            while let Ok(job)=jobs.recv() {
                let start=Instant::now();
                let mut cached:HashMap<_,_>=job.prepared.into_iter().map(|p|(p.id,p)).collect();
                let mut reused=true;
                let prepared:Vec<_>=job.sources.iter().map(|s| {
                    cached.remove(&s.track.id).filter(|p|p.matches(&s.track)).unwrap_or_else(|| {
                        reused=false; PreparedVertices::new(&s.track)
                    })
                }).collect();
                let prep_ms=start.elapsed().as_secs_f64()*1000.0;
                let draw=Instant::now();
                let tile=PreparedVertices::render_batch(job.v,job.c,prepared.iter().zip(&job.sources)
                    .map(|(p,s)|(p,s.color,s.mask.as_ref())));
                if trace {
                    let points:usize=job.sources.iter().map(|s|s.track.cached_points).sum();
                    println!("[tracklist-perf] event=vertex_raster pass={} points={} reused_projection={} prepare_ms={:.3} raster_ms={:.3} image_bytes={} zoom={:.4} dpi={:.2}",
                        if job.sources.first().is_some_and(|s|s.mask.is_some()){ "selected" }else{"white"},points,reused,
                        prep_ms,draw.elapsed().as_secs_f64()*1000.0,tile.as_ref().map_or(0,|t|t.picture.as_bytes().len()),job.c.zoom,job.v.dpi);
                }
                if results.send(VertexDone { key:job.key,v:job.v,c:job.c,prepared,tile }).is_err() { break; }
            }
        })?;
        Ok(Self {tx,rx})
    }
    /// The caller holds at most one outstanding job. Do not enqueue camera
    /// history: submit the latest desired view after draining the result.
    pub fn submit(&self, job: VertexJob<K>) -> bool { self.tx.send(job).is_ok() }
    pub fn try_recv(&self) -> Result<VertexDone<K>,mpsc::TryRecvError> { self.rx.try_recv() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use foxy_core::domain::{FileSource,TrackPoint};
    fn track() -> Track {
        let p = |lon| TrackPoint { lat:55.0,lon,ele:None,time:None,speed_m_s:None,hdop:None };
        Track { id:7,name:"vertices".into(),color:[0;3],visible:true,
            segments:vec![TrackSegment { points:vec![p(37.0),p(f64::NAN)] },TrackSegment { points:vec![] },
                TrackSegment { points:vec![p(37.01),p(37.01)] }].into(), source:FileSource::New,
            props:Default::default(),area:None,needs_simplification:false,cached_points:4,cached_distance_m:0.0 }
    }
    fn view(dpi: f64) -> (Viewport,Camera) {
        (Viewport::new(800.0,600.0,dpi).unwrap(),Camera::from_lat_lon(55.0,37.0,14.0).unwrap())
    }
    #[test]
    fn selected_mask_preserves_original_rows_and_empty_segments() {
        let t=track(); let prepared=PreparedVertices::new(&t);
        let (v,c)=view(1.0);
        assert_eq!(prepared.points.len(),4);
        assert!(prepared.points[1].0.is_nan());
        let mask=VertexMask::from_rows(4,1,[2].into_iter());
        let selected=prepared.render(v,c,[10,20,30],Some(&mask)).unwrap();
        let all=prepared.render(v,c,[10,20,30],None).unwrap();
        let (x,y)=c.projection(v).world_to_screen(project_world(55.0,37.01).unwrap());
        assert!((f64::from(selected.left+selected.tile_width/2.0)-x).abs()<2.0);
        assert!((f64::from(selected.top+selected.tile_height/2.0)-y).abs()<2.0);
        assert!(all.tile_width>selected.tile_width);
        assert!(selected.picture.as_bytes().chunks_exact(4).any(|p|p==[42,127,255,255]));
        assert!(all.picture.as_bytes().chunks_exact(4).any(|p|p==[255,255,255,255]));
        assert!(prepared.render(v,c,[0;3],Some(&VertexMask::from_rows(4,1,[1].into_iter()))).is_none());
        assert!(prepared.render(v,c,[0;3],Some(&VertexMask::None)).is_none());
    }
    #[test]
    fn coincident_centers_are_stamped_once_and_dpi_is_logical() {
        let t=track(); let prepared=PreparedVertices::new(&t);
        for dpi in [1.0,1.25,2.0] {
            let (v,c)=view(dpi);
            let a=prepared.render(v,c,[0;3],Some(&VertexMask::from_rows(4,1,[2].into_iter()))).unwrap();
            let b=prepared.render(v,c,[0;3],Some(&VertexMask::from_rows(4,2,[2,3].into_iter()))).unwrap();
            assert_eq!(a.picture.as_bytes(),b.picture.as_bytes());
            assert!(a.tile_width>=18.0 && a.tile_width<28.0);
        }
    }
    #[test]
    fn offscreen_and_partial_edge_markers_are_clipped_without_losing_source_indices() {
        let t=track(); let prepared=PreparedVertices::new(&t);
        let (v,c)=view(1.0);
        let mut shifted=c;shifted.pan_by(-405.0,0.0);
        // First center is just beyond one viewport edge. The diamond is
        // still partially visible, and the crop must stay inside the raster.
        let mask=VertexMask::from_rows(4,1,[0].into_iter());
        let tile=prepared.render(v,shifted,[0;3],Some(&mask)).unwrap();
        assert!(tile.left>=0.0 && tile.left+tile.tile_width<=v.w as f32);
        assert!(tile.picture.as_bytes().chunks_exact(4).any(|p|p[3]!=0));
        let far=Camera::from_lat_lon(0.0,0.0,14.0).unwrap();
        assert!(prepared.render(v,far,[0;3],None).is_none());
    }
    #[test]
    fn multi_source_raster_uses_one_extent_and_independent_masks() {
        let a=track();let mut b=track();b.id=8;
        for seg in &mut b.segments {for p in &mut seg.points {p.lon-=0.02;}}
        let pa=PreparedVertices::new(&a);let pb=PreparedVertices::new(&b);
        let (v,c)=view(1.25);
        let one=VertexMask::from_rows(4,1,[0].into_iter());
        let batch=PreparedVertices::render_batch(v,c,[(&pa,[10,20,30],Some(&one)),(&pb,[30,20,10],Some(&one))]).unwrap();
        let single=pa.render(v,c,[10,20,30],Some(&one)).unwrap();
        assert!(batch.tile_width>single.tile_width);
        assert!(batch.left>=0.0 && batch.left+batch.tile_width<=v.w as f32+0.001);
        assert!(batch.picture.as_bytes().chunks_exact(4).any(|p|p==[42,127,255,255]));
        let masked=PreparedVertices::render_batch(v,c,[(&pa,[10,20,30],Some(&one)),(&pb,[30,20,10],Some(&VertexMask::None))]).unwrap();
        assert_eq!(masked.picture.as_bytes(),single.picture.as_bytes());
        assert_eq!((masked.left,masked.top,masked.tile_width,masked.tile_height),(single.left,single.top,single.tile_width,single.tile_height));
    }

    #[test]
    fn crosshair_uses_source_anchor_and_geometry_cache_rejects_replaced_segments() {
        let mut t=track(); let prepared=PreparedVertices::new(&t); let old=t.clone();
        let (v,c)=view(2.0); let anchor=VertexRef { track_id:7,segment:0,point:0 };
        assert_eq!(crosshair_position(&t,anchor,v,c),Some((400.0,300.0)));
        assert!(crosshair_position(&t,VertexRef { point:1,..anchor },v,c).is_none());
        assert!(crosshair_position(&t,VertexRef { segment:1,..anchor },v,c).is_none());
        t.visible=false;
        assert_eq!(crosshair_position(&t,anchor,v,c),Some((400.0,300.0)));
        assert!(prepared.matches(&t));
        t.segments[0].points[0].lon=38.0;
        assert!(!prepared.matches(&t)); assert!(prepared.matches(&old));
        let sprite=crosshair_sprite(2.0).unwrap(); assert_eq!((sprite.width(),sprite.height()),(104,104));
    }
}
