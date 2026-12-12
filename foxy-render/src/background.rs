//! GUI-independent CPU raster worker and snapshot publication policy.
//! One job per worker can be outstanding, including unconsumed results.
//! Reset invalidates by epoch; it does not interrupt an executing raster job.
use crate::{scene::Geometry, tiles::{FrameStats, Id, PlacedTile, RawCache, RawPixels, Snapshot, TileSize}};
use foxy_core::map::xyz::{Camera, Viewport};
use std::{io, sync::{Arc, mpsc}, thread};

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

/// One sample per consumer update; jobs/worker time count completed work only.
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

/// A frame contains shared raw pixels at the current camera's logical positions.
/// `completed` measures work that finished this tick, even if an older view
/// offered better coverage. `snapshot_replaced` refers only to the accepted
/// snapshot, and lets adapters invalidate converted images by buffer identity.
pub struct BackgroundFrame {
    pub tiles: Vec<(Id,PlacedTile<RawPixels>)>,
    pub completed: Option<FrameStats>,
    pub stats: BackgroundStats,
    pub snapshot_replaced: bool,
}

/// Consumer-owned, GUI-independent raster worker. An old band can be
/// reprojected while new pixels are prepared. Only display tiles at their correct world coordinates, never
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
}
impl Background {
    pub fn new(g:Arc<Geometry>) -> io::Result<Self> {
        let (tx,commands)=mpsc::channel();
        let (results,rx)=mpsc::channel();
        thread::Builder::new().name("foxy-line-tiles".into()).spawn(move ||run_worker(g,commands,results))?;
        Ok(Self { tx,rx,epoch:0,busy:false,fault:None,snapshot:None,cache_bytes:0 })
    }
    pub fn reset(&mut self) {
        self.epoch=self.epoch.wrapping_add(1);
        self.snapshot=None;
        self.cache_bytes=0;
        self.fault=None;
        // A running raster job is allowed to finish; its obsolete result is
        // discarded. Reset is lightweight and never waits on the calling thread.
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
        -> Result<BackgroundFrame, &'static str> {
        let mut stats=BackgroundStats::default();
        let mut completed=None;
        let mut snapshot_replaced=false;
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
                                self.cache_bytes=next.stats.total_bytes;
                                if self.snapshot.as_ref().is_none_or(|old|next.prefer_over(old,v,c)) {
                                    self.snapshot=Some(next);
                                    snapshot_replaced=true;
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
        let mut tiles=Vec::new();
        if let Some(s)=self.snapshot.as_ref().filter(|s|s.matches_dpi(v)) {
            let (known,total)=s.coverage(v,c);
            stats.incomplete=known!=total;
            stats.preview=known>0 && !s.accepts(v,c);
            tiles=s.visible_tiles(v,c);
        } else {
            stats.incomplete=true;
            stats.no_snapshot=true;
        }
        stats.shown_rows=tiles.len();
        stats.cache_bytes=self.cache_bytes;
        stats.job_pending=self.busy;
        Ok(BackgroundFrame { tiles, completed, stats, snapshot_replaced })
    }
    /// Test whether a GUI's converted image belongs to the accepted snapshot.
    /// Call after `snapshot_replaced` or when reusing an existing image cache.
    pub fn contains_pixels(&self,id:Id,pixels:&RawPixels)->bool {
        self.snapshot.as_ref().is_some_and(|s|s.contains_pixels(id,pixels))
    }
    /// Includes completed results that have not yet been received.
    /// A reset leaves this true until the outstanding result is drained.
    pub fn job_pending(&self)->bool { self.busy }
    pub fn cache_bytes(&self)->usize { self.cache_bytes }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Exercise the real consumer state machine with deterministic completions,
    // without timing assumptions or a sleeping worker thread.
    fn controlled() -> (Background, mpsc::Receiver<Command>, mpsc::Sender<Completion>) {
        let (tx,commands)=mpsc::channel();
        let (results,rx)=mpsc::channel();
        (Background { tx,rx,epoch:0,busy:false,fault:None,snapshot:None,cache_bytes:0 },commands,results)
    }
    fn view() -> (Viewport,Camera) {
        (Viewport::new(320.0,240.0,1.0).unwrap(),Camera::from_lat_lon(55.518843,59.587983,13.0).unwrap())
    }
    fn snapshot(v:Viewport,c:Camera) -> Snapshot {
        let g=Geometry::stress(c,1000).unwrap();
        let mut cache=RawCache::new(true,true,TileSize::S256).with_multi_band(true);
        Snapshot::build(&mut cache,&g,v,c).unwrap()
    }
    #[test]
    fn reset_rejects_old_snapshot_and_submits_latest_view_only() {
        let (mut bg,commands,results)=controlled();
        let (v,c)=view();
        let first=bg.frame(v,c,128,None).unwrap();
        assert!(first.stats.job_pending && first.stats.no_snapshot);
        assert!(matches!(commands.try_recv().unwrap(),Command::Build { epoch:0,.. }));
        let mut latest=c; latest.zoom+=1.0;
        bg.frame(v,latest,128,None).unwrap();
        assert!(matches!(commands.try_recv(),Err(mpsc::TryRecvError::Empty)));
        bg.reset();
        assert!(bg.job_pending());
        assert!(matches!(commands.try_recv().unwrap(),Command::Reset));
        assert!(results.send(Completion { epoch:0,result:Ok(snapshot(v,c)) }).is_ok());
        let next=bg.frame(v,latest,64,Some(2.5)).unwrap();
        assert!(next.tiles.is_empty() && next.completed.is_none());
        assert!(!next.snapshot_replaced && next.stats.no_snapshot && next.stats.job_pending);
        assert_eq!(bg.cache_bytes(),0);
        match commands.try_recv().unwrap() {
            Command::Build { epoch,v:requested,c:camera,target_mib,cap }=>{
                assert_eq!(epoch,1); assert!(requested==v && camera==latest);
                assert_eq!((target_mib,cap),(64,Some(2.5)));
            }
            Command::Reset=>panic!("expected current build"),
        }
        assert!(matches!(commands.try_recv(),Err(mpsc::TryRecvError::Empty)));
    }
    #[test]
    fn ready_snapshot_reuses_pixels_and_dpi_change_requests_new_work() {
        let (mut bg,commands,results)=controlled();
        let (v,c)=view();
        bg.frame(v,c,128,None).unwrap();
        assert!(matches!(commands.try_recv().unwrap(),Command::Build { .. }));
        let s=snapshot(v,c);
        assert!(s.ready(v,c));
        assert!(results.send(Completion { epoch:0,result:Ok(s) }).is_ok());
        let ready=bg.frame(v,c,128,None).unwrap();
        assert!(ready.snapshot_replaced && ready.completed.is_some());
        assert!(!ready.stats.waiting && !ready.stats.incomplete && !ready.stats.job_pending);
        assert!(!ready.tiles.is_empty());
        let (id,tile)=&ready.tiles[0];
        assert!(bg.contains_pixels(*id,&tile.picture));
        let repeat=bg.frame(v,c,128,None).unwrap();
        assert!(!repeat.snapshot_replaced && repeat.completed.is_none());
        assert!(repeat.tiles.iter().any(|(key,row)|key==id && row.picture.same_allocation(&tile.picture)));
        assert!(matches!(commands.try_recv(),Err(mpsc::TryRecvError::Empty)));
        let other=Viewport::new(v.w,v.h,2.0).unwrap();
        let changed=bg.frame(other,c,128,None).unwrap();
        assert!(changed.tiles.is_empty() && changed.stats.no_snapshot && changed.stats.job_pending);
        assert!(matches!(commands.try_recv().unwrap(),Command::Build { .. }));
    }
    #[test]
    fn discard_does_not_publish_and_stale_error_does_not_poison_next_epoch() {
        let (mut bg,commands,results)=controlled();
        let (v,c)=view();
        bg.frame(v,c,128,None).unwrap();
        commands.try_recv().unwrap();
        let s=snapshot(v,c);
        let bytes=s.stats.total_bytes;
        assert!(results.send(Completion { epoch:0,result:Ok(s) }).is_ok());
        bg.discard_finished();
        assert!(!bg.job_pending() && bg.snapshot.is_none());
        assert_eq!(bg.cache_bytes(),bytes);
        bg.frame(v,c,128,None).unwrap();
        commands.try_recv().unwrap();
        bg.reset();
        commands.try_recv().unwrap();
        assert!(results.send(Completion { epoch:0,result:Err("obsolete failure") }).is_ok());
        let next=bg.frame(v,c,128,None).unwrap();
        assert!(next.stats.job_pending && next.completed.is_none());
        assert!(matches!(commands.try_recv().unwrap(),Command::Build { epoch:1,.. }));
        assert!(results.send(Completion { epoch:1,result:Err("current failure") }).is_ok());
        assert!(matches!(bg.frame(v,c,128,None),Err("current failure")));
        bg.reset();
        assert!(bg.frame(v,c,128,None).is_ok());
    }
}
