//! New and edited Areas use transient drafts. Creation has no ID until
//! commit; editing keeps the original live Track unchanged until commit.
use crate::{DesktopWindow,DesktopAreaInfo,DesktopDraftMarker,DesktopDraftLabel,desktop_properties::TrackEdit};
use foxy_core::{domain::{AreaKind,Track,haversine_m},map::{hit::{area_vertices,circle_ring,hit_circle_edge,hit_polygon_handles,polygon_ring,PolygonHandleHit,AREA_HANDLE_RADIUS_PX},xyz::{Camera,Viewport,project_world}}};
use foxy_render::{areas::{self,AreaLabel,PolygonMeasurement},geometry::Point};
use slint::{ModelRc,VecModel};
use std::{collections::{HashMap,HashSet},rc::Rc,sync::{Arc,Weak}};

#[derive(Debug,Clone,Copy,PartialEq)]
pub(crate) struct CircleDraft {
    pub center: Point, // longitude, latitude
    pub radius_m: f64,
    pub fixed: bool,
    drag_start: Option<f64>,
    center_drag: Option<(Point,Point,Viewport,Camera)>,
}

impl CircleDraft {
    pub fn new(center:Point)->Option<Self> {
        project_world(center.1,center.0)?;
        Some(Self {center,radius_m:0.0,fixed:false,drag_start:None,center_drag:None})
    }

    pub fn from_track(track:&Track)->Option<Self> {
        let AreaKind::Circle {center_lon,center_lat,radius_m}=track.area.as_ref()? else {return None;};
        let mut draft=Self::new((*center_lon,*center_lat))?;
        if !(1.0..=5_000_000.0).contains(radius_m) {return None;}
        draft.radius_m=*radius_m;draft.fixed=true;
        Some(draft)
    }

    pub fn center_hit(&self,v:Viewport,c:Camera,pointer:Point)->bool {
        project_world(self.center.1,self.center.0).is_some_and(|world| {
            let p=c.projection(v).world_to_screen(world);
            (p.0-pointer.0).hypot(p.1-pointer.1)<=AREA_HANDLE_RADIUS_PX
        })
    }

    // Center wins over the rim for small circles, as in Iced. Preserve
    // the grab offset rather than snapping the center to the mouse.
    pub fn start_edit_drag(&mut self,v:Viewport,c:Camera,pointer:Point)->bool {
        if !self.fixed || self.drag_start.is_some() || self.center_drag.is_some() {return false;}
        if self.center_hit(v,c,pointer) {
            self.center_drag=Some((self.center,pointer,v,c));true
        } else {self.start_edge_drag(v,c,pointer)}
    }

    pub fn drag_to(&mut self,v:Viewport,c:Camera,pointer:Point,geo:Point) {
        if let Some((before,origin,old_v,old_c))=self.center_drag {
            if v!=old_v || c!=old_c {self.abort_drag();return;}
            if origin==pointer {self.center=before;return;}
            let Some(world)=project_world(before.1,before.0) else {return;};
            let p=c.projection(v).world_to_screen(world);
            if let Some((lat,lon))=crate::desktop_context::map_coordinates(v,c,
                (p.0+pointer.0-origin.0,p.1+pointer.1-origin.1)) {self.center=(lon,lat);}
        } else {self.pointer_moved(geo);}
    }

    fn radius_to(&self,point:Point)->Option<f64> {
        project_world(point.1,point.0)?;
        let radius=haversine_m(self.center.1,self.center.0,point.1,point.0);
        radius.is_finite().then(||radius.clamp(0.0,5_000_000.0))
    }

    pub fn pointer_moved(&mut self,point:Point) {
        if !self.fixed || self.drag_start.is_some() {
            if let Some(radius)=self.radius_to(point) {self.radius_m=radius;}
        }
    }

    /// Second press locks the geographic radius, not the current screen
    /// size. Leave a sub-metre draft live rather than locking an empty ring.
    pub fn lock(&mut self,point:Point)->bool {
        if self.fixed {return false;}
        let Some(radius)=self.radius_to(point) else {return false;};
        self.radius_m=radius;
        self.fixed=radius>=1.0;
        self.fixed
    }

