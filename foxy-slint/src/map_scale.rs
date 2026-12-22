//! Shared Slint bridge for the GUI-independent map scale. Publish only
//! when latitude, zoom, available width or display language change.
use crate::DesktopWindow;
use foxy_core::map::{scale::ScaleBar, xyz::{Camera, Viewport}};

#[derive(Default)]
pub(crate) struct ScaleDisplay {
    key: Option<(f64, f64, f64, bool)>,
}

impl ScaleDisplay {
    pub(crate) fn update(&mut self, ui: &DesktopWindow, viewport: Viewport, camera: Camera, english: bool) {
        let max_width = (viewport.w * 0.36).min(140.0);
        let key = (camera.world_position().1, camera.zoom, max_width, english);
        if self.key == Some(key) { return; }
        self.key = Some(key);
        let (width, label) = ScaleBar::for_camera(camera, max_width)
            .map(|bar| (bar.logical_width as f32, bar.label(english)))
            .unwrap_or_default();
        if ui.get_scale_bar_width() != width {
            ui.set_scale_bar_width(width);
        }
        if ui.get_scale_bar_label().as_str() != label.as_str() {
            ui.set_scale_bar_label(label.into());
        }
    }
}
