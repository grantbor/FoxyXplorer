//! Iced adapter for the shared WGS84/UTM overlay.
use iced::widget::canvas::{self, Path};
use iced::{Color, Point, Rectangle};
use foxy_core::map::{MercatorView, utm::{self, LabelLayout, LabelRect}};

fn paint_label(frame: &mut canvas::Frame, text: String, r: Rectangle) {
    frame.fill_rectangle(r.position(), r.size(), Color::from_rgba8(0, 0, 0, 0.78));
    frame.fill_text(canvas::Text {
        content: text, position: Point::new(r.x + r.width / 2.0, r.y + r.height / 2.0),
        color: Color::WHITE, size: iced::Pixels(12.0), font: iced::Font::MONOSPACE,
        align_x: iced::widget::text::Alignment::Center,
        align_y: iced::alignment::Vertical::Center, ..Default::default()
    });
}

pub(super) fn draw(frame: &mut canvas::Frame, bounds: Rectangle, app: &crate::App) {
    // Same reservations as the previous Iced-only implementation.
    let reserved = [
        LabelRect { x: 0.0, y: 0.0, width: 56.0, height: 360.0 },
        LabelRect { x: 0.0, y: (bounds.height - 65.0).max(0.0), width: 235.0, height: 65.0 },
        LabelRect { x: (bounds.width - 210.0).max(0.0), y: (bounds.height - 28.0).max(0.0), width: 210.0, height: 28.0 },
    ];
    let layout = LabelLayout { reserved: &reserved, zone_left_inset: 60.0,
        left_edge_override: Some((360.0, 91.0)) };
    let view = MercatorView { cx: app.cx, cy: app.cy, scale: app.scale };
    let overlay = utm::build_overlay(view, (bounds.width, bounds.height), layout,
        &crate::t!("utm_grid_zoom").to_string(), &crate::t!("utm_grid_outside").to_string());
    let [red, green, blue] = app.effective_grid_color();
    let color = Color::from_rgba8(red, green, blue, 0.85);
    for stroke in overlay.strokes {
        let path = Path::new(|p| {
            for subpath in &stroke.subpaths {
                if let Some((&(x, y), rest)) = subpath.split_first() {
                    p.move_to(Point::new(x, y));
                    for &(x, y) in rest { p.line_to(Point::new(x, y)); }
                }
            }
        });
        frame.stroke(&path, canvas::Stroke::default().with_color(color).with_width(stroke.width));
    }
    for label in overlay.labels {
        let r = label.rect;
        paint_label(frame, label.text, Rectangle { x: r.x, y: r.y, width: r.width, height: r.height });
    }
}
