//! Mobile data snapshots use the same domain types and importer as desktop.
//! Android provides a private, short-lived copy of the explicitly chosen
//! source documents. No source directory is scanned during session restore.
use foxy_core::domain::{FileSource, Track, Waypoint, recompute_track_stats};
use foxy_render::scene::Geometry;
use crate::{map::{Camera, Viewport}, mobile_export::ObjectId};
use foxy_core::dismissed::Dismissed;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs,
    io::{BufReader, BufWriter, Write},
    path::{Path, PathBuf},
    sync::Arc,
};

const MAX_FILES: usize = 4096;
const MAX_POINTS: usize = 2_000_000;
const MAX_SOURCE_FILE: u64 = 64 * 1024 * 1024;
const MAX_SOURCE_BATCH: u64 = 256 * 1024 * 1024;
const MAX_SNAPSHOT: u64 = 512 * 1024 * 1024;
const SNAPSHOT: &str = "mobile-geodata.msgpack";

#[derive(Clone, Serialize, Deserialize)]
struct Imported {
    name: String,
    tracks: Vec<Track>,
    waypoints: Vec<Waypoint>,
    #[serde(default)]
    sync_stamp: Option<String>,
}

impl Imported {
    fn points(&self) -> usize {
        self.tracks
            .iter()
            .flat_map(|t| t.segments.iter())
            .fold(self.waypoints.len(), |n, s| {
                n.saturating_add(s.points.len())
            })
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Dataset {
    version: u32,
    files: Vec<Imported>,
    // Relative source name + ordinal, not the current list position.
    // Old snapshots deserialize with no dismissals and no reserved floor.
    #[serde(default)]
    dismissed: Dismissed,
    #[serde(default)]
    next_id_floor: u64,
}

impl Default for Dataset {
    fn default() -> Self {
        Self {
            version: 1,
            files: Vec::new(),
            dismissed: Dismissed::default(),
            next_id_floor: 0,
        }
    }
}

fn safe_component(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\\', '\0'])
}

const MAX_FOLDER_DEPTH: usize = 32;
const MAX_RELATIVE_BYTES: usize = 3072;

// The relative path below 10-Tracks records provenance, not object identity.
// Multiple manual imports may use the same path. A FoxySync receiver slot
// is unique by path. Old snapshots use the same schema.
fn supported_relative(name: &str) -> bool {
    if name.len() > MAX_RELATIVE_BYTES {
        return false;
    }
    let mut parts = name.split('/');
    let count = parts.clone().count();
    if count > MAX_FOLDER_DEPTH + 1 || !parts.clone().all(safe_component) {
        return false;
    }
    parts.next_back().is_some_and(|file| {
        Path::new(file)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| {
                matches!(
                    e.to_ascii_lowercase().as_str(),
                    "gpx" | "plt" | "wpt" | "kml" | "klm" | "fit" | "trk" | "ms"
                )
            })
    })
}

impl Dataset {
    /// Common file owns the actual domain objects, not mobile import groups
    /// or SAF receipts. Preserve logical source ordinals and dismissals.
    pub(crate) fn export_session(&self, out: &mut foxy_core::session::Session) -> Result<(), String> {
        self.validate()?;
        out.next_id = self.next_id()?;
        for file in &self.files {
            let path = Path::new(&file.name);
            let mut slot = 0;
            for track in &file.tracks {
                if file.sync_stamp.is_some() {
                    while self.dismissed.track_hidden(path, slot) { slot += 1; }
                    out.sync_track_slots.insert(track.id, slot); slot += 1;
                }
                out.tracks.push(Arc::new(track.clone()));
            }
            let mut slot = 0;
            for point in &file.waypoints {
                if file.sync_stamp.is_some() {
                    while self.dismissed.waypoint_hidden(path, slot) { slot += 1; }
                    out.sync_waypoint_slots.insert(point.id, slot); slot += 1;
                }
                out.waypoints.push(Arc::new(point.clone()));
            }
        }
        for (path, slots) in &self.dismissed.tracks {
            out.sync_dismissed.tracks.insert(Path::new("10-Tracks").join(path), slots.clone());
        }
        for (path, slots) in &self.dismissed.waypoints {
            out.sync_dismissed.waypoints.insert(Path::new("10-Tracks").join(path), slots.clone());
        }
        Ok(())
    }

    pub(crate) fn import_session(s: &foxy_core::session::Session) -> Result<Self, String> {
        use foxy_core::session::relative_source;
        let mut data = Self::default();
        let mut ids = HashSet::new();
        let max = s.tracks.iter().map(|t| t.id).chain(s.waypoints.iter().map(|w| w.id)).max().unwrap_or(0);
        let mut next = max.checked_add(1).ok_or("Исчерпан диапазон идентификаторов")?.max(s.next_id).max(1);
        if next >= u64::MAX - MAX_POINTS as u64 { return Err("Исчерпан диапазон идентификаторов".into()); }
        let mut claim = |id: u64| -> Result<u64, String> {
            if !ids.insert(id) { return Err("Повторяющийся идентификатор объекта".into()); }
            if id != 0 { return Ok(id); }
            let assigned = next; next += 1; Ok(assigned)
        };
        // A receipt stamp is private. A restored managed group must be
        // checked again against the actual local receipt before refreshing.
        for (p, slots) in &s.sync_dismissed.tracks {
            if let Some(name) = relative_source(p).filter(|n| supported_relative(n)) {
                data.dismissed.tracks.entry(name.into()).or_default().extend(slots);
            }
        }
        for (p, slots) in &s.sync_dismissed.waypoints {
            if let Some(name) = relative_source(p).filter(|n| supported_relative(n)) {
                data.dismissed.waypoints.entry(name.into()).or_default().extend(slots);
            }
        }
        fn group(source: &FileSource, has_slot: bool, fallback: &str) -> (String, bool) {
            let path = match source { FileSource::New => return (fallback.into(), false),
                FileSource::File { path, .. } | FileSource::Synced { path } => path };
            let name = relative_source(path).filter(|n| supported_relative(n));
            let managed = name.is_some() && has_slot && matches!(source, FileSource::Synced { .. });
            (name.unwrap_or_else(|| fallback.into()), managed)
        }
        let mut by_group = std::collections::HashMap::<(String, bool), usize>::new();
        let mut track_slots = std::collections::HashMap::new();
        let mut point_slots = std::collections::HashMap::new();
        let mut slot_for = |name: String, managed: bool, files: &mut Vec<Imported>| -> Result<usize, String> {
            if let Some(i) = by_group.get(&(name.clone(), managed)) { return Ok(*i); }
            if files.len() >= MAX_FILES { return Err("Слишком много исходных файлов в сессии".into()); }
            let i = files.len(); by_group.insert((name.clone(), managed), i);
            files.push(Imported { name, tracks: Vec::new(), waypoints: Vec::new(),
                sync_stamp: managed.then(|| "restored".into()) }); Ok(i)
        };
        for t in &s.tracks {
            let slot = s.sync_track_slots.get(&t.id).copied();
            let (name, managed) = group(&t.source, slot.is_some(), "session.plt");
            let i = slot_for(name, managed, &mut data.files)?;
            let mut t = t.as_ref().clone(); t.id = claim(t.id)?;
            if managed { track_slots.insert(t.id, slot.unwrap()); }
            else if matches!(&t.source, FileSource::Synced { .. }) { t.source = FileSource::File { path: data.files[i].name.clone().into(), read_only: true }; }
            data.files[i].tracks.push(t);
        }
        for w in &s.waypoints {
            let slot = s.sync_waypoint_slots.get(&w.id).copied();
            let (name, managed) = group(&w.source, slot.is_some(), "session.wpt");
            let i = slot_for(name, managed, &mut data.files)?;
            let mut w = w.as_ref().clone(); w.id = claim(w.id)?;
            if managed { point_slots.insert(w.id, slot.unwrap()); }
            else if matches!(&w.source, FileSource::Synced { .. }) { w.source = FileSource::File { path: data.files[i].name.clone().into(), read_only: true }; }
            data.files[i].waypoints.push(w);
        }
        // Mobile represents slots by order + dismissals. If a desktop
        // receipt has holes not represented by dismissals, keep its objects
        // as ordinary read-only imports, never match them to the wrong receipt.
        for file in &mut data.files {
            if file.sync_stamp.is_none() { continue; }
            file.tracks.sort_by_key(|t| track_slots[&t.id]);
            file.waypoints.sort_by_key(|w| point_slots[&w.id]);
            let path = Path::new(&file.name);
            let ordinals_match = |slots: Vec<usize>, hidden: &dyn Fn(usize) -> bool| {
                let mut ordinal = 0;
                for slot in slots {
                    while hidden(ordinal) { ordinal += 1; }
                    if slot != ordinal { return false; }
                    ordinal += 1;
                }
                true
            };
            let complete = ordinals_match(file.tracks.iter().map(|t| track_slots[&t.id]).collect(),
                &|i| data.dismissed.track_hidden(path, i))
                && ordinals_match(file.waypoints.iter().map(|w| point_slots[&w.id]).collect(),
                    &|i| data.dismissed.waypoint_hidden(path, i));
            if !complete {
                eprintln!("[android-session] detached ambiguous FoxySync group: {}", file.name);
                file.sync_stamp = None;
            }
        }
        data.next_id_floor = next;
        data.validate()?;
        data.refresh_restored();
        Ok(data)
    }

