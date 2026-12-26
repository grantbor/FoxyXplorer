//! Mobile property transaction. No draft is written to the session or source
//! file until Apply (or the explicit, successful track Save) completes.
use crate::{AndroidWindow, GeoLabel, MobilePropertyState, MobileSwatch, geodata::Dataset,
    map::{Camera, Viewport}, mobile_export::{Format, ObjectId, Plan}};
use foxy_core::{coordinates::{format_decimal_pair, parse_search_coords},
    domain::{AreaKind, FileSource, FillType, LineStyle, PolyType, Track, TrackProps, Waypoint},
    properties::{self, TrackPropertyEdit as T, WaypointPropertyEdit as W},
    track_style::{build_template, EXTENDED_TRACK_PALETTE}, waypoint_categories};
use slint::{Color, SharedString, VecModel};
use std::{rc::Rc, sync::Arc};

const CALLSIGNS: [&str; 8] = ["Lisa","Veter","Kinolog","BPLA","Bort","Zadacha","Avtonom","Pegas"];
const TRACK_COLORS: [[u8;3];9] = [[255,0,0],[0,0,255],[0,128,0],[255,255,255],
    [0,255,255],[255,255,0],[255,0,255],[0,255,0],[0,0,0]];
const LINE_STYLES: [LineStyle;5] = [LineStyle::Solid,LineStyle::Dash,LineStyle::Dot,LineStyle::DashDot,LineStyle::DashDotDot];
const FILL_STYLES: [FillType;8] = [FillType::None,FillType::Solid,FillType::Diagonal1,FillType::Diagonal2,
    FillType::CrossHatch,FillType::DiagCross,FillType::Horizontal,FillType::Vertical];

fn color([r,g,b]:[u8;3]) -> Color { Color::from_rgb_u8(r,g,b) }
fn hex([r,g,b]:[u8;3]) -> SharedString { format!("#{r:02X}{g:02X}{b:02X}").into() }
fn rgb(text: &str) -> Option<[u8;3]> {
    let text=text.trim(); let text=text.strip_prefix('#').unwrap_or(text);
    if text.len()!=6 || !text.bytes().all(|b| b.is_ascii_hexdigit()) {return None;}
    Some([u8::from_str_radix(&text[..2],16).ok()?,u8::from_str_radix(&text[2..4],16).ok()?,
        u8::from_str_radix(&text[4..],16).ok()?])
}
fn source(source:&FileSource) -> SharedString {
    match source {
        FileSource::File {path,..} | FileSource::Synced {path} => path.to_string_lossy().as_ref().into(),
        FileSource::New => "Создан в сессии".into(),
    }
}
fn protected(source:&FileSource) -> bool { matches!(source,FileSource::Synced{..}) }
fn swatches(colors:&[[u8;3]]) -> slint::ModelRc<MobileSwatch> {
    Rc::new(VecModel::from(colors.iter().map(|&c| MobileSwatch {shade:color(c),code:hex(c)})
        .collect::<Vec<_>>())).into()
}
pub fn install(ui:&AndroidWindow) {
    ui.set_prop_track_colors(swatches(&TRACK_COLORS));
    let mut points=waypoint_categories::background_colors();
    points.retain(|c| *c != [0,0,0]);
    ui.set_prop_point_colors(swatches(&points));
    ui.set_prop_more_colors(swatches(&EXTENDED_TRACK_PALETTE));
    ui.set_prop_text_colors(swatches(&[[0,0,0],[255,255,255]]));
    let mut names:Vec<SharedString>=vec!["Без категории".into()];
    names.extend(waypoint_categories::all().iter().map(|c|c.name.as_str().into()));
    ui.set_prop_categories(Rc::new(VecModel::from(names)).into());
}

enum Draft {
    Track { original:Arc<Track>, preview:Arc<Track>, props:TrackProps },
    Point { original:Waypoint, preview:Waypoint },
}
pub struct Editor {
    draft:Draft,
    display:MobilePropertyState,
    invalid:u16,
    declination:f64,
    new_point:bool,
    preview_view:Option<(Viewport, Camera)>,
}

impl Editor {
    pub fn new(data:&Dataset,id:ObjectId,declination:f64)->Option<Self> {
        let draft=match id {
            ObjectId::Track(id)=>{
                let track=Arc::new(data.tracks().find(|t|t.id==id)?.clone());
                let props=properties::track_draft(&track);
                Draft::Track{original:track.clone(),preview:track,props}
            }
            ObjectId::Waypoint(id)=>{
                let point=data.waypoints().find(|w|w.id==id)?.clone();
                Draft::Point{original:point.clone(),preview:point}
            }
        };
        let mut editor=Self{draft,display:MobilePropertyState::default(),invalid:0,declination,
            new_point:false,preview_view:None};
        editor.refresh(None);
        Some(editor)
    }

