//! Local OZF2 viewport planning and bounded block decoding, without GUI types.
//! OziExplorer Mercator and the core Web Mercator use the same projection.
//! Like the Iced preview, non-axis-aligned calibrations use an axis-aligned
//! rectangle approximation; keep their original 64px tiles to limit error.
use crate::local_kit::Layer;
use foxy_core::map::{MercatorView, merc_of, xyz::{Camera, Viewport}};

const TILE: u32 = ozf::TILE as u32;
const BLOCK: u32 = 4 * TILE;
const MAX_VISIBLE_BLOCKS: u64 = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BlockId {
    pub layer: usize,
    pub level: usize,
    pub x: u32,
    pub y: u32,
    pub side: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Placement {
    pub id: BlockId,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Default)]
pub struct RasterPlan {
    pub level: Option<usize>,
    pub placements: Vec<Placement>,
    // Never allocate/iterate an unbounded number of tiles at world scale.
    pub limited: bool,
}

#[derive(Clone, Copy, Debug)]
struct Transform {
    origin: (f64, f64),
    ex: (f64, f64),
    ey: (f64, f64),
}

impl Transform {
    fn det(self) -> f64 { self.ex.0 * self.ey.1 - self.ex.1 * self.ey.0 }
    fn valid(self) -> bool {
        let d = self.det();
        [self.origin.0, self.origin.1, self.ex.0, self.ex.1, self.ey.0, self.ey.1, d]
            .iter().all(|n| n.is_finite()) && d.abs() > 1e-20
    }
    fn merc(self, x: f64, y: f64) -> (f64, f64) {
        (self.origin.0 + self.ex.0*x + self.ey.0*y,
         self.origin.1 + self.ex.1*x + self.ey.1*y)
    }
    fn pixel(self, p: (f64, f64)) -> (f64, f64) {
        let (x,y) = (p.0-self.origin.0, p.1-self.origin.1);
        let d = self.det();
        ((self.ey.1*x-self.ey.0*y)/d, (-self.ex.1*x+self.ex.0*y)/d)
    }
    fn block_side(self) -> u32 {
        // Group near-north-up rasters only. Larger rectangles amplify skew.
        if self.ex.0 > 0.0 && self.ey.1 < 0.0
            && self.ex.1.abs() <= self.ex.0.abs()*0.002
            && self.ey.0.abs() <= self.ey.1.abs()*0.002 { BLOCK } else { TILE }
    }
}

#[derive(Clone, Copy, Debug)]
struct Level {
    index: usize,
    fx: f64,
    fy: f64,
    width: u32,
    height: u32,
}

/// The small metadata snapshot can stay on the UI thread, while the actual
/// OZF file handle belongs to the decoder worker.
#[derive(Clone, Debug)]
pub struct RasterInfo {
    transform: Transform,
    width: u32,
    height: u32,
    levels: Vec<Level>,
}

impl RasterInfo {
    pub fn from_layer(layer: &Layer) -> Option<Self> {
        let ozf = layer.ozf.borrow();
        let width = ozf.levels.iter().map(|l| l.width).max()?;
        let height = ozf.levels.iter().map(|l| l.height).max()?;
        if width == 0 || height == 0 { return None; }
        let at = |x,y| {
            let (lon,lat) = layer.georef.pixel_to_lonlat(x,y);
            merc_of(lon,lat)
        };
        let origin = at(0.0,0.0);
        let x = at(f64::from(width),0.0);
        let y = at(0.0,f64::from(height));
        let transform = Transform { origin,
            ex: ((x.0-origin.0)/f64::from(width), (x.1-origin.1)/f64::from(width)),
            ey: ((y.0-origin.0)/f64::from(height), (y.1-origin.1)/f64::from(height)) };
        if !transform.valid() { return None; }
        let levels: Vec<_> = layer.levels.iter().filter_map(|&(index,fx,fy)| {
            let l = ozf.levels.get(index)?;
            (fx.is_finite() && fx > 0.0 && fy.is_finite() && fy > 0.0 && l.width > 0 && l.height > 0)
                .then_some(Level { index,fx,fy,width:l.width,height:l.height })
        }).collect();
        (!levels.is_empty()).then_some(Self { transform,width,height,levels })
    }

    /// Use all four corners to fit the raster in the existing bounded XYZ
    /// camera, reserving a little margin. Keep the current viewport's DPI.
    pub fn fit_camera(&self, v: Viewport) -> Option<Camera> {
        let t = self.transform;
        let w = f64::from(self.width);
        let h = f64::from(self.height);
        let center = t.merc(w/2.0,h/2.0);
        let span_x = w*t.ex.0.abs() + h*t.ey.0.abs();
        let span_y = w*t.ex.1.abs() + h*t.ey.1.abs();
        let scale = (span_x/(0.85*v.w)).max(span_y/(0.85*v.h));
        let mut xyz = MercatorView { cx:center.0, cy:center.1,scale }.to_xyz()?;
        xyz.zoom = xyz.zoom.clamp(0.0,19.0);
        Camera::from_xyz(xyz)
    }

