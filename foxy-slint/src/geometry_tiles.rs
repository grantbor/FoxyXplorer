//! S3.9: a bounded RAM-only cache of transparent line tiles. One reference
//! scale at a time; resample the images while the camera remains in its band.
//! No I/O, no full-screen raster and no Path items in the measured tile mode.
use crate::{TileView, geometry::{Geometry, DrawStats, LineTileScene}, map::{Camera, Viewport, REPLAY_STEPS, replay_camera}};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::{collections::{BTreeSet, HashMap}, time::Instant};

pub const SIDE: u32 = 512;
const MAX_ENTRIES: usize = 128;
const RADIUS: f64 = 0.25;
const TILE_BYTES: usize = SIDE as usize * SIDE as usize * 4;
pub type Id = (i64, i64);

#[derive(Clone, Copy, Debug)]
struct Band { zoom: f64, dpi: f64, scale: f64, raster_dpi: f64 }
impl Band {
    fn new(v: Viewport, c: Camera) -> Self {
        let raster_dpi = v.dpi * RADIUS.exp2();
        Self { zoom: c.zoom, dpi: v.dpi, scale: c.world_size() * raster_dpi, raster_dpi }
    }
    fn accepts(self, v: Viewport, c: Camera) -> bool {
        self.dpi == v.dpi && (self.zoom-c.zoom).abs() <= RADIUS + 1e-10
    }
    fn ids(self, v: Viewport, c: Camera) -> Result<Vec<Id>, &'static str> {
        let (x,y) = c.world_position();
        let size = c.world_size();
        let to_tile = |p: f64| p*self.scale/f64::from(SIDE);
        let x0 = to_tile(x-v.w/(2.0*size)).floor() as i64;
        let x1 = to_tile(x+v.w/(2.0*size)).ceil() as i64;
        let y0 = to_tile(y-v.h/(2.0*size)).floor() as i64;
        let y1 = to_tile(y+v.h/(2.0*size)).ceil() as i64;
        let count = (x1-x0).saturating_mul(y1-y0);
        if count <= 0 || count > MAX_ENTRIES as i64 {
            return Err("line tile viewport exceeds 128-tile capacity");
        }
        Ok((y0..y1).flat_map(|y| (x0..x1).map(move |x| (x,y))).collect())
    }
    fn placement(self, id: Id, v: Viewport, c: Camera, picture: Image) -> TileView {
        let (cx,cy) = c.world_position();
        let size = c.world_size();
        let edge = |i: i64, center: f64, extent: f64| {
            (((i as f64*f64::from(SIDE)/self.scale-center)*size+extent/2.0)*v.dpi).round()/v.dpi
        };
        let (left,top) = (edge(id.0,cx,v.w),edge(id.1,cy,v.h));
        TileView { left: left as f32, top: top as f32,
            tile_width: (edge(id.0+1,cx,v.w)-left) as f32,
            tile_height: (edge(id.1+1,cy,v.h)-top) as f32, picture }
    }
    fn replay_ids(self, v: Viewport, base: Camera) -> Result<Vec<Id>, &'static str> {
        let mut ids = BTreeSet::new();
        for step in 0..=REPLAY_STEPS {
            let c = if step == 0 { base } else { replay_camera(base,v,step) };
            if !self.accepts(v,c) { return Err("line tile zoom band does not cover replay"); }
            ids.extend(self.ids(v,c)?);
            if ids.len() > MAX_ENTRIES { return Err("line tile replay exceeds 128-tile capacity"); }
        }
        Ok(ids.into_iter().collect())
    }
}

