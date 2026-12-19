//! Desktop adapter for the shared session and Garmin search lifecycle.
use crate::{DesktopSearchRow, DesktopWindow, GridDisplay, PreviewState, map::{Camera, Viewport}};
use foxy_core::{global_search::{CoordinateHit, MARKER_TIME, MAX_CHARS, sufficient, fit_projected, session_objects::{Kind, Snapshot}}, map::{MercatorView, merc_of, lonlat_of}, search_text::NameQuery, selection::select_search_object};
use foxy_services::{global_search::{self as search, Results, State, ImgKind, ImgVisibility}, garmin_index::{Ready, State as IndexState}};
use slint::Model;
use std::{sync::{Arc, mpsc::{self, Receiver, TryRecvError}}, time::Instant};

#[derive(Default)]
pub(crate) struct SearchDisplay {
    state: State,
    worker: Option<(u64, Receiver<Result<Arc<Results>, String>>)>,
    published: Option<(u64, Arc<Results>, bool, Option<usize>)>,
    marker_pixel: Option<(f32, f32)>,
}

fn declination_at(camera: Camera) -> f64 {
    let (lat, lon) = camera.lat_lon();
    let (year, ordinal) = foxy_services::calendar::local_today();
    declination::declination_deg(lat, lon, year, ordinal).unwrap_or(f64::NAN)
}

fn coordinate(query: &str, grids: &GridDisplay, camera: Camera) -> Option<CoordinateHit> {
    let view = camera.to_mercator()?;
    CoordinateHit::from_query(query, grids.active_grid(), declination_at(camera), (view.cx, view.cy))
}

fn result_camera(target: (f64, f64), scale: f64) -> Option<Camera> {
    let mut xyz = MercatorView { cx: target.0, cy: target.1, scale }.to_xyz()?;
    xyz.x = xyz.x.clamp(0.0, 1.0);
    xyz.y = xyz.y.clamp(0.0, 1.0);
    Camera::from_xyz_clamped_zoom(xyz)
}

fn row_kind(kind: Kind, english: bool) -> &'static str {
    match (kind, english) {
        (Kind::Waypoint, true) => "Waypoint", (Kind::Waypoint, false) => "Точка",
        (Kind::Track, true) => "Track", (Kind::Track, false) => "Трек",
        (Kind::Circle, true) => "Circle", (Kind::Circle, false) => "Окружность",
        (Kind::Polygon, true) => "Polygon", (Kind::Polygon, false) => "Полигон",
    }
}

fn class_label(id: &str, english: bool) -> &'static str {
    let (ru, en) = match id {
        "settlement" => ("Населённый пункт", "Settlement"),
        "neighbourhood" => ("Микрорайон", "Neighbourhood"),
        "road" => ("Дорога / улица", "Road / street"),
        "trail" => ("Тропа", "Trail"),
        "watercourse" => ("Водоток", "Watercourse"),
        "waterbody" => ("Водоём", "Water body"),
        "water_feature" => ("Водный объект", "Water feature"),
        "spring" => ("Родник", "Spring"),
        "wetland" => ("Болото", "Wetland"),
        "railway" => ("Железная дорога", "Railway"),
        "railway_station" => ("Ж/д станция", "Railway station"),
        "metro_station" => ("Станция метро", "Metro station"),
        "metro_entrance" => ("Вход в метро", "Metro entrance"),
        "transit_stop" => ("Остановка", "Transit stop"),
        "airport" => ("Аэропорт", "Airport"),
        "ferry" => ("Паром", "Ferry"),
        "transport" => ("Транспорт", "Transport"),
        "locality" => ("Урочище", "Locality"),
        "forest" => ("Лес", "Forest"),
        "terrain" => ("Рельеф", "Terrain"),
        "park" => ("Парк", "Park"),
        "bridge" => ("Мост", "Bridge"),
        "culvert" => ("Водопропускное сооружение", "Culvert"),
        "pipeline" => ("Трубопровод", "Pipeline"),
        "power_line" => ("Линия электропередачи", "Power line"),
        "building" => ("Здание", "Building"),
        "drinking_water" => ("Питьевая вода", "Drinking water"),
        "infrastructure" => ("Инфраструктура", "Infrastructure"),
        "medical" => ("Медицина", "Medical"),
        "emergency" => ("Экстренная служба", "Emergency service"),
        "fuel" => ("Заправка", "Fuel"),
        "service" => ("Услуги", "Service"),
        "religious" => ("Религиозный объект", "Religious site"),
        "monument" => ("Памятник", "Monument"),
        "cemetery" => ("Кладбище", "Cemetery"),
        "poi" => ("Ориентир", "POI"),
        "address" => ("Адрес", "Address"),
        "boundary" => ("Граница", "Boundary"),
        "map_background" => ("Фон карты", "Map background"),
        "unknown" => ("Неизвестный тип", "Unknown type"),
        _ => ("Объект", "Object"),
    };
    if english { en } else { ru }
}

