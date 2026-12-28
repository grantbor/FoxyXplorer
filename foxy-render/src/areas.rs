//! Area draft vectors and measurement labels in logical screen pixels.
//! Use the same source-run break rules as saved Areas and hit-testing.
use std::fmt::Write;
use foxy_core::{domain::haversine_m,map::{hit::{circle_area_m2,circle_ring,polygon_area_m2},xyz::{Camera,Viewport,project_source_segment,project_world,source_run_can_close}}};
use crate::geometry::{Point,clip_edge,clip_polygon_fill,GRID_CLIP_PAD};

#[derive(Debug,Clone,PartialEq)]
pub struct AreaLabel {
    pub left: f64, pub top: f64, pub width: f64,
    pub name: String, pub first: String, pub second: String,
    /// Fourth plaque line (circle center); empty for polygons.
    pub third: String,
}

#[derive(Default)]
pub struct CircleFrame {
    pub outline: String,
    pub fill: String,
    pub center: Option<Point>,
}

pub fn contour_frame(ring:&[Point],v:Viewport,c:Camera)->CircleFrame {
    styled_contour_frame(ring,v,c,&[],2.2)
}

/// The saved-area editor uses the same source-edge pattern phase and stroke
/// clipping margin as saved tracks. The fill is clipped separately.
pub fn styled_contour_frame(ring:&[Point],v:Viewport,c:Camera,pattern:&[f32],width:f32)->CircleFrame {
    let margin=GRID_CLIP_PAD.max(f64::from(crate::scene::render_line_width(width))*0.5+2.0);
    let projected=project_source_segment(ring.iter().map(|&(lon,lat)|(lat,lon)));
    let projection=c.projection(v);
    let mut frame=CircleFrame::default();
    for run in &projected.runs {
        let screen:Vec<_>=run.points.iter().map(|&p|projection.world_to_screen(p)).collect();
        let mut previous=None;
        for w in screen.windows(2) {
            if !pattern.is_empty() {
                crate::scene::for_patterned_edge(w[0],w[1],v,pattern,1.0,margin,|a,b| {
                    let _=write!(frame.outline,"M {:.3} {:.3} L {:.3} {:.3} ",a.0,a.1,b.0,b.1);
                });
                continue;
            }
            if let Some((a,b,_,end_inside))=clip_edge(w[0],w[1],v,margin) {
                if previous!=Some(a) {let _=write!(frame.outline,"M {:.3} {:.3} ",a.0,a.1);}
                let _=write!(frame.outline,"L {:.3} {:.3} ",b.0,b.1);
                previous=end_inside.then_some(b);
            } else {previous=None;}
        }
        if source_run_can_close(&run.points,projected.broken) {
            let fill=clip_polygon_fill(screen,v);
            if fill.len()>=3 {
                let (x,y)=fill[0]; let _=write!(frame.fill,"M {x:.3} {y:.3} ");
                for &(x,y) in &fill[1..] {let _=write!(frame.fill,"L {x:.3} {y:.3} ");}
                frame.fill.push_str("Z ");
            }
        }
    }
    frame
}

pub fn circle_frame(center:Point,radius_m:f64,v:Viewport,c:Camera)->CircleFrame {
    styled_circle_frame(center,radius_m,v,c,&[],2.2)
}

pub fn styled_circle_frame(center:Point,radius_m:f64,v:Viewport,c:Camera,pattern:&[f32],width:f32)->CircleFrame {
    if !radius_m.is_finite() || radius_m<0.0 || project_world(center.1,center.0).is_none() {
        return CircleFrame::default();
    }
    let mut frame=styled_contour_frame(&circle_ring(center.0,center.1,radius_m),v,c,pattern,width);
    frame.center=project_world(center.1,center.0).map(|p|c.projection(v).world_to_screen(p))
        .filter(|&(x,y)|x>=-5.0&&x<=v.w+5.0&&y>=-5.0&&y<=v.h+5.0);
    frame
}

