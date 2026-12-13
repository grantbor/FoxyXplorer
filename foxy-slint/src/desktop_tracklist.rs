//! D6.3c read-only TrackList window and bounded lazy row model.
use crate::{DesktopWindow, TrackListRow, TrackListWindow};
use foxy_core::{domain::Track, tracklist::{TrackTable, format_tracklist_distance, tracklist_hdop_fraction}, measurement_color::measurement_color_u8};
use slint::{CloseRequestResponse, Color, ComponentHandle, Model, ModelRc, ModelTracker, PlatformError};
use std::{cell::{Cell, RefCell}, rc::Rc, sync::Arc};

const CACHE_ROWS: usize = 128;
const MONTHS_EN: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const MONTHS_RU: [&str; 12] = ["янв", "фев", "мар", "апр", "май", "июн", "июл", "авг", "сен", "окт", "ноя", "дек"];

pub(crate) fn available(track: &Track) -> bool { track.area.is_none() }

/// The immutable model owns the shared table (not one GUI row per point).
/// Direct-mapped cache bounds strings even on large random scrollbar jumps.
struct RowModel {
    table: Rc<TrackTable>,
    english: bool,
    cache: RefCell<Vec<Option<(usize, TrackListRow)>>>,
}

impl RowModel {
    fn new(table: Rc<TrackTable>, english: bool) -> Self {
        Self { table, english, cache: RefCell::new(vec![None; CACHE_ROWS]) }
    }

    fn format(&self, row: usize) -> Option<TrackListRow> {
        let data = self.table.row(row)?;
        let text = data.format(if self.english { &MONTHS_EN } else { &MONTHS_RU }, geoio::time::parts_local);
        let fraction = tracklist_hdop_fraction(data.hdop);
        // Match the exact opaque row surfaces in tracklist.slint.
        let color = |background: u8| {
            fraction.map(|f| {
                let [r,g,b] = measurement_color_u8(f, [background;3]);
                Color::from_rgb_u8(r,g,b)
            }).unwrap_or_default()
        };
        Some(TrackListRow {
            number: text.number.into(), section: text.section.into(), latitude: text.latitude.into(),
            longitude: text.longitude.into(), elevation: text.elevation.into(), date: text.date.into(),
            time: text.time.into(), distance: text.distance.into(), calculated_speed: text.calculated_speed.into(),
            gps_speed: text.gps_speed.into(), hdop: text.hdop.into(), hdop_colored: fraction.is_some(),
            hdop_light: color(250), hdop_dark: color(32),
        })
    }
}

impl Model for RowModel {
    type Data = TrackListRow;
    fn row_count(&self) -> usize { self.table.len() }
    fn row_data(&self, row: usize) -> Option<Self::Data> {
        if row >= self.row_count() { return None; }
        let slot = row % CACHE_ROWS;
        let mut cache = self.cache.borrow_mut();
        if let Some((cached, value)) = &cache[slot] {
            if *cached == row { return Some(value.clone()); }
        }
        let value = self.format(row)?;
        cache[slot] = Some((row, value.clone()));
        Some(value)
    }
    // Each model is immutable. A revision or locale change replaces it.
    fn model_tracker(&self) -> &dyn ModelTracker { &() }
}

struct OpenTable {
    window: TrackListWindow,
    source: Arc<Track>,
    model: Rc<RowModel>,
    closed: Rc<Cell<bool>>,
    english: bool,
    dark: bool,
}

impl OpenTable {
    fn new(source: Arc<Track>, english: bool, dark: bool) -> Result<Self, PlatformError> {
        let window = TrackListWindow::new()?;
        let model = Rc::new(RowModel::new(Rc::new(TrackTable::new(source.clone())), english));
        window.set_rows(ModelRc::from(model.clone()));
        window.set_english(english);
        window.set_dark_mode(dark);
        let closed = Rc::new(Cell::new(false));
        // Never capture a strong Window in its own callback. Minimize is not
        // a close; only the explicit close paths set this flag.
        let flag = closed.clone();
        window.window().on_close_requested(move || {
            flag.set(true);
            CloseRequestResponse::HideWindow
        });
        let flag = closed.clone();
        let weak = window.as_weak();
        window.on_close_table(move || {
            if let Some(window) = weak.upgrade() {
                match window.hide() {
                    Ok(()) => flag.set(true),
                    Err(error) => eprintln!("[tracklist] hide: {error}"),
                }
            }
        });
        let result = Self { window, source, model, closed, english, dark };
        result.publish_title();
        Ok(result)
    }

