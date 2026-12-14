//! Independent selection rendering and display anchors. Session selection,
//! editing transactions, native images and input remain owned by the caller.
use crate::{geometry::{Bounds, Point, project}, raster::Raster,
    scene::{Geometry, render_line_width}, tiles::{Id, PlacedTile, RawCache, RawPixels, Snapshot, TileSize}};
use foxy_core::{domain::{LineStyle, PolyType, Track, TrackSegment, Waypoint}, map::xyz::{Camera, Projection, Viewport}, waypoint_label};
use std::{collections::{HashMap, HashSet}, sync::{Arc, Weak, mpsc, atomic::{AtomicU64, Ordering}}, thread};

const SELECTION_BYTES: usize = 64 * 1024 * 1024;
const MAX_VISIBLE_ROWS: usize = 4096;
const MAX_INACTIVE_GROUPS: usize = 128;
const MAX_CACHED_VERTICES: usize = 5_000_000;

fn selected_tracks(tracks: &[Arc<Track>], ids: &HashSet<u64>, preview: Option<&Arc<Track>>) -> Vec<Arc<Track>> {
    tracks.iter().filter(|t| t.visible && ids.contains(&t.id)).map(|t| {
        preview.filter(|p| p.id == t.id).unwrap_or(t).clone()
    }).filter(|t| t.visible).collect()
}

// Only the visual inputs of the selection stroke, not names or fills.
struct SelectionInput {
    id: u64,
    segments: Weak<Vec<TrackSegment>>,
    color: [u8; 3],
    width: f32,
    pattern: LineStyle,
    closed: bool,
}
impl SelectionInput {
    fn new(t: &Track) -> Self {
        Self { id: t.id, segments: t.segments.downgrade(), color: t.props.line_color,
            width: render_line_width(t.props.line_width), pattern: t.props.line_style.clone(),
            closed: t.area.is_some() || t.props.poly_type == PolyType::Polygon }
    }
    fn same_geometry(&self, t: &Track) -> bool {
        self.id == t.id && self.segments.as_ptr() == t.segments.identity()
            && self.closed == (t.area.is_some() || t.props.poly_type == PolyType::Polygon)
    }
    fn matches(&self, t: &Track) -> bool {
        self.same_geometry(t) && self.color == t.props.line_color
            && self.width == render_line_width(t.props.line_width) && self.pattern == t.props.line_style
    }
}

/// Separate objects can be removed or replaced without clearing their peers.
/// The second key is the polygon/open-line drawing pass, preserving the
/// previous polygon-first order even for broken polygon rings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SelectionKey { Track(u64), Combined }
pub type SelectionTile = (SelectionKey, u8, Id, PlacedTile<RawPixels>);

fn in_view(bounds: Option<Bounds>, margin:f64, v: Viewport, c: Camera) -> bool {
    let (x,y) = c.world_position();
    let size = c.world_size();
    let (dx,dy) = ((v.w/2.0+margin)/size,(v.h/2.0+margin)/size);
    bounds.is_some_and(|b| b.intersects(Bounds { min_x:x-dx,min_y:y-dy,max_x:x+dx,max_y:y+dy }))
}

fn tile_cache() -> RawCache {
    // One active band per object; the overall selection budget is enforced
    // below. Exact edge block culling avoids repeatedly scanning offscreen
    // portions of long tracks for every tile.
    RawCache::new(true,true,TileSize::S256).with_block_culling(true)
}

struct PreparedPart { pass:u8, geometry:Geometry, cache:RawCache }
struct Prepared { revision:u64, bounds:Option<Bounds>, margin:f64, parts:Vec<PreparedPart> }
impl Prepared {
    fn vertices(&self) -> usize { self.parts.iter().map(|p|p.geometry.vertices).sum() }
    fn new(revision:u64, key:SelectionKey, tracks:&[Arc<Track>]) -> Result<Self,String> {
        let geometry=Geometry::from_selected_tracks(tracks).map_err(|e|e.to_string())?;
        let bounds=geometry.selection_bounds();
        let margin=geometry.selection_margin();
        let geometries=if key==SelectionKey::Combined { vec![(0,geometry)] }
            else { geometry.into_selection_passes() };
        let parts=geometries.into_iter().filter(|(_,g)|g.available()).map(|(pass,geometry)|
            PreparedPart { pass, geometry, cache:tile_cache() }).collect();
        Ok(Self { revision,bounds,margin,parts })
    }
}

