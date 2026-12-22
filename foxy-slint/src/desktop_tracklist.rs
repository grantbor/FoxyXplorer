//! TrackList window, source selection, structural commands and bounded lazy row model.
use crate::{DesktopWindow, TrackListRow, TrackListWindow};
use foxy_core::{domain::Track, selection::Selection, tracklist::{TrackTable, TrackListAction, TrackListSelection, TrackListEditAvailability, TrackListEditCommand, tracklist_edit_availability, format_tracklist_distance, tracklist_hdop_fraction}, measurement_color::measurement_color_u8};
use foxy_core::map::hit::{VertexHit, VertexRef};
use slint::{CloseRequestResponse, Color, ComponentHandle, Model, ModelRc, ModelTracker, PlatformError, SharedString};
use std::{cell::{Cell, RefCell}, rc::Rc, sync::Arc};

#[path = "desktop_tracklist_bench.rs"]
mod bench;
pub(crate) use bench::{run as run_benchmark, GuiSpan};

const CACHE_ROWS: usize = 128;
const MONTHS_EN: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
const MONTHS_RU: [&str; 12] = ["янв", "фев", "мар", "апр", "май", "июн", "июл", "авг", "сен", "окт", "ноя", "дек"];

pub(crate) fn available(track: &Track) -> bool { track.area.is_none() }

fn live_target(tracks: &[Arc<Track>], id: u64) -> Option<&Arc<Track>> {
    tracks.iter().find(|t| t.id == id && available(t))
}

// Keep the event token monotonic across geometry replacements, history
// restores and close/reopen, including when history restores the same Arc.
fn next_revision(revision: &mut u64) -> u64 {
    *revision = revision.wrapping_add(1);
    *revision
}

/// The immutable model owns the shared table (not one GUI row per point).
/// Direct-mapped cache bounds strings even on large random scrollbar jumps.
struct RowModel {
    table: Rc<TrackTable>,
    english: bool,
    cache: RefCell<Vec<Option<(usize, TrackListRow)>>>,
    trace: Option<bench::RowTrace>,
}

impl RowModel {
    fn new(table: Rc<TrackTable>, english: bool) -> Self {
        Self { table, english, cache: RefCell::new(vec![None; CACHE_ROWS]), trace: None }
    }

    fn for_window(table: Rc<TrackTable>, english: bool) -> Self {
        let mut model = Self::new(table, english);
        if bench::trace_enabled() { model.trace = Some(bench::RowTrace::default()); }
        model
    }

    fn format(&self, row: usize) -> Option<TrackListRow> {
        let data = self.table.row(row)?;
        let text = data.format(if self.english { &MONTHS_EN } else { &MONTHS_RU }, geoio::time::parts_local);
        let fraction = tracklist_hdop_fraction(data.hdop);
        // Match the exact opaque row surfaces in tracklist.slint.
        let color = |background: [u8; 3]| {
            fraction.map(|f| {
                let [r,g,b] = measurement_color_u8(f, background);
                Color::from_rgb_u8(r,g,b)
            }).unwrap_or_default()
        };
        Some(TrackListRow {
            number: text.number.into(), section: text.section.into(), latitude: text.latitude.into(),
            longitude: text.longitude.into(), elevation: text.elevation.into(), date: text.date.into(),
            time: text.time.into(), distance: text.distance.into(), calculated_speed: text.calculated_speed.into(),
            gps_speed: text.gps_speed.into(), hdop: text.hdop.into(), hdop_colored: fraction.is_some(),
            hdop_light: color([250;3]), hdop_dark: color([32;3]),
            hdop_selected_light: color([220,234,255]), hdop_selected_dark: color([40,62,92]),
        })
    }
}

impl Model for RowModel {
    type Data = TrackListRow;
    fn row_count(&self) -> usize { self.table.len() }
    fn row_data(&self, row: usize) -> Option<Self::Data> {
        if row >= self.row_count() { return None; }
        if let Some(trace) = &self.trace { trace.requests.set(trace.requests.get() + 1); }
        let slot = row % CACHE_ROWS;
        let mut cache = self.cache.borrow_mut();
        if let Some((cached, value)) = &cache[slot] {
            if *cached == row { return Some(value.clone()); }
        }
        if let Some(trace) = &self.trace { trace.misses.set(trace.misses.get() + 1); }
        let value = self.format(row)?;
        cache[slot] = Some((row, value.clone()));
        Some(value)
    }
    // Each model is immutable. A revision or locale change replaces it.
    fn model_tracker(&self) -> &dyn ModelTracker { &() }
}

