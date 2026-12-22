//! A render-only scene for a captured D drag. The normal geometry, selection
//! and vertex tile workers are never rebuilt per mouse move. Render all
//! unchanged objects once, then replace only the moving tracks and handles.
//! No changes to session tracks, hit indices, history or the main renderer.
use crate::{DesktopTile, DesktopWindow, desktop_map_vertices::VertexMoveBatch,
    desktop_view::{ViewRows,replace_rows}, geometry_tiles::background::image_from_raw};
use foxy_core::{domain::Track, map::{XyzView,hit::VertexRef,xyz::{Camera,Viewport,project_world}},
    selection::Selection};
use foxy_render::{scene::{Geometry,MAX_LINE_WIDTH},Raster,vertices::{PreparedVertices,VertexMask}};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::{collections::HashSet,io,rc::Rc,sync::Arc};

#[derive(Clone, Copy)]
struct View {
    v: Viewport,
    c: Camera,
    left: f32,
    top: f32,
}

impl View {
    fn full(v:Viewport,c:Camera)->Self { Self {v,c,left:0.0,top:0.0} }

    // Only upload a raster covering the moving tracks' visible extent.
    // Include a conservative margin for wide strokes, casing and handles;
    // a segment crossing the view is covered even with both fixes outside.
    fn crop(self, tracks:&[Arc<Track>])->Option<Self> {
        let projection=self.c.projection(self.v);
        let mut bounds:Option<(f64,f64,f64,f64)>=None;
        let mut pad=16.0_f64;
        for track in tracks {
            pad=pad.max(f64::from(track.props.line_width.max(1.0).min(MAX_LINE_WIDTH))/2.0+16.0);
            for p in track.segments.iter().flat_map(|s|&s.points) {
                let Some(world)=project_world(p.lat,p.lon) else {continue;};
                let (x,y)=projection.world_to_screen(world);
                bounds=Some(match bounds {
                    None=>(x,y,x,y),
                    Some((l,t,r,b))=>(l.min(x),t.min(y),r.max(x),b.max(y)),
                });
            }
        }
        let (l,t,r,b)=bounds?;
        let left=(l-pad).floor().max(0.0);
        let top=(t-pad).floor().max(0.0);
        let right=(r+pad).ceil().min(self.v.w);
        let bottom=(b+pad).ceil().min(self.v.h);
        if right<=left || bottom<=top {return None;}
        let Some(v)=Viewport::new(right-left,bottom-top,self.v.dpi) else {return Some(self);};
        let (x,y)=projection.screen_to_world(((left+right)/2.0,(top+bottom)/2.0));
        let Some(c)=Camera::from_xyz(XyzView {x,y,zoom:self.c.zoom}) else {return Some(self);};
        Some(Self {v,c,left:left as f32,top:top as f32})
    }

    fn raster(self,g:&Geometry)->Option<DesktopTile> {
        if !g.available() {return None;}
        let r=Raster::new(self.v);
        let mut pixels=SharedPixelBuffer::<Rgba8Pixel>::new(r.width,r.height);
        g.draw(pixels.make_mut_bytes(),r,self.v,self.c,None,true,false,false);
        Some(DesktopTile {left:self.left,top:self.top,tile_width:self.v.w as f32,
            tile_height:self.v.h as f32,picture:Image::from_rgba8_premultiplied(pixels)})
    }
}

fn mask(track:&Track,selected:&Selection)->VertexMask {
    let count=track.segments.iter().map(|s|s.points.len()).sum::<usize>();
    let rows=track.segments.iter().enumerate().flat_map(|(s,seg)|
        (0..seg.points.len()).map(move |p|(track.id,s,p))).enumerate()
        .filter_map(|(row,key)|selected.points.contains(&key).then_some(row)).collect::<Vec<_>>();
    VertexMask::from_rows(count,rows.len(),rows.into_iter())
}