    pub fn edge(&self,v:Viewport,c:Camera,pointer:Point)->Option<Point> {
        if !self.fixed || self.drag_start.is_some() || self.center_drag.is_some() {return None;}
        hit_circle_edge(self.center.0,self.center.1,self.radius_m,c.projection(v),pointer).map(|h|h.screen_position)
    }

    pub fn start_edge_drag(&mut self,v:Viewport,c:Camera,pointer:Point)->bool {
        if self.edge(v,c,pointer).is_none() {return false;}
        self.drag_start=Some(self.radius_m);
        true
    }

    pub fn release(&mut self) {
        self.center_drag=None;
        // Do not trap a fixed draft at radius zero if the edge was dragged
        // to the centre. Restore the last valid locked radius in that case.
        if let Some(before)=self.drag_start.take() {
            if self.radius_m<1.0 {self.radius_m=before;}
        }
    }

    pub fn abort_drag(&mut self) {
        if let Some((before,_,_,_))=self.center_drag.take() {self.center=before;}
        if let Some(before)=self.drag_start.take() {self.radius_m=before;}
    }

    pub fn prepared(&self)->Option<(AreaKind,Vec<Point>)> {
        if !self.fixed || self.drag_start.is_some() || self.center_drag.is_some() || !(1.0..=5_000_000.0).contains(&self.radius_m) {return None;}
        project_world(self.center.1,self.center.0)?;
        let ring=circle_ring(self.center.0,self.center.1,self.radius_m);
        if ring.len()<4 || ring.iter().any(|&(lon,lat)|!lon.is_finite()||!lat.is_finite()) {return None;}
        Some((AreaKind::Circle {center_lon:self.center.0,center_lat:self.center.1,radius_m:self.radius_m},ring))
    }
}

/// A saved polygon has a closed contour but exposes only its actual vertices.
/// Each captured drag remembers its pre-press geometry (including before an
/// insertion), so a lost grab cannot accidentally commit an inserted vertex.
#[derive(Debug)]
pub(crate) struct PolygonEditDraft {
    pub points: Vec<Point>,
    revision: u64,
    drag: Option<PolygonDrag>,
}

#[derive(Debug)]
struct PolygonDrag {
    before: Vec<Point>,
    vertex: Option<usize>, // None = translate all vertices by the center handle
    initial: Option<Point>,
    origin: Point,
    view: Viewport,
    camera: Camera,
}

impl PolygonEditDraft {
    pub fn from_track(track:&Track)->Option<Self> {
        // Do not silently drop additional segments of a malformed imported Area.
        if !matches!(&track.area,Some(AreaKind::Polygon)) || track.segments.len()!=1 {return None;}
        let points=area_vertices(track);
        if points.iter().any(|&(lon,lat)|project_world(lat,lon).is_none()) {return None;}
        polygon_ring(&points)?;
        Some(Self {points,revision:0,drag:None})
    }

    pub fn dragged_vertex(&self)->Option<usize> {self.drag.as_ref().and_then(|d|d.vertex)}

    /// Center wins without modifiers; Ctrl deletes a vertex and Shift inserts
    /// on the actual source edge only when no vertex was hit, like Iced.
    /// Err is the minimum-three-vertices guard; true captures a drag.
    pub fn press(&mut self,v:Viewport,c:Camera,pointer:Point,ctrl:bool,shift:bool)->Result<bool,()> {
        if self.drag.is_some() {return Ok(false);}
        let Some(hit)=hit_polygon_handles(&self.points,c.projection(v),pointer,!ctrl&&!shift,shift) else {return Ok(false);};
        let before=self.points.clone();
        let vertex=match hit {
            PolygonHandleHit::Center {..}=>None,
            PolygonHandleHit::Vertex {point,..} if ctrl=>{
                let mut candidate=before;
                candidate.remove(point);
                if polygon_ring(&candidate).is_none() {return Err(());}
                self.points=candidate;self.revision=self.revision.wrapping_add(1);
                return Ok(false);
            }
            PolygonHandleHit::Vertex {point,..}=>Some(point),
            PolygonHandleHit::Edge(edge)=>{
                let Some((lat,lon))=crate::desktop_context::map_coordinates(v,c,edge.screen_position) else {return Ok(false);};
                let i=edge.start+1;self.points.insert(i,(lon,lat));
                self.revision=self.revision.wrapping_add(1);Some(i)
            }
        };
        let initial=vertex.map(|i|self.points[i]);
        self.drag=Some(PolygonDrag {before,vertex,initial,origin:pointer,view:v,camera:c});
        Ok(true)
    }

