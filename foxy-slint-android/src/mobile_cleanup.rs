//! Mobile manual-review adapter for the ordinary desktop cleanup pipeline.
//! No new damage heuristics. The table owns the exact repaired source revision.
use crate::{AndroidWindow, ReviewRow, geodata::{Dataset, Prepared}, desktop_cleanup};
use foxy_core::{domain::{self, PolyType, cleanup::{self, CleanupReview}},
    tracklist::{TrackTable, TrackListEditCommand, TrackListEditError, prepare_track_point_edit}};
use slint::{Model, ModelNotify, ModelTracker, ModelRc};
use std::{cell::{Cell, RefCell}, collections::HashSet, rc::Rc, path::Path, sync::Arc};

const MONTHS: [&str; 12] = ["янв","фев","мар","апр","май","июн","июл","авг","сен","окт","ноя","дек"];

pub struct Seed {
    table: TrackTable,
    suggested: Vec<usize>,
    notice: String,
    kind: Option<CleanupReview>,
    cleanup: bool,
    writable: bool,
}

pub struct ResultView {
    pub prepared: Option<Prepared>,
    pub review: Option<Seed>,
    pub status: String,
}

/// Run on the geodata worker. Only the authoritative final geometry owns
/// review indices; persist automatic repairs before publishing the table.
pub fn clean(mut data: Dataset, id: u64, path: &Path) -> Result<ResultView, String> {
    let mut plan = cleanup::prepare_cleanup(data.editable_line(id)?);
    let status = desktop_cleanup::status(&plan, false)
        .replace("Alt+Delete — разорвать.", "Разорвите только подтверждённые перелёты.")
        .replace("Alt+Backspace — соединить.", "Соедините только подтверждённые разрывы.");
    let changed = plan.replacement.is_some();
    if let Some(track) = plan.replacement.take() {
        *data.track_mut(id).ok_or("Трек не найден")? = track;
    }
    let review = if let Some(kind) = plan.review {
        let table = TrackTable::new(Arc::new(data.editable_line(id)?.clone()));
        let mut suggested: Vec<_> = plan.review_points.into_iter()
            .filter_map(|key| table.row_index(key.into())).collect();
        suggested.sort_unstable();
        suggested.dedup();
        Some(Seed { table, suggested, notice: status.clone(), kind: Some(kind), cleanup: true, writable: true })
    } else { None };
    let prepared = if changed {
        let prepared = Prepared::new(data)?;
        prepared.data.save(path)?;
        Some(prepared)
    } else { None };
    Ok(ResultView { prepared, review, status })
}

/// Open the ordinary lazy point list. The same worker can select original
/// points beyond the reference-grid threshold without blocking the UI.
pub fn open(data: Dataset, id: u64, grid: Option<grid::Grid>) -> Result<ResultView, String> {
    let source = data.tracklist_source(id)?;
    let table = TrackTable::new(Arc::new(source.clone()));
    let mut suggested: Vec<_> = table.outside_grid_vertices(grid.as_ref(), 0.0)
        .filter_map(|v| table.row_index(v)).collect();
    suggested.sort_unstable();
    suggested.dedup();
    let writable = data.editable_line(id).is_ok();
    let mut notice = format!("Точек: {}  |  Сегментов: {}  |  Длина: {}",
        table.len(), table.segment_count(),
        foxy_core::tracklist::format_tracklist_distance(table.distance_m(), "м", "км"));
    if grid.is_some() { notice.push_str(&format!("  |  Вне сетки: {}", suggested.len())); }
    if !writable { notice.push_str("  |  FoxySync: только просмотр"); }
    Ok(ResultView { prepared: None,
        review: Some(Seed { table, suggested, notice, kind: None, cleanup: false, writable }),
        status: String::new() })
}

fn edit_error(error: TrackListEditError) -> String {
    use TrackListEditError::*;
    match error {
        StaleGeometry => "Трек изменился; откройте список заново",
        ProtectedTrack => "Защищённый трек: только просмотр",
        RequiresLine => "Требуется линейный трек",
        InvalidSelection | InvalidStitch(_) => "Недопустимый выбор точек",
        NoEffect => "Нет изменений",
    }.into()
}

