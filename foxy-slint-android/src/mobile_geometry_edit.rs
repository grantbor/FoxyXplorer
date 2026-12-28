//! Touch adapter for editing one selected source object. The live dataset is
//! immutable until the user finishes; source vertex indices, hit tests and
//! domain geometry operations are shared with the desktop.
use crate::{AndroidWindow, DrawLabel, EditMarker, mobile_drawing::coordinates};
use foxy_core::{
    domain::{AreaKind, FileSource, Track, haversine_m, install_area_geometry, recompute_track_stats},
    map::{XyzView, hit::{area_vertices, circle_ring, polygon_ring, hit_polygon_handles,
        hit_circle_handles, PolygonHandleHit, CircleHandleHit, TrackLineIndex, VertexRef},
        xyz::{Camera, Viewport, project_world, project_source_segment, source_run_can_close}},
    selection::Selection,
    tracklist::{VertexMove, TrackListEditCommand, prepare_track_point_edit, prepare_track_point_insert},
};
use foxy_render::{areas, drawing, geometry::Point};
use slint::{Color, ModelRc, VecModel};
use std::{collections::HashSet, rc::Rc, sync::Arc};

const HISTORY_LIMIT: usize = 16;
const HISTORY_BYTES: usize = 32 * 1024 * 1024;
const MAX_VERTICES: usize = 2_000_000;

#[derive(Clone)]
enum Shape {
    Track(Arc<Track>),
    Polygon(Vec<Point>),
    Circle { center: Point, radius: f64 },
}

