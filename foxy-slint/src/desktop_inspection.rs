//! Read-only first-pass diagnostics. The recovery detector runs on an
//! immutable source snapshot; no worker can edit a session or publish UI.
use crate::DesktopWindow;
use foxy_core::domain::{Track, quality::{ReviewReason, Verdict}, recovery::{self, Diagnosis, MovementMode, Report}};
use std::{fmt::Write as _, sync::{Arc, mpsc::{self, Receiver, TryRecvError}}};

const PAGE_SIZE: usize = 16;

fn text(english: bool, en: &'static str, ru: &'static str) -> &'static str {
    if english { en } else { ru }
}

fn mode_at(index: i32) -> Option<MovementMode> {
    match index {
        0 => Some(MovementMode::Unknown), 1 => Some(MovementMode::Foot),
        2 => Some(MovementMode::Vehicle), _ => None,
    }
}
fn mode_index(mode: MovementMode) -> i32 {
    match mode { MovementMode::Unknown => 0, MovementMode::Foot => 1, MovementMode::Vehicle => 2 }
}

fn distance(m: f64, en: bool) -> String {
    if !m.is_finite() { return "—".into(); }
    if m < 1_000.0 { format!("{m:.0} {}", text(en, "m", "м")) }
    else { format!("{:.2} {}", m / 1_000.0, text(en, "km", "км")) }
}
fn diagnosis(value: Diagnosis, en: bool) -> &'static str {
    match value {
        Diagnosis::Chronology => text(en, "Chronology disrupted", "Нарушена хронология"),
        Diagnosis::DuplicateFixes => text(en, "Duplicate fixes", "Дублирующиеся точки"),
        Diagnosis::InterleavedSequences => text(en, "Interleaved sequences", "Перемешанные последовательности"),
        Diagnosis::SuspectCoordinates => text(en, "Suspect coordinates", "Подозрительные координаты"),
        Diagnosis::InsufficientData => text(en, "Insufficient data", "Недостаточно данных"),
        Diagnosis::NoObviousAnomalies => text(en, "No obvious anomalies detected", "Явных аномалий не обнаружено"),
    }
}
fn reason(value: ReviewReason, en: bool) -> &'static str {
    match value {
        ReviewReason::SegmentEdge => text(en, "Segment edge", "Граница сегмента"),
        ReviewReason::TrackTail => text(en, "Track tail", "Конец трека"),
        ReviewReason::QualitySupportedHook => text(en, "Hook with quality evidence", "Крюк с признаками плохого качества"),
        ReviewReason::LateralExcursion => text(en, "Lateral excursion", "Боковое отклонение"),
        ReviewReason::FastDegradedExcursion => text(en, "Fast degraded excursion", "Скоростное отклонение с потерей качества"),
        ReviewReason::IntermittentDegradedExcursion => text(en, "Intermittent degraded excursion", "Прерывистое отклонение с потерей качества"),
    }
}

fn summary(report: &Report, en: bool) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{}", diagnosis(report.diagnosis, en));
    for (label, n) in [
        (text(en,"Points","Точек"), report.points),
        (text(en,"Time reversals","Нарушений порядка времени"), report.reversals),
        (text(en,"Missing timestamps","Без времени"), report.missing_times),
        (text(en,"Repeated timestamps","Повторений времени"), report.repeated_times),
        (text(en,"HDOP samples","Измерений HDOP"), report.quality.hdop_samples),
        (text(en,"GPS speed samples","Измерений GPS-скорости"), report.quality.speed_samples),
        (text(en,"Poor-quality samples","Признаков низкого качества"), report.quality.poor_quality_samples),
        (text(en,"Suggested ranges","Предложенных диапазонов"), report.ranges.len()),
        (text(en,"Quality episodes","Эпизодов качества"), report.quality.episodes.len()),
        (text(en,"Severe jumps","Сильных скачков"), report.severe_jumps.len()),
    ] { let _ = writeln!(out, "{label}: {n}"); }
    let _ = writeln!(out, "{}: {}", text(en,"Original distance","Исходная длина"), distance(report.original_distance_m,en));
    let _ = writeln!(out, "{}: {}", text(en,"Maximum step","Максимальный скачок"), distance(report.original_max_step_m,en));
    if report.can_reorder {
        let _ = writeln!(out, "\n{}", text(en,"Recovery proposal (not applied)","Предложение восстановления (не применено)"));
        let _ = writeln!(out, "{}: {}", text(en,"Proposed distance","Предлагаемая длина"),distance(report.reordered_distance_m,en));
        let _ = writeln!(out, "{}: {}", text(en,"Proposed maximum step","Предлагаемый максимальный скачок"),distance(report.reordered_max_step_m,en));
        let _ = writeln!(out, "{}: {}", text(en,"Duplicate fixes proposed for removal","Предложено исключить дубликатов"),report.duplicates_removed);
    }
    if report.chronology_unresolved {
        let _ = writeln!(out, "{}", text(en,"Chronology not fully resolved.","Хронология не восстановлена полностью."));
    }
    if report.extensive_damage {
        let _ = writeln!(out, "{}", text(en,"Warning: extensive damage; bulk cuts may be unsafe.","Внимание: обширные повреждения; массовое исключение может быть небезопасно."));
    }
    out
}