fn append_markers<'a>(rows:&mut Vec<DesktopTile>,view:View,
    sources:impl IntoIterator<Item=(&'a Arc<Track>,[u8;3],&'a VertexMask)>) {
    let prepared=sources.into_iter().map(|(track,color,mask)|
        (PreparedVertices::new(track),color,mask)).collect::<Vec<_>>();
    for selected in [false,true] {
        let tile=PreparedVertices::render_batch(view.v,view.c,prepared.iter().map(|(p,color,mask)|
            (p,*color,selected.then_some(*mask))));
        if let Some(t)=tile {
            rows.push(DesktopTile {left:t.left+view.left,top:t.top+view.top,
                tile_width:t.tile_width,tile_height:t.tile_height,picture:image_from_raw(&t.picture)});
        }
    }
}

struct Moving {
    draft: Arc<Track>,
    marker_color: [u8;3],
    mask: VertexMask,
}

pub(crate) struct LiveScene {
    view: View,
    // These Slint images remain shared across all frames of this gesture.
    background: Vec<DesktopTile>,
    background_markers: Vec<DesktopTile>,
    moving: Vec<Moving>,
    rows: Vec<DesktopTile>,
    model: Rc<VecModel<DesktopTile>>,
    delta: Option<(f64,f64)>,
}

impl LiveScene {
    pub fn new(tracks:&[Arc<Track>], displayed:&[Arc<Track>], selection:&Selection,
        batch:&VertexMoveBatch,v:Viewport,c:Camera,delta:(f64,f64))->io::Result<Self> {
        let view=View::full(v,c);
        let moving_ids=batch.plans().iter().map(|p|p.source().id).collect::<HashSet<_>>();
        let mut proposed=Selection {tracks:selection.tracks.clone(),waypoints:selection.waypoints.clone(),
            points:selection.points.clone()};
        batch.publish_selection(&mut proposed);
        let unchanged=displayed.iter().filter(|t|!moving_ids.contains(&t.id)).cloned().collect::<Vec<_>>();
        let selected=unchanged.iter().filter(|t|proposed.tracks.contains(&t.id)).cloned().collect::<Vec<_>>();
        let mut background=Vec::new();
        // Keep the normal line styles, fills, palette and selection casing
        // using the proven scene raster API rather than a new path renderer.
        background.extend(view.raster(&Geometry::from_session_objects(&unchanged,&[])?));
        background.extend(view.raster(&Geometry::from_selected_tracks(&selected)?));
        let marker_sources=tracks.iter().filter(|t|t.visible && batch.scope().contains(&t.id)
            && !moving_ids.contains(&t.id)).map(|t|(t,mask(t,&proposed))).collect::<Vec<_>>();
        let mut background_markers=Vec::new();
        append_markers(&mut background_markers,view,marker_sources.iter().map(|(t,m)|(*t,t.props.line_color,m)));
        let moving=batch.plans().iter().map(|plan| {
            let source=plan.source();
            let rendered=displayed.iter().find(|t|t.id==source.id).unwrap_or(source);
            Moving {draft:Arc::new(rendered.as_ref().clone()),marker_color:source.props.line_color,
                mask:mask(source,&proposed)}
        }).collect();
        let mut scene=Self {view,background,background_markers,moving,rows:Vec::new(),
            model:Rc::new(VecModel::default()),delta:None};
        // An out-of-world cursor is not a valid new frame. Fall back to the
        // source position on the first frame; an invalid source selection
        // cannot start a render-only gesture at all.
        if !scene.update(batch,delta)? && !scene.update(batch,(0.0,0.0))? {
            return Err(io::Error::other("invalid vertex coordinates"));
        }
        Ok(scene)
    }

