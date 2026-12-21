//! Opt-in D6.3g measurements. Use the actual lazy RowModel and core commands;
//! never initialize a GUI backend, profile, network or autosave in bench mode.
use super::{RowModel, CACHE_ROWS};
use foxy_core::{
    domain::{FileSource, Track, TrackPoint, TrackSegment, recompute_track_stats},
    map::xyz::Camera,
    selection::Selection,
    session::{KitOverlays, Session, SessionView, SESSION_VERSION, write_session_to},
    tracklist::{TrackTable, TrackListSelection, TrackListAction, TrackListEditCommand,
        prepare_tracklist_edit, tracklist_edit_availability},
};
use slint::Model;
use std::{hint::black_box, io, path::Path, rc::Rc, sync::Arc, time::Instant};

const OPEN_SAMPLES: usize = 7;
const SELECT_SAMPLES: usize = 5;
const VIEW_ROWS: usize = 32;
const SCROLL_SAMPLES: usize = 512;
const GRID_NODES: usize = 4;

fn fixture_track(count: usize) -> Arc<Track> {
    assert!((3..=1_000_000).contains(&count));
    let third = count / 3;
    let mut row = 0;
    let segments = [third, 0, third, count - 2 * third].into_iter().map(|len| {
        let points = (0..len).map(|_| {
            let i = row;
            row += 1;
            TrackPoint {
                lat: 55.0 + 0.002 * (i as f64 * 0.001).sin(),
                lon: 82.0 + 0.15 * i as f64 / (count - 1) as f64,
                ele: (i % 13 != 0).then_some(120.0 + (i % 83) as f64 * 0.125),
                time: (i % 17 != 0).then_some(1_700_000_000.0 + i as f64),
                hdop: (i % 7 != 0).then_some([0.8, 3.2, 7.5, 14.0, 22.0][i % 5]),
                speed_m_s: (i % 11 != 0).then_some((i % 19) as f64 * 0.25),
            }
        }).collect();
        TrackSegment { points }
    }).collect();
    let mut track = Track {
        id: 1, name: format!("TrackList bench {count}"), color: [30, 120, 220],
        visible: true, source: FileSource::New, segments, props: Default::default(),
        area: None, needs_simplification: false, cached_points: 0, cached_distance_m: 0.0,
    };
    recompute_track_stats(&mut track);
    Arc::new(track)
}

fn fixture_grid() -> grid::Grid {
    grid::Grid { nodes: (0..GRID_NODES).map(|i| grid::Node {
        name: format!("B{i}"), lat: 55.0, lon: 82.0 + i as f64 * 0.05,
    }).collect() }
}

// Only a newly created directory is accepted: no existing file or session
// is overwritten. Use the existing production codec, not a bespoke format.
fn write_fixture(dir: &Path, track: Arc<Track>, grid: &grid::Grid) -> io::Result<()> {
    let view = Camera::from_lat_lon(55.0, 82.075, 12.0).unwrap().to_mercator().unwrap();
    let session = Session {
        version: SESSION_VERSION, last_kit: None, last_session_file: None, theme: None,
        view: SessionView {
            cx: view.cx, cy: view.cy, scale: view.scale, active: 0,
            show_grid: true, show_utm_grid: false, show_labels: false,
            show_wiki: false, show_area_labels: false, show_dem: false,
            format_str: "Decimal".into(), window_size: None, window_pos: None,
        },
        tracks: vec![track], waypoints: vec![], next_id: 2,
        sync_dismissed: Default::default(), sync_track_slots: Default::default(),
        sync_waypoint_slots: Default::default(), last_open_dir: None, last_save_dir: None,
        ftp_remote_folder: String::new(), foxydrop_folder: String::new(),
        kit_overlays: Some(KitOverlays::capture(Some(grid), &[], &[])), portable: None,
    };
    std::fs::create_dir(dir)?;
    let path = dir.join("tracklist.foxy");
    write_session_to(&session, &path)?;
    println!("[tracklist-bench] fixture={}", path.display());
    Ok(())
}