// Keep the spectrum independent of the GUI. These are the exact opaque
// row surfaces in desktop.slint, including hovered rows.
fn distance_fields(metres: Option<f64>, english: bool) -> (slint::SharedString, slint::Color, slint::Color) {
    let Some(metres) = metres.filter(|m| m.is_finite() && *m >= 0.0) else {
        return ("".into(), slint::Color::default(), slint::Color::default());
    };
    let fraction = (metres.min(100_000.0) / 100_000.0) as f32;
    let color = |background: u8| {
        let [r,g,b] = foxy_core::measurement_color::measurement_color_u8(fraction, [background; 3]);
        slint::Color::from_rgb_u8(r,g,b)
    };
    (format!("{:.1} {}", metres / 1000.0, if english { "km" } else { "км" }).into(),
        color(250), color(32))
}

fn make_rows(results: &Results, revision: u64, english: bool, ready: Option<&Ready>, expanded: Option<usize>) -> Vec<DesktopSearchRow> {
    let revision = revision.to_string();
    if let Some(hit) = results.coordinate {
        let (distance, distance_light, distance_dark) = distance_fields(hit.distance_metres, english);
        let detail = if hit.target().is_some() { if english { "Coordinates" } else { "Координаты" } }
            else if english { "Coordinates · outside map" } else { "Координаты · вне карты" };
        return vec![DesktopSearchRow { title: hit.label().into(), detail: detail.into(),
            distance, distance_light, distance_dark, description: "".into(), category: "coordinates".into(),
            revision: revision.as_str().into(), row: 0, member: "".into(), expandable: false, expanded: false, navigable: hit.target().is_some(), can_fit: false }];
    }
    let mut rows: Vec<_> = results.session_rows.iter().enumerate().map(|(i, hit)| {
        let mut detail = row_kind(hit.kind, english).to_owned();
        if !hit.visible { detail.push_str(if english { " · hidden" } else { " · скрыт" }); }
        if hit.target.is_none() { detail.push_str(if english { " · no position" } else { " · нет координат" }); }
        let (distance, distance_light, distance_dark) = distance_fields(hit.distance_metres, english);
        let category = match hit.kind {
            Kind::Waypoint => "waypoint",
            Kind::Track => "track",
            Kind::Circle => "circle",
            Kind::Polygon => "polygon",
        };
        DesktopSearchRow { title: hit.name.as_str().into(), detail: detail.into(),
            distance, distance_light, distance_dark, category: category.into(),
            description: hit.description.as_deref().unwrap_or("").into(),
            revision: revision.as_str().into(), row: i as i32, member: "".into(), expandable: false, expanded: false, navigable: hit.target.is_some(), can_fit: hit.can_fit() }
    }).collect();
    let Some(ready) = ready else { return rows; };
    let index = &ready.index;
    for (i, result) in results.rows.iter().enumerate() {
        let row = (results.session_rows.len() + i) as i32;
        let Some(entry) = index.entries().get(result.group.representative) else { continue; };
        let Some(name) = index.names().get(entry.name_id as usize) else { continue; };
        let shape = matches!(entry.kind, ImgKind::Line | ImgKind::Polygon);
        let category = entry.object_class(results.family).id();
        let mut detail = if result.collection { if english { "Culverts" } else { "Водопропускные сооружения" } }
            else { class_label(category, english) }.to_owned();
        let (distance, distance_light, distance_dark) = distance_fields(result.navigation.distance_metres, english);
        if shape && !result.collection && !distance.as_str().is_empty() { detail.push_str(if english { " · to anchor" } else { " · до метки" }); }
        if result.navigation.visibility == ImgVisibility::Visible { detail.push_str(if english { " · in view" } else { " · на экране" }); }
        if result.collection { detail.push_str(&format!(" · {}: {}", if english { "Objects" } else { "Объектов" }, result.group.members.len())); }
        let [w,s,e,n] = result.group.bounds;
        let can_fit = !result.collection && (w < e || s < n) && result.group.members.iter().any(|&id|
            index.entries().get(id).is_some_and(|entry| matches!(entry.kind, ImgKind::Line | ImgKind::Polygon)));
        let is_expanded = result.collection && expanded == Some(row as usize);
        rows.push(DesktopSearchRow { title: name.text.as_str().into(), detail: detail.into(),
            distance, distance_light, distance_dark, description: "".into(), category: category.into(),
            revision: revision.as_str().into(), row, member: "".into(), expandable: result.collection,
            expanded: is_expanded, navigable: true, can_fit });
        if is_expanded {
            for &id in &result.group.members {
                let Some(entry) = index.entries().get(id) else { continue; };
                let Some(name) = index.names().get(entry.name_id as usize) else { continue; };
                let category = entry.object_class(results.family).id();
                let detail = format!("{} · {:.6}, {:.6}", class_label(category, english),
                    entry.position.latitude(), entry.position.longitude());
                rows.push(DesktopSearchRow { title: name.text.as_str().into(), detail: detail.into(),
                    distance: "".into(), distance_light: slint::Color::default(), distance_dark: slint::Color::default(),
                    description: "".into(), category: category.into(),
                    revision: revision.as_str().into(), row, member: id.to_string().into(), expandable: false,
                    expanded: false, navigable: true, can_fit: false });
            }
        }
    }
    rows
}