    pub fn new_waypoint(point:Waypoint, declination:f64) -> Self {
        let draft=Draft::Point{original:point.clone(),preview:point};
        let mut editor=Self{draft,display:MobilePropertyState::default(),invalid:0,declination,
            new_point:true,preview_view:None};
        editor.refresh(None);
        editor
    }

    pub fn is_new_point(&self) -> bool { self.new_point }

    /// Match the committed map label's anchor and colors, but keep the
    /// provisional point outside the dataset, raster cache, and session.
    pub fn update_preview(&mut self, ui:&AndroidWindow, v:Viewport, c:Camera) {
        if !self.new_point || self.preview_view==Some((v,c)) { return; }
        self.preview_view=Some((v,c));
        let Draft::Point{preview:w,..}=&self.draft else {return;};
        let rows=foxy_render::layers::WaypointAnchor::new(w)
            .and_then(|anchor| anchor.screen(c.projection(v),v))
            .map(|(x,y)| GeoLabel {
                anchor_x:x as f32, anchor_y:y as f32, name:w.name.as_str().into(),
                background:color(w.bg_color), foreground:color(w.text_color), selected:false,
                arrow_angle:w.azimuth.map_or(-1.0, |a| {
                    if self.declination.is_finite() { (a as f64 + self.declination).rem_euclid(360.0) as f32 } else { a as f32 }
                }),
            }).into_iter().collect::<Vec<_>>();
        ui.set_draft_waypoint_labels(Rc::new(VecModel::from(rows)).into());
    }

    pub fn publish(&self,ui:&AndroidWindow) {ui.set_prop_data(self.display.clone());}
    fn mark(&mut self, field:i32, valid:bool) {
        let bit=1u16<<field;
        if valid {self.invalid&=!bit;} else {self.invalid|=bit;}
    }
    fn valid(&self)->bool { self.invalid==0 }
    fn readonly(&self)->bool { self.display.readonly }

    fn refresh(&mut self, raw:Option<(i32,&str)>) {
        self.preview_view=None;
        let d=&mut self.display;
        d.new_point=self.new_point;
        let invalid=self.invalid;
        let keep=|field:i32| invalid&(1u16<<field)!=0;
        match &self.draft {
            Draft::Track {original,props:p,..}=>{
                d.tracks=true; d.readonly=protected(&original.source); d.source=source(&original.source);
                d.name=p.description.as_str().into(); d.date=p.date_str.as_str().into();
                d.callsign=CALLSIGNS.iter().position(|c|*c==p.callsign.as_str()).map_or(-1,|i|i as i32);
                if !keep(3) {d.num1=p.num1.to_string().into();}
                if !keep(4) {d.num2=p.num2.map(|n|n.to_string()).unwrap_or_default().into();}
                d.suffix=p.suffix.as_str().into();
                if !keep(6) {d.line_width=p.line_width.to_string().into();}
                d.line_color=color(p.line_color);
                if !keep(7) {d.line_hex=hex(p.line_color);}
                d.line_style=LINE_STYLES.iter().position(|s|s==&p.line_style).unwrap_or(0) as i32;
                d.polygon=original.area.is_some()||p.poly_type==PolyType::Polygon;
                d.area=match &original.area {None=>0,Some(AreaKind::Circle{..})=>1,Some(AreaKind::Polygon)=>2};
                d.fill_color=color(p.fill_color);
                if !keep(12) {d.fill_hex=hex(p.fill_color);}
                d.fill_style=FILL_STYLES.iter().position(|s|s==&p.fill_type).unwrap_or(0) as i32;
                d.template=build_template(p).into();
                if let Some((field,text))=raw {
                    match field {
                        3 if keep(3)=>d.num1=text.into(),
                        4 if keep(4)=>d.num2=text.into(),
                        6 if keep(6)||text.replace(',',".").parse::<f32>().ok()==Some(p.line_width)=>d.line_width=text.into(),
                        7 if keep(7)=>d.line_hex=text.into(),
                        12 if keep(12)=>d.fill_hex=text.into(),
                        _=>{}
                    }
                }
            }
            Draft::Point {original,preview:w}=>{
                d.tracks=false;d.readonly=protected(&original.source);
                d.source=if self.new_point {"Будет создана в сессии".into()} else {source(&original.source)};
                d.name=w.name.as_str().into();d.description=w.description.as_deref().unwrap_or("").into();
                // Keep the user's coordinate expression while editing unrelated fields.
                if d.coordinates.is_empty() && !keep(2) {d.coordinates=format_decimal_pair(w.lat,w.lon).into();}
                if !keep(4) {d.elevation=w.ele.map(|v|v.to_string()).unwrap_or_default().into();}
                if !keep(5) {d.azimuth=w.azimuth.map(|v|v.to_string()).unwrap_or_default().into();}
                d.category=w.category_code.as_ref().map_or(0,|code|waypoint_categories::all().iter()
                    .position(|c|&c.code==code).map_or(-1,|i|i as i32+1));
                d.unknown_category=if d.category<0 {w.category_code.as_deref().unwrap_or("").into()} else {"".into()};
                d.background_color=color(w.bg_color);d.text_color=color(w.text_color);
                if !keep(6) {d.background_hex=hex(w.bg_color);}
                if let Some((field,text))=raw {
                    match field {
                        2=>d.coordinates=text.into(),
                        4=>d.elevation=text.into(),
                        5=>d.azimuth=text.into(),
                        6 if keep(6)=>d.background_hex=text.into(),
                        _=>{}
                    }
                }
            }
        }
        d.valid=invalid==0;
        d.error=if invalid==0 {"".into()} else if d.tracks {
            "Проверьте номер, толщину линии и цвет (#RRGGBB).".into()
        } else {"Проверьте координаты, высоту, азимут и цвет.".into()};
    }