enum Picture {
    Tiles(Arc<Snapshot>),
    Full { v:Viewport, c:Camera, pixels:RawPixels },
}
impl Picture {
    // Coverage alone does not make an old raster suitable for the first
    // presentation: reprojecting it also scales the screen-space stroke.
    fn matches_scale(&self,v:Viewport,c:Camera)->bool {
        match self {
            Self::Tiles(s)=>s.accepts(v,c),
            Self::Full {v:old,c:camera,..}=>old.dpi==v.dpi && camera.zoom==c.zoom,
        }
    }
    fn ready(&self,v:Viewport,c:Camera)->bool {
        match self { Self::Tiles(s)=>s.ready(v,c), Self::Full {v:old,c:camera,..}=>*old==v && *camera==c }
    }
    fn bytes(&self)->usize {
        match self { Self::Tiles(s)=>s.stats.bytes, Self::Full {pixels,..}=>pixels.as_bytes().len() }
    }
    fn row_upper_bound(&self)->usize {
        match self { Self::Tiles(s)=>s.nonempty_count(), Self::Full {..}=>1 }
    }
    fn restrict(&mut self,v:Viewport,c:Camera) {
        if let Self::Tiles(s)=self { *s=Arc::new(s.restrict_to_view(v,c)); }
    }
    fn rows(&self,v:Viewport,c:Camera)->Vec<(Id,PlacedTile<RawPixels>)> {
        match self {
            Self::Tiles(s)=>s.visible_tiles(v,c),
            Self::Full {v:old,c:camera,pixels}=>{
                if old.dpi!=v.dpi {return Vec::new();}
                let ratio=c.world_size()/camera.world_size();
                let (ox,oy)=camera.world_position(); let (nx,ny)=c.world_position();
                let left=(ox-nx)*c.world_size()+v.w/2.0-old.w/2.0*ratio;
                let top=(oy-ny)*c.world_size()+v.h/2.0-old.h/2.0*ratio;
                let (w,h)=(old.w*ratio,old.h*ratio);
                if left+w<=0.0 || top+h<=0.0 || left>=v.w || top>=v.h {return Vec::new();}
                vec![((0,0),PlacedTile {left:left as f32,top:top as f32,tile_width:w as f32,tile_height:h as f32,picture:pixels.clone()})]
            }
        }
    }
}
struct Accepted { revision:u64, bounds:Option<Bounds>, margin:f64, pictures:Vec<(u8,Picture)>, row_upper_bound:usize }
impl Accepted {
    fn matches_scale(&self,v:Viewport,c:Camera)->bool {
        self.pictures.iter().all(|(_,p)|p.matches_scale(v,c))
    }
    fn ready(&self,revision:u64,v:Viewport,c:Camera)->bool {
        self.revision==revision && (!in_view(self.bounds,self.margin,v,c) ||
            (!self.pictures.is_empty() && self.pictures.iter().all(|(_,p)|p.ready(v,c))))
    }
    fn bytes(&self)->usize { self.pictures.iter().map(|(_,p)|p.bytes()).sum() }
    fn refresh_count(&mut self) {self.row_upper_bound=self.pictures.iter().map(|(_,p)|p.row_upper_bound()).sum();}
    fn prefer_over(&self,old:&Self,v:Viewport,c:Camera)->bool {
        if self.revision!=old.revision {return true;}
        if self.ready(self.revision,v,c) {return true;}
        if old.ready(old.revision,v,c) {return false;}
        // Both views are incomplete. Keep the one with better coverage of
        // the current camera, as the original background worker did.
        let score=|f:&Self| f.pictures.iter().map(|(_,p)|match p {
            Picture::Tiles(s)=>{let (n,d)=s.coverage(v,c);n as f64/d.max(1) as f64},
            Picture::Full {..}=>if p.rows(v,c).is_empty(){0.0}else{0.5},
        }).sum::<f64>();
        score(self)>=score(old)
    }
}
struct Job { key:SelectionKey, revision:u64, tracks:Vec<Arc<Track>>, prepared:Option<Prepared> }
struct Built { prepared:Prepared, frame:Accepted }
fn build(job:Job,v:Viewport,c:Camera)->Result<Built,String> {
    let mut prepared=match job.prepared {
        Some(mut prepared)=>{
            if prepared.revision!=job.revision {
                // Only a same-source, same-polygon-kind single-track style
                // edit can transfer a prepared geometry to a new revision.
                for p in &mut prepared.parts {
                    p.geometry.restyle_selected_track(&job.tracks[0]);
                    p.cache=tile_cache();
                }
                prepared.margin=prepared.parts.iter().map(|p|p.geometry.selection_margin()).fold(16.0,f64::max);
                prepared.revision=job.revision;
            }
            prepared
        }
        None=>Prepared::new(job.revision,job.key,&job.tracks)?,
    };
    let mut pictures=Vec::new();
    if in_view(prepared.bounds,prepared.margin,v,c) {
        for p in &mut prepared.parts {
            let picture=match Snapshot::build(&mut p.cache,&p.geometry,v,c) {
                Ok(snapshot)=>Picture::Tiles(Arc::new(snapshot)),
                Err(reason)=>{
                    // Preserve the bounded full-viewport fallback, but do
                    // the drawing on the same worker, not the GUI thread.
                    eprintln!("[render] selection tile fallback: {reason}");
                    p.cache=tile_cache();
                    let r=Raster::new(v);
                    let mut bytes=vec![0;r.width as usize*r.height as usize*4];
                    p.geometry.draw(&mut bytes,r,v,c,None,false,false,false);
                    Picture::Full {v,c,pixels:RawPixels::from_rgba(r.width,r.height,bytes)}
                }
            };
            pictures.push((p.pass,picture));
        }
    } else {
        // No visible pixels for this view; do not keep a hidden tile band.
        for p in &mut prepared.parts {p.cache=tile_cache();}
    }
    let mut frame=Accepted {revision:job.revision,bounds:prepared.bounds,margin:prepared.margin,pictures,row_upper_bound:0};
    frame.refresh_count();
    Ok(Built {prepared,frame})
}

struct Batch { epoch:u64, jobs:Vec<Job>, v:Viewport, c:Camera }
enum Completion {
    Part(SelectionKey,u64,Viewport,Camera,Result<Built,String>),
    // Return prepared caches for unstarted jobs instead of throwing them
    // away when a newer selection or camera cancels the rest of a batch.
    Done(Vec<(SelectionKey,u64,Prepared)>),
}
struct Worker { tx:mpsc::Sender<Batch>, rx:mpsc::Receiver<Completion> }
impl Worker {
    fn new(cancel:Arc<AtomicU64>)->std::io::Result<Self> {
        let (tx,commands)=mpsc::channel::<Batch>();
        // Bound finished work waiting for the UI, including its raw pixels.
        let (results,rx)=mpsc::sync_channel(2);
        thread::Builder::new().name("foxy-selection".into()).spawn(move || {
            while let Ok(batch)=commands.recv() {
                let mut unused=Vec::new();
                for job in batch.jobs {
                    if cancel.load(Ordering::Relaxed)!=batch.epoch {
                        if let Some(prepared)=job.prepared {unused.push((job.key,job.revision,prepared));}
                        continue;
                    }
                    let (key,revision)=(job.key,job.revision);
                    let result=build(job,batch.v,batch.c);
                    if results.send(Completion::Part(key,revision,batch.v,batch.c,result)).is_err() {return;}
                }
                if results.send(Completion::Done(unused)).is_err() {return;}
            }
        })?;
        Ok(Self {tx,rx})
    }
}

struct Entry {
    inputs:Vec<SelectionInput>, revision:u64, frame:Option<Accepted>, prepared:Option<Prepared>,
    failed:Option<(Viewport,Camera)>, used:u64,
    // Reset on every activation, even for an unchanged warm-cache entry.
    // Only an already displayed selection may use the zoom-motion preview.
    presented:bool,
}
impl Entry {
    fn matches(&self,tracks:&[Arc<Track>])->bool {
        self.inputs.len()==tracks.len() && self.inputs.iter().zip(tracks).all(|(input,t)|input.matches(t))
    }
    fn ready(&self,v:Viewport,c:Camera)->bool {
        self.failed==Some((v,c)) || self.frame.as_ref().is_some_and(|f|f.ready(self.revision,v,c))
    }
    fn bytes(&self)->usize {self.frame.as_ref().map_or(0,Accepted::bytes)}
}
struct Group { key:SelectionKey, tracks:Vec<Arc<Track>> }

