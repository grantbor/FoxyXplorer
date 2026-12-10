//! A4.3: one background CPU cache, at most one raster job in flight.
//! The worker never creates a Slint Image or accesses a UI object.
use super::*;
use std::{io, sync::{Arc, mpsc}, thread};

type Pixels = Arc<SharedPixelBuffer<Rgba8Pixel>>;
impl TilePixels for Pixels {
    fn from_buffer(pixels: SharedPixelBuffer<Rgba8Pixel>) -> Self { Arc::new(pixels) }
}
type RawCache = TileCache<Pixels>;

struct Snapshot {
    band: Band,
    // Include empty entries: known transparent is not missing geometry.
    entries: HashMap<Id, Option<CachedTile<Pixels>>>,
    stats: FrameStats,
}
impl Snapshot {
    fn build(cache: &mut RawCache, g: &Geometry, v: Viewport, c: Camera) -> Result<Self, &'static str> {
        let started=Instant::now();
        let (ids,mut stats)=cache.prepare(g,v,c,true,&mut DrawStats::default())?;
        let a=cache.active.as_ref().expect("prepared band");
        stats.rows=ids.iter().filter(|id|a.entries.get(*id).is_some_and(Option::is_some)).count();
        let entries=a.entries.clone(); // shared pixel buffers, not pixel copies
        stats.prepare_ms=started.elapsed().as_secs_f64()*1000.0;
        Ok(Self { band:a.band, entries, stats })
    }
    fn coverage(&self,v:Viewport,c:Camera) -> (usize,usize) {
        if self.band.dpi!=v.dpi { return (0,1); }
        match self.band.ids(v,c) {
            Ok(ids)=>(ids.iter().filter(|id|self.entries.contains_key(*id)).count(),ids.len()),
            Err(_)=>(0,1),
        }
    }
    fn ready(&self,v:Viewport,c:Camera) -> bool {
        let (known,total)=self.coverage(v,c);
        self.band.accepts(v,c) && known==total
    }
    fn prefer_over(&self,old:&Self,v:Viewport,c:Camera) -> bool {
        // A job may finish after the user has reversed direction. Do not
        // replace a complete preview with a result covering less of the
        // current view. With equal coverage prefer a suitable reference band.
        if self.ready(v,c) { return true; }
        if old.ready(v,c) { return false; }
        let (n,d)=self.coverage(v,c);
        let (on,od)=old.coverage(v,c);
        match (n*od).cmp(&(on*d)) {
            std::cmp::Ordering::Greater=>true,
            std::cmp::Ordering::Less=>false,
            std::cmp::Ordering::Equal=>{
                let a=self.band.accepts(v,c);
                let b=old.band.accepts(v,c);
                if a!=b { a } else { (self.band.zoom-c.zoom).abs()<=(old.band.zoom-c.zoom).abs() }
            }
        }
    }
}