fn finding_count(report: &Report) -> usize {
    report.ranges.len().saturating_add(report.quality.episodes.len()).saturating_add(report.severe_jumps.len())
}
fn page_count(report: &Report) -> usize { finding_count(report).div_ceil(PAGE_SIZE).max(1) }

/// Only format one page. Never allocate one GUI string/widget per finding.
/// Source indices are one-based only in the presentation; no mapping to
/// recovered or preview geometry is attempted in this read-only pass.
fn findings(report: &Report, page: usize, en: bool) -> String {
    let mut out = String::new();
    let first = page.saturating_mul(PAGE_SIZE);
    let count = finding_count(report);
    if count == 0 { return text(en,"No findings to list.","Нет замечаний для просмотра.").into(); }
    let _ = writeln!(out, "{}\n", text(en, "Findings use original source indices. Entries may overlap; these are not unique-point counts.", "Замечания в исходной нумерации. Записи могут пересекаться; это не количество уникальных точек."));
    for index in first..first.saturating_add(PAGE_SIZE).min(count) {
        if let Some(r) = report.ranges.get(index) {
            let _ = writeln!(out,"{}. {} · {} {} · {} {}–{} ({})", index+1,
                text(en,"Suggested range","Предложенный диапазон"), text(en,"segment","сегмент"),r.segment+1,
                text(en,"points","точки"),r.start+1,r.end+1,r.count());
            let _ = writeln!(out,"{}: {} / {} / {}\n",text(en,"Entry / exit / bridge","Вход / выход / перемычка"),distance(r.entry_m,en),distance(r.exit_m,en),distance(r.bridge_m,en));
        } else if let Some(ep) = report.quality.episodes.get(index - report.ranges.len()) {
            let label = match ep.verdict { Verdict::Suggest => text(en,"Quality suggestion","Предложение по качеству"), Verdict::Review => text(en,"Review only","Только проверка") };
            let _ = writeln!(out,"{}. {label} · {} {} · {} {}–{} ({})",index+1,text(en,"segment","сегмент"),ep.segment+1,text(en,"points","точки"),ep.start+1,ep.end+1,ep.count());
            if let Some(r) = ep.reason { let _ = writeln!(out,"{}",reason(r,en)); }
            let _ = writeln!(out,"{}: {} · {}: {}",text(en,"Bad fixes","Низкое качество"),ep.bad_fixes,text(en,"Suspect steps","Подозрительные шаги"),ep.suspect_steps);
            let _ = writeln!(out,"{}: {} / {}\n",text(en,"Internal / bridge","Внутри / перемычка"),distance(ep.internal_m,en),distance(ep.bridge_m,en));
        } else if let Some(j) = report.severe_jumps.get(index - report.ranges.len() - report.quality.episodes.len()) {
            let _ = writeln!(out,"{}. {} · {} {} · {} {}–{}",index+1,text(en,"Severe jump (both endpoints)","Сильный скачок (оба конца)"),text(en,"segment","сегмент"),j.segment+1,text(en,"points","точки"),j.to_index,j.to_index+1);
            let speed = if j.speed_m_s.is_finite() { format!("{:.1} {}",j.speed_m_s * 3.6,text(en,"km/h","км/ч")) } else { "—".into() };
            let _ = writeln!(out,"{} · {speed}\n",distance(j.distance_m,en));
        }
    }
    out
}

struct Active {
    generation: u64,
    source: Arc<Track>,
    mode: MovementMode,
    report: Option<Report>,
    failed: bool,
    page: usize,
}
struct Job { generation: u64, receiver: Receiver<Report> }

#[derive(Default)]
pub(crate) struct InspectionDisplay {
    generation: u64,
    active: Option<Active>,
    job: Option<Job>,
    published_english: Option<bool>,
}

impl InspectionDisplay {
    fn request(&mut self, source: Arc<Track>, mode: MovementMode) {
        self.generation = self.generation.wrapping_add(1);
        self.active = Some(Active { generation:self.generation, source, mode, report:None, failed:false, page:0 });
    }

