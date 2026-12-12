//! Independent selection overlay. A change of selected IDs never retires the
//! main session geometry worker. Obsolete selection images are cleared before
//! another job is scheduled, and at most one old job is allowed to drain.
use crate::{DesktopTile, DesktopWindow, desktop_properties::TrackEdit,
    desktop_view::replace_rows, geometry::{Geometry, Raster},
    geometry_tiles::background::Background, map::{Camera, Viewport}};
use foxy_core::domain::Track;
use slint::{Image, Model, Rgba8Pixel, SharedPixelBuffer, VecModel};
use std::{collections::HashSet, rc::Rc, sync::Arc};

const CACHE_MIB: usize = 64;

fn selected_tracks(tracks: &[Arc<Track>], ids: &HashSet<u64>, edit: Option<&TrackEdit>) -> Vec<Arc<Track>> {
    tracks.iter().filter(|t| t.visible && ids.contains(&t.id)).map(|t| {
        match edit {
            Some(e) if e.id() == t.id => e.render_track().clone(),
            _ => t.clone(),
        }
    }).collect()
}

#[derive(Default)]
pub(crate) struct SelectionLayer {
    ids: HashSet<u64>,
    dirty: bool,
    geometry: Option<Arc<Geometry>>,
    worker: Option<Background>,
    previous: Option<(Viewport, Camera)>,
    model: Rc<VecModel<DesktopTile>>,
}

impl SelectionLayer {
    pub(crate) fn attach(&self, ui: &DesktopWindow) {
        ui.set_selection_tiles(self.model.clone().into());
    }

    pub(crate) fn set_selected(&mut self, ids: &HashSet<u64>) {
        if &self.ids == ids { return; }
        self.ids.clone_from(ids);
        self.invalidate();
    }

    pub(crate) fn invalidate(&mut self) {
        if self.dirty { return; }
        if self.ids.is_empty() && self.geometry.is_none() && self.worker.is_none() { return; }
        self.dirty = true;
        self.previous = None;
        self.geometry = None;
        if self.model.row_count() != 0 { self.model.set_vec(Vec::new()); }
        if let Some(worker) = self.worker.as_mut() { worker.reset(); }
    }

    pub(crate) fn clear(&mut self) {
        self.ids.clear();
        self.invalidate();
    }

    pub(crate) fn update(&mut self, tracks: &[Arc<Track>], edit: Option<&TrackEdit>, v: Viewport, c: Camera) {
        if self.dirty {
            if let Some(worker) = self.worker.as_mut() {
                worker.discard_finished();
                if worker.job_pending() { return; }
            }
            self.worker = None;
            self.dirty = false;
            if self.ids.is_empty() { return; }
            let selected = selected_tracks(tracks, &self.ids, edit);
            let geometry = match Geometry::from_selected_tracks(&selected) {
                Ok(g) if g.available() => Arc::new(g),
                Ok(_) => return,
                Err(e) => { eprintln!("[desktop] selection geometry unavailable: {e}"); return; }
            };
            self.worker = match Background::new(geometry.clone()) {
                Ok(worker) => Some(worker),
                Err(e) => { eprintln!("[desktop] selection raster fallback: {e}"); None }
            };
            self.geometry = Some(geometry);
        }
        let Some(geometry) = self.geometry.as_ref() else { return; };
        let unchanged = self.previous == Some((v,c));
        if unchanged && !self.worker.as_ref().is_some_and(Background::job_pending) { return; }
        self.previous = Some((v,c));
        if let Some(worker) = self.worker.as_mut() {
            match worker.frame(v,c,CACHE_MIB,None) {
                Ok((_, rows, completed, _)) => {
                    if unchanged && completed.is_none() { return; }
                    replace_rows(&self.model, rows.into_iter().map(|t| DesktopTile {
                        left: t.left, top: t.top, tile_width: t.tile_width,
                        tile_height: t.tile_height, picture: t.picture,
                    }).collect());
                    return;
                }
                Err(e) => eprintln!("[desktop] selection raster fallback: {e}"),
            }
            self.worker = None;
        }
        // Same bounded synchronous fallback as the main geometry layer.
        let r = Raster::new(v);
        let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(r.width,r.height);
        geometry.draw(pixels.make_mut_bytes(),r,v,c,None,false,false,false);
        self.model.set_vec(vec![DesktopTile { left:0.0, top:0.0, tile_width:v.w as f32,
            tile_height:v.h as f32, picture:Image::from_rgba8_premultiplied(pixels) }]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalidation_discards_published_selection_and_clear_resets_ids() {
        let mut layer = SelectionLayer::default();
        layer.set_selected(&HashSet::from([42]));
        assert!(layer.dirty);
        layer.dirty = false;
        layer.model.set_vec(vec![DesktopTile { left:0.0, top:0.0, tile_width:10.0,
            tile_height:10.0, picture:Image::default() }]);
        layer.set_selected(&HashSet::from([42]));
        assert_eq!(layer.model.row_count(),1);
        layer.set_selected(&HashSet::from([43]));
        assert_eq!(layer.model.row_count(),0);
        layer.clear();
        assert!(layer.ids.is_empty());
        assert!(layer.dirty);
    }
}
