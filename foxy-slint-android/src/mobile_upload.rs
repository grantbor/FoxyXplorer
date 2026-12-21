//! FoxyUpload on mobile: shared PLT/WPT codecs, immutable FTP staging and
//! SAF publication. No networking or credential storage in the UI.
use crate::{document::FtpStorage, geodata::Dataset, mobile_export::ObjectId};
use foxy_core::domain::{Track, Waypoint};
use foxy_services::{calendar, ftp, geodata, kit_download};
use std::{collections::HashSet, fs, io::Read, path::Path};

const MAX_FILES: usize = 10_000;
const GRID_LIMIT: u64 = 32 * 1024 * 1024;

#[derive(Clone)]
pub struct Draft {
    tracks: Vec<Track>,
    points: Vec<Waypoint>,
}

fn track_name(track: &Track) -> String {
    let source = if track.props.description.trim().is_empty() { &track.name } else { &track.props.description };
    let mut name = ftp::safe_filename(source);
    // Keep room for the extension and possible local collision suffix.
    while name.len() > 200 { name.pop(); }
    format!("{name}.plt")
}

fn safe_basename(name: &str) -> bool {
    kit_download::safe_name(name) && name.trim_start() == name && name.len() <= 240
        && !name.chars().any(|c| c.is_control() || "/\\:*?\"<>|".contains(c))
}

fn wpt_name(input: &str) -> Result<String, String> {
    let name = input.trim();
    let name = if name.to_ascii_lowercase().ends_with(".wpt") { name.to_owned() } else { format!("{name}.wpt") };
    if !safe_basename(&name) || name.len() <= 4 || name.starts_with('.') {
        return Err("Укажите допустимое имя файла WPT без пути".into());
    }
    Ok(name)
}

impl Draft {
    pub fn new(data: &Dataset, context: &[ObjectId]) -> Result<Self, String> {
        let ids: HashSet<_> = context.iter().copied().collect();
        let tracks: Vec<_> = data.tracks().filter(|t| ids.contains(&ObjectId::Track(t.id))).cloned().collect();
        let points: Vec<_> = data.waypoints().filter(|w| ids.contains(&ObjectId::Waypoint(w.id))).cloned().collect();
        if ids.is_empty() || tracks.len() + points.len() != ids.len() {
            return Err("Состав выделения изменился. Выберите объекты заново.".into());
        }
        let draft = Self { tracks, points };
        // Same as desktop: reject ambiguous remote names before writing any file.
        draft.names(&Self::default_wpt())?;
        Ok(draft)
    }

    pub fn default_wpt() -> String {
        format!("Waypoints_{}.wpt", calendar::local_date_offset(0).replace('-', ""))
    }

    pub fn has_points(&self) -> bool { !self.points.is_empty() }
    pub fn summary(&self) -> String {
        format!("Треков: {} · Точек: {}\n{}", self.tracks.len(), self.points.len(),
            self.tracks.iter().map(track_name).collect::<Vec<_>>().join("\n"))
    }

    fn names(&self, wpt: &str) -> Result<Vec<String>, String> {
        let mut names: Vec<_> = self.tracks.iter().map(track_name).collect();
        if self.has_points() { names.push(wpt_name(wpt)?); }
        if names.is_empty() || names.len() > MAX_FILES { return Err("Недопустимое количество файлов FTP".into()); }
        let mut used = HashSet::new();
        for name in &names {
            if !safe_basename(name) || !used.insert(name.to_lowercase()) {
                return Err(format!("Недопустимое или совпадающее имя файла: {name}"));
            }
        }
        Ok(names)
    }

