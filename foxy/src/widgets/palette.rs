use std::path::PathBuf;

pub fn load_palette() -> Vec<[u8; 3]> {
    let path = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("foxy")
        .join("palette.json");

    if let Ok(content) = std::fs::read_to_string(&path) {
        if let Ok(arr) = serde_json::from_str::<Vec<[u8; 3]>>(&content) {
            return arr;
        }
    }

    let default = vec![
        [255, 0, 0],
        [0, 0, 255],
        [0, 128, 0],
        [255, 255, 255],
        [0, 255, 255],
        [255, 255, 0],
        [255, 0, 255],
        [0, 255, 0],
        [0, 0, 0],
    ];

    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(&path, serde_json::to_string_pretty(&default).unwrap_or_default());

    default
}

use foxy_core::track_style::{EXTENDED_TRACK_PALETTE as EXTENDED_PALETTE, ordinary_track_colors};

pub fn get_extended_palette() -> Vec<[u8; 3]> {
    EXTENDED_PALETTE.to_vec()
}

#[cfg(test)]
mod tests {
    use super::get_extended_palette;

    #[test]
    fn expanded_palette_has_six_rows_of_ten_without_removed_colors() {
        let colors = get_extended_palette();
        assert_eq!(colors.len(), 60);
        assert_eq!(colors.chunks(10).count(), 6);
        for removed in [[255, 255, 255], [0, 0, 0], [15, 20, 35], [5, 5, 20]] {
            assert!(!colors.contains(&removed), "unexpected color: {removed:?}");
        }
    }
}

/// Ordinary tracks must not consume colors reserved for special callsigns.
pub(crate) fn random_track_color(palette: &[[u8; 3]]) -> [u8; 3] {
    use ring::rand::{SecureRandom, SystemRandom};
    let colors = ordinary_track_colors(palette);
    if colors.is_empty() { return [255, 0, 0]; }
    let mut bytes = [0; 8];
    if SystemRandom::new().fill(&mut bytes).is_err() { return [255, 0, 0]; }
    colors[(u64::from_ne_bytes(bytes) % colors.len() as u64) as usize]
}

#[cfg(test)]
#[test]
fn drawn_tracks_use_only_allowed_palette_colors() {
    for _ in 0..100 {
        let color = random_track_color(&[]);
        assert!(!crate::util::coords::exclusive_track_color(color));
        assert!(EXTENDED_PALETTE.contains(&color) || color == [255, 0, 0]);
    }
}