impl Drop for RowModel {
    fn drop(&mut self) {
        if let Some(trace) = &self.trace {
            println!("[tracklist-perf] event=row_model_drop points={} requests={} misses={} cache_slots={} populated_rows={}",
                self.table.len(), trace.requests.get(), trace.misses.get(), CACHE_ROWS,
                self.cache.get_mut().iter().filter(|x| x.is_some()).count());
        }
    }
}

struct OpenTable {
    window: TrackListWindow,
    source: Arc<Track>,
    model: Rc<RowModel>,
    selection_view: Rc<RefCell<TrackListSelection>>,
    revision: u64,
    closed: Rc<Cell<bool>>,
    english: bool,
    dark: bool,
    last_edit_controls: Cell<Option<(TrackListEditAvailability, bool, bool, bool)>>,
}

impl OpenTable {
    fn new(source: Arc<Track>, selection: &Selection, revision: u64, english: bool, dark: bool) -> Result<Self, PlatformError> {
        let opened = bench::trace_enabled().then(std::time::Instant::now);
        let window = TrackListWindow::new()?;
        let model = Rc::new(RowModel::for_window(Rc::new(TrackTable::new(source.clone())), english));
        if let Some(opened) = opened { bench::attach_render_trace(&window, opened, model.row_count()); }
        let selection_view = Rc::new(RefCell::new(TrackListSelection::from_selection(&model.table, selection)));
        let view = selection_view.clone();
        // Only a presentation lookup. No borrow of PreviewState during a
        // Slint binding evaluation, and no mutation during scrolling.
        window.on_row_is_selected(move |row, _revision| {
            usize::try_from(row).ok().is_some_and(|row| view.borrow().contains(row))
        });
        window.set_model_revision(revision.to_string().into());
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
        let result = Self { window, source, model, selection_view, revision, closed, english, dark,
            last_edit_controls: Cell::new(None) };
        result.publish_title();
        result.publish_selection();
        Ok(result)
    }

    fn show(&self, _parent: &DesktopWindow) -> Result<(), PlatformError> {
        self.window.show()?;
        #[cfg(target_os = "linux")]
        crate::desktop_window_owner::attach_tracklist(_parent, &self.window);
        Ok(())
    }