/// Existing Iced units, precision and label placement. Area is spherical,
/// not the projected screen area or the approximation from 128 chords.
pub fn circle_label(name:&str,center:Point,radius_m:f64,v:Viewport,c:Camera,
    english:bool,allow_offscreen:bool)->Option<AreaLabel> {
    if !radius_m.is_finite() || radius_m<0.0 {return None;}
    let (x,y)=c.projection(v).world_to_screen(project_world(center.1,center.0)?);
    if !allow_offscreen && (x<0.0||x>v.w||y<0.0||y>v.h) {return None;}
    let radius=if radius_m>=1000.0 {format!("{:.2} {}",radius_m/1000.0,if english {"km"} else {"км"})}
        else {format!("{radius_m:.0} {}",if english {"m"} else {"м"})};
    let area=circle_area_m2(radius_m);
    let area_text=if area>=100_000.0 {format!("{:.2} {}",area/1_000_000.0,if english {"km²"} else {"км²"})}
        else {format!("{area:.0} {}",if english {"m²"} else {"м²"})};
    let first=format!("{}: {radius}",if english {"Radius"} else {"Радиус"});
    let second=format!("{}: {area_text}",if english {"Area"} else {"Площадь"});
    let third=format!("{}: {}",if english {"Center"} else {"Центр"},
        foxy_core::coordinates::format_decimal_pair(center.1,center.0));
    Some(area_label(name,first,second,third,(x,y),v))
}

fn area_label(name:&str,first:String,second:String,third:String,(x,y):Point,v:Viewport)->AreaLabel {
    let width=(name.chars().count().max(first.chars().count())
        .max(second.chars().count()).max(third.chars().count()) as f64*8.0+18.0).min((v.w-10.0).max(0.0));
    // A fourth line extends the plaque downward; raise it so the plaque
    // keeps covering the same area above the point and the center marker
    // (drawn at the anchor) stays visible.
    let extra=if third.is_empty() {0.0} else {18.0};
    AreaLabel {left:(x-width/2.0).clamp(5.0,(v.w-width-5.0).max(5.0)),
        top:(y-64.0-extra).clamp(5.0,(v.h-67.0-extra).max(5.0)),width,name:name.into(),first,second,third}
}

/// Geometry-only summary, independent of camera or label visibility. Keep
/// Iced's length/area rules and its open ruler anchor (exclude last fix).
/// A broken XYZ contour has no trustworthy local planar area plaque.
#[derive(Debug,Clone,Copy,PartialEq)]
pub struct PolygonMeasurement {
    pub length_m:f64,
    pub area_m2:f64,
    pub center_world:Point,
    closed:bool,
}

impl PolygonMeasurement {
    /// `vertices` is the open list, without the stored closing duplicate.
    pub fn new(vertices:&[Point],closed:bool)->Option<Self> {
        if vertices.len()<3 {return None;}
        let projected=project_source_segment(vertices.iter().map(|&(lon,lat)|(lat,lon)));
        let run=projected.runs.first()?;
        if !source_run_can_close(&run.points,projected.broken) {return None;}
        let count=if closed {vertices.len()} else {vertices.len()-1};
        let (x,y)=run.points[..count].iter().fold((0.0,0.0),|(x,y),&(a,b)|(x+a,y+b));
        let mut length_m=vertices.windows(2).map(|w|haversine_m(w[0].1,w[0].0,w[1].1,w[1].0)).sum::<f64>();
        if closed {
            let a=vertices[0];let b=*vertices.last()?;
            length_m+=haversine_m(b.1,b.0,a.1,a.0);
        }
        let area_m2=polygon_area_m2(vertices);
        if !length_m.is_finite() || !area_m2.is_finite() {return None;}
        Some(Self {length_m,area_m2,center_world:(x/count as f64,y/count as f64),closed})
    }

