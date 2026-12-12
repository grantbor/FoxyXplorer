//! Deterministic reference trajectories for renderer benchmarks.
use std::f64::consts::PI;
use foxy_core::map::xyz::{Camera, Viewport};

pub const REPLAY_STEPS: u32 = 240;
/// Repeatable sub-tile pan and fractional zoom around the initial map centre.
/// No input, random data, or elapsed-time dependence.
pub fn replay_camera(base: Camera, v: Viewport, step: u32) -> Camera {
    let angle = f64::from(step) / f64::from(REPLAY_STEPS) * 2.0 * PI;
    let mut camera = base;
    camera.zoom_at_with_max(v, v.w / 2.0, v.h / 2.0, 28.0 * angle.sin(), foxy_core::map::xyz::PROTOTYPE_MAX_ZOOM);
    camera.pan_by(160.0 * angle.sin(), 100.0 * (angle * 2.0).sin());
    camera
}

/// Keep the original fractional pan/zoom benchmark, and optionally measure
/// a centered zoom excursion that crosses both geometry bands and XYZ levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayMotion { Standard, WideZoom }

impl ReplayMotion {
    pub fn label(self) -> &'static str {
        match self { Self::Standard => "standard", Self::WideZoom => "wide-zoom" }
    }

    pub fn camera(self, base: Camera, v: Viewport, step: u32) -> Camera {
        match self {
            Self::Standard => replay_camera(base, v, step),
            Self::WideZoom => {
                // A fixed centre isolates the cost of changing zoom from pan.
                // Approach and leave the turning point smoothly. Near the
                // upper zoom limit, make the same excursion towards zoom-out.
                if step == 0 || step >= REPLAY_STEPS { return base; }
                let t = f64::from(step) / f64::from(REPLAY_STEPS);
                let direction = if base.zoom <= 19.0 - 1.25 { 1.0 } else { -1.0 };
                let mut camera = base;
                camera.zoom = (base.zoom + direction * 1.25 * (PI*t).sin().powi(2)).clamp(0.0,19.0);
                camera
            }
        }
    }
}