    /// Invalidate even same-ID replacements. A worker retains the immutable
    /// Arc, so pointer identity cannot be recycled during a pending job.
    fn retire_stale(&mut self, tracks: &[Arc<Track>]) -> bool {
        if self.active.as_ref().is_some_and(|active| !tracks.iter().any(|t| Arc::ptr_eq(t,&active.source))) {
            self.active = None;
            return true;
        }
        false
    }

    fn accept_result(&mut self, generation: u64, result: Result<Report, ()>) -> bool {
        let Some(active) = self.active.as_mut().filter(|a| a.generation == generation) else { return false; };
        match result { Ok(report) => active.report = Some(report), Err(()) => active.failed = true }
        true
    }

    /// At most one analysis is running, even if the user switches modes or
    /// targets rapidly. New requests replace the pending one. Closing cannot
    /// interrupt an existing core analysis, but its result cannot be applied.
    fn start_pending(&mut self) {
        if self.job.is_some() { return; }
        let Some(active) = self.active.as_mut().filter(|a| a.report.is_none() && !a.failed) else { return; };
        let (sender, receiver) = mpsc::channel();
        let (source, mode) = (active.source.clone(), active.mode);
        match std::thread::Builder::new().name("track-inspection".into()).spawn(move || {
            let report = recovery::analyze_with_mode(&source,mode);
            let _ = sender.send(report);
        }) {
            Ok(_) => self.job = Some(Job { generation:active.generation, receiver }),
            Err(error) => { eprintln!("[track-inspection] worker: {error}"); active.failed = true; }
        }
    }

