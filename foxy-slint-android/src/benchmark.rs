//! A4: bounded, deterministic mobile replay. No network or redraw requests.
use crate::{map::{self, Camera, TileId, Viewport, REPLAY_STEPS}, geometry_tiles::{FrameStats,background::BackgroundStats},
    tile_cache::Stats};
use std::{collections::BTreeSet, time::Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Motion { Standard, Wide }
impl Motion {
    pub(crate) fn label(self) -> &'static str { match self { Self::Standard => "standard", Self::Wide => "wide-zoom" } }
    pub(crate) fn base(self, mut initial: Camera) -> Camera {
        // Standard desktop trajectory stays inside the single geometry band
        // and XYZ level 13. Wide zoom stays inside Android's 13..14 range.
        if self == Self::Standard { initial.zoom = 13.25; }
        initial
    }
    pub(crate) fn camera(self, base: Camera, v: Viewport, step: u32) -> Camera {
        match self {
            Self::Standard => map::replay_camera(base,v,step),
            Self::Wide => {
                let mut c = map::ReplayMotion::WideZoom.camera(base,v,step);
                c.zoom = base.zoom + (c.zoom-base.zoom)*0.8;
                c
            }
        }
    }
    pub(crate) fn coverage(self, base: Camera, v: Viewport) -> Vec<TileId> {
        let mut ids = BTreeSet::new();
        for step in 0..=REPLAY_STEPS {
            ids.extend(map::visible(self.camera(base,v,step),v,13,14).1.into_iter().map(|p|p.id));
        }
        ids.into_iter().collect()
    }
    pub(crate) fn gap_view(self, base: Camera, v: Viewport, missing: impl Fn(TileId)->bool) -> Camera {
        let mut best = base;
        let mut count = 0;
        for step in 0..=REPLAY_STEPS {
            let c = self.camera(base,v,step);
            let n = map::visible(c,v,13,14).1.iter().filter(|p|missing(p.id)).count();
            if n > count { best=c; count=n; }
        }
        best
    }
}
#[derive(Clone, Copy)]
pub(crate) enum Command { Start(Motion), Cancel }

pub(crate) struct Preparation {
    pub(crate) motion: Motion,
    pub(crate) base: Camera,
    pub(crate) original: Camera,
    pub(crate) viewport: Viewport,
    pub(crate) ids: Vec<TileId>,
    pub(crate) started: Instant,
    pub(crate) geometry: bool,
    pub(crate) target_mib: usize,
    pub(crate) raster_dpi_cap: Option<f64>,
    pub(crate) background: bool,
}

fn timings(samples: &mut [f64]) -> (f64,f64,f64) {
    if samples.is_empty() { return (0.0,0.0,0.0); }
    samples.sort_by(f64::total_cmp);
    let n=samples.len();
    (samples.iter().sum::<f64>()/n as f64, samples[(n-1)*95/100], samples[n-1])
}

// Same frame semantics as desktop: completed rendering callbacks, not display
// presentation. The notifier neither touches UI state nor requests redraws.
pub(crate) struct Frames {
    pub(crate) published: u32,
    pub(crate) interrupted: bool,
    last_step: u32,
    distinct: u32,
    pending: Option<(Instant,u32)>,
    last_start: Option<Instant>,
    render: Vec<f64>,
    intervals: Vec<f64>,
}
impl Frames {
    pub(crate) fn new() -> Self { Self { published:0, interrupted:false, last_step:0, distinct:0,
        pending:None, last_start:None, render:Vec::with_capacity(REPLAY_STEPS as usize),
        intervals:Vec::with_capacity(REPLAY_STEPS as usize) } }
    pub(crate) fn event(&mut self, state: slint::RenderingState) {
        let now=Instant::now();
        match state {
            slint::RenderingState::BeforeRendering => self.pending=Some((now,self.published)),
            slint::RenderingState::AfterRendering => {
                if let Some((start,step))=self.pending.take() {
                    self.render.push(now.duration_since(start).as_secs_f64()*1000.0);
                    if let Some(last)=self.last_start.replace(start) { self.intervals.push(start.duration_since(last).as_secs_f64()*1000.0); }
                    if step>self.last_step { self.distinct+=1; self.last_step=step; }
                }
            }
            slint::RenderingState::RenderingTeardown => { self.pending=None; self.interrupted=true; }
            _=>{}
        }
    }
    fn summary(mut self, elapsed:f64) -> String {
        let count=self.render.len();
        let (mean,p95,max)=timings(&mut self.render);
        let (_,ip95,imax)=timings(&mut self.intervals);
        if count==0 { return "frame_probe=no-frames rendered_fps=na".into(); }
        format!("frame_probe=ok rendered_frames={count} rendered_fps={:.2} distinct_rendered_updates={} coalesced_before_last={} tail_updates={} render_wall_mean_ms={mean:.3} render_wall_p95_ms={p95:.3} render_wall_max_ms={max:.3} frame_interval_p95_ms={ip95:.3} frame_interval_max_ms={imax:.3}",
            count as f64/elapsed.max(0.001),self.distinct,self.last_step.saturating_sub(self.distinct),self.published.saturating_sub(self.last_step))
    }
}

pub(crate) struct Run {
    pub(crate) prep: Preparation,
    pub(crate) step:u32,
    pub(crate) last_tick:Instant,
    started:Instant,
    initial:Stats,
    warm_ms:f64,
    total:Vec<f64>, overlay:Vec<f64>,
    builds:usize, reuses:usize, peak_bands:usize, peak_bytes:usize, peak_rows:usize,
    budget_evictions:usize, over_target:u32, peak_raster_dpi:f64,
    incomplete:u32, rasterized:u32, slow:u32,
    waiting:u32, preview:u32, incomplete_geometry:u32, no_snapshot:u32,
    jobs_done:usize, worker_ms:f64, waiting_final:bool, job_pending_final:bool,
    waiting_streak:u32, max_waiting_streak:u32,
}
impl Run {
    pub(crate) fn new(prep:Preparation, initial:Stats, warm_ms:f64) -> Self {
        let now=Instant::now();
        Self { prep,step:0,last_tick:now,started:now,initial,warm_ms,
            total:Vec::with_capacity(REPLAY_STEPS as usize),overlay:Vec::with_capacity(REPLAY_STEPS as usize),
            builds:0,reuses:0,peak_bands:0,peak_bytes:0,peak_rows:0,budget_evictions:0,over_target:0,peak_raster_dpi:0.0,incomplete:0,rasterized:0,slow:0, waiting:0,preview:0,incomplete_geometry:0,no_snapshot:0,jobs_done:0,worker_ms:0.0,waiting_final:false,job_pending_final:false,waiting_streak:0,max_waiting_streak:0 }
    }
    pub(crate) fn record(&mut self, total:f64, overlay:f64, frame:Option<FrameStats>, bg:BackgroundStats, raster:bool, incomplete:bool) {
        self.total.push(total); self.overlay.push(overlay);
        self.incomplete+=incomplete as u32; self.rasterized+=raster as u32; self.slow+=(total>16.0) as u32;
        if let Some(f)=frame {
            self.builds+=f.builds; self.reuses+=f.band_reused as usize;
            self.peak_raster_dpi=self.peak_raster_dpi.max(f.raster_dpi);
            self.budget_evictions+=f.budget_evictions;
            if !self.prep.background {
                self.over_target+=(f.total_bytes>self.prep.target_mib*1024*1024) as u32;
                self.peak_rows=self.peak_rows.max(f.rows);
            }
            self.peak_bands=self.peak_bands.max(f.bands); self.peak_bytes=self.peak_bytes.max(f.total_bytes);
        }
        if self.prep.background {
            self.waiting+=bg.waiting as u32;
            self.preview+=bg.preview as u32;
            self.incomplete_geometry+=bg.incomplete as u32;
            self.no_snapshot+=bg.no_snapshot as u32;
            self.jobs_done+=bg.jobs_done;
            self.worker_ms+=bg.worker_ms;
            self.waiting_final=bg.waiting;
            self.job_pending_final=bg.job_pending;
            self.waiting_streak=if bg.waiting { self.waiting_streak+1 } else { 0 };
            self.max_waiting_streak=self.max_waiting_streak.max(self.waiting_streak);
            self.peak_rows=self.peak_rows.max(bg.shown_rows);
            self.over_target+=(bg.cache_bytes>self.prep.target_mib*1024*1024) as u32;
        }
        self.last_tick=Instant::now();
    }
    pub(crate) fn summary(mut self, end:Stats, frames:Option<Frames>, map_bytes:usize, dataset:&str) -> String {
        let seconds=self.last_tick.duration_since(self.started).as_secs_f64();
        let (mean,p95,max)=timings(&mut self.total);
        let (gmean,_,gmax)=timings(&mut self.overlay);
        let v=self.prep.viewport;
        let (lat,lon)=self.prep.base.lat_lon();
        let frame_fields=frames.map_or_else(||"frame_probe=unavailable rendered_fps=na".into(),|f|f.summary(seconds));
        let cache=if !self.prep.geometry { "off" } else if self.prep.motion==Motion::Wide { "cold" } else { "warm" };
        let dpi_cap=self.prep.raster_dpi_cap.map_or_else(||"off".into(),|cap|format!("{cap:.2}"));
        let raster_dpi=self.peak_raster_dpi;
        let background_fields=format!("line_background={} line_waiting_updates={} line_preview_updates={} line_incomplete_updates={} line_no_snapshot_updates={} line_jobs_done={} line_worker_ms={:.3} line_waiting_final={} line_job_pending_final={} line_max_wait_streak={}",
            self.prep.background,self.waiting,self.preview,self.incomplete_geometry,self.no_snapshot,self.jobs_done,self.worker_ms,self.waiting_final,self.job_pending_final,self.max_waiting_streak);
        format!("[perf] android-summary dataset={dataset} replay_path={} geometry={} line_cache={cache} logical={:.1}x{:.1} dpi={:.2} center={lat:.6},{lon:.6} base_zoom={:.3} updates={} elapsed_s={seconds:.3} updates_per_s={:.2} total_mean_ms={mean:.3} total_p95_ms={p95:.3} total_max_ms={max:.3} overlay_mean_ms={gmean:.3} overlay_max_ms={gmax:.3} cpu_over_16ms={} warm_ms={:.3} line_builds={} band_reuses={} peak_bands={} peak_line_cache_mib={:.2} peak_line_images={} line_cache_target_mib={} line_budget_evictions={} line_over_target_updates={} line_dpi_cap={dpi_cap} line_peak_raster_dpi={raster_dpi:.3} map_cache_mib={:.2} incomplete_updates={} rasterized_updates={} disk_reads={} network_attempts={} {background_fields} {frame_fields}",
            self.prep.motion.label(),self.prep.geometry,v.w,v.h,v.dpi,self.prep.base.zoom,self.step,self.step as f64/seconds.max(0.001),
            self.slow,self.warm_ms,self.builds,self.reuses,self.peak_bands,self.peak_bytes as f64/1048576.0,self.peak_rows,self.prep.target_mib,self.budget_evictions,self.over_target,map_bytes as f64/1048576.0,
            self.incomplete,self.rasterized,end.reads.saturating_sub(self.initial.reads),end.net_attempts.saturating_sub(self.initial.net_attempts))
    }
}