    pub fn edit(&mut self,field:i32,value:&str,grid:Option<&grid::Grid>) {
        if self.readonly() || !(0..=13).contains(&field) {return;}
        let mut moved=false;
        let accepted=match &mut self.draft {
            Draft::Track{original,preview,props}=>{
                let command=match field {
                    0=>Some(T::Description(value.into())),
                    1=>Some(T::Date(value.into())),
                    2=>value.parse::<usize>().ok().and_then(|i|CALLSIGNS.get(i)).map(|s|T::Callsign((*s).into())),
                    3=>Some(T::Num1(value.into())),
                    4=>(value.is_empty()||value.parse::<u32>().is_ok()).then(||T::Num2(value.into())),
                    5=>Some(T::Suffix(value.into())),
                    6=>{let v=value.replace(',',".");v.parse::<f32>().is_ok_and(|n|(1.0..=foxy_render::scene::MAX_LINE_WIDTH).contains(&n)).then(||T::Width(v))},
                    7=>rgb(value).map(T::LineColor),
                    8=>Some(T::Date(foxy_services::calendar::local_date_offset(0))),
                    9=>Some(T::Date(foxy_services::calendar::local_date_offset(-1))),
                    10=>value.parse::<usize>().ok().and_then(|i|LINE_STYLES.get(i)).cloned().map(T::LineStyle),
                    11 if original.area.is_none()=>match value {"0"=>Some(T::PolyType(PolyType::Line)),"1"=>Some(T::PolyType(PolyType::Polygon)),_=>None},
                    12=>rgb(value).map(T::FillColor),
                    13=>value.parse::<usize>().ok().and_then(|i|FILL_STYLES.get(i)).cloned().map(T::FillType),
                    _=>None,
                };
                command.is_some_and(|cmd|properties::edit_track_draft(props,cmd)
                    && properties::preview_track(std::slice::from_mut(preview),original.id,props))
            }
            Draft::Point{preview:w,..}=>{
                let command=match field {
                    0=>Some(W::Name(value.into())),
                    1=>Some(W::Description(value.into())),
                    2=>{
                        let old=(w.lat,w.lon);
                        let shown=parse_search_coords(&format_decimal_pair(old.0,old.1),None,0.0);
                        let pair=parse_search_coords(value,grid,self.declination).map(|(mut lat,mut lon)|{
                            if let Some((a,b))=shown {if lat==a {lat=old.0;} if lon==b {lon=old.1;}}
                            (lat,lon)
                        });
                        if pair==Some(old) {
                            self.mark(field,true);self.refresh(Some((field,value)));return;
                        }
                        moved=pair.is_some();
                        pair.map(|(lat,lon)|W::Coordinates{lat,lon})
                    }
                    3=>value.parse::<usize>().ok().and_then(|i|if i==0 {Some(W::Category{code:None,color:None})}
                        else {waypoint_categories::all().get(i-1).map(|c| W::Category{code:Some(c.code.clone()),color:c.color})}),
                    4=>{let v=value.trim().replace(',',".");(v.is_empty()||v.parse::<f64>().is_ok_and(f64::is_finite)).then(||W::Elevation(v))},
                    5=>Some(W::Azimuth(value.into())),
                    6=>rgb(value).map(W::BackgroundColor),
                    7=>rgb(value).filter(|c| *c==[0,0,0]||*c==[255,255,255]).map(W::TextColor),
                    _=>None,
                };
                command.is_some_and(|cmd|properties::edit_waypoint_draft(w,cmd))
            }
        };
        self.mark(field,accepted);
        if accepted && moved {self.mark(4,true);}
        if let Draft::Track{props,..}=&self.draft {
            if props.callsign=="Zadacha" {self.invalid &= !(1<<4);}
            if props.poly_type==PolyType::Line {self.invalid &= !(1<<12);}
        }
        if accepted && field==3 && matches!(&self.draft,Draft::Point{..}) {self.mark(6,true);}
        self.refresh(Some((field,value)));
    }