    pub fn plan(&self, layer: usize, v: Viewport, c: Camera) -> RasterPlan {
        let Some(view) = c.to_mercator() else { return RasterPlan::default(); };
        let t = self.transform;
        // Same as Iced: raster pixels per horizontal Mercator metre times
        // projected metres/logical pixel, then the coarsest level >= 0.97.
        let ppm = t.ey.1.hypot(t.ex.1)/t.det().abs();
        let r = view.scale*ppm;
        if !r.is_finite() || r <= 1e-12 { return RasterPlan::default(); }
        let mut pick = 0;
        for (i,l) in self.levels.iter().enumerate() {
            if l.fx*r >= 0.97 { pick=i; }
        }
        let corners = [(0.0,0.0),(v.w,0.0),(0.0,v.h),(v.w,v.h)]
            .map(|p| t.pixel(view.screen_to_mercator((v.w,v.h),p)));
        let (mut min_x,mut min_y,mut max_x,mut max_y) = (f64::INFINITY,f64::INFINITY,f64::NEG_INFINITY,f64::NEG_INFINITY);
        for (x,y) in corners {
            if !x.is_finite() || !y.is_finite() { return RasterPlan::default(); }
            min_x=min_x.min(x); min_y=min_y.min(y); max_x=max_x.max(x); max_y=max_y.max(y);
        }
        let side = t.block_side();
        let step = f64::from(side);
        for l in &self.levels[pick..] {
            let x0=(min_x*l.fx).clamp(0.0,f64::from(l.width));
            let x1=(max_x*l.fx).clamp(0.0,f64::from(l.width));
            let y0=(min_y*l.fy).clamp(0.0,f64::from(l.height));
            let y1=(max_y*l.fy).clamp(0.0,f64::from(l.height));
            if x1<=x0 || y1<=y0 { return RasterPlan { level:Some(l.index),..Default::default() }; }
            let (bx0,by0)=((x0/step).floor() as u32,(y0/step).floor() as u32);
            let (bx1,by1)=((x1/step).ceil() as u32,(y1/step).ceil() as u32);
            if u64::from(bx1-bx0)*u64::from(by1-by0)>MAX_VISIBLE_BLOCKS { continue; }
            let to_screen = |x:f64,y:f64| view.mercator_to_screen((v.w,v.h),t.merc(x/l.fx,y/l.fy));
            let round = |x:f64| ((x*v.dpi).round()/v.dpi) as f32;
            let mut placements=Vec::new();
            for y in by0..by1 {
                for x in bx0..bx1 {
                    let (px,py)=(f64::from(x)*step,f64::from(y)*step);
                    // Crop the padded edge tiles to the real level extent.
                    let a=to_screen(px,py);
                    let b=to_screen((px+step).min(f64::from(l.width)),(py+step).min(f64::from(l.height)));
                    let (left,top)=(round(a.0.min(b.0)),round(a.1.min(b.1)));
                    let (right,bottom)=(round(a.0.max(b.0)),round(a.1.max(b.1)));
                    if ![left,top,right,bottom].iter().all(|n| n.is_finite()) { continue; }
                    if right-left<0.5 || bottom-top<0.5 || right<=0.0 || bottom<=0.0 || f64::from(left)>=v.w || f64::from(top)>=v.h { continue; }
                    placements.push(Placement { id:BlockId { layer,level:l.index,x,y,side },x:left,y:top,w:right-left,h:bottom-top });
                }
            }
            // Center first, without changing block identities or shared edges.
            placements.sort_by(|a,b| {
                let dist=|p:&Placement| (f64::from(p.x+p.w/2.0)-v.w/2.0).powi(2)+(f64::from(p.y+p.h/2.0)-v.h/2.0).powi(2);
                dist(a).total_cmp(&dist(b))
            });
            return RasterPlan { level:Some(l.index),placements,limited:false };
        }
        RasterPlan { limited:true,..Default::default() }
    }
}

pub struct BlockPixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub failed_tiles: usize,
}

/// Decode a small group of native OZF tiles. The worker never creates a
/// Slint image. Invalid tiles are transparent, preserving adjacent good ones.
pub fn decode_block(layer: &Layer, id: BlockId) -> Result<BlockPixels,String> {
    let mut ozf=layer.ozf.borrow_mut();
    let lv=ozf.levels.get(id.level).ok_or("invalid raster level")?;
    let (width,height)=(lv.width,lv.height);
    assemble(width,height,id,|x,y| ozf.tile_rgba(id.level,x,y).map_err(|e| e.to_string()))
}

