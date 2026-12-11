//! Iced adapter for the shared Copernicus DEM service.
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

use iced::widget::image::Handle;
use foxy_services::dem as shared;

pub(crate) use shared::{View, Rendered, LoadMode, palette, load_and_render_cached, load_and_render};

#[derive(Default)]
pub(crate) struct State(shared::State<Handle>);

impl Deref for State {
    type Target = shared::State<Handle>;

    fn deref(&self) -> &Self::Target { &self.0 }
}

impl DerefMut for State {
    fn deref_mut(&mut self) -> &mut Self::Target { &mut self.0 }
}

impl State {
    pub(crate) fn complete(
        &mut self, generation: u64, result: Result<Option<Arc<Rendered>>, String>,
    ) -> Option<String> {
        self.0.complete(generation, result, |result| {
            Handle::from_rgba(result.width, result.height, result.rgba.clone())
        })
    }

    pub(crate) fn elevation_at(&self, current: View, point: iced::Point) -> Option<f32> {
        self.0.elevation_at(current, (point.x, point.y))
    }
}