    pub fn cancel_if_view_changed(&mut self,v:Viewport,c:Camera) {
        if self.drag.as_ref().is_some_and(|d|d.view!=v || d.camera!=c) {self.abort_drag();}
    }

    pub fn drag_to(&mut self,v:Viewport,c:Camera,pointer:Point) {
        self.cancel_if_view_changed(v,c);
        let Some(drag)=self.drag.as_ref() else {return;};
        if let Some(i)=drag.vertex {
            let next=if pointer==drag.origin {drag.initial} else {
                crate::desktop_context::map_coordinates(v,c,pointer).map(|(lat,lon)|(lon,lat))
            };
            if let Some(next)=next.filter(|p|*p!=self.points[i]) {
                self.points[i]=next;self.revision=self.revision.wrapping_add(1);
            }
        } else {
            let projection=c.projection(v);
            let dx=pointer.0-drag.origin.0;let dy=pointer.1-drag.origin.1;
            // Translate from the original captured geometry, not rounded
            // successive positions. Validate every vertex before publication.
            let next=if pointer==drag.origin {Some(drag.before.clone())} else {
                drag.before.iter().map(|&(lon,lat)| {
                    let p=projection.world_to_screen(project_world(lat,lon)?);
                    crate::desktop_context::map_coordinates(v,c,(p.0+dx,p.1+dy)).map(|(lat,lon)|(lon,lat))
                }).collect::<Option<Vec<_>>>()
            };
            if let Some(next)=next.filter(|p|p!=&self.points) {
                self.points=next;self.revision=self.revision.wrapping_add(1);
            }
        }
    }

    pub fn release(&mut self) {self.drag=None;}
    pub fn abort_drag(&mut self) {
        if let Some(drag)=self.drag.take() {
            self.points=drag.before;self.revision=self.revision.wrapping_add(1);
        }
    }
    pub fn prepared(&self)->Option<Vec<Point>> {
        if self.drag.is_some() || self.points.iter().any(|&(lon,lat)|project_world(lat,lon).is_none()) {return None;}
        polygon_ring(&self.points)
    }
}

pub(crate) fn editable_area(track:&Track)->bool {
    match &track.area {
        Some(AreaKind::Circle{..})=>CircleDraft::from_track(track).is_some(),
        Some(AreaKind::Polygon)=>PolygonEditDraft::from_track(track).is_some(),
        None=>false,
    }
}

pub(crate) fn circle_name(id:u64,english:bool)->String {
    format!("{} {id}",if english {"Circle"} else {"Окружность"})
}

pub(crate) fn polygon_name(id:u64,english:bool)->String {
    format!("{} {id}",if english {"Polygon"} else {"Многоугольник"})
}

fn label_model(labels:&[AreaLabel])->ModelRc<DesktopAreaInfo> {
    let rows=labels.iter().map(|l|DesktopAreaInfo {left:l.left as f32,top:l.top as f32,label_width:l.width as f32,
        name:l.name.as_str().into(),first:l.first.as_str().into(),second:l.second.as_str().into(),
        third:l.third.as_str().into()}).collect::<Vec<_>>();
    Rc::new(VecModel::from(rows)).into()
}

#[derive(Default)]
pub(crate) struct Layer {
    draft_key:Option<(CircleDraft,Viewport,Camera,Option<Point>,u64,bool)>,
    polygon_edit_key:Option<(u64,Option<usize>,Viewport,Camera,u64,bool)>,
    polygon_key:Option<(usize,Viewport,Camera,Option<Point>,u64,bool)>,
    polygon_declination:Option<(Camera,Option<f64>)>,
    polygon_measurements:HashMap<u64,(Weak<Track>,Option<PolygonMeasurement>)>,
    labels:Vec<AreaLabel>,
}