/// One worker for the whole layer, with independent object snapshots and no
/// queue of intermediate camera positions. Only selected, visible objects
/// are published. Removed objects may remain in the bounded warm cache.
#[derive(Default)]
pub struct SelectionLayer {
    active:Vec<Group>, entries:HashMap<SelectionKey,Entry>,
    serial:u64, cancel:Arc<AtomicU64>, worker:Option<Worker>, busy:bool, needs_work:bool,
    pending_view:Option<(Viewport,Camera)>,
    previous:Option<(Viewport,Camera)>, combined:bool, combined_count:usize,
    held:Vec<(SelectionKey,Accepted)>,
}
impl SelectionLayer {
    fn next_serial(&mut self)->u64 {self.serial=self.serial.wrapping_add(1);self.serial}
    fn cancel_batch(&self) {self.cancel.fetch_add(1,Ordering::Relaxed);}

    /// Reconcile on selection or scene changes, not on every camera tick.
    /// A valid old image of a still-selected object remains visible until its
    /// replacement arrives; removed/hidden objects disappear immediately.
    pub fn sync(&mut self, ids:&HashSet<u64>, tracks:&[Arc<Track>], preview:Option<&Arc<Track>>)->bool {
        let selected=selected_tracks(tracks,ids,preview);
        if self.combined && !selected.is_empty() && selected.len()<=self.combined_count/2 {
            self.combined=false;
            self.held.clear();
        }
        if !self.held.is_empty() {
            let order:HashMap<_,_>=selected.iter().enumerate().map(|(i,t)|(SelectionKey::Track(t.id),i)).collect();
            self.held.retain(|(key,_)|order.contains_key(key));
            self.held.sort_by_key(|(key,_)|order[key]);
        }
        self.reconcile(selected)
    }
    fn reconcile(&mut self, selected:Vec<Arc<Track>>)->bool {
        let groups:Vec<_>=if self.combined && !selected.is_empty() {
            vec![Group {key:SelectionKey::Combined,tracks:selected}]
        } else {selected.into_iter().map(|t|Group {key:SelectionKey::Track(t.id),tracks:vec![t]}).collect()};
        let mut changed=self.active.iter().map(|g|g.key).ne(groups.iter().map(|g|g.key));
        let previously_active=self.active_keys();
        for group in &groups {
            let used=self.next_serial();
            if let Some(entry)=self.entries.get_mut(&group.key) {
                entry.used=used;
                if !previously_active.contains(&group.key) {entry.presented=false;}
                if entry.matches(&group.tracks) {continue;}
                // A style-only edit can reuse projected vertices. A changed
                // combined group must never retain a removed object's pixels.
                let reuse=matches!(group.key,SelectionKey::Track(_)) && entry.inputs.len()==1
                    && entry.inputs[0].same_geometry(&group.tracks[0]);
                if !reuse {entry.prepared=None;}
                if !previously_active.contains(&group.key) || (group.key==SelectionKey::Combined && entry.inputs.iter().any(|old|
                    !group.tracks.iter().any(|t|t.id==old.id))) {entry.frame=None;entry.presented=false;}
                entry.inputs=group.tracks.iter().map(|t|SelectionInput::new(t)).collect();
                entry.revision=used;entry.failed=None;
            } else {
                self.entries.insert(group.key,Entry {inputs:group.tracks.iter().map(|t|SelectionInput::new(t)).collect(),
                    revision:used,frame:None,prepared:None,failed:None,used,presented:false});
            }
            changed=true;
        }
        self.active=groups;
        if changed {self.cancel_batch();self.pending_view=None;self.needs_work=true;}
        self.trim_inactive();
        changed
    }
    pub fn clear(&mut self) {
        self.cancel_batch(); self.active.clear();self.entries.clear();self.held.clear();self.previous=None;
        self.combined=false;self.combined_count=0;self.pending_view=None;self.needs_work=true;
        // An executing job may still finish. Its serial will no longer match
        // any entry, even if a different session reuses a track ID.
    }
    fn active_keys(&self)->HashSet<SelectionKey> {self.active.iter().map(|g|g.key).collect()}
    fn trim_inactive(&mut self) {
        let active=self.active_keys();
        let mut inactive:Vec<_>=self.entries.iter().filter(|(k,_)|!active.contains(*k))
            .map(|(k,e)|(*k,e.used)).collect();
        inactive.sort_unstable_by_key(|(_,used)|*used);
        let mut total:usize=self.entries.values().map(Entry::bytes).sum();
        let mut vertices:usize=self.entries.values().filter_map(|e|e.prepared.as_ref()).map(Prepared::vertices).sum();
        let excess=inactive.len().saturating_sub(MAX_INACTIVE_GROUPS);
        for (i,(key,_)) in inactive.into_iter().enumerate() {
            if i>=excess && total<=SELECTION_BYTES && vertices<=MAX_CACHED_VERTICES {break;}
            if let Some(e)=self.entries.remove(&key) {
                total=total.saturating_sub(e.bytes());
                vertices=vertices.saturating_sub(e.prepared.as_ref().map_or(0,Prepared::vertices));
            }
        }
    }
    fn trim_active(&mut self,v:Viewport,c:Camera)->bool {
        self.trim_inactive();
        let mut total:usize=self.entries.values().map(Entry::bytes).sum();
        let mut rows:usize=self.active.iter().filter_map(|g|self.entries.get(&g.key)?.frame.as_ref())
            .map(|f|f.row_upper_bound).sum();
        if total>SELECTION_BYTES || rows>MAX_VISIBLE_ROWS {
            for group in &self.active {
                let Some(e)=self.entries.get_mut(&group.key) else {continue;};
                let Some(f)=e.frame.as_mut() else {continue;};
                let (old,old_rows)=(f.bytes(),f.row_upper_bound);
                // Drop offscreen portions/bands first. Visible pixels are
                // kept and can still be reprojected while new work runs.
                for (_,p) in &mut f.pictures {p.restrict(v,c);}
                if !in_view(f.bounds,f.margin,v,c) {f.pictures.clear();}
                f.refresh_count();
                let new=f.bytes();
                if old!=new || old_rows!=f.row_upper_bound {e.prepared=None;}
                total=total.saturating_sub(old-new);
                rows=rows.saturating_sub(old_rows-f.row_upper_bound);
            }
        }
        // Prepared projected vertices are a cache, not the source. Drop
        // them under pressure without removing any accepted visible pixels.
        let mut vertices:usize=self.entries.values().filter_map(|e|e.prepared.as_ref()).map(Prepared::vertices).sum();
        if vertices>MAX_CACHED_VERTICES {
            for group in &self.active {
                if vertices<=MAX_CACHED_VERTICES {break;}
                if let Some(p)=self.entries.get_mut(&group.key).and_then(|e|e.prepared.take()) {
                    vertices=vertices.saturating_sub(p.vertices());
                }
            }
        }
        // Pathological overlapping selections can multiply visible image
        // storage. Fall back to the original single composited raster rather
        // than allocate an unbounded number of native images. Stay in that
        // mode until the selection becomes substantially smaller.
        if !self.combined && self.active.len()>1 && (total>SELECTION_BYTES || rows>MAX_VISIBLE_ROWS) {
            let selected=self.active.iter().flat_map(|g|g.tracks.iter().cloned()).collect::<Vec<_>>();
            self.combined=true;self.combined_count=selected.len();
            // Preserve a bounded subset of already visible object snapshots
            // during the transition. The combined result replaces these in
            // one publication, not an intermediate empty layer.
            self.held.clear();
            let mut held_bytes=0usize;let mut held_rows=0usize;
            for group in &self.active {
                // Do not turn a never-presented, potentially wrong-scale
                // cached frame into a held preview during this transition.
                if let Some(frame)=self.entries.get_mut(&group.key).filter(|e|e.presented).and_then(|e|e.frame.take()) {
                    if frame.row_upper_bound!=0 && held_bytes.saturating_add(frame.bytes())<=SELECTION_BYTES
                        && held_rows.saturating_add(frame.row_upper_bound)<=MAX_VISIBLE_ROWS {
                        held_bytes+=frame.bytes();held_rows+=frame.row_upper_bound;
                        self.held.push((group.key,frame));
                    }
                }
            }
            self.entries.clear();self.active.clear();self.reconcile(selected);
            return true;
        }
        false
    }
    fn accept(&mut self,key:SelectionKey,revision:u64,result:Result<Built,String>,requested:(Viewport,Camera),v:Viewport,c:Camera)->bool {
        let Some(e)=self.entries.get_mut(&key).filter(|e|e.revision==revision) else {return false;};
        match result {
            Ok(built)=>{
                e.failed=None;
                if e.frame.as_ref().is_some_and(|old|!built.frame.prefer_over(old,v,c)) {return false;}
                e.prepared=Some(built.prepared);e.frame=Some(built.frame);
            }
            Err(reason)=>{
                eprintln!("[render] selection geometry unavailable: {reason}");e.failed=Some(requested);
                e.prepared=None;e.frame=None;e.presented=false;
            }
        }
        self.active.iter().any(|g|g.key==key)
    }
    /// Drain completed per-object frames and submit the latest missing work.
    /// Returns true only when the adapter needs to publish current rows.
    pub fn update(&mut self,v:Viewport,c:Camera)->bool {
        let view_changed=self.previous!=Some((v,c));self.previous=Some((v,c));
        let mut changed=view_changed;
        self.needs_work|=view_changed;
        // A batch may contain many objects. Let small camera movements
        // reuse its band; cancel the remaining work for a substantially
        // different view rather than spending time on an obsolete viewport.
        if view_changed && self.busy && self.pending_view.is_some_and(|(old_v,old_c)| {
            let (x,y)=c.world_position();let (ox,oy)=old_c.world_position();
            v!=old_v || (c.zoom-old_c.zoom).abs()>0.25
                || (x-ox).abs()*c.world_size()>v.w/4.0
                || (y-oy).abs()*c.world_size()>v.h/4.0
        }) {self.cancel_batch();self.pending_view=None;}
        // Avoid spending an entire GUI tick draining a very large batch.
        for _ in 0..16 {
            let message=match self.worker.as_ref() {Some(w)=>w.rx.try_recv(),None=>break};
            match message {
                Ok(Completion::Part(key,revision,rv,rc,result))=>{
                    changed|=self.accept(key,revision,result,(rv,rc),v,c);
                    changed|=self.trim_active(v,c);
                }
                Ok(Completion::Done(unused))=>{
                    self.busy=false;self.pending_view=None;self.needs_work=true;
                    for (key,revision,prepared) in unused {
                        if let Some(e)=self.entries.get_mut(&key).filter(|e|e.revision==revision && e.prepared.is_none()) {
                            e.prepared=Some(prepared);
                        }
                    }
                    changed|=self.trim_active(v,c);
                }
                Err(mpsc::TryRecvError::Empty)=>break,
                Err(mpsc::TryRecvError::Disconnected)=>{self.worker=None;self.busy=false;self.pending_view=None;self.needs_work=true;break;}
            }
        }
        if view_changed {changed|=self.trim_active(v,c);}
        if !self.held.is_empty() && self.entries.get(&SelectionKey::Combined)
            .is_some_and(|e|e.frame.as_ref().is_some_and(|f|f.ready(e.revision,v,c))) {
            self.held.clear();changed=true;
        }
        if !self.busy && self.needs_work {
            self.needs_work=false;
            let jobs:Vec<_>=self.active.iter().filter_map(|g|{
                let e=self.entries.get_mut(&g.key)?;
                (!e.ready(v,c)).then(||Job {key:g.key,revision:e.revision,tracks:g.tracks.clone(),prepared:e.prepared.take()})
            }).collect();
            if !jobs.is_empty() {
                if self.worker.is_none() {
                    match Worker::new(self.cancel.clone()) {
                        Ok(w)=>self.worker=Some(w),
                        Err(e)=>eprintln!("[render] selection worker unavailable: {e}"),
                    }
                }
                let batch=Batch {epoch:self.cancel.load(Ordering::Relaxed),jobs,v,c};
                let fallback=if let Some(w)=&self.worker {
                    match w.tx.send(batch) {Ok(())=>{self.busy=true;self.pending_view=Some((v,c));None},Err(e)=>Some(e.0)}
                } else {Some(batch)};
                if let Some(batch)=fallback {
                    self.worker=None;
                    for job in batch.jobs {
                        if self.cancel.load(Ordering::Relaxed)!=batch.epoch {break;}
                        let (key,revision)=(job.key,job.revision);
                        changed|=self.accept(key,revision,build(job,v,c),(v,c),v,c);
                        changed|=self.trim_active(v,c);
                    }
                }
            }
        }
        changed
    }
    /// Publish only scale-compatible pixels on the first presentation of
    /// each activation. Once visible, retain the existing motion preview
    /// and atomic replacement behavior for that still-selected object.
    pub fn rows(&mut self,v:Viewport,c:Camera)->Vec<SelectionTile> {
        self.collect_rows(v,c,true)
    }
    /// A GUI may need to remove deselected rows immediately, before its next
    /// camera update. Do not unlock motion previews using that previous view.
    pub fn rows_for_previous_view(&mut self,v:Viewport,c:Camera)->Vec<SelectionTile> {
        self.collect_rows(v,c,false)
    }
    fn collect_rows(&mut self,v:Viewport,c:Camera,confirm_view:bool)->Vec<SelectionTile> {
        let mut rows=Vec::new();
        if !self.held.is_empty() {
            for pass in 0..=1 {
                for (key,f) in &self.held {
                    for (p,picture) in &f.pictures {
                        if *p==pass {rows.extend(picture.rows(v,c).into_iter().map(|(id,row)|(*key,pass,id,row)));}
                    }
                }
            }
            return rows;
        }
        for pass in 0..=1 {
            for g in &self.active {
                let Some(e)=self.entries.get_mut(&g.key) else {continue;};
                let Some(f)=e.frame.as_ref() else {continue;};
                if !e.presented && !f.matches_scale(v,c) {continue;}
                let before=rows.len();
                for (p,picture) in &f.pictures {
                    if *p==pass {rows.extend(picture.rows(v,c).into_iter().map(|(id,row)|(g.key,pass,id,row)));}
                }
                // A compatible but transparent/offscreen frame is not an
                // actual presentation and must not unlock an old zoom preview.
                e.presented|=confirm_view && rows.len()>before;
            }
        }
        rows
    }
}

