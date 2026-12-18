//! Desktop adapters for local Wiki-WPT and the shared Wikimapia scheduler.
//! The trial profile can override the existing key without changing Iced.
use crate::{DesktopWaypointLabel, DesktopWindow, desktop_ozf::LocalCache};
use foxy_core::{map::{MercatorView, merc_of, xyz::{Camera, Viewport}},
    session::{GridData, WikiPoint, replace_kit_overlays}, waypoint_label};
use foxy_services::{grid_style::is_satellite_basemap, online_tiles::BasemapSource,
    wikimapia::{self as wm, Bbox, DetailRefresh, DetailStatus, Details, Page, Place, State}};
use slint::{Color, Model, SharedString, VecModel};
use std::{fmt::Write as _, hash::{DefaultHasher, Hash, Hasher}, io, rc::Rc,
    time::{Duration, Instant}};
use tokio::{runtime::Runtime, task::JoinHandle};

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

const DEV_SERVICE: &str = "FoxyXplorer.SlintDev.Wikimapia";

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
    match read_key(DEV_SERVICE)? {
        Some(key) => Ok(Some(key)),
        None => read_key("FoxyXplorer.Wikimapia"),
    }
}

pub(crate) fn application_key() -> Option<&'static str> {
    option_env!("FOXY_WIKIMAPIA_API_KEY").map(str::trim).filter(|key| !key.is_empty())
}

pub(crate) fn prefer_application() -> bool {
    application_key().is_some() && !matches!(personal_key(), Ok(Some(_)))
}

pub(crate) fn save_personal(key: &str) -> Result<(), &'static str> {
    entry(DEV_SERVICE)?.set_password(key).map_err(|_| "wm_key_error")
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