    fn show(&self, _parent: &DesktopWindow) -> Result<(), PlatformError> {
        self.window.show()?;
        #[cfg(target_os = "linux")]
        crate::desktop_window_owner::attach_tracklist(_parent, &self.window);
        Ok(())
    }

    fn publish_title(&self) {
        let t = &self.source;
        let distance = format_tracklist_distance(t.cached_distance_m,
            if self.english { "m" } else { "м" }, if self.english { "km" } else { "км" });
        let text = if self.english {
            format!("Points: {}    |    Segments: {}    |    Distance: {}", self.model.row_count(), t.segments.len(), distance)
        } else {
            format!("Точек: {}    |    Сегментов: {}    |    Длина: {}", self.model.row_count(), t.segments.len(), distance)
        };
        self.window.set_track_name(t.name.as_str().into());
        self.window.set_statistics(text.into());
    }

    fn sync(&mut self, source: Arc<Track>, english: bool, dark: bool) {
        let geometry_changed = !self.model.table.matches_geometry(&source);
        let locale_changed = english != self.english;
        let metadata_changed = !Arc::ptr_eq(&self.source, &source);
        if geometry_changed || locale_changed {
            let table = if geometry_changed { Rc::new(TrackTable::new(source.clone())) }
                else { self.model.table.clone() };
            self.model = Rc::new(RowModel::new(table, english));
            self.window.set_rows(ModelRc::from(self.model.clone()));
            if geometry_changed { self.window.invoke_reset_scroll(); }
        }
        self.source = source;
        if locale_changed { self.english = english; self.window.set_english(english); }
        if dark != self.dark { self.dark = dark; self.window.set_dark_mode(dark); }
        if metadata_changed || geometry_changed || locale_changed { self.publish_title(); }
    }
}

/// Exactly one secondary window. Session replacement explicitly closes it;
/// ordinary updates only rebuild metrics when the source geometry changes.
#[derive(Default)]
pub(crate) struct TrackListDisplay { open: Option<OpenTable> }

impl TrackListDisplay {
    pub fn open(&mut self, parent: &DesktopWindow, source: Arc<Track>, english: bool, dark: bool) -> Result<(), PlatformError> {
        if !available(&source) { return Ok(()); }
        if self.open.as_ref().is_some_and(|t| t.closed.get()) { self.open = None; }
        if let Some(table) = self.open.as_mut() {
            table.sync(source, english, dark);
            return table.show(parent);
        }
        let table = OpenTable::new(source, english, dark)?;
        table.show(parent)?;
        self.open = Some(table);
        Ok(())
    }

    pub fn close(&mut self) {
        if let Some(table) = self.open.take() {
            if !table.closed.get() {
                if let Err(error) = table.window.hide() { eprintln!("[tracklist] hide: {error}"); }
            }
        }
    }