    /// The delta is in logical screen pixels and every proposed coordinate is
    /// resolved from the original source, not the previously sampled frame.
    /// Invalid proposed coordinates leave the last valid frame untouched.
    pub fn update(&mut self,batch:&VertexMoveBatch,delta:(f64,f64))->io::Result<bool> {
        if self.delta==Some(delta) {return Ok(false);}
        let d=(delta.0/self.view.c.world_size(),delta.1/self.view.c.world_size());
        let positions=batch.plans().iter().map(|plan|plan.vertices().map(|key|
            plan.proposed_vertex_coordinates(key,d).map(|p|(key,p))).collect::<Option<Vec<_>>>())
            .collect::<Option<Vec<_>>>();
        let Some(positions)=positions else {return Ok(false);};
        for (moving,positions) in self.moving.iter_mut().zip(positions) {
            let draft=Arc::make_mut(&mut moving.draft);
            for (VertexRef {segment,point,..},(lat,lon)) in positions {
                let p=&mut draft.segments[segment].points[point];
                p.lat=lat;p.lon=lon;
            }
        }
        let drafts=self.moving.iter().map(|m|m.draft.clone()).collect::<Vec<_>>();
        let mut rows=self.background.clone();
        if let Some(view)=self.view.crop(&drafts) {
            // Moving tracks are already selected. Render the original stroke
            // and selected casing in one pass for ordinary lines. The base
            // pass also matters for legacy polygon fills and isolated fixes.
            let needs_base=drafts.iter().any(|t|t.props.poly_type==foxy_core::domain::PolyType::Polygon
                || t.segments.iter().any(|s|s.points.len()<=1
                    || s.points.iter().any(|p|project_world(p.lat,p.lon).is_none())
                    || s.points.windows(2).any(|p|(p[0].lon-p[1].lon).abs()>180.0)));
            if needs_base {rows.extend(view.raster(&Geometry::from_session_objects(&drafts,&[])?));}
            rows.extend(view.raster(&Geometry::from_selected_tracks(&drafts)?));
            rows.extend(self.background_markers.iter().cloned());
            append_markers(&mut rows,view,self.moving.iter().map(|m|(&m.draft,m.marker_color,&m.mask)));
        } else {
            rows.extend(self.background_markers.iter().cloned());
        }
        self.rows=rows;
        self.delta=Some(delta);
        Ok(true)
    }

    pub fn delta(&self)->(f64,f64) {self.delta.unwrap_or((0.0,0.0))}
    pub fn publish(&self,ui:&DesktopWindow) {
        // Keep the repeater and all unchanged image allocations alive.
        replace_rows(&self.model,self.rows.clone());
        ui.set_vertex_live_tiles(self.model.clone().into());
        ui.set_vertex_live_active(true);
    }
    pub fn held(&self)->HeldFrame {
        HeldFrame {rows:ViewRows::new(self.view.v,self.view.c,self.rows.clone()),previous:None}
    }
}

/// Keep the final edited scene on screen until the normal replacement
/// geometry is ready. Pan/zoom reprojects from the captured view, like the
/// existing desktop overlay's retained tiles; it never reveals old geometry.
pub(crate) struct HeldFrame {
    rows: ViewRows,
    previous: Option<(Viewport,Camera)>,
}
impl HeldFrame {
    pub fn publish(&mut self,ui:&DesktopWindow,v:Viewport,c:Camera,force:bool) {
        if force || self.previous!=Some((v,c)) {
            publish(ui,self.rows.reproject(v,c,false));
            self.previous=Some((v,c));
        }
    }
}
fn publish(ui:&DesktopWindow,rows:Vec<DesktopTile>) {
    ui.set_vertex_live_tiles(Rc::new(VecModel::from(rows)).into());
    ui.set_vertex_live_active(true);
}
pub(crate) fn clear(ui:&DesktopWindow) {
    ui.set_vertex_live_active(false);
    ui.set_vertex_live_tiles(Rc::new(VecModel::<DesktopTile>::default()).into());
}

#[cfg(test)]
mod tests {
    use super::*;
    use foxy_core::domain::{TrackPoint,new_drawn_track};

    fn track(id:u64,lat:f64,lons:&[f64])->Arc<Track> {
        Arc::new(new_drawn_track(id,format!("Track {id}"),[255,0,0],lons.iter().map(|&lon|
            TrackPoint {lat,lon,ele:Some(123.0),time:Some(456.0),hdop:None,speed_m_s:None}).collect()))
    }