    pub fn counts(&self) -> (usize, usize, usize) {
        (
            self.files.len(),
            self.files.iter().map(|f| f.tracks.len()).sum(),
            self.files.iter().map(|f| f.waypoints.len()).sum(),
        )
    }

    pub fn tracks(&self) -> impl Iterator<Item = &Track> {
        self.files.iter().flat_map(|f| &f.tracks)
    }

    pub fn waypoints(&self) -> impl Iterator<Item = &Waypoint> {
        self.files.iter().flat_map(|f| &f.waypoints)
    }

    /// Fit tracks and mixed groups, but preserve zoom for a single waypoint.
    /// Selection and visibility are not modified.
    pub fn center_objects(&self, ids: &[ObjectId], current: Camera, v: Viewport) -> Option<Camera> {
        if let [ObjectId::Waypoint(id)] = ids {
            let w = self.waypoints().find(|w| w.id == *id)?;
            return Camera::from_lat_lon(w.lat, w.lon, current.zoom);
        }
        let targets: HashSet<_> = ids.iter().copied().collect();
        let tracks = self.tracks().filter(|t| targets.contains(&ObjectId::Track(t.id)))
            .flat_map(|t| t.segments.iter()).flat_map(|s| s.points.iter())
            .map(|p| (p.lat, p.lon));
        let points = self.waypoints().filter(|w| targets.contains(&ObjectId::Waypoint(w.id)))
            .map(|w| (w.lat, w.lon));
        let projected = tracks.chain(points)
            .filter(|&(lat, lon)| Camera::from_lat_lon(lat, lon, 0.0).is_some())
            .map(|(lat, lon)| foxy_core::map::merc_of(lon, lat));
        let mut xyz = foxy_core::map::fit_mercator_points(projected, (v.w, v.h))?.to_xyz()?;
        xyz.x = xyz.x.clamp(0.0, 1.0);
        xyz.y = xyz.y.clamp(0.0, 1.0);
        Camera::from_xyz_clamped_zoom(xyz)
    }

    /// Like desktop Undo, retain only local data in history. Live FoxySync
    /// ownership, file revisions and permanent dismissals are not rolled back.
    pub(crate) fn history_snapshot(&self) -> Self {
        Self {
            version: self.version,
            files: self.files.iter().filter(|f| f.sync_stamp.is_none()).cloned().collect(),
            dismissed: Dismissed::default(),
            next_id_floor: self.next_id_floor,
        }
    }

    pub(crate) fn local_history_changed(&self, other: &Self) -> bool {
        fn same_track(a: &Track, b: &Track) -> bool {
            if a.id != b.id || a.name != b.name || a.color != b.color ||
                a.props != b.props || a.area != b.area || a.source != b.source ||
                a.needs_simplification != b.needs_simplification || a.visible != b.visible {
                return false;
            }
            if a.segments.identity() == b.segments.identity() { return true; }
            a.segments.len() == b.segments.len() &&
                a.segments.iter().zip(b.segments.iter()).all(|(a,b)| {
                    a.points.len() == b.points.len() &&
                    a.points.iter().zip(&b.points).all(|(a,b)| {
                        a.lon.to_bits() == b.lon.to_bits() && a.lat.to_bits() == b.lat.to_bits() &&
                        a.ele.map(f64::to_bits) == b.ele.map(f64::to_bits) &&
                        a.time.map(f64::to_bits) == b.time.map(f64::to_bits) &&
                        a.hdop.map(f64::to_bits) == b.hdop.map(f64::to_bits) &&
                        a.speed_m_s.map(f64::to_bits) == b.speed_m_s.map(f64::to_bits)
                    })
                })
        }
        let mut a = self.files.iter().filter(|f| f.sync_stamp.is_none());
        let mut b = other.files.iter().filter(|f| f.sync_stamp.is_none());
        loop {
            match (a.next(), b.next()) {
                (None,None) => return false,
                (Some(a),Some(b)) if a.name == b.name && a.waypoints == b.waypoints &&
                    a.tracks.len() == b.tracks.len() &&
                    a.tracks.iter().zip(&b.tracks).all(|(a,b)| same_track(a,b)) => {},
                _ => return true,
            }
        }
    }