    // Only an explicit TrackList command can present an existing window.
    // Periodic model updates must never steal focus or undo minimization.
    fn reopen(&self, parent: &DesktopWindow) -> Result<(), PlatformError> {
        #[cfg(target_os = "linux")]
        crate::desktop_window_owner::prepare_tracklist_reopen(&self.window)?;
        self.show(parent)?;
        #[cfg(target_os = "linux")]
        crate::desktop_window_owner::focus_tracklist_x11(&self.window);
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

    fn publish_selection(&self) {
        let (count, anchor) = {
            let view = self.selection_view.borrow();
            (view.len(), view.anchor())
        };
        self.window.set_selected_count(i32::try_from(count).unwrap_or(i32::MAX));
        self.window.set_anchor_row(anchor.and_then(|row| i32::try_from(row).ok()).unwrap_or(-1));
        self.window.set_selection_revision(self.window.get_selection_revision().wrapping_add(1));
    }

    fn reveal(&self, row: Option<usize>, center: bool) {
        if let Some(row) = row.and_then(|r| i32::try_from(r).ok()) {
            self.window.invoke_reveal_row(row, center);
        }
    }

    fn focus_and_center(&self, center: bool) {
        self.window.invoke_focus_table();
        if center {
            let anchor = self.selection_view.borrow().anchor();
            self.reveal(anchor, true);
        }
    }

    fn invalidate_actions(&mut self, revision: &mut u64) {
        self.revision = next_revision(revision);
        self.window.set_model_revision(self.revision.to_string().into());
    }

    fn sync(&mut self, source: Arc<Track>, selection: &mut Selection, revision: &mut u64, english: bool, dark: bool, preserve_indices: bool) {
        let geometry_changed = !self.model.table.matches_geometry(&source);
        let locale_changed = english != self.english;
        let metadata_changed = !Arc::ptr_eq(&self.source, &source);
        if geometry_changed || locale_changed {
            let same_track = source.id == self.source.id;
            let (scroll_x, scroll_y) = (self.window.get_scroll_x(), self.window.get_scroll_y());
            let table = if geometry_changed { Rc::new(TrackTable::new(source.clone())) }
                else { self.model.table.clone() };
            if geometry_changed {
                // A same-ID geometry replacement can reuse in-range indices
                // for different vertices. Switching to another ID must not
                // clear that other track's pre-existing selection.
                if source.id == self.source.id && !preserve_indices {
                    selection.points.retain(|&(id, _, _)| id != source.id);
                }
                if same_track && preserve_indices {
                    self.selection_view.borrow_mut().reconcile_coordinates(&table, selection);
                } else {
                    *self.selection_view.borrow_mut() = TrackListSelection::from_selection(&table, selection);
                }
                self.invalidate_actions(revision);
            }
            self.model = Rc::new(RowModel::for_window(table, english));
            self.window.set_rows(ModelRc::from(self.model.clone()));
            if geometry_changed {
                if same_track { self.window.invoke_restore_scroll(scroll_x, scroll_y); }
                else { self.window.invoke_reset_scroll(); }
                self.window.set_edit_status("".into());
                self.publish_selection();
            }
        }
        self.source = source;
        if locale_changed { self.english = english; self.window.set_english(english); }
        if dark != self.dark { self.dark = dark; self.window.set_dark_mode(dark); }
        if metadata_changed || geometry_changed || locale_changed { self.publish_title(); }
    }
}

/// Read-only snapshot identity for the map decoration adapter. The live
/// geometry is checked before exporting the source row or its display mask.
pub(crate) struct MarkerSource {
    pub track: Arc<Track>,
    pub revision: u64,
    pub selection_revision: u64,
    pub selected_count: usize,
    pub anchor: Option<foxy_core::map::hit::VertexRef>,
}

/// Exactly one secondary window. Session replacement explicitly closes it;
/// ordinary updates only rebuild metrics when the source geometry changes.
#[derive(Default)]
pub(crate) struct TrackListDisplay { open: Option<OpenTable>, revision: u64 }

impl TrackListDisplay {
    pub fn open(&mut self, parent: &DesktopWindow, source: Arc<Track>, selection: &mut Selection,
        english: bool, dark: bool) -> Result<(), PlatformError> {
        if !available(&source) { return Ok(()); }
        let _span = GuiSpan::new("open_request", -1, source.cached_points);
        if self.open.as_ref().is_some_and(|t| t.closed.get()) { self.open = None; }
        if let Some(table) = self.open.as_mut() {
            let different_track = source.id != table.source.id;
            table.sync(source, selection, &mut self.revision, english, dark, false);
            table.reopen(parent)?;
            table.focus_and_center(different_track);
            return Ok(());
        }
        let revision = next_revision(&mut self.revision);
        let table = OpenTable::new(source, selection, revision, english, dark)?;
        table.show(parent)?;
        table.focus_and_center(true);
        self.open = Some(table);
        Ok(())
    }

    pub fn close(&mut self) {
        if let Some(table) = self.open.take() {
            // Retire callbacks before asking the platform to hide the window.
            if !table.closed.replace(true) {
                if let Err(error) = table.window.hide() { eprintln!("[tracklist] hide: {error}"); }
            }
        }
    }

    /// Close immediately when a mutation removes the target or turns it
    /// into an Area. Undo may restore the track, but must not reopen an
    /// auxiliary window or silently attach it to a reused ID.
    pub fn retire_unavailable(&mut self, tracks: &[Arc<Track>], selection: &mut Selection) {
        if let Some(id) = self.active_track_id() {
            if live_target(tracks, id).is_none() {
                selection.points.retain(|&(track, _, _)| track != id);
                self.close();
            }
        }
    }