// Visual indices include expanded collection members. They are never used
// as service row IDs. Skip rows that have no navigable position.
fn step_row(count: usize, active: i32, direction: i32, navigable: impl Fn(usize) -> bool) -> i32 {
    let current = usize::try_from(active).ok().filter(|&i| i < count);
    let candidate = match (current, direction) {
        (Some(i), d) if d < 0 => (0..i).rev().find(|&j| navigable(j)),
        (Some(i), _) => (i+1..count).find(|&j| navigable(j)),
        (None, d) if d < 0 => (0..count).rev().find(|&j| navigable(j)),
        (None, _) => (0..count).find(|&j| navigable(j)),
    };
    candidate.or(current.filter(|&i| navigable(i))).map_or(-1, |i| i as i32)
}

fn retain_active_row(rows: &[DesktopSearchRow], previous: Option<&DesktopSearchRow>) -> i32 {
    if let Some(old) = previous {
        let same = |r: &DesktopSearchRow| r.navigable && r.revision == old.revision && r.row == old.row;
        if let Some(i) = rows.iter().position(|r| same(r) && r.member == old.member)
            .or_else(|| rows.iter().position(|r| same(r) && r.member.as_str().is_empty())) {
            return i as i32;
        }
    }
    step_row(rows.len(), -1, 1, |i| rows[i].navigable)
}

impl SearchDisplay {
    pub(crate) fn step(ui: &DesktopWindow, direction: i32) {
        if !ui.get_search_open() || ui.get_search_status() != 2 { return; }
        let model = ui.get_search_rows();
        ui.set_search_active_row(step_row(model.row_count(), ui.get_search_active_row(), direction,
            |i| model.row_data(i).is_some_and(|row| row.navigable)));
    }

    pub(crate) fn change(&mut self, ui: &DesktopWindow, query: String) {
        let query: String = query.chars().take(MAX_CHARS).collect();
        if ui.get_search_query().as_str() != query.as_str() { ui.set_search_query(query.as_str().into()); }
        self.state.change(query, Instant::now());
        self.publish(ui, None);
    }

    pub(crate) fn close(&mut self, ui: &DesktopWindow) {
        self.state.focus(false, Instant::now());
        ui.set_search_open(false);
        self.publish(ui, None);
    }

    pub(crate) fn reset_source(&mut self, ui: &DesktopWindow) {
        self.close(ui);
        self.state.marker = None;
        self.marker_pixel = None;
        ui.set_search_marker_visible(false);
    }