/// Prepared once per waypoint change. Text measurement and native strings
/// remain with the GUI; pan/zoom only projects and culls the prepared anchor.
pub struct WaypointAnchor {
    pub id: u64,
    world: Point,
    text_scalars: usize,
}
impl WaypointAnchor {
    pub fn new(w: &Waypoint) -> Option<Self> {
        if !w.visible { return None; }
        Some(Self { id: w.id, world: project(w.lat,w.lon)?, text_scalars: w.name.chars().count() })
    }
    pub fn screen(&self, projection: Projection, v: Viewport) -> Option<Point> {
        let p = projection.world_to_screen(self.world);
        waypoint_label::candidate_in_view(p,(v.w,v.h),self.text_scalars).then_some(p)
    }
}

// Compatibility API: source vertex references and projection live in core.
pub use foxy_core::map::hit::{VertexRef, vertex_position};

#[cfg(test)]
mod tests {
    use super::*;
    use foxy_core::domain::{FileSource, FillType, TrackPoint};

    fn track(id: u64, visible: bool) -> Arc<Track> {
        let point = |lat,lon| TrackPoint { lat,lon,ele:None,time:None,hdop:None,speed_m_s:None };
        Arc::new(Track { id, name: format!("track {id}"), color:[0,0,0], visible,
            segments:vec![TrackSegment { points:vec![point(55.0,37.0),point(55.001,37.001)] },
                TrackSegment { points:vec![point(55.002,37.002),point(f64::NAN,37.0)] }].into(),
            source:FileSource::New, props:Default::default(), area:None, needs_simplification:false,
            cached_points:0, cached_distance_m:0.0 })
    }

