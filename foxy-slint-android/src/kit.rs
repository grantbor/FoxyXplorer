//! Local kit preparation uses the production OZF, reference GPX and Wiki parsers.
use crate::{
    AndroidWindow, GridLabel, WikiLabel,
    desktop_ozf::LocalCache,
    map::{Camera, Viewport},
    map_grid::PreparedGrid,
};
use foxy_core::{
    map::{self, merc_of},
    session::{KitOverlays, WikiPoint, replace_kit_overlays},
    waypoint_label,
};
use foxy_services::local_kit::{self, LocalKit};
use slint::{Color, ModelRc, SharedString, VecModel};
use std::{fs, io::{self, BufReader, Write}, path::Path, rc::Rc};

const OVERLAYS_FILE: &str = "mobile-session-overlays.msgpack";
const MAX_OVERLAYS_BYTES: u64 = 512 * 1024 * 1024;

pub struct Candidate {
    kit: LocalKit,
    wiki: Vec<WikiPoint>,
    warning: String,
    grid_file: Option<String>,
    saved_overlays: Option<KitOverlays>,
}

impl Candidate {
    pub fn save_overlays(root: &Path, overlays: Option<&KitOverlays>) -> Result<(), String> {
        let path = root.join(OVERLAYS_FILE);
        if let Some(overlays) = overlays {
            let mut file = tempfile::NamedTempFile::new_in(root).map_err(|e| e.to_string())?;
            rmp_serde::encode::write_named(&mut file, overlays).map_err(|e| e.to_string())?;
            file.flush().map_err(|e| e.to_string())?;
            if file.as_file().metadata().map_err(|e| e.to_string())?.len() > MAX_OVERLAYS_BYTES {
                return Err("Слишком большой слой сессии".into());
            }
            file.as_file().sync_all().map_err(|e| e.to_string())?;
            file.persist(path).map_err(|e| e.to_string())?;
        } else if let Err(e) = fs::remove_file(path) {
            if e.kind() != io::ErrorKind::NotFound { return Err(e.to_string()); }
        }
        Ok(())
    }

    fn load_overlays(root: &Path) -> Result<Option<KitOverlays>, String> {
        let file = match fs::File::open(root.join(OVERLAYS_FILE)) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        if file.metadata().map_err(|e| e.to_string())?.len() > MAX_OVERLAYS_BYTES {
            return Err("Слишком большой слой сессии".into());
        }
        rmp_serde::from_read(BufReader::new(file)).map(Some).map_err(|e| e.to_string())
    }

    pub fn read(path: &Path) -> Result<Self, String> {
        if !local_kit::looks_like_map_kit(path) {
            return Err("В выбранной папке нет комплекта (карты или 10-Tracks)".into());
        }
        let kit = local_kit::read_kit_prefer_points(path).map_err(|e| format!("{e:?}"))?;
        for note in &kit.notes {
            eprintln!("[android-kit] {note:?}");
        }
        let mut warning = if kit.layers.is_empty() && kit.grid.is_none() {
            // An intentional empty work kit needs no reference grid.
            String::new()
        } else if kit.grid.is_none() {
            "В комплекте нет сетки GPX".to_owned()
        } else {
            String::new()
        };
        let wiki = foxy_services::wiki::load_for_kit(path, &kit).unwrap_or_else(|e| {
            eprintln!("[android-kit] Wiki: {e}");
            if !warning.is_empty() {
                warning.push_str(" · ");
            }
            warning.push_str("Ошибка чтения Wiki");
            Vec::new()
        });
        // The shared loader already requires the 10-Tracks marker for
        // a mapless kit and rejects unreadable/broken map kits.
        let grid_file = kit
            .grid_member
            .as_ref()
            .and_then(|p| p.file_name())
            .or_else(|| {
                kit.grid_source
                    .as_ref()
                    .filter(|p| p.parent() == Some(path.join("10-Tracks").as_path()))
                    .and_then(|p| p.file_name())
            })
            .map(|name| name.to_string_lossy().into_owned());
        Ok(Self {
            kit,
            wiki,
            warning,
            grid_file,
            saved_overlays: Self::load_overlays(path)?,
        })
    }

    pub fn install(self) -> Result<Kit, String> {
        let Self {
            kit,
            wiki,
            mut warning,
            grid_file,
            saved_overlays,
        } = self;
        let (cache, names) = if kit.layers.is_empty() {
            (None, Vec::new())
        } else {
            let count = kit.layers.len();
            match LocalCache::new(kit.layers) {
                Ok((cache, names)) => {
                    if names.len() != count {
                        if !warning.is_empty() {
                            warning.push_str(" · ");
                        }
                        warning.push_str("Некоторые карты недоступны");
                    }
                    (Some(cache), names)
                }
                Err(e) => return Err(e.to_string()),
            }
        };
        let grid_source = kit.grid_source;
        let source_grid = kit.grid.as_ref().map(|(g, _)| g.clone());
        let mut grid = None;
        let mut lines = Vec::new();
        let mut display_wiki = Vec::new();
        let retain = saved_overlays.is_some();
        if let Some(saved) = saved_overlays {
            saved.install(&mut grid, &mut lines, &mut display_wiki);
        }
        replace_kit_overlays(&mut grid, &mut lines, &mut display_wiki, retain, kit.grid, wiki);
        let overlays = KitOverlays::capture(grid.as_ref(), &lines, &display_wiki);
        let grid = grid.map(|g| PreparedGrid::from_data((g, lines)));
        let wiki = display_wiki;
        eprintln!(
            "[android-kit] maps={} grid={} wiki={}",
            names.len(),
            grid.as_ref()
                .and_then(|g| g.source.as_ref())
                .map_or(0, |g| g.nodes.len()),
            wiki.len()
        );
        Ok(Kit {
            cache,
            names,
            grid,
            grid_file,
            grid_source,
            source_grid,
            overlays,
            wiki,
            warning,
            previous: None,
        })
    }
}