    fn publish(&mut self, ui: &DesktopWindow, ready: Option<&Ready>) {
        let english = ui.get_english();
        let status = if !self.state.open || !sufficient(&self.state.query) { 0 }
            else if self.state.error { 3 }
            else if self.state.results.is_some() { 2 } else { 1 };
        if ui.get_search_status() != status { ui.set_search_status(status); }
        let total = self.state.results.as_ref().map_or(0, |r| i32::try_from(r.total).unwrap_or(i32::MAX));
        if ui.get_search_total() != total { ui.set_search_total(total); }
        match &self.state.results {
            Some(results) => {
                if self.published.as_ref().is_some_and(|(revision, old, lang, expanded)|
                    *revision == self.state.revision && Arc::ptr_eq(old, results) && *lang == english && *expanded == self.state.expanded) { return; }
                let previous = usize::try_from(ui.get_search_active_row()).ok()
                    .and_then(|i| ui.get_search_rows().row_data(i));
                let rows = make_rows(results, self.state.revision, english, ready, self.state.expanded);
                let active = retain_active_row(&rows, previous.as_ref());
                ui.set_search_rows(std::rc::Rc::new(slint::VecModel::from(rows)).into());
                ui.set_search_active_row(active);
                self.published = Some((self.state.revision, results.clone(), english, self.state.expanded));
            }
            None if self.published.take().is_some() => {
                ui.set_search_active_row(-1);
                ui.set_search_rows(Default::default());
            }
            None => {}
        }
    }

    pub(crate) fn tick(&mut self, ui: &DesktopWindow, live: &PreviewState, grids: &GridDisplay,
        camera: Camera, viewport: Option<Viewport>, index: &IndexState) {
        let now = Instant::now();
        self.state.sync_source(index.generation(), index.ready.is_some(), now);
        if ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() || ui.get_wm_selected() {
            if self.state.open || ui.get_search_open() { self.close(ui); }
        } else {
            self.state.focus(ui.get_search_open(), now);
            self.state.sync_session(&live.tracks, &live.waypoints, now);
        }
        if let Some((revision, receiver)) = &self.worker {
            let result = match receiver.try_recv() {
                Ok(result) => Some(result), Err(TryRecvError::Disconnected) => Some(Err("search worker disconnected".into())),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.state.finish(*revision, result);
                self.worker = None;
            }
        }
        if let Some((revision, query, cancel)) = self.state.begin(now) {
            if let Some(hit) = coordinate(&query, grids, camera) {
                self.state.finish(revision, Ok(Arc::new(Results::for_coordinate(hit))));
            } else if let Some(view) = camera.to_mercator() {
                let ready = index.ready.clone();
                let session = Snapshot { tracks: live.tracks.clone(), waypoints: live.waypoints.clone() };
                let center = (view.cx, view.cy);
                let size = viewport.map_or((0., 0.), |v| (v.w, v.h));
                let context = search::rank_context(view.cx, view.cy, view.scale, size);
                let (tx, rx) = mpsc::channel();
                match std::thread::Builder::new().name("desktop-search".into()).spawn(move || {
                    let _ = tx.send(search::run(ready.as_deref(), session, &query, context, center, &cancel));
                }) {
                    Ok(_) => self.worker = Some((revision, rx)),
                    Err(error) => self.state.finish(revision, Err(error.to_string())),
                }
            } else { self.state.finish(revision, Err("invalid camera".into())); }
        }
        self.publish(ui, index.ready.as_deref());
        let english = ui.get_english();
        let mut notices = Vec::new();
        if let Some(key) = index.status_key() {
            notices.push(match (key, english) {
                ("garmin_index_preparing", true) => "Preparing IMG search index…",
                ("garmin_index_preparing", false) => "Подготовка индекса IMG…",
                ("garmin_index_error", true) => "IMG search index failed",
                ("garmin_index_error", false) => "Ошибка индекса IMG",
                (_, true) => "IMG index in memory only",
                (_, false) => "Индекс IMG только в памяти",
            });
        }
        if index.ready.is_none() && ui.get_garmin_opening() && index.status_key().is_none() {
            notices.push(if english { "Opening IMG…" } else { "Открытие IMG…" });
        }
        if let Some(results) = &self.state.results {
            if results.img_error { notices.push(if english { "IMG query failed" } else { "Ошибка поиска IMG" }); }
            if !results.grouped { notices.push(if english { "Broad query: grouping deferred" } else { "Широкий запрос: без группировки" }); }
            if results.shown() < results.total { notices.push(if english { "Refine the query" } else { "Уточните запрос" }); }
        }
        let notice = notices.join(" · ");
        if ui.get_search_img_status().as_str() != notice { ui.set_search_img_status(notice.into()); }
        if self.state.marker.is_some_and(|(_, _, expires)| now >= expires) { self.state.marker = None; }
        let pixel = self.state.marker.and_then(|(lon, lat, _)| {
            let v = viewport?;
            let (x, y) = camera.to_mercator()?.mercator_to_screen((v.w, v.h), merc_of(lon, lat));
            (x >= -25.0 && x <= v.w + 25.0 && y >= -25.0 && y <= v.h + 25.0).then_some((x as f32, y as f32))
        });
        if pixel != self.marker_pixel {
            self.marker_pixel = pixel;
            ui.set_search_marker_visible(pixel.is_some());
            if let Some((x,y)) = pixel { ui.set_search_marker_x(x); ui.set_search_marker_y(y); }
        }
    }