    pub fn export(&self,format:Format)->Result<Plan,String> {
        if self.readonly()||!self.valid() {return Err("Проверьте свойства трека".into());}
        match &self.draft {
            Draft::Track{preview,..}=>Plan::track(preview.as_ref().clone(),format),
            _=>Err("Выбран не трек".into())
        }
    }

    /// Build a new dataset without mutating the live map. Reject replacement
    /// of the edited object and all FoxySync-owned receiver slots.
    pub fn commit(&self,data:&Dataset,saved:bool)->Result<Option<Dataset>,String> {
        if self.readonly()||!self.valid() {return Err("Изменения недоступны".into());}
        let mut result=data.clone();
        match &self.draft {
            Draft::Track{original,preview,..}=>{
                let current=result.track_mut(original.id).ok_or("Трек исчез из сессии")?;
                if protected(&current.source)||current.source!=original.source||current.props!=original.props||
                    current.name!=original.name||current.segments.identity()!=original.segments.identity() {
                    return Err("Трек изменился. Откройте свойства заново.".into());
                }
                let mut next=preview.as_ref().clone();
                if saved {properties::finish_track_save(&mut next);}
                if next.props==current.props&&next.name==current.name&&next.color==current.color {return Ok(None);}
                next.visible=current.visible;
                *current=next;
            }
            Draft::Point{original,preview}=>{
                if self.new_point {
                    if saved {return Err("Новая точка ещё не создана".into());}
                    // Unchanged defaults are a valid creation, not a no-op.
                    result.insert_new_waypoint(preview.clone())?;
                    return Ok(Some(result));
                }
                let current=result.waypoint_mut(original.id).ok_or("Точка исчезла из сессии")?;
                if protected(&current.source)||current!=original {return Err("Точка изменилась. Откройте свойства заново.".into());}
                if preview==current {return Ok(None);}
                *current=preview.clone();
            }
        }
        Ok(Some(result))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_point_accepts_defaults_and_existing_editor_does_not_duplicate() {
        let data=Dataset::default();
        let original=data.new_waypoint_draft(83.123456789,55.123456789).unwrap();
        let editor=Editor::new_waypoint(original.clone(),0.0);
        assert!(editor.is_new_point());
        assert_eq!(data.waypoints().count(),0);
        let committed=editor.commit(&data,false).unwrap().unwrap();
        assert_eq!(committed.waypoints().collect::<Vec<_>>(),vec![&original]);
        let existing=Editor::new(&committed,ObjectId::Waypoint(original.id),0.0).unwrap();
        assert!(!existing.is_new_point());
        assert!(existing.commit(&committed,false).unwrap().is_none());
    }

    #[test]
    fn new_point_uses_same_properties_and_rejects_invalid_coordinates() {
        let data=Dataset::default();
        let point=data.new_waypoint_draft(83.0,55.0).unwrap();
        let mut editor=Editor::new_waypoint(point,0.0);
        editor.edit(0,"Камера",None);
        editor.edit(1,"Описание",None);
        editor.edit(6,"#FF0000",None);
        editor.edit(2,"не координаты",None);
        assert!(editor.commit(&data,false).is_err());
        editor.edit(2,"55.5 83.5",None);
        let committed=editor.commit(&data,false).unwrap().unwrap();
        let point=committed.waypoints().next().unwrap();
        assert_eq!((point.lat,point.lon),(55.5,83.5));
        assert_eq!(point.name,"Камера");
        assert_eq!(point.description.as_deref(),Some("Описание"));
        assert_eq!(point.bg_color,[255,0,0]);
        assert_eq!(point.source,FileSource::New);
        assert_eq!(data.waypoints().count(),0);
    }
}
