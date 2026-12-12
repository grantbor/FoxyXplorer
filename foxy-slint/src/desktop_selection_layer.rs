//! Native selection image adapter. The independent layer and its worker
//! lifecycle live in foxy-render; this module owns only the Slint model.
use crate::{DesktopTile, DesktopWindow, desktop_properties::TrackEdit,
    desktop_view::replace_rows, geometry_tiles::background::image_from_raw, map::{Camera, Viewport}};
use foxy_core::domain::Track;
use foxy_render::{layers::{SelectionLayer as RawSelection, SelectionKey}, tiles::{Id,RawPixels}};
use slint::{Image, Model, VecModel};
use std::{collections::{HashMap, HashSet}, rc::Rc, sync::Arc};

const GUI_IMAGE_BYTES:usize=32*1024*1024;
type Key=(SelectionKey,u8,Id);
#[derive(Default)]
pub(crate) struct SelectionLayer {
    raw:RawSelection,
    images:HashMap<Key,(RawPixels,Image)>,
    model:Rc<VecModel<DesktopTile>>,
    view:Option<(Viewport,Camera)>,
    pending_presentation:bool,
}
impl SelectionLayer {
    pub(crate) fn attach(&self,ui:&DesktopWindow) {
        ui.set_selection_tiles(self.model.clone().into());
    }
    pub(crate) fn sync(&mut self,ids:&HashSet<u64>,tracks:&[Arc<Track>],edit:Option<&TrackEdit>) {
        if self.raw.sync(ids,tracks,edit.map(TrackEdit::render_track)) {
            // Remove hidden/deselected objects immediately, but the camera
            // may have moved since our last update. Confirm the new selection
            // only with the next current viewport/camera pair.
            self.pending_presentation=true;
            self.publish(false);
        }
    }
    pub(crate) fn clear(&mut self) {
        self.raw.clear();self.images.clear();self.view=None;self.pending_presentation=false;
        if self.model.row_count()!=0 {self.model.set_vec(Vec::new());}
    }
    fn publish(&mut self,confirm_view:bool) {
        let Some((v,c))=self.view else {return;};
        let mut visible=HashSet::new();
        let raw_rows=if confirm_view {self.raw.rows(v,c)} else {self.raw.rows_for_previous_view(v,c)};
        let rows=raw_rows.into_iter().map(|(key,pass,id,t)|{
            let key=(key,pass,id);visible.insert(key);
            let entry=self.images.entry(key).or_insert_with(|| {
                (t.picture.clone(),image_from_raw(&t.picture))
            });
            if !entry.0.same_allocation(&t.picture) {
                *entry=(t.picture.clone(),image_from_raw(&t.picture));
            }
            let image=&entry.1;
            DesktopTile {left:t.left,top:t.top,tile_width:t.tile_width,tile_height:t.tile_height,picture:image.clone()}
        }).collect();
        // Warm deselection/reselection is cheap, but never retain a large
        // inactive native image cache. Visible images are protected.
        if self.images.values().map(|(p,_)|p.as_bytes().len()).sum::<usize>()>GUI_IMAGE_BYTES {
            self.images.retain(|key,_|visible.contains(key));
        }
        replace_rows(&self.model,rows);
    }
    pub(crate) fn update(&mut self,v:Viewport,c:Camera) {
        self.view=Some((v,c));
        let changed=self.raw.update(v,c);
        if changed || self.pending_presentation {
            self.pending_presentation=false;
            self.publish(true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use foxy_render::tiles::{TilePixels,PixelRect};

    #[test]
    fn clear_releases_native_model_and_warm_image_cache() {
        let mut layer=SelectionLayer::default();
        let pixels=RawPixels::from_tile(vec![255;4],1,PixelRect::full(1));
        let image=image_from_raw(&pixels);
        layer.images.insert((SelectionKey::Track(42),0,(0,0)),(pixels,image.clone()));
        layer.model.set_vec(vec![DesktopTile {left:0.0,top:0.0,tile_width:1.0,tile_height:1.0,picture:image}]);
        layer.view=Some((Viewport::new(800.0,600.0,1.0).unwrap(),Camera::from_lat_lon(55.0,37.0,13.0).unwrap()));
        layer.pending_presentation=true;
        layer.clear();assert!(layer.images.is_empty());assert_eq!(layer.model.row_count(),0);
        assert!(layer.view.is_none());assert!(!layer.pending_presentation);
    }
}