    /// History clears source vertex selection even for metadata-only
    /// restores. Revoke a pointer-down token even if the source Arc and
    /// geometry happen to be identical. No scroll or focus changes here.
    pub fn after_history_restore(&mut self, tracks: &[Arc<Track>], selection: &mut Selection) {
        self.retire_unavailable(tracks, selection);
        if let Some(table) = self.open.as_mut().filter(|t| !t.closed.get()) {
            let mut view = table.selection_view.borrow_mut();
            view.reconcile(&table.model.table, selection);
            view.reset_anchor();
            drop(view);
            table.invalidate_actions(&mut self.revision);
            table.publish_selection();
        }
    }

    /// Install a weak controller callback; never retain the main UI/state
    /// through a secondary window owned by that state.
    pub fn bind_actions(&self, action: impl Fn(SharedString, i32, i32, bool, bool) + 'static) {
        if let Some(table) = self.open.as_ref() { table.window.on_row_action(action); }
    }

    pub fn bind_edit_actions(&self, action: impl Fn(SharedString, i32) + 'static) {
        if let Some(table) = self.open.as_ref() { table.window.on_edit_action(action); }
    }

    pub fn bind_history_actions(&self, action: impl Fn(SharedString, bool) + 'static) {
        if let Some(table) = self.open.as_ref() { table.window.on_history_action(action); }
    }

    pub fn action_is_current(&self, tracks: &[Arc<Track>], revision: &str) -> bool {
        self.open.as_ref().is_some_and(|table| !table.closed.get()
            && action_is_current(&table.model.table, tracks, table.revision, revision))
    }

    pub fn active_track_id(&self) -> Option<u64> {
        self.open.as_ref().filter(|t| !t.closed.get()).map(|t| t.source.id)
    }

    /// A pointer gesture is scoped to the live visible table revision.
    pub fn map_token(&self, tracks: &[Arc<Track>]) -> Option<u64> {
        let table = self.open.as_ref().filter(|t| !t.closed.get())?;
        let source = live_target(tracks, table.source.id)?;
        (source.visible && table.model.table.matches_geometry(source) && table.model.row_count() != 0)
            .then_some(table.revision)
    }

    pub fn map_click(&self, tracks: &[Arc<Track>], selection: &mut Selection,
        revision: &str, hit: Option<&VertexHit>, ctrl: bool, shift: bool) -> bool {
        if !self.active_track_id().is_some_and(|id| selection.tracks.contains(&id))
            || self.map_token(tracks) != revision.parse::<u64>().ok() { return false; }
        let Some(table) = self.open.as_ref().filter(|t| !t.closed.get()) else { return false; };
        if !self.action_is_current(tracks, revision) { return false; }
        let Some(source) = live_target(tracks, table.source.id).filter(|t| t.visible) else { return false; };
        // A stale hit is not an empty-map click. Reject it, including a
        // different track, before changing any selection or anchor.
        let Some(row) = map_hit_row(&table.model.table, source, hit) else { return false; };
        let _span = GuiSpan::new("map_vertex_click", 0, table.model.row_count());
        let update = table.selection_view.borrow_mut().map_click(&table.model.table, selection, row, ctrl, shift);
        let Some(update) = update else { return false; };
        table.publish_selection();
        table.window.set_edit_status("".into());
        table.reveal(update.reveal_row, false);
        true
    }

    /// The rectangle query and this dispatch run synchronously in one
    /// controller borrow. Revalidate the table generation/geometry before
    /// using the batch of source indices (including a genuine empty batch).
    pub fn map_marquee(&self, tracks: &[Arc<Track>], selection: &mut Selection,
        revision: &str, vertices: &[VertexRef], append: bool, subtract: bool) -> bool {
        if !self.active_track_id().is_some_and(|id| selection.tracks.contains(&id))
            || self.map_token(tracks) != revision.parse::<u64>().ok() { return false; }
        let Some(table) = self.open.as_ref().filter(|t| !t.closed.get()) else { return false; };
        if !self.action_is_current(tracks, revision) { return false; }
        let _span = GuiSpan::new("map_vertex_marquee", if subtract { 2 } else if append { 1 } else { 0 }, table.model.row_count());
        let update = table.selection_view.borrow_mut().map_marquee(&table.model.table, selection, vertices, append, subtract);
        let Some(update) = update else { return false; };
        table.publish_selection();
        table.window.set_edit_status("".into());
        table.reveal(update.reveal_row, false);
        true
    }