struct Active { band: Band, scene: LineTileScene, entries: HashMap<Id, Option<Image>> }
#[derive(Default)]
pub struct LineTiles { active: Option<Active> }
#[derive(Default, Debug, Clone, Copy)]
pub struct FrameStats {
    pub hits: usize, pub builds: usize, pub rows: usize, pub entries: usize, pub bytes: usize,
    pub reference_zoom: f64, pub prepare_ms: f64,
}
impl Active {
    fn ensure(&mut self, ids: &[Id]) -> Result<(usize,usize), &'static str> {
        let missing = ids.iter().filter(|id| !self.entries.contains_key(*id)).count();
        // Never evict a requested tile. Retain all other tiles until pressure.
        if self.entries.len()+missing > MAX_ENTRIES {
            let keep: BTreeSet<_> = ids.iter().copied().collect();
            self.entries.retain(|id,_| keep.contains(id));
        }
        let mut builds = 0;
        for &id in ids {
            if self.entries.contains_key(&id) { continue; }
            let rgba = self.scene.render(id.0 as f64*f64::from(SIDE),id.1 as f64*f64::from(SIDE),SIDE)?;
            let image = rgba.map(|bytes| {
                let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(SIDE,SIDE);
                pixels.make_mut_bytes().copy_from_slice(&bytes);
                Image::from_rgba8_premultiplied(pixels)
            });
            self.entries.insert(id,image);
            builds += 1;
        }
        Ok((ids.len()-builds, builds))
    }
    fn bytes(&self) -> usize { self.entries.values().filter(|i| i.is_some()).count()*TILE_BYTES }
}
impl LineTiles {
    fn select(&mut self, g: &Geometry, v: Viewport, c: Camera, lod: bool, exact: bool) -> &mut Active {
        if !self.active.as_ref().is_some_and(|a| a.band.accepts(v,c) && (!exact || a.band.zoom == c.zoom)) {
            let band = Band::new(v,c);
            self.active = Some(Active { band, scene: g.line_tile_scene(band.scale,band.raster_dpi,lod), entries: HashMap::new() });
        }
        self.active.as_mut().expect("line tile band")
    }
    pub fn warm_replay(&mut self, g: &Geometry, v: Viewport, c: Camera, lod: bool) -> Result<(), &'static str> {
        let start = Instant::now();
        let a = self.select(g,v,c,lod,true);
        let ids = a.band.replay_ids(v,c)?;
        let (hits,builds) = a.ensure(&ids)?;
        println!("[slint-s3] line_tile_coverage required={} ready={} hits={hits} builds={builds} cached_nonempty={} cache_mib={:.2} reference_zoom={:.3} prepare_ms={:.3}",
            ids.len(),ids.len(),a.entries.values().filter(|i|i.is_some()).count(),a.bytes() as f64/1048576.0,a.band.zoom,start.elapsed().as_secs_f64()*1000.0);
        Ok(())
    }
    pub fn frame(&mut self, g: &Geometry, v: Viewport, c: Camera, lod: bool, stats: &mut DrawStats)
        -> Result<(Vec<Id>, Vec<TileView>, FrameStats), &'static str> {
        let start = Instant::now();
        let a = self.select(g,v,c,lod,false);
        let ids = a.band.ids(v,c)?;
        let (hits,builds) = a.ensure(&ids)?;
        let mut keys = Vec::new();
        let mut rows = Vec::new();
        for id in ids {
            if let Some(Some(image)) = a.entries.get(&id) {
                keys.push(id);
                rows.push(a.band.placement(id,v,c,image.clone()));
            }
        }
        a.scene.add_stats(stats);
        let sample = FrameStats { hits, builds, rows: rows.len(), entries: a.entries.len(), bytes: a.bytes(),
            reference_zoom: a.band.zoom, prepare_ms: start.elapsed().as_secs_f64()*1000.0 };
        Ok((keys,rows,sample))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reference_band_covers_whole_replay_at_user_resolution() {
        let c = Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let v = Viewport::new(3000.0,1571.2,1.25).unwrap();
        let b = Band::new(v,c);
        let ids = b.replay_ids(v,c).unwrap();
        assert!(!ids.is_empty() && ids.len() <= MAX_ENTRIES);
        for step in 0..=REPLAY_STEPS {
            let frame = replay_camera(c,v,step);
            assert!(b.accepts(v,frame));
            for id in b.ids(v,frame).unwrap() { assert!(ids.binary_search(&id).is_ok()); }
        }
        assert!(!b.accepts(Viewport { dpi: 2.0,..v },c));
    }
    #[test]
    fn warm_replay_caches_empty_tiles_too() {
        let c = Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let v = Viewport::new(3000.0,1571.2,1.25).unwrap();
        let g = Geometry::default();
        let mut cache = LineTiles::default();
        cache.warm_replay(&g,v,c,true).unwrap();
        let expected = cache.active.as_ref().unwrap().entries.len();
        assert!(expected > 0);
        for step in 0..=REPLAY_STEPS {
            let mut stats = DrawStats::default();
            let (_,rows,frame) = cache.frame(&g,v,replay_camera(c,v,step),true,&mut stats).unwrap();
            assert!(rows.is_empty() && frame.hits > 0);
            assert_eq!((frame.builds,frame.entries,frame.bytes),(0,expected,0));
        }
        cache.warm_replay(&g,v,c,true).unwrap();
        assert_eq!(cache.active.as_ref().unwrap().entries.len(),expected);
    }
    #[test]
    fn shared_edges_and_scale() {
        let c = Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let v = Viewport::new(3000.0,1571.2,1.25).unwrap();
        let b = Band::new(v,c);
        for step in 0..=REPLAY_STEPS {
            let c = replay_camera(c,v,step);
            for id in b.ids(v,c).unwrap() {
                let p = b.placement(id,v,c,Image::default());
                let q = b.placement((id.0+1,id.1),v,c,Image::default());
                let t = b.placement((id.0,id.1+1),v,c,Image::default());
                assert!((p.left+p.tile_width-q.left).abs()<0.001);
                assert!((p.top+p.tile_height-t.top).abs()<0.001);
                assert!(p.tile_width>0.0 && p.tile_height>0.0);
            }
        }
    }
}