    /// Restore the historical manual import groups while keeping today's
    /// managed receiver slots, dismissals and monotonic identity allocator.
    pub(crate) fn restore_history(&self, mut snapshot: Self) -> Result<Self,String> {
        snapshot.dismissed = self.dismissed.clone();
        let mut next = self.next_id()?.max(snapshot.next_id()?);
        let track_eyes: std::collections::HashMap<_,_> =
            self.files.iter().filter(|f| f.sync_stamp.is_none())
                .flat_map(|f| f.tracks.iter().map(|t| (t.id,t.visible))).collect();
        let point_eyes: std::collections::HashMap<_,_> =
            self.files.iter().filter(|f| f.sync_stamp.is_none())
                .flat_map(|f| f.waypoints.iter().map(|w| (w.id,w.visible))).collect();
        let mut occupied: HashSet<_> = self.files.iter().filter(|f| f.sync_stamp.is_some())
            .flat_map(|f| f.tracks.iter().map(|t| t.id).chain(f.waypoints.iter().map(|w| w.id)))
            .collect();
        let mut claim = |id: &mut u64| -> Result<(),String> {
            if !occupied.insert(*id) {
                *id = next;
                next = next.checked_add(1).ok_or("Исчерпан диапазон идентификаторов")?;
                occupied.insert(*id);
            }
            Ok(())
        };
        for file in &mut snapshot.files {
            for track in &mut file.tracks {
                if let Some(&visible) = track_eyes.get(&track.id) { track.visible = visible; }
                claim(&mut track.id)?;
            }
            for point in &mut file.waypoints {
                if let Some(&visible) = point_eyes.get(&point.id) { point.visible = visible; }
                claim(&mut point.id)?;
            }
        }
        snapshot.next_id_floor = next;
        snapshot.files.extend(self.files.iter().filter(|f| f.sync_stamp.is_some()).cloned());
        snapshot.validate()?;
        snapshot.next_id()?;
        Ok(snapshot)
    }

    pub(crate) fn protected_wpt_destination(&self, relative: &str) -> bool {
        let same = |name: &str| name.to_lowercase() == relative.to_lowercase();
        self.files.iter().any(|f| f.sync_stamp.is_some() && same(&f.name)) ||
            self.dismissed.tracks.keys().chain(self.dismissed.waypoints.keys())
                .any(|path| path.to_str().is_some_and(|name| same(name)))
    }

    pub(crate) fn has_managed_objects(&self, ids: &[ObjectId]) -> bool {
        let ids: HashSet<_> = ids.iter().copied().collect();
        self.files.iter().filter(|f| f.sync_stamp.is_some()).any(|f|
            f.tracks.iter().any(|t| ids.contains(&ObjectId::Track(t.id))) ||
            f.waypoints.iter().any(|w| ids.contains(&ObjectId::Waypoint(w.id))))
    }

    /// Conservative retained-memory accounting. Track vertex storage is
    /// shared with the live dataset and other snapshots, so count it once.
    pub(crate) fn history_bytes(&self, buffers: &mut HashSet<usize>) -> usize {
        use std::mem::size_of;
        let mut total = size_of::<Self>();
        for file in &self.files {
            total = total.saturating_add(size_of::<Imported>() + file.name.capacity());
            for t in &file.tracks {
                total = total.saturating_add(size_of::<Track>() + t.name.capacity() +
                    t.props.description.capacity() + t.props.date_str.capacity() +
                    t.props.callsign.capacity() + t.props.suffix.capacity() +
                    match &t.source {
                        FileSource::File {path,..} | FileSource::Synced {path} => path.as_os_str().len(),
                        FileSource::New => 0,
                    });
                if buffers.insert(t.segments.identity() as usize) {
                    total = total.saturating_add(t.segments.allocated_bytes());
                }
            }
            for w in &file.waypoints {
                total = total.saturating_add(size_of::<Waypoint>() + w.name.capacity() +
                    [&w.symbol,&w.description,&w.category_code,&w.timezone_id].into_iter()
                        .filter_map(|s| s.as_ref()).map(String::capacity).sum::<usize>() +
                    match &w.source {
                        FileSource::File {path,..} | FileSource::Synced {path} => path.as_os_str().len(),
                        FileSource::New => 0,
                    });
            }
        }
        total
    }

    /// Remove session objects only; never unlink or rewrite a source file.
    /// Preserve the source ordinal of dismissed FoxySync objects across later
    /// revisions of the same file. Manual copies are independent.
    pub fn remove_objects(&mut self, ids: &[ObjectId]) -> Result<(usize, usize), String> {
        let targets: HashSet<_> = ids.iter().copied().collect();
        let floor = self.next_id()?;
        let (mut tracks, mut points) = (0, 0);
        let dismissed = &mut self.dismissed;
        for file in &mut self.files {
            let path = Path::new(&file.name);
            let synced = file.sync_stamp.is_some();
            let mut track_ordinals = 0usize..;
            file.tracks.retain(|t| {
                let ordinal = synced.then(|| track_ordinals.find(|&i| !dismissed.track_hidden(path, i)).unwrap());
                if !targets.contains(&ObjectId::Track(t.id)) { return true; }
                if let Some(i) = ordinal { dismissed.hide_track(path, i); }
                tracks += 1;
                false
            });
            let mut point_ordinals = 0usize..;
            file.waypoints.retain(|w| {
                let ordinal = synced.then(|| point_ordinals.find(|&i| !dismissed.waypoint_hidden(path, i)).unwrap());
                if !targets.contains(&ObjectId::Waypoint(w.id)) { return true; }
                if let Some(i) = ordinal { dismissed.hide_waypoint(path, i); }
                points += 1;
                false
            });
        }
        // Keep even empty receiver slots, to skip unchanged sync files and
        // keep dismissals; remove fully emptied manual imports.
        self.files.retain(|f| f.sync_stamp.is_some() || !f.tracks.is_empty() || !f.waypoints.is_empty());
        if tracks + points > 0 { self.next_id_floor = floor; }
        Ok((tracks, points))
    }

    /// A clone is a manual session object, never a second FoxySync slot.
    pub fn copy_track(&mut self, source_id: u64) -> Result<String, String> {
        let file = self.files.iter().find(|f| f.tracks.iter().any(|t| t.id == source_id))
            .ok_or("Трек не найден")?;
        let source = file.tracks.iter().find(|t| t.id == source_id).unwrap();
        let name = foxy_core::commands::unique_track_copy_name(
            &source.name, self.tracks().map(|t| t.name.as_str()), "копия");
        let copy = foxy_core::commands::independent_track_copy(source, self.next_id()?, name.clone());
        self.insert(Imported { name: file.name.clone(), tracks: vec![copy],
            waypoints: Vec::new(), sync_stamp: None })?;
        Ok(name)
    }

    /// A new drawing is independent of every imported file and receiver
    /// slot. Use the same ID allocator, bounds and snapshot as other objects.
    pub fn insert_drawing(&mut self, draft: &crate::mobile_drawing::Draft) -> Result<String, String> {
        let track = draft.build_track(self.next_id()?)?;
        let name = track.name.clone();
        self.insert(Imported { name: format!("drawing-{}.gpx", track.id),
            tracks: vec![track], waypoints: Vec::new(), sync_stamp: None })?;
        Ok(name)
    }