pub fn edit(mut data: Dataset, id: u64, keys: HashSet<(usize, usize)>,
    command: TrackListEditCommand, path: &Path, cleanup: bool) -> Result<ResultView, String> {
    let result = prepare_track_point_edit(data.editable_line(id)?, &keys, command).map_err(edit_error)?;
    let affected = result.affected;
    *data.track_mut(id).ok_or("Трек не найден")? = result.track;
    let status = match command {
        TrackListEditCommand::Break => format!("Разорвано связей: {affected}"),
        TrackListEditCommand::Join => format!("Соединено разрывов: {affected}"),
        TrackListEditCommand::Delete { .. } => format!("Удалено точек: {affected}"),
        TrackListEditCommand::Split { .. } => "Сегмент разделён".into(),
        TrackListEditCommand::Stitch => "Сегменты сшиты".into(),
    };
    let table = TrackTable::new(Arc::new(data.editable_line(id)?.clone()));
    let review = Some(Seed { table, suggested: Vec::new(), kind: None,
        notice: if cleanup { format!("{status}. Повторите очистку для следующего этапа проверки.") }
        else { format!("{status}. Точек: {} | Сегментов: {}", data.editable_line(id)?.cached_points,
            data.editable_line(id)?.segments.len()) }, cleanup, writable: true });
    let prepared = Prepared::new(data)?;
    prepared.data.save(path)?;
    Ok(ResultView { prepared: Some(prepared), review, status })
}

/// Virtual data model: no allocation of two million formatted Slint rows.
pub struct Review {
    seed: Seed,
    selected: RefCell<HashSet<usize>>,
    only_suggested: Cell<bool>,
    notify: ModelNotify,
}

impl Review {
    pub fn new(seed: Seed) -> Rc<Self> {
        let selected = seed.suggested.iter().copied().collect();
        let only_suggested = seed.cleanup && !seed.suggested.is_empty();
        Rc::new(Self { seed, selected: RefCell::new(selected),
            only_suggested: Cell::new(only_suggested), notify: ModelNotify::default() })
    }

    pub fn id(&self) -> u64 { self.seed.table.source_track().id }
    pub fn matches(&self, data: &Dataset) -> bool {
        data.tracklist_source(self.id()).is_ok_and(|t| self.seed.table.matches_geometry(t))
    }
    pub fn cleanup(&self) -> bool { self.seed.cleanup }

    pub fn writable(&self) -> bool { self.seed.writable }

    pub fn split_anchor(&self) -> Option<foxy_core::map::hit::VertexRef> {
        let selected = self.selected.borrow();
        if selected.len() != 1 { return None; }
        self.seed.table.vertex_at(*selected.iter().next()?)
    }

    pub fn center(&self, current: crate::map::Camera, viewport: crate::map::Viewport)
        -> Option<crate::map::Camera> {
        let selection = foxy_core::selection::Selection {
            points: self.keys().into_iter().map(|(seg, point)| (self.id(), seg, point)).collect(),
            ..Default::default()
        };
        foxy_core::tracklist::camera_for_tracklist_selection(self.seed.table.source_track(),
            &selection, current, viewport)
    }