impl Shape {
    fn bytes(&self) -> usize {
        match self {
            Self::Track(t) => t.segments.allocated_bytes(),
            Self::Polygon(p) => p.capacity().saturating_mul(std::mem::size_of::<Point>()),
            Self::Circle {..} => 0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Handle {
    Track(VertexRef),
    Polygon(usize),
    PolygonCenter,
    CircleCenter,
    CircleEdge,
}

struct Drag {
    before: Shape,
    selected_before: Option<Handle>,
    handle: Handle,
    origin: Point,
    view: Viewport,
    camera: Camera,
    anchor: Option<Point>,
    line: Option<VertexMove>,
    delta: Point,
    inserted: bool,
    changed: bool,
}

pub struct Editor {
    source: Track,
    shape: Shape,
    selected: Option<Handle>,
    drag: Option<Drag>,
    undo: Vec<Shape>,
    index: TrackLineIndex,
    previous: Option<(Viewport, Camera)>,
    declination: Option<(Camera, Option<f64>)>,
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(rows)).into()
}

fn projected(p: Point, v: Viewport, c: Camera) -> Option<Point> {
    Some(c.projection(v).world_to_screen(project_world(p.1,p.0)?))
}

fn shifted(p: Point, delta: Point) -> Option<Point> {
    let (x,y) = project_world(p.1,p.0)?;
    let (lat,lon) = Camera::from_xyz(XyzView { x:x+delta.0, y:y+delta.1, zoom:0.0 })?.lat_lon();
    Some((if delta.0==0.0 {p.0} else {lon}, if delta.1==0.0 {p.1} else {lat}))
}

fn delta(v: Viewport,c: Camera,a: Point,b: Point) -> Point {
    let p=c.projection(v);
    let (x,y)=p.screen_to_world(a);
    let (u,w)=p.screen_to_world(b);
    (u-x,w-y)
}

/// Cache the WMM value across gestures at the same camera; shared by the
/// track and polygon vertex-drag readouts.
fn cached_declination(cache:&mut Option<(Camera,Option<f64>)>,c:Camera)->Option<f64> {
    if cache.as_ref().is_none_or(|(old,_)|*old!=c) {
        let (lat,lon)=c.lat_lon();let (year,ordinal)=foxy_services::calendar::local_today();
        *cache=Some((c,declination::declination_deg(lat,lon,year,ordinal).ok()));
    }
    cache.as_ref().and_then(|(_,d)|*d)
}

fn polygon_center(points:&[Point],v:Viewport,c:Camera)->Option<Point> {
    let projection=c.projection(v);
    let source=project_source_segment(points.iter().map(|&(lon,lat)|(lat,lon)));
    if source.runs.len()!=1 {return None;}
    let run=&source.runs[0].points;
    if !source_run_can_close(run,source.broken) {return None;}
    let (x,y)=run.iter().map(|&p|projection.world_to_screen(p))
        .fold((0.0,0.0),|(x,y),(a,b)|(x+a,y+b));
    Some((x/run.len() as f64,y/run.len() as f64))
}

fn area_label(l:areas::AreaLabel)->DrawLabel {
    let mut text=format!("{}\n{}\n{}",l.name,l.first,l.second);
    if !l.third.is_empty() {text.push_str(&format!("\n{}",l.third));}
    DrawLabel {left:l.left as f32,top:l.top as f32,label_width:l.width as f32,
        label_height:if l.third.is_empty() {60.0} else {78.0},text:text.into(),total:true}
}
fn distance_label(l:drawing::DraftLabel)->DrawLabel {
    DrawLabel {left:l.left as f32,top:l.top as f32,label_width:l.width as f32,
        label_height:l.height as f32,text:l.text.into(),total:l.total}
}

impl Editor {
    pub fn new(source:&Track)->Result<Self,String> {
        if matches!(&source.source,FileSource::Synced{..}) {
            return Err("Защищённый трек FoxySync: сначала создайте копию".into());
        }
        let shape=match &source.area {
            Some(AreaKind::Polygon)=>{
                if source.segments.len()!=1 {return Err("Некорректный многоугольник".into());}
                let p=area_vertices(source);
                if polygon_ring(&p).is_none() || p.iter().any(|&(lon,lat)|project_world(lat,lon).is_none()) {
                    return Err("Некорректный многоугольник".into());
                }
                Shape::Polygon(p)
            }
            Some(AreaKind::Circle{center_lon,center_lat,radius_m})=>{
                if !(1.0..=5_000_000.0).contains(radius_m) || project_world(*center_lat,*center_lon).is_none() {
                    return Err("Некорректная окружность".into());
                }
                Shape::Circle{center:(*center_lon,*center_lat),radius:*radius_m}
            }
            None=>{
                if !source.segments.iter().flat_map(|s|&s.points).any(|p|project_world(p.lat,p.lon).is_some()) {
                    return Err("Нет доступных точек трека".into());
                }
                let mut t=source.clone();
                t.visible=true; // for the shared source hit index, even if the original was hidden
                Shape::Track(Arc::new(t))
            }
        };
        Ok(Self{source:source.clone(),shape,selected:None,drag:None,undo:Vec::new(),
            index:TrackLineIndex::default(),previous:None,declination:None})
    }

    pub fn id(&self)->u64 { self.source.id }
    pub fn source(&self)->&Track { &self.source }
    pub fn hint(&self)->&'static str {
        match &self.shape {
            Shape::Circle {..} => "Перетаскивайте центр или край окружности",
            Shape::Polygon(_) => "Перетаскивайте вершины или центр; касание ребра добавляет вершину",
            Shape::Track(_) => "Перетаскивайте точки; касание ребра добавляет точку",
        }
    }

    pub fn controls(&mut self,ui:&AndroidWindow) {
        self.previous=None;
        ui.set_edit_can_undo(!self.undo.is_empty() && self.drag.is_none());
        ui.set_edit_can_delete(self.drag.is_none() && match (&self.shape,self.selected) {
            (Shape::Track(t),Some(Handle::Track(_)))=>t.cached_points>2,
            (Shape::Polygon(p),Some(Handle::Polygon(_)))=>p.len()>3,
            _=>false,
        });
        ui.set_edit_dragging(self.drag.is_some());
    }

    fn remember(&mut self,before:Shape) {
        self.undo.push(before);
        while self.undo.len()>1 && (self.undo.len()>HISTORY_LIMIT ||
            self.undo.iter().fold(0usize,|sum,s|sum.saturating_add(s.bytes()))>HISTORY_BYTES) {
            self.undo.remove(0);
        }
    }

    /// Capture only real handles. On an edge, insert at the snapped source
    /// location and allow that new vertex to be dragged in the same gesture.
    /// Everything else falls through to normal one-finger pan.
    pub fn press(&mut self,ui:&AndroidWindow,v:Viewport,c:Camera,p:Point)->bool {
        if self.drag.is_some() {self.abort(ui);}
        let before=self.shape.clone();
        let selected_before=self.selected;
        let mut inserted=false;
        let mut line=None;
        let mut anchor=None;
        let projection=c.projection(v);
        let handle=match &mut self.shape {
            Shape::Track(track)=>{
                let ids=HashSet::from([track.id]);
                let tracks=std::slice::from_ref(track);
                let vertex=if let Some(h)=self.index.hit_vertex(tracks,&ids,projection,p).hit {
                    h.vertex
                } else if let Some(hit)=self.index.checked_hit_line(tracks,projection,p) {
                    let Ok((draft, vertex))=prepare_track_point_insert(track,&hit,v) else {
                        self.selected=None;self.controls(ui);return false;
                    };
                    *track=Arc::new(draft);
                    inserted=true;
                    vertex
                } else {self.selected=None;self.controls(ui);return false;};
                match VertexMove::new(track.clone(),&Selection::default(),vertex,false) {
                    Ok(plan)=>line=Some(plan),
                    Err(_)=>{self.shape=before;self.controls(ui);return false;}
                }
                Handle::Track(vertex)
            }
            Shape::Polygon(points)=>{
                let Some(hit)=hit_polygon_handles(points,projection,p,true,true) else {
                    self.selected=None;self.controls(ui);return false;
                };
                match hit {
                    PolygonHandleHit::Center{..}=>Handle::PolygonCenter,
                    PolygonHandleHit::Vertex{point,..}=>{
                        anchor=Some(points[point]);
                        Handle::Polygon(point)
                    }
                    PolygonHandleHit::Edge(edge)=>{
                        if points.len()>=MAX_VERTICES {return false;}
                        let Some(point)=coordinates(v,c,edge.screen_position) else {return false;};
                        let i=edge.start+1;
                        points.insert(i,point);
                        anchor=Some(point);
                        inserted=true;
                        Handle::Polygon(i)
                    }
                }
            }
            Shape::Circle{center,radius}=>{
                let Some(hit)=hit_circle_handles(center.0,center.1,*radius,true,projection,p) else {
                    self.selected=None;self.controls(ui);return false;
                };
                match hit {
                    CircleHandleHit::Center{..}=>Handle::CircleCenter,
                    CircleHandleHit::Edge(_)=>Handle::CircleEdge,
                }
            }
        };
        self.selected=Some(handle);
        self.drag=Some(Drag{before,selected_before,handle,origin:p,view:v,camera:c,anchor,line,
            delta:(0.0,0.0),inserted,changed:inserted});
        self.controls(ui);
        true
    }

    pub fn move_to(&mut self,ui:&AndroidWindow,v:Viewport,c:Camera,p:Point) {
        if self.drag.as_ref().is_some_and(|d| d.view!=v || d.camera!=c) { self.abort(ui);return; }
        let Some(d)=self.drag.as_mut() else {return;};
        let movement=delta(v,c,d.origin,p);
        if movement==d.delta {return;}
        let moved=movement!=(0.0,0.0);
        let valid=match (&mut self.shape,d.handle,&d.before) {
            (Shape::Track(t),Handle::Track(key),_)=>{
                let Some(plan)=d.line.as_ref() else {return;};
                if let Some((lat,lon))=plan.proposed_hit_coordinates(movement) {
                    let point=&mut Arc::make_mut(t).segments[key.segment].points[key.point];
                    point.lat=lat;point.lon=lon;
                    true
                } else {false}
            }
            (Shape::Polygon(points),Handle::Polygon(i),_)=>{
                if let Some(point)=d.anchor.and_then(|a|shifted(a,movement)) {
                    points[i]=point;true
                } else {false}
            }
            (Shape::Polygon(points),Handle::PolygonCenter,Shape::Polygon(original))=>{
                if let Some(next)=original.iter().copied().map(|a|shifted(a,movement)).collect::<Option<Vec<_>>>() {
                    *points=next;true
                } else {false}
            }
            (Shape::Circle{center,..},Handle::CircleCenter,Shape::Circle{center:original,..})=>{
                if let Some(next)=shifted(*original,movement) { *center=next;true } else {false}
            }
            (Shape::Circle{center,radius},Handle::CircleEdge,Shape::Circle{radius:original,..})=>{
                if !moved {*radius=*original;true}
                else if let Some((lon,lat))=coordinates(v,c,p) {
                    let r=haversine_m(center.1,center.0,lat,lon);
                    if r.is_finite() && r>=1.0 {*radius=r.min(5_000_000.0);true} else {false}
                } else {false}
            }
            _=>false,
        };
        if valid {
            d.delta=movement;
            d.changed=d.inserted || moved;
            self.previous=None;
        }
    }

    pub fn release(&mut self,ui:&AndroidWindow,v:Viewport,c:Camera,p:Point,cancel:bool) {
        if cancel || coordinates(v,c,p).is_none() {self.abort(ui);return;}
        self.move_to(ui,v,c,p);
        let Some(d)=self.drag.take() else {return;};
        if !d.changed {
            self.shape=d.before;
        } else {
            // Coordinate-only track changes use the same validated release
            // transaction as the desktop. Preserve timestamps, elevation etc.
            if let Some(plan)=d.line.as_ref() {
                if d.delta!=(0.0,0.0) {
                    match plan.prepare(plan.source(),&Selection::default(),d.delta) {
                        Ok(t)=>self.shape=Shape::Track(Arc::new(t)),
                        Err(_)=>{self.shape=d.before;self.selected=d.selected_before;self.controls(ui);return;}
                    }
                } else {
                    self.shape=Shape::Track(plan.source().clone());
                }
            }
            self.remember(d.before);
        }
        self.controls(ui);
    }

    pub fn abort(&mut self,ui:&AndroidWindow) {
        if let Some(d)=self.drag.take() {
            self.shape=d.before;
            self.selected=d.selected_before;
            self.controls(ui);
        }
    }

    pub fn undo(&mut self,ui:&AndroidWindow) {
        self.abort(ui);
        if let Some(before)=self.undo.pop() {self.shape=before;self.selected=None;self.controls(ui);}
    }

    pub fn delete(&mut self,ui:&AndroidWindow)->Result<(),String> {
        if self.drag.is_some(){return Ok(());}
        let before=self.shape.clone();
        match (&mut self.shape,self.selected) {
            (Shape::Track(track),Some(Handle::Track(key)))=>{
                if track.cached_points<=2 {return Err("Треку нужны минимум две точки".into());}
                let result=prepare_track_point_edit(track,&HashSet::from([(key.segment,key.point)]),
                    TrackListEditCommand::Delete{leave_gap:false}).map_err(|e|format!("Удаление вершины: {e:?}"))?;
                if result.track.cached_points<2 {return Err("Треку нужны минимум две точки".into());}
                *track=Arc::new(result.track);
            }
            (Shape::Polygon(points),Some(Handle::Polygon(i)))=>{
                let mut candidate=points.clone();
                candidate.remove(i);
                if polygon_ring(&candidate).is_none(){return Err("Многоугольнику нужны минимум три разные вершины".into());}
                *points=candidate;
            }
            _=>return Ok(()),
        }
        self.remember(before);self.selected=None;self.controls(ui);Ok(())
    }

    /// Unchanged shapes keep their exact original contour and source metadata.
    pub fn replacement(&self)->Result<Option<Track>,String> {
        if self.drag.is_some(){return Err("Завершите перетаскивание".into());}
        let mut result=self.source.clone();
        match &self.shape {
            Shape::Track(t)=>{
                if t.segments.identity()==self.source.segments.identity(){return Ok(None);}
                result.segments=t.segments.clone();
                recompute_track_stats(&mut result);
            }
            Shape::Polygon(p)=>{
                if *p==area_vertices(&self.source){return Ok(None);}
                let ring=polygon_ring(p).ok_or("Многоугольнику нужны минимум три разные вершины")?;
                install_area_geometry(&mut result,AreaKind::Polygon,ring);
            }
            Shape::Circle{center,radius}=>{
                let kind=AreaKind::Circle{center_lon:center.0,center_lat:center.1,radius_m:*radius};
                if self.source.area.as_ref()==Some(&kind){return Ok(None);}
                let ring=circle_ring(center.0,center.1,*radius);
                if ring.len()<4 || ring.iter().any(|&(lon,lat)|!lon.is_finite()||!lat.is_finite()) {
                    return Err("Не удалось построить окружность".into());
                }
                install_area_geometry(&mut result,kind,ring);
            }
        }
        result.visible=true;
        Ok(Some(result))
    }

    pub fn clear_ui(ui:&AndroidWindow) {
        ui.set_edit_active(false);
        ui.set_edit_can_undo(false);
        ui.set_edit_can_delete(false);
        ui.set_edit_dragging(false);
        ui.set_edit_line("".into());
        ui.set_edit_fill("".into());
        ui.set_edit_markers(model(Vec::<EditMarker>::new()));
        ui.set_edit_labels(model(Vec::<DrawLabel>::new()));
        ui.set_active_tool(0);
    }

    pub fn update(&mut self,ui:&AndroidWindow,v:Viewport,c:Camera) {
        if self.drag.as_ref().is_some_and(|d|d.view!=v||d.camera!=c){self.abort(ui);}
        if self.previous==Some((v,c)){return;}
        self.previous=Some((v,c));
        let [r,g,b]=self.source.props.line_color;
        ui.set_edit_color(Color::from_rgb_u8(r,g,b));
        let [r,g,b]=self.source.props.fill_color;
        ui.set_edit_fill_color(Color::from_argb_u8(42,r,g,b));
        let mut line=String::new();
        let mut fill=String::new();
        let mut markers=Vec::new();
        let mut labels=Vec::new();
        // Many GPS fixes can coincide in one touch-sized cell. Coalesce only
        // display markers, never source hit-testing or saved geometry.
        let mut occupied=HashSet::new();
        let mut marker=|p:Point,kind:i32|{
            if p.0>=-10.0 && p.0<=v.w+10.0 && p.1>=-10.0 && p.1<=v.h+10.0 &&
                (kind!=0 || occupied.insert(((p.0/6.0).floor() as i32,(p.1/6.0).floor() as i32))) {
                markers.push(EditMarker{x:p.0 as f32,y:p.1 as f32,kind});
            }
        };
        match &self.shape {
            Shape::Track(t)=>{
                for (s,segment) in t.segments.iter().enumerate() {
                    let points=segment.points.iter().map(|p|(p.lon,p.lat)).collect::<Vec<_>>();
                    line.push_str(&drawing::freehand_frame(&points,v,c).line);
                    for (i,p) in points.into_iter().enumerate() {
                        if let Some(px)=projected(p,v,c) {
                            let selected=self.selected==Some(Handle::Track(VertexRef{track_id:t.id,segment:s,point:i}));
                            marker(px,if selected{1}else{0});
                        }
                    }
                }
                if let Some(drag)=self.drag.as_ref() {
                    if let Some(plan)=drag.line.as_ref() {
                        let m=drawing::vertex_move_measurements(plan,v,c,(drag.delta.0*c.world_size(),drag.delta.1*c.world_size()),
                            cached_declination(&mut self.declination,c),false);
                        labels.extend(m.labels.into_iter().map(distance_label));
                        line.push_str(&m.line);
                    }
                }
            }
            Shape::Polygon(p)=>{
                if let Some(ring)=polygon_ring(p) {
                    let f=areas::contour_frame(&ring,v,c);
                    line=f.outline;fill=f.fill;
                } else {line=drawing::freehand_frame(p,v,c).line;}
                for (i,&point) in p.iter().enumerate(){
                    if let Some(px)=projected(point,v,c){marker(px,if self.selected==Some(Handle::Polygon(i)){1}else{0});}
                }
                if let Some(center)=polygon_center(p,v,c){marker(center,2);}
                // Both bearings on the two incident edges of the dragged
                // vertex, the same shared readout as the desktop editor.
                if let (Some(Handle::Polygon(i)),Some(_))=(self.selected,self.drag.as_ref()) {
                    let decl=cached_declination(&mut self.declination,c);
                    labels.extend(drawing::polygon_edit_labels(p,Some(i),v,c,decl,false).into_iter().map(distance_label));
                }
                labels.extend(areas::PolygonMeasurement::new(p,true).and_then(|m|m.label(&self.source.name,v,c,false,true)).map(area_label));
            }
            Shape::Circle{center,radius}=>{
                let f=areas::circle_frame(*center,*radius,v,c);
                line=f.outline;fill=f.fill;
                if let Some(px)=f.center{marker(px,2);}
                labels.extend(areas::circle_label(&self.source.name,*center,*radius,v,c,false,true).map(area_label));
            }
        }
        // Selected and centre handles remain visible over coincident fixes.
        markers.sort_by_key(|m|m.kind);
        ui.set_edit_line(line.into());
        ui.set_edit_fill(fill.into());
        ui.set_edit_markers(model(markers));
        ui.set_edit_labels(model(labels));
    }
}

#[cfg(test)]
mod tests {
    use foxy_core::domain::TrackPoint;
    use super::*;
    use foxy_core::domain::{new_area_track,new_drawn_track};