impl Layer {
    pub fn clear_draft(&mut self,ui:&DesktopWindow) {
        self.clear_circle(ui);self.clear_polygon(ui);
    }

    pub fn clear_circle(&mut self,ui:&DesktopWindow) {
        self.draft_key=None;self.polygon_edit_key=None;
        ui.set_area_vertex_markers(Rc::new(VecModel::<DesktopDraftMarker>::default()).into());
        ui.set_area_edge_labels(crate::desktop_drawing::label_model(Vec::new()));
        ui.set_circle_active(false);
        ui.set_circle_line("".into());ui.set_circle_fill("".into());
        ui.set_circle_markers(Rc::new(VecModel::<DesktopDraftMarker>::default()).into());
        ui.set_circle_hints(Rc::new(VecModel::<DesktopDraftLabel>::default()).into());
        ui.set_circle_labels(label_model(&[]));
    }

    pub fn clear_polygon(&mut self,ui:&DesktopWindow) {
        self.polygon_key=None;self.polygon_declination=None;
        ui.set_polygon_active(false);
        ui.set_polygon_line("".into());ui.set_polygon_pending("".into());
        ui.set_polygon_markers(Rc::new(VecModel::<DesktopDraftMarker>::default()).into());
        ui.set_polygon_edge_labels(crate::desktop_drawing::label_model(Vec::new()));
        ui.set_polygon_labels(label_model(&[]));
    }

    pub fn clear(&mut self,ui:&DesktopWindow) {
        self.clear_draft(ui);self.labels.clear();self.polygon_measurements.clear();ui.set_area_labels(label_model(&[]));
        ui.set_area_center_markers(Rc::new(VecModel::<DesktopDraftMarker>::default()).into());
    }

    // A replacement vertex can restore the old length before the next frame.
    pub fn invalidate_polygon(&mut self) {
        self.polygon_key = None;
    }

    pub fn update_polygon(&mut self,ui:&DesktopWindow,points:&[Point],id:u64,v:Viewport,c:Camera,cursor:Option<Point>) {
        let english=ui.get_english();
        let key=(points.len(),v,c,cursor,id,english);
        if self.polygon_key==Some(key) {return;}
        self.polygon_key=Some(key);
        if self.polygon_declination.as_ref().is_none_or(|(old,_)|*old!=c) {
            let (lat,lon)=c.lat_lon();let (year,ordinal)=foxy_services::calendar::local_today();
            self.polygon_declination=Some((c,declination::declination_deg(lat,lon,year,ordinal).ok()));
        }
        let frame=foxy_render::drawing::polygon_outline_frame(points,v,c,cursor,
            self.polygon_declination.and_then(|(_,d)|d),english);
        ui.set_polygon_line(frame.line.into());ui.set_polygon_pending(frame.pending.into());
        let markers=frame.markers.iter().map(|&(x,y)|DesktopDraftMarker {x:x as f32,y:y as f32}).collect::<Vec<_>>();
        ui.set_polygon_markers(Rc::new(VecModel::from(markers)).into());
        ui.set_polygon_edge_labels(crate::desktop_drawing::label_model(frame.labels));
        let labels=PolygonMeasurement::new(points,false)
            .and_then(|m|m.label(&polygon_name(id,english),v,c,english,true)).into_iter().collect::<Vec<_>>();
        ui.set_polygon_labels(label_model(&labels));ui.set_polygon_active(true);
    }

