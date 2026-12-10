//! S3.15: opt-in, RAM-only experiment. Bake static line geometry and grid
//! nodes into the corresponding XYZ tile, then let Slint draw it once.
//! Keep the original cache intact; do not bake ordinary waypoints.
use crate::{TileView, geometry::{DrawStats, Geometry, LineTileScene},
    map::{Camera, Placement, TileId, Viewport}, tile_cache::Cache};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::{collections::{HashMap, HashSet}, time::Instant};

const BASE_SIDE: u32 = 256;
const SIDE: u32 = 512;
const CAPACITY: usize = 128; // including empty entries; <=128 MiB of composed pixels

#[derive(Clone, Copy, Default)]
pub struct Sample {
    pub hits: usize, pub builds: usize, pub baked_rows: usize, pub rows: usize,
    pub bytes: usize, pub ms: f64,
    pub lifetime_builds: usize, pub lifetime_build_ms: f64,
}
struct Entry { revision: u64, picture: Option<Image> }
struct Active { z: u8, scene: LineTileScene, entries: HashMap<TileId, Entry> }
#[derive(Default)]
pub struct CompositeTiles { active: Option<Active>, lifetime_builds: usize, lifetime_build_ms: f64 }

// Do not magnify beyond the 512px source resolution on high-DPI displays,
// or when a lower-resolution XYZ level is chosen by the visibility cap.
pub fn supported(v: Viewport, c: Camera, z: u8) -> bool {
    let delta = c.zoom-f64::from(z);
    delta.abs()<=0.5 && v.dpi*delta.exp2() <= f64::from(SIDE)/f64::from(BASE_SIDE)
}

