//! TrackList decoration adapter: one bounded in-flight raster request, two
//! independently invalidated images, and a cheap current-camera crosshair.
//! No Slint handle crosses the worker boundary. Source selection stays in core.
use crate::{DesktopTile, DesktopWindow, desktop_tracklist::{TrackListDisplay, MarkerSource},
    desktop_view::{ViewRows, replace_rows}, geometry_tiles::background::image_from_raw, map::{Camera,Viewport}};
use foxy_core::domain::Track;
use foxy_render::{tiles::{PlacedTile,RawPixels},vertices::{PreparedVertices,VertexMask,VertexJob,VertexWorker,CROSSHAIR_SIZE,crosshair_position,crosshair_sprite}};
use slint::{Image,Model,VecModel};
use std::{rc::Rc,sync::{Arc,mpsc}};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct Key { track:u64, revision:u64, color:[u8;3], selection:Option<u64> }
impl Key {
    fn base(source:&MarkerSource) -> Self {
        Self { track:source.track.id,revision:source.revision,color:source.track.props.line_color,selection:None }
    }
    fn selected(self, revision:u64) -> Self { Self { selection:Some(revision),..self } }
}

struct Frame { v:Viewport,c:Camera, rows:ViewRows }
impl Frame {
    fn new(v:Viewport,c:Camera,tile:Option<PlacedTile<RawPixels>>) -> Self {
        let rows=tile.into_iter().map(|t|DesktopTile {left:t.left,top:t.top,tile_width:t.tile_width,
            tile_height:t.tile_height,picture:image_from_raw(&t.picture)}).collect();
        Self {v,c,rows:ViewRows::new(v,c,rows)}
    }
}
fn same_scale(old_v:Viewport,old_c:Camera,v:Viewport,c:Camera)->bool {
    old_v.dpi==v.dpi && old_c.zoom==c.zoom
}
fn accepts(key:Key,desired:Option<Key>,old_v:Viewport,old_c:Camera,v:Viewport,c:Camera)->bool {
    desired==Some(key) && same_scale(old_v,old_c,v,c)
}

#[derive(Default)]
struct Pass {
    key:Option<Key>, frame:Option<Frame>, model:Rc<VecModel<DesktopTile>>, presented:Option<(Viewport,Camera)>,
}
impl Pass {
    fn set_key(&mut self,key:Option<Key>)->bool {
        if self.key==key {return false;}
        self.key=key; self.frame=None; self.presented=None;
        if self.model.row_count()!=0 { self.model.set_vec(Vec::new()); }
        true
    }
    fn accept(&mut self,v:Viewport,c:Camera,tile:Option<PlacedTile<RawPixels>>) {
        self.frame=Some(Frame::new(v,c,tile)); self.presented=None;
    }
    fn publish(&mut self,v:Viewport,c:Camera) {
        if self.presented==Some((v,c)) {return;}
        self.presented=Some((v,c));
        // Pan/resize may hold a geographically translated image while a new
        // view is prepared. Never scale marker sizes across zoom/DPI changes.
        let rows=self.frame.as_ref().filter(|f|same_scale(f.v,f.c,v,c))
            .map(|f|f.rows.reproject(v,c,false)).unwrap_or_default();
        if !rows.is_empty() || self.model.row_count()!=0 {replace_rows(&self.model,rows);}
    }
    fn needs(&self,v:Viewport,c:Camera)->bool {
        self.key.is_some() && self.frame.as_ref().is_none_or(|f|(f.v,f.c)!=(v,c))
    }
}