    pub fn update_draft(&mut self,ui:&DesktopWindow,draft:CircleDraft,id:u64,source:Option<&Track>,v:Viewport,c:Camera,cursor:Option<Point>) {
        let english=ui.get_english();
        let cursor=if draft.fixed {cursor} else {None};
        let key=(draft,v,c,cursor,id,english);
        if self.draft_key==Some(key) {return;}
        self.draft_key=Some(key);
        let frame=if let Some(source)=source {
            areas::styled_circle_frame(draft.center,draft.radius_m,v,c,source.props.line_style.dash_pattern(),source.props.line_width)
        } else {areas::circle_frame(draft.center,draft.radius_m,v,c)};
        Self::closed_style(ui,source);
        ui.set_circle_line(frame.outline.into());ui.set_circle_fill(frame.fill.into());
        let mut markers=Vec::new();let mut hints=Vec::new();
        if let Some((x,y))=frame.center {markers.push(DesktopDraftMarker {x:x as f32,y:y as f32});}
        if let Some((x,y))=cursor.filter(|&p|source.is_none() || !draft.center_hit(v,c,p)).and_then(|p|draft.edge(v,c,p)) {
            markers.push(DesktopDraftMarker {x:x as f32,y:y as f32});
            let text=if english {"drag to resize"} else {"можно перетаскивать"};
            let width=(text.chars().count() as f64*7.3+16.0).min((v.w-10.0).max(0.0));
            let left=(x+14.0).clamp(5.0,(v.w-width-5.0).max(5.0));
            let top=(if y+33.0>v.h {y-31.0} else {y+10.0}).clamp(5.0,(v.h-24.0).max(5.0));
            hints.push(DesktopDraftLabel {left:left as f32,top:top as f32,label_width:width as f32,
                label_height:24.0,text:text.into(),total:false});
        }
        ui.set_circle_markers(Rc::new(VecModel::from(markers)).into());
        ui.set_circle_hints(Rc::new(VecModel::from(hints)).into());
        let name=source.map_or_else(||circle_name(id,english),|t|t.name.clone());
        let labels=areas::circle_label(&name,draft.center,draft.radius_m,v,c,english,true).into_iter().collect::<Vec<_>>();
        ui.set_circle_labels(label_model(&labels));
        ui.set_circle_active(true);
    }

    fn closed_style(ui:&DesktopWindow,source:Option<&Track>) {
        let color=source.map_or([0x2a,0x7f,0xff],|t|t.props.line_color);
        let fill=source.map_or(color,|t|t.props.fill_color);
        let alpha=source.map_or(31,|t|(t.props.fill_type.opacity()*255.0).round() as u8);
        ui.set_circle_color(slint::Color::from_rgb_u8(color[0],color[1],color[2]));
        ui.set_circle_fill_color(slint::Color::from_argb_u8(alpha,fill[0],fill[1],fill[2]));
        ui.set_circle_width(source.map_or(2.2,|t|t.props.line_width.max(1.0).min(foxy_render::scene::MAX_LINE_WIDTH)));
    }

    /// Closed saved-area preview shares the circle contour/fill overlay;
    /// the open polygon creation layer remains independent. Revision tracks
    /// moves as well as insertions/deletions, not just vertex count.
    pub fn update_polygon_edit(&mut self,ui:&DesktopWindow,draft:&PolygonEditDraft,source:&Track,v:Viewport,c:Camera) {
        let english=ui.get_english();let vertex=draft.dragged_vertex();
        let key=(draft.revision,vertex,v,c,source.id,english);
        if self.polygon_edit_key==Some(key) {return;}
        self.polygon_edit_key=Some(key);
        Self::closed_style(ui,Some(source));
        let mut ring=draft.points.clone();if let Some(&first)=ring.first() {ring.push(first);}
        let frame=areas::styled_contour_frame(&ring,v,c,source.props.line_style.dash_pattern(),source.props.line_width);
        ui.set_circle_line(frame.outline.into());ui.set_circle_fill(frame.fill.into());
        let projection=c.projection(v);
        let marker=|(x,y):Point|DesktopDraftMarker {x:x as f32,y:y as f32};
        let visible=|(x,y):Point|x>=-5.0&&x<=v.w+5.0&&y>=-5.0&&y<=v.h+5.0;
        let vertices=draft.points.iter().filter_map(|&(lon,lat)|project_world(lat,lon))
            .map(|p|projection.world_to_screen(p)).filter(|&p|visible(p)).map(marker).collect::<Vec<_>>();
        ui.set_area_vertex_markers(Rc::new(VecModel::from(vertices)).into());
        let measurement=PolygonMeasurement::new(&draft.points,true);
        let center=measurement.map(|m|projection.world_to_screen(m.center_world)).filter(|&p|visible(p))
            .map(marker).into_iter().collect::<Vec<_>>();
        ui.set_circle_markers(Rc::new(VecModel::from(center)).into());
        ui.set_circle_hints(Rc::new(VecModel::<DesktopDraftLabel>::default()).into());
        let labels=measurement.and_then(|m|m.label(&source.name,v,c,english,true)).into_iter().collect::<Vec<_>>();
        ui.set_circle_labels(label_model(&labels));
        if vertex.is_some() && self.polygon_declination.as_ref().is_none_or(|(old,_)|*old!=c) {
            let (lat,lon)=c.lat_lon();let (year,ordinal)=foxy_services::calendar::local_today();
            self.polygon_declination=Some((c,declination::declination_deg(lat,lon,year,ordinal).ok()));
        }
        let edges=foxy_render::drawing::polygon_edit_labels(&draft.points,vertex,v,c,
            self.polygon_declination.and_then(|(_,d)|d),english);
        ui.set_area_edge_labels(crate::desktop_drawing::label_model(edges));
        ui.set_circle_active(true);
    }

