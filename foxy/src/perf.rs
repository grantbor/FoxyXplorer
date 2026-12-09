//! Opt-in, in-process diagnostics. These are CPU-side timings, not GPU frame
//! timings. Nothing is written to the session, configuration, or disk.
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};
use iced::widget::{button, column, container, row, scrollable, text};
use iced::{Element, Length};
use crate::{App, Message, t};

pub(crate) fn requested(args: &[String]) -> bool {
    args.iter().skip(1).any(|arg| arg == "--perf")
}

#[derive(Clone, Copy, Default)]
struct Stats {
    count: u64,
    total_ms: f64,
    max_ms: f64,
    peak_ms: f64,
}

#[derive(Default)]
pub(crate) struct Timer(Cell<Stats>);

impl Timer {
    pub(crate) fn record(&self, elapsed: Duration) {
        let ms = elapsed.as_secs_f64() * 1000.0;
        let mut s = self.0.get();
        s.count += 1;
        s.total_ms += ms;
        s.max_ms = s.max_ms.max(ms);
        s.peak_ms = s.peak_ms.max(ms);
        self.0.set(s);
    }

    fn take(&self) -> Stats {
        let s = self.0.get();
        self.0.set(Stats { peak_ms: s.peak_ms, ..Stats::default() });
        s
    }

    fn reset(&self) { self.0.set(Stats::default()); }

    fn report(&self, label: &str) -> String {
        let s = self.take();
        if s.count == 0 {
            return format!("{label}: 0 / — / — / {:.2}", s.peak_ms);
        }
        format!("{label}: {} / {:.2} / {:.2} / {:.2}",
            s.count, s.total_ms / s.count as f64, s.max_ms, s.peak_ms)
    }
}

// Completion outcomes are counted since reset, not just for the last sample.
// A superseded result (including a cancelled worker) is never an error of the
// current map. Count each phase separately; a CPU frame is not yet displayed.
#[derive(Clone, Copy)]
pub(crate) enum GarminJob { Open, Render, Upload }
#[derive(Clone, Copy)]
pub(crate) enum GarminOutcome { Ready, Empty, Error, Discarded }

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct JobCounts { ready:u64, empty:u64, errors:u64, discarded:u64 }
impl JobCounts {
    fn record(&mut self,outcome:GarminOutcome) {
        let count=match outcome {
            GarminOutcome::Ready=>&mut self.ready,
            GarminOutcome::Empty=>&mut self.empty,
            GarminOutcome::Error=>&mut self.errors,
            GarminOutcome::Discarded=>&mut self.discarded,
        };
        *count=count.saturating_add(1);
    }
    fn report(self,label:&str)->String {
        format!("{label}: {} / {} / {} / {}",self.ready,self.empty,self.errors,self.discarded)
    }
}
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct GarminJobs {
    open:JobCounts, render:JobCounts, upload:JobCounts,
    unbuffered_retries:u64, tile_fallbacks:u64,
}
impl GarminJobs {
    fn record(&mut self,job:GarminJob,outcome:GarminOutcome) {
        let counts=match job {
            GarminJob::Open=>&mut self.open,
            GarminJob::Render=>&mut self.render,
            GarminJob::Upload=>&mut self.upload,
        };
        counts.record(outcome);
    }
    fn record_fallbacks(&mut self,unbuffered:bool,tiles:bool) {
        if unbuffered { self.unbuffered_retries=self.unbuffered_retries.saturating_add(1); }
        if tiles { self.tile_fallbacks=self.tile_fallbacks.saturating_add(1); }
    }
}

pub(crate) struct Perf {
    pub(crate) update: Timer,
    pub(crate) view: Timer,
    pub(crate) map_build: Timer,
    pub(crate) track_draw: Timer,
    pub(crate) track_lines: Timer,
    pub(crate) session_save: Timer,
    pub(crate) session_read: Timer,
    pub(crate) import_read: Timer,
    pub(crate) import_apply: Timer,
    garmin_collect: Timer,
    garmin_svg: Timer,
    garmin_fonts: Timer,
    garmin_parse: Timer,
    garmin_geometry: Timer,
    garmin_raster: Timer,
    garmin_total: Timer,
    garmin_jobs: Cell<GarminJobs>,
    pub(crate) line_points: Cell<Option<usize>>,
    pub(crate) line_points_before_lod: Cell<Option<usize>>,
    projection_points: Cell<usize>,
    pub(crate) ozf_misses: Cell<usize>,
    pub(crate) ozf_evictions: Cell<usize>,
    pub(crate) map_calls: Cell<u64>,
    last_sample: Cell<Instant>,
    report: RefCell<String>,
}

