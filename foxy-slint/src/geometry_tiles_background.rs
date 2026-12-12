//! Slint image adapter for the GUI-independent raster worker.
use super::*;
use std::{io, sync::Arc};

use foxy_render::{background::Background as RawBackground, tiles::RawPixels};
pub use foxy_render::background::BackgroundStats;
use std::collections::{HashMap, HashSet};

type Pixels = RawPixels;
// Raw cache accounting does not include the native image copy. Keep a
// separate soft limit for that copy, protecting every currently shown tile.
const GUI_IMAGE_TARGET_BYTES: usize = 32 * 1024 * 1024;
fn trim_images(images: &mut HashMap<Id,(Pixels,Image)>, visible: &[Id], target: usize) {
    let total: usize=images.values().map(|(p,_)|p.as_bytes().len()).sum();
    if total > target {
        let keep: HashSet<_>=visible.iter().copied().collect();
        images.retain(|id,_|keep.contains(id));
    }
}

pub(crate) fn image_from_raw(pixels: &RawPixels) -> Image {
    let mut buffer=SharedPixelBuffer::<Rgba8Pixel>::new(pixels.width(),pixels.height());
    buffer.make_mut_bytes().copy_from_slice(pixels.as_bytes());
    Image::from_rgba8_premultiplied(buffer)
}

/// Native image cache for a single background raster snapshot.
#[derive(Default)]
pub struct ImageCache { images:HashMap<Id,(Pixels,Image)> }
impl ImageCache {
    pub fn clear(&mut self) { self.images.clear(); }
    pub fn frame(&mut self, frame:foxy_render::background::BackgroundFrame,
        mut contains:impl FnMut(Id,&Pixels)->bool)
        -> (Vec<Id>,Vec<TileView>,Option<FrameStats>,BackgroundStats) {
        if frame.snapshot_replaced {
            self.images.retain(|id,(pixels,_)|contains(*id,pixels));
        }
        let mut keys=Vec::with_capacity(frame.tiles.len());
        let mut rows=Vec::with_capacity(frame.tiles.len());
        for (id,row) in frame.tiles {
            let (_,picture)=self.images.entry(id).or_insert_with(||
                (row.picture.clone(),image_from_raw(&row.picture)));
            rows.push(to_view(row,picture.clone()));
            keys.push(id);
        }
        trim_images(&mut self.images,&keys,GUI_IMAGE_TARGET_BYTES);
        (keys,rows,frame.completed,frame.stats)
    }
}

/// Keep GUI image allocation and eviction on the UI side. The renderer owns
/// the worker, epoch, accepted raw snapshot and coverage statistics.
pub struct Background {
    raw:RawBackground,
    images:ImageCache,
}
impl Background {
    pub fn new(g:Arc<Geometry>) -> io::Result<Self> {
        Ok(Self { raw:RawBackground::new(g)?,images:ImageCache::default() })
    }
    pub fn reset(&mut self) {
        self.raw.reset();
        self.images.clear();
    }
    pub fn discard_finished(&mut self) { self.raw.discard_finished(); }
    pub fn frame(&mut self,v:Viewport,c:Camera,target_mib:usize,cap:Option<f64>)
        -> Result<(Vec<Id>,Vec<TileView>,Option<FrameStats>,BackgroundStats), &'static str> {
        let frame=self.raw.frame(v,c,target_mib,cap)?;
        let raw=&self.raw;
        Ok(self.images.frame(frame,|id,pixels|raw.contains_pixels(id,pixels)))
    }
    pub fn job_pending(&self)->bool { self.raw.job_pending() }
    pub fn cache_bytes(&self)->usize { self.raw.cache_bytes() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use foxy_render::tiles::{RawCache, Snapshot};
    #[test]
    fn worker_pixel_cache_is_send_and_geometry_is_shared() {
        fn send<T:Send>(){}
        fn shared<T:Send+Sync>(){}
        send::<RawCache>(); send::<Snapshot>(); shared::<Geometry>();
    }
    #[test]
    fn raw_and_sync_pixel_caches_match() {
        let v=Viewport::new(351.4,465.7,3.5).unwrap();
        let c=Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let g=Geometry::stress(c,10000).unwrap();
        let mut raw=RawCache::new(true,true,TileSize::S256).with_raster_dpi_cap(2.5);
        let mut sync=LineTiles::new(true,true,TileSize::S256).with_raster_dpi_cap(2.5);
        let snapshot=Snapshot::build(&mut raw,&g,v,c).unwrap();
        let (keys,rows,stats)=sync.frame(&g,v,c,true,&mut DrawStats::default()).unwrap();
        assert_eq!(snapshot.stats.builds,stats.builds);
        assert_eq!(snapshot.stats.rows,stats.rows);
        assert_eq!(snapshot.stats.total_bytes,stats.total_bytes);
        assert!(stats.rows>0);
        let raw_rows=snapshot.visible_tiles(v,c);
        assert_eq!(raw_rows.len(),rows.len());
        for ((id,a),(key,b)) in raw_rows.into_iter().zip(keys.into_iter().zip(rows)) {
            assert_eq!(id,key);
            assert_eq!((a.left,a.top,a.tile_width,a.tile_height),(b.left,b.top,b.tile_width,b.tile_height));
            let pixels=b.picture.to_rgba8_premultiplied().unwrap();
            assert_eq!(a.picture.as_bytes(),pixels.as_bytes());
            let converted=image_from_raw(&a.picture).to_rgba8_premultiplied().unwrap();
            assert_eq!(converted.as_bytes(),pixels.as_bytes());
        }
    }

    #[test]
    fn image_cache_reuses_current_pixels_and_retires_old_identity() {
        use foxy_render::{background::BackgroundFrame, tiles::{TilePixels, PixelRect}};
        let make = |value| RawPixels::from_tile(vec![value;4],1,PixelRect::full(1));
        let first = make(0);
        let next = make(255);
        let id = (0,0);
        let frame = |pixels: &RawPixels, replaced| BackgroundFrame {
            tiles:vec![(id,PlacedTile { left:0.0,top:0.0,tile_width:1.0,tile_height:1.0,picture:pixels.clone() })],
            completed:None, stats:BackgroundStats::default(),snapshot_replaced:replaced,
        };
        let mut cache = ImageCache::default();
        cache.frame(frame(&first,true),|_,_|false);
        cache.frame(frame(&first,false),|_,_|false);
        assert!(cache.images[&id].0.same_allocation(&first));
        cache.frame(frame(&next,true),|_,p|p.same_allocation(&next));
        assert!(cache.images[&id].0.same_allocation(&next));
        assert_eq!(cache.images[&id].1.to_rgba8_premultiplied().unwrap().as_bytes(),next.as_bytes());
        cache.clear();
        assert!(cache.images.is_empty());
    }

    #[test]
    fn gui_image_budget_protects_visible_tiles() {
        use foxy_render::tiles::{TilePixels, PixelRect};
        let rect=PixelRect::full(128);
        let bytes=rect.bytes();
        let mut images=HashMap::new();
        for id in [(0,0),(1,0),(2,0)] {
            let raw=RawPixels::from_tile(vec![0;bytes],128,rect);
            images.insert(id,(raw,Image::default()));
        }
        trim_images(&mut images,&[(0,0),(1,0)],3*bytes);
        assert_eq!(images.len(),3);
        trim_images(&mut images,&[(0,0),(1,0)],bytes);
        assert_eq!(images.len(),2);
        assert!(images.contains_key(&(0,0)) && images.contains_key(&(1,0)));
    }

}
