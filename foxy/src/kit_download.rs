//! Download a LizaAlert kit into a staging directory, then open it normally.
use std::{collections::{BTreeMap, VecDeque}, path::{Path, PathBuf}, time::Duration, sync::{Arc, Mutex}};
use reqwest::{Client, Url};
use scraper::{Html, Selector};
use percent_encoding::percent_decode_str;
use tokio::io::AsyncWriteExt;

const BASE: &str = "https://maps.lizaalert.ru/maps/";
const REQUIRED: [&str; 3] = ["2-Coordinates.txt", "3-Points.zip", "4-Garmin.zip"];
const MAX_ENTRIES: usize = 100_000;
const MAX_LISTING: usize = 8 * 1024 * 1024;
const MAX_BYTES: u64 = 50 * 1024 * 1024 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct Plan {
    name: String,
    root: Url,
    entries: Vec<Entry>,
}

#[derive(Debug, Clone)]
struct Entry { url: Url, path: PathBuf, directory: bool }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stage { Input, Checking, Choosing, Downloading }

// The denominator is the number of remote files, not their byte sizes.
// Discover the complete list before transferring any file so it never changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ProgressPhase {
    #[default]
    Scanning,
    Downloading,
    Extracting,
    Publishing,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ProgressSnapshot {
    pub(crate) phase: ProgressPhase,
    pub(crate) files: usize,
    pub(crate) completed: usize,
    pub(crate) bytes: u64,
}

impl ProgressSnapshot {
    pub(crate) fn percent(&self) -> f32 {
        if self.files == 0 { return 0.0; }
        (100.0 * self.completed.min(self.files) as f32 / self.files as f32).clamp(0.0, 100.0)
    }
}

// The worker publishes small snapshots; no message is queued for every chunk.
#[derive(Debug, Clone, Default)]
pub(crate) struct Progress(Arc<Mutex<ProgressSnapshot>>);

impl Progress {
    pub(crate) fn snapshot(&self) -> ProgressSnapshot {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn update(&self, change: impl FnOnce(&mut ProgressSnapshot)) {
        change(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()));
    }
}

#[derive(Debug, Clone)]
pub(crate) enum Error { NotFound, Failed(String) }
impl Error {
    pub(crate) fn message(&self) -> String {
        match self {
            Self::NotFound => crate::t!("kit_download_not_found").into(),
            Self::Failed(detail) => crate::tf!("kit_download_error", detail = detail),
        }
    }
}
fn fail(e: impl std::fmt::Display) -> Error { Error::Failed(e.to_string()) }

// A portable, single filename: no traversal, device names, ADS, separators,
// or Windows trailing-dot/space aliases. Keep actual Unicode names intact.
fn safe_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
    let device = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ["COM", "LPT"].iter().any(|prefix| stem.strip_prefix(*prefix)
            .is_some_and(|s| matches!(s, "0"|"1"|"2"|"3"|"4"|"5"|"6"|"7"|"8"|"9"|"¹"|"²"|"³")));
    !name.is_empty() && name != "." && name != ".." && !device
        && !name.ends_with('.') && !name.ends_with(' ')
        && !name.chars().any(|c| c.is_control() || matches!(c, '/'|'\\'|':'|'*'|'?'|'"'|'<'|'>'|'|'))
}

fn decoded_parts(url: &Url) -> Option<Vec<String>> {
    let raw = url.path().strip_prefix('/')?.trim_end_matches('/');
    raw.split('/').map(|s| {
        let decoded = percent_decode_str(s).decode_utf8().ok()?.into_owned();
        safe_name(&decoded).then_some(decoded)
    }).collect()
}

fn same_origin(url: &Url, root: &Url) -> bool {
    url.origin() == root.origin() && url.username().is_empty() && url.password().is_none()
}

fn normalize(input: &str) -> Result<(Url, String), Error> {
    let input = input.trim();
    let base = Url::parse(BASE).map_err(fail)?;
    let mut url = if input.contains("://") {
        Url::parse(input).map_err(|_| Error::NotFound)?
    } else {
        // Same shorthand as the laget script; no arbitrary relative paths.
        if !safe_name(input.trim_end_matches('/')) { return Err(Error::NotFound); }
        let mut u = base.clone();
        u.path_segments_mut().map_err(|_| Error::NotFound)?.pop_if_empty().push(input.trim_end_matches('/'));
        u
    };
    if !same_origin(&url, &base) { return Err(Error::NotFound); }
    let parts = decoded_parts(&url).ok_or(Error::NotFound)?;
    if parts.len() != 2 || parts[0] != "maps" { return Err(Error::NotFound); }
    let name = parts[1].clone();
    url = base;
    url.path_segments_mut().map_err(|_| Error::NotFound)?.pop_if_empty().push(&name).push("");
    Ok((url, name))
}