impl Default for Perf {
    fn default() -> Self {
        Self {
            update: Timer::default(), view: Timer::default(), map_build: Timer::default(),
            track_draw: Timer::default(), track_lines: Timer::default(), session_save: Timer::default(), session_read: Timer::default(),
            import_read: Timer::default(), import_apply: Timer::default(),
            garmin_collect: Timer::default(), garmin_svg: Timer::default(), garmin_fonts: Timer::default(),
            garmin_parse: Timer::default(), garmin_geometry: Timer::default(), garmin_raster: Timer::default(), garmin_total: Timer::default(),
            garmin_jobs: Cell::new(GarminJobs::default()),
            line_points: Cell::new(None), line_points_before_lod: Cell::new(None), projection_points: Cell::new(0), ozf_misses: Cell::new(0), ozf_evictions: Cell::new(0), map_calls: Cell::new(0),
            last_sample: Cell::new(Instant::now()), report: RefCell::new(String::new()),
        }
    }
}

fn mib(bytes: u64) -> f64 { bytes as f64 / (1024.0 * 1024.0) }

// Linux exposes the current resident set without an extra dependency. Do not
// present a different kind of memory statistic as RSS on other platforms.
#[cfg(target_os = "linux")]
fn rss_bytes() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    parse_linux_rss(&status)
}

#[cfg(not(target_os = "linux"))]
fn rss_bytes() -> Option<u64> { None }

#[cfg(any(target_os = "linux", test))]
fn parse_linux_rss(status: &str) -> Option<u64> {
    let value = status.lines().find_map(|line| line.strip_prefix("VmRSS:"))?;
    let mut fields = value.split_whitespace();
    let kib = fields.next()?.parse::<u64>().ok()?;
    if fields.next()? != "kB" { return None; }
    kib.checked_mul(1024)
}

impl Perf {
    pub(crate) fn record_projection(&self, vertices: usize) {
        self.projection_points.set(self.projection_points.get().saturating_add(vertices));
    }

    pub(crate) fn record_garmin(&self, t: crate::garmin_map::Timings) {
        self.garmin_collect.record(t.collect);
        self.garmin_svg.record(t.svg);
        self.garmin_fonts.record(t.fonts);
        self.garmin_parse.record(t.parse);
        self.garmin_geometry.record(t.geometry);
        self.garmin_raster.record(t.raster);
        self.garmin_total.record(t.total);
    }

    pub(crate) fn record_garmin_job(&self,job:GarminJob,outcome:GarminOutcome) {
        let mut jobs=self.garmin_jobs.get();
        jobs.record(job,outcome);
        self.garmin_jobs.set(jobs);
    }

    pub(crate) fn record_garmin_frame(&self,frame:&crate::garmin_map::Rendered) {
        self.record_garmin(frame.timings);
        let mut jobs=self.garmin_jobs.get();
        jobs.record_fallbacks(frame.unbuffered_retry,frame.tile_fallback);
        self.garmin_jobs.set(jobs);
    }

    pub(crate) fn reset(&self) {
        self.garmin_jobs.set(GarminJobs::default());
        for timer in [&self.update, &self.view, &self.map_build, &self.track_draw,
            &self.track_lines, &self.session_save, &self.session_read, &self.import_read, &self.import_apply, &self.garmin_collect, &self.garmin_svg,
            &self.garmin_fonts, &self.garmin_parse, &self.garmin_geometry, &self.garmin_raster, &self.garmin_total] { timer.reset(); }
        self.line_points.set(None);
        self.line_points_before_lod.set(None);
        self.projection_points.set(0);
        self.ozf_misses.set(0);
        self.ozf_evictions.set(0);
        self.map_calls.set(0);
        self.last_sample.set(Instant::now());
        self.report.borrow_mut().clear();
    }

