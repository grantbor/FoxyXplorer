//! Read-only spatial index of named map features from a completed Garmin frame.
//! Local frame pixels keep the index independent of the current pan position.
use garminimg::{Surface, render::{Scene, XY, tooltip_label_class}};

const CELL: f64 = 64.0;
const MAX_CELLS_PER_FEATURE: usize = 64;
const MAX_REFERENCES: usize = 1_000_000;

#[derive(Debug)]
struct Feature {
    name: String,
    points: Vec<XY>,
    half_size: XY, // displayed icon half-width / half-height; zero for lines
}

#[derive(Debug)]
pub(crate) struct Index {
    pub width: f64,
    pub height: f64,
    cols: usize,
    rows: usize,
    features: Vec<Feature>,
    cells: Vec<Vec<usize>>,
    // Long/wide features do not populate hundreds of cells each. Keep an
    // exact fallback instead of silently dropping them at the memory cap.
    overflow: Vec<usize>,
    references: usize,
}

impl Index {
    fn new(width: f64, height: f64) -> Self {
        let cols = (width / CELL).ceil().max(1.0) as usize;
        let rows = (height / CELL).ceil().max(1.0) as usize;
        Self { width, height, cols, rows, features: Vec::new(),
            cells: vec![Vec::new(); cols * rows], overflow: Vec::new(), references: 0 }
    }

    pub fn from_scene(scene: &Scene, liza: bool) -> Self {
        let mut index = Self::new(scene.width, scene.height);
        for item in &scene.items {
            if tooltip_label_class(item.key, liza) && !item.name.trim().is_empty() {
                let half_size=if item.key.0==2 {
                    match scene.styles.get(&item.key).map(|style|&style.day) {
                        Some(Surface::Icon(b)) => (f64::from(b.width)/2.0,f64::from(b.height)/2.0),
                        _ => (2.0,2.0),
                    }
                } else {(0.0,0.0)};
                index.insert(&item.name, &item.xy,half_size);
            }
        }
        index
    }

    fn cell_range(&self, x0:f64, y0:f64, x1:f64, y1:f64) -> (usize,usize,usize,usize) {
        let col = |x:f64| ((x / CELL).floor().max(0.0) as usize).min(self.cols-1);
        let row = |y:f64| ((y / CELL).floor().max(0.0) as usize).min(self.rows-1);
        (col(x0),row(y0),col(x1),row(y1))
    }

    fn insert(&mut self, name:&str, points:&[XY], half_size:XY) {
        if points.is_empty() {return;}
        let (mut x0,mut y0,mut x1,mut y1)=(f64::INFINITY,f64::INFINITY,f64::NEG_INFINITY,f64::NEG_INFINITY);
        // Index the complete visible symbol, not just its coordinate.
        if let [p]=points {
            if p.0<0.0 || p.0>self.width || p.1<0.0 || p.1>self.height {return;}
            (x0,y0,x1,y1)=((p.0-half_size.0).max(0.0),(p.1-half_size.1).max(0.0),
                (p.0+half_size.0).min(self.width),(p.1+half_size.1).min(self.height));
        }
        // Only actual segments crossing the frame can be hit. Clip for
        // indexing, but retain the original polyline for exact distances.
        for p in points.windows(2) {
            let (a,b)=(p[0],p[1]);
            if let Some((lo,hi))=garminimg::render::clip(a,b,self.width,self.height,0.0) {
                for t in [lo,hi] {
                    let x=a.0+(b.0-a.0)*t;let y=a.1+(b.1-a.1)*t;
                    x0=x0.min(x);y0=y0.min(y);x1=x1.max(x);y1=y1.max(y);
                }
            }
        }
        if x0>x1 || y0>y1 {return;}
        let (c0,r0,c1,r1)=self.cell_range(x0,y0,x1,y1);
        let count=(c1-c0+1)*(r1-r0+1);
        let id=self.features.len();
        self.features.push(Feature{name:name.to_owned(),points:points.to_vec(),half_size});
        if count>MAX_CELLS_PER_FEATURE || self.references+count>MAX_REFERENCES {
            self.overflow.push(id);return;
        }
        for row in r0..=r1 {for col in c0..=c1 {self.cells[row*self.cols+col].push(id);}}
        self.references+=count;
    }