pub struct Kit {
    pub cache: Option<LocalCache>,
    pub names: Vec<String>,
    grid: Option<PreparedGrid>,
    pub grid_file: Option<String>,
    pub grid_source: Option<std::path::PathBuf>,
    source_grid: Option<grid::Grid>,
    overlays: KitOverlays,
    wiki: Vec<WikiPoint>,
    pub warning: String,
    previous: Option<(Viewport, Camera, Option<usize>)>,
}

fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    Rc::new(VecModel::from(rows)).into()
}

impl Kit {
    pub fn has_grid(&self) -> bool {
        self.grid.is_some()
    }

    pub fn wiki_points(&self) -> &[WikiPoint] { &self.wiki }

    pub fn has_wiki(&self) -> bool {
        !self.wiki.is_empty()
    }

    pub fn source_grid(&self) -> Option<&grid::Grid> {
        self.source_grid.as_ref()
    }

    pub fn display_grid(&self) -> Option<&grid::Grid> {
        self.grid.as_ref()?.source.as_ref()
    }

    pub fn capture_overlays(&self) -> KitOverlays {
        self.overlays.clone()
    }

    pub fn fit(&self, v: Viewport) -> Option<Camera> {
        self.cache
            .as_ref()
            .and_then(|c| c.fit_camera(0, v))
            .or_else(|| {
                let grid = self.grid.as_ref()?.source.as_ref()?;
                let points = grid
                    .nodes
                    .iter()
                    .filter(|n| Camera::from_lat_lon(n.lat, n.lon, 0.0).is_some())
                    .map(|n| merc_of(n.lon, n.lat));
                let mut xyz = map::fit_mercator_points(points, (v.w, v.h))?.to_xyz()?;
                xyz.x = xyz.x.clamp(0.0, 1.0);
                xyz.y = xyz.y.clamp(0.0, 1.0);
                xyz.zoom = xyz.zoom.min(16.0);
                Camera::from_xyz_clamped_zoom(xyz)
            })
    }

    pub fn update_overlays(
        &mut self,
        ui: &AndroidWindow,
        v: Viewport,
        c: Camera,
        layer: Option<usize>,
    ) {
        if self.previous == Some((v, c, layer)) {
            return;
        }
        self.previous = Some((v, c, layer));
        let Some(view) = c.to_mercator() else {
            return;
        };
        let [r, g, b] = foxy_services::grid_style::effective_grid_color(
            false,
            [255, 0, 0],
            None,
            layer.and_then(|i| self.cache.as_ref()?.grid_name(i as i32)),
        );
        ui.set_grid_color(Color::from_rgb_u8(r, g, b));
        let (lines, nodes, labels) = self
            .grid
            .as_ref()
            .map(|g| g.render(v, view, true))
            .unwrap_or_default();
        ui.set_grid_lines(lines.into());
        ui.set_grid_nodes(nodes.into());
        ui.set_grid_labels(model::<GridLabel>(labels));
        let rows = self
            .wiki
            .iter()
            .filter_map(|p| {
                let (x, y) = view.mercator_to_screen((v.w, v.h), merc_of(p.lon, p.lat));
                if !waypoint_label::candidate_in_view((x, y), (v.w, v.h), p.name.chars().count()) {
                    return None;
                }
                Some(WikiLabel {
                    anchor_x: x as f32,
                    anchor_y: y as f32,
                    name: SharedString::from(p.name.as_str()),
                })
            })
            .collect();
        ui.set_wiki_labels(model(rows));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detached_kit_restores_embedded_grid_and_wiki() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("10-Tracks")).unwrap();
        let grid = grid::Grid { nodes: vec![grid::Node { name: "A1".into(), lat: 55.0, lon: 83.0 }] };
        let wiki = vec![WikiPoint { name: "Wiki".into(), lat: 55.0, lon: 83.0 }];
        let overlays = KitOverlays::capture(Some(&grid), &[], &wiki);
        Candidate::save_overlays(dir.path(), Some(&overlays)).unwrap();
        let kit = Candidate::read(dir.path()).unwrap().install().unwrap();
        assert!(kit.has_grid() && kit.has_wiki());
        assert!(kit.source_grid().is_none());
        assert_eq!(kit.capture_overlays(), overlays);
    }

    #[test]
    fn empty_work_kit_opens_but_unrelated_directory_is_rejected() {
        let temp = tempfile::tempdir().unwrap();
        assert!(Candidate::read(temp.path()).is_err());
        std::fs::create_dir(temp.path().join("10-Tracks")).unwrap();
        let kit = Candidate::read(temp.path()).unwrap().install().unwrap();
        assert!(kit.cache.is_none());
        assert!(kit.source_grid().is_none());
        assert!(kit.fit(Viewport::new(800.0, 600.0, 1.0).unwrap()).is_none());
    }
}
