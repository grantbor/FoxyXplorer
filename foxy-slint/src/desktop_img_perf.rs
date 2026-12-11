//! Opt-in observation of Garmin GUI work and completed Slint render callbacks.
//! No additional redraws, camera events or worker tasks are requested.
use foxy_core::map::xyz::{Camera, Viewport};
use std::time::{Duration, Instant};

#[derive(Default)]
pub(crate) struct ImgPerf {
    pub(crate) notifier: bool,
    sample: Option<Sample>,
}

struct Sample {
    since: Instant,
    view: (Viewport, Camera),
    last_tick: Option<Instant>,
    ticks: u32,
    camera_updates: u32,
    pan_inputs: u32,
    zoom_inputs: u32,
    event_updates: u32,
    input_max: Duration,
    tick_max: Duration,
    tick_gap_max: Duration,
    before: Option<Instant>,
    last_frame: Option<Instant>,
    frames: u32,
    render_max: Duration,
    frame_gap_max: Duration,
}

impl Sample {
    fn new(now: Instant, view: (Viewport, Camera)) -> Self {
        Self { since: now, view, last_tick: None, ticks: 0, camera_updates: 0,
            pan_inputs: 0, zoom_inputs: 0, event_updates: 0, input_max: Duration::ZERO,
            tick_max: Duration::ZERO, tick_gap_max: Duration::ZERO,
            before: None, last_frame: None, frames: 0, render_max: Duration::ZERO,
            frame_gap_max: Duration::ZERO }
    }

    fn tick(&mut self, view: (Viewport, Camera), start: Instant, end: Instant) {
        self.ticks += 1;
        if self.view != view { self.camera_updates += 1; self.view = view; }
        self.tick_max = self.tick_max.max(end.saturating_duration_since(start));
        if let Some(previous) = self.last_tick.replace(start) {
            self.tick_gap_max = self.tick_gap_max.max(start.saturating_duration_since(previous));
        }
    }

    fn input(&mut self, pan: bool, presented: bool, start: Instant, end: Instant) {
        if pan { self.pan_inputs += 1; } else { self.zoom_inputs += 1; }
        if presented { self.event_updates += 1; }
        self.input_max = self.input_max.max(end.saturating_duration_since(start));
    }

    fn after(&mut self, now: Instant) {
        let Some(before) = self.before.take() else { return };
        self.frames += 1;
        self.render_max = self.render_max.max(now.saturating_duration_since(before));
        if let Some(previous) = self.last_frame.replace(now) {
            self.frame_gap_max = self.frame_gap_max.max(now.saturating_duration_since(previous));
        }
    }
}

fn ms(duration: Duration) -> f64 { duration.as_secs_f64()*1000.0 }

impl ImgPerf {
    pub(crate) fn reset(&mut self) { self.sample = None; }

    // Count effective camera-changing callbacks, independently of the
    // camera snapshots sampled at the 16 ms timer cadence.
    pub(crate) fn input(&mut self, pan: bool, presented: bool, start: Instant) {
        if let Some(sample) = self.sample.as_mut() {
            sample.input(pan,presented,start,Instant::now());
        }
    }

    pub(crate) fn rendering(&mut self, state: slint::RenderingState) {
        let Some(sample) = self.sample.as_mut() else { return };
        match state {
            slint::RenderingState::BeforeRendering => sample.before = Some(Instant::now()),
            slint::RenderingState::AfterRendering => sample.after(Instant::now()),
            slint::RenderingState::RenderingTeardown => sample.before = None,
            _ => {}
        }
    }

    pub(crate) fn tick(&mut self, v: Viewport, c: Camera, start: Instant) {
        let end = Instant::now();
        let view = (v,c);
        let sample = self.sample.get_or_insert_with(|| Sample::new(start,view));
        sample.tick(view,start,end);
        let seconds = end.saturating_duration_since(sample.since).as_secs_f64();
        if seconds < 1.0 { return; }
        // A stationary map does not need to render at the refresh rate.
        if sample.camera_updates > 0 || sample.pan_inputs > 0 || sample.zoom_inputs > 0 || sample.frames > 0 || sample.tick_max >= Duration::from_millis(16) {
            let rendering = if self.notifier {
                format!("frames={} render_fps={:.1} render_max_ms={:.2} frame_gap_max_ms={:.2}",
                    sample.frames, f64::from(sample.frames)/seconds, ms(sample.render_max), ms(sample.frame_gap_max))
            } else { "frames=unavailable".into() };
            println!("[desktop-img-perf] seconds={seconds:.2} ticks={} tick_hz={:.1} camera_updates={} tick_max_ms={:.2} tick_gap_max_ms={:.2} {rendering} pan_inputs={} zoom_inputs={} event_updates={} input_max_ms={:.2}",
                sample.ticks, f64::from(sample.ticks)/seconds, sample.camera_updates,
                ms(sample.tick_max), ms(sample.tick_gap_max), sample.pan_inputs, sample.zoom_inputs,
                sample.event_updates, ms(sample.input_max));
        }
        // Preserve the last camera/tick so motion across reporting boundaries
        // is not lost. Frame gaps are measured only within each sample.
        let mut next = Sample::new(end,view);
        next.last_tick = sample.last_tick;
        *sample = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_counts_are_independent_of_timer_samples() {
        let t=Instant::now();
        let v=Viewport::new(800.0,600.0,1.0).unwrap();
        let c=Camera::from_lat_lon(55.0,59.0,13.0).unwrap();
        let mut sample=Sample::new(t,(v,c));
        sample.input(true,false,t,t+Duration::from_millis(1));
        sample.input(true,true,t,t+Duration::from_millis(4));
        sample.input(false,true,t,t+Duration::from_millis(2));
        sample.tick((v,c),t,t+Duration::from_millis(1));
        assert_eq!((sample.pan_inputs,sample.zoom_inputs,sample.event_updates),(2,1,2));
        assert_eq!(sample.camera_updates,0);
        assert_eq!(sample.input_max,Duration::from_millis(4));
    }

    #[test]
    fn sample_distinguishes_camera_updates_from_render_callbacks() {
        let t = Instant::now();
        let v = Viewport::new(800.0,600.0,1.0).unwrap();
        let c = Camera::from_lat_lon(55.0,59.0,13.0).unwrap();
        let mut moved = c;
        moved.pan_by(20.0,0.0);
        let mut sample = Sample::new(t,(v,c));
        sample.tick((v,c),t,t+Duration::from_millis(2));
        sample.tick((v,moved),t+Duration::from_millis(20),t+Duration::from_millis(25));
        sample.before = Some(t+Duration::from_millis(26));
        sample.after(t+Duration::from_millis(29));
        assert_eq!((sample.ticks,sample.camera_updates,sample.frames),(2,1,1));
        assert_eq!(sample.tick_max,Duration::from_millis(5));
        assert_eq!(sample.tick_gap_max,Duration::from_millis(20));
        assert_eq!(sample.render_max,Duration::from_millis(3));
    }
}