fn client() -> Result<Client, Error> {
    Client::builder().redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15)).read_timeout(Duration::from_secs(45))
        .user_agent("FoxyXplorer kit downloader").build().map_err(fail)
}

fn listing(html: &str, directory: &Url, root: &Url) -> Result<Vec<Entry>, Error> {
    let root_parts = decoded_parts(root).ok_or(Error::NotFound)?;
    let parent = decoded_parts(directory).ok_or(Error::NotFound)?;
    let doc = Html::parse_document(html);
    let selector = Selector::parse("a[href]").map_err(|_| fail("HTML selector"))?;
    let mut entries = BTreeMap::new();
    for link in doc.select(&selector) {
        let Some(href) = link.value().attr("href") else { continue };
        let Ok(url) = directory.join(href) else { continue };
        if !same_origin(&url, root) || url.query().is_some() || url.fragment().is_some() { continue; }
        let Some(parts) = decoded_parts(&url) else { continue };
        // Follow direct children only, never parent, sort controls, or siblings.
        if parts.len() != parent.len() + 1 || !parts.starts_with(&parent) || !parts.starts_with(&root_parts) { continue; }
        let name = parts.last().unwrap();
        if name.to_ascii_lowercase().starts_with("index.html") { continue; }
        let path: PathBuf = parts[root_parts.len()..].iter().collect();
        let entry = Entry { directory: url.path().ends_with('/'), url, path: path.clone() };
        if let Some(previous) = entries.insert(path, entry.clone()) {
            let previous: Entry = previous;
            if previous.directory != entry.directory { return Err(fail("Conflicting directory entries")); }
        }
        if entries.len() > MAX_ENTRIES { return Err(fail("Too many directory entries")); }
    }
    Ok(entries.into_values().collect())
}

fn has_required(entries: &[Entry]) -> bool {
    REQUIRED.iter().all(|name| entries.iter().any(|e| !e.directory && e.path == Path::new(name)))
}

async fn read_listing(client: &Client, url: &Url, root: &Url) -> Result<Vec<Entry>, Error> {
    let mut response = client.get(url.clone()).send().await.map_err(fail)?;
    if response.status() == reqwest::StatusCode::NOT_FOUND || response.status() == reqwest::StatusCode::GONE {
        return Err(Error::NotFound);
    }
    if !response.status().is_success() { return Err(fail(response.status())); }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(fail)? {
        if bytes.len().saturating_add(chunk.len()) > MAX_LISTING { return Err(fail("Directory listing too large")); }
        bytes.extend_from_slice(&chunk);
    }
    listing(&String::from_utf8_lossy(&bytes), url, root)
}

/// The first request checks the standard's three root files before asking
/// for the destination. Directory traversal happens only after confirmation.
pub(crate) async fn check(input: String) -> Result<Plan, Error> {
    let (root, name) = normalize(&input)?;
    let entries = read_listing(&client()?, &root, &root).await?;
    if !has_required(&entries) { return Err(Error::NotFound); }
    Ok(Plan { root, name, entries })
}

async fn download_file(client: &Client, url: &Url, destination: &Path, total: &mut u64, progress: &Progress) -> Result<(), Error> {
    let mut response = client.get(url.clone()).send().await.map_err(fail)?;
    if !response.status().is_success() { return Err(fail(format!("{}: {}", destination.display(), response.status()))); }
    let expected = response.content_length();
    let mut file = tokio::fs::OpenOptions::new().write(true).create_new(true).open(destination).await.map_err(fail)?;
    let mut received = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(fail)? {
        received += chunk.len() as u64;
        *total = total.saturating_add(chunk.len() as u64);
        if *total > MAX_BYTES { return Err(fail("Download size limit exceeded")); }
        file.write_all(&chunk).await.map_err(fail)?;
        progress.update(|p| p.bytes = *total);
    }
    if expected.is_some_and(|n| n != received) { return Err(fail("Incomplete download")); }
    file.flush().await.map_err(fail)?;
    Ok(())
}