    #[test]
    fn wide_selection_style_revisions_update_culling_margin() {
        let (v,c)=view();
        let key=SelectionKey::Track(7);
        let mut tracks=vec![track(7,true)];
        Arc::make_mut(&mut tracks[0]).props.line_width=12.0;
        let old=SelectionInput::new(&tracks[0]);
        let prepared=Prepared::new(1,key,&tracks).unwrap();
        assert_eq!(prepared.margin,16.0);
        Arc::make_mut(&mut tracks[0]).props.line_width=64.0;
        assert!(old.same_geometry(&tracks[0]));
        assert!(!old.matches(&tracks[0]));
        let built=build(Job {key,revision:2,tracks,prepared:Some(prepared)},v,c).unwrap();
        assert!(built.prepared.margin>=35.0);
        assert_eq!(built.frame.margin,built.prepared.margin);
        let (cx,cy)=c.world_position();
        let y=cy-(v.h/2.0+20.0)/c.world_size();
        let outside=Some(Bounds {min_x:cx,max_x:cx,min_y:y,max_y:y});
        assert!(!in_view(outside,16.0,v,c));
        assert!(in_view(outside,built.frame.margin,v,c));
    }

    #[test]
    fn selected_inputs_preserve_order_visibility_and_preview_identity() {
        let tracks = vec![track(7,true),track(9,false),track(3,true),track(4,true)];
        let mut draft = tracks[2].as_ref().clone();
        draft.name = "draft".into();
        let draft = Arc::new(draft);
        let selected = selected_tracks(&tracks,&HashSet::from([3,7,9,99]),Some(&draft));
        assert_eq!(selected.iter().map(|t|t.id).collect::<Vec<_>>(),vec![7,3]);
        assert!(Arc::ptr_eq(&selected[0],&tracks[0]) && Arc::ptr_eq(&selected[1],&draft));
        assert_eq!(tracks[2].name,"track 3");
    }