fn ms(start: Instant) -> f64 { start.elapsed().as_secs_f64() * 1000.0 }

fn distribution(label: &str, values: &mut [f64]) {
    assert!(!values.is_empty());
    let first = values[0];
    values.sort_by(f64::total_cmp);
    let n = values.len();
    let mean = values.iter().sum::<f64>() / n as f64;
    let median = (values[(n - 1) / 2] + values[n / 2]) * 0.5;
    let p95 = values[(n * 95).div_ceil(100) - 1];
    println!("[tracklist-bench] {label} samples={n} first_ms={first:.6} mean_ms={mean:.6} median_ms={median:.6} p95_ms={p95:.6} max_ms={:.6}", values[n-1]);
}

// Linux process checkpoints; RSS includes the allocator, shared libraries,
// source data and all currently live allocations. HWM is cumulative.
fn memory(label: &str) {
    let status = std::fs::read_to_string("/proc/self/status").ok();
    let value = |key: &str| -> Option<u64> {
        status.as_ref()?.lines().find_map(|line| {
            line.strip_prefix(key)?.split_whitespace().next()?.parse().ok()
        })
    };
    match (value("VmRSS:"), value("VmHWM:")) {
        (Some(rss), Some(hwm)) => println!("[tracklist-bench] memory={label} rss_kib={rss} hwm_kib={hwm}"),
        _ => println!("[tracklist-bench] memory={label} rss=unavailable"),
    }
}

fn request_view(model: &RowModel, first: usize, len: usize) {
    for row in first..first + len {
        black_box(model.row_data(row).expect("valid visible row"));
    }
}

// Separate D6.4b phase: the same pure renderer as the desktop worker,
// without native uploads or event-loop/compositor timing. Run only after
// the D6.3g baseline checkpoints so those measurements stay comparable.
fn vertex_benchmark(source: &Track) {
    use foxy_core::map::xyz::Viewport;
    use foxy_render::vertices::{PreparedVertices,VertexMask};
    let count=source.cached_points;
    let start=Instant::now();
    let prepared=PreparedVertices::new(source);
    println!("[vertex-bench] points={count} prepare_ms={:.6}",ms(start));
    memory("vertex_prepared");
    let v=Viewport::new(984.0,580.0,1.25).unwrap();
    let p=source.segments.iter().flat_map(|s|s.points.iter()).nth(count/2).unwrap();
    let single=VertexMask::from_rows(count,1,[count/2].into_iter());
    let all=VertexMask::All;
    for (name,c) in [("overview",Camera::from_lat_lon(55.0,82.075,12.0).unwrap()),
        ("detail",Camera::from_lat_lon(p.lat,p.lon,18.0).unwrap())] {
        for (pass,mask) in [("white",None),("one",Some(&single)),("all",Some(&all))] {
            let mut values=Vec::new();
            let mut bytes=0;
            for _ in 0..5 {
                let start=Instant::now();
                let tile=prepared.render(v,c,source.props.line_color,mask).expect("fixture has visible vertices");
                values.push(ms(start));
                bytes=tile.picture.as_bytes().len();
                black_box(tile);
            }
            println!("[vertex-bench] view={name} pass={pass} image_bytes={bytes} zoom={:.1} dpi={:.2}",c.zoom,v.dpi);
            distribution(&format!("vertex_{name}_{pass}"),&mut values);
        }
    }
    memory("vertex_after_rasters");
    assert!(prepared.matches(source));
    println!("[vertex-bench] invariants=ok");
}