    pub fn keys(&self) -> HashSet<(usize, usize)> {
        self.selected.borrow().iter().filter_map(|&row| self.seed.table.vertex_at(row))
            .map(|v| (v.segment, v.point)).collect()
    }
    pub fn point(&self, row: i32) -> Option<(f64, f64)> {
        let data = self.seed.table.row(usize::try_from(row).ok()?)?;
        Some((data.lat, data.lon))
    }
    pub fn publish(self: &Rc<Self>, ui: &AndroidWindow) {
        let t = self.seed.table.source_track();
        ui.set_review_name(t.name.as_str().into());
        ui.set_review_cleanup(self.seed.cleanup);
        ui.set_review_writable(self.seed.writable);
        ui.set_review_notice(self.seed.notice.as_str().into());
        ui.set_review_kind(match self.seed.kind {
            Some(CleanupReview::Transfers) => "Перелёты",
            Some(CleanupReview::Suspects) => "Подозрительные точки",
            Some(CleanupReview::Joins) => "Разрывы",
            None => if self.seed.cleanup { "Проверка трека" } else { "Список точек" },
        }.into());
        ui.set_review_total(self.seed.table.len() as i32);
        ui.set_review_suggested(self.seed.suggested.len() as i32);
        ui.set_review_only_suggested(self.only_suggested.get());
        ui.set_review_rows(ModelRc::from(self.clone()));
        ui.set_review_scroll_row(0);
        ui.set_review_scroll_revision(ui.get_review_scroll_revision().wrapping_add(1));
        self.publish_controls(ui);
    }
    fn publish_controls(&self, ui: &AndroidWindow) {
        let selected = self.keys();
        let t = self.seed.table.source_track();
        ui.set_review_selected(selected.len() as i32);
        let hidden = if self.only_suggested.get() {
            self.selected.borrow().iter().filter(|row| self.seed.suggested.binary_search(row).is_err()).count()
        } else { 0 };
        ui.set_review_hidden_selected(hidden as i32);
        ui.set_review_can_break(self.seed.writable && t.props.poly_type == PolyType::Line
            && domain::selected_track_link_count(&t.segments, &selected) > 0);
        ui.set_review_can_join(self.seed.writable && t.props.poly_type == PolyType::Line
            && !domain::selected_segment_joins(&t.segments, &selected).is_empty());
        ui.set_review_can_split(self.seed.writable && self.split_anchor().is_some_and(|v|
            domain::can_split_segment_at_shared_point(&t.segments, v.segment, v.point)));
        ui.set_review_can_stitch(self.seed.writable && selected.len() == 2 && {
            let mut keys = selected.iter().copied();
            let a = keys.next().unwrap();
            let b = keys.next().unwrap();
            let (a,b) = if a < b { (a,b) } else { (b,a) };
            domain::inspect_segment_stitch(&t.segments, a,b).is_ok()
        });
    }
    pub fn toggle(&self, ui: &AndroidWindow, row: i32) {
        let Ok(row) = usize::try_from(row) else { return; };
        if row >= self.seed.table.len() { return; }
        {
            let mut selected = self.selected.borrow_mut();
            if !selected.remove(&row) { selected.insert(row); }
        }
        if self.only_suggested.get() {
            if let Ok(index) = self.seed.suggested.binary_search(&row) { self.notify.row_changed(index); }
        } else { self.notify.row_changed(row); }
        self.publish_controls(ui);
    }
    pub fn filter(&self, ui: &AndroidWindow, only: bool) {
        let only = only && !self.seed.suggested.is_empty();
        if self.only_suggested.replace(only) != only { self.notify.reset(); }
        ui.set_review_only_suggested(only);
        ui.set_review_scroll_row(if only { 0 } else { self.seed.suggested.first().copied().unwrap_or(0) as i32 });
        ui.set_review_scroll_revision(ui.get_review_scroll_revision().wrapping_add(1));
        self.publish_controls(ui);
    }
    pub fn clear_selection(&self, ui: &AndroidWindow) {
        self.selected.borrow_mut().clear();
        self.notify.reset();
        self.publish_controls(ui);
    }
}

impl Model for Review {
    type Data = ReviewRow;
    fn row_count(&self) -> usize {
        if self.only_suggested.get() { self.seed.suggested.len() } else { self.seed.table.len() }
    }
    fn row_data(&self, index: usize) -> Option<ReviewRow> {
        let row = if self.only_suggested.get() { *self.seed.suggested.get(index)? } else { index };
        let data = self.seed.table.row(row)?;
        let text = data.format(&MONTHS, geoio::time::parts_local);
        Some(ReviewRow {
            source_row: row as i32,
            number: format!("{} · сег. {}", text.number, text.section).into(),
            coordinates: format!("{}  {}", text.latitude, text.longitude).into(),
            datetime: format!("{} {}", text.date, text.time).into(),
            metrics: format!("{} м · {} км/ч · GPS {} · HDOP {} · Выс. {} м", text.distance,
                text.calculated_speed, text.gps_speed, text.hdop,
                if text.elevation.is_empty() { "—" } else { text.elevation.as_str() }).into(),
            selected: self.selected.borrow().contains(&row),
            suggested: self.seed.suggested.binary_search(&row).is_ok(),
        })
    }
    fn model_tracker(&self) -> &dyn ModelTracker { &self.notify }
}