    pub(crate) fn sample(&self, app: &App) {
        let elapsed = self.last_sample.replace(Instant::now()).elapsed().as_secs_f64();
        let calls = self.map_calls.replace(0);
        let rate = if elapsed > 0.0 { calls as f64 / elapsed } else { 0.0 };
        let points: usize = app.tracks.iter().flat_map(|t| &t.segments).map(|s| s.points.len()).sum();
        let (ozf_entries, ozf_tiles) = {
            let cache = app.tile_handles.borrow();
            cache.stats()
        };
        let ozf_bytes = ozf_tiles as u64 * ozf::TILE as u64 * ozf::TILE as u64 * 4;
        let (online_entries, online_bytes) = app.osm_cache.memory_stats();
        let (undo_ram, undo_disk) = crate::undo::memory_stats(app);
        let rss = rss_bytes().map(|bytes| format!("{:.1} MiB", mib(bytes)))
            .unwrap_or_else(|| "—".into());
        let bounds = app.last_bounds.get();
        let line_points = self.line_points.get().map(|n| n.to_string()).unwrap_or_else(|| "—".into());
        let before_lod = self.line_points_before_lod.get().map(|n| n.to_string()).unwrap_or_else(|| "—".into());
        let (projected_tracks, projected_vertices, projected_bytes) = app.tracks_cache.projection_stats();
        let mut lines = vec![
            format!("FoxyXplorer {} | {:.1} s | {}: {:.1}/s | RSS: {rss}",
                env!("CARGO_PKG_VERSION"), elapsed, t!("perf_map_calls"), rate),
            format!("{}: {:.0} × {:.0} | {}: {:.2}", t!("perf_viewport"), bounds.width, bounds.height,
                t!("perf_scale"), app.scale),
            format!("{}: {} / {} / {} | {}: {} ({}: {})", t!("perf_objects"), app.tracks.len(),
                points, app.waypoints.len(), t!("perf_line_points"), line_points,
                t!("perf_before_lod"), before_lod),
            format!("{}: {projected_tracks} / {projected_vertices}, {:.2} MiB | {}: {}",
                t!("perf_projection_cache"), mib(projected_bytes as u64),
                t!("perf_projection_rebuilt"), self.projection_points.replace(0)),
            format!("OZF2: {ozf_tiles}/{ozf_entries}, {:.1}/{:.0} MiB, {}: {}, {}: {} | {}: {online_entries}, {:.1} MiB",
                mib(ozf_bytes), mib(crate::ozf_cache::MAX_BYTES as u64), t!("perf_misses"), self.ozf_misses.replace(0),
                t!("perf_ozf_evictions"), self.ozf_evictions.replace(0),
                t!("perf_online"), mib(online_bytes as u64)),
            format!("Undo/Redo: {}/{} | RAM: {:.1} MiB | {}: {:.1} MiB", app.undo_stack.len(),
                app.redo_stack.len(), mib(undo_ram as u64), t!("perf_disk"), mib(undo_disk)),
            t!("perf_timing_legend").into(),
            format!("{} | {}", self.update.report(t!("perf_update")), self.view.report(t!("perf_view"))),
            format!("{} | {}", self.map_build.report(t!("perf_map_build")), self.track_draw.report(t!("perf_track_draw"))),
            self.track_lines.report(t!("perf_track_lines")),
            format!("{} | {}", self.session_save.report(t!("perf_session_save")), self.session_read.report(t!("perf_session_read"))),
            format!("{} | {}", self.import_read.report(t!("perf_import_read")), self.import_apply.report(t!("perf_import_apply"))),
        ];
        // Drain counters even when another basemap is active, so interval statistics
        // are never carried over from an earlier interval.
        let timings = [
            format!("{} | {}", self.garmin_collect.report(t!("perf_img_collect")), self.garmin_svg.report(t!("perf_img_svg"))),
            format!("{} | {}", self.garmin_fonts.report(t!("perf_img_fonts")), self.garmin_parse.report(t!("perf_img_parse"))),
            self.garmin_geometry.report(t!("perf_img_geometry")),
            format!("{} | {}", self.garmin_raster.report(t!("perf_img_raster")), self.garmin_total.report(t!("perf_img_total"))),
        ];
        let jobs=self.garmin_jobs.get();
        if app.garmin.active || app.garmin.map.is_some() || app.garmin.is_opening()
            || app.garmin.busy || app.garmin.error.is_some() || jobs!=GarminJobs::default() {
            let state=if app.garmin.is_opening() {t!("perf_img_opening")}
                else if app.garmin.error.is_some() {t!("perf_img_error")}
                else if app.garmin.active {t!("perf_img_active")}
                else if app.garmin.map.is_some() {t!("perf_img_standby")}
                else {t!("perf_img_unloaded")};
            lines.push(format!("IMG: {state} | {}", if app.garmin.busy { t!("perf_img_busy") } else { t!("perf_img_idle") }));
            lines.push(t!("perf_img_jobs_legend").into());
            lines.push(format!("{} | {} | {}",jobs.open.report(t!("perf_img_open")),
                jobs.render.report(t!("perf_img_render")),jobs.upload.report(t!("perf_img_upload"))));
            lines.push(format!("IMG: {}: {} / {}",t!("perf_img_retries"),jobs.unbuffered_retries,jobs.tile_fallbacks));
            if let Some(frame) = &app.garmin.frame {
                let (w,h) = frame.pixel_size;
                let mode=if frame.tile_cache.is_some() {t!("perf_img_mode_tiles")}
                    else if frame.tile_fallback {t!("perf_img_mode_fallback")}
                    else {t!("perf_img_mode_direct")};
                lines.push(format!("IMG: {}: {w} × {h} | {}: {:.2} | {:.2} ms | {mode}",
                    t!("perf_img_frame"),t!("perf_scale"),frame.scale(),frame.timings.total.as_secs_f64()*1000.0));
                lines.push(format!("IMG: {}: {} / {} / {} / {} | SVG: {:.2} MiB | RGBA: {:.2} MiB",
                    t!("perf_img_counts"),frame.subdivisions,frame.features,frame.vertices,frame.labels,
                    mib(frame.svg_bytes as u64),mib(u64::from(w)*u64::from(h)*4)));
                lines.push(format!("IMG: {}: {} / {} / {}",t!("perf_img_unsupported"),
                    frame.skipped,frame.fallback_features,frame.fallback_types));
                lines.push(format!("IMG: TRE LOD: {:?}, {}: {:?}",frame.lod_levels,t!("perf_img_roads"),frame.road_lod_levels));
                let stats=frame.text_cache;
                lines.push(format!("IMG: {}: {} / {} / {} / {:.2} MiB",t!("perf_img_text_cache"),
                    stats.hits,stats.misses,stats.entries,mib(stats.bytes as u64)));
                if let Some(stats)=frame.tile_cache {
                    lines.push(format!("IMG: {}: {} / {} / {} / {:.2} MiB",t!("perf_img_tile_cache"),
                        stats.hits,stats.misses,stats.entries,mib(stats.bytes as u64)));
                }
            }
            let (count,bytes)=app.garmin.cache_usage();
            lines.push(format!("IMG: {}: {count} / {:.2} MiB",t!("perf_img_cache"),mib(bytes)));
            lines.extend(timings);
        }
        if let Some(index_report) = app.garmin.search.report() { lines.push(index_report); }
        *self.report.borrow_mut() = lines.join("\n");
    }