pub(crate) fn run(count: usize, fixture: Option<&Path>) -> io::Result<()> {
    println!("[tracklist-bench] version=1 points={count} segments=4 nonempty_segments=3 visible_rows={} cache_slots={CACHE_ROWS} scroll_samples={SCROLL_SAMPLES} profile={} arch={} os={}",
        VIEW_ROWS.min(count), if cfg!(debug_assertions) { "debug" } else { "release" }, std::env::consts::ARCH, std::env::consts::OS);
    if cfg!(debug_assertions) { eprintln!("[tracklist-bench] use a release build for comparable timings"); }
    memory("before_source");
    let source = fixture_track(count);
    let grid = fixture_grid();
    let identity = source.segments.identity();
    assert_eq!(source.cached_points, count);
    println!("[tracklist-bench] source_geometry_bytes={}", source.segments.allocated_bytes());
    memory("source_ready");
    let rows = VIEW_ROWS.min(count);
    let mut cold_table = Vec::new();
    let mut first_view = Vec::new();
    let mut total_open = Vec::new();
    // Each trial has a fresh table and empty row cache; OS/allocator caches
    // may remain warm. Excludes real window creation, layout and rendering.
    let model = loop {
        let start = Instant::now();
        let table = Rc::new(TrackTable::new(source.clone()));
        cold_table.push(ms(start));
        let view_start = Instant::now();
        let model = RowModel::new(table, false);
        assert_eq!(model.row_count(), count);
        assert!(model.cache.borrow().iter().all(Option::is_none));
        let empty = TrackListSelection::from_selection(&model.table, &Selection::default());
        assert!(empty.is_empty());
        request_view(&model, 0, rows);
        first_view.push(ms(view_start));
        total_open.push(ms(start));
        if cold_table.len() == OPEN_SAMPLES { break model; }
    };
    distribution("cold_table", &mut cold_table);
    distribution("cold_model_and_first_view", &mut first_view);
    distribution("cold_table_and_first_view", &mut total_open);
    let table = &model.table;
    assert!(Arc::ptr_eq(table.source_track(), &source));
    println!("[tracklist-bench] table_estimated_bytes={} table_bytes_per_point={:.4}", table.estimated_bytes(), table.estimated_bytes() as f64 / count as f64);
    memory("table_ready");

    let mut warm = Vec::new();
    let mut sequential = Vec::new();
    let mut jumps = Vec::new();
    let positions = count - rows + 1;
    for _ in 0..SCROLL_SAMPLES {
        let start = Instant::now();
        request_view(&model, 0, rows);
        warm.push(ms(start));
    }
    for i in 0..SCROLL_SAMPLES {
        let start = Instant::now();
        request_view(&model, i % positions, rows);
        sequential.push(ms(start));
    }
    for i in 0..SCROLL_SAMPLES {
        let start = Instant::now();
        request_view(&model, (i * 7919) % positions, rows);
        jumps.push(ms(start));
    }
    distribution("warm_same_view", &mut warm);
    distribution("scroll_one_row", &mut sequential);
    distribution("random_view_jump", &mut jumps);
    let third = count / 3;
    for row in [0, third - 1, third, 2 * third - 1, 2 * third, count - 1] {
        let data = model.row_data(row).unwrap();
        assert_eq!(data.number.as_str(), (row + 1).to_string().as_str());
        assert_eq!(data.section.as_str(), if row < third { "1" } else if row < 2 * third { "3" } else { "4" });
        let vertex = table.vertex_at(row).unwrap();
        assert_eq!(table.row_index(vertex), Some(row));
    }
    assert!(model.row_data(count).is_none());
    let cached = model.cache.borrow();
    assert_eq!(cached.len(), CACHE_ROWS);
    println!("[tracklist-bench] cache_slots={} populated_rows={} endpoint_checks=ok", cached.len(), cached.iter().filter(|x| x.is_some()).count());
    drop(cached);
    memory("after_scroll");

    let (mut all, mut repeat, mut restore, mut one, mut clear, mut range) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let click = |row| TrackListAction::Click { row, ctrl: false, shift: false };
    for trial in 0..SELECT_SAMPLES {
        let mut selection = Selection::default();
        // A point from a different track must survive a local selection.
        selection.points.insert((99, 0, 0));
        let mut view = TrackListSelection::from_selection(table, &selection);
        let start = Instant::now();
        view.apply(table, &mut selection, TrackListAction::SelectAll).unwrap();
        all.push(ms(start));
        assert_eq!(view.len(), count);
        assert_eq!(view.selected_links(), count - 3);
        assert_eq!(view.selected_joins(), 1);
        assert_eq!(selection.points.len(), count + 1);
        if trial == 0 { memory("select_all_first"); }
        let start = Instant::now();
        view.apply(table, &mut selection, TrackListAction::SelectAll).unwrap();
        repeat.push(ms(start));
        let controls = tracklist_edit_availability(table, &source, &view);
        assert!(controls.delete_points && controls.join_links);
        let start = Instant::now();
        let rebuilt = TrackListSelection::from_selection(table, &selection);
        restore.push(ms(start));
        assert_eq!(rebuilt.len(), count);
        assert_eq!(rebuilt.anchor(), Some(0));
        drop(rebuilt);
        let start = Instant::now();
        view.apply(table, &mut selection, click(count / 2)).unwrap();
        one.push(ms(start));
        assert_eq!(view.len(), 1);
        assert_eq!(selection.points.len(), 2);
        assert!(selection.points.contains(&(99, 0, 0)));
        if trial == 0 { memory("one_after_all_first"); }
        // Shift from the first to last row, including empty sections.
        view.apply(table, &mut selection, click(0)).unwrap();
        let start = Instant::now();
        view.apply(table, &mut selection, TrackListAction::Click { row: count-1, ctrl: false, shift: true }).unwrap();
        range.push(ms(start));
        assert_eq!(view.len(), count);
        let start = Instant::now();
        view.apply(table, &mut selection, TrackListAction::ClearAll).unwrap();
        clear.push(ms(start));
        assert!(view.is_empty() && selection.points.is_empty());
    }
    distribution("select_all", &mut all);
    distribution("select_all_already_selected", &mut repeat);
    distribution("reopen_selected_projection", &mut restore);
    distribution("one_click_after_select_all", &mut one);
    distribution("shift_range_all", &mut range);
    distribution("clear_all", &mut clear);
    memory("after_selection_trials");

    // Core structural edit preparation includes COW geometry and stats,
    // but deliberately excludes controller, history, redraw and autosave.
    let mut edit = Vec::new();
    let mut selection = Selection::default();
    let mut view = TrackListSelection::from_selection(table, &selection);
    view.apply(table, &mut selection, click(count / 2)).unwrap();
    for _ in 0..3 {
        let start = Instant::now();
        let prepared = prepare_tracklist_edit(table, &source, &selection, TrackListEditCommand::Delete { leave_gap: false }).unwrap();
        edit.push(ms(start));
        assert_eq!(prepared.affected, 1);
        assert_eq!(prepared.track.cached_points, count - 1);
        assert_eq!(source.segments.identity(), identity);
    }
    distribution("prepare_delete_one", &mut edit);
    memory("after_edit_trials");

    // One exhaustive grid pass (N x 4 exact ellipsoid distances), timed
    // separately so it does not contaminate the scroll/selection timings.
    view.apply(table, &mut selection, TrackListAction::ClearAll).unwrap();
    let start = Instant::now();
    view.select_outside_grid(table, &mut selection, Some(&grid), 0.0);
    let grid_ms = ms(start);
    println!("[tracklist-bench] outside_grid samples=1 nodes={} selected={} elapsed_ms={grid_ms:.6}", grid.nodes.len(), view.len());
    assert_eq!(selection.points.len(), view.len());
    assert_eq!(source.segments.identity(), identity);
    assert_eq!(source.cached_points, count);
    memory("after_grid");
    drop(view);
    drop(selection);
    drop(model);
    memory("after_table_drop");
    println!("[tracklist-bench] invariants=ok");
    vertex_benchmark(&source);
    // Fixture serialization is deliberately after all timings/checkpoints.
    if let Some(dir) = fixture { write_fixture(dir, source, &grid)?; }
    Ok(())
}

