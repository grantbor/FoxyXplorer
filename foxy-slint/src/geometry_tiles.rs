//! GUI adapter for the independent geometry tile cache.
use crate::{TileView, geometry::{Geometry, DrawStats}, map::{Camera, Viewport}};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use foxy_render::tiles::{TileCache, TilePixels, PixelRect, PlacedTile};
pub use foxy_render::tiles::{FrameStats, Id, TileSize};

#[derive(Clone)]
struct UiPixels(Image);
impl TilePixels for UiPixels {
    fn from_tile(bytes: Vec<u8>, side: u32, rect: PixelRect) -> Self {
        let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(rect.w,rect.h);
        if rect == PixelRect::full(side) { pixels.make_mut_bytes().copy_from_slice(&bytes); }
        else { rect.copy_pixels(&bytes,pixels.make_mut_bytes(),side); }
        Self(Image::from_rgba8_premultiplied(pixels))
    }
}
fn to_view<P>(row: PlacedTile<P>, picture: Image) -> TileView {
    TileView { left:row.left, top:row.top, tile_width:row.tile_width,
        tile_height:row.tile_height, picture }
}
#[derive(Default)]
pub struct LineTiles(TileCache<UiPixels>);
impl LineTiles {
    pub fn new(tiled_grid_markers: bool, compact: bool, tile_size: TileSize) -> Self {
        Self(TileCache::new(tiled_grid_markers,compact,tile_size))
    }
    pub fn with_multi_band(self, enabled: bool) -> Self { Self(self.0.with_multi_band(enabled)) }
    #[cfg(target_os = "android")]
    pub fn with_pixel_target(self, bytes: usize) -> Self { Self(self.0.with_pixel_target(bytes)) }
    #[cfg(any(test, target_os = "android"))]
    pub fn with_raster_dpi_cap(self, cap: f64) -> Self { Self(self.0.with_raster_dpi_cap(cap)) }
    pub fn with_block_culling(self, enabled: bool) -> Self { Self(self.0.with_block_culling(enabled)) }
    pub fn begin_cold_replay(&mut self,g:&Geometry,v:Viewport,c:Camera,lod:bool) {
        self.0.begin_cold_replay(g,v,c,lod);
    }
    pub fn warm_replay(&mut self,g:&Geometry,v:Viewport,c:Camera,lod:bool) -> Result<(), &'static str> {
        self.0.warm_replay(g,v,c,lod)
    }
    pub fn frame(&mut self,g:&Geometry,v:Viewport,c:Camera,lod:bool,stats:&mut DrawStats)
        -> Result<(Vec<Id>,Vec<TileView>,FrameStats), &'static str> {
        let start=std::time::Instant::now();
        let (keys,rows,mut frame)=self.0.frame(g,v,c,lod,stats)?;
        let rows=rows.into_iter().map(|row| {
            let PlacedTile { left,top,tile_width,tile_height,picture }=row;
            TileView { left,top,tile_width,tile_height,picture:picture.0 }
        }).collect();
        frame.prepare_ms=start.elapsed().as_secs_f64()*1000.0;
        Ok((keys,rows,frame))
    }
}

// Keep only native image conversion and presentation in this adapter.
#[allow(dead_code)]
#[path = "geometry_tiles_background.rs"]
pub mod background;