#[derive(Default)]
pub(crate) struct VertexLayer {
    white:Pass, selected:Pass, mask:Option<VertexMask>,
    prepared:Option<PreparedVertices>, worker:Option<VertexWorker<Key>>, pending:bool, worker_failed:bool,
    last_selected_job:bool,
    crosshair:Rc<VecModel<DesktopTile>>, crosshair_image:Option<(f64,Image)>,
    crosshair_position:Option<(f64,f64,f64)>,
}
impl VertexLayer {
    pub fn attach(&self,ui:&DesktopWindow) {
        ui.set_track_vertex_tiles(self.white.model.clone().into());
        ui.set_selected_vertex_tiles(self.selected.model.clone().into());
        ui.set_track_crosshair_tiles(self.crosshair.clone().into());
    }
    pub fn clear(&mut self) {
        self.white.set_key(None); self.selected.set_key(None); self.mask=None; self.prepared=None;
        self.clear_crosshair(); self.crosshair_image=None;
        // The outstanding job, if any, drains before another is issued. Its
        // old table revision cannot be published into a new session/window.
    }
    fn clear_crosshair(&mut self) {
        self.crosshair_position=None;
        if self.crosshair.row_count()!=0 {self.crosshair.set_vec(Vec::new());}
    }
    fn update_crosshair(&mut self,source:Option<&MarkerSource>,v:Viewport,c:Camera) {
        let Some((x,y))=source.and_then(|s|crosshair_position(&s.track,s.anchor?,v,c)) else {
            self.clear_crosshair();return;
        };
        if self.crosshair_position==Some((x,y,v.dpi)) {return;}
        if self.crosshair_image.as_ref().is_none_or(|(dpi,_)|*dpi!=v.dpi) {
            self.crosshair_image=crosshair_sprite(v.dpi).map(|p|(v.dpi,image_from_raw(&p)));
        }
        let Some((_,image))=&self.crosshair_image else {self.clear_crosshair();return;};
        self.crosshair_position=Some((x,y,v.dpi));
        replace_rows(&self.crosshair,vec![DesktopTile {left:x as f32-CROSSHAIR_SIZE/2.0,
            top:y as f32-CROSSHAIR_SIZE/2.0,tile_width:CROSSHAIR_SIZE,tile_height:CROSSHAIR_SIZE,picture:image.clone()}]);
    }
    pub fn update(&mut self,table:&TrackListDisplay,tracks:&[Arc<Track>],v:Viewport,c:Camera) {
        let source=table.marker_source(tracks);
        self.update_crosshair(source.as_ref(),v,c);
        let visible=source.as_ref().filter(|s|s.track.visible);
        let white_key=visible.map(Key::base);
        let selected_key=visible.filter(|s|s.selected_count!=0).map(|s|Key::base(s).selected(s.selection_revision));
        self.white.set_key(white_key);
        if self.selected.set_key(selected_key) {self.mask=selected_key.map(|_|table.marker_mask());}
        if self.prepared.as_ref().is_some_and(|p|visible.is_none_or(|s|!p.matches(&s.track))) {self.prepared=None;}
        if self.pending {
            match self.worker.as_ref().expect("pending vertex worker").try_recv() {
                Ok(done)=>{
                    self.pending=false;
                    if visible.is_some_and(|s|done.prepared.matches(&s.track)) {self.prepared=Some(done.prepared);}
                    let pass=if done.key.selection.is_some(){&mut self.selected}else{&mut self.white};
                    if accepts(done.key,pass.key,done.v,done.c,v,c) {pass.accept(done.v,done.c,done.tile);}
                }
                Err(mpsc::TryRecvError::Empty)=>{},
                Err(mpsc::TryRecvError::Disconnected)=>{
                    self.pending=false;self.worker=None;self.worker_failed=true;
                    eprintln!("[vertices] raster worker disconnected");
                }
            }
        }
        self.white.publish(v,c);self.selected.publish(v,c);
        let Some(source)=visible else {return;};
        if self.pending || self.worker_failed {return;}
        let white=self.white.needs(v,c);let selected=self.selected.needs(v,c);
        if !white && !selected {return;}
        // Alternate passes if both are dirty during continuous navigation;
        // an ordinary selection click never invalidates the white raster.
        let use_selected=selected && (!white || !self.last_selected_job && self.white.frame.is_some());
        let key=if use_selected {self.selected.key}else{self.white.key}.expect("requested pass");
        if self.worker.is_none() {
            match VertexWorker::new(std::env::var_os("FOXY_TRACKLIST_PERF").is_some_and(|s|s=="1")) {Ok(worker)=>self.worker=Some(worker),Err(error)=>{
                self.worker_failed=true;eprintln!("[vertices] worker unavailable: {error}");return;
            }}
        }
        let job=VertexJob {key,color:key.color,track:source.track.clone(),v,c,mask:if use_selected{self.mask.clone()}else{None},prepared:self.prepared.take()};
        if self.worker.as_ref().unwrap().submit(job) {self.pending=true;self.last_selected_job=use_selected;}
        else {self.worker=None;self.worker_failed=true;eprintln!("[vertices] worker send failed");}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_old_source_selection_and_scale_but_allow_same_scale_pan() {
        let key=Key {track:42,revision:1,color:[0;3],selection:Some(2)};
        let v=Viewport::new(800.0,600.0,1.25).unwrap();
        let c=Camera::from_lat_lon(55.0,37.0,14.0).unwrap();
        let mut pan=c;pan.pan_by(20.0,10.0);
        assert!(accepts(key,Some(key),v,c,v,pan));
        assert!(!accepts(key,None,v,c,v,c));
        for changed in [Key {revision:2,..key},Key {track:43,..key},Key {color:[1;3],..key},Key {selection:Some(3),..key}] {
            assert!(!accepts(key,Some(changed),v,c,v,c));
        }
        assert!(!accepts(key,Some(key),v,c,Viewport::new(800.0,600.0,2.0).unwrap(),c));
        assert!(!accepts(key,Some(key),v,c,v,Camera::from_lat_lon(55.0,37.0,15.0).unwrap()));
    }
    #[test]
    fn base_key_independent_of_selection() {
        let key=Key {track:42,revision:1,color:[0;3],selection:None};
        let mut pass=Pass::default();assert!(pass.set_key(Some(key)));
        let v=Viewport::new(800.0,600.0,1.0).unwrap();
        let c=Camera::from_lat_lon(55.0,37.0,14.0).unwrap();
        pass.accept(v,c,None);assert!(!pass.needs(v,c));
        assert!(!pass.set_key(Some(key)));assert!(!pass.needs(v,c));
        assert!(pass.set_key(None));assert!(pass.frame.is_none());
    }
}
