//! GUI-independent coordinate and live-session search.
use crate::map::{lonlat_of, merc_of};
use std::time::Duration;

pub mod session_objects;

pub const MIN_CHARS: usize = 2;
pub const MAX_CHARS: usize = 256;
pub const MAX_RESULTS: usize = 100;
pub const DEBOUNCE: Duration = Duration::from_millis(150);
pub const MARKER_TIME: Duration = Duration::from_secs(5);

pub fn sufficient(query: &str) -> bool { query.trim().chars().take(MIN_CHARS).count() >= MIN_CHARS }

/// A complete coordinate query is a single virtual result, not a waypoint
/// or a session edit. Keep the unrounded geographic coordinates for clicks.
#[derive(Debug, Clone, Copy)]
pub struct CoordinateHit {
    pub lat: f64,
    pub lon: f64,
    pub distance_metres: Option<f64>,
}

impl CoordinateHit {
    pub fn from_query(query:&str, grid:Option<&grid::Grid>, declination:f64, center:(f64,f64)) -> Option<Self> {
        let (lat,lon)=crate::coordinates::parse_search_coords(query,grid,declination)?;
        let (center_lon,center_lat)=lonlat_of(center.0,center.1);
        let distance=crate::domain::haversine_m(center_lat,center_lon,lat,lon);
        let distance_metres=(center.0.is_finite() && center.1.is_finite() && distance.is_finite())
            .then_some(distance);
        Some(Self {lat,lon,distance_metres})
    }

    pub fn label(&self)->String {
        coord::format_pair(self.lat,self.lon,coord::CoordFormat::Decimal)
    }

    pub fn target(&self)->Option<(f64,f64)> {
        // Do not silently clamp a valid polar coordinate to another place.
        // The map's Web Mercator domain cannot display it exactly.
        if self.lat.abs()>85.05112878 {return None;}
        let (x,y)=merc_of(self.lon,self.lat);
        (x.is_finite() && y.is_finite()).then_some((x,y))
    }
}

/// Shared by IMG envelopes and real session geometry, without changing
/// the existing sidebar FitTrackToScreen action or its selection semantics.
pub fn fit_projected([w,s,e,n]:[f64;4],viewport:(f64,f64))->Option<(f64,f64,f64)> {
    if ![w,s,e,n].iter().all(|v|v.is_finite()) || w>e || s>n || (w==e && s==n)
        || !viewport.0.is_finite() || !viewport.1.is_finite()
        || viewport.0<=0.0 || viewport.1<=0.0 {return None;}
    let width=viewport.0; let height=viewport.1;
    let margin=40.0_f64.min(width.min(height)*0.15);
    let scale=((e-w)/(width-2.0*margin)).max((n-s)/(height-2.0*margin)).max(0.1);
    let (x,y)=((w+e)*0.5,(s+n)*0.5);
    (x.is_finite() && y.is_finite() && scale.is_finite()).then_some((x,y,scale))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coordinate_result_keeps_precision_and_uses_geographic_distance() {
        let center=merc_of(83.0,54.0);
        let hit=CoordinateHit::from_query("54.123456789, 83.0",None,0.0,center).unwrap();
        assert_eq!(hit.label(),"54.123457  83.000000");
        assert_eq!(hit.lat,54.123456789);
        let (x,y)=hit.target().unwrap();
        let (lon,lat)=lonlat_of(x,y);
        assert!((lat-hit.lat).abs()<1e-10 && (lon-hit.lon).abs()<1e-10);
        let expected=6_371_000.0*0.123456789_f64.to_radians();
        assert!((hit.distance_metres.unwrap()-expected).abs()<1e-6);
        let same=CoordinateHit::from_query("54 83",None,0.0,center).unwrap();
        assert!(same.distance_metres.unwrap()<1e-6);
        let polar=CoordinateHit::from_query("90 -180",None,0.0,center).unwrap();
        assert_eq!(polar.label(),"90.000000  -180.000000");
        assert!(polar.target().is_none());
        assert!(polar.distance_metres.is_some());
        assert!(CoordinateHit::from_query("91 82",None,0.0,center).is_none());
    }

}