    /// Allocate a provisional ID, without consuming it or touching the live
    /// dataset. The property editor owns this draft until Apply.
    pub fn new_waypoint_draft(&self, lon: f64, lat: f64) -> Result<Waypoint, String> {
        if !(lat.abs() <= 90.0 && lon.abs() <= 180.0) {
            return Err("Некорректные координаты точки".into());
        }
        let id = self.next_id()?;
        Ok(foxy_core::domain::new_user_waypoint(id, format!("Новая точка {id}"), lon, lat))
    }

    /// Commit only a fresh local waypoint. Never replace an imported object
    /// or write to a source file. Reject a stale draft if its ID was reused.
    pub fn insert_new_waypoint(&mut self, point: Waypoint) -> Result<(), String> {
        if point.id != self.next_id()? || !matches!(&point.source, FileSource::New) {
            return Err("Устаревший черновик новой точки".into());
        }
        if !(point.lat.abs() <= 90.0 && point.lon.abs() <= 180.0) {
            return Err("Некорректные координаты точки".into());
        }
        self.insert(Imported { name: format!("waypoint-{}.wpt", point.id),
            tracks: Vec::new(), waypoints: vec![point], sync_stamp: None })
    }

    /// The projected WPT has its own identity and no backing document.
    pub fn project_point(&mut self, source_id: u64, azimuth: f64, distance: f64,
        declination: f64) -> Result<String, String> {
        let source = self.waypoints().find(|w| w.id == source_id).ok_or("Точка не найдена")?;
        let point = foxy_core::domain::project_waypoint(source, self.next_id()?, azimuth, distance, declination)
            .ok_or("Не удалось вычислить проекцию")?;
        let name = point.name.clone();
        self.insert(Imported { name: "projection.wpt".into(), tracks: Vec::new(),
            waypoints: vec![point], sync_stamp: None })?;
        Ok(name)
    }

    /// Point lists may inspect managed tracks but never an analytic Area.
    pub fn tracklist_source(&self, id: u64) -> Result<&Track, String> {
        self.tracks().find(|t| t.id == id && t.area.is_none())
            .ok_or_else(|| "Список точек недоступен для этой области".into())
    }

    pub fn convertible_area(&self, id: u64) -> bool {
        self.files.iter().any(|f| f.sync_stamp.is_none() && f.tracks.iter().any(|t|
            t.id == id && t.area.is_some() && !matches!(&t.source, FileSource::Synced { .. })))
    }

    pub fn convert_area(&mut self, id: u64) -> Result<(), String> {
        if !self.convertible_area(id) { return Err("Преобразование области недоступно".into()); }
        // Same as desktop: remove only AreaKind, retain ring, style and ID.
        self.track_mut(id).ok_or("Область не найдена")?.area = None;
        Ok(())
    }

    /// The order is the underlying track list, not the order of taps or
    /// the current grouped/filtered presentation. Retain the first ID.
    pub fn merge_tracks(&mut self, context: &[ObjectId]) -> Result<String, String> {
        let ids = self.processing_ids(context)?;
        let targets: HashSet<_> = ids.iter().copied().collect();
        if targets.len() != ids.len() || targets.len() < 2 { return Err("Выберите несколько треков".into()); }
        let merged = foxy_core::domain::merge_tracks_in_order(
            self.tracks().filter(|t| targets.contains(&t.id)))
            .ok_or("Не удалось объединить треки")?;
        let target = merged.id;
        let name = merged.name.clone();
        let floor = self.next_id()?;
        // Reserve removed IDs and never change other files/waypoints.
        for file in &mut self.files {
            file.tracks.retain(|t| t.id == target || !targets.contains(&t.id));
        }
        *self.track_mut(target).ok_or("Трек не найден")? = merged;
        self.files.retain(|f| f.sync_stamp.is_some() || !f.tracks.is_empty() || !f.waypoints.is_empty());
        self.next_id_floor = floor;
        self.validate()?;
        Ok(name)
    }

    pub fn split_segments(&mut self, id: u64) -> Result<usize, String> {
        let source = self.editable_line(id)?;
        let (parts, next) = foxy_core::domain::split_track_by_segments(source, self.next_id()?)
            .ok_or("Трек должен содержать несколько сегментов")?;
        let count = parts.len();
        let file = self.files.iter_mut().find(|f| f.tracks.iter().any(|t| t.id == id))
            .ok_or("Трек не найден")?;
        let index = file.tracks.iter().position(|t| t.id == id).ok_or("Трек не найден")?;
        file.tracks.splice(index..=index, parts);
        self.next_id_floor = next;
        self.validate()?;
        Ok(count)
    }

    /// Both the source marker and receiver slot must permit editing. Areas
    /// and ordinary tracks are eligible, never a FoxySync-managed source.
    pub fn geometry_source(&self, id: u64) -> Result<&Track, String> {
        let file = self.files.iter().find(|f| f.tracks.iter().any(|t| t.id == id))
            .ok_or("Трек не найден")?;
        let track = file.tracks.iter().find(|t| t.id == id).unwrap();
        if file.sync_stamp.is_some() || matches!(&track.source, FileSource::Synced { .. }) {
            return Err("Защищённый трек FoxySync: сначала создайте копию".into());
        }
        Ok(track)
    }

    pub fn replace_geometry(&mut self, source: &Track, candidate: Track) -> Result<(), String> {
        let current = self.geometry_source(source.id)?;
        if candidate.id != source.id || current.segments.identity() != source.segments.identity()
            || current.area != source.area {
            return Err("Геометрия объекта изменилась: повторите редактирование".into());
        }
        // Keep the receiver/manual import record and identity of the source.
        let current = self.track_mut(source.id).ok_or("Трек не найден")?;
        current.segments = candidate.segments;
        current.area = candidate.area;
        current.props.poly_type = candidate.props.poly_type;
        current.visible = candidate.visible;
        recompute_track_stats(current);
        self.validate()
    }

    /// Both the source marker and the receiver slot protect managed data.
    pub fn editable_line(&self, id: u64) -> Result<&Track, String> {
        let file = self.files.iter().find(|f| f.tracks.iter().any(|t| t.id == id))
            .ok_or("Трек не найден")?;
        let track = file.tracks.iter().find(|t| t.id == id).unwrap();
        if file.sync_stamp.is_some() || matches!(&track.source, FileSource::Synced { .. }) {
            return Err("Защищённый трек FoxySync: сначала создайте копию".into());
        }
        if track.area.is_some() { return Err("Требуется линейный трек".into()); }
        Ok(track)
    }