    pub fn sync(&mut self, tracks: &[Arc<Track>], english: bool, dark: bool) {
        let Some(table) = self.open.as_mut() else { return; };
        if table.closed.get() { self.open = None; return; }
        let Some(source) = tracks.iter().find(|t| t.id == table.source.id && available(t)) else {
            self.close(); return;
        };
        if !Arc::ptr_eq(source, &table.source) || english != table.english || dark != table.dark {
            table.sync(source.clone(), english, dark);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use foxy_core::domain::{AreaKind, FileSource, TrackPoint, TrackSegment, recompute_track_stats};

    fn track(count: usize) -> Arc<Track> {
        let points = (0..count).map(|i| TrackPoint { lat: 55.123456789, lon: 82.0 + i as f64 * 0.000001,
            ele: None, time: None, speed_m_s: Some(2.75), hdop: Some(7.5) }).collect();
        let mut t = Track { id: 42, name: "test".into(), color: [0;3], visible: true, source: FileSource::New,
            segments: [TrackSegment { points: vec![] }, TrackSegment { points }].into_iter().collect(),
            props: Default::default(), area: None, needs_simplification: false, cached_points: 0, cached_distance_m: 0.0 };
        recompute_track_stats(&mut t);
        Arc::new(t)
    }

    #[test]
    fn lazy_model_formats_original_points_and_keeps_empty_section_numbering() {
        let source = track(2);
        let model = RowModel::new(Rc::new(TrackTable::new(source.clone())), true);
        assert_eq!(model.row_count(),2);
        assert!(model.cache.borrow().iter().all(Option::is_none));
        let row = model.row_data(0).unwrap();
        assert_eq!(row.number.as_str(),"1");
        assert_eq!(row.section.as_str(),"2");
        assert_eq!(row.latitude.as_str(),"55.123457");
        assert_eq!(row.longitude.as_str(),"82.000000");
        assert_eq!(row.elevation.as_str(),"");
        assert_eq!(row.date.as_str(),"-");
        assert_eq!(row.time.as_str(),"-");
        assert_eq!(row.distance.as_str(),"0.0");
        assert_eq!(row.calculated_speed.as_str(),"0.0");
        assert_eq!(row.gps_speed.as_str(),"9.9");
        assert_eq!(row.hdop.as_str(),"7.50");
        assert!(row.hdop_colored);
        assert_eq!(source.segments[1].points[0].lat,55.123456789);
        assert!(model.row_data(2).is_none());
    }

    #[test]
    fn million_rows_do_not_allocate_gui_rows_until_requested() {
        let model = RowModel::new(Rc::new(TrackTable::new(track(1_000_001))), false);
        assert_eq!(model.row_count(),1_000_001);
        assert!(model.cache.borrow().iter().all(Option::is_none));
        for row in (0..model.row_count()).step_by(101) {
            assert_eq!(model.row_data(row).unwrap().number.as_str(), (row+1).to_string().as_str());
        }
        assert_eq!(model.cache.borrow().len(), CACHE_ROWS);
        assert_eq!(model.row_data(1_000_000).unwrap().number.as_str(),"1000001");
        assert_eq!(model.row_data(0).unwrap().number.as_str(),"1");
    }

    #[test]
    fn locale_and_measurement_colors_use_shared_formatter_and_actual_row_surface() {
        let mut t = track(1);
        let point = &mut Arc::make_mut(&mut t).segments[1].points[0];
        let time = 1_700_000_000.0;
        point.time = Some(time);
        point.speed_m_s = None;
        point.hdop = Some(1.25);
        let table = Rc::new(TrackTable::new(t.clone()));
        let en = RowModel::new(table.clone(), true).row_data(0).unwrap();
        let ru = RowModel::new(table.clone(), false).row_data(0).unwrap();
        let (y,m,d,h,mi,s,_) = geoio::time::parts_local(time);
        assert_eq!(en.date.as_str(),format!("{d:02}-{}-{:02}", MONTHS_EN[(m-1) as usize],y%100));
        assert_eq!(ru.date.as_str(),format!("{d:02}-{}-{:02}", MONTHS_RU[(m-1) as usize],y%100));
        assert_eq!(en.time.as_str(),format!("{h:02}:{mi:02}:{s:02}"));
        assert_eq!(en.gps_speed.as_str(),"\u{2014}");
        let [r,g,b] = measurement_color_u8(0.0,[250;3]);
        assert_eq!(en.hdop_light,Color::from_rgb_u8(r,g,b));
        let [r,g,b] = measurement_color_u8(0.0,[32;3]);
        assert_eq!(en.hdop_dark,Color::from_rgb_u8(r,g,b));
        Arc::make_mut(&mut t).name = "renamed".into();
        assert!(table.matches_geometry(&t));
        Arc::make_mut(&mut t).segments[1].points[0].hdop = None;
        assert!(!table.matches_geometry(&t));
        let next = RowModel::new(Rc::new(TrackTable::new(t)),true).row_data(0).unwrap();
        assert_eq!(next.hdop.as_str(),"\u{2014}");
        assert!(!next.hdop_colored);
    }

    #[test]
    fn empty_table_and_area_guard() {
        let mut t = track(0);
        let model = RowModel::new(Rc::new(TrackTable::new(t.clone())),true);
        assert_eq!(model.row_count(),0);
        assert!(model.row_data(0).is_none());
        assert!(available(&t));
        Arc::make_mut(&mut t).area = Some(AreaKind::Polygon);
        assert!(!available(&t));
    }
}
