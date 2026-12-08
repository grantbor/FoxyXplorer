//! Bounded, per-map raster cache for geometry only. Labels remain a single
//! viewport-wide overlay. Tiles share the exact Mercator scale and TRE LOD.
use std::{collections::{BTreeMap, BTreeSet}, sync::atomic::AtomicBool};
use crate::garmin_map::check_cancelled;
use garminimg::{SEARCH_BACKGROUND, Rgb, render::{MapRenderer, Profile, View, MAX_RENDER_SIDE}};
use resvg::tiny_skia::{Color, Pixmap};
use crate::util::geo::{R, lonlat_of};

const SIDE: i64 = 512;
// Larger than half of any supported u8 line width or icon dimension. A
// multiple of 32 also keeps the TYP polygon texture origin continuous.
const PAD: i64 = 160;
const MAX_TILES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Grid { left:i64, top:i64, right:i64, bottom:i64 }
impl Grid {
    pub(crate) fn new(bounds:[f64;4],scale:f64)->Option<Self> {
        let [w,s,e,n]=bounds;
        let p=[w/scale,-n/scale,e/scale,-s/scale];
        if !scale.is_finite() || scale<=0.0 || p.iter().any(|v|!v.is_finite()||v.abs()>1e12) {return None;}
        let g=Self{left:p[0].floor() as i64,top:p[1].floor() as i64,right:p[2].ceil() as i64,bottom:p[3].ceil() as i64};
        if g.right<=g.left||g.bottom<=g.top||g.right-g.left>i64::from(MAX_RENDER_SIDE)||g.bottom-g.top>i64::from(MAX_RENDER_SIDE){return None;}
        // The classic renderer cannot cross the antimeridian/world edge.
        let world=std::f64::consts::PI*R;
        let (x0,y0,x1,y1)=g.tile_range();
        if [x0*SIDE-PAD,y0*SIDE-PAD,(x1+1)*SIDE+PAD,(y1+1)*SIDE+PAD].iter().any(|v|(*v as f64*scale).abs()>=world){return None;}
        Some(g)
    }
    pub(crate) fn bounds(self,scale:f64)->[f64;4] {
        [self.left as f64*scale,-(self.bottom as f64)*scale,self.right as f64*scale,-(self.top as f64)*scale]
    }
    pub(crate) fn size(self)->(u32,u32) {((self.right-self.left) as u32,(self.bottom-self.top) as u32)}
    fn tile_range(self)->(i64,i64,i64,i64) {
        (self.left.div_euclid(SIDE),self.top.div_euclid(SIDE),(self.right-1).div_euclid(SIDE),(self.bottom-1).div_euclid(SIDE))
    }
    fn copy_tile(self,dst:&mut Pixmap,tile:&Pixmap,x:i64,y:i64) {
        let (x,y)=(x*SIDE,y*SIDE);
        let (l,t,r,b)=(self.left.max(x),self.top.max(y),self.right.min(x+SIDE),self.bottom.min(y+SIDE));
        let stride=dst.width() as usize*4;
        for row in t..b {
            let src=((row-y)*SIDE+l-x) as usize*4;
            let dst_i=(row-self.top) as usize*stride+(l-self.left) as usize*4;
            let bytes=(r-l) as usize*4;
            dst.data_mut()[dst_i..dst_i+bytes].copy_from_slice(&tile.data()[src..src+bytes]);
        }
    }
}
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Stats {pub hits:usize,pub misses:usize,pub entries:usize,pub bytes:usize}
struct Entry {tile:Pixmap,used:u64}
// All zoom levels share one LRU budget. The LOD signature prevents mixing
// geometry selected at different Garmin levels, including across sections.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Identity {scale:u64,lod:Vec<Option<u8>>}
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct TileKey {identity:Identity,x:i64,y:i64}
impl Identity {
    fn tile(&self,x:i64,y:i64)->TileKey {TileKey{identity:self.clone(),x,y}}
}
#[derive(Default)]
pub(crate) struct Cache {
    entries:BTreeMap<TileKey,Entry>,
    clock:u64,
}
impl std::fmt::Debug for Cache {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        f.debug_struct("GeometryTiles").field("entries",&self.entries.len()).finish()
    }
}
impl Cache {
    fn identity(&self,scale:f64,lod:Vec<Option<u8>>)->Identity {
        // A wheel step and its inverse may differ by a few floating-point
        // ulps. Reuse an existing identity only within a negligible relative
        // tolerance (at most 0.0004 world pixel at the normal minimum scale).
        // Do not snap the viewport or actual zoom to a different scale.
        let bits=self.entries.keys().find(|k| {
            let old=f64::from_bits(k.identity.scale);
            k.identity.lod==lod && (old-scale).abs()<=scale*1e-12
        }).map_or(scale.to_bits(),|k|k.identity.scale);
        Identity{scale:bits,lod}
    }
    fn next_clock(&mut self)->u64 {
        if self.clock==u64::MAX {self.entries.clear();self.clock=0;}
        self.clock+=1;self.clock
    }
    fn get(&mut self,key:&TileKey)->Option<&Pixmap> {
        let now=self.next_clock();
        let entry=self.entries.get_mut(key)?;
        entry.used=now;Some(&entry.tile)
    }
    fn insert(&mut self,key:TileKey,tile:Pixmap) {
        let now=self.next_clock();
        if self.entries.len()>=MAX_TILES && !self.entries.contains_key(&key) {
            if let Some(old)=self.entries.iter().min_by_key(|(_,e)|e.used).map(|(k,_)|k.clone()) {self.entries.remove(&old);}
        }
        self.entries.insert(key,Entry{tile,used:now});
    }
    pub(crate) fn draw(&mut self,dst:&mut Pixmap,grid:Grid,scale:f64,reader:&mut MapRenderer,reference:&View,cancel:&AtomicBool)->Result<Stats,String> {
        check_cancelled(cancel)?;
        if (dst.width(),dst.height())!=grid.size(){return Err("Garmin tile grid size mismatch".into());}
        let identity=self.identity(scale,reader.geometry_lod_signature(reference));
        let mut stats=Stats::default();
        let mut missing=BTreeSet::new();
        let (x0,y0,x1,y1)=grid.tile_range();
        // Touch all visible cache hits before inserting anything. This also
        // protects tiles needed later in this frame from premature eviction.
        for y in y0..=y1 {for x in x0..=x1 {
            if let Some(tile)=self.get(&identity.tile(x,y)) {
                stats.hits+=1;grid.copy_tile(dst,tile,x,y);
            } else {stats.misses+=1;missing.insert((x,y));}
        }}
        for batch in batches(missing) {
            check_cancelled(cancel)?;
            // Rasterize a contiguous missing rectangle once, then cut it into
            // ordinary tiles. Padding is needed only around its outside edge.
            // A dense combined scene may exceed the library's safety limits;
            // retry the individual tiles in that case, as before.
            match render_batch(reader,reference,scale,batch,cancel) {
                Ok(padded)=>self.store_batch(dst,grid,&identity,batch,&padded)?,
                Err(_) if batch.width>1 || batch.height>1=>{
                    check_cancelled(cancel)?;
                    for y in batch.y..batch.y+batch.height {for x in batch.x..batch.x+batch.width {
                        let single=Batch{x,y,width:1,height:1};
                        let padded=render_batch(reader,reference,scale,single,cancel)?;
                        self.store_batch(dst,grid,&identity,single,&padded)?;
                    }}
                }
                Err(e)=>return Err(e),
            }
        }
        check_cancelled(cancel)?;
        stats.entries=self.entries.len();stats.bytes=stats.entries*(SIDE*SIDE*4) as usize;
        Ok(stats)
    }
    fn store_batch(&mut self,dst:&mut Pixmap,grid:Grid,identity:&Identity,batch:Batch,padded:&Pixmap)->Result<(),String> {
        for y in batch.y..batch.y+batch.height {for x in batch.x..batch.x+batch.width {
            let tile=crop_tile(padded,x-batch.x,y-batch.y)?;
            grid.copy_tile(dst,&tile,x,y);
            self.insert(identity.tile(x,y),tile);
        }}
        Ok(())
    }
}
// A padded 4x4 batch is 2368x2368 with the current limits. Keep both
// dimensions bounded, even if MAX_RENDER_SIDE or PAD changes in future.
const BATCH_SIDE:i64=(MAX_RENDER_SIDE as i64-2*PAD)/SIDE;
#[derive(Debug,Clone,Copy,PartialEq,Eq)]
struct Batch {x:i64,y:i64,width:i64,height:i64}
fn batches(mut missing:BTreeSet<(i64,i64)>)->Vec<Batch> {
    let mut result=Vec::new();
    while let Some(&(x,y))=missing.iter().next() {
        let mut width=1;
        while width<BATCH_SIDE && missing.contains(&(x+width,y)) {width+=1;}
        let mut height=1;
        while height<BATCH_SIDE && (x..x+width).all(|xx|missing.contains(&(xx,y+height))) {height+=1;}
        for yy in y..y+height {for xx in x..x+width {missing.remove(&(xx,yy));}}
        result.push(Batch{x,y,width,height});
    }
    result
}
fn render_batch(reader:&mut MapRenderer,reference:&View,scale:f64,batch:Batch,cancel:&AtomicBool)->Result<Pixmap,String> {
    check_cancelled(cancel)?;
    let (l,t)=(batch.x*SIDE-PAD,batch.y*SIDE-PAD);
    let (width,height)=(batch.width*SIDE+2*PAD,batch.height*SIDE+2*PAD);
    let (west,south)=lonlat_of(l as f64*scale,-((t+height) as f64)*scale);
    let (east,north)=lonlat_of((l+width) as f64*scale,-(t as f64)*scale);
    let view=View::new(west,south,east,north,width.max(height) as f64).map_err(|e|e.to_string())?;
    let scene=reader.render_geometry_scene_cancellable(&view,reference,Profile::Foxy,cancel).map_err(|e|e.to_string())?;
    check_cancelled(cancel)?;
    let mut padded=Pixmap::new(width as u32,height as u32).ok_or_else(||"Cannot allocate Garmin padded batch".to_owned())?;
    let Rgb(r,g,b)=SEARCH_BACKGROUND;padded.fill(Color::from_rgba8(r,g,b,255));
    crate::garmin_raster::draw(&mut padded,&scene)?;
    check_cancelled(cancel)?;
    Ok(padded)
}
fn crop_tile(padded:&Pixmap,x:i64,y:i64)->Result<Pixmap,String> {
    let (left,top)=(x*SIDE+PAD,y*SIDE+PAD);
    if left<0 || top<0 || left+SIDE>i64::from(padded.width()) || top+SIDE>i64::from(padded.height()) {
        return Err("Garmin tile outside padded batch".into());
    }
    let mut tile=Pixmap::new(SIDE as u32,SIDE as u32).ok_or_else(||"Cannot allocate Garmin tile".to_owned())?;
    let stride=SIDE as usize*4;
    for row in 0..SIDE as usize {
        let src=((row+top as usize)*padded.width() as usize+left as usize)*4;
        tile.data_mut()[row*stride..(row+1)*stride].copy_from_slice(&padded.data()[src..src+stride]);
    }
    Ok(tile)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn signed_grid_and_exact_tile_edges() {
        let g=Grid::new([-513.5,-512.0,512.0,0.2],1.0).unwrap();
        assert_eq!(g.size(),(1026,513));
        assert_eq!(g.tile_range(),(-2,-1,0,0));
        assert_eq!(g.bounds(1.0),[-514.0,-512.0,512.0,1.0]);
    }
    #[test] fn composition_copies_only_intersection_without_gaps() {
        let g=Grid{left:510,top:510,right:514,bottom:514};
        let mut dst=Pixmap::new(4,4).unwrap();
        for y in 0..2 {for x in 0..2 {
            let mut tile=Pixmap::new(512,512).unwrap();tile.fill(Color::from_rgba8((x*100) as u8,(y*100) as u8,17,255));
            g.copy_tile(&mut dst,&tile,x,y);
        }}
        for y in 0..4 {for x in 0..4 {
            assert_eq!(&dst.data()[(y*4+x)*4..(y*4+x+1)*4],&[(x/2*100) as u8,(y/2*100) as u8,17,255]);
        }}
    }
    #[test] fn cache_reuses_across_scale_changes_without_mixing_lod() {
        let mut cache=Cache::default();
        let a=cache.identity(1.4,vec![Some(0)]);
        cache.insert(a.tile(0,0),Pixmap::new(1,1).unwrap());
        let b=cache.identity(1.75,vec![Some(0)]);
        assert!(cache.get(&b.tile(0,0)).is_none());
        cache.insert(b.tile(0,0),Pixmap::new(1,1).unwrap());
        let c=cache.identity(1.4,vec![Some(1)]);
        assert!(cache.get(&c.tile(0,0)).is_none());
        cache.insert(c.tile(0,0),Pixmap::new(1,1).unwrap());
        let returned=cache.identity(1.4*(1.0+f64::EPSILON),vec![Some(0)]);
        assert!(cache.get(&returned.tile(0,0)).is_some());
        assert!(cache.get(&b.tile(0,0)).is_some());
        assert!(cache.get(&c.tile(0,0)).is_some());
        assert_eq!(cache.entries.len(),3);
    }
    #[test] fn lru_is_bounded_across_scales() {
        let mut cache=Cache::default();
        let a=cache.identity(1.0,vec![Some(0)]);
        let b=cache.identity(2.0,vec![Some(1)]);
        for x in 0..MAX_TILES as i64 {
            let id=if x%2==0 {&a}else{&b};
            cache.insert(id.tile(x,0),Pixmap::new(1,1).unwrap());
        }
        assert!(cache.get(&a.tile(0,0)).is_some());
        cache.insert(b.tile(64,0),Pixmap::new(1,1).unwrap());
        assert_eq!(cache.entries.len(),MAX_TILES);
        assert!(cache.entries.contains_key(&a.tile(0,0)));
        assert!(!cache.entries.contains_key(&b.tile(1,0)));
    }
    #[test] fn cold_frame_combines_twenty_tiles_into_two_batches() {
        let missing=(0..4).flat_map(|y|(0..5).map(move |x|(x,y))).collect();
        assert_eq!(batches(missing),vec![Batch{x:0,y:0,width:4,height:4},Batch{x:4,y:0,width:1,height:4}]);
    }
    #[test] fn batches_cover_only_missing_tiles_once() {
        let missing=BTreeSet::from([(-2,-1),(-1,-1),(0,-1),(-2,0),(0,0),(1,0),(-2,1),(-1,1)]);
        let mut seen=BTreeSet::new();
        for b in batches(missing.clone()) {
            assert!(b.width<=BATCH_SIDE && b.height<=BATCH_SIDE);
            for y in b.y..b.y+b.height {for x in b.x..b.x+b.width {assert!(seen.insert((x,y)));}}
        }
        assert_eq!(seen,missing);
    }
    #[test] fn batch_crop_preserves_tile_coordinates() {
        let mut padded=Pixmap::new((2*SIDE+2*PAD) as u32,(SIDE+2*PAD) as u32).unwrap();
        let stride=padded.width() as usize*4;
        for y in 0..SIDE as usize {for x in 0..2*SIDE as usize {
            let i=(y+PAD as usize)*stride+(x+PAD as usize)*4;
            padded.data_mut()[i..i+4].copy_from_slice(&[(x/SIDE as usize*100) as u8,17,29,255]);
        }}
        assert!(crop_tile(&padded,0,0).unwrap().data().chunks_exact(4).all(|p|p==[0,17,29,255]));
        assert!(crop_tile(&padded,1,0).unwrap().data().chunks_exact(4).all(|p|p==[100,17,29,255]));
        assert!(crop_tile(&padded,2,0).is_err());
    }
}
