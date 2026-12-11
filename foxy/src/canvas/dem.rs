use iced::widget::canvas::{self, Geometry};
use iced::{Color, Point, Rectangle, Renderer, Size, Theme};
use crate::{App, Message};
use foxy_services::dem::legend::{
    LEGEND_TOP, LEGEND_WIDTH, LEGEND_BAR_WIDTH, legend_height, legend_ticks, elevation_label,
};

pub struct DemProgram<'a> { pub app: &'a App }
pub struct DemLegendProgram<'a> { pub app: &'a App }

impl<'a> canvas::Program<Message> for DemProgram<'a> {
    type State = ();

    fn draw(
        &self, _: &Self::State, renderer: &Renderer, _: &Theme,
        bounds: Rectangle, _: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let view = self.app.current_dem_view();
        if let Some(overlay) = self.app.dem.visible(view) {
            frame.draw_image(
                Rectangle { x: 0.0, y: 0.0, width: bounds.width, height: bounds.height },
                canvas::Image::new(overlay.image.clone()),
            );
        }
        vec![frame.into_geometry()]
    }
}

impl<'a> canvas::Program<Message> for DemLegendProgram<'a> {
    type State = ();

    fn draw(
        &self, _: &Self::State, renderer: &Renderer, _: &Theme,
        bounds: Rectangle, _: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let view = self.app.current_dem_view();
        if let (Some(overlay), Some(height)) =
            (self.app.dem.visible(view), legend_height(bounds.height))
        {
            let bg_left = (bounds.width - LEGEND_WIDTH - 5.0).max(0.0);
            let bg_width = (bounds.width - bg_left - 5.0).min(LEGEND_WIDTH);
            let bar_left = bg_left + 6.0;
            let bar_top = LEGEND_TOP;
            frame.fill_rectangle(
                Point::new(bg_left, bar_top - 10.0),
                Size::new(bg_width, height + 20.0),
                Color::from_rgba(0.05, 0.06, 0.08, 0.78),
            );

            // Palette and limits are identical to those used by DEM rendering.
            let steps = height.ceil() as u32;
            for i in 0..steps {
                let t = 1.0 - i as f32 / (steps.saturating_sub(1).max(1)) as f32;
                let [r, g, b] = crate::dem::palette(t);
                frame.fill_rectangle(
                    Point::new(bar_left, bar_top + i as f32),
                    Size::new(LEGEND_BAR_WIDTH, 1.0),
                    Color::from_rgb8(r, g, b),
                );
            }

            for (elevation, fraction) in legend_ticks(overlay.lower, overlay.upper, height) {
                let y = bar_top + height * fraction;
                frame.fill_rectangle(
                    Point::new(bar_left + LEGEND_BAR_WIDTH, y),
                    Size::new(4.0, 1.0),
                    Color::WHITE,
                );
                frame.fill_text(canvas::Text {
                    content: elevation_label(elevation, overlay.upper - overlay.lower),
                    position: Point::new(bar_left + LEGEND_BAR_WIDTH + 5.0, y),
                    size: iced::Pixels(11.0),
                    color: Color::WHITE,
                    align_y: iced::alignment::Vertical::Center,
                    ..Default::default()
                });
            }
        }
        vec![frame.into_geometry()]
    }
}
