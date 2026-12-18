//! Two-line readout for the desktop. Coordinates are in logical map pixels,
//! as in the map context menu. No map data is loaded by the status bar.
use crate::{
    BasemapSource, Camera, DesktopCache, DesktopWindow, GridDisplay, PreviewState, Viewport,
    desktop_context, desktop_i18n::text,
};
use std::time::{Duration, Instant};

fn length(metres: f64, en: bool) -> String {
    if metres >= 1000.0 {
        let km = format!("{:.1}", metres / 1000.0);
        format!("{} {}", km.trim_end_matches(".0"), text("status.km", en))
    } else {
        format!("{metres:.0} {}", text("status.m", en))
    }
}

pub(crate) fn objects(state: &PreviewState, en: bool) -> String {
    let (mut count, mut total, mut selected) = (0usize, 0.0, 0.0);
    // Use the canonical session vectors, not filtered sidebar rows or the
    // raw selection sizes. Cached distances already omit segment breaks.
    for track in &state.tracks {
        total += track.cached_distance_m;
        if state.selection.tracks.contains(&track.id) {
            count += 1;
            selected += track.cached_distance_m;
        }
    }
    let points = state.waypoints.iter()
        .filter(|w| state.selection.waypoints.contains(&w.id)).count();
    let label = text("status.selected", en);
    format!("{} {} ({label} {count}) {} ({})  |  {} {} ({label} {points})",
        text("status.tracks", en), state.tracks.len(), length(total, en), length(selected, en),
        text("status.waypoints", en), state.waypoints.len())
}

fn map_info(c: Camera, declination: Option<f64>, en: bool) -> String {
    let magnetic = declination.map_or_else(|| "—".into(), |d| format!("{d:.2}°"));
    let scale = c.to_mercator().map_or_else(|| "—".into(), |view| format!("{:.2}", view.scale));
    format!("{} {magnetic} (WMM2025)  |  {} {scale} {}  |  {}",
        text("status.declination", en), text("status.scale", en),
        text("status.mpp", en), text("status.layer", en))
}

fn readout(lat: f64, lon: f64, grid: Option<&grid::Grid>, declination: Option<f64>, en: bool)
    -> (String, String)
{
    let coordinates = format!("{} {lat:.6}  {lon:.6}", text("status.cursor", en));
    let mut node = String::new();
    if let Some(n) = grid.and_then(|g| g.nearest(lat, lon, declination.unwrap_or(0.0))) {
        // Distance does not require the magnetic model. Never present a
        // true bearing as magnetic when the model cannot supply a value.
        let bearing = if declination.is_some() && n.magnetic_azimuth.is_finite() {
            format!("{:.0}°", n.magnetic_azimuth.round().rem_euclid(360.0))
        } else { "—".into() };
        node = format!("   |   {} {}: {:.0} {}, {}  {bearing}", text("status.node", en),
            n.node.name, n.distance_m, text("status.m", en), text("status.bearing", en));
    }
    (coordinates, node)
}

#[derive(Default)]
pub(crate) struct StatusBar {
    english: Option<bool>,
    camera: Option<Camera>,
    date: Option<(i32, u16)>,
    next_date_check: Option<Instant>,
    declination: Option<f64>,
    pointer: Option<(Viewport, Camera, f32, f32, u64)>,
    online_key: Option<(BasemapSource, u8, usize, bool)>,
    notice_until: Option<Instant>,
}