    pub(crate) fn report(&self) -> String { self.report.borrow().clone() }

    pub(crate) fn panel(&self) -> Element<'_, Message> {
        let report = self.report();
        let has_report = !report.is_empty();
        let report = if has_report { report } else { t!("perf_waiting").to_owned() };
        container(column![
            row![
                text(t!("perf_title")).size(12).width(Length::Fill),
                button(text(t!("perf_copy")).size(11)).style(crate::ui::styles::button)
                    .padding([2, 6]).on_press_maybe(has_report.then_some(Message::PerfCopy)),
                button(text(t!("perf_reset")).size(11)).style(crate::ui::styles::button)
                    .padding([2, 6]).on_press(Message::PerfReset),
            ].spacing(4).align_y(iced::Alignment::Center),
            scrollable(text(report).size(11).width(Length::Fill))
                .height(Length::Fixed(162.0)).width(Length::Fill),
        ].spacing(2)).padding(4).width(Length::Fill)
            .style(|theme: &iced::Theme| iced::widget::container::Style {
                background: Some(theme.extended_palette().background.weak.color.into()),
                ..Default::default()
            }).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perf_flag_must_be_exact_and_not_the_executable() {
        assert!(requested(&["foxy".into(), "--perf".into()]));
        assert!(!requested(&["--perf".into(), "--perf=false".into(), "a--perf.gpx".into()]));
    }

