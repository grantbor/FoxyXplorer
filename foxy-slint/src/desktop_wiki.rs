//! Desktop adapters for local Wiki-WPT and Wikimapia credentials/shell.
//! The API key remains in the system keyring.
use crate::{DesktopWaypointLabel, DesktopWindow, desktop_ozf::LocalCache};
use foxy_core::{map::{MercatorView, merc_of, xyz::{Camera, Viewport}},
    session::{GridData, WikiPoint, replace_kit_overlays}, waypoint_label};
use foxy_services::{grid_style::is_satellite_basemap, online_tiles::BasemapSource};
use slint::{Color, Model, VecModel};
use std::rc::Rc;
pub(crate) use crate::desktop_wikimapia::WikimapiaDisplay;

// Keep the same portable-session semantics as the shared core. The embedded
// grid copy contains only nodes, not the potentially large drawing lines.
#[derive(Default)]
pub(crate) struct WikiDisplay {
    kit: Vec<WikiPoint>,
    embedded: Option<(Option<GridData>, Vec<WikiPoint>)>,
    prepared: Vec<((f64,f64), String)>,
    labels: Rc<VecModel<DesktopWaypointLabel>>,
    key: Option<Option<(Viewport,Camera)>>,
}

fn wiki_rows(points: &[((f64,f64), String)], v: Viewport, view: MercatorView) -> Vec<DesktopWaypointLabel> {
    points.iter().filter_map(|(world,name)| {
        let (x,y) = view.mercator_to_screen((v.w,v.h),*world);
        if !waypoint_label::candidate_in_view((x,y),(v.w,v.h),name.chars().count()) { return None; }
        Some(DesktopWaypointLabel { anchor_x:x as f32, anchor_y:y as f32,
            name:name.as_str().into(), background:Color::from_rgb_u8(204,204,204),
            foreground:Color::from_rgb_u8(0,0,0), selected:false })
    }).collect()
}

impl WikiDisplay {
    pub(crate) fn attach(&self, ui:&DesktopWindow) { ui.set_wiki_labels(self.labels.clone().into()); }
    pub(crate) fn set_session(&mut self, embedded:Option<(Option<GridData>,Vec<WikiPoint>)>) {
        self.embedded=embedded;
        self.rebuild();
    }
    pub(crate) fn set_kit(&mut self, incoming:Option<&GridData>, points:Vec<WikiPoint>) {
        // A mapless kit must not erase portable Wiki points. A replacement
        // grid uses the same identity/retention rule as the Iced session.
        self.kit=if let Some(incoming)=incoming {
            if let Some((old,mut wiki))=self.embedded.take() {
                let mut grid=old.map(|(g,_)|g);
                let mut lines=Vec::new();
                replace_kit_overlays(&mut grid,&mut lines,&mut wiki,true,
                    Some((incoming.0.clone(),Vec::new())),points);
                wiki
            } else { points }
        } else { points };
        self.rebuild();
    }
    pub(crate) fn kit_points(&self) -> &[WikiPoint] { &self.kit }
    pub(crate) fn session_points(&self) -> &[WikiPoint] {
        self.embedded.as_ref().map_or(&self.kit, |(_,p)|p).as_slice()
    }
    fn rebuild(&mut self) {
        let points=self.session_points();
        self.prepared=points.iter().filter_map(|p| {
            if p.name.is_empty() || !p.lon.is_finite() || !p.lat.is_finite()
                || p.lon.abs()>180.0 || p.lat.abs()>90.0 { return None; }
            let xy=merc_of(p.lon,p.lat);
            (xy.0.is_finite() && xy.1.is_finite()).then(||(xy,p.name.clone()))
        }).collect();
        self.key=None;
    }
    /// Use the original reference point and the same culling/label metrics
    /// as the renderer. The adapter measures only plausible text candidates.
    pub(crate) fn context_hit(&self, v:Viewport, c:Camera, pointer:(f64,f64),
        mut measure:impl FnMut(&str)->f32) -> Option<WikiPoint> {
        let view=c.to_mercator()?;
        self.session_points().iter().rev().find_map(|p| {
            if p.name.is_empty() || !p.lon.is_finite() || !p.lat.is_finite()
                || p.lon.abs()>180.0 || p.lat.abs()>90.0 { return None; }
            let anchor=view.mercator_to_screen((v.w,v.h),merc_of(p.lon,p.lat));
            if !waypoint_label::candidate_in_view(anchor,(v.w,v.h),p.name.chars().count()) { return None; }
            wiki_context_hit(anchor,pointer,&p.name,&mut measure).then(||p.clone())
        })
    }

