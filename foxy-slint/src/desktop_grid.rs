//! Independent GPX and UTM overlays in logical viewport pixels. Slint draws
//! native paths and text; no texture uploads or session-geometry invalidation.
use crate::{DesktopGridLabel, DesktopWindow, desktop_ozf::LocalCache, desktop_wiki::WikiDisplay};
use foxy_core::{
    map::{MercatorView, merc_of, utm::{self, LabelLayout, LabelRect}, xyz::{Camera, Viewport}},
    session::{GridData, KitOverlays, WikiPoint},
};
use foxy_services::{grid_style::effective_grid_color, online_tiles::BasemapSource};
use slint::{Color, Model, VecModel};
use std::{fmt::Write as _, rc::Rc};

type XY = (f64, f64);

#[derive(Clone, Copy, Debug)]
struct Bounds { left: f64, top: f64, right: f64, bottom: f64 }

impl Bounds {
    fn viewport(v: Viewport, pad: f64) -> Self {
        Self { left: -pad, top: -pad, right: v.w + pad, bottom: v.h + pad }
    }

    fn points(points: &[XY]) -> Option<Self> {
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
fn clip(a: XY, b: XY, r: Bounds) -> Option<(XY, XY)> {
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
struct PreparedGrid {
    source: Option<grid::Grid>,
    lines: Vec<(Bounds, Vec<XY>)>,
    nodes: Vec<(XY, String)>,
}

impl PreparedGrid {
    fn from_data((grid,lines): GridData) -> Self {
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

    fn render(&self, v: Viewport, view: MercatorView, names: bool) -> (String,String,Vec<DesktopGridLabel>) {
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
fn grid_label_bounds((x,y):XY, name:&str) -> Bounds {
    let w=name.chars().count() as f64*13.0*0.55+6.0;
    Bounds { left:x+6.0,top:y-25.0,right:x+6.0+w,bottom:y-6.0 }
}

fn grid_context_hit(pointer:XY, anchor:XY, name:&str, names:bool, v:Viewport) -> bool {
    let (x,y)=anchor;
    if !x.is_finite() || !y.is_finite() { return false; }
    // A clipped marker outside the viewport is not a displayed node.
    if x>=-2.0 && x<=v.w+2.0 && y>=-2.0 && y<=v.h+2.0
        && (pointer.0-x).hypot(pointer.1-y)<=10.0 { return true; }
    if !names || name.is_empty() { return false; }
    let b=grid_label_bounds(anchor,name);
    pointer.0>=b.left && pointer.0<=b.right && pointer.1>=b.top && pointer.1<=b.bottom
}

fn utm_paths(v: Viewport, view: MercatorView, english: bool) -> (String,String,Vec<DesktopGridLabel>) {
    // Unlike Iced, the tools and status are outside the map viewport, so
    // those screen reservations do not apply here.
    let overlay=utm::build_overlay(view,(v.w as f32,v.h as f32),LabelLayout::default(),
        if english { "UTM — zoom in" } else { "UTM — увеличьте масштаб" },
        if english { "Outside UTM coverage" } else { "Вне зоны покрытия UTM" });
    let (mut normal,mut boundary)=(String::new(),String::new());
    for stroke in overlay.strokes {
        let path=if stroke.width>1.0 { &mut boundary } else { &mut normal };
        for subpath in stroke.subpaths {
            if let Some((&(x,y),rest))=subpath.split_first() {
                let _=write!(path,"M{x:.2} {y:.2}");
                for &(x,y) in rest { let _=write!(path,"L{x:.2} {y:.2}"); }
            }
        }
    }
    let labels=overlay.labels.into_iter().map(|l| {
        let LabelRect { x,y,width,height }=l.rect;
        DesktopGridLabel { left:x,top:y,label_width:width,label_height:height,text:l.text.into() }
    }).collect();
    (normal,boundary,labels)
}

pub(crate) fn manual_color(index:i32) -> Option<[u8;3]> {
    match index {
        1=>Some([255,0,0]), 2=>Some([255,255,255]), 3=>Some([255,255,0]),
        4=>Some([0,255,255]), 5=>Some([0,0,0]), _=>None,
    }
}

#[derive(Default)]
pub(crate) struct GridDisplay {
    pub(crate) revision: u64,
    kit: Option<PreparedGrid>,
    // Preserve original lines, including any not used by the renderer.
    kit_overlays: Option<KitOverlays>,
    embedded_overlays: Option<KitOverlays>,
    // None means legacy session/unknown. Some(None) explicitly means empty.
    embedded: Option<Option<PreparedGrid>>,
    gpx_key: Option<(Option<(Viewport,Camera)>,bool)>,
    utm_key: Option<(Option<(Viewport,Camera)>,bool)>,
    gpx_labels: Rc<VecModel<DesktopGridLabel>>,
    utm_labels: Rc<VecModel<DesktopGridLabel>>,
    color: Option<[u8;3]>,
    wiki: WikiDisplay,
}

fn publish_labels(model: &VecModel<DesktopGridLabel>, rows: Vec<DesktopGridLabel>) {
    // Keep repeated items when the same visible names move with the camera.
    if model.row_count()==rows.len() && rows.iter().enumerate().all(|(i,row)|
        model.row_data(i).is_some_and(|old| old.text==row.text)) {
        for (i,row) in rows.into_iter().enumerate() { model.set_row_data(i,row); }
    } else { model.set_vec(rows); }
}

impl GridDisplay {
    pub(crate) fn attach(&self, ui:&DesktopWindow) {
        ui.set_gpx_labels(self.gpx_labels.clone().into());
        ui.set_utm_labels(self.utm_labels.clone().into());
        self.wiki.attach(ui);
    }

    fn current(&self) -> Option<&PreparedGrid> {
        self.embedded.as_ref().map_or(self.kit.as_ref(),Option::as_ref)
    }

    /// Match Iced's Fit priority, including hidden grid lines. For a grid
    /// with nodes only use the same fallback as opening a kit.
    pub(crate) fn fit_camera(&self, v: Viewport) -> Option<Camera> {
        let grid = self.current()?;
        let points = grid.lines.iter().flat_map(|(_, line)| line.iter().copied());
        foxy_core::map::fit_mercator_points(points, (v.w, v.h))
            .and_then(|view| view.to_xyz())
            .and_then(Camera::from_xyz_clamped_zoom)
            .or_else(|| crate::desktop_maps::fit_reference_grid(grid.source.as_ref()?, v))
    }

    // The FIT Locations importer must see the exact active reference nodes,
    // including a portable grid loaded from the session. Visibility is irrelevant.
    pub(crate) fn active_grid(&self) -> Option<&grid::Grid> {
        self.current().and_then(|g| g.source.as_ref())
    }

    /// FTP must compare the newly opened kit, not an embedded grid retained
    /// from the current portable session when the kit has no grid of its own.
    pub(crate) fn kit_grid(&self) -> Option<&grid::Grid> {
        self.kit.as_ref().and_then(|g| g.source.as_ref())
    }

    /// Same reverse paint order, marker radius and label bounds as the
    /// visible GPX grid. Return original coordinates, not rounded SVG pixels.
    pub(crate) fn context_grid(&self, v:Viewport, c:Camera, pointer:XY, names:bool) -> Option<WikiPoint> {
        let view=c.to_mercator()?;
        self.active_grid()?.nodes.iter().rev().find_map(|node| {
            let anchor=view.mercator_to_screen((v.w,v.h),merc_of(node.lon,node.lat));
            grid_context_hit(pointer,anchor,&node.name,names,v).then(||WikiPoint {
                name:node.name.clone(),lat:node.lat,lon:node.lon,
            })
        })
    }

    pub(crate) fn context_wiki(&self, v:Viewport, c:Camera, pointer:XY,
        measure:impl FnMut(&str)->f32) -> Option<WikiPoint> {
        self.wiki.context_hit(v,c,pointer,measure)
    }

    pub(crate) fn import_grid(&self) -> Option<grid::Grid> {
        self.active_grid().cloned()
    }

    pub(crate) fn set_session(&mut self, embedded:Option<KitOverlays>) {
        self.revision = self.revision.wrapping_add(1);
        self.embedded_overlays=embedded.clone();
        self.embedded=if let Some(overlays)=embedded {
            let (mut grid,mut lines,mut wiki)=(None,Vec::new(),Vec::new());
            overlays.install(&mut grid,&mut lines,&mut wiki);
            self.wiki.set_session(Some((grid.as_ref().map(|g|(g.clone(),Vec::new())),wiki)));
            Some(grid.map(|g| PreparedGrid::from_data((g,lines))))
        } else {
            self.wiki.set_session(None);
            None
        };
        self.gpx_key=None;
    }

    pub(crate) fn set_kit(&mut self, incoming:Option<GridData>, wiki:Vec<WikiPoint>) {
        self.revision = self.revision.wrapping_add(1);
        self.wiki.set_kit(incoming.as_ref(),wiki);
        // If a new grid replaces the embedded one, the Wiki adapter has
        // already resolved retention against the new grid identity.
        if incoming.is_some() { self.embedded_overlays=None; }
        if self.embedded_overlays.is_none() {
            self.kit_overlays=Some(KitOverlays::capture(incoming.as_ref().map(|(g,_)|g),
                incoming.as_ref().map_or(&[][..], |(_,lines)|lines.as_slice()), self.wiki.session_points()));
        } else {
            // A raster-only kit keeps embedded overlays active, but keep
            // its own fallback separate for a later legacy session.
            self.kit_overlays=Some(KitOverlays::capture(None,&[],self.wiki.kit_points()));
        }
        self.kit=incoming.map(PreparedGrid::from_data);
        // Explicit new grid replaces the embedded one. A raster-only kit
        // must not erase portable reference data from the open session.
        if self.kit.is_some() { self.embedded=None; }
        self.gpx_key=None;
    }

    // A session load is different from manually replacing its grid. The
    // embedded payload (even explicitly empty) is authoritative over disk.
    // Clear the previous kit first so legacy sessions cannot inherit it.
    pub(crate) fn restore_kit(&mut self, incoming: Option<(Option<GridData>, Vec<WikiPoint>)>) {
        let embedded = self.embedded_overlays.clone();
        self.set_session(None);
        match incoming {
            Some((grid, wiki)) => self.set_kit(grid, wiki),
            None => {
                self.set_kit(None, Vec::new());
                // No source was read: retain legacy/unknown versus empty.
                self.kit_overlays = None;
            }
        }
        self.set_session(embedded);
    }

    pub(crate) fn session_overlays(&self) -> Option<KitOverlays> {
        self.embedded_overlays.as_ref().or(self.kit_overlays.as_ref()).cloned()
    }

    pub(crate) fn update(&mut self, ui:&DesktopWindow, v:Viewport, c:Camera, local:Option<&LocalCache>) {
        self.wiki.update(ui,v,c);
        let show_gpx=ui.get_show_grid();
        let show_utm=ui.get_show_utm_grid();
        let show_labels=ui.get_show_grid_labels();
        let english=ui.get_english();
        let source=usize::try_from(ui.get_basemap_index()).ok().and_then(BasemapSource::from_index).unwrap_or(BasemapSource::Osm);
        let (online,name)=if ui.get_garmin_active() { (None,None) }
            else if ui.get_local_active() { (None,local.and_then(|cache| cache.grid_name(ui.get_local_index()))) }
            else { (Some(source),None) };
        let manual = match ui.get_grid_color_index() {
            6 => Some(crate::desktop_settings::unpack(ui.get_custom_grid())),
            index => manual_color(index),
        };
        let color=effective_grid_color(manual.is_some(),manual.unwrap_or([255,0,0]),online,name);
        if self.color!=Some(color) {
            self.color=Some(color);
            let [r,g,b]=color;
            ui.set_grid_color(Color::from_rgb_u8(r,g,b));
            ui.set_utm_color(Color::from_argb_u8(217,r,g,b));
        }
        let Some(view)=c.to_mercator() else { return; };
        let available=self.current().is_some();
        if ui.get_grid_available()!=available { ui.set_grid_available(available); }
        let visible=show_gpx && available;
        let gpx_key=(visible.then_some((v,c)),visible && show_labels);
        if self.gpx_key!=Some(gpx_key) {
            self.gpx_key=Some(gpx_key);
            // Avoid rebuilding even empty models on every camera event when
            // a layer is hidden. Invalidate once on visibility/data changes.
            if visible {
                let (lines,nodes,labels)=self.current().unwrap().render(v,view,show_labels);
                ui.set_gpx_lines(lines.into());
                ui.set_gpx_nodes(nodes.into());
                publish_labels(&self.gpx_labels,labels);
            } else if !ui.get_gpx_lines().is_empty() || !ui.get_gpx_nodes().is_empty() || self.gpx_labels.row_count()>0 {
                ui.set_gpx_lines("".into());
                ui.set_gpx_nodes("".into());
                self.gpx_labels.set_vec(Vec::<DesktopGridLabel>::new());
            }
        }
        let utm_key=(show_utm.then_some((v,c)),show_utm && english);
        if self.utm_key!=Some(utm_key) {
            self.utm_key=Some(utm_key);
            if show_utm {
                let (lines,boundaries,labels)=utm_paths(v,view,english);
                ui.set_utm_lines(lines.into());
                ui.set_utm_boundaries(boundaries.into());
                publish_labels(&self.utm_labels,labels);
            } else if !ui.get_utm_lines().is_empty() || !ui.get_utm_boundaries().is_empty() || self.utm_labels.row_count()>0 {
                ui.set_utm_lines("".into());
                ui.set_utm_boundaries("".into());
                self.utm_labels.set_vec(Vec::<DesktopGridLabel>::new());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_uses_current_lines_then_nodes_and_retires_old_bounds() {
        let v = Viewport::new(900.0, 600.0, 1.0).unwrap();
        let mut display = GridDisplay::default();
        assert!(display.fit_camera(v).is_none());
        let grid = grid::Grid { nodes: vec![grid::Node {
            name: "A1".into(), lat: 55.0, lon: 83.0,
        }] };
        display.set_kit(Some((grid.clone(), vec![vec![(-500.0, -100.0), (500.0, 100.0)]])), vec![]);
        let (lat, lon) = display.fit_camera(v).unwrap().lat_lon();
        assert!(lat.abs() < 1e-6 && lon.abs() < 1e-6);
        display.set_kit(Some((grid, vec![])), vec![]);
        let (lat, lon) = display.fit_camera(v).unwrap().lat_lon();
        assert!((lat - 55.0).abs() < 1e-6 && (lon - 83.0).abs() < 1e-6);
        display.restore_kit(None);
        assert!(display.fit_camera(v).is_none());
    }

    #[test]
    fn clipping_keeps_crossing_line_and_rejects_offscreen_line() {
        let v=Viewport::new(100.0,100.0,1.0).unwrap();
        let r=Bounds::viewport(v,0.0);
        assert_eq!(clip((-20.0,50.0),(120.0,50.0),r),Some(((0.0,50.0),(100.0,50.0))));
        assert!(clip((-10.0,-10.0),(110.0,-10.0),r).is_none());
    }

    #[test]
    fn gpx_stroke_and_node_share_logical_coordinates_across_dpi() {
        let g=PreparedGrid { lines:vec![(Bounds::points(&[(-20.0,0.0),(20.0,0.0)]).unwrap(),vec![(-20.0,0.0),(20.0,0.0)])],
            nodes:vec![((0.0,0.0),"A1".into())], ..Default::default() };
        let view=MercatorView { cx:0.0,cy:0.0,scale:1.0 };
        for dpi in [1.0,1.25,2.0] {
            let v=Viewport::new(100.0,100.0,dpi).unwrap();
            let (line,dots,labels)=g.render(v,view,true);
            assert_eq!(line,"M30.00 50.00L70.00 50.00");
            assert_eq!(dots,"M48.50 48.50h3v3h-3Z");
            assert_eq!(labels.len(),1);
            assert_eq!((labels[0].left,labels[0].top),(56.0,25.0));
            assert!(g.render(v,view,false).2.is_empty());
        }
    }

    #[test]
    fn context_grid_matches_marker_and_visible_label() {
        let v=Viewport::new(100.0,100.0,1.25).unwrap();
        assert!(grid_context_hit((58.0,50.0),(50.0,50.0),"A1",false,v));
        assert!(grid_context_hit((60.0,31.0),(50.0,50.0),"A1",true,v));
        assert!(!grid_context_hit((60.0,31.0),(50.0,50.0),"A1",false,v));
        assert!(!grid_context_hit((0.0,50.0),(-8.0,50.0),"A1",false,v));
    }

    #[test]
    fn utm_uses_shared_geometry_and_localized_zoom_hint() {
        let v=Viewport::new(800.0,600.0,1.25).unwrap();
        let view=Camera::from_lat_lon(55.0,83.0,14.0).unwrap().to_mercator().unwrap();
        let (lines,_,labels)=utm_paths(v,view,true);
        assert!(!lines.is_empty());
        assert!(labels.iter().any(|label| label.text.as_str()=="UTM 44N"));
        let wide=Camera::from_lat_lon(55.0,83.0,1.0).unwrap().to_mercator().unwrap();
        let (lines,borders,labels)=utm_paths(v,wide,false);
        assert!(lines.is_empty() && borders.is_empty());
        assert!(labels.iter().any(|label| label.text.as_str()=="UTM — увеличьте масштаб"));
    }

    #[test]
    fn session_overlay_explicit_empty_is_not_legacy() {
        let mut g=GridDisplay { kit:Some(PreparedGrid::default()), ..Default::default() };
        g.set_session(Some(KitOverlays::capture(None,&[],&[])));
        assert!(g.current().is_none());
        g.set_session(None);
        assert!(g.current().is_some());
        g.set_kit(None,vec![]);
        assert!(g.current().is_none());
    }

    #[test]
    fn snapshot_preserves_raw_embedded_grid_and_wiki_across_mapless_kit() {
        let grid = grid::Grid { nodes: vec![grid::Node { name: "A1".into(), lat: 55.0, lon: 83.0 }] };
        // A one-point line is deliberately omitted by rendering but remains
        // in the original portable session data.
        let lines = vec![vec![(1.0, 2.0)]];
        let wiki = vec![WikiPoint { name: "Wiki".into(), lat: 55.0, lon: 83.0 }];
        let overlays = KitOverlays::capture(Some(&grid), &lines, &wiki);
        let mut display = GridDisplay::default();
        display.set_session(Some(overlays.clone()));
        assert_eq!(display.session_overlays(), Some(overlays.clone()));
        display.set_kit(None, vec![]);
        assert_eq!(display.session_overlays(), Some(overlays));
        display.set_kit(Some((grid.clone(), lines.clone())), vec![]);
        assert_eq!(display.session_overlays(), Some(KitOverlays::capture(Some(&grid), &lines, &wiki)));
        display.set_session(Some(KitOverlays::capture(None,&[],&[])));
        assert_eq!(display.session_overlays(), Some(KitOverlays::capture(None,&[],&[])));
    }

    #[test]
    fn portable_grid_survives_mapless_kit_without_reopening_source() {
        let tmp=tempfile::tempdir().unwrap();
        let tracks=tmp.path().join("10-Tracks");
        std::fs::create_dir(&tracks).unwrap();
        let source=tracks.join("grid.gpx");
        let gpx=r#"<gpx><wpt lat="55" lon="83"><name>A1</name></wpt></gpx>"#;
        std::fs::write(&source,gpx).unwrap();
        let (grid,lines)=foxy_services::local_kit::read_kit(tmp.path()).unwrap().grid.unwrap();
        let overlays=KitOverlays::capture(Some(&grid),&lines,&[]);
        std::fs::remove_file(source).unwrap();
        let mut g=GridDisplay::default();
        g.set_session(Some(overlays));
        g.set_kit(None,vec![]);
        let prepared=g.current().unwrap();
        assert_eq!(prepared.nodes.len(),1);
        assert_eq!(g.import_grid().unwrap().nodes,grid.nodes);
        let view=Camera::from_lat_lon(55.0,83.0,14.0).unwrap().to_mercator().unwrap();
        let v=Viewport::new(800.0,600.0,1.25).unwrap();
        let (_,dots,labels)=prepared.render(v,view,true);
        assert!(!dots.is_empty());
        assert_eq!(labels[0].text.as_str(),"A1");
        assert!((labels[0].left-406.0).abs()<0.01);
        assert!((labels[0].top-275.0).abs()<0.01);
    }

    #[test]
    fn explicit_session_clear_retires_both_kit_and_embedded_overlays() {
        let kit = grid::Grid { nodes: vec![grid::Node { name: "kit".into(), lat: 55.0, lon: 83.0 }] };
        let embedded = grid::Grid { nodes: vec![grid::Node { name: "embedded".into(), lat: 56.0, lon: 84.0 }] };
        let wiki = vec![WikiPoint { name: "old wiki".into(), lat: 55.0, lon: 83.0 }];
        let mut display = GridDisplay::default();
        display.set_kit(Some((kit, Vec::new())), wiki.clone());
        display.set_session(Some(KitOverlays::capture(Some(&embedded), &[], &wiki)));
        assert!(display.kit_grid().is_some() && display.import_grid().is_some());
        display.set_session(None);
        display.restore_kit(None);
        assert!(display.kit_grid().is_none() && display.import_grid().is_none());
        assert!(display.wiki.session_points().is_empty());
        assert!(display.wiki.kit_points().is_empty());
        assert!(display.session_overlays().is_none());
    }

    #[test]
    fn ftp_reference_grid_is_from_kit_not_embedded_session() {
        let old = grid::Grid { nodes: vec![grid::Node { name: "old".into(), lat: 55.0, lon: 83.0 }] };
        let new = grid::Grid { nodes: vec![grid::Node { name: "new".into(), lat: 56.0, lon: 84.0 }] };
        let mut display = GridDisplay::default();
        display.set_session(Some(KitOverlays::capture(Some(&old), &[], &[])));
        display.set_kit(None, vec![]);
        assert_eq!(display.import_grid().unwrap().nodes, old.nodes);
        assert!(display.kit_grid().is_none());
        display.set_kit(Some((new.clone(), Vec::new())), vec![]);
        assert_eq!(display.kit_grid().unwrap().nodes, new.nodes);
        assert_eq!(display.import_grid().unwrap().nodes, new.nodes);
    }

    #[test]
    fn reopening_kit_does_not_replace_embedded_session_grid_or_wiki() {
        let old = grid::Grid { nodes: vec![grid::Node { name: "old".into(), lat: 55.0, lon: 83.0 }] };
        let new = grid::Grid { nodes: vec![grid::Node { name: "new".into(), lat: 56.0, lon: 84.0 }] };
        let wiki = vec![WikiPoint { name: "embedded".into(), lat: 55.0, lon: 83.0 }];
        let embedded = KitOverlays::capture(Some(&old), &[], &wiki);
        let mut display = GridDisplay::default();
        display.set_session(Some(embedded.clone()));
        display.restore_kit(Some((Some((new.clone(), Vec::new())), Vec::new())));
        assert_eq!(display.session_overlays(), Some(embedded.clone()));
        assert_eq!(display.import_grid().unwrap().nodes, old.nodes);
        display.restore_kit(None);
        assert_eq!(display.session_overlays(), Some(embedded));
        display.set_session(Some(KitOverlays::capture(None, &[], &[])));
        display.restore_kit(Some((Some((new.clone(), Vec::new())), Vec::new())));
        assert!(display.import_grid().is_none());
        display.set_session(None);
        display.restore_kit(Some((Some((new.clone(), Vec::new())), Vec::new())));
        assert_eq!(display.import_grid().unwrap().nodes, new.nodes);
        display.restore_kit(None);
        assert!(display.import_grid().is_none() && display.session_overlays().is_none());
    }

    #[test]
    fn manual_color_choices_are_stable() {
        assert_eq!(manual_color(0),None);
        assert_eq!(manual_color(2),Some([255,255,255]));
        assert_eq!(manual_color(4),Some([0,255,255]));
        assert_eq!(manual_color(-1),None);
    }
}