    pub fn hit(&self, x:f64,y:f64,radius:f64)->Option<&str> {
        if ![x,y,radius].iter().all(|v|v.is_finite()) || radius<=0.0 ||
            x<0.0 || y<0.0 || x>self.width || y>self.height {return None;}
        let (c0,r0,c1,r1)=self.cell_range(x-radius,y-radius,x+radius,y+radius);
        let mut best=None;
        let mut distance=radius*radius;
        let mut point_center=f64::INFINITY;
        let mut check=|id:usize| {
            let points=&self.features[id].points;
            if let [p]=points.as_slice() {
                let (dx,dy)=((x-p.0).abs(),(y-p.1).abs());
                let (hw,hh)=self.features[id].half_size;
                let d=(dx-hw).max(0.0).powi(2)+(dy-hh).max(0.0).powi(2);
                let center=dx*dx+dy*dy;
                // On an icon, prefer its tooltip over a road under it. If
                // icons overlap, the nearest center is the tie breaker.
                if d<=distance && (d<distance || best.is_none_or(|old:usize|
                    self.features[old].points.len()!=1 || center<point_center || (center==point_center && id<old))) {
                    distance=d;point_center=center;best=Some(id);
                }
                return;
            }
            for p in points.windows(2) {
                let (a,b)=(p[0],p[1]);
                // Exclude portions of a line outside the displayed frame.
                let Some((lo,hi))=garminimg::render::clip(a,b,self.width,self.height,0.0) else {continue;};
                let (dx,dy)=(b.0-a.0,b.1-a.1);
                let length=dx*dx+dy*dy;
                let t=if length>0.0 {(((x-a.0)*dx+(y-a.1)*dy)/length).clamp(lo,hi)} else {0.0};
                let d=(x-a.0-dx*t).powi(2)+(y-a.1-dy*t).powi(2);
                if d<=distance && (d<distance || best.is_none_or(|old|self.features[old].points.len()!=1 && id<old)) {
                    distance=d;best=Some(id);
                }
            }
        };
        for row in r0..=r1 {for col in c0..=c1 {for &id in &self.cells[row*self.cols+col] {check(id);}}}
        for &id in &self.overflow {check(id);}
        best.map(|id|self.features[id].name.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn nearest_road_across_cell_boundary() {
        let mut index=Index::new(256.0,256.0);
        index.insert("first",&[(0.0,63.0),(200.0,63.0)],(0.0,0.0));
        index.insert("second",&[(0.0,72.0),(200.0,72.0)],(0.0,0.0));
        assert_eq!(index.hit(65.0,65.0,8.0),Some("first"));
        assert_eq!(index.hit(65.0,70.0,8.0),Some("second"));
        assert_eq!(index.hit(65.0,90.0,8.0),None);
    }
    #[test] fn point_tooltips_share_index_with_roads() {
        let mut index=Index::new(256.0,256.0);
        index.insert("Street",&[(0.0,64.0),(200.0,64.0)],(0.0,0.0));
        index.insert("Metro",&[(64.0,64.0)],(0.0,0.0));
        index.insert("17",&[(100.0,76.0)],(0.0,0.0));
        index.insert("outside",&[(-1.0,70.0)],(0.0,0.0));
        assert_eq!(index.hit(64.0,64.0,8.0),Some("Metro"));
        assert_eq!(index.hit(100.0,78.0,8.0),Some("17"));
        assert_eq!(index.hit(120.0,64.0,8.0),Some("Street"));
        assert_eq!(index.hit(0.0,75.0,8.0),None);
    }
    #[test] fn large_icon_can_be_hovered_at_its_edge() {
        let mut index=Index::new(256.0,256.0);
        index.insert("Street",&[(0.0,63.0),(200.0,63.0)],(0.0,0.0));
        index.insert("Metro",&[(63.0,63.0)],(13.5,13.5));
        index.insert("Bus",&[(82.0,63.0)],(13.5,13.5));
        assert_eq!(index.hit(50.0,63.0,8.0),Some("Metro"));
        assert_eq!(index.hit(74.0,63.0,8.0),Some("Bus"));
        assert_eq!(index.hit(104.0,63.0,8.0),Some("Street"));
        assert_eq!(index.hit(50.0,90.0,8.0),None);
    }
    #[test] fn clipped_and_long_roads_remain_queryable() {
        let mut index=Index::new(2048.0,2048.0);
        index.insert("outside",&[(-20.0,-5.0),(100.0,-5.0)],(0.0,0.0));
        index.insert("diagonal",&[(-100.0,-100.0),(3000.0,3000.0)],(0.0,0.0));
        assert_eq!(index.overflow.len(),1);
        assert_eq!(index.hit(1000.0,1001.0,8.0),Some("diagonal"));
        assert_eq!(index.hit(100.0,0.0,8.0),None);
        assert_eq!(index.hit(-1.0,0.0,8.0),None);
    }
}