    fn view()->(Viewport,Camera) {
        (Viewport::new(800.0,600.0,1.0).unwrap(),Camera::from_lat_lon(55.0,37.0,13.0).unwrap())
    }
    // Exercise the same producer/consumer path with deterministic completion,
    // not sleeps or assumptions about worker speed.
    fn finish(layer:&mut SelectionLayer,key:SelectionKey,v:Viewport,c:Camera) {
        let tracks=layer.active.iter().find(|g|g.key==key).unwrap().tracks.clone();
        let e=layer.entries.get_mut(&key).unwrap();
        let revision=e.revision;
        let result=build(Job {key,revision,tracks,prepared:e.prepared.take()},v,c);
        assert!(layer.accept(key,revision,result,(v,c),v,c));
    }
    fn picture(layer:&mut SelectionLayer,key:SelectionKey,v:Viewport,c:Camera)->RawPixels {
        layer.rows(v,c).into_iter().find(|(k,_,_,_)|*k==key).unwrap().3.picture
    }

    #[test]
    fn unrelated_changes_and_warm_reselection_reuse_images() {
        let mut tracks=vec![track(7,true),track(9,true),track(3,true)];
        let mut layer=SelectionLayer::default();let (v,c)=view();
        let ids=HashSet::from([7,3]);let key=SelectionKey::Track(7);
        assert!(layer.sync(&ids,&tracks,None));
        finish(&mut layer,key,v,c);finish(&mut layer,SelectionKey::Track(3),v,c);
        let first=picture(&mut layer,key,v,c);
        Arc::make_mut(&mut tracks[1]).visible=false;
        Arc::make_mut(&mut tracks[1]).props.line_color=[1,2,3];
        assert!(!layer.sync(&ids,&tracks,None));
        let mut draft=tracks[0].as_ref().clone();draft.name="rename".into();
        draft.props.description="description".into();draft.props.fill_type=FillType::Solid;
        assert!(!layer.sync(&ids,&tracks,Some(&Arc::new(draft))));
        assert!(picture(&mut layer,key,v,c).same_allocation(&first));
        assert!(layer.sync(&HashSet::new(),&tracks,None));assert!(layer.rows(v,c).is_empty());
        assert!(layer.sync(&ids,&tracks,None));
        assert!(layer.entries[&key].ready(v,c));
        assert!(picture(&mut layer,key,v,c).same_allocation(&first));
        layer.update(v,c);assert!(!layer.busy); // no cold rebuild on Ctrl+A
    }

    #[test]
    fn reselect_at_another_zoom_waits_for_matching_raster_but_keeps_warm_cache() {
        let (v,far)=view();let mut near=far;near.zoom+=2.0;
        let tracks=vec![track(7,true),track(9,true)];let key=SelectionKey::Track(7);
        let ids=HashSet::from([7,9]);let mut layer=SelectionLayer::default();
        layer.sync(&ids,&tracks,None);
        finish(&mut layer,key,v,far);finish(&mut layer,SelectionKey::Track(9),v,far);
        let first=picture(&mut layer,key,v,far);
        // Already visible selections may retain the motion preview.
        assert!(picture(&mut layer,key,v,near).same_allocation(&first));
        layer.sync(&HashSet::new(),&tracks,None);
        assert!(layer.rows(v,near).is_empty());
        layer.sync(&ids,&tracks,None);
        assert!(!layer.entries[&key].ready(v,near));
        assert!(layer.rows(v,near).is_empty());
        assert!(layer.entries[&key].prepared.is_some());
        // A single finished track can appear without waiting for the rest.
        finish(&mut layer,key,v,near);
        assert!(layer.rows(v,near).iter().all(|(k,_,_,_)|*k==key));
        let second=picture(&mut layer,key,v,near);
        assert!(!second.same_allocation(&first));
        finish(&mut layer,SelectionKey::Track(9),v,near);
        // Warm selection at the same scale remains immediate, including pan.
        layer.sync(&HashSet::new(),&tracks,None);
        layer.sync(&HashSet::from([7]),&tracks,None);
        assert!(picture(&mut layer,key,v,near).same_allocation(&second));
        let mut pan=near;pan.pan_by(4.0,3.0);
        assert!(!layer.rows(v,pan).is_empty());
        // The inverse transition must not show a too-thin cached raster.
        layer.sync(&HashSet::new(),&tracks,None);
        layer.sync(&HashSet::from([7]),&tracks,None);
        assert!(layer.rows(v,far).is_empty());
        finish(&mut layer,key,v,far);
        assert!(!layer.rows(v,far).is_empty());
    }

    #[test]
    fn late_first_completion_at_previous_zoom_is_not_presented() {
        let (v,far)=view();let mut near=far;near.zoom+=2.0;
        let tracks=vec![track(7,true)];let key=SelectionKey::Track(7);
        let mut layer=SelectionLayer::default();layer.sync(&HashSet::from([7]),&tracks,None);
        let revision=layer.entries[&key].revision;
        let late=build(Job {key,revision,tracks:tracks.clone(),prepared:None},v,far);
        assert!(layer.accept(key,revision,late,(v,far),v,near));
        assert!(layer.rows(v,near).is_empty());
        assert!(!layer.entries[&key].presented);
        finish(&mut layer,key,v,near);
        assert!(!layer.rows(v,near).is_empty());
        assert!(layer.entries[&key].presented);
    }

    #[test]
    fn immediate_sync_at_previous_view_does_not_unlock_old_zoom_preview() {
        let (v,far)=view();let mut near=far;near.zoom+=2.0;
        let tracks=vec![track(7,true)];let key=SelectionKey::Track(7);
        let ids=HashSet::from([7]);let mut layer=SelectionLayer::default();
        layer.sync(&ids,&tracks,None);finish(&mut layer,key,v,far);
        assert!(!layer.rows(v,far).is_empty());
        layer.sync(&HashSet::new(),&tracks,None);
        layer.sync(&ids,&tracks,None);
        assert!(!layer.rows_for_previous_view(v,far).is_empty());
        assert!(!layer.entries[&key].presented);
        assert!(layer.rows(v,near).is_empty());
        finish(&mut layer,key,v,near);
        assert!(!layer.rows(v,near).is_empty());
    }