    pub(crate) fn update(&mut self, ui:&DesktopWindow, v:Viewport, c:Camera) {
        let available=!self.prepared.is_empty();
        if ui.get_wiki_available()!=available { ui.set_wiki_available(available); }
        let key=(available && ui.get_show_wiki()).then_some((v,c));
        if self.key==Some(key) { return; }
        self.key=Some(key);
        let rows=key.and_then(|(v,c)|c.to_mercator().map(|view|wiki_rows(&self.prepared,v,view))).unwrap_or_default();
        if self.labels.row_count()==rows.len() && rows.iter().enumerate().all(|(i,r)|self.labels.row_data(i).is_some_and(|old|old.name==r.name)) {
            for (i,r) in rows.into_iter().enumerate() { self.labels.set_row_data(i,r); }
        } else { self.labels.set_vec(rows); }
    }
}

fn wiki_context_hit(anchor:(f64,f64), pointer:(f64,f64), name:&str,
    mut measure:impl FnMut(&str)->f32) -> bool {
    if (pointer.0-anchor.0).hypot(pointer.1-anchor.1)<=10.0 { return true; }
    // Avoid measuring labels unless the pointer can be within their box.
    let top=anchor.1-f64::from(waypoint_label::BOX_OFFSET);
    if pointer.1<top || pointer.1>top+f64::from(waypoint_label::BOX_HEIGHT) { return false; }
    let half=((name.chars().count() as f64*2.0*f64::from(waypoint_label::FONT_SIZE)
        +f64::from(waypoint_label::TEXT_PADDING)).max(f64::from(waypoint_label::MIN_BOX_WIDTH)))/2.0;
    if (pointer.0-anchor.0).abs()>half { return false; }
    let (x,y,w,h)=waypoint_label::box_bounds((anchor.0 as f32,anchor.1 as f32),measure(name));
    pointer.0>=f64::from(x) && pointer.0<=f64::from(x+w)
        && pointer.1>=f64::from(y) && pointer.1<=f64::from(y+h)
}

const SERVICE: &str = "FoxyXplorer.Wikimapia";

fn entry(service: &str) -> Result<keyring::Entry, &'static str> {
    keyring::Entry::new(service, "api-key").map_err(|_| "wm_key_error")
}

fn read_key(service: &str) -> Result<Option<String>, &'static str> {
    match entry(service)?.get_password() {
        Ok(key) if !key.trim().is_empty() => Ok(Some(key)),
        Ok(_) | Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err("wm_key_error"),
    }
}

fn personal_key() -> Result<Option<String>, &'static str> {
    read_key(SERVICE)
}

pub(crate) fn application_key() -> Option<&'static str> {
    option_env!("FOXY_WIKIMAPIA_API_KEY").map(str::trim).filter(|key| !key.is_empty())
}

pub(crate) fn prefer_application() -> bool {
    application_key().is_some() && !matches!(personal_key(), Ok(Some(_)))
}

pub(crate) fn save_personal(key: &str) -> Result<(), &'static str> {
    entry(SERVICE)?.set_password(key).map_err(|_| "wm_key_error")
}

fn select_key(app:Option<&str>, preference:Option<bool>, personal:impl FnOnce()->Result<Option<String>, &'static str>) -> Result<String,&'static str> {
    if let Some(key)=app {
        match preference {
            Some(true)=>return Ok(key.to_owned()),
            None=>return Ok(personal().ok().flatten().unwrap_or_else(||key.to_owned())),
            Some(false)=>{},
        }
    }
    personal()?.ok_or("wm_key_missing")
}
pub(crate) fn preference(mode: i32) -> Option<bool> {
    match mode {
        0 => Some(false),
        1 => Some(true),
        _ => dirs::config_dir().or_else(dirs::home_dir)
            .and_then(|p| std::fs::read_to_string(p.join("foxy/config.json")).ok())
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v.get("wikimapia_use_app_key").and_then(serde_json::Value::as_bool)),
    }
}

pub(crate) fn load_key(mode: i32) -> Result<String, &'static str> {
    select_key(application_key(), preference(mode), personal_key)
}

// Desktop-specific pointer context, language, keyring and browser actions.
// The actual renderer, cache, requests and details are shared with Android.
fn hover(ui:&DesktopWindow)->Option<(f64,f64)> {
    ui.get_map_hover().then(||(f64::from(ui.get_map_mouse_x()),f64::from(ui.get_map_mouse_y())))
}