    pub fn prepare(self, storage: FtpStorage, staging_root: &Path,
        kit: &Path, grid: Option<&grid::Grid>, grid_source: Option<&Path>,
        folder: &str, target: Option<crate::mobile_wpt::Target>, translate: ftp::Translate) -> Result<Batch, String> {
        let folder = ftp::validate_folder(folder, translate)?.to_owned();
        if self.has_points() != target.is_some() {
            return Err("Выберите WPT или WPT+".into());
        }
        if let Some(target) = &target {
            if target.relative() != target.name() || wpt_name(target.name())? != target.name() {
                return Err("Для FTP выберите WPT непосредственно в 10-Tracks с допустимым именем".into());
            }
        }
        let names = self.names(target.as_ref().map_or("", |t| t.name()))?;
        let profile = storage.profile()?;
        profile.validate(translate)?;
        fs::create_dir_all(staging_root).map_err(|e| e.to_string())?;
        let stage = tempfile::Builder::new().prefix("upload-").tempdir_in(staging_root).map_err(|e| e.to_string())?;
        let directory = stage.path().join("10-Tracks");
        fs::create_dir(&directory).map_err(|e| e.to_string())?;
        let mut files: Vec<_> = names.iter().take(self.tracks.len()).map(|name| directory.join(name)).collect();
        for (track, path) in self.tracks.iter().zip(&files) {
            geodata::save_plt(track, path).map_err(|e| e.to_string())?;
        }
        let point_file = if let Some(target) = target {
            let refs: Vec<_> = self.points.iter().collect();
            let encoded = target.encode(&refs)?;
            let wpt_dir = stage.path().join("wpt");
            fs::create_dir(&wpt_dir).map_err(|e| e.to_string())?;
            files.push(encoded.copy_to(&wpt_dir, target.name())?);
            Some((target, encoded))
        } else { None };
        let grid = match grid {
            Some(expected) => {
                let (name, bytes) = grid_bytes(kit, expected, grid_source)?;
                let target = stage.path().join(name);
                fs::write(&target, bytes).map_err(|e| e.to_string())?;
                Some(target)
            }
            None => None,
        };
        // Local files are published once, before asking for network
        // confirmation. Their private, immutable copies keep remote names.
        // The WPT target was explicitly selected (or overwrite approved).
        // PLT keeps the existing collision-suffix policy. Never publish a
        // second WPT with a suffix nor send a filename different from the chosen one.
        let wpt_details = if let Some((target, encoded)) = &point_file {
            Some(target.publish(&storage, encoded)?)
        } else { None };
        let mut local = if self.tracks.is_empty() { Vec::new() } else {
            storage.publish(&directory).map_err(|e| if let Some(detail) = &wpt_details {
                format!("{detail}\nТреки не сохранены полностью: {e}. FTP не запущен.")
            } else { e })?
        };
        if let Some(detail) = wpt_details { local.push(detail); }
        if local.len() != files.len() { return Err("Неполное подтверждение сохранения; проверьте 10-Tracks. FTP не запущен.".into()); }
        let total = files.len() + grid.is_some() as usize;
        let details = format!("Папка на FTP: {folder}\nФайлы для отправки:\n{}{}\n\nСохранено в 10-Tracks:\n{}",
            names.join("\n"), grid.as_ref().map(|p| format!("\n{} (сетка, только если на сервере нет GPX)", basename(p))).unwrap_or_default(),
            local.join("\n"));
        Ok(Batch { _stage: stage, pending: ftp::Plan { profile, remote_folder: folder, grid, files },
            details, total, confirmed: 0, grid_skipped: false })
    }
}

