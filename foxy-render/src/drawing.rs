//! Display-only projection of unfinished point-by-point and freehand tracks. SVG path
//! commands are GUI-neutral. No session objects, hit indices, or tiles are
//! rebuilt for a cursor preview, and clipping never changes source fixes.
use std::fmt::Write;
use foxy_core::{domain::haversine_m, map::{true_bearing, XyzView, xyz::{Camera,Viewport,project_world}}};
use crate::geometry::{Point,clip_grid_edge};

#[derive(Default)]
pub struct DraftFrame {
    pub line: String,
    pub pending: String,
    pub markers: Vec<Point>,
    pub labels: Vec<DraftLabel>,
}

pub struct DraftLabel {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
    pub text: String,
    pub total: bool,
}

fn near_view(p: Point, v: Viewport, pad: f64) -> bool {
    p.0 >= -pad && p.0 <= v.w + pad && p.1 >= -pad && p.1 <= v.h + pad
}

fn line(out: &mut String, a: Point, b: Point) {
    let _ = write!(out,"M {:.3} {:.3} L {:.3} {:.3} ", a.0,a.1,b.0,b.1);
}

fn distance_text(distance: f64, english: bool) -> String {
    if distance >= 1000.0 { format!("{:.2} {}",distance/1000.0,if english {"km"} else {"км"}) }
    else { format!("{distance:.0} {}",if english {"m"} else {"м"}) }
}

/// Shared "mag./true " vs "маг./ист." prefixes for both-bearing readouts.
fn bearing_prefixes(english: bool) -> (&'static str, &'static str) {
    if english {("mag.","true ")} else {("маг.","ист.")}
}

fn edge_text(a: Point, b: Point, distance: f64, declination: Option<f64>, english: bool) -> String {
    use foxy_core::map::{magnetic_from_true,normalize_bearing};
    let mut text = distance_text(distance,english);
    // Both bearings one after another; the true bearing needs no declination,
    // so it is shown even when the WMM value is unavailable (magnetic: —).
    let true_deg = normalize_bearing(true_bearing(a.1,a.0,b.1,b.0));
    let (mag_prefix,true_prefix)=bearing_prefixes(english);
    match declination.filter(|d| d.is_finite()) {
        Some(d)=>{let _=write!(text,", {mag_prefix}{:.0}°, {true_prefix}{:.0}°",
            magnetic_from_true(true_deg,d),true_deg);}
        None=>{let _=write!(text,", {mag_prefix}—°, {true_prefix}{:.0}°",true_deg);}
    }
    text
}

fn label(text: String, center: Point, v: Viewport, total: bool, clamp: bool) -> DraftLabel {
    let height = if total {28.0} else {21.0};
    let width = ((text.chars().count() as f64 * if total {9.0} else {7.5}) + 16.0).min(v.w.max(1.0));
    let mut left = center.0-width/2.0;
    let mut top = center.1-height/2.0;
    if clamp {
        left=left.clamp(0.0,(v.w-width).max(0.0));
        top=top.clamp(0.0,(v.h-height).max(0.0));
    }
    DraftLabel { left,top,width,height,text,total }
}

/// Iced's 9/6 logical-pixel pending dash. Clip before stepping along the
/// pattern: zooming far away from the last fix must not emit millions of dashes.
fn pending_path(out: &mut String, a: Point, b: Point, v: Viewport) {
    let len = (b.0-a.0).hypot(b.1-a.1);
    if len < 1.0 || !len.is_finite() { return; }
    let Some((start,end,_,_)) = clip_grid_edge(a,b,v) else {return;};
    let offset=(start.0-a.0).hypot(start.1-a.1);
    let visible=(end.0-start.0).hypot(end.1-start.1);
    let dir=((b.0-a.0)/len,(b.1-a.1)/len);
    let mut cursor=-(offset.rem_euclid(15.0));
    let at=|s:f64|(start.0+dir.0*s,start.1+dir.1*s);
    while cursor < visible {
        let lo=cursor.max(0.0); let hi=(cursor+9.0).min(visible);
        if hi>lo {line(out,at(lo),at(hi));}
        cursor+=15.0;
    }
}

/// Source fixes are (longitude, latitude). Fixed measurements and total use
/// the same haversine and magnetic bearing conventions as Iced. The total
/// excludes the pending edge; an unavailable declination is not treated as 0.
pub fn frame(points: &[Point], v: Viewport, c: Camera, cursor: Option<Point>,
    declination: Option<f64>, english: bool) -> DraftFrame {
    frame_impl(points,v,c,cursor,declination,english,true,false)
}

