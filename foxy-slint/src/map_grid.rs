//! Shared Slint grid path preparation in logical pixels for desktop and mobile.
use crate::DesktopGridLabel;
use foxy_core::{map::{MercatorView, merc_of, xyz::Viewport}, session::GridData};
use std::fmt::Write as _;

pub(crate) type XY = (f64, f64);

#[derive(Clone, Copy, Debug)]
pub(crate) struct Bounds { pub left: f64, pub top: f64, pub right: f64, pub bottom: f64 }

impl Bounds {
    pub(crate) fn viewport(v: Viewport, pad: f64) -> Self {
        Self { left: -pad, top: -pad, right: v.w + pad, bottom: v.h + pad }
    }

    pub(crate) fn points(points: &[XY]) -> Option<Self> {
        let &(x,y) = points.first()?;
        let mut b = Self { left: x, right: x, top: y, bottom: y };
        for &(x,y) in points {
            if !x.is_finite() || !y.is_finite() { return None; }
            b.left = b.left.min(x); b.right = b.right.max(x);
            b.top = b.top.min(y); b.bottom = b.bottom.max(y);
        }
        Some(b)
    }

    fn intersects(self, b: Self) -> bool {
        self.right >= b.left && self.left <= b.right && self.bottom >= b.top && self.top <= b.bottom
    }
}

// Clip before emitting SVG coordinates: a whole long line crossing the view
// must remain visible, but offscreen segments must not burden the renderer.
pub(crate) fn clip(a: XY, b: XY, r: Bounds) -> Option<(XY, XY)> {
    let (dx,dy) = (b.0-a.0,b.1-a.1);
    let (mut t0,mut t1) = (0.0_f64,1.0_f64);
    for (p,q) in [(-dx,a.0-r.left),(dx,r.right-a.0),(-dy,a.1-r.top),(dy,r.bottom-a.1)] {
        if p == 0.0 { if q < 0.0 { return None; } }
        else if p < 0.0 { t0 = t0.max(q/p); }
        else { t1 = t1.min(q/p); }
        if t0 > t1 { return None; }
    }
    Some(((a.0+t0*dx,a.1+t0*dy),(a.0+t1*dx,a.1+t1*dy)))
}

fn near(a: XY, b: XY) -> bool { (a.0-b.0).abs() < 1e-6 && (a.1-b.1).abs() < 1e-6 }

#[derive(Default)]
pub(crate) struct PreparedGrid {
    pub(crate) source: Option<grid::Grid>,
    pub(crate) lines: Vec<(Bounds, Vec<XY>)>,
    pub(crate) nodes: Vec<(XY, String)>,
}

impl PreparedGrid {
    pub(crate) fn from_data((grid,lines): GridData) -> Self {
        Self {
            lines: lines.into_iter().filter_map(|line| {
                if line.len() < 2 { return None; }
                Some((Bounds::points(&line)?,line))
            }).collect(),
            nodes: grid.nodes.iter().filter_map(|node| {
                let p=merc_of(node.lon,node.lat);
                (p.0.is_finite() && p.1.is_finite()).then(|| (p,node.name.clone()))
            }).collect(),
            source: Some(grid),
        }
    }

    pub(crate) fn render(&self, v: Viewport, view: MercatorView, names: bool) -> (String,String,Vec<DesktopGridLabel>) {
        let (mut strokes,mut dots,mut labels) = (String::new(),String::new(),Vec::new());
        let screen = |p| view.mercator_to_screen((v.w,v.h),p);
        let r = Bounds::viewport(v,2.0);
        let margin=2.0*view.scale;
        let world=Bounds { left:view.cx-v.w*view.scale/2.0-margin, right:view.cx+v.w*view.scale/2.0+margin,
            top:view.cy-v.h*view.scale/2.0-margin, bottom:view.cy+v.h*view.scale/2.0+margin };
        for (bounds,line) in &self.lines {
            if !bounds.intersects(world) { continue; }
            let mut last=None;
            for pair in line.windows(2) {
                let Some((a,b))=clip(screen(pair[0]),screen(pair[1]),r) else { last=None; continue; };
                if !last.is_some_and(|p| near(p,a)) {
                    let _=write!(strokes,"M{:.2} {:.2}",a.0,a.1);
                }
                let _=write!(strokes,"L{:.2} {:.2}",b.0,b.1);
                last=Some(b);
            }
        }
        for (p,name) in &self.nodes {
            let (x,y)=screen(*p);
            if x>=r.left && x<=r.right && y>=r.top && y<=r.bottom {
                let _=write!(dots,"M{:.2} {:.2}h3v3h-3Z",x-1.5,y-1.5);
            }
            if names && !name.is_empty() {
                let b=grid_label_bounds((x,y),name);
                if b.intersects(Bounds::viewport(v,0.0)) {
                    labels.push(DesktopGridLabel { left:b.left as f32, top:b.top as f32,
                        label_width:(b.right-b.left) as f32, label_height:(b.bottom-b.top) as f32, text:name.as_str().into() });
                }
            }
        }
        (strokes,dots,labels)
    }
}

// Same dimensions and approximate text width as Iced; shared by the
// native label row and the context query, so the two cannot drift apart.
pub(crate) fn grid_label_bounds((x,y):XY, name:&str) -> Bounds {
    let w=name.chars().count() as f64*13.0*0.55+6.0;
    Bounds { left:x+6.0,top:y-25.0,right:x+6.0+w,bottom:y-6.0 }
}