    fn polygon_measurement(&mut self,track:&Arc<Track>)->Option<PolygonMeasurement> {
        let entry=self.polygon_measurements.entry(track.id).or_insert_with(||(Weak::new(),None));
        if !entry.0.upgrade().is_some_and(|old|Arc::ptr_eq(&old,track)) {
            *entry=(Arc::downgrade(track),PolygonMeasurement::new(&area_vertices(track),true));
        }
        entry.1
    }

    pub fn update_labels(&mut self,ui:&DesktopWindow,tracks:&[Arc<Track>],edit:Option<&TrackEdit>,area_edit_id:Option<u64>,v:Viewport,c:Camera) {
        let mut labels=Vec::new();let mut centers=Vec::new();let mut used=HashSet::new();
        if ui.get_show_area_labels() {
            let english=ui.get_english();
            for track in tracks.iter().filter(|t|t.visible && Some(t.id)!=area_edit_id) {
                let t=edit.filter(|e|e.id()==track.id).map_or(track,|e|e.render_track());
                let label=match &t.area {
                    Some(AreaKind::Circle {center_lon,center_lat,radius_m})=>
                        areas::circle_label(&t.name,(*center_lon,*center_lat),*radius_m,v,c,english,false),
                    Some(AreaKind::Polygon)=>{
                        used.insert(track.id);
                        // Track properties only change the plaque name/style;
                        // the underlying coordinates belong to this Arc.
                        self.polygon_measurement(track).and_then(|m|m.label(&t.name,v,c,english,false))
                    }
                    None=>None,
                };
                if let Some(label)=label {
                    // Circle centers get a map marker while the plaque layer
                    // is enabled (the plaque itself proves on-screen focus).
                    if let Some(AreaKind::Circle{center_lon,center_lat,..})=&t.area {
                        if let Some(p)=project_world(*center_lat,*center_lon)
                            .map(|p|c.projection(v).world_to_screen(p))
                            .filter(|&(x,y)|x>=0.0&&x<=v.w&&y>=0.0&&y<=v.h) {
                            centers.push(DesktopDraftMarker{x:p.0 as f32,y:p.1 as f32});
                        }
                    }
                    labels.push(label);
                }
            }
        }
        self.polygon_measurements.retain(|id,_|used.contains(id));
        if labels!=self.labels {
            ui.set_area_labels(label_model(&labels));
            ui.set_area_center_markers(Rc::new(VecModel::from(centers)).into());
            self.labels=labels;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn polygon_fixture()->(PolygonEditDraft,Viewport,Camera) {
        let v=Viewport::new(800.0,600.0,2.0).unwrap();
        let c=Camera::from_lat_lon(0.0,0.0,13.0).unwrap();
        let a=(-0.03,-0.03);let b=(0.03,-0.03);let d=(0.03,0.03);let e=(-0.03,0.03);
        let track=foxy_core::domain::new_area_track(7,"Polygon".into(),AreaKind::Polygon,vec![a,b,d,e,a]);
        (PolygonEditDraft::from_track(&track).unwrap(),v,c)
    }

    fn screen(v:Viewport,c:Camera,(lon,lat):Point)->Point {
        c.projection(v).world_to_screen(project_world(lat,lon).unwrap())
    }

    #[test]
    fn polygon_center_is_the_only_body_handle_and_translation_is_atomic() {
        let (mut d,v,c)=polygon_fixture();let before=d.points.clone();
        assert_eq!(d.press(v,c,(440.0,340.0),false,false),Ok(false));
        let start=(403.0,304.0);let end=(453.0,284.0);
        assert_eq!(d.press(v,c,start,false,false),Ok(true));
        assert!(d.dragged_vertex().is_none());assert!(d.prepared().is_none());
        d.drag_to(v,c,end);
        for (&a,&b) in before.iter().zip(&d.points) {
            let a=screen(v,c,a);let b=screen(v,c,b);
            assert!((b.0-a.0-50.0).abs()<1e-6 && (b.1-a.1+20.0).abs()<1e-6);
        }
        let moved=d.points.clone();d.drag_to(v,c,(1e20,1e20));assert_eq!(d.points,moved);
        d.drag_to(v,c,start);assert_eq!(d.points,before);
        d.drag_to(v,c,end);d.abort_drag();assert_eq!(d.points,before);
        assert!(d.prepared().is_some());
    }

    #[test]
    fn polygon_shift_insert_closing_edge_and_cancel_or_remove_keep_valid_ring() {
        let (mut d,v,c)=polygon_fixture();let before=d.points.clone();
        let a=screen(v,c,before[3]);let b=screen(v,c,before[0]);
        let mid=((a.0+b.0)/2.0,(a.1+b.1)/2.0);
        assert_eq!(d.press(v,c,mid,false,false),Ok(false));
        assert_eq!(d.press(v,c,mid,false,true),Ok(true));
        assert_eq!(d.dragged_vertex(),Some(4));assert_eq!(d.points.len(),5);
        let p=screen(v,c,d.points[4]);assert!((p.0-mid.0).hypot(p.1-mid.1)<1e-6);
        d.drag_to(v,c,(mid.0-25.0,mid.1));d.abort_drag();assert_eq!(d.points,before);
        assert_eq!(d.press(v,c,mid,false,true),Ok(true));d.release();
        let ring=d.prepared().unwrap();assert_eq!(ring.len(),6);assert_eq!(ring.first(),ring.last());
        assert_eq!(d.press(v,c,mid,true,false),Ok(false));assert_eq!(d.points,before);
        assert_eq!(d.press(v,c,screen(v,c,before[0]),true,false),Ok(false));
        assert_eq!(d.points.len(),3);let triangle=d.points.clone();
        assert_eq!(d.press(v,c,screen(v,c,triangle[0]),true,false),Err(()));assert_eq!(d.points,triangle);
    }

    #[test]
    fn polygon_vertex_move_preserves_other_fixes_and_aborts_on_camera_change() {
        let (mut d,v,c)=polygon_fixture();let before=d.points.clone();
        let start=screen(v,c,before[0]);let end=(start.0+25.0,start.1-20.0);
        assert_eq!(d.press(v,c,start,false,false),Ok(true));assert_eq!(d.dragged_vertex(),Some(0));
        d.drag_to(v,c,end);assert_ne!(d.points[0],before[0]);assert_eq!(d.points[1..],before[1..]);
        let changed=Camera::from_lat_lon(0.0,0.0,14.0).unwrap();
        d.drag_to(v,changed,end);assert_eq!(d.points,before);
        assert_eq!(d.press(v,c,start,false,false),Ok(true));d.drag_to(v,c,end);d.release();
        let ring=d.prepared().unwrap();assert_eq!(ring[1..4],before[1..]);assert_eq!(ring[0],ring[4]);
    }

    #[test]
    fn circle_center_drag_preserves_radius_and_grab_offset_and_can_abort() {
        let v=Viewport::new(800.0,600.0,2.0).unwrap();
        let c=Camera::from_lat_lon(55.0,82.0,14.0).unwrap();
        let mut d=CircleDraft::new((82.0,55.0)).unwrap();
        d.radius_m=1000.0;d.fixed=true;
        let before=d;
        let start=(403.0,304.0);let end=(453.0,284.0);
        assert!(d.start_edit_drag(v,c,start));assert!(d.prepared().is_none());
        d.drag_to(v,c,end,(82.0,55.0));
        let screen=c.projection(v).world_to_screen(project_world(d.center.1,d.center.0).unwrap());
        assert!((screen.0-450.0).abs()<1e-6 && (screen.1-280.0).abs()<1e-6);
        assert_eq!(d.radius_m,before.radius_m);
        d.abort_drag();assert_eq!(d,before);
        assert!(d.start_edit_drag(v,c,start));d.drag_to(v,c,end,(82.0,55.0));
        d.drag_to(v,c,start,(82.0,55.0));d.release();assert_eq!(d,before);
        assert!(d.start_edit_drag(v,c,start));d.drag_to(v,c,end,(82.0,55.0));d.release();
        assert_ne!(d.center,before.center);assert_eq!(d.radius_m,before.radius_m);assert!(d.prepared().is_some());
    }
    #[test]
    fn saved_polygon_measurements_are_cached_only_for_the_current_source() {
        let mut layer=Layer::default();
        let a=(0.0,0.0);let b=(0.01,0.0);let c=(0.01,0.01);
        let mut track=Arc::new(foxy_core::domain::new_area_track(7,"Polygon 7".into(),AreaKind::Polygon,vec![a,b,c,a]));
        let first=layer.polygon_measurement(&track).unwrap();
        assert_eq!(layer.polygon_measurement(&track),Some(first));
        assert_eq!(Arc::strong_count(&track),1);
        foxy_core::domain::install_area_geometry(Arc::make_mut(&mut track),AreaKind::Polygon,vec![a,b,(0.01,0.02),a]);
        let second=layer.polygon_measurement(&track).unwrap();
        assert!(second.area_m2>first.area_m2);assert!(second.length_m>first.length_m);
        assert_eq!(layer.polygon_measurement(&track),Some(second));
    }

    #[test]
    fn circle_locks_geographic_radius_and_only_edge_drag_changes_it() {
        let v=Viewport::new(800.0,600.0,2.0).unwrap();
        let c=Camera::from_lat_lon(0.0,0.0,13.0).unwrap();
        let mut d=CircleDraft::new((0.0,0.0)).unwrap();
        d.pointer_moved((0.01,0.0));
        assert!(d.prepared().is_none());
        assert!(d.lock((0.01,0.0)));let initial=d.radius_m;
        d.pointer_moved((0.02,0.0));assert_eq!(initial,d.radius_m);
        assert!(!d.start_edge_drag(v,c,(400.0,300.0)));
        let ring=circle_ring(0.0,0.0,initial);let p=ring[0];
        let screen=c.projection(v).world_to_screen(project_world(p.1,p.0).unwrap());
        assert!(d.start_edge_drag(v,c,screen));
        d.pointer_moved((0.02,0.0));assert!(d.radius_m>initial);
        assert!(d.prepared().is_none());d.abort_drag();assert_eq!(d.radius_m,initial);
        assert!(d.start_edge_drag(v,c,screen));d.pointer_moved((0.02,0.0));d.release();
        assert!(d.prepared().is_some() && d.radius_m>initial);
    }
    #[test]
    fn radius_limits_and_cancelled_edge_drag_do_not_create_empty_circle() {
        assert!(CircleDraft::new((f64::NAN,0.0)).is_none());
        let mut d=CircleDraft::new((0.0,0.0)).unwrap();
        assert!(!d.lock((0.0,0.0)));assert!(d.prepared().is_none());
        assert!(d.lock((90.0,0.0)));assert_eq!(d.radius_m,5_000_000.0);
        d.drag_start=Some(d.radius_m);d.pointer_moved((0.0,0.0));d.release();
        assert_eq!(d.radius_m,5_000_000.0);assert!(d.prepared().is_some());
    }
}