/// The legacy Freehand preview is only a solid path, without markers,
/// pending edge or measurements. Skip geodesic work for dense raw strokes.
pub fn freehand_frame(points:&[Point],v:Viewport,c:Camera)->DraftFrame {
    frame_impl(points,v,c,None,None,false,false,false)
}

/// A new polygon is an open ruler until Enter. Its separate summary plaque
/// reports length and area; do not emit the ordinary track total label.
pub fn polygon_outline_frame(points:&[Point],v:Viewport,c:Camera,cursor:Option<Point>,
    declination:Option<f64>,english:bool)->DraftFrame {
    frame_impl(points,v,c,cursor,declination,english,true,true)
}

/// Closed Area editor: only the two incident edges of the dragged vertex,
/// including the wraparound edge. Match the accepted outgoing bearing rule
/// of the track vertex editor (D6.7a.2), not the direction of the ring.
pub fn polygon_edit_labels(points:&[Point],vertex:Option<usize>,v:Viewport,c:Camera,
    declination:Option<f64>,english:bool)->Vec<DraftLabel> {
    let mut labels=Vec::new();
    let Some(i)=vertex.filter(|&i|i<points.len() && points.len()>=3) else {return labels;};
    let Some(d)=declination.filter(|d|d.is_finite()) else {return labels;};
    use foxy_core::map::{magnetic_from_true,normalize_bearing};
    let a=points[i];let projection=c.projection(v);
    let Some(a_px)=project_world(a.1,a.0).map(|p|projection.world_to_screen(p)) else {return labels;};
    for j in [(i+points.len()-1)%points.len(),(i+1)%points.len()] {
        let b=points[j];if (a.0-b.0).abs()>180.0 {continue;}
        let Some(b_px)=project_world(b.1,b.0).map(|p|projection.world_to_screen(p)) else {continue;};
        let mid=((a_px.0+b_px.0)/2.0,(a_px.1+b_px.1)/2.0);
        if (a_px.0-b_px.0).hypot(a_px.1-b_px.1)<=1.0 || !near_view(mid,v,0.0) {continue;}
        let distance=haversine_m(a.1,a.0,b.1,b.0);let bearing=true_bearing(a.1,a.0,b.1,b.0);
        if !distance.is_finite() || distance<0.001 || !bearing.is_finite() {continue;}
        let true_deg=normalize_bearing(bearing);
        let (mag_prefix,true_prefix)=bearing_prefixes(english);
        let text=format!("{} · {mag_prefix}{:.0}°, {true_prefix}{:.0}°",
            distance_text(distance,english),magnetic_from_true(true_deg,d),true_deg);
        labels.push(label(text,(mid.0,mid.1-14.5),v,false,false));
    }
    labels
}