    pub fn label(self,name:&str,v:Viewport,c:Camera,english:bool,allow_offscreen:bool)->Option<AreaLabel> {
        let (x,y)=c.projection(v).world_to_screen(self.center_world);
        if !allow_offscreen && (x<0.0||x>v.w||y<0.0||y>v.h) {return None;}
        let length=if self.length_m>1000.0 {format!("{:.1} {}",self.length_m/1000.0,if english {"km"} else {"км"})}
            else {format!("{:.0} {}",self.length_m,if english {"m"} else {"м"})};
        let area=if self.area_m2>=100_000.0 {format!("{:.2} {}",self.area_m2/1_000_000.0,if english {"km²"} else {"км²"})}
            else {format!("{:.0} {}",self.area_m2,if english {"m²"} else {"м²"})};
        let first=format!("{}: {length}",match (self.closed,english) {
            (true,true)=>"Perimeter",(true,false)=>"Периметр",(false,true)=>"Length",(false,false)=>"Длина",
        });
        let second=format!("{}: {area}",if english {"Area"} else {"Площадь"});
        Some(area_label(name,first,second,String::new(),(x,y),v))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edited_circle_pattern_changes_outline_without_changing_fill_or_center() {
        let v=Viewport::new(800.0,600.0,2.0).unwrap();
        let c=Camera::from_lat_lon(0.0,0.0,16.0).unwrap();
        let solid=styled_circle_frame((0.0,0.0),500.0,v,c,&[],12.0);
        let dashed=styled_circle_frame((0.0,0.0),500.0,v,c,&[10.0,8.0],12.0);
        assert!(!dashed.outline.is_empty());assert_ne!(dashed.outline,solid.outline);
        assert_eq!(dashed.fill,solid.fill);assert_eq!(dashed.center,solid.center);
        assert!(dashed.outline.matches('M').count()>solid.outline.matches('M').count());
    }
    #[test]
    fn full_and_clipped_circle_has_fill_without_fake_outline() {
        let v=Viewport::new(800.0,600.0,2.0).unwrap();
        let c=Camera::from_lat_lon(0.0,0.0,13.0).unwrap();
        let frame=circle_frame((0.0,0.0),1000.0,v,c);
        assert_eq!(frame.center,Some((400.0,300.0)));
        assert!(!frame.outline.is_empty() && frame.fill.ends_with("Z "));
        let huge=circle_frame((0.0,0.0),100_000.0,v,c);
        assert!(huge.outline.is_empty() && !huge.fill.is_empty());
        let broken=contour_frame(&[(0.0,0.0),(0.01,0.01),(181.0,0.0),(0.02,0.01),(0.0,0.0)],v,c);
        assert!(broken.fill.is_empty());
    }
    #[test]
    fn polygon_length_is_open_until_commit_but_area_is_implicitly_closed() {
        let points=[(0.0,0.0),(0.01,0.0),(0.01,0.01)];
        let open=PolygonMeasurement::new(&points,false).unwrap();
        let closed=PolygonMeasurement::new(&points,true).unwrap();
        assert_eq!(open.area_m2,closed.area_m2);
        assert!((closed.length_m-open.length_m-haversine_m(0.01,0.01,0.0,0.0)).abs()<1e-8);
        let a=project_world(0.0,0.0).unwrap();let b=project_world(0.0,0.01).unwrap();
        assert_eq!(open.center_world,((a.0+b.0)/2.0,(a.1+b.1)/2.0));
        assert_ne!(open.center_world,closed.center_world);
        let v=Viewport::new(800.0,600.0,1.0).unwrap();let c=Camera::from_lat_lon(0.0,0.0,13.0).unwrap();
        let l=open.label("Polygon 1",v,c,true,true).unwrap();
        assert_eq!(l.first,"Length: 2.2 km");assert_eq!(l.second,"Area: 0.62 km²");
        let l=closed.label("Многоугольник 1",v,c,false,false).unwrap();
        assert_eq!(l.first,"Периметр: 3.8 км");assert_eq!(l.second,"Площадь: 0.62 км²");
        assert!(l.third.is_empty());
        let far=Camera::from_lat_lon(0.0,100.0,13.0).unwrap();
        assert!(closed.label("Far",v,far,true,false).is_none());
        assert!(open.label("Draft",v,far,true,true).is_some());
    }

    #[test]
    fn incomplete_or_broken_polygon_has_no_false_area_plaque() {
        assert!(PolygonMeasurement::new(&[(0.0,0.0),(0.01,0.0)],false).is_none());
        assert!(PolygonMeasurement::new(&[(179.99,0.0),(-179.99,0.0),(-179.99,0.01)],true).is_none());
        // Even when the open path is continuous, the implicit closing edge
        // must not cross the XYZ antimeridian.
        assert!(PolygonMeasurement::new(&[(-120.0,0.0),(0.0,0.01),(120.0,0.0)],false).is_none());
        assert!(PolygonMeasurement::new(&[(0.0,0.0),(f64::NAN,0.0),(0.01,0.01)],true).is_none());
    }

    #[test]
    fn measurements_are_geographic_and_localized_not_screen_area() {
        let v=Viewport::new(800.0,600.0,1.0).unwrap();
        let c=Camera::from_lat_lon(0.0,0.0,13.0).unwrap();
        let label=circle_label("Circle 1",(0.0,0.0),1000.0,v,c,true,false).unwrap();
        assert_eq!(label.first,"Radius: 1.00 km");
        assert_eq!(label.second,"Area: 3.14 km²");
        let label=circle_label("Окружность 1",(0.0,0.0),100.0,v,c,false,false).unwrap();
        assert_eq!(label.first,"Радиус: 100 м");
        assert_eq!(label.second,"Площадь: 31416 м²");
        assert_eq!(label.third,"Центр: 0.000000 0.000000");
        assert!(circle_label("Far",(100.0,0.0),1000.0,v,c,true,false).is_none());
    }
}
