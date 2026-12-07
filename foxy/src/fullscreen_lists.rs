//! Transient geometry and header gestures for the compact-mode object lists.
use crate::SidebarKind;
use iced::{Point, Rectangle, Size};

pub(crate) const HEADER_HEIGHT: f32 = 34.0;
// Keep space for the title/drag handle and the two header controls even
// when the ordinary sidebar has been resized to its 200 px minimum.
const PREFERRED_MIN_WIDTH: f32 = 320.0;
const MARGIN: f32 = 8.0;
const TOOLBAR_RIGHT: f32 = 64.0;
// The two existing status rows stay unobstructed.
const STATUS_SPACE: f32 = 56.0;
const DRAG_THRESHOLD: f32 = 3.0;

#[derive(Debug, Clone, Copy)]
struct HeaderGesture {
    kind: SidebarKind,
    start_cursor: Point,
    start_position: Point,
    moved: bool,
}

#[derive(Debug, Default)]
pub(crate) struct FullscreenLists {
    pub(crate) open: Option<SidebarKind>,
    position: Option<Point>,
    gesture: Option<HeaderGesture>,
}

pub(crate) fn body_height(window: Size, count: usize) -> f32 {
    if count == 0 { return 0.0; }
    // Same row and insertion-gap geometry as the ordinary right sidebar.
    let content = count as f32 * (crate::SIDEBAR_ROW_HEIGHT + crate::SIDEBAR_ROW_SPACING)
        + crate::SIDEBAR_ROW_SPACING;
    content.min(window.height * 0.75)
        .min((window.height - 2.0 * HEADER_HEIGHT - STATUS_SPACE - MARGIN).max(0.0))
}

impl FullscreenLists {
    pub(crate) fn bounds(&self, window: Size, preferred_width: f32, tracks: usize, waypoints: usize) -> Rectangle {
        let width = preferred_width.max(PREFERRED_MIN_WIDTH)
            .min((window.width - TOOLBAR_RIGHT - MARGIN).max(0.0));
        let height = 2.0 * HEADER_HEIGHT + match self.open {
            Some(SidebarKind::Tracks) => body_height(window, tracks),
            Some(SidebarKind::Waypoints) => body_height(window, waypoints),
            None => 0.0,
        };
        let right = (window.width - width - MARGIN).max(TOOLBAR_RIGHT);
        let bottom = (window.height - height - STATUS_SPACE).max(MARGIN);
        let pos = self.position.unwrap_or(Point::new(right, MARGIN));
        Rectangle { x: pos.x.clamp(TOOLBAR_RIGHT, right), y: pos.y.clamp(MARGIN, bottom), width, height }
    }

    pub(crate) fn begin(&mut self, kind: SidebarKind, cursor: Point, position: Point) {
        self.gesture = Some(HeaderGesture { kind, start_cursor: cursor, start_position: position, moved: false });
    }

    pub(crate) fn has_gesture(&self) -> bool { self.gesture.is_some() }
    pub(crate) fn dragging(&self) -> bool { self.gesture.is_some_and(|g| g.moved) }

    pub(crate) fn motion(&mut self, cursor: Point) {
        let Some(g) = self.gesture.as_mut() else { return; };
        let dx = cursor.x - g.start_cursor.x;
        let dy = cursor.y - g.start_cursor.y;
        if g.moved || dx.hypot(dy) >= DRAG_THRESHOLD {
            g.moved = true;
            self.position = Some(Point::new(g.start_position.x + dx, g.start_position.y + dy));
        }
    }

    pub(crate) fn release(&mut self) {
        if let Some(g) = self.gesture.take() {
            if !g.moved {
                self.open = if self.open == Some(g.kind) { None } else { Some(g.kind) };
            }
        }
    }

    pub(crate) fn clamp_to(&mut self, bounds: Rectangle) {
        self.position = Some(bounds.position());
    }

    pub(crate) fn cancel(&mut self) { self.gesture = None; }
    pub(crate) fn collapse(&mut self) { self.cancel(); self.open = None; }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn click_opens_switches_and_collapses_only_one_list() {
        let mut panel = FullscreenLists::default();
        assert_eq!(panel.open, None);
        for (kind, expected) in [(SidebarKind::Tracks, Some(SidebarKind::Tracks)),
            (SidebarKind::Waypoints, Some(SidebarKind::Waypoints)), (SidebarKind::Waypoints, None)] {
            panel.begin(kind, Point::ORIGIN, Point::ORIGIN);
            panel.release();
            assert_eq!(panel.open, expected);
        }
    }

    #[test]
    fn first_mouse_move_is_measured_from_press_and_drag_never_toggles() {
        let mut panel = FullscreenLists::default();
        panel.begin(SidebarKind::Tracks, Point::new(100.0, 100.0), Point::new(80.0, 80.0));
        panel.motion(Point::new(104.0, 100.0));
        assert!(panel.dragging());
        assert_eq!(panel.position, Some(Point::new(84.0, 80.0)));
        panel.motion(Point::new(100.0, 100.0));
        panel.release();
        assert_eq!(panel.open, None);
        assert!(!panel.has_gesture());
    }

    #[test]
    fn small_jitter_is_a_click_but_cancel_is_not() {
        let mut panel = FullscreenLists::default();
        panel.begin(SidebarKind::Tracks, Point::ORIGIN, Point::ORIGIN);
        panel.motion(Point::new(1.0, 1.0));
        panel.release();
        assert_eq!(panel.open, Some(SidebarKind::Tracks));
        panel.begin(SidebarKind::Waypoints, Point::ORIGIN, Point::ORIGIN);
        panel.cancel();
        panel.release();
        assert_eq!(panel.open, Some(SidebarKind::Tracks));
        panel.collapse();
        assert_eq!(panel.open, None);
    }

    #[test]
    fn list_height_is_limited_by_rows_and_three_quarters_of_window() {
        let window = Size::new(1200.0, 900.0);
        assert_eq!(body_height(window, 0), 0.0);
        assert_eq!(body_height(window, 1), 36.0);
        assert_eq!(body_height(window, 100), 675.0);
    }

    #[test]
    fn header_controls_keep_room_without_exceeding_available_window() {
        let mut panel = FullscreenLists::default();
        let window = Size::new(1200.0, 900.0);
        let collapsed = panel.bounds(window, 200.0, 10, 10);
        assert_eq!(collapsed.width, PREFERRED_MIN_WIDTH);
        panel.open = Some(SidebarKind::Tracks);
        assert_eq!(panel.bounds(window, 200.0, 10, 10).width, collapsed.width);
        assert_eq!(panel.bounds(window, 400.0, 10, 10).width, 400.0);
        let small = panel.bounds(Size::new(300.0, 480.0), 200.0, 10, 10);
        assert_eq!(small.width, 300.0 - TOOLBAR_RIGHT - MARGIN);
        assert!(small.x + small.width <= 300.0 - MARGIN);
    }

    #[test]
    fn expanded_panel_stays_inside_small_window_and_leaves_status_visible() {
        let mut panel = FullscreenLists::default();
        panel.open = Some(SidebarKind::Tracks);
        panel.position = Some(Point::new(2000.0, 2000.0));
        let window = Size::new(640.0, 480.0);
        let b = panel.bounds(window, 400.0, 100, 0);
        assert!(b.x >= TOOLBAR_RIGHT && b.x + b.width <= window.width - MARGIN);
        assert!(b.y >= MARGIN && b.y + b.height <= window.height - STATUS_SPACE);
        panel.clamp_to(b);
        assert_eq!(panel.position, Some(b.position()));
    }
}