impl StatusBar {
    pub(crate) fn update(&mut self, ui: &DesktopWindow, state: &PreviewState,
        grids: &GridDisplay, v: Viewport, c: Camera)
    {
        let now = Instant::now();
        let en = ui.get_english();
        let language_changed = self.english.replace(en) != Some(en);
        if state.status_dirty.replace(false) || language_changed {
            ui.set_status_objects(objects(state, en).into());
        }
        let old_date = self.date;
        if self.next_date_check.is_none_or(|t| now >= t) {
            self.date = Some(foxy_services::calendar::local_today());
            self.next_date_check = Some(now + Duration::from_secs(60));
        }
        let moved = self.camera.is_none_or(|old| old.world_position() != c.world_position());
        if moved || old_date != self.date {
            let (lat, lon) = c.lat_lon();
            self.declination = self.date.and_then(|(year, ordinal)|
                declination::declination_deg(lat, lon, year, ordinal).ok()).filter(|d| d.is_finite());
        }
        if self.camera != Some(c) || old_date != self.date || language_changed {
            self.camera = Some(c);
            ui.set_status_map(map_info(c, self.declination, en).into());
        }
        // A grid can be replaced under a stationary mouse, including by
        // restoring an embedded grid at exactly the same camera position.
        let pointer = ui.get_map_hover().then(||
            (v, c, ui.get_map_mouse_x(), ui.get_map_mouse_y(), grids.revision));
        if self.pointer != pointer || old_date != self.date || language_changed {
            self.pointer = pointer;
            let (coords, node) = pointer.and_then(|(_, _, x, y, _)|
                desktop_context::map_coordinates(v, c, (f64::from(x), f64::from(y))))
                .map(|(lat, lon)| readout(lat, lon, grids.active_grid(), self.declination, en))
                .unwrap_or_default();
            ui.set_status_cursor(coords.into());
            ui.set_status_node(node.into());
        }
        self.notices(ui, now);
    }

    pub(crate) fn online(&mut self, ui: &DesktopWindow, source: BasemapSource,
        z: u8, cache: &DesktopCache, changed: bool)
    {
        let en = ui.get_english();
        let pending = cache.pending();
        let key = (source, z, pending, en);
        if !changed && self.online_key == Some(key) { return; }
        self.online_key = Some(key);
        let name = match source {
            BasemapSource::Osm => "OSM",
            BasemapSource::OpenTopoMap => "OpenTopoMap.cz",
            BasemapSource::Sentinel2 => "Sentinel-2",
            BasemapSource::Esri => "ESRI",
        };
        ui.set_status_online(format!("{name} z{z} ({} {}, {} {pending})",
            text("status.cache", en), cache.cached_images(), text("status.pending", en)).into());
    }

    fn notices(&mut self, ui: &DesktopWindow, now: Instant) {
        // Consume one-shot action results, so repeating the same operation
        // can show the same message again. Persistent errors stay separate.
        let mut latest = Vec::new();
        macro_rules! take {
            ($get:ident, $set:ident) => {{
                let message = ui.$get();
                if !message.is_empty() {
                    latest.push(message.to_string());
                    ui.$set("".into());
                }
            }};
        }
        take!(get_session_save_status, set_session_save_status);
        take!(get_object_action_status, set_object_action_status);
        take!(get_import_status, set_import_status);
        take!(get_export_status, set_export_status);
        take!(get_autosave_notice, set_autosave_notice);
        if !latest.is_empty() {
            ui.set_status_notice(latest.join("   |   ").into());
            self.notice_until = Some(now + Duration::from_secs(5));
        } else if self.notice_until.is_some_and(|t| now >= t) {
            ui.set_status_notice("".into());
            self.notice_until = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distances_follow_iced_units_and_precision() {
        assert_eq!(length(0.0, false), "0 м");
        assert_eq!(length(999.4, true), "999 m");
        assert_eq!(length(1000.0, false), "1 км");
        assert_eq!(length(42_905.0, true), "42.9 km");
        assert_eq!(length(10_000.0, false), "10 км");
    }

    #[test]
    fn nearest_is_from_cursor_toward_node_and_uses_east_positive_declination() {
        let g = grid::Grid { nodes: vec![
            grid::Node { name: "Far".into(), lat: 1.0, lon: 0.0 },
            grid::Node { name: "A1".into(), lat: 0.0, lon: 0.001 },
        ] };
        let (coords, node) = readout(0.0, 0.0, Some(&g), Some(14.51), false);
        assert_eq!(coords, "Курсор: 0.000000  0.000000");
        assert_eq!(node, "   |   ближайший узел: A1: 111 м, магнитный азимут:  75°");
        assert!(readout(0.0, 0.0, Some(&g), None, true).1.ends_with("  —"));
        assert!(readout(55.0, 82.0, None, None, true).1.is_empty());
    }

    #[test]
    fn scale_matches_mercator_view() {
        let c = Camera::from_lat_lon(55.0, 82.0, 16.0).unwrap();
        let label = map_info(c, Some(-2.51), true);
        assert!(label.contains("-2.51° (WMM2025)"));
        assert!(label.contains(&format!("{:.2} m/px", c.to_mercator().unwrap().scale)));
    }
}