    pub fn processing_ids(&self, context: &[ObjectId]) -> Result<Vec<u64>, String> {
        if context.is_empty() { return Err("Выберите треки".into()); }
        let mut ids = Vec::with_capacity(context.len());
        for object in context {
            let ObjectId::Track(id) = *object else { return Err("Выберите только треки".into()); };
            self.editable_line(id)?;
            ids.push(id);
        }
        Ok(ids)
    }

    /// Validate the complete batch before changing any geometry.
    pub fn simplify_tracks(&mut self, ids: &[u64], tolerance_m: f64) -> Result<(usize, usize), String> {
        if ids.is_empty() || !(0.1..=10.0).contains(&tolerance_m) {
            return Err("Недопустимый допуск упрощения".into());
        }
        for &id in ids { self.editable_line(id)?; }
        let mut before = 0;
        let mut after = 0;
        for &id in ids {
            let track = self.track_mut(id).ok_or("Трек не найден")?;
            before += track.segments.iter().map(|s| s.points.len()).sum::<usize>();
            foxy_core::domain::simplify::simplify_track(track, tolerance_m);
            after += track.cached_points;
        }
        Ok((before, after))
    }

    pub fn track_mut(&mut self, id: u64) -> Option<&mut Track> {
        self.files.iter_mut().flat_map(|f| &mut f.tracks).find(|t| t.id == id)
    }

    pub fn waypoint_mut(&mut self, id: u64) -> Option<&mut Waypoint> {
        self.files.iter_mut().flat_map(|f| &mut f.waypoints).find(|w| w.id == id)
    }

    /// The visibility override is saved with the small session metadata.
    /// Geometry snapshots remain unchanged when an eye button is toggled.
    pub fn hidden_ids(&self) -> Vec<u64> {
        self.tracks()
            .filter(|t| !t.visible)
            .map(|t| t.id)
            .chain(self.waypoints().filter(|w| !w.visible).map(|w| w.id))
            .collect()
    }

    pub fn apply_hidden(&mut self, ids: &[u64]) {
        let hidden: HashSet<_> = ids.iter().copied().collect();
        for file in &mut self.files {
            for track in &mut file.tracks {
                track.visible = !hidden.contains(&track.id);
            }
            for point in &mut file.waypoints {
                point.visible = !hidden.contains(&point.id);
            }
        }
    }

    pub fn toggle_tracks(&mut self, belongs: impl Fn(&Track) -> bool) -> bool {
        let show = !self.tracks().filter(|t| belongs(t)).all(|t| t.visible);
        let mut changed = false;
        for track in self.files.iter_mut().flat_map(|f| &mut f.tracks) {
            if belongs(track) && track.visible != show {
                track.visible = show;
                changed = true;
            }
        }
        changed
    }

    pub fn toggle_waypoints(&mut self, belongs: impl Fn(&Waypoint) -> bool) -> bool {
        let show = !self.waypoints().filter(|w| belongs(w)).all(|w| w.visible);
        let mut changed = false;
        for point in self.files.iter_mut().flat_map(|f| &mut f.waypoints) {
            if belongs(point) && point.visible != show {
                point.visible = show;
                changed = true;
            }
        }
        changed
    }

    pub fn visible_tracks(&self) -> Vec<Arc<Track>> {
        self.tracks()
            .filter(|t| t.visible)
            .cloned()
            .map(Arc::new)
            .collect()
    }

    pub fn track_geometry(tracks: &[Arc<Track>]) -> Result<Arc<Geometry>, String> {
        Geometry::from_session_objects(tracks, &[])
            .map(Arc::new)
            .map_err(|e| e.to_string())
    }

    fn points(&self) -> usize {
        self.files
            .iter()
            .fold(0usize, |n, f| n.saturating_add(f.points()))
    }

    pub(crate) fn validate(&self) -> Result<(), String> {
        let mut synced_names = HashSet::new();
        let mut ids = HashSet::new();
        if self.version != 1
            || self.files.len() > MAX_FILES
            || self.points() > MAX_POINTS
            || self
                .files
                .iter()
                .any(|f| !supported_relative(&f.name)
                    || (f.sync_stamp.is_some() && !synced_names.insert(&f.name)))
            || self
                .tracks()
                .map(|t| t.id)
                .chain(self.waypoints().map(|w| w.id))
                .any(|id| id == 0 || !ids.insert(id))
        {
            return Err("Некорректный или слишком большой снимок геоданных".into());
        }
        Ok(())
    }

    fn next_id(&self) -> Result<u64, String> {
        self.tracks()
            .map(|t| t.id)
            .chain(self.waypoints().map(|w| w.id))
            .max()
            .unwrap_or(0)
            .checked_add(1)
            .map(|id| id.max(self.next_id_floor))
            // Bound even a malformed restored ID before the shared importer increments it.
            .filter(|&id| id < u64::MAX - MAX_POINTS as u64)
            .ok_or_else(|| "Исчерпан диапазон идентификаторов".into())
    }

    /// A manual import is an independent copy even if the same source
    /// was loaded before. Only the auto-imported FoxySync receiver slot is
    /// updated in place; a manual copy of the same path is never its target.
    fn synced_file(&self, name: &str) -> Option<&Imported> {
        self.files.iter().find(|f| f.sync_stamp.is_some() && f.name == name)
    }

    fn insert(&mut self, data: Imported) -> Result<(), String> {
        let prior = if data.sync_stamp.is_some() {
            self.files.iter().position(|f| f.sync_stamp.is_some() && f.name == data.name)
        } else {
            None
        };
        let old_points = prior.map_or(0, |i| self.files[i].points());
        if (prior.is_none() && self.files.len() >= MAX_FILES)
            || self
                .points()
                .saturating_sub(old_points)
                .saturating_add(data.points())
                > MAX_POINTS
        {
            return Err("Превышен лимит геоданных мобильной сессии".into());
        }
        if let Some(i) = prior {
            self.files[i] = data;
        } else {
            self.files.push(data);
        }
        Ok(())
    }