fn frame_impl(points:&[Point],v:Viewport,c:Camera,cursor:Option<Point>,
    declination:Option<f64>,english:bool,measurements:bool,polygon:bool)->DraftFrame {
    let mut out=DraftFrame::default();
    if points.is_empty() {return out;}
    let projection=c.projection(v);
    let screen: Vec<_>=points.iter().map(|&(lon,lat)|project_world(lat,lon)
        .map(|p|projection.world_to_screen(p))).collect();
    let mut total=0.0;
    let mut joined=false;
    for (i,pair) in screen.windows(2).enumerate() {
        let a=points[i]; let b=points[i+1];
        let d=if measurements {haversine_m(a.1,a.0,b.1,b.0)} else {0.0};
        total+=d;
        // Match the committed scene: no invented chord across the date line.
        if (a.0-b.0).abs()>180.0 {joined=false;continue;}
        if let [Some(a_px),Some(b_px)] = pair {
            if let Some((start,end,starts,ends))=clip_grid_edge(*a_px,*b_px,v) {
                if joined && starts {let _=write!(out.line,"L {:.3} {:.3} ",end.0,end.1);}
                else {line(&mut out.line,start,end);}
                joined=ends;
            } else {joined=false;}
            let mid=((a_px.0+b_px.0)/2.0,(a_px.1+b_px.1)/2.0-14.5);
            if measurements && (!polygon || (d>=0.001 && declination.is_some_and(f64::is_finite))) && (a_px.0-b_px.0).hypot(a_px.1-b_px.1)>40.0 && near_view(mid,v,32.0) {
                out.labels.push(label(edge_text(a,b,d,declination,english),mid,v,false,false));
            }
        } else {joined=false;}
    }
    if !measurements {return out;}
    out.markers=screen.iter().flatten().copied().filter(|&p|near_view(p,v,7.0)).collect();
    if let Some(last)=screen.last().copied().flatten() {
        if !polygon && near_view(last,v,64.0) {
            out.labels.push(label(format!("{} {}",if english {"Length"} else {"Длина"},distance_text(total,english)),
                (last.0,last.1+29.0),v,true,false));
        }
        if let Some(cursor)=cursor.filter(|&p|near_view(p,v,0.0)) {
            let (x,y)=projection.screen_to_world(cursor);
            if let Some(at)=Camera::from_xyz(XyzView{x,y,zoom:c.zoom}) {
                let a=*points.last().unwrap();
                let (lat,lon)=at.lat_lon(); let b=(lon,lat);
                if (a.0-b.0).abs()>180.0 {return out;}
                pending_path(&mut out.pending,last,cursor,v);
                let d=haversine_m(a.1,a.0,b.1,b.0);
                if (last.0-cursor.0).hypot(last.1-cursor.1)>=12.0
                    && (!polygon || (d>=0.001 && declination.is_some_and(f64::is_finite))) {
                    out.labels.push(label(edge_text(a,b,d,declination,english),
                        ((last.0+cursor.0)/2.0,(last.1+cursor.1)/2.0),v,false,true));
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edited_polygon_labels_only_incident_edges_and_bearings_start_at_dragged_fix() {
        let v=Viewport::new(800.0,600.0,2.0).unwrap();
        let c=Camera::from_lat_lon(0.0,0.0,13.0).unwrap();
        let points=[(0.0,0.0),(0.02,0.0),(0.02,0.02),(0.0,0.02)];
        assert!(polygon_edit_labels(&points,None,v,c,Some(10.0),true).is_empty());
        let labels=polygon_edit_labels(&points,Some(0),v,c,Some(10.0),true);
        assert_eq!(labels.len(),2);
        assert!(labels[0].text.ends_with("mag.350°, true 0°"));assert!(labels[1].text.ends_with("mag.80°, true 90°"));
        assert!(polygon_edit_labels(&points,Some(0),v,c,None,true).is_empty());
        let broken=[(179.99,0.0),(-179.99,0.0),(179.99,0.02)];
        let c=Camera::from_lat_lon(0.0,179.99,13.0).unwrap();
        assert_eq!(polygon_edit_labels(&broken,Some(0),v,c,Some(0.0),true).len(),1);
    }

    #[test]
    fn polygon_preview_is_open_and_pending_measurements_do_not_close_it() {
        let v=Viewport::new(800.0,600.0,1.25).unwrap();
        let c=Camera::from_lat_lon(0.0,0.0,18.0).unwrap();
        let p=c.projection(v);
        let coords=|x,y| {let (x,y)=p.screen_to_world((x,y));
            let (lat,lon)=Camera::from_xyz(XyzView{x,y,zoom:c.zoom}).unwrap().lat_lon();(lon,lat)};
        let pts=[coords(100.0,200.0),coords(300.0,200.0),coords(300.0,400.0)];
        let a=polygon_outline_frame(&pts,v,c,None,Some(10.0),true);
        let b=polygon_outline_frame(&pts,v,c,Some((500.0,400.0)),Some(10.0),true);
        assert_eq!(a.line,freehand_frame(&pts,v,c).line);
        assert_eq!(a.line,b.line);assert_eq!(a.markers,b.markers);
        assert_eq!(a.markers.len(),3);assert_eq!(a.labels.len(),2);
        assert!(a.labels.iter().all(|l|!l.total));
        assert!(a.labels.iter().any(|l|l.text.ends_with("mag.80°, true 90°")));
        assert_eq!(b.labels.len(),3);assert!(!b.pending.is_empty());
        let missing=polygon_outline_frame(&pts,v,c,Some((500.0,400.0)),None,true);
        assert_eq!(missing.line,b.line);assert_eq!(missing.pending,b.pending);
        assert!(missing.labels.is_empty());
    }

    #[test]
    fn draft_uses_logical_pixels_and_pending_does_not_change_total() {
        let v=Viewport::new(800.0,600.0,1.25).unwrap();
        let c=Camera::from_lat_lon(55.0,83.0,18.0).unwrap();
        let p=c.projection(v);
        let coords=|x,y| {let (x,y)=p.screen_to_world((x,y));
            let (lat,lon)=Camera::from_xyz(XyzView{x,y,zoom:c.zoom}).unwrap().lat_lon();(lon,lat)};
        let pts=[coords(100.0,200.0),coords(300.0,200.0)];
        let a=frame(&pts,v,c,None,Some(10.0),true);
        let b=frame(&pts,v,c,Some((500.0,200.0)),Some(10.0),true);
        assert_eq!(a.line,b.line); assert_eq!(a.markers,b.markers);
        assert_eq!(a.labels.iter().find(|l|l.total).unwrap().text,b.labels.iter().find(|l|l.total).unwrap().text);
        assert!(a.labels.iter().any(|l|l.text.ends_with("mag.80°, true 90°")));
        assert!(a.pending.is_empty()); assert!(!b.pending.is_empty());
        assert_eq!(b.labels.len(),a.labels.len()+1);
    }
    #[test]
    fn freehand_preview_keeps_only_the_clipped_solid_path() {
        let v=Viewport::new(800.0,600.0,1.25).unwrap();
        let c=Camera::from_lat_lon(0.0,0.0,12.0).unwrap();
        let points=[(-0.02,0.0),(0.0,0.01),(0.02,0.0)];
        let line=frame(&points,v,c,None,Some(0.0),true);
        let free=freehand_frame(&points,v,c);
        assert!(!free.line.is_empty()); assert_eq!(free.line,line.line);
        assert!(free.pending.is_empty() && free.markers.is_empty() && free.labels.is_empty());
        assert!(freehand_frame(&points[..1],v,c).line.is_empty());
    }
    #[test]
    fn draft_does_not_invent_date_line_chord() {
        let v=Viewport::new(800.0,600.0,1.0).unwrap();
        let c=Camera::from_lat_lon(0.0,0.0,0.0).unwrap();
        let points=[(179.0,0.0),(-179.0,0.0)];
        let f=frame(&points,v,c,None,None,true);
        assert!(f.line.is_empty()); assert_eq!(f.markers.len(),2);
    }
    #[test]
    fn far_offscreen_pending_path_is_clipped_before_dashing() {
        let v=Viewport::new(800.0,600.0,1.0).unwrap();
        let mut out=String::new();
        pending_path(&mut out,(-1.0e8,300.0),(400.0,300.0),v);
        assert!(!out.is_empty() && out.len()<4096);
    }
}

/// A bounded vector preview of a coordinate-only move. The original raster
/// stays visible until commit; these incident edges and diamonds show the
/// proposed positions without rebuilding the scene or changing the source.
/// Build once per gesture, then translate only this small display sample.
pub const MOVE_PREVIEW_LIMIT: usize = 2048;

pub struct VertexMovePreview {
    points: Vec<Point>,
    edges: Vec<((Point,bool),(Point,bool))>,
    viewport: Viewport,
    world_size: f64,
}

impl VertexMovePreview {
    pub fn new(plan:&foxy_core::tracklist::VertexMove, v:Viewport, c:Camera)->Self {
        Self::new_batch(std::slice::from_ref(plan),v,c)
    }
    /// A global preview limit across tracks, always starting with the hit.
    pub fn new_batch(plans:&[foxy_core::tracklist::VertexMove],v:Viewport,c:Camera)->Self {
        use foxy_core::{domain::PolyType,map::hit::VertexRef};
        let projection=c.projection(v);
        let mut points=Vec::new(); let mut edges=Vec::new();
        let mut remaining=MOVE_PREVIEW_LIMIT;
        for plan in plans {
            let t=plan.source();
            let project=|key:VertexRef| {let p=key.resolve(t)?;
                Some(projection.world_to_screen(project_world(p.lat,p.lon)?))};
            let mut seen=std::collections::HashSet::new();
            for vertex in plan.vertices().take(remaining) {
                remaining-=1;
                let Some(point)=project(vertex) else {continue;}; points.push(point);
                let len=t.segments[vertex.segment].points.len();
                let prev=vertex.point.checked_sub(1).or_else(||
                    (t.props.poly_type==PolyType::Polygon && len>=3).then_some(len-1));
                let next=if vertex.point+1<len {Some(vertex.point+1)} else if t.props.poly_type==PolyType::Polygon && len>=3 {Some(0)} else {None};
                for i in [prev,next].into_iter().flatten() {
                    let other=VertexRef{point:i,..vertex};
                    let pair=(vertex.segment,vertex.point.min(i),vertex.point.max(i));
                    if !seen.insert(pair) {continue;}
                    if let Some(q)=project(other) {edges.push(((point,true),(q,plan.contains(other))));}
                }
            }
            if remaining==0 {break;}
        }
        Self{points,edges,viewport:v,world_size:c.world_size()}
    }
    /// Return path commands in logical pixels; clip far edges and avoid
    /// emitting a separate GUI object for each selected source vertex.
    pub fn frame(&self, delta:Point)->(String,String) {
        let mut lines=String::new(); let mut markers=String::new();
        if !delta.0.is_finite() || !delta.1.is_finite() {return (lines,markers);}
        let translate=|(p,moved):(Point,bool)| if moved {(p.0+delta.0,p.1+delta.1)} else {p};
        for &(a,b) in &self.edges {
            let (a,b)=(translate(a),translate(b));
            if (a.0-b.0).abs()>self.world_size/2.0 {continue;}
            if let Some((a,b,_,_))=clip_grid_edge(a,b,self.viewport) {line(&mut lines,a,b);}
        }
        for &p in &self.points {
            let (x,y)=translate((p,true));
            if near_view((x,y),self.viewport,8.0) {
                let _=write!(markers,"M {:.3} {:.3} L {:.3} {:.3} L {:.3} {:.3} L {:.3} {:.3} Z ",
                    x,y-6.0,x+6.0,y,x,y+6.0,x-6.0,y);
            }
        }
        (lines,markers)
    }
}

/// Iced's single-vertex drag readout, distinct from the ordinary move
/// preview. At most two labels and two highlighted edges per gesture.
#[derive(Default)]
pub struct VertexMoveMeasurements {
    pub line: String,
    pub labels: Vec<DraftLabel>,
}

/// Measure the proposed incident edges, with both bearings starting at the
/// moved fix, never across segment breaks or the date line. Delta is in
/// logical pixels at the captured camera; use the same full-precision fix
/// as the commit.
pub fn vertex_move_measurements(plan:&foxy_core::tracklist::VertexMove,
    v:Viewport,c:Camera,delta:Point,declination:Option<f64>,english:bool)->VertexMoveMeasurements {
    let mut out=VertexMoveMeasurements::default();
    if plan.len()!=1 {return out;}
    let Some(d)=declination.filter(|d|d.is_finite()) else {return out;};
    use foxy_core::map::{magnetic_from_true,normalize_bearing};
    let (mag_prefix,true_prefix)=bearing_prefixes(english);
    let hit=plan.hit();
    let Some((lat,lon))=plan.proposed_hit_coordinates((delta.0/c.world_size(),delta.1/c.world_size())) else {return out;};
    let moved=(lon,lat);
    let points=&plan.source().segments[hit.segment].points;
    let projection=c.projection(v);
    let previous=hit.point.checked_sub(1).and_then(|i|points.get(i));
    let next=points.get(hit.point+1);
    for (neighbor,incoming) in [(previous,true),(next,false)] {
        let Some(p)=neighbor else {continue;};
        let neighbor=(p.lon,p.lat);
        // Keep the original edge orientation for distance, clipping and
        // label placement. Only the displayed bearing changes direction.
        let (from,to)=if incoming {(neighbor,moved)} else {(moved,neighbor)};
        if (from.0-to.0).abs()>180.0 {continue;}
        let (Some(a),Some(b))=(project_world(from.1,from.0),project_world(to.1,to.0)) else {continue;};
        let (a,b)=(projection.world_to_screen(a),projection.world_to_screen(b));
        let (dx,dy)=(b.0-a.0,b.1-a.1);
        let len=dx.hypot(dy);
        if !len.is_finite() || len<1.0 {continue;}
        if crate::geometry::clip_edge(a,b,v,0.0).is_none() {continue;}
        let distance=haversine_m(from.1,from.0,to.1,to.0);
        let bearing=true_bearing(moved.1,moved.0,neighbor.1,neighbor.0);
        if !distance.is_finite() || distance<0.001 || !bearing.is_finite() {continue;}
        let true_deg=normalize_bearing(bearing);
        let text=format!("{} · {mag_prefix}{:.0}°, {true_prefix}{:.0}°",
            distance_text(distance,english),magnetic_from_true(true_deg,d),true_deg);
        let Some((start,end,_,_))=clip_grid_edge(a,b,v) else {continue;};
        line(&mut out.line,start,end);
        // Same side offset, label height and margin as the Iced overlay.
        let width=(text.chars().count() as f64*7.4+16.0).min(v.w);
        let height=23.0_f64.min(v.h);
        let center=((a.0+b.0)/2.0-dy/len*20.0,(a.1+b.1)/2.0+dx/len*20.0);
        let clamp=|value:f64,size:f64,extent:f64| {
            if extent>=size+8.0 {value.clamp(size/2.0+4.0,extent-size/2.0-4.0)} else {extent/2.0}
        };
        out.labels.push(DraftLabel{left:clamp(center.0,width,v.w)-width/2.0,
            top:clamp(center.1,height,v.h)-height/2.0,width,height,text,total:false});
    }
    out
}

#[cfg(test)]
mod move_preview_tests {
    use super::*;
    use foxy_core::{domain::{TrackPoint,new_drawn_track},map::{hit::VertexRef,normalize_bearing},
        selection::Selection,tracklist::VertexMove};
    use std::sync::Arc;

    #[test]
    fn move_preview_translates_only_selected_ends_in_logical_pixels() {
        let c=Camera::from_lat_lon(0.0,0.0,14.0).unwrap();
        let v=Viewport::new(800.0,600.0,2.0).unwrap();
        let projection=c.projection(v);
        let point=|x,y| {let (wx,wy)=projection.screen_to_world((x,y));
            let (lat,lon)=Camera::from_xyz(XyzView{x:wx,y:wy,zoom:c.zoom}).unwrap().lat_lon();
            TrackPoint{lat,lon,ele:None,time:None,hdop:None,speed_m_s:None}};
        let t=Arc::new(new_drawn_track(1,"preview".into(),[0,0,0],vec![point(200.0,300.0),point(400.0,300.0),point(600.0,300.0)]));
        let mut s=Selection::default(); s.points.extend([(1,0,1),(1,0,2)]);
        let plan=VertexMove::new(t.clone(),&s,VertexRef::from((1,0,1)),false).unwrap();
        let preview=VertexMovePreview::new(&plan,v,c);
        let (lines,markers)=preview.frame((20.0,-30.0));
        assert!(lines.contains("420.000 270.000") && lines.contains("620.000 270.000") && lines.contains("200.000 300.000"));
        assert_eq!(markers.matches(" Z ").count(),2);
        assert_eq!(s.points.len(),2);
        assert!(plan.matches_source(&t));
    }

    fn measurement_point(lon:f64,lat:f64)->TrackPoint {
        TrackPoint{lat,lon,ele:None,time:None,hdop:None,speed_m_s:None}
    }

    #[test]
    fn single_move_measurements_point_from_moved_fix_to_both_neighbors() {
        let c=Camera::from_lat_lon(0.0,0.0,15.0).unwrap();
        let v=Viewport::new(800.0,600.0,2.0).unwrap();
        let t=Arc::new(new_drawn_track(1,"measure".into(),[0,0,0],vec![
            measurement_point(-0.01,0.0),measurement_point(0.0,0.0),measurement_point(0.01,0.0)]));
        let s=Selection::default();
        let plan=VertexMove::new(t.clone(),&s,VertexRef::from((1,0,1)),false).unwrap();
        let start=vertex_move_measurements(&plan,v,c,(0.0,0.0),Some(10.0),true);
        assert_eq!(start.labels.iter().map(|l|l.text.as_str()).collect::<Vec<_>>(),
            vec!["1.11 km · mag.260°, true 270°","1.11 km · mag.80°, true 90°"]);
        let delta=(20.0,-100.0);
        let frame=vertex_move_measurements(&plan,v,c,delta,Some(10.0),true);
        assert_eq!(frame.labels.len(),2);
        assert_eq!(frame.line.matches("M ").count(),2);
        // Compare both readouts against the source fixes the release path
        // would actually install, not the rounded SVG or clipped endpoints.
        let result=plan.prepare(&t,&s,(delta.0/c.world_size(),delta.1/c.world_size())).unwrap();
        let fixes=&result.segments[0].points;
        let moved=&fixes[1];
        let expected=[&fixes[0],&fixes[2]].into_iter().map(|neighbor| {
            let distance=haversine_m(moved.lat,moved.lon,neighbor.lat,neighbor.lon);
            let true_deg=normalize_bearing(true_bearing(moved.lat,moved.lon,neighbor.lat,neighbor.lon));
            let azimuth=(true_deg-10.0).rem_euclid(360.0);
            format!("{} · mag.{azimuth:.0}°, true {true_deg:.0}°",distance_text(distance,true))
        }).collect::<Vec<_>>();
        assert_eq!(frame.labels.iter().map(|l|l.text.clone()).collect::<Vec<_>>(),expected);
        assert_ne!(frame.labels[0].text,frame.labels[1].text);
        assert!(frame.labels.iter().all(|l| l.left>=0.0 && l.top>=0.0 && l.left+l.width<=v.w && l.top+l.height<=v.h));
        assert_eq!(t.segments[0].points[1].lat,0.0);
        assert!(s.points.is_empty());
        let normal_dpi=Viewport::new(v.w,v.h,1.0).unwrap();
        let normal=vertex_move_measurements(&plan,normal_dpi,c,delta,Some(10.0),true);
        assert_eq!(frame.line,normal.line);
        assert_eq!(frame.labels.iter().map(|l|l.text.as_str()).collect::<Vec<_>>(),
            normal.labels.iter().map(|l|l.text.as_str()).collect::<Vec<_>>());
    }

    #[test]
    fn single_move_measurements_stop_at_segment_boundaries() {
        use foxy_core::domain::TrackSegment;
        let c=Camera::from_lat_lon(0.0,0.0,15.0).unwrap();
        let v=Viewport::new(800.0,600.0,1.0).unwrap();
        let mut t=new_drawn_track(1,"segments".into(),[0,0,0],vec![
            measurement_point(-0.01,0.0),measurement_point(0.0,0.0)]);
        t.segments.push(TrackSegment{points:vec![measurement_point(0.005,0.0),measurement_point(0.01,0.0)]});
        t.segments.push(TrackSegment{points:vec![measurement_point(0.0,0.01)]});
        foxy_core::domain::recompute_track_stats(&mut t);
        let t=Arc::new(t); let s=Selection::default();
        for (seg,pt,count) in [(0,0,1),(0,1,1),(1,0,1),(1,1,1),(2,0,0)] {
            let plan=VertexMove::new(t.clone(),&s,VertexRef::from((1,seg,pt)),false).unwrap();
            let frame=vertex_move_measurements(&plan,v,c,(0.0,-20.0),Some(0.0),false);
            assert_eq!(frame.labels.len(),count);
            assert_eq!(frame.line.matches("M ").count(),count);
        }
        let plan=VertexMove::new(t.clone(),&s,VertexRef::from((1,1,0)),false).unwrap();
        let frame=vertex_move_measurements(&plan,v,c,(0.0,0.0),Some(0.0),false);
        assert_eq!(frame.labels[0].text,"556 м · маг.90°, ист.90°");
        let plan=VertexMove::new(t.clone(),&s,VertexRef::from((1,1,1)),false).unwrap();
        let frame=vertex_move_measurements(&plan,v,c,(0.0,0.0),Some(0.0),false);
        assert_eq!(frame.labels[0].text,"556 м · маг.270°, ист.270°");
    }

    #[test]
    fn reverse_bearing_is_recomputed_not_rotated_by_180_degrees() {
        let c=Camera::from_lat_lon(60.0,0.0,4.0).unwrap();
        let v=Viewport::new(800.0,600.0,1.0).unwrap();
        let t=Arc::new(new_drawn_track(1,"measure".into(),[0,0,0],vec![
            measurement_point(-10.0,60.0),measurement_point(10.0,60.0)]));
        let s=Selection::default();
        let plan=VertexMove::new(t.clone(),&s,VertexRef::from((1,0,1)),false).unwrap();
        let frame=vertex_move_measurements(&plan,v,c,(0.0,0.0),Some(0.0),true);
        assert_eq!(frame.labels.len(),1);
        // At latitude 60 the initial westward bearing is about 279 degrees,
        // not 180 degrees plus the initial eastward bearing (about 81).
        assert!(frame.labels[0].text.ends_with("mag.279°, true 279°"));
    }

    #[test]
    fn move_measurements_skip_groups_invalid_offscreen_and_coincident_edges() {
        let c=Camera::from_lat_lon(0.0,0.0,15.0).unwrap();
        let v=Viewport::new(800.0,600.0,1.0).unwrap();
        let t=Arc::new(new_drawn_track(1,"measure".into(),[0,0,0],vec![
            measurement_point(0.0,0.0),measurement_point(0.0,0.0),measurement_point(0.01,0.0)]));
        let mut s=Selection::default();
        let hit=VertexRef::from((1,0,0));
        let plan=VertexMove::new(t.clone(),&s,hit,false).unwrap();
        let empty=|frame:VertexMoveMeasurements| {assert!(frame.labels.is_empty() && frame.line.is_empty());};
        empty(vertex_move_measurements(&plan,v,c,(0.0,0.0),Some(0.0),true));
        empty(vertex_move_measurements(&plan,v,c,(0.5,0.0),Some(0.0),true));
        empty(vertex_move_measurements(&plan,v,c,(20.0,0.0),None,true));
        empty(vertex_move_measurements(&plan,v,c,(f64::NAN,0.0),Some(0.0),true));
        empty(vertex_move_measurements(&plan,v,c,(c.world_size(),0.0),Some(0.0),true));
        let other_camera=Camera::from_lat_lon(1.0,0.0,15.0).unwrap();
        empty(vertex_move_measurements(&plan,v,other_camera,(20.0,0.0),Some(0.0),true));
        s.points.extend([(1,0,0),(1,0,2)]);
        let group=VertexMove::new(t.clone(),&s,hit,false).unwrap();
        empty(vertex_move_measurements(&group,v,c,(20.0,0.0),Some(0.0),true));
        // The supported XYZ renderer must not introduce a chord through the
        // entire world to label an antimeridian crossing.
        let cross=Arc::new(new_drawn_track(2,"cross".into(),[0,0,0],vec![
            measurement_point(179.0,0.0),measurement_point(-179.0,0.0)]));
        let cross_plan=VertexMove::new(cross,&Selection::default(),VertexRef::from((2,0,0)),false).unwrap();
        let world=Camera::from_lat_lon(0.0,0.0,0.0).unwrap();
        empty(vertex_move_measurements(&cross_plan,v,world,(0.0,0.0),Some(0.0),true));
    }

    #[test]
    fn batch_preview_limits_total_points_and_keeps_each_source_edges_separate() {
        let c=Camera::from_lat_lon(0.0,0.0,14.0).unwrap();let v=Viewport::new(800.0,600.0,1.0).unwrap();
        let p=TrackPoint{lat:0.0,lon:0.0,ele:None,time:None,hdop:None,speed_m_s:None};
        let n=MOVE_PREVIEW_LIMIT/2+100;
        let a=Arc::new(new_drawn_track(1,"a".into(),[0,0,0],vec![p.clone();n]));
        let b=Arc::new(new_drawn_track(2,"b".into(),[10,20,30],vec![p;n]));
        let mut s=Selection::default();s.points.extend((0..n).flat_map(|i|[(1,0,i),(2,0,i)]));
        let plans=[VertexMove::new(a,&s,VertexRef::from((1,0,0)),false).unwrap(),
            VertexMove::new(b,&s,VertexRef::from((2,0,0)),false).unwrap()];
        let preview=VertexMovePreview::new_batch(&plans,v,c);
        assert_eq!(preview.points.len(),MOVE_PREVIEW_LIMIT);
        assert!(preview.edges.len()<=MOVE_PREVIEW_LIMIT*2);
        assert_eq!(plans.iter().map(VertexMove::len).sum::<usize>(),2*n);
    }

    #[test]
    fn preview_has_a_fixed_bound_without_limiting_the_commit() {
        let c=Camera::from_lat_lon(0.0,0.0,14.0).unwrap(); let v=Viewport::new(800.0,600.0,1.0).unwrap();
        let p=TrackPoint{lat:0.0,lon:0.0,ele:None,time:None,hdop:None,speed_m_s:None};
        let n=MOVE_PREVIEW_LIMIT+100;
        let t=Arc::new(new_drawn_track(1,"preview".into(),[0,0,0],vec![p;n]));
        let mut s=Selection::default(); s.points.extend((0..n).map(|i|(1,0,i)));
        let plan=VertexMove::new(t.clone(),&s,VertexRef::from((1,0,n-1)),false).unwrap();
        let preview=VertexMovePreview::new(&plan,v,c);
        assert_eq!(preview.points.len(),MOVE_PREVIEW_LIMIT);
        assert!(preview.edges.len()<=MOVE_PREVIEW_LIMIT*2);
        let result=plan.prepare(&t,&s,(0.00001,0.0)).unwrap();
        assert!(result.segments[0].points.iter().all(|p|p.lon!=0.0));
        assert_eq!(plan.len(),n);
    }
}