fn basename(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

/// The private mirror contains the exact original grid from kit opening.
/// Prefer the common points-archive reader; legacy kits retain the selected
/// source path. Never synthesize a replacement or take a user track GPX.
fn grid_bytes(root: &Path, expected: &grid::Grid, source: Option<&Path>) -> Result<(String, Vec<u8>), String> {
    if root.join("3-Points.zip").is_file() {
        if let Some(result) = kit_download::points_grid_for_upload(root, expected).map_err(|e| e.to_string())? {
            return Ok(result);
        }
    }
    let source = source.ok_or("Исходный GPX сетки недоступен")?;
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let path = source.canonicalize().map_err(|e| e.to_string())?;
    let meta = fs::symlink_metadata(source).map_err(|e| e.to_string())?;
    let name = source.file_name().and_then(|n| n.to_str()).filter(|n| safe_basename(n)
        && n.to_ascii_lowercase().ends_with(".gpx")).ok_or("Недопустимое имя GPX")?;
    if !meta.file_type().is_file() || meta.len() > GRID_LIMIT || !path.starts_with(&root) {
        return Err("Некорректный источник сетки".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(&path).map_err(|e| e.to_string())?.take(GRID_LIMIT + 1)
        .read_to_end(&mut bytes).map_err(|e| e.to_string())?;
    if bytes.len() as u64 != meta.len() || !grid::Grid::from_gpx(&geoio::text::decode(&bytes))
        .is_ok_and(|g| g.nodes == expected.nodes) {
        return Err("Сетка комплекта изменилась".into());
    }
    Ok((name.into(), bytes))
}

pub struct Batch {
    _stage: tempfile::TempDir,
    pending: ftp::Plan,
    details: String,
    total: usize,
    confirmed: usize,
    grid_skipped: bool,
}

impl Batch {
    pub fn details(&self) -> &str { &self.details }
    pub fn remaining(&self) -> usize { self.pending.files.len() + self.pending.grid.is_some() as usize }
    pub fn start(&self, translate: ftp::Translate) -> ftp::Job { ftp::Job::start(self.pending.clone(), translate) }

    // Same ordering and retry policy as desktop: the shared worker counts
    // both processed failures and a skipped grid. Keep only unconfirmed
    // files. Local writes and encoders are never repeated by Retry.
    pub fn finish(&mut self, report: &ftp::Report, snapshot: &ftp::Snapshot) -> String {
        let mut index = 0;
        let mut keep = |path: &Path| {
            let retained = index >= snapshot.completed || report.failures.iter().any(|failure| failure.file.as_path() == path);
            index += 1;
            retained
        };
        if self.pending.grid.as_deref().is_some_and(|path| !keep(path)) { self.pending.grid = None; }
        self.pending.files.retain(|p| keep(p));
        self.confirmed += report.uploaded;
        self.grid_skipped |= report.skipped_grid;
        let mut message = format!("Подтверждено сервером: {} из {} · Осталось: {}",
            self.confirmed, self.total, self.remaining());
        if self.grid_skipped { message.push_str("\nСуществующая сетка GPX на сервере не изменена."); }
        if report.cancelled { message.push_str("\nПередача отменена."); }
        for failure in &report.failures {
            message.push_str(&format!("\n{}: {}", basename(&failure.file), failure.error));
        }
        if report.cancelled || !report.failures.is_empty() {
            message.push_str("\nЛокальные файлы сохранены. Прерванные файлы на сервере могут быть неполными.");
            if self.pending.grid.is_some() {
                message.push_str("\nПеред повтором проверьте GPX на сервере: существующая сетка не заменяется.");
            }
        } else if self.remaining() == 0 { message.push_str("\nПередача завершена."); }
        message
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn wpt_names_are_single_safe_basenames() {
        assert_eq!(wpt_name("Waypoints").unwrap(), "Waypoints.wpt");
        assert_eq!(wpt_name("Точки.WPT").unwrap(), "Точки.WPT");
        for bad in ["", "../bad", "one/two.wpt", "CON.wpt", "bad\nfile.wpt", ".wpt"] {
            assert!(wpt_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn retry_retains_failures_and_unattempted_items_only() {
        let stage = tempfile::tempdir().unwrap();
        let grid = stage.path().join("grid.gpx");
        let a = stage.path().join("a.plt");
        let b = stage.path().join("b.plt");
        let c = stage.path().join("c.wpt");
        let mut batch = Batch {
            _stage: stage,
            pending: ftp::Plan { profile: ftp::Profile { host: "fixture".into(), port: 21,
                username: "test".into(), password: "test".into() }, remote_folder: "Kit".into(),
                grid: Some(grid), files: vec![a, b.clone(), c.clone()] },
            details: String::new(), total: 4, confirmed: 0, grid_skipped: false,
        };
        let snapshot = ftp::Snapshot { total: 4, completed: 3, cancelled: true,
            elapsed: Duration::ZERO, log: vec![] };
        batch.finish(&ftp::Report { uploaded: 1, skipped_grid: true, cancelled: true,
            failures: vec![ftp::FailedFile { file: b.clone(), error: "fixture".into() }] }, &snapshot);
        assert!(batch.pending.grid.is_none());
        assert_eq!(batch.pending.files, vec![b, c]);
        assert_eq!(batch.confirmed, 1);
        assert!(batch.grid_skipped);
        assert_eq!(batch.remaining(), 2);
    }
}
