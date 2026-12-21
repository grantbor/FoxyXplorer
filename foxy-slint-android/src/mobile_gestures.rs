//! Arbitrate map edits around Slint's scale recognizer. TouchArea reports
//! pointer events, not raw Android finger IDs; never treat an up near a
//! recognized pinch as sufficient proof of a single-finger tap.
use crate::map::{Camera, Viewport};
use std::{collections::VecDeque, time::{Duration, Instant}};

const SETTLE: Duration = Duration::from_millis(180);

pub enum MapEdit {
    SearchDismiss,
    Tap(i32, (f64, f64)),
    Release { viewport: Viewport, camera: Camera, point: (f64, f64) },
    Pick { viewport: Viewport, camera: Camera, point: (f64, f64) },
}

#[derive(Default)]
pub struct MapGestureGate {
    pinching: bool,
    quiet_until: Option<Instant>,
    pending: VecDeque<(Instant, MapEdit)>,
}

impl MapGestureGate {
    fn blocked(&self, now: Instant) -> bool {
        self.pinching || self.quiet_until.is_some_and(|until| now < until)
    }

    pub fn contact(&mut self, now: Instant) -> bool {
        if self.blocked(now) {
            // The trailing finger can still produce a synthetic pointer
            // sequence. Require a quiet interval, not just active == false.
            self.quiet_until = Some(now + SETTLE);
            false
        } else {
            true
        }
    }

    /// A fresh contact supersedes an unconfirmed map menu. Do not remove
    /// drawing taps or geometry releases from the ordered edit queue.
    pub fn cancel_pick(&mut self) {
        self.pending.retain(|(_, edit)| !matches!(edit, MapEdit::Pick { .. }));
    }

    pub fn start(&mut self, now: Instant) {
        self.pinching = true;
        self.quiet_until = Some(now + SETTLE);
        self.pending.clear();
    }

    pub fn end(&mut self, now: Instant) {
        // A recognizer can cancel an unrecognized candidate. That alone
        // must not suppress ordinary isolated taps.
        if self.pinching {
            self.pinching = false;
            self.quiet_until = Some(now + SETTLE);
            self.pending.clear();
        }
    }

    pub fn can_press_edit(&self, now: Instant) -> bool {
        !self.blocked(now) && !self.pending.iter().any(|(_, edit)| matches!(edit, MapEdit::Release { .. }))
    }

    pub fn defer(&mut self, now: Instant, edit: MapEdit) -> bool {
        if self.blocked(now) { return false; }
        self.pending.push_back((now + SETTLE, edit));
        true
    }

    pub fn take_ready(&mut self, now: Instant, before_command: bool) -> Vec<MapEdit> {
        if self.blocked(now) { return Vec::new(); }
        let mut edits = Vec::new();
        while self.pending.front().is_some_and(|(due, _)| before_command || *due <= now) {
            if let Some((_, edit)) = self.pending.pop_front() { edits.push(edit); }
        }
        edits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn tap(x: f64) -> MapEdit { MapEdit::Tap(1, (x, 0.0)) }

    #[test]
    fn pinch_cancels_pending_map_pick() {
        let t = Instant::now();
        let mut g = MapGestureGate::default();
        let viewport = Viewport::new(360., 640., 2.).unwrap();
        let camera = Camera::from_lat_lon(55., 83., 14.).unwrap();
        assert!(g.defer(t, MapEdit::Pick {viewport, camera, point: (10., 20.)}));
        g.start(t + Duration::from_millis(30));
        g.end(t + Duration::from_millis(500));
        assert!(g.take_ready(t + Duration::from_secs(1), false).is_empty());
    }

    #[test]
    fn pinch_discards_early_release_and_suppresses_trailing_contact() {
        let t = Instant::now();
        let mut g = MapGestureGate::default();
        assert!(g.defer(t, tap(1.0)));
        assert!(g.take_ready(t, false).is_empty());
        g.start(t + Duration::from_millis(30));
        assert!(!g.defer(t + Duration::from_millis(40), tap(2.0)));
        let end = t + Duration::from_millis(500);
        g.end(end);
        let trailing = end + SETTLE / 2;
        assert!(!g.contact(trailing));
        assert!(!g.defer(end + SETTLE, tap(3.0)));
        let fresh = trailing + SETTLE;
        assert!(g.contact(fresh));
        assert!(g.defer(fresh, tap(4.0)));
        assert!(matches!(g.take_ready(fresh + SETTLE, false).as_slice(), [MapEdit::Tap(1, (4.0, 0.0))]));
    }

    #[test]
    fn release_is_reversible_until_confirmed() {
        let t = Instant::now();
        let mut g = MapGestureGate::default();
        let viewport = Viewport::new(800.0, 600.0, 1.0).unwrap();
        let camera = Camera::from_lat_lon(55.0, 83.0, 13.0).unwrap();
        assert!(g.defer(t, MapEdit::Release {viewport, camera, point: (10.0, 10.0)}));
        assert!(!g.can_press_edit(t));
        g.start(t + Duration::from_millis(40));
        g.end(t + Duration::from_millis(400));
        let next = t + Duration::from_millis(400) + SETTLE;
        assert!(g.can_press_edit(next));
        assert!(g.take_ready(next, true).is_empty());
    }

    #[test]
    fn unrecognized_candidate_does_not_cancel_isolated_tap() {
        let t = Instant::now();
        let mut g = MapGestureGate::default();
        assert!(g.defer(t, tap(1.0)));
        g.end(t + Duration::from_millis(30));
        assert_eq!(g.take_ready(t + SETTLE, false).len(), 1);
    }

    #[test]
    fn rapid_taps_keep_order_and_toolbar_command_flushes_them() {
        let t = Instant::now();
        let mut g = MapGestureGate::default();
        assert!(g.defer(t, tap(1.0)));
        assert!(g.defer(t + Duration::from_millis(20), tap(2.0)));
        assert!(g.take_ready(t + Duration::from_millis(40), false).is_empty());
        assert!(matches!(g.take_ready(t + Duration::from_millis(40), true).as_slice(),
            [MapEdit::Tap(1, (1.0, 0.0)), MapEdit::Tap(1, (2.0, 0.0))]));
        assert!(g.take_ready(t + SETTLE, false).is_empty());
    }
}
