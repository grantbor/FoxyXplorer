//! Shared automatic/manual grid colors for both desktop clients.

/// Resolve the grid color from the current base map, without changing the
/// user's saved manual color. Unrecognized local maps use the Topo default.
pub fn effective_grid_color(
    manual: bool,
    chosen: [u8; 3],
    online: Option<crate::online_tiles::BasemapSource>,
    local_name: Option<&str>,
) -> [u8; 3] {
    if manual { return chosen; }
    if is_satellite_basemap(online, local_name) { [255, 255, 255] } else { [255, 0, 0] }
}

/// Shared map classification; independent of the manual grid color.
pub fn is_satellite_basemap(
    online: Option<crate::online_tiles::BasemapSource>, local_name: Option<&str>,
) -> bool {
    use crate::online_tiles::BasemapSource;
    match online {
        Some(BasemapSource::Osm | BasemapSource::OpenTopoMap) => false,
        Some(BasemapSource::Sentinel2 | BasemapSource::Esri) => true,
        None => local_name.is_some_and(|name| {
            name.split(|c: char| !c.is_ascii_alphanumeric())
                .any(|part| part.to_ascii_lowercase().starts_with("satel"))
        }),
    }
}

#[cfg(test)]
mod grid_color_tests {
    use super::effective_grid_color;
    use crate::online_tiles::BasemapSource;

    #[test]
    fn automatic_colors_follow_online_source() {
        let chosen = [12, 34, 56];
        assert_eq!(effective_grid_color(false, chosen, Some(BasemapSource::Osm), None), [255, 0, 0]);
        assert_eq!(effective_grid_color(false, chosen, Some(BasemapSource::OpenTopoMap), None), [255, 0, 0]);
        for source in [BasemapSource::Sentinel2, BasemapSource::Esri] {
            assert_eq!(effective_grid_color(false, chosen, Some(source), None), [255, 255, 255]);
        }
    }

    #[test]
    fn automatic_colors_follow_kit_map_name() {
        let chosen = [12, 34, 56];
        for name in ["Topo", "500m_Topo", "Unknown"] {
            assert_eq!(effective_grid_color(false, chosen, None, Some(name)), [255, 0, 0]);
        }
        for name in ["Satel", "Satell", "500m_SATELL", "Satellite"] {
            assert_eq!(effective_grid_color(false, chosen, None, Some(name)), [255, 255, 255]);
        }
    }

    #[test]
    fn manual_color_overrides_every_map_and_survives_auto_mode() {
        let chosen = [12, 34, 56];
        for source in [None, Some(BasemapSource::Osm), Some(BasemapSource::OpenTopoMap), Some(BasemapSource::Sentinel2), Some(BasemapSource::Esri)] {
            assert_eq!(effective_grid_color(true, chosen, source, Some("Satell")), chosen);
        }
        assert_eq!(effective_grid_color(false, chosen, None, Some("Satell")), [255, 255, 255]);
        assert_eq!(effective_grid_color(true, chosen, None, Some("Satell")), chosen);
    }
}