fn assemble(width:u32,height:u32,id:BlockId,mut read:impl FnMut(u32,u32)->Result<Vec<u8>,String>) -> Result<BlockPixels,String> {
    if id.side!=TILE && id.side!=BLOCK { return Err("invalid raster block size".into()); }
    let x0=id.x.checked_mul(id.side).filter(|&x| x<width).ok_or("invalid block x")?;
    let y0=id.y.checked_mul(id.side).filter(|&y| y<height).ok_or("invalid block y")?;
    let (w,h)=(id.side.min(width-x0),id.side.min(height-y0));
    let mut rgba=vec![0u8; (w*h*4) as usize];
    let mut failed_tiles=0;
    let mut good_tiles=0;
    for y in (0..h).step_by(TILE as usize) {
        for x in (0..w).step_by(TILE as usize) {
            let tile=match read(x0/TILE+x/TILE,y0/TILE+y/TILE) {
                Ok(tile) if tile.len()==(TILE*TILE*4) as usize => tile,
                _ => { failed_tiles+=1; continue; }
            };
            good_tiles+=1;
            let copy_w=TILE.min(w-x);
            for row in 0..TILE.min(h-y) {
                let src=(row*TILE*4) as usize;
                let dst=((y+row)*w+x) as usize*4;
                let len=(copy_w*4) as usize;
                rgba[dst..dst+len].copy_from_slice(&tile[src..src+len]);
            }
        }
    }
    if good_tiles==0 { return Err("all OZF tiles in block failed".into()); }
    Ok(BlockPixels { width:w,height:h,rgba,failed_tiles })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info() -> RasterInfo {
        RasterInfo { transform:Transform { origin:(-320.0,320.0),ex:(1.0,0.0),ey:(0.0,-1.0) },width:640,height:640,
            levels:vec![Level { index:0,fx:1.0,fy:1.0,width:640,height:640 },Level { index:1,fx:0.5,fy:0.5,width:320,height:320 }] }
    }

    #[test]
    fn north_up_placement_uses_shared_edges_and_real_extent() {
        let info=info();
        let v=Viewport::new(640.0,640.0,1.25).unwrap();
        let c=Camera::from_mercator(MercatorView { cx:0.0,cy:0.0,scale:1.0 }).unwrap();
        let plan=info.plan(7,v,c);
        assert_eq!(plan.level,Some(0));
        assert_eq!(plan.placements.len(),9);
        let block=|x,y| plan.placements.iter().find(|p| p.id.x==x && p.id.y==y).unwrap();
        assert_eq!(block(0,0).id.layer,7);
        assert_eq!(block(0,0).id.side,256);
        assert!((block(0,0).x+block(0,0).w-block(1,0).x).abs()<0.001);
        assert!((block(2,2).w-128.0).abs()<0.01);
        assert!((block(2,2).h-128.0).abs()<0.01);
        let far=Camera::from_mercator(MercatorView { cx:10000.0,cy:10000.0,scale:1.0 }).unwrap();
        assert!(info.plan(0,v,far).placements.is_empty());
        let coarse=Camera::from_mercator(MercatorView { cx:0.0,cy:0.0,scale:2.0 }).unwrap();
        assert_eq!(info.plan(0,v,coarse).level,Some(1));
        let fitted=info.fit_camera(v).unwrap().to_mercator().unwrap();
        assert!((fitted.scale-1.0/0.85).abs()<1e-10);
    }

    #[test]
    fn block_assembly_crops_edges_and_preserves_good_tiles() {
        let id=BlockId { layer:0,level:0,x:0,y:0,side:BLOCK };
        let block=assemble(70,67,id,|x,y| {
            if (x,y)==(1,1) { return Err("broken tile".into()); }
            Ok([x as u8,y as u8,17,255].repeat((TILE*TILE) as usize))
        }).unwrap();
        assert_eq!((block.width,block.height,block.failed_tiles),(70,67,1));
        let pixel=|x:usize,y:usize| &block.rgba[(y*70+x)*4..(y*70+x)*4+4];
        assert_eq!(pixel(63,63),&[0,0,17,255]);
        assert_eq!(pixel(69,63),&[1,0,17,255]);
        assert_eq!(pixel(63,66),&[0,1,17,255]);
        assert_eq!(pixel(69,66),&[0,0,0,0]);
        assert!(assemble(70,67,id,|_,_| Err("bad".into())).is_err());
    }

    #[test]
    fn huge_view_is_bounded_even_without_a_coarser_level() {
        let mut info=info();
        info.width=1000000; info.height=1000000;
        info.levels=vec![Level { index:0,fx:1.0,fy:1.0,width:info.width,height:info.height }];
        let v=Viewport::new(1200.0,800.0,1.0).unwrap();
        let c=Camera::from_mercator(MercatorView { cx:500000.0,cy:-500000.0,scale:1000.0 }).unwrap();
        let plan=info.plan(0,v,c);
        assert!(plan.limited && plan.placements.is_empty());
    }
}