    #[test]
    fn perf_timer_window_and_peak_reset_independently() {
        let timer = Timer::default();
        timer.record(Duration::from_millis(10));
        timer.record(Duration::from_millis(30));
        let s = timer.take();
        assert_eq!(s.count, 2);
        assert_eq!(s.total_ms, 40.0);
        assert_eq!(s.max_ms, 30.0);
        let idle = timer.take();
        assert_eq!(idle.count, 0);
        assert_eq!(idle.peak_ms, 30.0);
        timer.record(Duration::from_millis(5));
        assert_eq!(timer.take().peak_ms, 30.0);
        timer.reset();
        assert_eq!(timer.take().peak_ms, 0.0);
    }

    #[test]
    fn garmin_timings_are_recorded_and_reset_independently() {
        let perf = Perf::default();
        perf.record_garmin(crate::garmin_map::Timings {
            collect: Duration::from_millis(10), svg: Duration::from_millis(20),
            fonts: Duration::from_millis(30), parse: Duration::from_millis(40),
            geometry: Duration::from_millis(5), raster: Duration::from_millis(50), total: Duration::from_millis(155),
        });
        assert_eq!(perf.garmin_collect.take().total_ms, 10.0);
        assert_eq!(perf.garmin_svg.take().total_ms, 20.0);
        assert_eq!(perf.garmin_fonts.take().total_ms, 30.0);
        assert_eq!(perf.garmin_parse.take().total_ms, 40.0);
        assert_eq!(perf.garmin_geometry.take().total_ms, 5.0);
        assert_eq!(perf.garmin_raster.take().total_ms, 50.0);
        assert_eq!(perf.garmin_total.take().total_ms, 155.0);
        perf.reset();
        for timer in [&perf.garmin_collect, &perf.garmin_svg, &perf.garmin_fonts,
            &perf.garmin_parse, &perf.garmin_geometry, &perf.garmin_raster, &perf.garmin_total] {
            assert_eq!(timer.take().peak_ms, 0.0);
        }
    }

    #[test]
    fn garmin_job_outcomes_are_separate_and_reset() {
        use GarminJob::*;
        use GarminOutcome::*;
        let perf=Perf::default();
        perf.record_garmin_job(Open,Ready);
        perf.record_garmin_job(Open,Error);
        perf.record_garmin_job(Open,Discarded);
        perf.record_garmin_job(Render,Ready);
        perf.record_garmin_job(Render,Empty);
        perf.record_garmin_job(Render,Discarded);
        perf.record_garmin_job(Upload,Error);
        perf.record_garmin_job(Upload,Discarded);
        let jobs=perf.garmin_jobs.get();
        assert_eq!(jobs.open.report("open"),"open: 1 / 0 / 1 / 1");
        assert_eq!(jobs.render.report("render"),"render: 1 / 1 / 0 / 1");
        assert_eq!(jobs.upload.report("upload"),"upload: 0 / 0 / 1 / 1");
        perf.reset();
        assert!(perf.garmin_jobs.get()==GarminJobs::default());
    }

    #[test]
    fn garmin_fallbacks_are_independent() {
        let perf=Perf::default();
        let mut jobs=GarminJobs::default();
        jobs.record_fallbacks(true,false);
        jobs.record_fallbacks(false,true);
        jobs.record_fallbacks(true,true);
        jobs.record_fallbacks(false,false);
        assert_eq!(jobs.unbuffered_retries,2);
        assert_eq!(jobs.tile_fallbacks,2);
        assert!(jobs.render==JobCounts::default());
        perf.garmin_jobs.set(jobs);
        perf.reset();
        assert!(perf.garmin_jobs.get()==GarminJobs::default());
    }

    #[test]
    fn perf_rss_parser_does_not_confuse_virtual_and_resident_memory() {
        assert_eq!(parse_linux_rss("VmSize: 9999 kB\nVmRSS:\t123 kB\n"), Some(123 * 1024));
        assert_eq!(parse_linux_rss("VmSize: 123 kB\n"), None);
        assert_eq!(parse_linux_rss("VmRSS: 123 MB\n"), None);
    }
}