    pub fn marker_source(&self, tracks: &[Arc<Track>]) -> Option<MarkerSource> {
        let table = self.open.as_ref().filter(|t| !t.closed.get())?;
        let track = live_target(tracks, table.source.id)?;
        if !table.model.table.matches_geometry(track) { return None; }
        let view = table.selection_view.borrow();
        Some(MarkerSource { track:track.clone(), revision:table.revision.checked_mul(2)?,
            selection_revision:view.rows_revision(), selected_count:view.len(),
            anchor:view.anchor().and_then(|row| table.model.table.vertex_at(row)) })
    }

    /// Called only on selection revision changes, not on camera/timer ticks.
    /// A compact bit mask avoids cloning the global vertex HashSet for the
    /// worker; select-all needs no point-by-point copy at all.
    pub fn marker_mask(&self) -> foxy_render::vertices::VertexMask {
        let Some(table) = self.open.as_ref().filter(|t| !t.closed.get()) else {
            return foxy_render::vertices::VertexMask::None;
        };
        let view = table.selection_view.borrow();
        foxy_render::vertices::VertexMask::from_rows(table.model.table.len(),view.len(),view.selected_rows())
    }

    /// A Center action is read-only, but still must refer to the current
    /// table and live source geometry, not an earlier window/session.
    pub fn center_request(&self, tracks: &[Arc<Track>], selection: &Selection, revision: &str,
        current: crate::map::Camera, viewport: crate::map::Viewport) -> Option<crate::map::Camera> {
        if !self.action_is_current(tracks, revision) { return None; }
        let source = live_target(tracks, self.active_track_id()?)?;
        foxy_core::tracklist::camera_for_tracklist_selection(source, selection, current, viewport)
    }

    pub fn edit_controls(&self, tracks: &[Arc<Track>], slot_protected: bool, busy: bool) {
        let Some(table) = self.open.as_ref().filter(|t| !t.closed.get()) else { return; };
        let live = tracks.iter().find(|t| t.id == table.source.id);
        let protected = slot_protected || live.is_some_and(|t|
            matches!(&t.source, foxy_core::domain::FileSource::Synced { .. }));
        let controls = if !busy && !protected {
            live.map(|t| tracklist_edit_availability(&table.model.table, t, &table.selection_view.borrow()))
                .unwrap_or_default()
        } else { TrackListEditAvailability::default() };
        // Outside grid changes only selection, so managed tracks are allowed.
        let can_select_outside_grid = !busy && live.is_some_and(|t|
            available(t) && table.model.table.matches_geometry(t));
        let next = Some((controls, protected, can_select_outside_grid, busy));
        if table.last_edit_controls.replace(next) == next { return; }
        table.window.set_interaction_blocked(busy);
        table.window.set_can_select_outside_grid(can_select_outside_grid);
        table.window.set_protected_track(protected);
        table.window.set_can_split(controls.split);
        table.window.set_can_stitch(controls.stitch);
        table.window.set_can_break_links(controls.break_links);
        table.window.set_can_join_links(controls.join_links);
        table.window.set_can_delete_points(controls.delete_points);
    }

    pub fn edit_status(&self, message: &str) {
        if let Some(table) = self.open.as_ref().filter(|t| !t.closed.get()) {
            table.window.set_edit_status(message.into());
        }
    }

    // Capture only the immutable source table and command for a synchronous
    // transaction. The main controller must revalidate session permissions
    // and prepare against the authoritative Selection and live Track.
    pub fn edit_request(&self, tracks: &[Arc<Track>], revision: &str, action: i32)
        -> Option<(Rc<TrackTable>, TrackListEditCommand)> {
        let table = self.open.as_ref().filter(|t| !t.closed.get())?;
        if !action_is_current(&table.model.table, tracks, table.revision, revision) { return None; }
        let command = decode_edit_action(&table.model.table, table.selection_view.borrow().anchor(), action)?;
        Some((table.model.table.clone(), command))
    }