    #[test]
    fn full_raster_first_presentation_requires_matching_zoom_and_dpi() {
        let (v,far)=view();let mut near=far;near.zoom+=1.0;
        let tracks=vec![track(7,true)];let key=SelectionKey::Track(7);
        let mut layer=SelectionLayer::default();layer.sync(&HashSet::from([7]),&tracks,None);
        let entry=layer.entries.get_mut(&key).unwrap();
        entry.frame=Some(Accepted {revision:entry.revision,bounds:None,margin:16.0,row_upper_bound:1,
            pictures:vec![(0,Picture::Full {v,c:far,pixels:RawPixels::from_rgba(1,1,vec![255;4])})]});
        assert!(layer.rows(v,near).is_empty());
        assert!(layer.rows(Viewport {dpi:2.0,..v},far).is_empty());
        assert_eq!(layer.rows(v,far).len(),1);
        assert_eq!(layer.rows(v,near).len(),1); // active zoom preview unchanged
    }

    #[test]
    fn changing_adding_and_hiding_tracks_preserves_other_visible_pixels() {
        let mut tracks=vec![track(7,true),track(9,true),track(3,true)];
        let (v,c)=view();let mut layer=SelectionLayer::default();
        let a=SelectionKey::Track(7);let b=SelectionKey::Track(3);let extra=SelectionKey::Track(9);
        let ids=HashSet::from([7,3]);layer.sync(&ids,&tracks,None);
        finish(&mut layer,a,v,c);finish(&mut layer,b,v,c);
        let first=picture(&mut layer,a,v,c);let second=picture(&mut layer,b,v,c);
        let mut draft=tracks[2].as_ref().clone();draft.props.line_width=5.0;
        assert!(layer.sync(&ids,&tracks,Some(&Arc::new(draft))));
        assert!(layer.entries[&b].prepared.is_some()); // style-only edit
        assert!(picture(&mut layer,a,v,c).same_allocation(&first));
        assert!(picture(&mut layer,b,v,c).same_allocation(&second)); // atomic replacement
        finish(&mut layer,b,v,c);assert!(!picture(&mut layer,b,v,c).same_allocation(&second));
        assert!(picture(&mut layer,a,v,c).same_allocation(&first));
        // Cancel style preview, then add a track and hide another.
        assert!(layer.sync(&ids,&tracks,None));finish(&mut layer,b,v,c);
        let all=HashSet::from([7,3,9]);assert!(layer.sync(&all,&tracks,None));
        assert!(picture(&mut layer,a,v,c).same_allocation(&first));finish(&mut layer,extra,v,c);
        Arc::make_mut(&mut tracks[2]).visible=false;
        assert!(layer.sync(&all,&tracks,None));
        assert!(layer.rows(v,c).iter().all(|(k,_,_,_)|*k!=b));
        assert!(picture(&mut layer,a,v,c).same_allocation(&first));
        Arc::make_mut(&mut tracks[2]).visible=true;
        assert!(layer.sync(&all,&tracks,None));assert!(layer.entries[&b].ready(v,c));
    }

    #[test]
    fn source_edit_and_session_change_reject_obsolete_worker_results() {
        let (v,c)=view();let mut layer=SelectionLayer::default();let mut tracks=vec![track(7,true)];
        let key=SelectionKey::Track(7);let ids=HashSet::from([7]);layer.sync(&ids,&tracks,None);
        finish(&mut layer,key,v,c);let first=picture(&mut layer,key,v,c);
        let old_revision=layer.entries[&key].revision;
        let late=build(Job {key,revision:old_revision,tracks:tracks.clone(),prepared:None},v,c);
        Arc::make_mut(&mut tracks[0]).segments[0].points[0].lon+=0.001;
        assert!(layer.sync(&ids,&tracks,None));assert!(layer.entries[&key].prepared.is_none());
        assert!(!layer.accept(key,old_revision,late,(v,c),v,c));
        assert!(picture(&mut layer,key,v,c).same_allocation(&first));
        let rev=layer.entries[&key].revision;
        let late=build(Job {key,revision:rev,tracks:tracks.clone(),prepared:None},v,c);
        layer.clear();assert!(layer.rows(v,c).is_empty());layer.sync(&ids,&tracks,None);
        assert!(!layer.accept(key,rev,late,(v,c),v,c));assert!(layer.rows(v,c).is_empty());
    }

    #[test]
    fn changed_inactive_object_never_reuses_old_pixels_and_combined_removal_is_safe() {
        let (v,c)=view();let mut layer=SelectionLayer::default();let mut tracks=vec![track(7,true),track(9,true)];
        let a=SelectionKey::Track(7);let ids=HashSet::from([7,9]);layer.sync(&ids,&tracks,None);
        finish(&mut layer,a,v,c);layer.sync(&HashSet::new(),&tracks,None);
        Arc::make_mut(&mut tracks[0]).props.line_width=8.0;
        layer.sync(&ids,&tracks,None);assert!(layer.rows(v,c).is_empty());
        layer.clear();layer.combined=true;layer.combined_count=2;
        layer.sync(&ids,&tracks,None);finish(&mut layer,SelectionKey::Combined,v,c);
        assert!(!layer.rows(v,c).is_empty());
        layer.sync(&HashSet::from([7]),&tracks,None);
        assert!(layer.rows(v,c).is_empty()); // must not show removed track
    }

    #[test]
    fn restored_geometry_with_new_allocation_does_not_blank_selected_track() {
        let (v,c)=view();let mut layer=SelectionLayer::default();let mut tracks=vec![track(7,true)];
        let key=SelectionKey::Track(7);let ids=HashSet::from([7]);layer.sync(&ids,&tracks,None);
        finish(&mut layer,key,v,c);let first=picture(&mut layer,key,v,c);
        let restored=tracks[0].segments.iter().cloned().collect::<Vec<_>>();
        Arc::make_mut(&mut tracks[0]).segments=restored.into();
        assert!(layer.sync(&ids,&tracks,None));
        assert!(picture(&mut layer,key,v,c).same_allocation(&first));
        finish(&mut layer,key,v,c);assert!(!picture(&mut layer,key,v,c).same_allocation(&first));
    }

