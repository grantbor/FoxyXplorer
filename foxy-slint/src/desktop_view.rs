//! Keep the last published view at its geographic position while a new
//! complete set of raster/geometry images is prepared. No new pixel copies.
use crate::{DesktopTile, map::{Camera, Viewport}};
use slint::{Model, VecModel};

pub(crate) struct ViewRows {
    viewport: Viewport,
    camera: Camera,
    rows: Vec<DesktopTile>,
}

impl ViewRows {
    pub(crate) fn new(viewport: Viewport, camera: Camera, rows: Vec<DesktopTile>) -> Self {
        Self { viewport, camera, rows }
    }

    pub(crate) fn from_model(viewport: Viewport, camera: Camera, model: &VecModel<DesktopTile>) -> Self {
        Self::new(viewport, camera, (0..model.row_count()).filter_map(|i| model.row_data(i)).collect())
    }

    /// For map/line tiles scale the whole rectangle; for waypoint sprites
    /// transform only their centers so their logical size does not change.
    /// Always transform from the original view, never accumulate rounding.
    pub(crate) fn reproject(&self, v: Viewport, c: Camera, fixed_size: bool) -> Vec<DesktopTile> {
        if (v,c) == (self.viewport,self.camera) { return self.rows.clone(); }
        let ratio = c.world_size() / self.camera.world_size();
        let (ox,oy) = self.camera.world_position();
        let (nx,ny) = c.world_position();
        let dx = (ox-nx)*c.world_size() + v.w/2.0 - self.viewport.w/2.0*ratio;
        let dy = (oy-ny)*c.world_size() + v.h/2.0 - self.viewport.h/2.0*ratio;
        self.rows.iter().filter_map(|row| {
            let (x,y,w,h) = (f64::from(row.left),f64::from(row.top),f64::from(row.tile_width),f64::from(row.tile_height));
            let (left,top,width,height) = if fixed_size {
                ((x+w/2.0)*ratio+dx-w/2.0, (y+h/2.0)*ratio+dy-h/2.0, w,h)
            } else {
                (x*ratio+dx, y*ratio+dy, w*ratio,h*ratio)
            };
            if left+width<=0.0 || top+height<=0.0 || left>=v.w || top>=v.h { return None; }
            Some(DesktopTile { left:left as f32, top:top as f32, tile_width:width as f32,
                tile_height:height as f32, picture:row.picture.clone() })
        }).collect()
    }
}

pub(crate) fn replace_rows(model: &VecModel<DesktopTile>, rows: Vec<DesktopTile>) {
    if model.row_count()==rows.len() {
        for (i,row) in rows.into_iter().enumerate() { model.set_row_data(i,row); }
    } else { model.set_vec(rows); }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(x:f32,y:f32,w:f32,h:f32)->DesktopTile {
        DesktopTile { left:x,top:y,tile_width:w,tile_height:h,picture:Default::default() }
    }

    #[test]
    fn held_rows_follow_pan_zoom_and_resize_from_original_view() {
        let v=Viewport::new(800.0,600.0,1.0).unwrap();
        let c=Camera::from_lat_lon(55.0,59.0,13.0).unwrap();
        let snapshot=ViewRows::new(v,c,vec![row(350.0,250.0,100.0,100.0)]);
        let mut next=c;
        next.pan_by(20.0,-10.0);
        let pan=snapshot.reproject(v,next,false);
        assert_eq!((pan[0].left,pan[0].top),(370.0,240.0));
        let mut zoom=c;
        zoom.zoom+=1.0;
        let wide=Viewport::new(1000.0,800.0,2.0).unwrap();
        let raster=snapshot.reproject(wide,zoom,false);
        assert_eq!((raster[0].left,raster[0].top,raster[0].tile_width,raster[0].tile_height),(400.0,300.0,200.0,200.0));
        let marker=snapshot.reproject(wide,zoom,true);
        assert_eq!((marker[0].left,marker[0].top,marker[0].tile_width,marker[0].tile_height),(450.0,350.0,100.0,100.0));
        assert_eq!(snapshot.reproject(v,c,false)[0].left,350.0);
        next.pan_by(10000.0,0.0);
        assert!(snapshot.reproject(v,next,false).is_empty());
    }
}