// Optional observations in the real desktop window. The measurements do
// not request redraws, change the scroll path or create a separate event loop.
pub(super) fn trace_enabled() -> bool {
    matches!(std::env::var("FOXY_TRACKLIST_PERF").as_deref(), Ok("1"))
}

pub(crate) struct GuiSpan {
    label: &'static str,
    action: i32,
    points: usize,
    start: Instant,
}
impl GuiSpan {
    pub(crate) fn new(label: &'static str, action: i32, points: usize) -> Option<Self> {
        trace_enabled().then(|| Self { label, action, points, start: Instant::now() })
    }
}
impl Drop for GuiSpan {
    fn drop(&mut self) {
        println!("[tracklist-perf] event={} action={} points={} handler_ms={:.6}",
            self.label, self.action, self.points, ms(self.start));
    }
}

// Read/format counts are only collected with the explicit trace switch.
#[derive(Default)]
pub(super) struct RowTrace {
    pub(super) requests: std::cell::Cell<u64>,
    pub(super) misses: std::cell::Cell<u64>,
}

struct RenderTrace {
    opened: Instant,
    before: Option<Instant>,
    frames: u64,
    max_ms: f64,
    points: usize,
}
impl RenderTrace {
    fn event(&mut self, state: slint::RenderingState) {
        match state {
            slint::RenderingState::BeforeRendering => self.before = Some(Instant::now()),
            slint::RenderingState::AfterRendering => {
                let Some(before) = self.before.take() else { return; };
                self.frames += 1;
                self.max_ms = self.max_ms.max(ms(before));
                if self.frames == 1 {
                    println!("[tracklist-perf] event=first_render_callback initial_points={} elapsed_ms={:.6}", self.points, ms(self.opened));
                }
            }
            slint::RenderingState::RenderingTeardown => self.before = None,
            _ => {}
        }
    }
}
impl Drop for RenderTrace {
    fn drop(&mut self) {
        // Completed render callbacks, not display presentation or FPS.
        println!("[tracklist-perf] event=render_summary initial_points={} callbacks={} max_render_ms={:.6}", self.points, self.frames, self.max_ms);
    }
}
pub(super) fn attach_render_trace(window: &super::TrackListWindow, opened: Instant, points: usize) {
    use slint::ComponentHandle;
    let trace = std::cell::RefCell::new(RenderTrace { opened, before: None, frames: 0, max_ms: 0.0, points });
    if let Err(error) = window.window().set_rendering_notifier(move |state, _api| trace.borrow_mut().event(state)) {
        eprintln!("[tracklist-perf] render_notifier=unavailable error={error:?}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_benchmark_exercises_production_model_and_commands() {
        run(31, None).unwrap();
    }

    #[test]
    fn synthetic_fixture_roundtrip_and_refuses_existing_directory() {
        let source = fixture_track(31);
        let grid = fixture_grid();
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("fixture");
        write_fixture(&dir, source.clone(), &grid).unwrap();
        assert!(write_fixture(&dir, fixture_track(32), &grid).is_err());
        let loaded = foxy_core::session::load_session_from(&dir.join("tracklist.foxy")).unwrap();
        assert_eq!(loaded.tracks.len(), 1);
        assert_eq!(loaded.tracks[0].segments.iter().map(|s| s.points.len()).collect::<Vec<_>>(), vec![10, 0, 10, 11]);
        assert_eq!(serde_json::to_vec(&source.segments).unwrap(), serde_json::to_vec(&loaded.tracks[0].segments).unwrap());
        let (mut loaded_grid, mut lines, mut wiki) = (None, vec![], vec![]);
        loaded.kit_overlays.unwrap().install(&mut loaded_grid, &mut lines, &mut wiki);
        assert_eq!(loaded_grid.unwrap().nodes, grid.nodes);
        assert!(loaded.last_session_file.is_none());
    }
}
