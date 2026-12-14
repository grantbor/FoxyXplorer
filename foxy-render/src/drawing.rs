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

fn edge_text(a: Point, b: Point, distance: f64, declination: Option<f64>, english: bool) -> String {
    let mut text = distance_text(distance,english);
    if let Some(d) = declination.filter(|d| d.is_finite()) {
        let azimuth = (true_bearing(a.1,a.0,b.1,b.0)-d).rem_euclid(360.0);
        let _ = write!(text,", {azimuth:.0}°");
    } else { text.push_str(", —°"); }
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
    frame_impl(points,v,c,cursor,declination,english,true)
}

/// The legacy Freehand preview is only a solid path, without markers,
/// pending edge or measurements. Skip geodesic work for dense raw strokes.
pub fn freehand_frame(points:&[Point],v:Viewport,c:Camera)->DraftFrame {
    frame_impl(points,v,c,None,None,false,false)
}

fn frame_impl(points:&[Point],v:Viewport,c:Camera,cursor:Option<Point>,
    declination:Option<f64>,english:bool,measurements:bool)->DraftFrame {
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
            if measurements && (a_px.0-b_px.0).hypot(a_px.1-b_px.1)>40.0 && near_view(mid,v,32.0) {
                out.labels.push(label(edge_text(a,b,d,declination,english),mid,v,false,false));
            }
        } else {joined=false;}
    }
    if !measurements {return out;}
    out.markers=screen.iter().flatten().copied().filter(|&p|near_view(p,v,7.0)).collect();
    if let Some(last)=screen.last().copied().flatten() {
        if near_view(last,v,64.0) {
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
                if (last.0-cursor.0).hypot(last.1-cursor.1)>=12.0 {
                    let d=haversine_m(a.1,a.0,b.1,b.0);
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
        assert!(a.labels.iter().any(|l|l.text.ends_with("80°")));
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
