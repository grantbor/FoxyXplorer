//! Shared Slint Wikimapia display. Platform code supplies credentials,
//! language, map interaction and basemap classification; the same scheduler,
//! cache, vector rendering, hit testing and details are used on both clients.
use crate::DesktopWindow;
use foxy_core::map::{MercatorView, xyz::{Camera, Viewport}};
use foxy_services::wikimapia::{self as wm, Bbox, DetailRefresh, DetailStatus, Details, Page, Place, State};
use slint::{Color, Model, SharedString, VecModel};
use std::{fmt::Write as _, hash::{DefaultHasher, Hash, Hasher}, io, rc::Rc,
    time::{Duration, Instant}};
use tokio::{runtime::Runtime, task::JoinHandle};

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
fn lang(english:bool)->&'static str { if english {"en"} else {"ru"} }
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
#[cfg(not(target_os = "android"))]
const USER_AGENT:&str=concat!("FoxyXplorer/",env!("FOXY_APP_VERSION"));
#[cfg(target_os = "android")]
const USER_AGENT:&str=concat!("FoxyXplorer-Android/",env!("CARGO_PKG_VERSION"));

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
            .enable_all().thread_name("foxy-wikimapia").build()?;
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
    pub(crate) fn place_at(&self,ui:&DesktopWindow,v:Viewport,c:Camera,point:(f64,f64),english:bool)
        -> Option<(u64,String)> {
        if !self.state.enabled || !ui.get_show_wikimapia() { return None; }
        let m=c.to_mercator()?;
        hit(self.state.places(bbox(v,c),lang(english)),v,m,point)
            .map(|p|(p.id,p.name.clone()))
    }
    pub(crate) fn select_place(&mut self,ui:&DesktopWindow,id:u64,name:String,english:bool) {
        if !self.state.enabled || !ui.get_show_wikimapia() { return; }
        self.close(ui);
        self.selected=Some(Selection{id,name,lang:lang(english),ticket:0,status:None});
        ui.set_wm_selected(true);
        self.request_details_for(ui,english);
    }
    pub(crate) fn request_details_for(&mut self,ui:&DesktopWindow,english:bool) {
        if let Some(s)=self.selected.as_mut() {
            if s.status.is_none() {
                s.ticket=self.state.new_detail_ticket();
                s.status=Some(self.state.cached_details(s.id,s.lang));
                ui.set_wm_detail_active(true);
            }
        }
        self.publish_detail(ui,english);
    }
    pub(crate) fn selected_url(&self) -> Option<String> {
        self.selected.as_ref().map(|s|wm::place_url(s.id))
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
    fn publish_detail(&self,ui:&DesktopWindow,en:bool) {
        let Some(s)=self.selected.as_ref() else { return; };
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
    pub(crate) fn present_for(&mut self,ui:&DesktopWindow,v:Viewport,c:Camera,english:bool,hover:Option<(f64,f64)>) {
        if !self.state.enabled || !ui.get_show_wikimapia() {return;}
        let l=lang(english);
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
        let point=hover.filter(|_|self.selected.is_none());
        let hover_key=(v,c,l,self.data_stamp,point);
        if self.hover_key!=Some(hover_key) {
            self.hover_key=Some(hover_key);
            let name=point.and_then(|p|c.to_mercator().and_then(|m|hit(places,v,m,p))).map(|p|p.name.as_str()).unwrap_or_default();
            if ui.get_wm_hover_text().as_str()!=name { ui.set_wm_hover_text(name.into()); }
        }
    }
    pub(crate) fn set_key(&mut self, ui: &DesktopWindow, key: Result<String, &'static str>) {
        if !self.state.enabled { return; }
        self.close(ui);
        self.key_error = None;
        let key=key.unwrap_or_else(|e|{self.key_error=Some(e);String::new()});
        self.state.change_key(key);
        self.last_tick = None;
        self.render_key = None;
        self.hover_key = None;
    }

    pub(crate) fn update_for(&mut self,ui:&DesktopWindow,v:Viewport,c:Camera,
        english:bool,hover:Option<(f64,f64)>,panning:bool,satellite:bool,
        load_key:impl FnOnce()->Result<String,&'static str>) {
        let enabled=ui.get_show_wikimapia();
        if enabled!=self.state.enabled {
            self.close(ui);
            self.render_key=None; self.hover_key=None; self.last_tick=None;
            self.key_error=None;
            if enabled {
                let key=load_key().unwrap_or_else(|e|{self.key_error=Some(e);String::new()});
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
        let now=Instant::now(); let l=lang(english); let view=bbox(v,c);
        let en=english;
        if completed { self.data_stamp=stamp(self.state.places(view,l)); }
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
            } else if !panning {
                if let Some((generation,key,b,page,language))=self.state.begin(now) {
                    self.page=Some((generation,self.runtime.spawn(async move {wm::fetch(key,b,page,language,USER_AGENT).await})));
                }
            }
            self.data_stamp=stamp(self.state.places(view,l));
            let status=self.state.status(view,l,|id|tr(en,id),|days|if en {format!("Wikimapia: cached (days: {days})")} else {format!("Wikimapia: кэш (дней: {days})")});
            let status=if let Some("wm_key_error")=self.key_error {format!("{} | {status}",tr(en,"wm_key_error"))} else {status};
            if ui.get_wm_status().as_str()!=status {ui.set_wm_status(status.into());}
            self.publish_detail(ui,en);
        }
        let color=if satellite{[255,215,0]}else{[255,0,0]};
        if self.color!=Some(color) {
            self.color=Some(color); let [r,g,b]=color;
            ui.set_wm_stroke(Color::from_argb_u8(242,r,g,b));ui.set_wm_fill(Color::from_argb_u8(18,r,g,b));
        }
        self.present_for(ui,v,c,english,hover);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn place(id:u64, half:f64)->Place {Place{id,name:format!("Place {id}"),
        polygon:vec![(-half,-half),(half,-half),(half,half),(-half,half)],bounds:(-half,-half,half,half),area:4.0*half*half}}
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
    fn dataset_stamp_changes_with_geometry_and_names() {
        let mut p=place(1,10.);let a=stamp(std::slice::from_ref(&p));
        p.name.push('x');let b=stamp(std::slice::from_ref(&p));assert_ne!(a,b);
        p.polygon[0].0+=1.;assert_ne!(b,stamp(&[p]));
    }
}