    #[test]
    fn polygon_and_open_pass_order_survives_independent_rasters() {
        let (v,c)=view();let mut layer=SelectionLayer::default();
        let open=track(7,true);let mut polygon=track(9,true);
        let p=Arc::make_mut(&mut polygon);p.props.poly_type=PolyType::Polygon;
        let mut points=p.segments[0].points.clone();
        let mut third=points[0].clone();third.lon+=0.002;points.push(third);
        points.push(points[0].clone());p.segments[0].points=points;
        let tracks=vec![open,polygon];let ids=HashSet::from([7,9]);layer.sync(&ids,&tracks,None);
        finish(&mut layer,SelectionKey::Track(7),v,c);finish(&mut layer,SelectionKey::Track(9),v,c);
        let rows=layer.rows(v,c);
        assert_eq!(rows.first().unwrap().0,SelectionKey::Track(9));
        assert_eq!(rows.last().unwrap().0,SelectionKey::Track(7));
        assert!(rows.windows(2).all(|p|p[0].1<=p[1].1));
    }

    #[test]
    fn offscreen_selection_is_known_without_allocating_view_tiles() {
        let (v,c)=view();let mut layer=SelectionLayer::default();let tracks=vec![track(7,true)];
        let key=SelectionKey::Track(7);layer.sync(&HashSet::from([7]),&tracks,None);
        let far=Camera::from_lat_lon(20.0,20.0,13.0).unwrap();
        finish(&mut layer,key,v,far);
        assert!(layer.rows(v,far).is_empty());assert!(layer.entries[&key].ready(v,far));
        assert!(!layer.entries[&key].ready(v,c));
        finish(&mut layer,key,v,c);assert!(!layer.rows(v,c).is_empty());
    }

    #[test]
    fn cancelled_batch_returns_prepared_geometry_without_rasterizing() {
        let (v,c)=view();let tracks=vec![track(7,true)];let key=SelectionKey::Track(7);
        let cancel=Arc::new(AtomicU64::new(2));let worker=Worker::new(cancel).unwrap();
        let prepared=Prepared::new(1,key,&tracks).unwrap();
        let job=Job {key,revision:1,tracks:tracks.clone(),prepared:Some(prepared)};
        assert!(worker.tx.send(Batch {epoch:1,jobs:vec![job],v,c}).is_ok());
        match worker.rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap() {
            Completion::Done(unused)=>{
                assert_eq!(unused.len(),1);assert_eq!(unused[0].0,key);assert_eq!(unused[0].1,1);
            }
            Completion::Part(..)=>panic!("obsolete job must not be rasterized"),
        }
        let job=Job {key,revision:2,tracks,prepared:None};
        assert!(worker.tx.send(Batch {epoch:2,jobs:vec![job],v,c}).is_ok());
        assert!(matches!(worker.rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(),
            Completion::Part(k,2,_,_,Ok(_)) if k==key));
        assert!(matches!(worker.rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(),Completion::Done(_)));
    }

    #[test]
    fn selected_dashed_edge_blocks_preserve_pixels() {
        let (v,c)=view();let mut t=track(7,true);
        let t=Arc::make_mut(&mut t);
        t.props.line_style=LineStyle::Dash;t.props.line_width=8.0;
        let point=t.segments[0].points[0].clone();
        t.segments[0].points=(0..1024).map(|i|{
            let mut p=point.clone();p.lon=36.8+i as f64*0.0004;
            p.lat=55.0+(i as f64*0.04).sin()*0.003;p
        }).collect();
        let g=Geometry::from_selected_tracks(&[Arc::new(t.clone())]).unwrap();
        let mut reference=RawCache::new(true,true,TileSize::S256);
        let mut blocked=tile_cache();
        let a=Snapshot::build(&mut reference,&g,v,c).unwrap().visible_tiles(v,c);
        let b=Snapshot::build(&mut blocked,&g,v,c).unwrap().visible_tiles(v,c);
        assert!(!a.is_empty());assert_eq!(a.len(),b.len());
        for ((key,left),(other,right)) in a.iter().zip(&b) {
            assert_eq!(key,other);assert_eq!((left.left,left.top,left.tile_width,left.tile_height),
                (right.left,right.top,right.tile_width,right.tile_height));
            assert_eq!(left.picture.as_bytes(),right.picture.as_bytes());
        }
    }

    #[test]
    fn waypoint_anchor_preserves_label_edge_culling_and_dpi() {
        let mut w = Waypoint { id: 8, name: "Точка".into(), lat:55.0, lon:37.0,
            ele:None, time:None, symbol:None, description:None, visible:true,
            source:FileSource::New, text_color:[0,0,0], bg_color:[255,0,0],
            category_code:None, azimuth:None, timezone_id:None, utc_offset_minutes:None };
        let anchor = WaypointAnchor::new(&w).unwrap();
        let mut c = Camera::from_lat_lon(w.lat,w.lon,13.0).unwrap();
        let v = Viewport::new(800.0,600.0,2.0).unwrap();
        assert_eq!(anchor.id,8);
        assert_eq!(anchor.screen(c.projection(v),v),Some((400.0,300.0)));
        c.pan_by(0.0,330.0); // anchor is below the view; label still intersects it
        assert!(anchor.screen(c.projection(v),v).is_some());
        c.pan_by(0.0,100.0);
        assert!(anchor.screen(c.projection(v),v).is_none());
        w.visible = false;
        assert!(WaypointAnchor::new(&w).is_none());
        w.visible = true;
        w.lat = f64::NAN;
        assert!(WaypointAnchor::new(&w).is_none());
    }

    #[test]
    fn vertex_projection_uses_source_indices_and_logical_pixels() {
        let t = track(7,true);
        let c = Camera::from_lat_lon(55.0,37.0,13.0).unwrap();
        let v = Viewport::new(800.0,600.0,1.0).unwrap();
        let first = VertexRef { track_id:7,segment:0,point:0 };
        let later = VertexRef { segment:1,..first };
        assert_eq!(vertex_position(&t,first,c.projection(v)),Some((400.0,300.0)));
        assert_eq!(vertex_position(&t,first,c.projection(Viewport::new(800.0,600.0,2.0).unwrap())),Some((400.0,300.0)));
        assert_ne!(vertex_position(&t,later,c.projection(v)).unwrap(),(400.0,300.0));
        for invalid in [VertexRef { track_id:8,..first },VertexRef { segment:2,..first },
            VertexRef { point:2,..first },VertexRef { point:1,..later }] {
            assert!(vertex_position(&t,invalid,c.projection(v)).is_none());
        }
        assert!(vertex_position(&track(7,false),first,c.projection(v)).is_none());
        assert_eq!(t.segments[0].points.len(),2);
    }
}