    /// Return the new camera and whether persistent visibility was changed.
    pub(crate) fn navigate(&mut self, ui: &DesktopWindow, live: &mut PreviewState, grids: &GridDisplay,
        camera: Camera, viewport: Viewport, revision: u64, row: usize, member: Option<usize>, fit: bool, append: bool, index: &IndexState) -> Option<(Camera, bool)> {
        if !ui.get_search_open() || ui.get_import_stage() != 0 || ui.get_export_stage() != 0 || ui.get_prop_active() || ui.get_wm_selected() { return None; }
        let now = Instant::now();
        self.state.sync_source(index.generation(), index.ready.is_some(), now);
        self.state.sync_session(&live.tracks, &live.waypoints, now);
        let view = camera.to_mercator()?;
        let (target, next, changed) = if let Some(hit) = self.state.current_coordinate(revision, row) {
            if fit || member.is_some() { return None; }
            // Grid or magnetic declination can change after the result was shown.
            if coordinate(&self.state.query, grids, camera).is_none_or(|current| (current.lat,current.lon) != (hit.lat,hit.lon)) {
                self.state.invalidate(now); self.publish(ui, None); return None;
            }
            let target = hit.target()?;
            (target, result_camera(target, view.scale)?, false)
        } else if let Some(hit) = self.state.current_session(revision, row) {
            if member.is_some() { return None; }
            let target = hit.target?;
            let next = if fit {
                let (x,y,scale) = fit_projected(hit.bounds?, (viewport.w,viewport.h))?;
                result_camera((x,y),scale)?
            } else { result_camera(target,view.scale)? };
            let (id, waypoint, visible) = (hit.id, hit.kind == Kind::Waypoint, hit.visible);
            if !select_search_object(&mut live.selection, &mut live.tracks, &mut live.waypoints, waypoint, id, append) { return None; }
            if !append { live.last_track_clicked = None; live.last_waypoint_clicked = None; live.waypoint_measure_destination = None; }
            if waypoint { live.last_waypoint_clicked = Some(id); live.waypoint_measure_destination = Some(id); }
            else { live.last_track_clicked = Some(id); }
            live.sidebar_double_click.reset();
            // Clear just the filter that hides this object; reveal the actual
            // filtered model row after publishing, not its session index.
            if waypoint {
                let point = live.waypoints.iter().find(|w| w.id == id)?;
                if !NameQuery::new(&live.waypoints_query).matches(&point.name) {
                    live.waypoints_query.clear(); ui.set_waypoints_query("".into());
                }
                live.unfold_waypoint(id);
            } else {
                let track = live.tracks.iter().find(|t| t.id == id)?;
                if !NameQuery::new(&live.tracks_query).matches(&track.name) {
                    live.tracks_query.clear(); ui.set_tracks_query("".into());
                }
                live.reveal_track_folder(id);
            }
            live.publish_list(ui,true); live.publish_list(ui,false); live.publish_selection();
            let model = if waypoint { ui.get_waypoints() } else { ui.get_tracks() };
            let object_id = id.to_string();
            if let Some(row) = model.iter().position(|r| r.object_id.as_str() == object_id.as_str()) {
                if let Ok(row) = i32::try_from(row) { ui.invoke_reveal_search_object(!waypoint, row); }
            }
            if !visible {
                if waypoint { live.waypoint_labels.invalidate(); } else { live.invalidate_geometry(ui); }
            }
            (target,next,!visible)
        } else {
            let ready = index.ready.as_deref()?;
            if !fit && member.is_none() && self.state.toggle_collection(revision, row) {
                self.publish(ui, Some(ready));
                return None;
            }
            let result = self.state.current_row(revision, row)?;
            if member.is_some() && (fit || self.state.expanded != Some(row)) { return None; }
            let id = self.state.target(revision, row, member)?;
            let entry = ready.index.entries().get(id)?;
            let [lat, lon] = if member.is_some() { [entry.position.latitude(), entry.position.longitude()] }
                else { result.navigation.position };
            let target = merc_of(lon, lat.clamp(-85.05112878, 85.05112878));
            let next = if fit {
                let (x,y,scale) = search::fit_object(result.group.bounds, (viewport.w,viewport.h))?;
                result_camera((x,y),scale)?
            } else { result_camera(target,view.scale)? };
            (target, next, false)
        };
        let (lon,lat) = lonlat_of(target.0,target.1);
        self.state.marker = Some((lon,lat,now+MARKER_TIME));
        self.close(ui);
        Some((next,changed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coordinate_row_uses_shared_precision_and_revision() {
        let hit = CoordinateHit::from_query("55.511944444444445 82.9038888888889",None,0.,(0.,0.)).unwrap();
        let rows = make_rows(&Results::for_coordinate(hit), u64::MAX, false, None, None);
        assert_eq!(rows.len(),1);
        assert_eq!(rows[0].category.as_str(), "coordinates");
        assert_eq!(rows[0].title.as_str(), "55.511944  82.903889");
        assert_eq!(rows[0].revision.as_str(), u64::MAX.to_string().as_str());
        assert!(rows[0].navigable && !rows[0].can_fit);
        assert_eq!(rows[0].row, 0);
        assert!(rows[0].member.as_str().is_empty() && !rows[0].expandable);
    }
    #[test]
    fn distance_fields_use_iced_precision_and_reject_invalid_values() {
        assert_eq!(distance_fields(Some(1234.0), false).0.as_str(), "1.2 км");
        assert_eq!(distance_fields(Some(1234.0), true).0.as_str(), "1.2 km");
        for metres in [None, Some(-1.0), Some(f64::NAN), Some(f64::INFINITY)] {
            assert!(distance_fields(metres, true).0.as_str().is_empty());
        }
    }
    #[test]
    fn keyboard_steps_skip_disabled_rows_and_stop_at_edges() {
        let rows: Vec<_> = [false, true, false, true].into_iter().map(|navigable|
            DesktopSearchRow { navigable, ..Default::default() }).collect();
        let step = |active, direction| step_row(rows.len(), active, direction, |i| rows[i].navigable);
        assert_eq!(step(-1, 1), 1);
        assert_eq!(step(1, 1), 3);
        assert_eq!(step(3, 1), 3);
        assert_eq!(step(3, -1), 1);
        assert_eq!(step(1, -1), 1);
        assert_eq!(step(-1, -1), 3);
        assert_eq!(step_row(0, -1, 1, |_| false), -1);
        assert_eq!(step_row(1, -1, 1, |i| rows[i].navigable), -1);
    }
    #[test]
    fn active_collection_member_is_preserved_or_falls_back_to_parent() {
        let row = |revision: &str, row, member: &str| DesktopSearchRow {
            revision: revision.into(), row, member: member.into(), navigable: true, ..Default::default()
        };
        let old = row("5", 2, "97");
        let first = row("5", 0, "");
        let parent = row("5", 2, "");
        assert_eq!(retain_active_row(&[first.clone(), parent.clone(), old.clone()], Some(&old)), 2);
        assert_eq!(retain_active_row(&[first.clone(), parent], Some(&old)), 1);
        assert_eq!(retain_active_row(&[first, row("6", 2, "97")], Some(&old)), 0);
    }
    #[test]
    fn navigation_retains_center_and_clamps_only_camera_zoom() {
        let target = merc_of(82.9,55.5);
        let camera = result_camera(target,0.001).unwrap();
        assert_eq!(camera.zoom,foxy_core::map::xyz::MAX_CAMERA_ZOOM);
        let close = result_camera(target,0.1).unwrap();
        assert!((close.to_mercator().unwrap().scale-0.1).abs()<1e-12);
        let (lat,lon) = camera.lat_lon();
        assert!((lat-55.5).abs()<1e-9 && (lon-82.9).abs()<1e-9);
    }
}
