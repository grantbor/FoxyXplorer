//! Slint adapter for the independent, transient drawing overlay. Committed
//! session geometry is not in this model; the draft never participates in
//! history, autosave, object hit-testing or the main geometry tile cache.
use crate::{DesktopWindow, DesktopDraftMarker, DesktopDraftLabel};
use foxy_core::{domain::{Track,TrackPoint},map::xyz::{Camera,Viewport},track_style::ordinary_track_colors};
use foxy_render::{drawing,geometry::Point};
use slint::{Color,VecModel};
use std::{collections::hash_map::RandomState,hash::BuildHasher,rc::Rc,sync::Arc};

pub(crate) struct Draft {
    pub points: Vec<Point>, // longitude, latitude, full precision
    pub target: Option<Arc<Track>>,
    pub color: [u8;3],
    pub freehand: bool,
}

impl Draft {
    pub fn new(target: Option<Arc<Track>>) -> Self {
        let color = target.as_ref().map(|t|t.props.line_color).unwrap_or_else(|| {
            // Same built-in candidate set as the default Iced palette. Do not
            // read or write the separate stable application's profile here.
            let colors=ordinary_track_colors(&[[255,0,0],[0,0,255],[0,128,0],
                [255,255,255],[0,255,255],[255,255,0],[255,0,255],[0,255,0],[0,0,0]]);
            colors[(RandomState::new().hash_one(0u64) % colors.len() as u64) as usize]
        });
        Self {points:Vec::new(),target,color,freehand:false}
    }

    /// A press alone does not choose a continuation target or clear selection.
    pub fn start_freehand(point: Point) -> Self {
        let mut draft=Self::new(None);
        draft.freehand=true;
        draft.points.push(point);
        draft
    }

    /// Legacy Freehand samples at >=3 logical pixels from the last fix,
    /// using the *current* projection (not DPI or the last mouse event).
    pub fn should_sample(&self,v:Viewport,c:Camera,screen:Point)->bool {
        self.points.last().and_then(|&(lon,lat)|foxy_core::map::xyz::project_world(lat,lon))
            .is_some_and(|world| {
                let (x,y)=c.projection(v).world_to_screen(world);
                (screen.0-x).hypot(screen.1-y)>=3.0
            })
    }

    pub fn valid_point((lon,lat):Point)->bool {
        foxy_core::map::xyz::project_world(lat,lon).is_some()
    }

    pub fn prepared_points(&self, tolerance_m: f64)->Option<Vec<TrackPoint>> {
        if self.points.len()<2 || !self.points.iter().copied().all(Self::valid_point) {return None;}
        let raw:Vec<_>=self.points.iter().map(|&(lon,lat)|TrackPoint {lon,lat,ele:None,time:None,hdop:None,speed_m_s:None}).collect();
        Some(if self.freehand {
            foxy_core::domain::simplify::simplify_points(&raw,tolerance_m)
        } else {raw})
    }
}

pub(crate) fn label_model(labels:Vec<drawing::DraftLabel>)->slint::ModelRc<DesktopDraftLabel> {
    let rows=labels.into_iter().map(|l|DesktopDraftLabel {left:l.left as f32,top:l.top as f32,
        label_width:l.width as f32,label_height:l.height as f32,text:l.text.into(),total:l.total}).collect::<Vec<_>>();
    Rc::new(VecModel::from(rows)).into()
}

pub(crate) fn clear_vertex_move(ui:&DesktopWindow) {
    ui.set_vertex_move_line("".into()); ui.set_vertex_move_markers("".into());
    ui.set_vertex_move_measurement_line("".into());
    ui.set_vertex_move_labels(label_model(Vec::new()));
}

#[derive(Default)]
pub(crate) struct Layer {
    previous: Option<(usize,Viewport,Camera,Option<Point>,bool,bool)>,
    declination: Option<(Camera,Option<f64>)>,
}

impl Layer {
    // A replacement point can restore the old length before the next frame.
    pub fn invalidate(&mut self) {
        self.previous = None;
    }

    pub fn clear(&mut self,ui:&DesktopWindow) {
        self.previous=None; self.declination=None;
        ui.set_draw_active(false);
        ui.set_draw_line("".into()); ui.set_draw_pending("".into());
        ui.set_draw_markers(Rc::new(VecModel::<DesktopDraftMarker>::default()).into());
        ui.set_draw_labels(Rc::new(VecModel::<DesktopDraftLabel>::default()).into());
    }

    pub fn update(&mut self,ui:&DesktopWindow,draft:&Draft,v:Viewport,c:Camera,cursor:Option<Point>) {
        let english=ui.get_english();
        let cursor=if draft.freehand {None} else {cursor};
        let key=(draft.points.len(),v,c,cursor,english,draft.freehand);
        if self.previous==Some(key) {return;}
        self.previous=Some(key);
        if !draft.freehand && self.declination.as_ref().is_none_or(|(old,_)|*old!=c) {
            let (lat,lon)=c.lat_lon(); let (year,ordinal)=foxy_services::calendar::local_today();
            self.declination=Some((c,declination::declination_deg(lat,lon,year,ordinal).ok()));
        }
        let frame=if draft.freehand {drawing::freehand_frame(&draft.points,v,c)} else {
            drawing::frame(&draft.points,v,c,cursor,self.declination.and_then(|(_,d)|d),english)
        };
        ui.set_draw_color(Color::from_rgb_u8(draft.color[0],draft.color[1],draft.color[2]));
        ui.set_draw_line(frame.line.into()); ui.set_draw_pending(frame.pending.into());
        let markers=frame.markers.into_iter().map(|(x,y)|DesktopDraftMarker {x:x as f32,y:y as f32}).collect::<Vec<_>>();
        ui.set_draw_markers(Rc::new(VecModel::from(markers)).into());
        ui.set_draw_labels(label_model(frame.labels));
        ui.set_draw_active(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freehand_preparation_uses_existing_dp_not_preview_lod() {
        let raw=[(0.0,0.0),(0.00001,0.0),(0.0001,0.0001),(0.00019,0.00001),(0.0002,0.0)];
        let mut draft=Draft::start_freehand(raw[0]);
        draft.points.extend_from_slice(&raw[1..]);
        let result=draft.prepared_points(foxy_core::domain::simplify::DEFAULT_TOLERANCE_M).unwrap();
        assert_eq!(result.iter().map(|p|(p.lon,p.lat)).collect::<Vec<_>>(),vec![raw[0],raw[2],raw[4]]);
        assert_eq!(draft.points,raw);
        draft.freehand=false;
        assert_eq!(draft.prepared_points(foxy_core::domain::simplify::DEFAULT_TOLERANCE_M).unwrap().len(),raw.len());
    }

    #[test]
    fn freehand_sampling_uses_current_camera_after_zoom_or_pan() {
        let v=Viewport::new(800.0,600.0,2.0).unwrap();
        let mut c=Camera::from_lat_lon(0.0,0.0,12.0).unwrap();
        let draft=Draft::start_freehand((0.0,0.0));
        assert!(!draft.should_sample(v,c,(402.9,300.0)));
        assert!(draft.should_sample(v,c,(403.0,300.0)));
        c.pan_by(20.0,-10.0); c.zoom+=1.0;
        let screen=c.projection(v).world_to_screen((0.5,0.5));
        assert!(!draft.should_sample(v,c,screen));
        assert!(draft.should_sample(v,c,(screen.0+3.1,screen.1)));
    }
}