fn archive_path(name: &str) -> Result<PathBuf, Error> {
    let normalized = name.replace('\\', "/");
    // Some ZIP writers prefix every entry with ./.
    let normalized = normalized.strip_prefix("./").unwrap_or(&normalized);
    let mut result = PathBuf::new();
    for part in normalized.trim_end_matches('/').split('/') {
        if !safe_name(part) { return Err(fail(format!("Unsafe ZIP path: {name}"))); }
        result.push(part);
    }
    Ok(result)
}

fn extract_all(archives: &[PathBuf]) -> Result<(), Error> {
    let mut total = 0u64;
    let mut count = 0usize;
    for archive in archives {
        let file = std::fs::File::open(archive).map_err(fail)?;
        let mut zip = zip::ZipArchive::new(file).map_err(fail)?;
        count = count.saturating_add(zip.len());
        if count > MAX_ENTRIES { return Err(fail("Too many ZIP entries")); }
        // CVE-2026-115905: verify local and central headers before writing
        // any files from this archive. The strict check is opt-in in zip 9.
        zip.validate_header_consistency().map_err(fail)?;
        let parent = archive.parent().ok_or_else(|| fail("Missing archive parent"))?;
        for i in 0..zip.len() {
            let mut item = zip.by_index(i).map_err(fail)?;
            if item.unix_mode().is_some_and(|m| !matches!(m & 0o170000, 0 | 0o040000 | 0o100000)) {
                return Err(fail("Unsupported ZIP entry type"));
            }
            let name = item.name().map_err(fail)?;
            if item.is_dir() && matches!(name.as_ref(), "./" | ".\\") { continue; }
            let relative = archive_path(name.as_ref())?;
            let output = parent.join(relative);
            if item.is_dir() || name.ends_with('\\') {
                std::fs::create_dir_all(&output).map_err(fail)?;
                continue;
            }
            // Never replace an archive that is still needed for extraction.
            if output.extension().is_some_and(|e| e.eq_ignore_ascii_case("zip")) && output.exists() {
                return Err(fail("ZIP archive would overwrite another archive"));
            }
            total = total.saturating_add(item.size());
            if total > MAX_BYTES { return Err(fail("Unpacked size limit exceeded")); }
            std::fs::create_dir_all(output.parent().unwrap_or(parent)).map_err(fail)?;
            let mut out = std::fs::File::create(&output).map_err(fail)?;
            // Enforce the advertised size even if a damaged archive lies.
            let expected = item.size();
            let actual = std::io::copy(&mut std::io::Read::take(&mut item, expected.saturating_add(1)), &mut out).map_err(fail)?;
            if actual != expected { return Err(fail("Incomplete ZIP entry")); }
        }
    }
    Ok(())
}

