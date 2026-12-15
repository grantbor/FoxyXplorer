//! TrackList decoration adapter: one bounded in-flight raster request, two
//! independently invalidated images, and a cheap current-camera crosshair.
//! No Slint handle crosses the worker boundary. Source selection stays in core.
use crate::{DesktopTile, DesktopWindow, desktop_tracklist::MarkerSource,
    desktop_view::{ViewRows, replace_rows}, geometry_tiles::background::image_from_raw, map::{Camera,Viewport}};
use foxy_render::{tiles::{PlacedTile,RawPixels},vertices::{PreparedVertices,VertexMask,VertexJob,VertexSource,VertexWorker,CROSSHAIR_SIZE,crosshair_position,crosshair_sprite}};
use slint::{Image,Model,VecModel};
use std::{rc::Rc,sync::mpsc};

#[derive(Clone,Debug,PartialEq,Eq)]
struct SourceKey { track:u64, revision:u64, color:[u8;3] }
#[derive(Clone,Debug,PartialEq,Eq)]
struct Key { sources:Vec<SourceKey>, from_table:bool, selection:Option<Vec<u64>> }
impl Key {
    fn base(sources:&[&MarkerSource],from_table:bool)->Self {
        Self {sources:sources.iter().map(|s|SourceKey {track:s.track.id,revision:s.revision,
            color:s.track.props.line_color}).collect(),from_table,selection:None}
    }
    fn selected(mut self,revisions:Vec<u64>)->Self {self.selection=Some(revisions);self}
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
fn accepts(key:&Key,desired:Option<&Key>,old_v:Viewport,old_c:Camera,v:Viewport,c:Camera)->bool {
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
    white:Pass, selected:Pass, masks:Vec<VertexMask>,
    prepared:Vec<PreparedVertices>, worker:Option<VertexWorker<Key>>, pending:bool, worker_failed:bool,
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
        self.white.set_key(None); self.selected.set_key(None); self.masks.clear(); self.prepared.clear();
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
    pub fn update(&mut self,sources:Vec<MarkerSource>,from_table:bool,
        masks:impl FnOnce()->Vec<VertexMask>,v:Viewport,c:Camera) {
        self.update_crosshair(sources.iter().find(|s|s.anchor.is_some()),v,c);
        let visible:Vec<_>=sources.iter().filter(|s|s.track.visible).collect();
        let white_key=(!visible.is_empty()).then(||Key::base(&visible,from_table));
        let selected_key=white_key.clone().filter(|_|visible.iter().any(|s|s.selected_count!=0))
            .map(|key|key.selected(visible.iter().map(|s|s.selection_revision).collect()));
        self.white.set_key(white_key);
        if self.selected.set_key(selected_key) {
            self.masks=if self.selected.key.is_some() {
                // The only hidden source can be the single table. With no
                // visible source the selected pass above is disabled.
                masks()
            } else {Vec::new()};
        }
        if self.pending {
            match self.worker.as_ref().expect("pending vertex worker").try_recv() {
                Ok(done)=>{
                    self.pending=false;
                    self.prepared=done.prepared;
                    let pass=if done.key.selection.is_some(){&mut self.selected}else{&mut self.white};
                    if accepts(&done.key,pass.key.as_ref(),done.v,done.c,v,c) {pass.accept(done.v,done.c,done.tile);}
                }
                Err(mpsc::TryRecvError::Empty)=>{},
                Err(mpsc::TryRecvError::Disconnected)=>{
                    self.pending=false;self.worker=None;self.worker_failed=true;
                    eprintln!("[vertices] raster worker disconnected");
                }
            }
        }
        // Reuse only projections of current sources; no retained cache of
        // previous sessions or deselected tracks. Linear lookup by ID once.
        if !self.prepared.is_empty() {
            let by_id:std::collections::HashMap<_,_>=visible.iter().map(|s|(s.track.id,&s.track)).collect();
            self.prepared.retain(|p|by_id.get(&p.track_id()).is_some_and(|t|p.matches(t)));
        }
        self.white.publish(v,c);self.selected.publish(v,c);
        if visible.is_empty() || self.pending || self.worker_failed {return;}
        let white=self.white.needs(v,c);let selected=self.selected.needs(v,c);
        if !white && !selected {return;}
        let use_selected=selected && (!white || !self.last_selected_job && self.white.frame.is_some());
        let key=(if use_selected {&self.selected.key}else{&self.white.key}).as_ref().expect("requested pass").clone();
        if self.worker.is_none() {
            match VertexWorker::new(std::env::var_os("FOXY_TRACKLIST_PERF").is_some_and(|s|s=="1")) {Ok(worker)=>self.worker=Some(worker),Err(error)=>{
                self.worker_failed=true;eprintln!("[vertices] worker unavailable: {error}");return;
            }}
        }
        let sources=visible.iter().enumerate().map(|(i,s)|VertexSource {
            track:s.track.clone(),color:s.track.props.line_color,
            mask:use_selected.then(||self.masks.get(i).cloned().unwrap_or(VertexMask::None))
        }).collect();
        let job=VertexJob {key,sources,v,c,prepared:std::mem::take(&mut self.prepared)};
        if self.worker.as_ref().unwrap().submit(job) {self.pending=true;self.last_selected_job=use_selected;}
        else {self.worker=None;self.worker_failed=true;eprintln!("[vertices] worker send failed");}
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    fn key()->Key {
        Key {sources:vec![SourceKey {track:42,revision:1,color:[0;3]}],from_table:false,selection:Some(vec![2])}
    }
    #[test]
    fn reject_old_source_selection_and_scale_but_allow_same_scale_pan() {
        let key=key();
        let v=Viewport::new(800.0,600.0,1.25).unwrap();
        let c=Camera::from_lat_lon(55.0,37.0,14.0).unwrap();
        let mut pan=c;pan.pan_by(20.0,10.0);
        assert!(accepts(&key,Some(&key),v,c,v,pan));
        assert!(!accepts(&key,None,v,c,v,c));
        let mut different=key.clone(); different.sources[0].revision=2;
        assert!(!accepts(&key,Some(&different),v,c,v,c));
        different=key.clone(); different.sources[0].track=43;
        assert!(!accepts(&key,Some(&different),v,c,v,c));
        different=key.clone(); different.sources[0].color=[1;3];
        assert!(!accepts(&key,Some(&different),v,c,v,c));
        different=key.clone(); different.selection=Some(vec![3]);
        assert!(!accepts(&key,Some(&different),v,c,v,c));
        different=key.clone(); different.from_table=true;
        assert!(!accepts(&key,Some(&different),v,c,v,c));
        different=key.clone(); different.sources.push(SourceKey {track:43,revision:1,color:[0;3]});
        assert!(!accepts(&key,Some(&different),v,c,v,c));
        assert!(!accepts(&key,Some(&key),v,c,Viewport::new(800.0,600.0,2.0).unwrap(),c));
        assert!(!accepts(&key,Some(&key),v,c,v,Camera::from_lat_lon(55.0,37.0,15.0).unwrap()));
    }
    #[test]
    fn base_key_independent_of_selection() {
        let mut key=key(); key.selection=None;
        let mut pass=Pass::default();assert!(pass.set_key(Some(key.clone())));
        let v=Viewport::new(800.0,600.0,1.0).unwrap();
        let c=Camera::from_lat_lon(55.0,37.0,14.0).unwrap();
        pass.accept(v,c,None);assert!(!pass.needs(v,c));
        assert!(!pass.set_key(Some(key)));assert!(!pass.needs(v,c));
        assert!(pass.set_key(None));assert!(pass.frame.is_none());
    }
}