fn tr(english:bool, id:&'static str)->&'static str {
    let (ru,en)=match id {
        "wm_key_error"=>("Wikimapia: ошибка хранилища ключей","Wikimapia: credential store error"),
        "wm_key_missing"=>("Wikimapia: задайте ключ в настройках карт","Wikimapia: set a key in Maps settings"),
        "wm_zoom"=>("Wikimapia: увеличьте масштаб","Wikimapia: zoom in"),
        "wm_loading"=>("Wikimapia: загрузка","Wikimapia: loading"),
        "wm_objects"=>("Wikimapia: объекты","Wikimapia: objects"),
        "wm_partial"=>("Wikimapia: неполные данные","Wikimapia: incomplete data"),
        "wm_network_error"=>("Wikimapia: ошибка сети или API","Wikimapia: network or API error"),
        "wm_rate_error"=>("Wikimapia: лимит запросов","Wikimapia: rate limit"),
        "wm_response_error"=>("Wikimapia: некорректный ответ API","Wikimapia: invalid API response"),
        _=>("Wikimapia: ошибка","Wikimapia: error"),
    };
    if english {en} else {ru}
}
fn lang(ui:&DesktopWindow)->&'static str { if ui.get_english() {"en"} else {"ru"} }
fn bbox(v:Viewport,c:Camera)->Option<Bbox> { wm::viewport(c.to_mercator()?,v.w as f32,v.h as f32) }
fn drawable(p:&Place,v:Viewport,m:MercatorView)->bool {
    let (w,s,e,n)=p.bounds;
    let a=m.mercator_to_screen((v.w,v.h),(w,n));
    let b=m.mercator_to_screen((v.w,v.h),(e,s));
    p.polygon.len()>=3 && b.0>=0.0 && b.1>=0.0 && a.0<=v.w && a.1<=v.h
        && (b.0-a.0).max(b.1-a.1)>=4.0
}
fn hit(places:&[Place],v:Viewport,m:MercatorView,point:(f64,f64))->Option<&Place> {
    if point.0<0.0 || point.1<0.0 || point.0>v.w || point.1>v.h { return None; }
    let world=m.screen_to_mercator((v.w,v.h),point);
    // Same reverse order/minimum pixel size as Iced, including nested places.
    places.iter().rev().find(|p|drawable(p,v,m) && p.contains(world))
}
fn paths(places:&[Place],v:Viewport,m:MercatorView)->Vec<SharedString> {
    places.iter().filter(|p|drawable(p,v,m)).map(|p| {
        let mut path=String::new();
        for (i,&world) in p.polygon.iter().enumerate() {
            let (x,y)=m.mercator_to_screen((v.w,v.h),world);
            let _=write!(path,"{}{x:.2} {y:.2}",if i==0 {'M'} else {'L'});
        }
        path.push('Z');
        path.into()
    }).collect()
}
// State deliberately exposes no GUI revision counter. Check the visible
// dataset only on the original 200ms scheduler tick, not on mouse movement.
fn stamp(places:&[Place])->u64 {
    let mut h=DefaultHasher::new();
    places.len().hash(&mut h);
    for p in places {
        p.id.hash(&mut h); p.name.hash(&mut h); p.polygon.len().hash(&mut h);
        for &(x,y) in &p.polygon { x.to_bits().hash(&mut h); y.to_bits().hash(&mut h); }
    }
    h.finish()
}

struct Selection { id:u64, name:String, lang:&'static str, ticket:u64, status:Option<DetailStatus> }
type PageJob=(u64,JoinHandle<Result<Page,&'static str>>);
type DetailJob=(u64,JoinHandle<Result<Details,&'static str>>);
const USER_AGENT:&str=concat!("FoxyXplorer/",env!("CARGO_PKG_VERSION"),"-slint-dev");

pub(crate) struct WikimapiaDisplay {
    state:State, runtime:Runtime,
    page:Option<PageJob>, detail:Option<DetailJob>, selected:Option<Selection>,
    key_error:Option<&'static str>, last_tick:Option<Instant>,
    rows:Rc<VecModel<SharedString>>, data_stamp:u64,
    render_key:Option<(Viewport,Camera,&'static str,u64)>,
    hover_key:Option<(Viewport,Camera,&'static str,u64,Option<(f64,f64)>)>,
    color:Option<[u8;3]>,
}

impl WikimapiaDisplay {
    pub(crate) fn new(ui:&DesktopWindow,root:Option<std::path::PathBuf>)->io::Result<Self> {
        let runtime=tokio::runtime::Builder::new_multi_thread().worker_threads(1)
            .enable_all().thread_name("foxy-desktop-wikimapia").build()?;
        let rows=Rc::new(VecModel::default());
        ui.set_wm_polygons(rows.clone().into());
        Ok(Self { state:State::with_cache_root(root), runtime, page:None, detail:None, selected:None,
            key_error:None,last_tick:None,rows,data_stamp:0,render_key:None,hover_key:None,color:None })
    }
    pub(crate) fn close(&mut self,ui:&DesktopWindow) {
        self.selected=None;
        ui.set_wm_selected(false);
        ui.set_wm_detail_active(false);
        self.hover_key=None;
    }
    pub(crate) fn context_place(&self,ui:&DesktopWindow,v:Viewport,c:Camera,point:(f64,f64))
        -> Option<crate::desktop_context::PlaceTarget> {
        if !self.state.enabled || !ui.get_show_wikimapia() { return None; }
        let m=c.to_mercator()?;
        hit(self.state.places(bbox(v,c),lang(ui)),v,m,point)
            .map(|p|crate::desktop_context::PlaceTarget{id:p.id,name:p.name.clone()})
    }
    pub(crate) fn context_info(&mut self,ui:&DesktopWindow,place:crate::desktop_context::PlaceTarget) {
        if !self.state.enabled || !ui.get_show_wikimapia() { return; }
        self.close(ui);
        self.selected=Some(Selection{id:place.id,name:place.name,lang:lang(ui),ticket:0,status:None});
        ui.set_wm_selected(true);
        self.request_details(ui);
    }
    pub(crate) fn request_details(&mut self,ui:&DesktopWindow) {
        if let Some(s)=self.selected.as_mut() {
            if s.status.is_none() {
                s.ticket=self.state.new_detail_ticket();
                s.status=Some(self.state.cached_details(s.id,s.lang));
                ui.set_wm_detail_active(true);
            }
        }
        self.publish_detail(ui);
    }
    pub(crate) fn open_url(&self) {
        if let Some(s)=&self.selected { let _=open::that(wm::place_url(s.id)); }
    }
    fn poll(&mut self) -> bool {
        let mut changed=false;
        if self.page.as_ref().is_some_and(|(_,job)|job.is_finished()) {
            let (generation,job)=self.page.take().unwrap();
            let result=self.runtime.block_on(job).unwrap_or(Err("wm_network_error"));
            self.state.complete(generation,result,Instant::now());
            changed=true;
        }
        if self.detail.as_ref().is_some_and(|(_,job)|job.is_finished()) {
            let (ticket,job)=self.detail.take().unwrap();
            let result=self.runtime.block_on(job).unwrap_or(Err("wm_network_error"));
            if self.state.complete_details(ticket,&result,Instant::now()) {
                if let Some(s)=self.selected.as_mut().filter(|s|s.ticket==ticket) {
                    if let Some(status)=s.status.as_mut() {
                        match result {
                            Ok(data)=>{self.state.save_details(s.id,s.lang,&data);*status=DetailStatus::Ready(data);},
                            Err(e)=>status.error(e),
                        }
                    }
                }
            }
        }
        changed
    }
    fn publish_detail(&self,ui:&DesktopWindow) {
        let Some(s)=self.selected.as_ref() else { return; };
        let en=ui.get_english();
        let (mut title,mut text)=(s.name.clone(),String::new());
        if let Some(status)=&s.status {
            let data=match status {
                DetailStatus::Ready(d)=>Some(d),
                DetailStatus::Cached{data,days,refresh}=>{
                    text=if en {format!("Cached ({days} days)\n")} else {format!("Кэш (дней: {days})\n")};
                    text.push_str(match refresh {
                        DetailRefresh::Pending=>if en {"Waiting for an available request…"} else {"Ожидание доступного запроса…"},
                        DetailRefresh::Loading=>if en {"Loading information…"} else {"Загрузка информации…"},
                        DetailRefresh::Failed(e)=>tr(en,*e),
                    });
                    text.push('\n');
                    Some(data)
                },
                DetailStatus::Pending=>{text=if en {"Waiting for an available request…"} else {"Ожидание доступного запроса…"}.into();None},
                DetailStatus::Loading=>{text=if en {"Loading information…"} else {"Загрузка информации…"}.into();None},
                DetailStatus::Error(e)=>{text=tr(en,*e).into();None},
            };
            if let Some(d)=data {
                if !d.title.is_empty() { title=d.title.clone(); }
                if !d.address.is_empty() { let _=writeln!(text,"{}: {}",if en {"Address"} else {"Адрес"},d.address); }
                if !d.categories.is_empty() { let _=writeln!(text,"{}: {}",if en {"Categories"} else {"Категории"},d.categories.join(", ")); }
                text.push_str(if d.description.is_empty() {if en {"No description available"} else {"Описание отсутствует"}} else {&d.description});
            }
        }
        if ui.get_wm_title().as_str()!=title { ui.set_wm_title(title.into()); }
        if ui.get_wm_detail_text().as_str()!=text { ui.set_wm_detail_text(text.into()); }
    }
    pub(crate) fn present(&mut self,ui:&DesktopWindow,v:Viewport,c:Camera) {
        if !self.state.enabled || !ui.get_show_wikimapia() {return;}
        let l=lang(ui);
        let key=(v,c,l,self.data_stamp);
        let places=self.state.places(bbox(v,c),l);
        if self.render_key!=Some(key) {
            self.render_key=Some(key);
            let rows=c.to_mercator().map(|m|paths(places,v,m)).unwrap_or_default();
            if self.rows.row_count()==rows.len() {
                for (i,row) in rows.into_iter().enumerate() {
                    if self.rows.row_data(i).as_ref()!=Some(&row) { self.rows.set_row_data(i,row); }
                }
            } else { self.rows.set_vec(rows); }
        }
        let point=(ui.get_map_hover() && self.selected.is_none()).then(||(f64::from(ui.get_map_mouse_x()),f64::from(ui.get_map_mouse_y())));
        let hover_key=(v,c,l,self.data_stamp,point);
        if self.hover_key!=Some(hover_key) {
            self.hover_key=Some(hover_key);
            let name=point.and_then(|p|c.to_mercator().and_then(|m|hit(places,v,m,p))).map(|p|p.name.as_str()).unwrap_or_default();
            if ui.get_wm_hover_text().as_str()!=name { ui.set_wm_hover_text(name.into()); }
        }
    }
    pub(crate) fn settings_key(&mut self, ui: &DesktopWindow, key: String) {
        if !self.state.enabled { return; }
        self.close(ui);
        self.key_error = None;
        self.state.change_key(key);
        self.last_tick = None;
        self.render_key = None;
        self.hover_key = None;
    }

    pub(crate) fn update(&mut self,ui:&DesktopWindow,v:Viewport,c:Camera,local:Option<&LocalCache>) {
        let enabled=ui.get_show_wikimapia();
        if enabled!=self.state.enabled {
            self.close(ui);
            self.render_key=None; self.hover_key=None; self.last_tick=None;
            self.key_error=None;
            if enabled {
                let key=load_key(ui.get_key_mode()).unwrap_or_else(|e|{self.key_error=Some(e);String::new()});
                self.state.enable(key);
            } else {
                self.state.disable();
                self.rows.set_vec(Vec::<SharedString>::new());
                ui.set_wm_hover_text("".into());ui.set_wm_status("".into());
            }
        }
        // Drain completed jobs even after disable: preserve shared State's
        // flight and per-key cooldown behavior, exactly as Iced does.
        let completed=self.poll();
        if !enabled {return;}
        let now=Instant::now(); let l=lang(ui); let view=bbox(v,c);
        if completed { self.data_stamp=stamp(self.state.places(view,l)); }
        let en=ui.get_english();
        if self.last_tick.is_none_or(|t|now.duration_since(t)>=Duration::from_millis(200)) {
            self.last_tick=Some(now);
            self.state.observe(view,l,now);
            if let Some(s)=self.selected.as_mut() {
                if let Some(status)=s.status.as_mut().filter(|s|s.pending()) {
                    match self.state.begin_details(s.ticket,now) {
                        Ok(Some(key))=>{
                            let (id,ticket,language)=(s.id,s.ticket,s.lang); status.loading();
                            self.detail=Some((ticket,self.runtime.spawn(async move {wm::fetch_details(key,id,language,USER_AGENT).await})));
                        },
                        Ok(None)=>{}, Err(e)=>status.error(e),
                    }
                }
            } else if !ui.get_map_panning() {
                if let Some((generation,key,b,page,language))=self.state.begin(now) {
                    self.page=Some((generation,self.runtime.spawn(async move {wm::fetch(key,b,page,language,USER_AGENT).await})));
                }
            }
            self.data_stamp=stamp(self.state.places(view,l));
            let status=self.state.status(view,l,|id|tr(en,id),|days|if en {format!("Wikimapia: cached (days: {days})")} else {format!("Wikimapia: кэш (дней: {days})")});
            let status=if let Some("wm_key_error")=self.key_error {format!("{} | {status}",tr(en,"wm_key_error"))} else {status};
            if ui.get_wm_status().as_str()!=status {ui.set_wm_status(status.into());}
            self.publish_detail(ui);
        }
        let source=usize::try_from(ui.get_basemap_index()).ok().and_then(BasemapSource::from_index).unwrap_or(BasemapSource::Osm);
        let (online,name)=if ui.get_garmin_active(){(None,None)}else if ui.get_local_active(){(None,local.and_then(|c|c.grid_name(ui.get_local_index())))}else{(Some(source),None)};
        let color=if is_satellite_basemap(online,name){[255,215,0]}else{[255,0,0]};
        if self.color!=Some(color) {
            self.color=Some(color); let [r,g,b]=color;
            ui.set_wm_stroke(Color::from_argb_u8(242,r,g,b));ui.set_wm_fill(Color::from_argb_u8(18,r,g,b));
        }
        self.present(ui,v,c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn place(id:u64, half:f64)->Place {Place{id,name:format!("Place {id}"),
        polygon:vec![(-half,-half),(half,-half),(half,half),(-half,half)],bounds:(-half,-half,half,half),area:4.0*half*half}}
    #[test]
    fn context_wiki_uses_measured_label_width_and_anchor_radius() {
        assert!(wiki_context_hit((100.0,100.0),(106.0,100.0),"Wiki",|_|panic!("marker needs no text measurement")));
        assert!(wiki_context_hit((100.0,100.0),(126.0,70.0),"Wiki",|_|48.0));
        assert!(!wiki_context_hit((100.0,100.0),(135.0,70.0),"Wiki",|_|48.0));
        assert!(!wiki_context_hit((100.0,100.0),(100.0,88.0),"Wiki",|_|panic!("stem is not a label")));
    }

    #[test]
    fn hit_uses_topmost_and_minimum_drawn_size() {
        let v=Viewport::new(100.,100.,2.).unwrap();let m=MercatorView{cx:0.,cy:0.,scale:1.};
        let places=[place(1,20.),place(2,5.),place(3,1.)];
        assert_eq!(hit(&places,v,m,(50.,50.)).unwrap().id,2);
        assert_eq!(hit(&places,v,m,(65.,50.)).unwrap().id,1);
        assert!(hit(&places,v,m,(90.,90.)).is_none());
        assert_eq!(paths(&places,v,m).len(),2);
    }
    #[test]
    fn paths_match_logical_camera_not_physical_dpi() {
        let m=MercatorView{cx:0.,cy:0.,scale:1.};let places=[place(1,10.)];
        let a=paths(&places,Viewport::new(100.,100.,1.).unwrap(),m);
        let b=paths(&places,Viewport::new(100.,100.,2.).unwrap(),m);
        assert_eq!(a,b);assert_eq!(a[0].as_str(),"M40.00 60.00L60.00 60.00L60.00 40.00L40.00 40.00Z");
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