    pub fn save(&self, kit: &Path) -> Result<(), String> {
        self.validate()?;
        let mut temp = tempfile::NamedTempFile::new_in(kit).map_err(|e| e.to_string())?;
        {
            let mut writer = BufWriter::new(temp.as_file_mut());
            rmp_serde::encode::write_named(&mut writer, self).map_err(|e| e.to_string())?;
            writer.flush().map_err(|e| e.to_string())?;
        }
        let length = temp.as_file().metadata().map_err(|e| e.to_string())?.len();
        if length > MAX_SNAPSHOT {
            return Err("Снимок геоданных слишком большой".into());
        }
        temp.as_file().sync_all().map_err(|e| e.to_string())?;
        temp.persist(kit.join(SNAPSHOT))
            .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Recompute skipped caches and normalize read-only logical source paths
    /// after deserialization (both autosave and portable named sessions).
    pub(crate) fn refresh_restored(&mut self) {
        for file in &mut self.files {
            let path = Path::new("10-Tracks").join(&file.name);
            let source = if file.sync_stamp.is_some() {
                FileSource::Synced { path }
            } else {
                FileSource::File { path, read_only: true }
            };
            for track in &mut file.tracks {
                if file.sync_stamp.is_some() || !matches!(&track.source, FileSource::New) {
                    track.source = source.clone();
                }
                recompute_track_stats(track);
            }
            for waypoint in &mut file.waypoints {
                if file.sync_stamp.is_some() || !matches!(&waypoint.source, FileSource::New) {
                    waypoint.source = source.clone();
                }
            }
        }
    }

    fn load(kit: &Path) -> Result<Self, String> {
        let path = kit.join(SNAPSHOT);
        let meta = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(e.to_string()),
        };
        if !meta.is_file() || meta.len() > MAX_SNAPSHOT {
            return Err("Недопустимый снимок геоданных".into());
        }
        let mut reader = BufReader::new(fs::File::open(path).map_err(|e| e.to_string())?);
        let mut result: Self = rmp_serde::from_read(&mut reader).map_err(|e| e.to_string())?;
        result.validate()?;
        result.refresh_restored();
        Ok(result)
    }
}

/// A prepared render scene, constructed on the import/restore worker.
pub struct Prepared {
    pub data: Dataset,
    pub geometry: Arc<Geometry>,
}

impl Prepared {
    pub fn new(data: Dataset) -> Result<Self, String> {
        data.validate()?;
        let geometry = Dataset::track_geometry(&data.visible_tracks())?;
        Ok(Self { data, geometry })
    }

    pub fn restore(kit: &Path, hidden: Option<&[u64]>) -> Result<Self, String> {
        let mut data = Dataset::load(kit)?;
        if let Some(hidden) = hidden {
            data.apply_hidden(hidden);
        }
        Self::new(data)
    }
}

fn staging_name(name: &str) -> bool {
    name.strip_prefix("geo-").is_some_and(|id| {
        id.len() == 36
            && id.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
    })
}

/// Own exactly one staging directory, deleted even if reading fails.
pub struct Stage(PathBuf);

impl Stage {
    pub fn open(root: &Path, candidate: &Path) -> Result<Self, String> {
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        let path = candidate.canonicalize().map_err(|e| e.to_string())?;
        if path.parent() != Some(root.as_path())
            || !path
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(staging_name)
            || !fs::symlink_metadata(candidate).is_ok_and(|m| m.is_dir())
        {
            return Err("Некорректная папка импорта геоданных".into());
        }
        Ok(Self(path))
    }