    pub fn selection_action(&mut self, tracks: &[Arc<Track>], selection: &mut Selection,
        revision: &str, action: i32, row: i32, ctrl: bool, shift: bool) -> bool {
        let Some(table) = self.open.as_ref() else { return false; };
        if table.closed.get() || !action_is_current(&table.model.table, tracks, table.revision, revision) { return false; }
        let _span = GuiSpan::new("selection", action, table.model.row_count());
        let Some(action) = decode_action(action, row, ctrl, shift) else { return false; };
        let update = table.selection_view.borrow_mut().apply(&table.model.table, selection, action);
        let Some(update) = update else { return false; };
        table.publish_selection();
        table.window.set_edit_status("".into());
        table.reveal(update.reveal_row, false);
        true
    }

    pub fn select_outside_grid(&self, tracks: &[Arc<Track>], selection: &mut Selection,
        revision: &str, grid: Option<&grid::Grid>, declination: f64) -> bool {
        if !self.action_is_current(tracks, revision) { return false; }
        let Some(table) = self.open.as_ref() else { return false; };
        let _span = GuiSpan::new("outside_grid", 5, table.model.row_count());
        table.selection_view.borrow_mut().select_outside_grid(&table.model.table, selection, grid, declination);
        table.publish_selection();
        table.window.set_edit_status("".into());
        true
    }

    /// Called by external object/map selection changes, not by scroll/timer.
    /// A geometry mismatch is handled by sync before accepting more input.
    pub fn reconcile(&self, tracks: &[Arc<Track>], selection: &Selection) {
        let Some(table) = self.open.as_ref() else { return; };
        if table.closed.get() || !tracks.iter().any(|t| available(t) && table.model.table.matches_geometry(t)) { return; }
        let changed = table.selection_view.borrow_mut().reconcile(&table.model.table, selection);
        if changed { table.publish_selection(); }
    }

    /// External cleanup selected original indices on the current geometry.
    /// Keep a visible existing window in place; reveal the first finding.
    pub fn reveal_review(&self, id: u64) {
        let Some(table) = self.open.as_ref().filter(|t| !t.closed.get() && t.source.id == id) else { return; };
        let row = table.selection_view.borrow().selected_rows().min();
        table.reveal(row, true);
    }

    // Called after the structural sync rebuilt this table. Select by exact
    // source index, not by a second nearest-screen hit at a crossing.
    pub fn select_inserted_vertex(&self, selection: &mut Selection, vertex: VertexRef) {
        let Some(table) = self.open.as_ref().filter(|t| !t.closed.get() && t.source.id == vertex.track_id) else { return; };
        let Some(row) = table.model.table.row_index(vertex) else { return; };
        let update = table.selection_view.borrow_mut()
            .map_click(&table.model.table, selection, Some(row), false, false);
        if let Some(update) = update {
            table.publish_selection();
            table.reveal(update.reveal_row, false);
        }
    }

    pub fn reset_anchor(&self) {
        let Some(table) = self.open.as_ref() else { return; };
        let changed = table.selection_view.borrow_mut().reset_anchor();
        if changed { table.publish_selection(); }
    }

    /// Only the coordinate-only move transaction may opt out of retiring
    /// row indices. Rebuild numeric metrics and revoke the old event token.
    pub fn sync_coordinate_edit(&mut self, source: Arc<Track>, selection: &mut Selection,
        hit: VertexRef, english: bool, dark: bool) {
        let Some(table) = self.open.as_mut().filter(|t| !t.closed.get() && t.source.id == source.id) else { return; };
        table.sync(source, selection, &mut self.revision, english, dark, true);
        table.reveal(table.model.table.row_index(hit), false);
    }