// Source-over: Tiny-skia's source channels are already premultiplied.
// Output alpha stays 255 when the base is opaque.
fn over_opaque(dst: &mut [u8], src: &[u8]) {
    debug_assert_eq!(dst.len(), src.len());
    for (d,s) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
        let inv = 255-u16::from(s[3]);
        for k in 0..3 {
            d[k] = (u16::from(s[k]) + (u16::from(d[k])*inv+127)/255).min(255) as u8;
        }
        d[3] = 255;
    }
}
fn compose(base: &Image, overlay: &[u8]) -> Result<Image, &'static str> {
    let buffer = base.to_rgba8().ok_or("base tile pixels unavailable")?;
    if buffer.width()!=BASE_SIDE || buffer.height()!=BASE_SIDE {
        return Err("unexpected base tile dimensions");
    }
    let bytes = buffer.as_bytes();
    // Do not change the visual meaning of a transparent map source.
    // The caller falls back to the separate layers for the entire view.
    if bytes.chunks_exact(4).any(|p| p[3]!=255) { return Err("base tile is not opaque"); }
    let base = image::RgbaImage::from_raw(BASE_SIDE,BASE_SIDE,bytes.to_vec())
        .ok_or("invalid base tile pixels")?;
    let mut expanded = image::imageops::resize(&base,SIDE,SIDE,image::imageops::FilterType::Triangle).into_raw();
    if expanded.len()!=overlay.len() { return Err("invalid overlay pixels"); }
    over_opaque(&mut expanded,overlay);
    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(SIDE,SIDE);
    pixels.make_mut_bytes().copy_from_slice(&expanded);
    Ok(Image::from_rgba8(pixels))
}
impl CompositeTiles {
    pub fn clear(&mut self) { self.active = None; }
    // One XYZ level at a time; the experiment uses the tile's integer zoom,
    // not the floating-point camera zoom. Rebuild when that level changes.
    pub fn ensure(&mut self, g: &Geometry, cache: &Cache, ids: &[TileId], lod: bool)
        -> Result<Sample, &'static str> {
        let start = Instant::now();
        let z = ids.first().ok_or("empty composite coverage")?.z;
        if ids.len()>CAPACITY { return Err("composite coverage exceeds 128 tiles"); }
        if ids.iter().any(|id| id.z!=z) { return Err("composite replay crosses XYZ levels"); }
        if ids.iter().any(|&id| !cache.ready(id)) { return Err("base coverage incomplete"); }
        if !self.active.as_ref().is_some_and(|a| a.z==z) {
            let dpi = f64::from(SIDE)/f64::from(BASE_SIDE);
            let scale = f64::from(SIDE)*f64::from(1u32<<z);
            self.active = Some(Active { z, scene:g.line_tile_scene(scale,dpi,lod,true), entries:HashMap::new() });
        }
        let a = self.active.as_mut().expect("composite level selected");
        let missing = ids.iter().filter(|id| !a.entries.contains_key(*id)).count();
        if a.entries.len()+missing>CAPACITY {
            let keep: HashSet<_> = ids.iter().copied().collect();
            a.entries.retain(|id,_| keep.contains(id));
        }
        let mut sample = Sample::default();
        for &id in ids {
            let (base,revision) = cache.image_with_revision(id).ok_or("base tile unavailable")?;
            if a.entries.get(&id).is_some_and(|e| e.revision==revision) {
                sample.hits+=1;
            } else {
                let build_start = Instant::now();
                let overlay = a.scene.render(f64::from(id.x)*f64::from(SIDE),f64::from(id.y)*f64::from(SIDE),SIDE)?;
                let picture = match overlay { Some(bytes) => Some(compose(&base,&bytes)?), None => None };
                a.entries.insert(id,Entry { revision,picture });
                sample.builds+=1;
                self.lifetime_builds+=1;
                self.lifetime_build_ms+=build_start.elapsed().as_secs_f64()*1000.0;
            }
            if a.entries.get(&id).is_some_and(|e| e.picture.is_some()) { sample.baked_rows+=1; }
        }
        sample.rows=ids.len();
        sample.bytes=a.entries.values().filter(|e|e.picture.is_some()).count()*SIDE as usize*SIDE as usize*4;
        sample.lifetime_builds=self.lifetime_builds;
        sample.lifetime_build_ms=self.lifetime_build_ms;
        sample.ms=start.elapsed().as_secs_f64()*1000.0;
        Ok(sample)
    }
    pub fn frame(&mut self, g: &Geometry, cache: &Cache, placements: &[Placement], lod: bool)
        -> Result<(Vec<TileView>,Sample), &'static str> {
        let start = Instant::now();
        let ids: Vec<_> = placements.iter().map(|p|p.id).collect();
        let mut sample = self.ensure(g,cache,&ids,lod)?;
        let a = self.active.as_ref().expect("composite level selected");
        let mut rows = Vec::with_capacity(placements.len());
        for p in placements {
            let picture = a.entries.get(&p.id).and_then(|e| e.picture.clone())
                .or_else(||cache.image(p.id)).ok_or("base tile unavailable")?;
            rows.push(TileView { left:p.x,top:p.y,tile_width:p.w,tile_height:p.h,picture });
        }
        sample.ms=start.elapsed().as_secs_f64()*1000.0;
        Ok((rows,sample))
    }
    pub fn add_stats(&self, stats: &mut DrawStats) {
        if let Some(a)=&self.active { a.scene.add_stats(stats); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fixed_resolution_guard() {
        let c = Camera::from_lat_lon(55.0,59.0,13.18).unwrap();
        let v = Viewport::new(3000.0,1571.2,1.25).unwrap();
        assert!(supported(v,c,13));
        assert!(!supported(v,c,12));
        assert!(!supported(Viewport { dpi: 2.0, ..v },c,13));
    }
    #[test]
    fn blends_premultiplied_ink_over_opaque_map() {
        let mut base=[100,120,140,255,100,120,140,255,100,120,140,255];
        over_opaque(&mut base,&[0,0,0,0,255,0,0,255,64,32,0,128]);
        assert_eq!(base,[100,120,140,255,255,0,0,255,114,92,70,255]);
    }
    #[test]
    fn composite_image_is_opaque_and_keeps_source_unchanged() {
        let mut base=SharedPixelBuffer::<Rgba8Pixel>::new(BASE_SIDE,BASE_SIDE);
        for p in base.make_mut_bytes().chunks_exact_mut(4) { p.copy_from_slice(&[40,80,120,255]); }
        let base=Image::from_rgba8(base);
        let mut overlay=vec![0; SIDE as usize*SIDE as usize*4];
        overlay[0..4].copy_from_slice(&[255,0,0,255]);
        let out=compose(&base,&overlay).unwrap().to_rgba8().unwrap();
        assert_eq!((out.width(),out.height()),(SIDE,SIDE));
        assert_eq!(&out.as_bytes()[..8],&[255,0,0,255,40,80,120,255]);
        assert_eq!(&base.to_rgba8().unwrap().as_bytes()[..4],&[40,80,120,255]);
    }
    #[test]
    fn rejects_translucent_base() {
        let mut base=SharedPixelBuffer::<Rgba8Pixel>::new(BASE_SIDE,BASE_SIDE);
        base.make_mut_bytes().fill(0);
        assert!(compose(&Image::from_rgba8(base),&vec![0; SIDE as usize*SIDE as usize*4]).is_err());
    }
}