    #[test]
    fn cropped_view_covers_crossing_edges_and_uses_same_world_projection() {
        let v=Viewport::new(800.0,600.0,1.25).unwrap();
        let c=Camera::from_lat_lon(0.0,0.0,13.0).unwrap();
        let full=View::full(v,c);
        let source=track(1,0.0,&[-0.2,0.2]);
        let cropped=full.crop(std::slice::from_ref(&source)).unwrap();
        assert_eq!(cropped.v.w,v.w);assert!(cropped.v.h<v.h);
        let world=project_world(0.0,0.0).unwrap();
        let a=c.projection(v).world_to_screen(world);
        let b=cropped.c.projection(cropped.v).world_to_screen(world);
        assert!((a.0-b.0-f64::from(cropped.left)).abs()<1e-6);
        assert!((a.1-b.1-f64::from(cropped.top)).abs()<1e-6);
        assert!(full.crop(&[track(2,1.0,&[-0.02,0.02])]).is_none());
    }

    #[test]
    fn group_preview_moves_complete_drafts_and_keeps_source_geometry_immutable() {
        let v=Viewport::new(320.0,240.0,1.0).unwrap();
        let c=Camera::from_lat_lon(0.0,0.0,13.0).unwrap();
        let tracks=vec![track(1,0.0,&[-0.02,0.0,0.02]),track(2,0.005,&[-0.02,0.0,0.02])];
        let mut selection=Selection::default();
        selection.tracks.extend([1,2]);
        selection.points.extend([(1,0,1),(2,0,1)]);
        let batch=VertexMoveBatch::new(&tracks,HashSet::from([1,2]),&selection,
            VertexRef::from((1,0,1)),false, |_|false).unwrap();
        let delta=(10.0,-20.0);
        let mut live=LiveScene::new(&tracks,&tracks,&selection,&batch,v,c,delta).unwrap();
        assert!(live.background.is_empty() && live.background_markers.is_empty());
        assert!(!live.rows.is_empty());
        for (moving,plan) in live.moving.iter().zip(batch.plans()) {
            let committed=batch.prepare(plan,plan.source(),(delta.0/c.world_size(),delta.1/c.world_size())).unwrap();
            assert_eq!(plan.source().segments[0].points[1].lon,0.0);
            for (p,q) in moving.draft.segments[0].points.iter().zip(&committed.segments[0].points) {
                assert_eq!((p.lat,p.lon,p.time,p.ele),(q.lat,q.lon,q.time,q.ele));
            }
        }
        let previous=live.delta();
        assert!(!live.update(&batch,(c.world_size()*2.0,0.0)).unwrap());
        assert_eq!(live.delta(),previous);
        assert!(live.update(&batch,(0.0,0.0)).unwrap());
        for (moving,plan) in live.moving.iter().zip(batch.plans()) {
            assert_eq!(moving.draft.segments[0].points[1].lon,plan.source().segments[0].points[1].lon);
            assert_eq!(moving.draft.segments[0].points[1].lat,plan.source().segments[0].points[1].lat);
        }
        assert_eq!(selection.points,HashSet::from([(1,0,1),(2,0,1)]));
    }

    #[test]
    fn unrelated_tracks_stay_in_the_static_scene_across_frames() {
        let v=Viewport::new(320.0,240.0,1.0).unwrap();
        let c=Camera::from_lat_lon(0.0,0.0,13.0).unwrap();
        let tracks=vec![track(1,0.0,&[-0.02,0.02]),track(2,0.005,&[-0.02,0.02])];
        let mut selection=Selection::default();
        selection.tracks.extend([1,2]);
        let batch=VertexMoveBatch::new(&tracks,HashSet::from([1,2]),&selection,
            VertexRef::from((1,0,1)),false, |_|false).unwrap();
        let mut live=LiveScene::new(&tracks,&tracks,&selection,&batch,v,c,(5.0,5.0)).unwrap();
        assert_eq!(live.moving.len(),1);
        assert_eq!(live.moving[0].draft.id,1);
        assert_eq!(live.background.len(),2); // base + selected casing of track 2
        assert!(!live.background_markers.is_empty());
        assert!(live.update(&batch,(20.0,10.0)).unwrap());
        assert_eq!(live.background.len(),2);
        assert_eq!(tracks[1].segments[0].points[0].lon,-0.02);
        assert_eq!(tracks[0].segments[0].points[1].lon,0.02);
    }
}