// Reserve the final name exclusively. No existing directory is ever merged
// or replaced. Roll back our own directory if publishing fails.
fn publish(staging: &Path, destination: &Path) -> Result<(), Error> {
    std::fs::create_dir(destination).map_err(fail)?;
    let result = (|| {
        for entry in std::fs::read_dir(staging)? {
            let entry = entry?;
            std::fs::rename(entry.path(), destination.join(entry.file_name()))?;
        }
        Ok::<(), std::io::Error>(())
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(destination);
        return Err(fail(e));
    }
    Ok(())
}

pub(crate) async fn download(plan: Plan, parent: PathBuf, progress: Progress) -> Result<PathBuf, Error> {
    progress.update(|p| *p = ProgressSnapshot::default());
    let destination = parent.join(&plan.name);
    if std::fs::symlink_metadata(&destination).is_ok() { return Err(Error::Failed(crate::t!("kit_download_exists").into())); }
    let staging = tempfile::Builder::new().prefix(".foxy-kit-").tempdir_in(&parent).map_err(fail)?;
    let client = client()?;
    let mut queue: VecDeque<Entry> = plan.entries.into();
    let mut files = Vec::new();
    let mut count = 0usize;
    while let Some(entry) = queue.pop_front() {
        count += 1;
        if count > MAX_ENTRIES { return Err(fail("Too many files")); }
        let path = staging.path().join(&entry.path);
        if entry.directory {
            tokio::fs::create_dir(&path).await.map_err(fail)?;
            let children = read_listing(&client, &entry.url, &plan.root).await.map_err(|e| match e {
                Error::NotFound => fail(format!("Missing directory: {}", entry.path.display())),
                other => other,
            })?;
            if queue.len().saturating_add(children.len()).saturating_add(count) > MAX_ENTRIES { return Err(fail("Too many files")); }
            queue.extend(children);
        } else {
            files.push((entry.url, path));
            progress.update(|p| p.files = files.len());
        }
    }
    progress.update(|p| p.phase = ProgressPhase::Downloading);
    let mut archives = Vec::new();
    let mut total = 0u64;
    for (url, path) in files {
        download_file(&client, &url, &path, &mut total, &progress).await?;
        progress.update(|p| p.completed += 1);
        if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("zip")) { archives.push(path); }
    }
    archives.sort();
    progress.update(|p| p.phase = ProgressPhase::Extracting);
    // Extract on a blocking worker, keeping the staging guard alive there.
    tokio::task::spawn_blocking(move || {
        extract_all(&archives)?;
        progress.update(|p| p.phase = ProgressPhase::Publishing);
        publish(staging.path(), &destination)?;
        Ok(destination)
    }).await.map_err(fail)?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn progress_counts_completed_files_not_bytes() {
        let progress = Progress::default();
        assert_eq!(progress.snapshot().percent(), 0.0);
        progress.update(|p| { p.files = 4; p.phase = ProgressPhase::Downloading; });
        progress.update(|p| p.bytes = 1024 * 1024);
        assert_eq!(progress.snapshot().percent(), 0.0);
        progress.update(|p| p.completed = 1);
        assert_eq!(progress.snapshot().percent(), 25.0);
        progress.update(|p| p.completed = 4);
        assert_eq!(progress.snapshot().percent(), 100.0);
    }

    #[test]
    fn normalizes_full_link_and_shorthand() {
        let (url, name) = normalize(" https://maps.lizaalert.ru/maps/2026-12-02_Saratov?C=N ").unwrap();
        assert_eq!(name, "2026-12-02_Saratov");
        assert_eq!(url.as_str(), format!("{BASE}2026-12-02_Saratov/"));
        assert_eq!(normalize("2026-12-02_Saratov").unwrap().0, url);
        for invalid in ["https://example.com/maps/kit/", "https://maps.lizaalert.ru/maps/", "../kit", "https://maps.lizaalert.ru/maps/kit/sub/", "https://maps.lizaalert.ru/maps/a%2Fb/"] { assert!(normalize(invalid).is_err()); }
    }
    #[test]
    fn listing_requires_exact_root_files_and_ignores_external_links() {
        let (root, _) = normalize("test").unwrap();
        let html = r#"<a href='../'>Parent</a><a href='?C=N'>Sort</a><a href='2-Coordinates.txt'>C</a><a href='3-Points.zip'>P</a><a href='4-Garmin.zip'>G</a><a href='8-Android&amp;iOS/'>A</a><a href='https://example.org/x'>X</a><a href='/maps/other/file'>X</a><a href='index.html'>I</a>"#;
        let entries = listing(html, &root, &root).unwrap();
        assert_eq!(entries.len(), 4);
        assert!(has_required(&entries));
        assert!(entries.iter().any(|e| e.directory && e.path == Path::new("8-Android&iOS")));
        assert!(!has_required(&listing(&html.replace("4-Garmin.zip", "4-Garmin.zip/"), &root, &root).unwrap()));
    }
    #[test]
    fn nested_paths_stay_under_kit() {
        let (root, _) = normalize("test").unwrap();
        let dir = root.join("9-Map_4_print/").unwrap();
        let entries = listing("<a href='a%20b.pdf'>A</a><a href='../outside.zip'>B</a><a href='x%2Fy.zip'>C</a>", &dir, &root).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, Path::new("9-Map_4_print").join("a b.pdf"));
    }
    #[test]
    fn zip_paths_reject_escape_and_device_names() {
        for name in ["../escape", "/absolute", "C:/outside", "a/../../x", "a\\..\\x", "NUL.txt", "file:stream", "a/."] { assert!(archive_path(name).is_err(), "{name}"); }
        assert_eq!(archive_path("Ozi/Maps/a.map").unwrap(), Path::new("Ozi").join("Maps").join("a.map"));
    }
    fn zip_bytes(name: &str, data: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        writer.start_file(name, zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)).unwrap();
        writer.write_all(data).unwrap();
        writer.finish().unwrap().into_inner()
    }

    #[test]
    fn extract_preserves_archive_and_rejects_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("nested");
        std::fs::create_dir(&nested).unwrap();
        let archive = nested.join("maps.zip");
        std::fs::write(&archive, zip_bytes("./Maps/test.map", b"map contents")).unwrap();
        extract_all(&[archive.clone()]).unwrap();
        assert_eq!(std::fs::read(nested.join("Maps/test.map")).unwrap(), b"map contents");
        assert!(archive.is_file());
        std::fs::write(&archive, zip_bytes("../escaped.txt", b"bad")).unwrap();
        assert!(extract_all(&[archive]).is_err());
        assert!(!dir.path().join("escaped.txt").exists());
    }

    #[test]
    fn extract_rejects_inconsistent_headers_before_writing() {
        let dir = tempfile::tempdir().unwrap();
        let archive = dir.path().join("maps.zip");
        let mut bytes = zip_bytes("alpha.txt", b"map contents");
        // Change just the first (local) occurrence of the harmless filename.
        let pos = bytes.windows(b"alpha.txt".len())
            .position(|part| part == b"alpha.txt").unwrap();
        bytes[pos..pos + b"alpha.txt".len()].copy_from_slice(b"bravo.txt");
        std::fs::write(&archive, bytes).unwrap();
        assert!(extract_all(&[archive]).is_err());
        assert!(!dir.path().join("alpha.txt").exists());
        assert!(!dir.path().join("bravo.txt").exists());
    }

    #[tokio::test]
    async fn local_http_download_extracts_and_cleans_up_on_error() {
        use axum::{Router, routing::get};
        let root_html = "<a href='2-Coordinates.txt'>C</a><a href='3-Points.zip'>P</a><a href='4-Garmin.zip'>G</a><a href='10-Tracks/'>T</a>";
        let router = Router::new()
            .route("/maps/test/", get(move || async move { root_html }))
            .route("/maps/test/2-Coordinates.txt", get(|| async { "coordinates" }))
            .route("/maps/test/3-Points.zip", get(|| async { zip_bytes("Data/points.gpx", b"points") }))
            .route("/maps/test/4-Garmin.zip", get(|| async { zip_bytes("Garmin/map.img", b"map") }))
            .route("/maps/test/10-Tracks/", get(|| async { "<a href='../'>Parent</a><a href='track.plt'>Track</a>" }))
            .route("/maps/test/10-Tracks/track.plt", get(|| async { "track" }))
            .route("/maps/test/damaged.zip", get(|| async { "not a ZIP archive" }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let root = Url::parse(&format!("http://{address}/maps/test/")).unwrap();
        let entries = read_listing(&client().unwrap(), &root, &root).await.unwrap();
        assert!(has_required(&entries));
        let plan = Plan { name: "test".into(), root: root.clone(), entries };
        let dir = tempfile::tempdir().unwrap();
        let progress = Progress::default();
        let dest = download(plan.clone(), dir.path().to_path_buf(), progress.clone()).await.unwrap();
        let snapshot = progress.snapshot();
        assert_eq!(snapshot.phase, ProgressPhase::Publishing);
        assert_eq!(snapshot.files, 4);
        assert_eq!(snapshot.completed, 4);
        assert_eq!(snapshot.percent(), 100.0);
        assert!(snapshot.bytes > 0);
        assert_eq!(std::fs::read(dest.join("Data/points.gpx")).unwrap(), b"points");
        assert_eq!(std::fs::read(dest.join("10-Tracks/track.plt")).unwrap(), b"track");
        assert!(dest.join("3-Points.zip").is_file());
        // Missing HTTP file: neither a published kit nor staging data remains.
        let mut broken = plan.clone();
        broken.name = "broken".into();
        broken.entries.push(Entry { url: root.join("missing.txt").unwrap(), path: PathBuf::from("missing.txt"), directory: false });
        assert!(download(broken, dir.path().to_path_buf(), Progress::default()).await.is_err());
        assert!(!dir.path().join("broken").exists());
        let mut damaged = plan;
        damaged.name = "damaged".into();
        damaged.entries.push(Entry { url: root.join("damaged.zip").unwrap(), path: PathBuf::from("damaged.zip"), directory: false });
        assert!(download(damaged, dir.path().to_path_buf(), Progress::default()).await.is_err());
        assert!(!dir.path().join("damaged").exists());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        server.abort();
    }

    #[test]
    fn publish_never_replaces_existing_directory() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        let dest = dir.path().join("kit");
        std::fs::create_dir(&staging).unwrap();
        std::fs::create_dir(&dest).unwrap();
        std::fs::write(staging.join("file"), b"new").unwrap();
        std::fs::write(dest.join("file"), b"old").unwrap();
        assert!(publish(&staging, &dest).is_err());
        assert_eq!(std::fs::read(dest.join("file")).unwrap(), b"old");
        std::fs::remove_dir_all(&dest).unwrap();
        publish(&staging, &dest).unwrap();
        assert_eq!(std::fs::read(dest.join("file")).unwrap(), b"new");
    }
}