    #[test]
    fn unchanged_area_preserves_exact_source() {
        let ring=polygon_ring(&[(83.0,55.0),(83.01,55.0),(83.01,55.01)]).unwrap();
        let source=new_area_track(7,"Полигон".into(),AreaKind::Polygon,ring);
        let mut editor=Editor::new(&source).unwrap();
        assert!(editor.replacement().unwrap().is_none());
        let Shape::Polygon(points)=&mut editor.shape else {panic!("polygon expected")};
        points[1]=(83.02,55.0);
        let result=editor.replacement().unwrap().unwrap();
        assert_eq!(result.id,source.id);
        assert_eq!(result.name,source.name);
        assert_eq!(result.props.line_color,source.props.line_color);
        assert_eq!(source.segments[0].points[1].lon,83.01);
        assert_eq!(result.segments[0].points.last().unwrap().lon,result.segments[0].points[0].lon);
    }

    #[test]
    fn coordinate_edit_leaves_receiver_fields_and_segments_intact() {
        let p=|lon|TrackPoint{lon,lat:55.0,ele:Some(12.0),time:Some(3.0),
            hdop:Some(0.9),speed_m_s:Some(5.0)};
        let source=new_drawn_track(8,"Трек".into(),[10,20,30],vec![p(83.0),p(83.01)]);
        let mut editor=Editor::new(&source).unwrap();
        let Shape::Track(track)=&mut editor.shape else {panic!("track expected")};
        Arc::make_mut(track).segments[0].points[0].lat=55.01;
        let result=editor.replacement().unwrap().unwrap();
        assert_eq!(source.segments[0].points[0].lat,55.0);
        let new=&result.segments[0].points[0];
        assert_eq!(new.lat,55.01);
        assert_eq!(new.ele,Some(12.0));
        assert_eq!(new.time,Some(3.0));
        assert_eq!(new.hdop,Some(0.9));
        assert_eq!(new.speed_m_s,Some(5.0));
    }
}