enum Command {
    Reset,
    Build { epoch:u64, v:Viewport, c:Camera, target_mib:usize, cap:Option<f64> },
}
struct Completion { epoch:u64, result:Result<Snapshot,&'static str> }

fn run_worker(g:Arc<Geometry>, rx:mpsc::Receiver<Command>, tx:mpsc::Sender<Completion>) {
    let mut cache:Option<(u64,RawCache)>=None;
    while let Ok(command)=rx.recv() {
        let Command::Build { epoch,v,c,target_mib,cap }=command else { cache=None; continue; };
        if cache.as_ref().is_none_or(|(e,_)|*e!=epoch) {
            let mut next=RawCache::new(true,true,TileSize::S256).with_multi_band(true);
            if target_mib<128 { next=next.with_pixel_target(target_mib*1024*1024); }
            if let Some(cap)=cap { next=next.with_raster_dpi_cap(cap); }
            cache=Some((epoch,next));
        }
        let result=Snapshot::build(&mut cache.as_mut().unwrap().1,&g,v,c);
        if tx.send(Completion { epoch,result }).is_err() { break; }
    }
}

/// One sample per UI update; jobs/worker time count completed work only.
#[derive(Clone,Copy,Debug,Default)]
pub struct BackgroundStats {
    pub waiting:bool,
    pub preview:bool,
    pub incomplete:bool,
    pub no_snapshot:bool,
    pub worker_ms:f64,
    pub jobs_done:usize,
    pub shown_rows:usize,
    pub cache_bytes:usize,
    pub job_pending:bool,
}

/// UI-owned facade. An old band can be reprojected while new pixels are
/// prepared. Only display tiles at their correct world coordinates, never
/// keep old screen positions. One snapshot plus one unconsumed result can
/// transiently retain pixels evicted by the worker's own cache budget.
pub struct Background {
    tx:mpsc::Sender<Command>,
    rx:mpsc::Receiver<Completion>,
    epoch:u64,
    busy:bool,
    fault:Option<&'static str>,
    snapshot:Option<Snapshot>,
    cache_bytes:usize,
    // Images from the current snapshot only, reused by buffer identity.
    images:HashMap<Id,(Pixels,Image)>,
}
impl Background {
    pub fn new(g:Arc<Geometry>) -> io::Result<Self> {
        let (tx,commands)=mpsc::channel();
        let (results,rx)=mpsc::channel();
        thread::Builder::new().name("foxy-line-tiles".into()).spawn(move ||run_worker(g,commands,results))?;
        Ok(Self { tx,rx,epoch:0,busy:false,fault:None,snapshot:None,cache_bytes:0,images:HashMap::new() })
    }
    pub fn reset(&mut self) {
        self.epoch=self.epoch.wrapping_add(1);
        self.snapshot=None;
        self.cache_bytes=0;
        self.images.clear();
        self.fault=None;
        // A running raster job is allowed to finish; its obsolete result is
        // discarded. Reset is lightweight and never waits on the UI thread.
        if self.tx.send(Command::Reset).is_err() { self.fault=Some("line worker disconnected"); }
    }
    pub fn discard_finished(&mut self) {
        // Called while synchronous mode/hidden: drain obsolete result, do not
        // retain its pixels or publish stale geometry.
        if self.busy {
            match self.rx.try_recv() {
                Ok(done)=>{
                    self.busy=false;
                    if done.epoch==self.epoch {
                        if let Ok(snapshot)=done.result { self.cache_bytes=snapshot.stats.total_bytes; }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected)=>{self.busy=false;self.fault=Some("line worker disconnected");},
                Err(mpsc::TryRecvError::Empty)=>{},
            }
        }
    }
    pub fn frame(&mut self,v:Viewport,c:Camera,target_mib:usize,cap:Option<f64>)
        -> Result<(Vec<Id>,Vec<TileView>,Option<FrameStats>,BackgroundStats), &'static str> {
        let mut stats=BackgroundStats::default();
        let mut completed=None;
        if self.busy {
            match self.rx.try_recv() {
                Ok(done)=>{
                    self.busy=false;
                    if done.epoch==self.epoch {
                        match done.result {
                            Ok(next)=>{
                                stats.jobs_done=1;
                                stats.worker_ms=next.stats.prepare_ms;
                                completed=Some(next.stats);
                                // Retain already displayed textures only when
                                // the exact backing buffer is still shared.
                                self.cache_bytes=next.stats.total_bytes;
                                if self.snapshot.as_ref().is_none_or(|old|next.prefer_over(old,v,c)) {
                                    self.images.retain(|id,(pixels,_)|next.entries.get(id)
                                        .and_then(Option::as_ref).is_some_and(|tile|Arc::ptr_eq(pixels,&tile.picture)));
                                    self.snapshot=Some(next);
                                }
                            }
                            Err(reason)=>self.fault=Some(reason),
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected)=>{self.busy=false;self.fault=Some("line worker disconnected");},
                Err(mpsc::TryRecvError::Empty)=>{},
            }
        }
        if let Some(reason)=self.fault { return Err(reason); }
        let ready=self.snapshot.as_ref().is_some_and(|s|s.ready(v,c));
        if !ready && !self.busy {
            // No backlog of stale views: only the current camera is submitted
            // when the previous job completes. The next tick retries if needed.
            self.tx.send(Command::Build { epoch:self.epoch,v,c,target_mib,cap })
                .map_err(|_|"line worker disconnected")?;
            self.busy=true;
        }
        stats.waiting=!ready;
        let mut keys=Vec::new();
        let mut rows=Vec::new();
        if let Some(s)=self.snapshot.as_ref().filter(|s|s.band.dpi==v.dpi) {
            let (known,total)=s.coverage(v,c);
            stats.incomplete=known!=total;
            stats.preview=known>0 && !s.band.accepts(v,c);
            if let Ok(ids)=s.band.ids(v,c) {
                for id in ids {
                    let Some(Some(tile))=s.entries.get(&id) else { continue; };
                    let (_,picture)=self.images.entry(id).or_insert_with(||(tile.picture.clone(),Image::from_rgba8_premultiplied((*tile.picture).clone())));
                    let full=s.band.placement(id,v,c,picture.clone());
                    rows.push(tile.rect.place(full,s.band.tile_size.pixels()));
                    keys.push(id);
                }
            }
        } else {
            stats.incomplete=true;
            stats.no_snapshot=true;
        }
        stats.shown_rows=rows.len();
        stats.cache_bytes=self.cache_bytes;
        stats.job_pending=self.busy;
        Ok((keys,rows,completed,stats))
    }
    /// Includes completed results that have not yet been consumed by the UI.
    /// A reset leaves this true until the outstanding result is drained.
    pub fn job_pending(&self)->bool { self.busy }
    pub fn cache_bytes(&self)->usize { self.cache_bytes }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn worker_pixel_cache_is_send_and_geometry_is_shared() {
        fn send<T:Send>(){}
        fn shared<T:Send+Sync>(){}
        send::<RawCache>(); send::<Snapshot>(); shared::<Geometry>();
    }
    #[test]
    fn known_empty_tiles_cover_view_and_old_band_reprojects() {
        let v=Viewport::new(351.4,465.7,3.5).unwrap();
        let c=Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let mut cache=RawCache::new(true,true,TileSize::S256).with_raster_dpi_cap(2.5);
        let s=Snapshot::build(&mut cache,&Geometry::default(),v,c).unwrap();
        assert!(s.ready(v,c));
        assert!(s.entries.values().all(Option::is_none));
        let mut zoom=c; zoom.zoom+=0.5;
        assert!(!s.ready(v,zoom));
        let (known,total)=s.coverage(v,zoom);
        assert_eq!(known,total); // smaller geographical area inside old band
        let mut far=c; far.pan_by(10000.0,0.0);
        assert!(!s.ready(v,far));
        assert_eq!(s.coverage(v,far).0,0);
    }
    #[test]
    fn stale_snapshot_does_not_replace_complete_current_view() {
        let v=Viewport::new(351.4,465.7,3.5).unwrap();
        let c=Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let g=Geometry::default();
        let mut cache=RawCache::new(true,true,TileSize::S256).with_raster_dpi_cap(2.5);
        let old=Snapshot::build(&mut cache,&g,v,c).unwrap();
        let mut far=c; far.pan_by(10000.0,0.0);
        let next=Snapshot::build(&mut cache,&g,v,far).unwrap();
        // The worker retained the original tiles in this band, so it can
        // cover both views. Remove the old view's entries to model eviction.
        let mut next=next;
        let original=old.band.ids(v,c).unwrap();
        next.entries.retain(|id,_|!original.contains(id));
        assert!(!next.prefer_over(&old,v,c));
        assert!(next.prefer_over(&old,v,far));
    }
    #[test]
    fn raw_and_sync_pixel_caches_match() {
        let v=Viewport::new(351.4,465.7,3.5).unwrap();
        let c=Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap();
        let g=Geometry::stress(c,10000).unwrap();
        let mut raw=RawCache::new(true,true,TileSize::S256).with_raster_dpi_cap(2.5);
        let mut sync=LineTiles::new(true,true,TileSize::S256).with_raster_dpi_cap(2.5);
        let snapshot=Snapshot::build(&mut raw,&g,v,c).unwrap();
        let (_,_,stats)=sync.frame(&g,v,c,true,&mut DrawStats::default()).unwrap();
        assert_eq!(snapshot.stats.builds,stats.builds);
        assert_eq!(snapshot.stats.rows,stats.rows);
        assert_eq!(snapshot.stats.total_bytes,stats.total_bytes);
        assert!(stats.rows>0);
        let active=sync.active.as_ref().unwrap();
        for (id,entry) in snapshot.entries {
            match (entry,active.entries.get(&id).unwrap()) {
                (Some(a),Some(b))=>{
                    assert_eq!(a.rect,b.rect);
                    let pixels=b.picture.to_rgba8_premultiplied().unwrap();
                    assert_eq!(a.picture.as_bytes(),pixels.as_bytes());
                }
                (None,None)=>{},
                _=>panic!("raw and UI tile coverage differ"),
            }
        }
    }

}