    fn files(&self) -> Result<Vec<(String, PathBuf)>, String> {
        let mut paths = Vec::new();
        let mut total = 0u64;
        let mut folders = vec![(self.0.clone(), 0usize)];
        let mut directory_count = 1;
        while let Some((dir, depth)) = folders.pop() {
            for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
                let entry = entry.map_err(|e| e.to_string())?;
                let path = entry.path();
                let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
                let relative = path
                    .strip_prefix(&self.0)
                    .ok()
                    .and_then(Path::to_str)
                    .ok_or_else(|| "Некорректный путь импорта".to_string())?;
                if !entry.file_name().to_str().is_some_and(safe_component)
                    || relative.len() > MAX_RELATIVE_BYTES
                {
                    return Err("Некорректный путь импорта".into());
                }
                if meta.is_dir() {
                    directory_count += 1;
                    if depth >= MAX_FOLDER_DEPTH || directory_count > 1 + 512 * MAX_FOLDER_DEPTH {
                        return Err("Слишком много вложенных папок импорта".into());
                    }
                    folders.push((path, depth + 1));
                    continue;
                }
                if !meta.is_file() || !supported_relative(relative) {
                    return Err("Папка импорта содержит недопустимый файл".into());
                }
                total = total.saturating_add(meta.len());
                if paths.len() >= 512 || meta.len() > MAX_SOURCE_FILE || total > MAX_SOURCE_BATCH {
                    return Err("Превышен размер пакета геоданных".into());
                }
                paths.push((relative.to_owned(), path));
            }
        }
        paths.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(paths)
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn cleanup_stages(root: &Path) {
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            if entry.file_name().to_str().is_some_and(staging_name)
                && entry.file_type().is_ok_and(|t| t.is_dir())
            {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
}

/// Add independent copies of successfully parsed files. Bad/empty files
/// never remove previously loaded objects, including edited ones.
pub fn import(
    stage: Stage,
    kit: &Path,
    mut data: Dataset,
    grid: Option<&grid::Grid>,
    excluded: Option<&str>,
) -> Result<(Prepared, String), String> {
    let paths = stage.files()?;
    let mut next_id = data.next_id()?;
    let mut loaded = 0;
    let mut errors = Vec::new();
    for (name, path) in paths {
        // The reference grid may also have been uploaded under another
        // filename. Only an exact copy of the active nodes is excluded;
        // arbitrary GPX waypoint files are still ordinary geodata.
        let grid_copy = grid.is_some_and(|active| {
            path.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("gpx"))
                && fs::read(&path).ok().is_some_and(|bytes| {
                    grid::Grid::from_gpx(&geoio::text::decode(&bytes))
                        .is_ok_and(|candidate| candidate.nodes == active.nodes)
                })
        });
        if excluded == Some(name.as_str()) || grid_copy {
            errors.push(format!("{name}: файл сетки"));
            continue;
        }
        let result = foxy_services::geodata::load_user_file(&path, &mut next_id)
            .map_err(|e| e.to_string())
            .and_then(|mut content| {
                content.strip_locations_grid_nodes(grid);
                if content.tracks.is_empty() && content.waypoints.is_empty() {
                    return Err("файл не содержит геообъектов".into());
                }
                // Opaque SAF access is owned by KitSource. The domain path
                // records the source's logical name, never a deleted staging
                // path or a guessed writable Android filesystem location.
                let path = Path::new("10-Tracks").join(&name);
                // Manual copies are not FoxySync-managed receiver slots,
                // even if the source path happens to be receipt-owned.
                let source = FileSource::File { path, read_only: true };
                for track in &mut content.tracks {
                    track.source = source.clone();
                }
                for waypoint in &mut content.waypoints {
                    waypoint.source = source.clone();
                }
                for warning in &content.notes {
                    eprintln!("[android-geodata] {name}: {warning}");
                }
                data.insert(Imported {
                    name: name.clone(),
                    tracks: content.tracks,
                    waypoints: content.waypoints,
                    sync_stamp: None,
                })
            });
        match result {
            Ok(()) => loaded += 1,
            Err(e) => {
                eprintln!("[android-geodata] {name}: {e}");
                errors.push(format!("{name}: {e}"));
            }
        }
    }
    let error = errors
        .first()
        .map_or_else(String::new, |e| format!(" · {e}"));
    if loaded == 0 {
        return Err(format!("Геоданные не загружены{error}"));
    }
    let prepared = Prepared::new(data)?;
    prepared.data.save(kit)?;
    let (_, tracks, points) = prepared.data.counts();
    let message = format!(
        "Файлов загружено: {loaded} · треков: {tracks} · точек: {points}{}",
        if errors.is_empty() {
            String::new()
        } else {
            format!(" · ошибок: {}{error}", errors.len())
        }
    );
    Ok((prepared, message))
}


/// Only receipt-owned ordinary geodata is imported automatically. 2OK remains
/// a file exchange. The shared stable parser excludes kit grids and rejects
/// a file changed while parsing; the mobile session retains unrelated data.
pub fn sync_import(
    tracks: &Path,
    kit: &Path,
    mut data: Dataset,
    grid: Option<&grid::Grid>,
) -> Result<Option<(Prepared, String)>, String> {
    use foxy_services::foxysync::{self, auto_import::load_stable};
    let inventory = foxysync::inventory(tracks, true)?;
    let mut next_id = data.next_id()?;
    let mut changed = 0;
    let mut errors = Vec::new();
    for stamp in inventory.files {
        let Some(remote) = inventory.owned.get(&stamp.path) else { continue; };
        let Some(name) = stamp.path.to_str() else { continue; };
        let sig = format!("{}:{}", stamp.size, stamp.modified_ns);
        let old = data.synced_file(name);
        if old.is_some_and(|f| f.sync_stamp.as_ref() == Some(&sig)) { continue; }
        if stamp.size > MAX_SOURCE_FILE {
            errors.push(format!("{name}: файл сохранён, но слишком велик для мобильного импорта"));
            continue;
        }
        let mut content = match load_stable(tracks, &stamp, grid) {
            Ok(Some(content)) => content,
            Ok(None) => continue,
            Err(e) => { errors.push(format!("{name}: {e}")); continue; }
        };
        content.strip_locations_grid_nodes(grid);
        // Filter by the original per-file ordinal BEFORE matching live IDs.
        // The surviving order is the same one used when recording dismissals.
        let path = Path::new(name);
        let mut ordinal = 0;
        content.tracks.retain(|_| {
            let keep = !data.dismissed.track_hidden(path, ordinal);
            ordinal += 1;
            keep
        });
        let mut ordinal = 0;
        content.waypoints.retain(|_| {
            let keep = !data.dismissed.waypoint_hidden(path, ordinal);
            ordinal += 1;
            keep
        });
        let source = FileSource::Synced { path: Path::new("10-Tracks").join(name) };
        for (i, track) in content.tracks.iter_mut().enumerate() {
            if let Some(previous) = old.and_then(|f| f.tracks.get(i)) {
                track.id = previous.id; track.visible = previous.visible;
            } else {
                track.id = next_id;
                next_id = next_id.checked_add(1).ok_or("Исчерпан диапазон идентификаторов")?;
            }
            track.source = source.clone();
            track.name = foxysync::alias_track_description(&track.name, remote, &stamp.path);
            track.props.description = foxysync::alias_track_description(&track.props.description, remote, &stamp.path);
        }
        for (i, point) in content.waypoints.iter_mut().enumerate() {
            if let Some(previous) = old.and_then(|f| f.waypoints.get(i)) {
                point.id = previous.id; point.visible = previous.visible;
            } else {
                point.id = next_id;
                next_id = next_id.checked_add(1).ok_or("Исчерпан диапазон идентификаторов")?;
            }
            point.source = source.clone();
        }
        if !foxysync::matches_stamp(&tracks.join(&stamp.path), &stamp) { continue; }
        match data.insert(Imported {
            name: name.to_owned(), tracks: content.tracks, waypoints: content.waypoints,
            sync_stamp: Some(sig),
        }) {
            Ok(()) => changed += 1,
            Err(e) => errors.push(format!("{name}: {e}")),
        }
    }
    if changed == 0 {
        return if let Some(error) = errors.into_iter().next() { Err(error) } else { Ok(None) };
    }
    let prepared = Prepared::new(data)?;
    prepared.data.save(kit)?;
    let error = errors.first().map_or_else(String::new, |e| format!(" · {e}"));
    Ok(Some((prepared, format!("FoxySync: обновлено геофайлов: {changed}{error}"))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use foxy_core::domain::new_user_waypoint;

    fn point(id: u64, lon: f64) -> Waypoint {
        new_user_waypoint(id, id.to_string(), lon, 55.0)
    }

    #[test]
    fn mobile_history_tracks_commits_and_preserves_live_eyes() {
        let mut data = Dataset::default();
        data.insert(Imported {name:"local.wpt".into(), tracks:Vec::new(),
            waypoints:vec![point(1,83.0),point(2,84.0)], sync_stamp:None}).unwrap();
        let mut history = crate::mobile_history::History::default();
        let mut changed = data.clone();
        changed.remove_objects(&[ObjectId::Waypoint(1)]).unwrap();
        history.record(&data,&changed,"удаление");
        // An eye change is not a new edit.
        changed.waypoint_mut(2).unwrap().visible = false;
        let (target,_) = history.target(false).unwrap();
        let restored = changed.restore_history(target).unwrap();
        assert_eq!(restored.counts().2, 2);
        assert!(!restored.waypoints().find(|w| w.id == 2).unwrap().visible);
        history.complete(false,&changed,&restored);
        let (target,_) = history.target(true).unwrap();
        let redone = restored.restore_history(target).unwrap();
        assert_eq!(redone.counts().2, 1);
        assert!(!redone.waypoints().next().unwrap().visible);
        history.complete(true,&restored,&redone);
        let (target,_) = history.target(false).unwrap();
        let restored = redone.restore_history(target).unwrap();
        history.complete(false,&redone,&restored);
        history.record(&restored,&restored,"без изменений");
        assert!(history.target(true).is_some());
        let mut edited = restored.clone();
        edited.waypoint_mut(1).unwrap().name = "Новая точка".into();
        history.record(&restored,&edited,"свойства");
        assert!(history.target(true).is_none());
    }

    #[test]
    fn history_keeps_current_sync_slots_dismissals_and_id_floor() {
        let mut data = Dataset::default();
        for (name,id,stamp) in [("local.wpt",1,None),("sync.wpt",2,Some("v1".to_owned()))] {
            data.insert(Imported { name:name.into(), tracks:Vec::new(),
                waypoints:vec![point(id,83.0)], sync_stamp:stamp }).unwrap();
        }
        let before = data.history_snapshot();
        data.remove_objects(&[ObjectId::Waypoint(1),ObjectId::Waypoint(2)]).unwrap();
        // Synced files are not resurrected, but the local waypoint is.
        let restored = data.restore_history(before.clone()).unwrap();
        assert_eq!(restored.waypoints().map(|w| w.id).collect::<Vec<_>>(), vec![1]);
        assert!(restored.dismissed.waypoint_hidden(Path::new("sync.wpt"),0));
        assert!(restored.synced_file("sync.wpt").is_some());
        assert!(restored.next_id().unwrap() >= 3);
        // A later FoxySync import remains live across restoration.
        data.insert(Imported {name:"later.wpt".into(), tracks:Vec::new(),
            waypoints:vec![point(5,84.0)], sync_stamp:Some("v2".into())}).unwrap();
        let restored = data.restore_history(before).unwrap();
        assert_eq!(restored.waypoints().map(|w| w.id).collect::<Vec<_>>(), vec![1,5]);
        assert!(restored.next_id().unwrap() >= 6);
    }

    #[test]
    fn waypoint_draft_is_independent_and_only_apply_inserts() {
        let mut data = Dataset::default();
        let draft = data.new_waypoint_draft(83.123456789, 55.987654321).unwrap();
        assert_eq!(draft, new_user_waypoint(1, "Новая точка 1".into(), 83.123456789, 55.987654321));
        assert_eq!(data.waypoints().count(), 0);
        let mut canceled = draft.clone();
        canceled.name = "Отменённая".into();
        drop(canceled);
        assert_eq!(data.new_waypoint_draft(83.0, 55.0).unwrap().id, draft.id);
        let mut applied = draft.clone();
        applied.name = "Камера".into();
        data.insert_new_waypoint(applied.clone()).unwrap();
        assert_eq!(data.waypoints().collect::<Vec<_>>(), vec![&applied]);
        assert!(data.insert_new_waypoint(draft).is_err());
        assert_eq!(data.new_waypoint_draft(83.0, 55.0).unwrap().id, 2);
        assert!(data.new_waypoint_draft(f64::NAN, 55.0).is_err());
        assert!(data.new_waypoint_draft(83.0, 91.0).is_err());
        data.validate().unwrap();
    }

    #[test]
    fn remove_selection_preserves_manual_copies_and_sync_ordinals() {
        let mut data = Dataset::default();
        for (ids, stamp) in [(vec![1, 2, 3], Some("stamp".into())), (vec![4, 5], None)] {
            data.insert(Imported {
                name: "same.wpt".into(),
                tracks: Vec::new(),
                waypoints: ids.into_iter().map(|id| point(id, 83.0)).collect(),
                sync_stamp: stamp,
            }).unwrap();
        }
        let path = Path::new("same.wpt");
        assert_eq!(data.remove_objects(&[ObjectId::Waypoint(2), ObjectId::Waypoint(5)]).unwrap(), (0, 2));
        assert_eq!(data.next_id().unwrap(), 6);
        assert!(data.dismissed.waypoint_hidden(path, 1));
        assert!(!data.dismissed.waypoint_hidden(path, 0));
        assert_eq!(data.remove_objects(&[ObjectId::Waypoint(3)]).unwrap(), (0, 1));
        assert!(data.dismissed.waypoint_hidden(path, 2));
        assert_eq!(data.waypoints().map(|w| w.id).collect::<Vec<_>>(), vec![1, 4]);
        data.remove_objects(&[ObjectId::Waypoint(1)]).unwrap();
        assert_eq!(data.synced_file("same.wpt").unwrap().sync_stamp.as_deref(), Some("stamp"));
        assert!(data.synced_file("same.wpt").unwrap().waypoints.is_empty());
        // Dismissals and the high-water ID survive autosave; original files
        // aren't part of this serialization at all.
        let restored: Dataset = rmp_serde::from_slice(&rmp_serde::to_vec_named(&data).unwrap()).unwrap();
        assert!(restored.dismissed.waypoint_hidden(path, 0));
        assert!(restored.dismissed.waypoint_hidden(path, 2));
        assert_eq!(restored.next_id().unwrap(), 6);
        assert_eq!(restored.waypoints().map(|w| w.id).collect::<Vec<_>>(), vec![4]);
    }

    #[test]
    fn structure_edits_preserve_unselected_objects_and_sync_slots() {
        use foxy_core::domain::{new_drawn_track, TrackPoint};
        let track = |id| new_drawn_track(id, format!("Track {id}"), [1, 2, 3],
            vec![TrackPoint { lat: 55.0, lon: 83.0, ele: None, time: None, hdop: None, speed_m_s: None },
                 TrackPoint { lat: 55.01, lon: 83.01, ele: None, time: None, hdop: None, speed_m_s: None }]);
        let mut data = Dataset::default();
        for (name, ids, waypoints, stamp) in [
            ("a.gpx", vec![8, 2], vec![point(5, 83.0)], None),
            ("b.plt", vec![7], vec![], None),
            ("2OK/c.plt", vec![9], vec![], Some("stamp".into())),
        ] {
            data.insert(Imported { name: name.into(),
                tracks: ids.into_iter().map(track).collect(), waypoints, sync_stamp: stamp }).unwrap();
        }
        assert!(data.tracklist_source(9).is_ok());
        assert!(data.editable_line(9).is_err());
        assert!(data.merge_tracks(&[ObjectId::Track(8), ObjectId::Track(9)]).is_err());
        assert!(data.merge_tracks(&[ObjectId::Track(8), ObjectId::Waypoint(5)]).is_err());
        // Reverse tap order intentionally: the first item in the flat list wins.
        assert_eq!(data.merge_tracks(&[ObjectId::Track(7), ObjectId::Track(8)]).unwrap(), "Track 8");
        assert_eq!(data.tracks().map(|t| t.id).collect::<Vec<_>>(), vec![8, 2, 9]);
        assert_eq!(data.tracklist_source(8).unwrap().segments.len(), 2);
        assert!(matches!(&data.tracklist_source(8).unwrap().source, FileSource::New));
        assert_eq!(data.split_segments(8).unwrap(), 2);
        assert_eq!(data.tracks().map(|t| t.id).collect::<Vec<_>>(), vec![8, 10, 2, 9]);
        assert_eq!(data.next_id().unwrap(), 11);
        assert_eq!(data.waypoints().map(|w| w.id).collect::<Vec<_>>(), vec![5]);
        assert_eq!(data.synced_file("2OK/c.plt").unwrap().sync_stamp.as_deref(), Some("stamp"));
        data.validate().unwrap();
    }

    #[test]
    fn single_point_center_preserves_zoom_group_fits() {
        let mut data = Dataset::default();
        data.insert(Imported {
            name: "points.wpt".into(),
            tracks: Vec::new(),
            waypoints: vec![point(1, 83.0), point(2, 84.0)],
            sync_stamp: None,
        }).unwrap();
        let current = Camera::from_lat_lon(55.0, 82.0, 12.0).unwrap();
        let viewport = Viewport::new(900.0, 600.0, 1.0).unwrap();
        let single = data.center_objects(&[ObjectId::Waypoint(1)], current, viewport).unwrap();
        assert_eq!(single.zoom, current.zoom);
        assert!((single.lat_lon().1 - 83.0).abs() < 1e-8);
        let group = data.center_objects(&[ObjectId::Waypoint(1), ObjectId::Waypoint(2)], current, viewport).unwrap();
        assert!((group.lat_lon().1 - 83.5).abs() < 1e-8);
    }
}
