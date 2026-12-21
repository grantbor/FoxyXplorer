//! Map context menus: immutable targets and an explicit inventory of actions.
//! Keep pending editor commands visible but disabled until their own stages.
use crate::DesktopMapMenuItem;
use std::sync::Arc;
use foxy_core::{domain::{Track, Waypoint, can_split_track_at_vertex},
    map::{hit::{VertexRef, nearest_source_vertex_by_distance}, xyz::{Camera, Viewport, Projection, project_world}},
    session::WikiPoint};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PlaceTarget { pub id: u64, pub name: String }

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Target {
    Object { track: bool, id: u64 },
    Reference,
    Map(Option<PlaceTarget>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub(crate) enum Command {
    CopyCoordinates = 0, Properties = 1, Fit = 2, Delete = 3,
    WikimapiaInfo = 4, WikimapiaOpen = 5,
    AddWaypoint = 6, ProjectWaypoint = 7, TrackList = 8, Clean = 9,
    Split = 10, EditTrack = 11, EditArea = 12, AreaToTrack = 13,
}

struct Entry { command: Command, label: &'static str, available: bool }

/// A delayed context action owns the immutable version it was picked on.
/// A live track with the same ID but different geometry must not be split.
#[derive(Clone)]
pub(crate) struct SplitTarget {
    pub source: Arc<Track>,
    pub vertex: VertexRef,
}

pub(crate) struct Menu {
    pub target: Target,
    pub title: String,
    pub coordinates: Option<(f64, f64)>, // latitude, longitude, never rounded here
    pub split_target: Option<SplitTarget>,
    pub area_conversion_target: Option<Arc<Track>>,
    entries: Vec<Entry>,
}

pub(crate) fn map_coordinates(v: Viewport, c: Camera, point: (f64,f64)) -> Option<(f64,f64)> {
    let (x,y) = c.projection(v).screen_to_world(point);
    // At very wide views the viewport can extend past the one XYZ world.
    // Do not turn a click on that blank area into a clamped position.
    Camera::from_xyz(foxy_core::map::XyzView { x,y,zoom:c.zoom }).map(Camera::lat_lon)
}

impl Menu {
    fn new(target: Target, title: String, coordinates: Option<(f64,f64)>) -> Self {
        Self { target, title, coordinates, split_target: None, area_conversion_target: None, entries: Vec::new() }
    }

    fn add(&mut self, command: Command, english: bool, en: &'static str, ru: &'static str, available: bool) {
        self.entries.push(Entry { command, label: if english { en } else { ru }, available });
    }

    fn copy(&mut self, en: bool) {
        self.add(Command::CopyCoordinates,en,"Copy coordinates","Копировать координаты",self.coordinates.is_some());
    }

    fn add_waypoint(&mut self, en: bool, named: bool) {
        self.add(Command::AddWaypoint,en,
            if named { "Add named waypoint" } else { "Add waypoint here" },
            if named { "Создать WPT с именем" } else { "Создать WPT здесь" },
            self.coordinates.is_some_and(|(lat,lon)| lat.abs() <= 90.0 && lon.abs() <= 180.0));
    }

    fn properties(&mut self, en: bool) { self.add(Command::Properties,en,"Properties","Свойства",true); }
    fn delete(&mut self, en: bool, allowed: bool) {
        self.add(Command::Delete,en,
            if allowed { "Remove from session" } else { "FoxySync: missing source slot" },
            if allowed { "Удалить из сессии" } else { "FoxySync: неизвестна позиция в файле" },allowed);
    }

    pub fn waypoint(w: &Waypoint, en: bool, removable: bool) -> Self {
        let mut menu = Self::new(Target::Object { track:false,id:w.id },w.name.clone(),Some((w.lat,w.lon)));
        menu.copy(en);
        menu.properties(en);
        menu.add(Command::ProjectWaypoint,en,"Project waypoint","Проекция WPT",true);
        menu.delete(en,removable);
        menu
    }

    pub fn track(t: &Track, point: Option<(f64,f64)>, en: bool, removable: bool, expert: bool) -> Self {
        let mut menu = Self::new(Target::Object { track:true,id:t.id },t.name.clone(),point);
        menu.copy(en);
        menu.add_waypoint(en,false);
        menu.properties(en);
        if t.area.is_none() {
            menu.add(Command::TrackList,en,"TrackList","Список точек",true);
            menu.add(Command::Clean,en,
                if expert { "Inspect track" } else { "Clean" },
                if expert { "Инспекция трека" } else { "Очистить" },removable || expert);
        }
        menu.add(Command::Fit,en,"Fit to screen","Вместить в экран",true);
        if t.area.is_none() {
            menu.add(Command::Split,en,"Split here","Разделить здесь",false);
            if removable && t.segments.iter().any(|s| !s.points.is_empty()) {
                menu.add(Command::EditTrack,en,"Edit track","Редактировать трек",true);
            }
        } else {
            let editable=crate::desktop_areas::editable_area(t);
            menu.add(Command::EditArea,en,"Edit area","Редактировать область",removable && editable);
            menu.add(Command::AreaToTrack,en,"Convert to track","В трек",removable);
        }
        menu.delete(en,removable);
        menu
    }

    /// Match Iced: pick the nearest *original* vertex of the hit track in
    /// screen space, even if it is an endpoint. Do not silently substitute
    /// a different eligible vertex or split an interpolated/LOD position.
    pub fn capture_split(mut self, track: &Arc<Track>, projection: Projection, pointer: (f64,f64)) -> Self {
        if self.target != (Target::Object { track:true, id:track.id }) || !track.visible
            || self.allowed(Command::Delete as i32).is_none() { return self; }
        let Some(vertex) = nearest_source_vertex_by_distance(track, f64::MAX, |p| {
            let Some(world) = project_world(p.lat,p.lon) else { return f64::INFINITY; };
            let screen = projection.world_to_screen(world);
            (screen.0-pointer.0).hypot(screen.1-pointer.1)
        }) else { return self; };
        if !can_split_track_at_vertex(track,vertex.segment,vertex.point) { return self; }
        if let Some(entry) = self.entries.iter_mut().find(|e| e.command == Command::Split) {
            entry.available = true;
            self.split_target = Some(SplitTarget { source:track.clone(),vertex });
        }
        self
    }

    /// Capture the exact Area version hit by the map. A stale context must
    /// not change a replacement object that merely has the same ID.
    pub fn capture_area_conversion(mut self, track: &Arc<Track>) -> Self {
        if self.target == (Target::Object { track:true, id:track.id })
            && track.visible && track.area.is_some()
            && self.allowed(Command::AreaToTrack as i32).is_some() {
            self.area_conversion_target = Some(track.clone());
        } else { self.disable_area_conversion(); }
        self
    }

    pub fn disable_area_conversion(&mut self) {
        self.area_conversion_target = None;
        if let Some(entry) = self.entries.iter_mut().find(|e| e.command == Command::AreaToTrack) {
            entry.available = false;
        }
    }

    pub fn disable_split(&mut self) {
        self.split_target = None;
        if let Some(entry) = self.entries.iter_mut().find(|e| e.command == Command::Split) {
            entry.available = false;
        }
    }

    pub fn reference(point: WikiPoint, en: bool) -> Self {
        let mut menu = Self::new(Target::Reference,point.name,Some((point.lat,point.lon)));
        menu.copy(en);
        menu.add_waypoint(en,true);
        menu
    }

    pub fn map(point: Option<(f64,f64)>, place: Option<PlaceTarget>, en: bool) -> Self {
        let title = place.as_ref().map(|p| p.name.clone()).filter(|s| !s.is_empty())
            .unwrap_or_else(|| if en { "Map" } else { "Карта" }.into());
        let has_place = place.is_some();
        let mut menu = Self::new(Target::Map(place),title,point);
        menu.copy(en);
        menu.add_waypoint(en,false);
        if has_place {
            menu.add(Command::WikimapiaInfo,en,"Wikimapia: Info","Wikimapia: Инфо",true);
            menu.add(Command::WikimapiaOpen,en,"Wikimapia: Open on web","Wikimapia: На сайте",true);
        }
        menu
    }

    pub fn rows(&self) -> Vec<DesktopMapMenuItem> {
        self.entries.iter().map(|entry| DesktopMapMenuItem {
            action:entry.command as i32, label:entry.label.into(), available:entry.available,
        }).collect()
    }

    // Enforce disabled actions in the adapter as well as in the widget.
    pub fn allowed(&self, action:i32) -> Option<Command> {
        self.entries.iter().find(|e| e.command as i32 == action && e.available).map(|e|e.command)
    }

    /// Navigate by command ID, not by a possibly recycled row index.
    /// +/-1 wraps in display order; -2/2 selects the first/last enabled item.
    pub fn navigate(&self, current: i32, step: i32) -> i32 {
        let ids: Vec<_> = self.entries.iter().filter(|e| e.available)
            .map(|e| e.command as i32).collect();
        let len = ids.len();
        if len == 0 { return -1; }
        let current = ids.iter().position(|&id| id == current);
        let next = match step {
            -2 => 0,
            2 => len - 1,
            1 => current.map_or(0, |i| (i + 1) % len),
            -1 => current.map_or(len - 1, |i| (i + len - 1) % len),
            _ => return -1,
        };
        ids[next]
    }

    pub fn coordinate_text(&self) -> String {
        self.coordinates.map(|(lat,lon)| foxy_core::coordinates::format_decimal_pair(lat,lon)).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_navigation_skips_disabled_commands_and_wraps() {
        let menu = Menu::map(Some((0.0,0.0)),Some(PlaceTarget{id:1,name:"Place".into()}),true);
        let copy = Command::CopyCoordinates as i32;
        let info = Command::WikimapiaInfo as i32;
        let open = Command::WikimapiaOpen as i32;
        let add = Command::AddWaypoint as i32;
        assert_eq!(menu.navigate(-1,-2),copy);
        assert_eq!(menu.navigate(copy,1),add);
        assert_eq!(menu.navigate(add,1),info);
        assert_eq!(menu.navigate(info,1),open);
        assert_eq!(menu.navigate(open,1),copy);
        assert_eq!(menu.navigate(copy,-1),open);
        assert_eq!(menu.navigate(open,-1),info);
        assert_eq!(menu.navigate(info,-1),add);
        assert_eq!(menu.navigate(info,2),open);
        let blank = Menu::map(None, Some(PlaceTarget{id:1,name:"Place".into()}), true);
        assert_eq!(blank.allowed(add),None);
        assert_eq!(blank.navigate(add,1),info);
        assert_eq!(blank.navigate(add,-1),open);
        assert_eq!(menu.navigate(copy,0),-1);
    }

    #[test]
    fn keyboard_navigation_handles_two_and_no_available_commands() {
        let menu = Menu::map(Some((1.0,2.0)),None,false);
        let copy = Command::CopyCoordinates as i32;
        let add = Command::AddWaypoint as i32;
        assert_eq!(menu.navigate(-1,-2),copy);
        assert_eq!(menu.navigate(-1,2),add);
        assert_eq!(menu.navigate(copy,1),add);
        assert_eq!(menu.navigate(add,1),copy);
        for step in [-2,-1,1,2] {
            assert_eq!(Menu::map(None,None,false).navigate(-1,step),-1);
        }
    }

    #[test]
    fn empty_map_and_wikimapia_actions_keep_the_original_click() {
        let v = Viewport::new(800.0,600.0,1.25).unwrap();
        let c = Camera::from_lat_lon(55.123456,82.123456,13.0).unwrap();
        let p = map_coordinates(v,c,(400.0,300.0));
        let place = PlaceTarget { id:123,name:"Example".into() };
        let menu = Menu::map(p,Some(place.clone()),false);
        assert_eq!(menu.target,Target::Map(Some(place)));
        assert_eq!(menu.coordinate_text(),"55.123456 82.123456");
        assert_eq!(menu.allowed(Command::CopyCoordinates as i32),Some(Command::CopyCoordinates));
        assert_eq!(menu.allowed(Command::WikimapiaInfo as i32),Some(Command::WikimapiaInfo));
        assert_eq!(menu.allowed(Command::AddWaypoint as i32),Some(Command::AddWaypoint));
        let blank = map_coordinates(v,Camera::from_lat_lon(0.0,0.0,0.0).unwrap(),(0.0,0.0));
        assert!(blank.is_none());
        assert_eq!(Menu::map(blank,None,true).allowed(Command::CopyCoordinates as i32),None);
        assert_eq!(Menu::map(blank,None,true).allowed(Command::AddWaypoint as i32),None);
    }
}