impl WikimapiaDisplay {
    pub(crate) fn context_place(&self,ui:&DesktopWindow,v:Viewport,c:Camera,point:(f64,f64))
        -> Option<crate::desktop_context::PlaceTarget> {
        self.place_at(ui,v,c,point,ui.get_english())
            .map(|(id,name)|crate::desktop_context::PlaceTarget{id,name})
    }
    pub(crate) fn context_info(&mut self,ui:&DesktopWindow,place:crate::desktop_context::PlaceTarget) {
        self.select_place(ui,place.id,place.name,ui.get_english());
    }
    pub(crate) fn request_details(&mut self,ui:&DesktopWindow) {
        self.request_details_for(ui,ui.get_english());
    }
    pub(crate) fn open_url(&self) {
        if let Some(url)=self.selected_url() { let _=open::that(url); }
    }
    pub(crate) fn settings_key(&mut self,ui:&DesktopWindow,key:String) {
        self.set_key(ui,Ok(key));
    }
    pub(crate) fn present(&mut self,ui:&DesktopWindow,v:Viewport,c:Camera) {
        self.present_for(ui,v,c,ui.get_english(),hover(ui));
    }
    pub(crate) fn update(&mut self,ui:&DesktopWindow,v:Viewport,c:Camera,local:Option<&LocalCache>) {
        let source=usize::try_from(ui.get_basemap_index()).ok().and_then(BasemapSource::from_index).unwrap_or(BasemapSource::Osm);
        let (online,name)=if ui.get_garmin_active(){(None,None)}else if ui.get_local_active(){(None,local.and_then(|c|c.grid_name(ui.get_local_index())))}else{(Some(source),None)};
        self.update_for(ui,v,c,ui.get_english(),hover(ui),ui.get_map_panning(),
            is_satellite_basemap(online,name),||load_key(ui.get_key_mode()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn context_wiki_uses_measured_label_width_and_anchor_radius() {
        assert!(wiki_context_hit((100.0,100.0),(106.0,100.0),"Wiki",|_|panic!("marker needs no text measurement")));
        assert!(wiki_context_hit((100.0,100.0),(126.0,70.0),"Wiki",|_|48.0));
        assert!(!wiki_context_hit((100.0,100.0),(135.0,70.0),"Wiki",|_|48.0));
        assert!(!wiki_context_hit((100.0,100.0),(100.0,88.0),"Wiki",|_|panic!("stem is not a label")));
    }

    #[test]
    fn credential_selection_matches_existing_adapter_without_keyring_io() {
        assert_eq!(select_key(Some("app"),Some(true),||panic!("no keyring read")).unwrap(),"app");
        assert_eq!(select_key(Some("app"),None,||Ok(Some("personal".into()))).unwrap(),"personal");
        assert_eq!(select_key(Some("app"),None,||Err("wm_key_error")).unwrap(),"app");
        assert_eq!(select_key(Some("app"),Some(false),||Ok(None)),Err("wm_key_missing"));
        assert_eq!(select_key(None,None,||Ok(Some("personal".into()))).unwrap(),"personal");
    }
    #[test]
    fn wiki_labels_use_shared_anchor_culling_and_fixed_colors() {
        let v=Viewport::new(100.,100.,1.).unwrap();
        let m=MercatorView{cx:0.,cy:0.,scale:1.};
        let points=[((0.,0.),"Wiki".into()), ((-100.,0.),"Long Wiki name".into()),
            ((-1000.,0.),"Outside".into())];
        let rows=wiki_rows(&points,v,m);
        assert_eq!(rows.len(),2);
        assert_eq!((rows[0].anchor_x,rows[0].anchor_y),(50.,50.));
        assert_eq!(rows[0].name.as_str(),"Wiki");
        assert_eq!(rows[0].background,Color::from_rgb_u8(204,204,204));
        assert_eq!(rows[0].foreground,Color::from_rgb_u8(0,0,0));
        assert_eq!(rows[1].anchor_x,-50.);
        assert_eq!(rows[1].name.as_str(),"Long Wiki name");
    }
    #[test]
    fn wiki_portable_points_survive_mapless_kit_but_explicit_empty_session_wins() {
        let mut w=WikiDisplay::default();
        let p=WikiPoint{name:"Wiki".into(),lat:55.,lon:83.};
        w.set_session(Some((None,vec![p.clone()])));w.set_kit(None,vec![]);
        assert_eq!(w.prepared.len(),1);
        w.set_session(Some((None,vec![])));assert!(w.prepared.is_empty());
        w.set_session(None);w.set_kit(None,vec![p]);assert_eq!(w.prepared.len(),1);
    }
    #[test]
    fn wiki_explicit_kit_open_replaces_empty_session_and_resets_availability() {
        let grid = grid::Grid { nodes: vec![grid::Node { name: "A3".into(), lat: 55., lon: 83. }] };
        let incoming = (grid.clone(), Vec::new());
        let mut w = WikiDisplay::default();
        w.set_session(Some((Some((grid, Vec::new())), Vec::new())));
        w.set_kit(Some(&incoming), vec![WikiPoint { name: "Bridge".into(), lat: 55., lon: 83. }]);
        assert_eq!(w.prepared.len(), 1);
        assert_eq!(w.session_points()[0].name, "Bridge");
        w.set_kit(Some(&incoming), Vec::new());
        assert!(w.prepared.is_empty());
    }
    #[test]
    fn dataset_stamp_changes_with_geometry_and_names() {
        let mut p=place(1,10.);let a=stamp(std::slice::from_ref(&p));
        p.name.push('x');let b=stamp(std::slice::from_ref(&p));assert_ne!(a,b);
        p.polygon[0].0+=1.;assert_ne!(b,stamp(&[p]));
    }
}