    pub fn sync(&mut self, tracks: &[Arc<Track>], selection: &mut Selection, english: bool, dark: bool) {
        let Some(table) = self.open.as_mut() else { return; };
        if table.closed.get() { self.open = None; return; }
        let Some(source) = live_target(tracks, table.source.id) else {
            let id = table.source.id;
            selection.points.retain(|&(track, _, _)| track != id);
            self.close(); return;
        };
        if !Arc::ptr_eq(source, &table.source) || english != table.english || dark != table.dark {
            table.sync(source.clone(), selection, &mut self.revision, english, dark, false);
        }
    }
}

/// Outer None means invalid/stale, inner None means genuine empty space.
fn map_hit_row(table: &TrackTable, source: &Track, hit: Option<&VertexHit>) -> Option<Option<usize>> {
    if !source.visible || source.area.is_some() || !table.matches_geometry(source) { return None; }
    match hit {
        None => Some(None),
        Some(hit) => {
            hit.resolve_current(source)?;
            Some(Some(table.row_index(hit.vertex)?))
        }
    }
}

fn action_is_current(table: &TrackTable, tracks: &[Arc<Track>], revision: u64, event_revision: &str) -> bool {
    event_revision.parse::<u64>().ok() == Some(revision)
        && live_target(tracks, table.source_track().id).is_some_and(|track| table.matches_geometry(track))
}

fn decode_edit_action(table: &TrackTable, anchor: Option<usize>, action: i32) -> Option<TrackListEditCommand> {
    use TrackListEditCommand::*;
    Some(match action {
        0 => Split { anchor: table.vertex_at(anchor?)? },
        1 => Stitch,
        2 => Break,
        3 => Join,
        4 => Delete { leave_gap: false },
        5 => Delete { leave_gap: true },
        _ => return None,
    })
}

fn decode_action(action: i32, row: i32, ctrl: bool, shift: bool) -> Option<TrackListAction> {
    Some(match action {
        0 => TrackListAction::Click { row: usize::try_from(row).ok()?, ctrl, shift },
        1 | 2 => TrackListAction::Step { up: action == 1, extend: shift },
        3 => TrackListAction::SelectAll,
        4 => TrackListAction::ClearAll,
        _ => return None,
    })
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
    fn map_hit_row_rejects_hidden_replaced_and_foreign_sources() {
        let source = track(3);
        let table = TrackTable::new(source.clone());
        use foxy_core::map::{hit::TrackLineIndex, xyz::{Camera, Viewport}};
        let camera = Camera::from_lat_lon(55.123456789,82.000002,21.0).unwrap();
        let projection = camera.projection(Viewport::new(800.0,600.0,1.25).unwrap());
        let mut index = TrackLineIndex::default();
        let ids = std::collections::HashSet::from([42]);
        let hit = index.hit_vertex(&[source.clone()],&ids,projection,(400.0,300.0)).hit.unwrap();
        assert_eq!(map_hit_row(&table,&source,Some(&hit)),Some(Some(2)));
        assert_eq!(map_hit_row(&table,&source,None),Some(None));
        let mut hidden = source.clone();
        Arc::make_mut(&mut hidden).visible = false;
        assert_eq!(map_hit_row(&table,&hidden,None),None);
        let mut changed = source.clone();
        Arc::make_mut(&mut changed).segments[1].points[0].lon += 0.001;
        assert_eq!(map_hit_row(&table,&changed,None),None);
        let changed_table = TrackTable::new(changed.clone());
        assert_eq!(map_hit_row(&changed_table,&changed,Some(&hit)),None);
        let mut foreign = source.clone();
        Arc::make_mut(&mut foreign).id += 1;
        assert_eq!(map_hit_row(&table,&foreign,None),None);
    }

    #[test]
    fn action_guard_rejects_stale_revision_geometry_and_area() {
        let mut source = track(2);
        let table = TrackTable::new(source.clone());
        assert!(action_is_current(&table, &[source.clone()], 42, "42"));
        assert!(!action_is_current(&table, &[source.clone()], 42, "41"));
        assert!(!action_is_current(&table, &[], 42, "42"));
        Arc::make_mut(&mut source).name = "renamed".into();
        assert!(action_is_current(&table, &[source.clone()], 42, "42"));
        Arc::make_mut(&mut source).area = Some(AreaKind::Polygon);
        assert!(!action_is_current(&table, &[source.clone()], 42, "42"));
        Arc::make_mut(&mut source).area = None;
        Arc::make_mut(&mut source).segments[1].points[0].lat += 0.001;
        assert!(!action_is_current(&table, &[source], 42, "42"));
    }

    #[test]
    fn history_and_reopen_tokens_reject_old_events_even_with_identical_source() {
        let source = track(3);
        let table = TrackTable::new(source.clone());
        let tracks = [source];
        let mut generation = 0;
        let first = next_revision(&mut generation).to_string();
        assert!(action_is_current(&table, &tracks, generation, &first));
        // Metadata-only Undo/Redo can restore the identical shared geometry.
        let restored = next_revision(&mut generation).to_string();
        assert!(!action_is_current(&table, &tracks, generation, &first));
        assert!(action_is_current(&table, &tracks, generation, &restored));
        // Close, followed by a fresh open of exactly the same track.
        let reopened = next_revision(&mut generation).to_string();
        assert!(!action_is_current(&table, &tracks, generation, &restored));
        assert!(action_is_current(&table, &tracks, generation, &reopened));
        assert!(!action_is_current(&table, &[], generation, &reopened));
    }

    #[test]
    fn target_resolution_is_by_id_not_position_and_allows_hidden_managed_tracks() {
        let mut managed = track(2);
        let t = Arc::make_mut(&mut managed);
        t.visible = false;
        t.source = FileSource::Synced { path: "test.plt".into() };
        let mut other = track(2);
        Arc::make_mut(&mut other).id = 43;
        assert!(Arc::ptr_eq(live_target(&[other.clone(), managed.clone()], 42).unwrap(), &managed));
        assert!(live_target(&[other.clone()], 42).is_none());
        Arc::make_mut(&mut managed).area = Some(AreaKind::Polygon);
        assert!(live_target(&[managed, other], 42).is_none());
    }

    #[test]
    fn closed_table_cannot_forward_history_or_change_grid_selection() {
        let source = track(2);
        let table = TrackListDisplay::default();
        let mut selection = Selection::default();
        selection.points.insert((42, 1, 0));
        assert!(!table.action_is_current(&[source.clone()], "0"));
        let current = crate::map::Camera::from_lat_lon(0.0, 0.0, 12.0).unwrap();
        let viewport = crate::map::Viewport::new(800.0, 600.0, 1.0).unwrap();
        assert!(table.center_request(&[source.clone()], &selection, "0", current, viewport).is_none());
        for revision in ["0", "invalid"] {
            assert!(!table.map_marquee(&[source.clone()], &mut selection, revision, &[], false, false));
            assert!(!table.map_marquee(&[source.clone()], &mut selection, revision, &[VertexRef::from((42,1,0))], false, true));
        }
        assert!(!table.select_outside_grid(&[source], &mut selection, "0", None, 0.0));
        assert!(selection.points.contains(&(42, 1, 0)));
    }

    #[test]
    fn decode_selection_action_rejects_invalid_rows_and_commands() {
        assert_eq!(decode_action(0, -1, false, false), None);
        assert_eq!(decode_action(99, 0, false, false), None);
        assert_eq!(decode_action(0, 7, true, true), Some(TrackListAction::Click { row: 7, ctrl: true, shift: true }));
        assert_eq!(decode_action(1, -1, false, true), Some(TrackListAction::Step { up: true, extend: true }));
        assert_eq!(decode_action(2, -1, false, false), Some(TrackListAction::Step { up: false, extend: false }));
        assert_eq!(decode_action(3, -1, false, false), Some(TrackListAction::SelectAll));
        assert_eq!(decode_action(4, -1, false, false), Some(TrackListAction::ClearAll));
    }

    #[test]
    fn edit_command_decoding_uses_original_vertex_and_rejects_bad_anchor() {
        use TrackListEditCommand::*;
        let table = TrackTable::new(track(3));
        assert_eq!(decode_edit_action(&table, Some(1), 0), Some(Split { anchor: (42,1,1).into() }));
        assert_eq!(decode_edit_action(&table, None, 0), None);
        assert_eq!(decode_edit_action(&table, Some(3), 0), None);
        assert_eq!(decode_edit_action(&table, None, 1), Some(Stitch));
        assert_eq!(decode_edit_action(&table, None, 2), Some(Break));
        assert_eq!(decode_edit_action(&table, None, 3), Some(Join));
        assert_eq!(decode_edit_action(&table, None, 4), Some(Delete { leave_gap: false }));
        assert_eq!(decode_edit_action(&table, None, 5), Some(Delete { leave_gap: true }));
        assert_eq!(decode_edit_action(&table, None, 6), None);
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
        let [r,g,b] = measurement_color_u8(0.0,[220,234,255]);
        assert_eq!(en.hdop_selected_light,Color::from_rgb_u8(r,g,b));
        let [r,g,b] = measurement_color_u8(0.0,[40,62,92]);
        assert_eq!(en.hdop_selected_dark,Color::from_rgb_u8(r,g,b));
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