    pub fn open(&mut self, ui: &DesktopWindow, source: Arc<Track>) {
        // Expert Iced inspection defaults to Vehicle, not auto classification.
        self.request(source,MovementMode::Vehicle);
        self.start_pending();
        ui.set_sidebar_visible(true);
        self.publish(ui);
    }
    pub fn close(&mut self, ui: &DesktopWindow) { self.active = None; self.publish(ui); }
    pub fn change_mode(&mut self, ui: &DesktopWindow, tracks: &[Arc<Track>], index: i32) {
        if self.retire_stale(tracks) { self.publish(ui); return; }
        let Some(mode) = mode_at(index) else { return; };
        let Some(active) = self.active.as_ref() else { return; };
        if active.mode == mode && !active.failed { return; }
        self.request(active.source.clone(),mode);
        self.start_pending();
        self.publish(ui);
    }
    pub fn step(&mut self, ui: &DesktopWindow, tracks: &[Arc<Track>], delta: i32) {
        if self.retire_stale(tracks) { self.publish(ui); return; }
        let Some(active) = self.active.as_mut() else { return; };
        let Some(report) = active.report.as_ref() else { return; };
        let next = match delta { -1 => active.page.saturating_sub(1), 1 => (active.page+1).min(page_count(report)-1), _ => return };
        if next == active.page { return; }
        active.page = next;
        self.publish(ui);
    }
    pub fn poll(&mut self, ui: &DesktopWindow, tracks: &[Arc<Track>]) {
        let mut changed = self.retire_stale(tracks);
        let result = self.job.as_ref().and_then(|job| match job.receiver.try_recv() {
            Ok(report) => Some((job.generation,Ok(report))),
            Err(TryRecvError::Disconnected) => Some((job.generation,Err(()))),
            Err(TryRecvError::Empty) => None,
        });
        if let Some((generation,result)) = result {
            self.job = None;
            self.accept_result(generation,result);
            self.start_pending();
            changed = true;
        }
        if changed || (self.active.is_some() && self.published_english != Some(ui.get_english())) { self.publish(ui); }
    }
    fn publish(&mut self, ui: &DesktopWindow) {
        let en = ui.get_english();
        self.published_english = Some(en);
        if let Some(active) = &self.active {
            ui.set_inspection_title(active.source.name.as_str().into());
            ui.set_inspection_mode(mode_index(active.mode));
            let (body, page, previous, next) = if let Some(report) = &active.report {
                (format!("{}\n{}",summary(report,en),findings(report,active.page,en)),
                    format!("{} / {}",active.page+1,page_count(report)),active.page>0,active.page+1<page_count(report))
            } else {
                let message = if active.failed { text(en,"Analysis failed. Reopen inspection or choose a profile.","Анализ не удался. Откройте инспекцию заново или выберите профиль.") }
                    else if self.job.as_ref().is_some_and(|j| j.generation != active.generation) { text(en,"Waiting for previous analysis…","Ожидание завершения предыдущего анализа…") }
                    else { text(en,"Analyzing source points…","Анализ исходных точек…") };
                (message.into(),String::new(),false,false)
            };
            ui.set_inspection_text(body.into());
            ui.set_inspection_page_label(page.into());
            ui.set_inspection_previous(previous);
            ui.set_inspection_next(next);
            ui.set_inspection_active(true);
        } else {
            ui.set_inspection_active(false);
            ui.set_inspection_text("".into());
            ui.set_inspection_title("".into());
            ui.set_inspection_page_label("".into());
            ui.set_inspection_previous(false);
            ui.set_inspection_next(false);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use foxy_core::domain::{FileSource, TrackPoint, TrackSegment};

    fn track() -> Arc<Track> {
        Arc::new(Track { id:42,name:"Test".into(),color:[0;3],visible:true,source:FileSource::New,
            segments:vec![TrackSegment { points:(0..3).map(|i| TrackPoint { lon:82.0+i as f64*0.00001,
                lat:55.0,ele:None,time:Some(i as f64),hdop:Some(1.0),speed_m_s:Some(1.0) }).collect() }].into(),
            props:Default::default(),area:None,needs_simplification:false,cached_points:3,cached_distance_m:0.0 })
    }

    #[test]
    fn stale_results_cannot_replace_newer_modes_or_same_id_sources() {
        let source = track();
        let report = recovery::analyze_with_mode(&source,MovementMode::Vehicle);
        let mut display = InspectionDisplay::default();
        display.request(source.clone(),MovementMode::Vehicle);
        let old = display.generation;
        display.request(source.clone(),MovementMode::Foot);
        assert!(!display.accept_result(old,Ok(report.clone())));
        assert!(display.active.as_ref().unwrap().report.is_none());
        assert!(display.accept_result(display.generation,Ok(report)));
        assert!(!display.retire_stale(&[source.clone()]));
        let mut changed = source.clone();
        Arc::make_mut(&mut changed).name.push_str(" edited");
        assert!(display.retire_stale(&[changed]));
        assert!(!display.accept_result(display.generation,Err(())));
        assert!(display.active.is_none());
    }

    #[test]
    fn findings_keep_suggestions_review_episodes_and_jumps_separate() {
        let source = track();
        let mut report = recovery::analyze_with_mode(&source,MovementMode::Vehicle);
        report.ranges = vec![recovery::SuspectRange { segment:0,start:1,end:1,entry_m:20.0,exit_m:30.0,bridge_m:5.0 }];
        report.quality.episodes = vec![foxy_core::domain::quality::Episode { segment:0,start:0,end:0,
            verdict:Verdict::Review,reason:Some(ReviewReason::SegmentEdge),bad_fixes:1,suspect_steps:0,internal_m:0.0,bridge_m:f64::NAN }];
        report.severe_jumps = vec![recovery::SevereJump { segment:0,to_index:2,distance_m:40.0,speed_m_s:20.0 }];
        let page = findings(&report,0,true);
        assert_eq!(finding_count(&report),3);
        assert!(page.contains("1. Suggested range · segment 1 · points 2–2 (1)"));
        assert!(page.contains("2. Review only · segment 1 · points 1–1 (1)"));
        assert!(page.contains("Segment edge"));
        assert!(page.contains("Internal / bridge: 0 m / —"));
        assert!(page.contains("3. Severe jump (both endpoints) · segment 1 · points 2–3"));
    }

    #[test]
    fn localized_paged_findings_keep_source_numbers_and_no_implicit_edits() {
        let source = track();
        let mut report = recovery::analyze_with_mode(&source,MovementMode::Vehicle);
        report.ranges.clear(); report.quality.episodes.clear(); report.severe_jumps.clear();
        for _ in 0..PAGE_SIZE+1 {
            report.severe_jumps.push(recovery::SevereJump { segment:0,to_index:1,distance_m:40.0,speed_m_s:20.0 });
        }
        assert_eq!(page_count(&report),2);
        let page = findings(&report,1,true);
        assert!(page.contains("17. Severe jump"));
        assert!(page.contains("segment 1 · points 1–2"));
        assert!(page.contains("40 m · 72.0 km/h"));
        assert!(!page.contains("16. Severe"));
        assert!(findings(&report,0,false).contains("сегмент 1 · точки 1–2"));
        assert!(summary(&report,true).contains("Points: 3"));
        assert_eq!(source.segments[0].points.len(),3);
        assert_eq!(mode_at(99),None);
        for i in 0..3 { assert_eq!(mode_index(mode_at(i).unwrap()),i); }
    }
}
