//! Prototype benchmark trajectories; camera and tile placement live in foxy-core.
use std::f64::consts::PI;
pub use foxy_core::map::xyz::{Camera, Placement, TileId, Viewport, visible};

pub const REPLAY_STEPS: u32 = 240;
/// Repeatable sub-tile pan and fractional zoom around the initial map centre.
/// No input, random data, or elapsed-time dependence.
pub fn replay_camera(base: Camera, v: Viewport, step: u32) -> Camera {
    let angle = f64::from(step) / f64::from(REPLAY_STEPS) * 2.0 * PI;
    let mut camera = base;
    camera.zoom_at(v, v.w / 2.0, v.h / 2.0, 28.0 * angle.sin());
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

/// The exact union of tiles required by the base view and every replay step.
/// Uses the very same visibility algorithm as the measured updates.
pub fn replay_coverage(base: Camera, v: Viewport, min_z: u8, max_z: u8, motion: ReplayMotion) -> Vec<TileId> {
    let mut ids = std::collections::BTreeSet::new();
    for step in 0..=REPLAY_STEPS {
        let c = if step == 0 { base } else { motion.camera(base, v, step) };
        ids.extend(visible(c, v, min_z, max_z).1.into_iter().map(|p| p.id));
    }
    ids.into_iter().collect()
}

/// Pick one actual view of the replay which shows the most missing tiles.
/// Called only after a user's click, not as an automatic online sweep.
pub fn gap_view(base: Camera, v: Viewport, min_z: u8, max_z: u8, motion: ReplayMotion,
    missing: impl Fn(TileId) -> bool) -> Option<Camera> {
    let mut best = None;
    let mut best_count = 0;
    for step in 0..=REPLAY_STEPS {
        let c = if step == 0 { base } else { motion.camera(base, v, step) };
        let count = visible(c, v, min_z, max_z).1.iter().filter(|p| missing(p.id)).count();
        if count > best_count { best = Some(c); best_count = count; }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_coverage_covers_every_measured_view() {
        let base = Camera::from_lat_lon(55.518843, 59.587983, 13.0).unwrap();
        let v = Viewport::new(3000.0, 1571.2, 1.25).unwrap();
        let ids = replay_coverage(base, v, 0, 19, ReplayMotion::Standard);
        assert!(!ids.is_empty() && ids.len() <= 256);
        assert!(ids.windows(2).all(|pair| pair[0] < pair[1]));
        for step in 1..=REPLAY_STEPS {
            for p in visible(replay_camera(base, v, step), v, 0, 19).1 {
                assert!(ids.binary_search(&p.id).is_ok());
            }
        }
        let gap = ids[0];
        let view = gap_view(base, v, 0, 19, ReplayMotion::Standard, |id| id == gap).unwrap();
        assert!(visible(view, v, 0, 19).1.iter().any(|p| p.id == gap));
        assert!(gap_view(base, v, 0, 19, ReplayMotion::Standard, |_| false).is_none());
    }

    #[test]
    fn wide_zoom_replay_covers_levels_and_returns_to_base() {
        let base = Camera::from_lat_lon(55.518843, 59.587983, 13.0).unwrap();
        let v = Viewport::new(1824.8, 1080.8, 1.25).unwrap();
        let motion = ReplayMotion::WideZoom;
        let ids = replay_coverage(base, v, 0, 19, motion);
        assert!(ids.len() <= 256);
        assert!(ids.iter().any(|id| id.z == 13));
        assert!(ids.iter().any(|id| id.z == 14));
        assert_eq!(motion.camera(base,v,0),base);
        assert_eq!(motion.camera(base,v,REPLAY_STEPS),base);
        assert!((motion.camera(base,v,REPLAY_STEPS/2).zoom - 14.25).abs() < 1e-12);
        for step in 0..=REPLAY_STEPS {
            let c = motion.camera(base,v,step);
            assert_eq!(c.world_position(),base.world_position());
            assert!((13.0..=14.25).contains(&c.zoom));
            for p in visible(c,v,0,19).1 {
                assert!(ids.binary_search(&p.id).is_ok());
            }
        }
        let gap = *ids.iter().find(|id| id.z == 14).unwrap();
        let view = gap_view(base,v,0,19,motion,|id| id == gap).unwrap();
        assert!(visible(view,v,0,19).1.iter().any(|p| p.id == gap));
        assert!(gap_view(base,v,0,19,motion,|_| false).is_none());
        let high = Camera::from_lat_lon(55.518843,59.587983,19.0).unwrap();
        assert!((motion.camera(high,v,REPLAY_STEPS/2).zoom - 17.75).abs() < 1e-12);
        assert_eq!(motion.camera(high,v,REPLAY_STEPS),high);
    }

    #[test]
    fn replay_is_deterministic_and_returns_to_start() {
        let v = Viewport::new(984.0, 579.0, 1.25).unwrap();
        let base = Camera::from_lat_lon(54.888521, 83.065862, 13.0).unwrap();
        assert_eq!(replay_camera(base, v, 35), replay_camera(base, v, 35));
        let end = replay_camera(base, v, REPLAY_STEPS);
        let (bx, by) = base.world_position();
        let (ex, ey) = end.world_position();
        assert!((bx - ex).abs() < 1e-12 && (by - ey).abs() < 1e-12);
        assert!((base.zoom - end.zoom).abs() < 1e-12);
    }
}
