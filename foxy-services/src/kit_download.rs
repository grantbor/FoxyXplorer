//! Shared HTTPS map-kit downloader, independent of GUI, locale and FTP.
//! Files are published in priority order; completed files survive a failure.
//! No network work starts until an adapter explicitly awaits a request.
use std::{collections::{BTreeMap, VecDeque}, path::{Path, PathBuf}, time::Duration, sync::{Arc, Mutex}};
use reqwest::{Client, Url};
use scraper::{Html, Selector};
use percent_encoding::percent_decode_str;
use tokio::io::AsyncWriteExt;

const BASE: &str = "https://maps.lizaalert.ru/maps/";
pub const REQUIRED_FILES: [&str; 3] = ["2-Coordinates.txt", "3-Points.zip", "4-Garmin.zip"];
const MAX_ENTRIES: usize = 100_000;
const MAX_LISTING: usize = 8 * 1024 * 1024;
const MAX_BYTES: u64 = 50 * 1024 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct Plan {
    name: String,
    root: Url,
    entries: Vec<Entry>,
}

/// Select root entries only. Selected directories are recursive except
/// 10-Tracks, a reserved local work directory, always empty on HTTPS.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    Minimal,
    WithoutPrint,
    #[default]
    Full,
}

impl Scope {
    pub fn from_index(index: i32) -> Option<Self> {
        match index { 0 => Some(Self::Minimal), 1 => Some(Self::WithoutPrint), 2 => Some(Self::Full), _ => None }
    }

    pub fn index(self) -> i32 {
        match self { Self::Minimal => 0, Self::WithoutPrint => 1, Self::Full => 2 }
    }

    fn includes(self, entry: &Entry) -> bool {
        if self == Self::Full { return true; }
        if entry.directory && entry.path == Path::new("10-Tracks") { return true; }
        let last = if self == Self::Minimal { 4 } else { 8 };
        numbered_prefix(&entry.path).is_some_and(|n| (1..=last).contains(&n))
    }
}

impl Plan {
    /// Validated single-component destination directory name.
    pub fn name(&self) -> &str { &self.name }

    /// Number of selected root files/directories. Nested listing sizes are
    /// unknown until transfer. No request or filesystem change is made here.
    pub fn root_entry_count(&self, scope: Scope) -> usize {
        self.entries.iter().filter(|entry| scope.includes(entry)).count()
    }
}

#[derive(Debug, Clone)]
struct Entry { url: Url, path: PathBuf, directory: bool }

// Progress counts published files, not bytes. Nested listings are discovered
// in priority order; the known file count can grow during the download.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProgressPhase {
    #[default]
    Scanning,
    Downloading,
    Extracting,
    Publishing,
    CheckingFtp,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ProgressSnapshot {
    pub phase: ProgressPhase,
    pub files: usize,
    pub completed: usize,
    pub bytes: u64,
    pub pending_directories: usize,
    pub cancelled: bool,
    /// All three required root files have completed publication, including
    /// successful extraction of their ZIP contents. Not a map-decoder check.
    pub core_ready: bool,
}

impl ProgressSnapshot {
    pub fn percent(&self) -> f32 {
        if self.files == 0 { return 0.0; }
        let percent = 100.0 * self.completed.min(self.files) as f32 / self.files as f32;
        percent.clamp(0.0, if self.pending_directories > 0 { 99.0 } else { 100.0 })
    }
}

// The worker publishes small snapshots; no message is queued for every chunk.
#[derive(Debug, Clone, Default)]
pub struct Progress(Arc<Mutex<ProgressSnapshot>>, Arc<tokio::sync::Notify>);

impl Progress {
    pub fn snapshot(&self) -> ProgressSnapshot {
        *self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn cancel(&self) {
        self.update(|p| p.cancelled = true);
        self.1.notify_one();
    }

    fn check_cancelled(&self) -> Result<(), Error> {
        if self.snapshot().cancelled { Err(Error::Cancelled) } else { Ok(()) }
    }

    /// One active cancellation waiter per task; use separate tokens for
    /// independent tasks (for example HTTPS transfer and FTP read).
    pub async fn cancelled(&self) {
        if !self.snapshot().cancelled { self.1.notified().await; }
    }

    /// The desktop adapter may continue with the optional FTP preflight
    /// after a successful HTTPS transfer.
    pub fn checking_ftp(&self) {
        self.update(|p| p.phase = ProgressPhase::CheckingFtp);
    }

    fn update(&self, change: impl FnOnce(&mut ProgressSnapshot)) {
        change(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()));
    }
}

/// Keep error categories until the GUI formats them in the current locale.
#[derive(Debug, Clone)]
pub enum Error {
    NotFound,
    AlreadyExists,
    Failed(String),
    Cancelled,
    Partial { path: PathBuf, cause: Box<Error> },
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("Map kit not found"),
            Self::AlreadyExists => f.write_str("The kit folder already exists. Choose another destination."),
            Self::Failed(detail) => write!(f, "Failed to download kit: {detail}"),
            Self::Cancelled => f.write_str("Download cancelled."),
            Self::Partial { path, cause } => write!(f, "{cause} Published files remain in: {}", path.display()),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Partial { cause, .. } => Some(cause.as_ref()),
            _ => None,
        }
    }
}
fn fail(e: impl std::fmt::Display) -> Error { Error::Failed(e.to_string()) }

// A portable, single filename: no traversal, device names, ADS, separators,
// or Windows trailing-dot/space aliases. Keep actual Unicode names intact.
pub fn safe_name(name: &str) -> bool {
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
    REQUIRED_FILES.iter().all(|name| entries.iter().any(|e| !e.directory && e.path == Path::new(name)))
}

async fn read_listing(client: &Client, url: &Url, root: &Url) -> Result<Vec<Entry>, Error> {
    let mut response = client.get(url.clone()).timeout(Duration::from_secs(60)).send().await.map_err(fail)?;
    if response.status() == reqwest::StatusCode::NOT_FOUND || response.status() == reqwest::StatusCode::GONE {
        return Err(Error::NotFound);
    }
    if response.status() != reqwest::StatusCode::OK { return Err(fail(response.status())); }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(fail)? {
        if bytes.len().saturating_add(chunk.len()) > MAX_LISTING { return Err(fail("Directory listing too large")); }
        bytes.extend_from_slice(&chunk);
    }
    listing(&String::from_utf8_lossy(&bytes), url, root)
}

/// The first request checks the standard's three root files before asking
/// for the destination. Directory traversal happens only after confirmation.
pub async fn check(input: String) -> Result<Plan, Error> {
    check_cancellable(input, Progress::default()).await
}

/// The same preflight with an explicit cancellation token for a desktop task.
/// No directory is created and no recursive download starts here.
pub async fn check_cancellable(input: String, progress: Progress) -> Result<Plan, Error> {
    progress.check_cancelled()?;
    let (root, name) = normalize(&input)?;
    let client = client()?;
    let entries = tokio::select! {
        biased;
        _ = progress.cancelled() => return Err(Error::Cancelled),
        result = read_listing(&client, &root, &root) => result?,
    };
    progress.check_cancelled()?;
    if !has_required(&entries) { return Err(Error::NotFound); }
    Ok(Plan { root, name, entries })
}

async fn download_file(client: &Client, url: &Url, destination: &Path, total: &mut u64, progress: &Progress) -> Result<(), Error> {
    let mut response = tokio::select! {
        biased;
        _ = progress.cancelled() => return Err(Error::Cancelled),
        result = client.get(url.clone()).send() => result.map_err(fail)?,
    };
    if response.status() != reqwest::StatusCode::OK { return Err(fail(format!("{}: {}", url, response.status()))); }
    let expected = response.content_length();
    if expected.is_some_and(|size| size > MAX_BYTES.saturating_sub(*total)) {
        return Err(fail("Download size limit exceeded"));
    }
    let mut file = tokio::fs::OpenOptions::new().write(true).create_new(true).open(destination).await.map_err(fail)?;
    let mut received = 0u64;
    loop {
        let chunk = tokio::select! {
            biased;
            _ = progress.cancelled() => return Err(Error::Cancelled),
            result = response.chunk() => result.map_err(fail)?,
        };
        let Some(chunk) = chunk else { break };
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

/// Read authoritative GPX bytes from the points archive itself. Extracted
/// files can be absent, or replaced by a later ZIP with the same member name.
/// Keep an optional, safe extracted path solely for the adjacent Wiki layer.
/// Never re-extract or read GPX contents from the working directory here.
pub(crate) fn points_grid_members(root: &Path) -> Result<Vec<(PathBuf, Option<PathBuf>, Vec<u8>)>, Error> {
    points_entries(root, |path| path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("gpx")))
}

/// The exact original GPX bytes and basename, even if the extracted member
/// no longer exists. Match the opened kit's reference grid, not a GPX from
/// 10-Tracks or a grid embedded in the current portable session.
#[cfg(feature = "ftp")]
pub fn points_grid_for_upload(root: &Path, expected: &grid::Grid) -> Result<Option<(String, Vec<u8>)>, Error> {
    for (relative, _, bytes) in points_grid_members(root)? {
        if !grid::Grid::from_gpx(&geoio::text::decode(&bytes)).is_ok_and(|g| g.nodes == expected.nodes) { continue; }
        let name = relative.file_name().and_then(|n| n.to_str())
            .filter(|n| safe_name(n) && n.trim_start() == *n && n.len() <= 240)
            .ok_or_else(|| fail("Unsafe points GPX basename"))?;
        return Ok(Some((name.to_owned(), bytes)));
    }
    Ok(None)
}

/// Optional Wiki files use an independent budget. A bad WPT must never
/// disqualify the reference grid or affect FTP uploads.
pub(crate) fn points_entries(root: &Path, accept: impl Fn(&Path) -> bool)
    -> Result<Vec<(PathBuf, Option<PathBuf>, Vec<u8>)>, Error> {
    use std::io::Read;
    const MAX_MEMBER: u64 = 32 * 1024 * 1024;
    const MAX_TOTAL: u64 = 64 * 1024 * 1024;
    const MAX_MEMBERS: usize = 1024;
    let archive = root.join("3-Points.zip");
    let meta = std::fs::symlink_metadata(&archive).map_err(fail)?;
    if !meta.is_file() || meta.file_type().is_symlink() { return Err(fail("Unsafe points archive")); }
    let mut zip = zip::ZipArchive::new(std::fs::File::open(archive).map_err(fail)?).map_err(fail)?;
    if zip.len() > MAX_ENTRIES { return Err(fail("Too many ZIP entries")); }
    zip.validate_header_consistency().map_err(fail)?;
    let mut members = BTreeMap::new();
    let mut total = 0u64;
    for i in 0..zip.len() {
        let mut item = zip.by_index(i).map_err(fail)?;
        let name = item.name().map_err(fail)?;
        if item.is_dir() || name.ends_with('\\') { continue; }
        let relative = archive_path(name.as_ref())?;
        if !accept(&relative) { continue; }
        if item.unix_mode().is_some_and(|m| !matches!(m & 0o170000, 0 | 0o100000)) {
            return Err(fail("Unsupported points ZIP entry type"));
        }
        if members.contains_key(&relative) { return Err(fail("Duplicate points ZIP entry")); }
        let size = item.size();
        total = total.saturating_add(size);
        if size > MAX_MEMBER || total > MAX_TOTAL || members.len() >= MAX_MEMBERS {
            return Err(fail("Points ZIP size or count limit exceeded"));
        }
        let mut bytes = Vec::new();
        (&mut item).take(size + 1).read_to_end(&mut bytes).map_err(fail)?;
        if bytes.len() as u64 != size { return Err(fail("Incomplete points ZIP entry")); }
        // Missing extracted files do not prevent reading the archive. Reject
        // unsafe existing paths and never search Wiki through symlinked parents.
        let mut path = root.to_path_buf();
        let mut components = relative.components().peekable();
        let mut present = true;
        while let Some(component) = components.next() {
            path.push(component.as_os_str());
            match std::fs::symlink_metadata(&path) {
                Ok(meta) => {
                    let expected_type = if components.peek().is_some() { meta.is_dir() } else { meta.is_file() };
                    if meta.file_type().is_symlink() || !expected_type {
                        return Err(fail("Unsafe extracted points path"));
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => { present = false; break; }
                Err(error) => return Err(fail(error)),
            }
        }
        members.insert(relative, (present.then_some(path), bytes));
    }
    Ok(members.into_iter().map(|(relative, (path, bytes))| (relative, path, bytes)).collect())
}

#[derive(Default)]
struct ExtractionBudget { bytes: u64, entries: usize }

fn extract_archives(archives: &[PathBuf], budget: &mut ExtractionBudget, progress: &Progress) -> Result<(), Error> {
    use std::io::{Read, Write};
    for archive in archives {
        progress.check_cancelled()?;
        let file = std::fs::File::open(archive).map_err(fail)?;
        let mut zip = zip::ZipArchive::new(file).map_err(fail)?;
        budget.entries = budget.entries.saturating_add(zip.len());
        if budget.entries > MAX_ENTRIES { return Err(fail("Too many ZIP entries")); }
        // CVE-2026-115905: verify local and central headers before writing
        // any files from this archive. The strict check is opt-in in zip 9.
        zip.validate_header_consistency().map_err(fail)?;
        let parent = archive.parent().ok_or_else(|| fail("Missing archive parent"))?;
        for i in 0..zip.len() {
            progress.check_cancelled()?;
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
            budget.bytes = budget.bytes.saturating_add(item.size());
            if budget.bytes > MAX_BYTES { return Err(fail("Unpacked size limit exceeded")); }
            std::fs::create_dir_all(output.parent().unwrap_or(parent)).map_err(fail)?;
            // No archive entry can overwrite another entry or the ZIP itself.
            let mut out = std::fs::OpenOptions::new().write(true).create_new(true).open(&output).map_err(fail)?;
            let expected = item.size();
            let mut actual = 0u64;
            let mut buffer = [0u8; 64 * 1024];
            loop {
                progress.check_cancelled()?;
                let n = item.read(&mut buffer).map_err(fail)?;
                if n == 0 { break; }
                actual = actual.saturating_add(n as u64);
                if actual > expected { return Err(fail("ZIP entry exceeds advertised size")); }
                out.write_all(&buffer[..n]).map_err(fail)?;
            }
            if actual != expected { return Err(fail("Incomplete ZIP entry")); }
        }
    }
    Ok(())
}

#[cfg(test)]
fn extract_all(archives: &[PathBuf]) -> Result<(), Error> {
    extract_archives(archives, &mut ExtractionBudget::default(), &Progress::default())
}

// A decimal prefix is a priority, not a lexicographic string: 2 < 10.
// Numbered directories are handled in the same order as numbered files.
fn numbered_prefix(path: &Path) -> Option<u64> {
    let name = path.file_name()?.to_str()?;
    let (prefix, _) = name.split_once('-')?;
    if prefix.is_empty() || !prefix.bytes().all(|b| b.is_ascii_digit()) { return None; }
    prefix.parse().ok()
}

fn ordered(mut entries: Vec<Entry>) -> Vec<Entry> {
    entries.sort_by(|a, b| {
        let x = numbered_prefix(&a.path);
        let y = numbered_prefix(&b.path);
        (x.is_none(), x, &a.path).cmp(&(y.is_none(), y, &b.path))
    });
    entries
}

fn directory(path: &Path) -> Result<(), Error> {
    match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(fail(format!("Not a regular directory: {}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => std::fs::create_dir(path).map_err(fail),
        Err(e) => Err(fail(e)),
    }
}

fn target_directory(root: &Path, relative: &Path) -> Result<PathBuf, Error> {
    // Recheck each parent because the kit is now visible during the transfer.
    let meta = std::fs::symlink_metadata(root).map_err(fail)?;
    if !meta.is_dir() || meta.file_type().is_symlink() { return Err(fail("Missing or unsafe kit directory")); }
    let mut path = root.to_path_buf();
    for component in relative.components() {
        let std::path::Component::Normal(name) = component else { return Err(fail("Unsafe destination path")); };
        path.push(name);
        directory(&path)?;
    }
    Ok(path)
}

// Check the whole batch before publishing any file. Existing directories can
// be shared by different ZIPs, but never overwrite an already available file.
fn collect_publication(staging: &Path, dest: &Path, files: &mut Vec<(PathBuf, PathBuf)>, dirs: &mut Vec<PathBuf>) -> Result<(), Error> {
    match std::fs::symlink_metadata(dest) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => (),
        Ok(_) => return Err(fail(format!("Destination conflict: {}", dest.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(fail(e)),
    }
    dirs.push(dest.to_path_buf());
    for entry in std::fs::read_dir(staging).map_err(fail)? {
        let entry = entry.map_err(fail)?;
        let path = dest.join(entry.file_name());
        let ty = entry.file_type().map_err(fail)?;
        if ty.is_dir() {
            collect_publication(&entry.path(), &path, files, dirs)?;
        } else if ty.is_file() {
            match std::fs::symlink_metadata(&path) {
                Ok(_) => return Err(fail(format!("Destination conflict: {}", path.display()))),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(fail(e)),
            }
            files.push((entry.path(), path));
        } else { return Err(fail("Unsupported staged entry type")); }
    }
    Ok(())
}

fn publish_file(staging: &Path, destination: &Path, archive: &Path) -> Result<(), Error> {
    let mut files = Vec::new();
    let mut dirs = Vec::new();
    collect_publication(staging, destination, &mut files, &mut dirs)?;
    // Directory order is parent-first. Publish the original ZIP last, after
    // its extracted files are visible. Never expose a partly written file.
    for dir in dirs { directory(&dir)?; }
    files.sort_by(|(a, _), (b, _)| (a.as_path() == archive, a).cmp(&(b.as_path() == archive, b)));
    for (from, to) in files {
        tempfile::TempPath::try_from_path(from).map_err(fail)?
            .persist_noclobber(to).map_err(fail)?;
    }
    Ok(())
}

async fn transfer(plan: Plan, parent: &Path, destination: &Path, progress: &Progress) -> Result<(), Error> {
    let client = client()?;
    let mut queue: VecDeque<Entry> = ordered(plan.entries).into();
    progress.update(|p| {
        p.files = queue.iter().filter(|e| !e.directory).count();
        p.pending_directories = queue.len() - p.files;
    });
    let mut count = 0usize;
    let mut total = 0u64;
    let mut budget = ExtractionBudget::default();
    let mut published_required = [false; REQUIRED_FILES.len()];
    while let Some(entry) = queue.pop_front() {
        progress.check_cancelled()?;
        count += 1;
        if count > MAX_ENTRIES { return Err(fail("Too many files")); }
        // The HTTPS kit server always leaves its root 10-Tracks empty.
        // Never request that listing (nor any descendants), even if the
        // remote server unexpectedly advertises files there. Keep the same
        // priority and local directory/symlink checks as for other entries.
        if entry.path == Path::new("10-Tracks") {
            if !entry.directory { return Err(fail("10-Tracks is not a directory")); }
            target_directory(destination, &entry.path)?;
            progress.update(|p| p.pending_directories -= 1);
            continue;
        }
        if entry.directory {
            progress.update(|p| p.phase = ProgressPhase::Scanning);
            let children = tokio::select! {
                biased;
                _ = progress.cancelled() => return Err(Error::Cancelled),
                result = read_listing(&client, &entry.url, &plan.root) => result.map_err(|e| match e {
                    Error::NotFound => fail(format!("Missing directory: {}", entry.path.display())),
                    other => other,
                })?,
            };
            if queue.len().saturating_add(children.len()).saturating_add(count) > MAX_ENTRIES { return Err(fail("Too many files")); }
            target_directory(destination, &entry.path)?;
            progress.update(|p| {
                let dirs = children.iter().filter(|e| e.directory).count();
                p.files += children.len() - dirs;
                p.pending_directories = p.pending_directories - 1 + dirs;
            });
            // Depth-first: finish a numbered directory before later prefixes.
            for child in ordered(children).into_iter().rev() { queue.push_front(child); }
            continue;
        }
        let relative_parent = entry.path.parent().unwrap_or_else(|| Path::new(""));
        target_directory(destination, relative_parent)?;
        let destination_root = destination.to_path_buf();
        let relative_parent = relative_parent.to_path_buf();
        // Same filesystem as the kit, but private and outside its tree.
        let staging = tempfile::Builder::new().prefix(".foxy-kit-").tempdir_in(parent).map_err(fail)?;
        let name = entry.path.file_name().ok_or_else(|| fail("Missing filename"))?;
        let path = staging.path().join(name);
        progress.update(|p| p.phase = ProgressPhase::Downloading);
        download_file(&client, &entry.url, &path, &mut total, progress).await?;
        progress.check_cancelled()?;
        let worker_progress = progress.clone();
        budget = tokio::task::spawn_blocking(move || {
            let mut budget = budget;
            if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("zip")) {
                worker_progress.update(|p| p.phase = ProgressPhase::Extracting);
                extract_archives(&[path.clone()], &mut budget, &worker_progress)?;
            }
            worker_progress.check_cancelled()?;
            worker_progress.update(|p| p.phase = ProgressPhase::Publishing);
            // Once publication starts, finish this batch even on cancellation.
            let dest = target_directory(&destination_root, &relative_parent)?;
            publish_file(staging.path(), &dest, &path)?;
            Ok::<_, Error>(budget)
        }).await.map_err(fail)??;
        // Count only an exact root entry, after its complete publication.
        // A filename found inside some other archive cannot satisfy this.
        if let Some(i) = REQUIRED_FILES.iter().position(|name| entry.path == Path::new(*name)) {
            published_required[i] = true;
        }
        progress.update(|p| {
            p.completed += 1;
            p.core_ready = published_required.iter().all(|ready| *ready);
        });
    }
    // A server listing may omit the empty folder. Ensure a complete kit is
    // usable locally in every scope, without a network request or overwrite.
    progress.check_cancelled()?;
    target_directory(destination, Path::new("10-Tracks"))?;
    progress.update(|p| p.phase = ProgressPhase::Publishing);
    Ok(())
}

/// Preserve the original Iced API and complete-download behavior.
pub async fn download(plan: Plan, parent: PathBuf, progress: Progress) -> Result<PathBuf, Error> {
    download_scoped(plan, parent, Scope::Full, progress).await
}

pub async fn download_scoped(mut plan: Plan, parent: PathBuf, scope: Scope, progress: Progress) -> Result<PathBuf, Error> {
    progress.update(|p| *p = ProgressSnapshot { cancelled: p.cancelled, ..Default::default() });
    progress.check_cancelled()?;
    plan.entries.retain(|entry| scope.includes(entry));
    if !has_required(&plan.entries) { return Err(Error::NotFound); }
    let destination = parent.join(&plan.name);
    // Reserve the kit name immediately, without merging an existing kit.
    match std::fs::create_dir(&destination) {
        Ok(()) => (),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => return Err(Error::AlreadyExists),
        Err(e) => return Err(fail(e)),
    }
    match transfer(plan, &parent, &destination, &progress).await {
        Ok(()) => Ok(destination),
        // The kit is already usable by other applications. Never roll it back.
        Err(e) => Err(Error::Partial { path: destination, cause: Box::new(e) }),
    }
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

    #[tokio::test]
    async fn cancelled_preflight_never_starts_network_work() {
        let progress = Progress::default();
        progress.cancel();
        assert!(matches!(check_cancellable("test".into(), progress).await, Err(Error::Cancelled)));
    }

    #[tokio::test]
    async fn cancelled_download_does_not_create_destination() {
        let dir = tempfile::tempdir().unwrap();
        let (root, name) = normalize("test").unwrap();
        let plan = Plan { root, name, entries: Vec::new() };
        assert_eq!(plan.name(), "test");
        let progress = Progress::default();
        progress.cancel();
        assert!(matches!(download(plan, dir.path().to_path_buf(), progress).await, Err(Error::Cancelled)));
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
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
    fn downloaded_kit_uses_points_archive_not_an_unrelated_larger_grid() {
        const REFERENCE: &[u8] = br#"<gpx><wpt lat="55" lon="83"><name>A1</name></wpt></gpx>"#;
        const UNRELATED: &[u8] = br#"<gpx><wpt lat="56" lon="84"><name>B1</name></wpt><wpt lat="56" lon="85"><name>B2</name></wpt></gpx>"#;
        // Root, ordinary Data, and arbitrary nested archive layouts must
        // behave the same, even without any Ozi raster map.
        for member in ["reference.GPX", "Data/reference.gpx", "Points/Nested/reference.gpx"] {
            let dir = tempfile::tempdir().unwrap();
            let root = dir.path();
            std::fs::create_dir(root.join("10-Tracks")).unwrap();
            std::fs::write(root.join("10-Tracks/unrelated.gpx"), UNRELATED).unwrap();
            let archive = root.join("3-Points.zip");
            std::fs::write(&archive, zip_bytes(member, REFERENCE)).unwrap();
            extract_all(&[archive.clone()]).unwrap();
            let source = root.join(member);
            let kit = crate::local_kit::read_downloaded_kit(root).unwrap();
            assert!(kit.layers.is_empty());
            assert_eq!(kit.grid_source.as_ref(), Some(&source));
            assert_eq!(kit.grid.as_ref().unwrap().0.nodes.len(), 1);
            assert_eq!(kit.grid.as_ref().unwrap().0.nodes[0].name, "A1");
            // Legacy/manual opening is unchanged.
            assert_eq!(crate::local_kit::read_kit(root).unwrap().grid.unwrap().0.nodes.len(), 2);
            // Manual reopening prefers the archive too, while the Iced
            // legacy reader above remains unchanged. A collision with a
            // later extracted archive cannot change the reference nodes.
            std::fs::write(&source, UNRELATED).unwrap();
            for kit in [crate::local_kit::read_downloaded_kit(root).unwrap(),
                        crate::local_kit::read_kit_prefer_points(root).unwrap()] {
                assert_eq!(kit.grid.unwrap().0.nodes[0].name, "A1");
            }
            std::fs::remove_file(source).unwrap();
            let kit = crate::local_kit::read_downloaded_kit(root).unwrap();
            assert_eq!(kit.grid.unwrap().0.nodes[0].name, "A1");
            assert!(kit.grid_source.is_none());
            std::fs::write(&archive, b"invalid zip").unwrap();
            assert!(crate::local_kit::read_downloaded_kit(root).unwrap().grid.is_none());
            assert!(crate::local_kit::read_kit_prefer_points(root).unwrap().grid.is_none());
            assert_eq!(std::fs::read(root.join("10-Tracks/unrelated.gpx")).unwrap(), UNRELATED);
        }
    }

    #[test]
    fn points_archive_without_gpx_reports_missing_grid() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join("10-Tracks")).unwrap();
        std::fs::write(root.join("10-Tracks/old.gpx"), br#"<gpx><wpt lat="55" lon="83"><name>A1</name></wpt></gpx>"#).unwrap();
        std::fs::write(root.join("3-Points.zip"), zip_bytes("points.wpt", b"not GPX")).unwrap();
        let kit = crate::local_kit::read_downloaded_kit(root).unwrap();
        assert!(kit.grid.is_none());
        assert!(kit.notes.iter().any(|note| matches!(note,
            crate::local_kit::KitNote::Detail(text) if text.contains("0 GPX member(s)"))));
    }

    #[cfg(feature = "ftp")]
    #[test]
    fn upload_grid_uses_original_archive_bytes_and_name_without_extracted_member() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let bytes = br#"<gpx><wpt lat="55" lon="83"><name>A1</name></wpt></gpx>"#;
        std::fs::write(root.join("3-Points.zip"), zip_bytes("Data/reference.gpx", bytes)).unwrap();
        let expected = grid::Grid::from_gpx(&geoio::text::decode(bytes)).unwrap();
        let (name, original) = points_grid_for_upload(root, &expected).unwrap().unwrap();
        assert_eq!(name, "reference.gpx");
        assert_eq!(original.as_slice(), bytes);
        assert!(!root.join("Data").exists());
        let mut shifted = expected;
        shifted.nodes[0].lat += 0.1;
        assert!(points_grid_for_upload(root, &shifted).unwrap().is_none());
    }

    #[test]
    fn direct_points_read_rejects_traversal_without_extracting() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("kit");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("3-Points.zip"), zip_bytes("../escape.gpx", b"grid")).unwrap();
        assert!(points_grid_members(&root).is_err());
        assert!(!dir.path().join("escape.gpx").exists());
    }

    #[cfg(unix)]
    #[test]
    fn extracted_points_symlink_is_not_a_reference_grid() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let archive = root.join("3-Points.zip");
        std::fs::write(&archive, zip_bytes("Data/reference.gpx", b"grid")).unwrap();
        extract_all(&[archive]).unwrap();
        std::fs::remove_file(root.join("Data/reference.gpx")).unwrap();
        std::fs::write(root.join("other.gpx"), b"not the extracted file").unwrap();
        std::os::unix::fs::symlink(root.join("other.gpx"), root.join("Data/reference.gpx")).unwrap();
        assert!(points_grid_members(root).is_err());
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

    #[test]
    fn damaged_archive_never_reaches_publication() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let staging = tempfile::tempdir_in(dir.path()).unwrap();
        let destination = dir.path().join("kit");
        std::fs::create_dir(&destination).unwrap();
        std::fs::write(destination.join("2-Coordinates.txt"), b"already published").unwrap();
        let archive = staging.path().join("3-Points.zip");
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        writer.start_file("Data/valid.gpx", zip::write::SimpleFileOptions::default()).unwrap();
        writer.write_all(b"valid").unwrap();
        writer.start_file("../escape.gpx", zip::write::SimpleFileOptions::default()).unwrap();
        writer.write_all(b"bad").unwrap();
        std::fs::write(&archive, writer.finish().unwrap().into_inner()).unwrap();
        assert!(extract_all(&[archive]).is_err());
        drop(staging);
        assert!(!destination.join("Data").exists());
        assert!(!destination.join("3-Points.zip").exists());
        assert!(!dir.path().join("escape.gpx").exists());
        assert_eq!(std::fs::read(destination.join("2-Coordinates.txt")).unwrap(), b"already published");
    }

    #[test]
    fn priority_is_numeric_and_unnumbered_entries_are_last() {
        let (root, _) = normalize("test").unwrap();
        let html = "<a href='10-Tracks/'>T</a><a href='README'>R</a><a href='4-Garmin.zip'>G</a><a href='2-Coordinates.txt'>C</a><a href='1-Read_Me_ver_3.txt'>M</a><a href='3-Points.zip'>P</a>";
        let paths: Vec<_> = ordered(listing(html, &root, &root).unwrap()).into_iter()
            .map(|e| e.path).collect();
        assert_eq!(paths, ["1-Read_Me_ver_3.txt", "2-Coordinates.txt", "3-Points.zip", "4-Garmin.zip", "10-Tracks", "README"].map(PathBuf::from).to_vec());
    }

    #[test]
    fn progress_does_not_finish_before_discovering_directories() {
        let mut snapshot = ProgressSnapshot { files: 3, completed: 3, pending_directories: 1, ..Default::default() };
        assert!(snapshot.percent() < 100.0);
        snapshot.pending_directories = 0;
        assert_eq!(snapshot.percent(), 100.0);
    }

    #[tokio::test]
    async fn listing_distinguishes_missing_kit_outage_and_redirect() {
        use axum::{Router, routing::get, http::StatusCode, response::Redirect};
        let app = Router::new()
            .route("/gone/", get(|| async { StatusCode::GONE }))
            .route("/offline/", get(|| async { StatusCode::SERVICE_UNAVAILABLE }))
            .route("/moved/", get(|| async { Redirect::temporary("/gone/") }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = client().unwrap();
        for (path, status) in [("missing", 404), ("gone", 410), ("offline", 503), ("moved", 307)] {
            let url = Url::parse(&format!("http://{addr}/{path}/")).unwrap();
            let error = read_listing(&http, &url, &url).await.unwrap_err();
            match status {
                404 | 410 => assert!(matches!(error, Error::NotFound)),
                _ => assert!(matches!(error, Error::Failed(detail) if detail.contains(&status.to_string()))),
            }
        }
        server.abort();
    }

    #[tokio::test]
    async fn interrupted_body_and_stalled_request_leave_no_partial_files() {
        use tokio::{io::AsyncReadExt, net::TcpListener, time::timeout};
        for stall in [false, true] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let root = Url::parse(&format!("http://{}/kit/", listener.local_addr().unwrap())).unwrap();
            let progress = Progress::default();
            let signal = progress.clone();
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    request.push(stream.read_u8().await.unwrap());
                }
                stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8192\r\nConnection: close\r\n\r\nshort").await.unwrap();
                if stall {
                    while signal.snapshot().bytes == 0 { tokio::time::sleep(Duration::from_millis(5)).await; }
                    signal.cancel();
                    std::future::pending::<()>().await;
                }
            });
            let html = REQUIRED_FILES.map(|f| format!("<a href='{f}'>{f}</a>")).join("");
            let entries = listing(&html, &root, &root).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let plan = Plan { name: "kit".into(), root, entries };
            let result = timeout(Duration::from_secs(5), download(plan, dir.path().to_owned(), progress.clone())).await.unwrap();
            if stall { server.abort(); } else { server.await.unwrap(); }
            let Err(Error::Partial { path, cause }) = result else { panic!("expected partial kit") };
            if stall { assert!(matches!(*cause, Error::Cancelled)); }
            else { assert!(matches!(*cause, Error::Failed(_))); }
            assert_eq!(path, dir.path().join("kit"));
            assert_eq!(std::fs::read_dir(path).unwrap().count(), 0);
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
            assert_eq!(progress.snapshot().completed, 0);
            assert!(!progress.snapshot().core_ready);
        }
    }

    #[tokio::test]
    async fn incomplete_http_response_and_oversized_file_are_rejected_before_creation() {
        use axum::{Router, routing::get, http::StatusCode};
        let router = Router::new()
            .route("/partial", get(|| async { (StatusCode::PARTIAL_CONTENT, "abc") }))
            .route("/full", get(|| async { "abc" }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data.txt");
        let partial = Url::parse(&format!("http://{address}/partial")).unwrap();
        let full = Url::parse(&format!("http://{address}/full")).unwrap();
        let client = Client::builder().no_proxy().timeout(Duration::from_secs(5)).build().unwrap();
        let progress = Progress::default();
        let mut total = 0;
        assert!(read_listing(&client, &partial, &partial).await.is_err());
        assert!(download_file(&client, &partial, &path, &mut total, &progress).await.is_err());
        assert!(!path.exists());
        total = MAX_BYTES - 1;
        assert!(download_file(&client, &full, &path, &mut total, &progress).await.is_err());
        assert!(!path.exists());
        assert_eq!(total, MAX_BYTES - 1);
        server.abort();
    }

    #[tokio::test]
    async fn local_http_download_publishes_in_order_and_preserves_partial_kit() {
        use axum::{Router, routing::get};
        let dir = tempfile::tempdir().unwrap();
        let kit = dir.path().join("test");
        let at_readme = kit.clone();
        let at_coords = kit.clone();
        let at_points = kit.clone();
        let at_garmin = kit.clone();
        let at_nested = kit.clone();
        let at_last = kit.clone();
        let cancel_progress = Progress::default();
        let cancel_at_server = cancel_progress.clone();
        // Intentionally unsorted listing and a numbered nested directory.
        let root_html = "<a href='10-Tracks/'>T</a><a href='9-Print/'>P</a><a href='11-Last.txt'>L</a><a href='4-Garmin.zip'>G</a><a href='2-Coordinates.txt'>C</a><a href='1-Read_Me_ver_3.txt'>M</a><a href='3-Points.zip'>P</a>";
        let router = Router::new()
            .route("/maps/test/", get(move || async move { root_html }))
            .route("/maps/test/1-Read_Me_ver_3.txt", get(move || async move {
                assert!(at_readme.is_dir());
                "readme"
            }))
            .route("/maps/test/2-Coordinates.txt", get(move || async move {
                assert_eq!(std::fs::read(at_coords.join("1-Read_Me_ver_3.txt")).unwrap(), b"readme");
                "coordinates"
            }))
            .route("/maps/test/3-Points.zip", get(move || async move {
                assert_eq!(std::fs::read(at_points.join("2-Coordinates.txt")).unwrap(), b"coordinates");
                zip_bytes("Data/points.gpx", b"points")
            }))
            .route("/maps/test/4-Garmin.zip", get(move || async move {
                assert!(at_garmin.join("3-Points.zip").is_file());
                assert_eq!(std::fs::read(at_garmin.join("Data/points.gpx")).unwrap(), b"points");
                zip_bytes("Garmin/map.img", b"map")
            }))
            .route("/maps/test/9-Print/", get(move || async move {
                assert!(at_nested.join("Garmin/map.img").is_file());
                "<a href='../'>Parent</a><a href='sheet.pdf'>Print</a>"
            }))
            .route("/maps/test/9-Print/sheet.pdf", get(|| async { "sheet" }))
            .route("/maps/test/11-Last.txt", get(move || async move {
                assert_eq!(std::fs::read(at_last.join("9-Print/sheet.pdf")).unwrap(), b"sheet");
                assert_eq!(std::fs::read_dir(at_last.join("10-Tracks")).unwrap().count(), 0);
                "last"
            }))
            .route("/maps/test/5-damaged.zip", get(|| async { "not a ZIP archive" }))
            .route("/maps/test/5-cancel.txt", get(move || async move {
                cancel_at_server.cancel();
                "cancelled"
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let root = Url::parse(&format!("http://{address}/maps/test/")).unwrap();
        let entries = read_listing(&client().unwrap(), &root, &root).await.unwrap();
        assert!(has_required(&entries));
        let plan = Plan { name: "test".into(), root: root.clone(), entries };
        let progress = Progress::default();
        let dest = download(plan.clone(), dir.path().to_path_buf(), progress.clone()).await.unwrap();
        let snapshot = progress.snapshot();
        assert_eq!(snapshot.phase, ProgressPhase::Publishing);
        assert_eq!(snapshot.files, 6);
        assert_eq!(snapshot.completed, 6);
        assert!(snapshot.core_ready);
        assert_eq!(snapshot.percent(), 100.0);
        assert!(snapshot.bytes > 0);
        assert_eq!(std::fs::read(dest.join("Data/points.gpx")).unwrap(), b"points");
        assert_eq!(std::fs::read(dest.join("9-Print/sheet.pdf")).unwrap(), b"sheet");
        assert_eq!(std::fs::read_dir(dest.join("10-Tracks")).unwrap().count(), 0);
        assert!(dest.join("3-Points.zip").is_file());
        // A pre-existing kit is still rejected without changing its files.
        assert!(matches!(download(plan.clone(), dir.path().to_path_buf(), Progress::default()).await, Err(Error::AlreadyExists)));
        assert_eq!(std::fs::read(dest.join("1-Read_Me_ver_3.txt")).unwrap(), b"readme");
        // Errors and cancellation keep completed files, but neither the failed
        // file nor a later priority is visible in the partial kit.
        for (name, filename, progress) in [
            ("broken", "5-missing.txt", Progress::default()),
            ("damaged", "5-damaged.zip", Progress::default()),
            ("cancelled", "5-cancel.txt", cancel_progress),
        ] {
            let mut partial = plan.clone();
            partial.name = name.into();
            partial.entries.push(Entry { url: root.join(filename).unwrap(), path: PathBuf::from(filename), directory: false });
            let result = download(partial, dir.path().to_path_buf(), progress.clone()).await;
            let partial_dest = dir.path().join(name);
            match result {
                Err(Error::Partial { path, cause }) => {
                    assert_eq!(path, partial_dest);
                    if name == "cancelled" { assert!(matches!(*cause, Error::Cancelled)); }
                    else { assert!(matches!(*cause, Error::Failed(_))); }
                }
                other => panic!("expected a partial kit: {other:?}"),
            }
            assert_eq!(progress.snapshot().completed, 4);
            assert!(progress.snapshot().core_ready);
            assert_eq!(std::fs::read(partial_dest.join("Data/points.gpx")).unwrap(), b"points");
            assert!(partial_dest.join("4-Garmin.zip").is_file());
            assert!(!partial_dest.join(filename).exists());
            assert!(!partial_dest.join("10-Tracks").exists());
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 4);
        server.abort();
    }

    #[test]
    fn scope_selects_root_prefixes_without_matching_10_or_11_as_1() {
        let (root, name) = normalize("test").unwrap();
        let html = "<a href='1-Readme.txt'>1</a><a href='2-Coordinates.txt'>2</a><a href='3-Points.zip'>3</a><a href='4-Garmin.zip'>4</a><a href='6-Ozi/'>6</a><a href='8-Android/'>8</a><a href='9-Print/'>9</a><a href='10-Tracks/'>10</a><a href='11-Extra.txt'>11</a><a href='README'>R</a>";
        let plan = Plan { name, entries: listing(html, &root, &root).unwrap(), root };
        for (scope, expected) in [(Scope::Minimal, 5), (Scope::WithoutPrint, 7), (Scope::Full, 10)] {
            assert_eq!(plan.root_entry_count(scope), expected);
            let selected: Vec<_> = plan.entries.iter().filter(|e| scope.includes(e)).cloned().collect();
            assert!(has_required(&selected));
            assert!(selected.iter().any(|e| e.path == Path::new("10-Tracks")));
            assert_eq!(selected.iter().any(|e| e.path == Path::new("9-Print")), scope == Scope::Full);
            assert_eq!(Scope::from_index(scope.index()), Some(scope));
        }
        assert_eq!(Scope::from_index(-1), None);
        assert_eq!(Scope::default(), Scope::Full);
    }

    #[tokio::test]
    async fn scoped_download_only_requests_selected_roots_and_never_lists_tracks() {
        use axum::{Router, routing::get};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let optional_requests = Arc::new(AtomicUsize::new(0));
        let print_requests = Arc::new(AtomicUsize::new(0));
        let optional_at_server = optional_requests.clone();
        let print_at_server = print_requests.clone();
        let tracks_requests = Arc::new(AtomicUsize::new(0));
        let tracks_at_server = tracks_requests.clone();
        let cancel_early = Progress::default();
        let cancel_at_server = cancel_early.clone();
        let dir = tempfile::tempdir().unwrap();
        let html = "<a href='1-Readme.txt'>1</a><a href='2-Coordinates.txt'>2</a><a href='3-Points.zip'>3</a><a href='4-Garmin.zip'>4</a><a href='6-Optional.txt'>6</a><a href='9-Print.txt'>9</a><a href='10-Tracks/'>10</a>";
        let router = Router::new()
            .route("/kit/", get(move || async move { html }))
            .route("/kit/1-Readme.txt", get(|| async { "readme" }))
            .route("/kit/2-Coordinates.txt", get(|| async { "coords" }))
            .route("/kit/3-Points.zip", get(|| async { zip_bytes("Data/points.gpx", br#"<gpx><wpt lat="55" lon="83"><name>A1</name></wpt></gpx>"#) }))
            .route("/kit/4-Garmin.zip", get(|| async { zip_bytes("Garmin/map.img", b"map") }))
            .route("/kit/6-Optional.txt", get(move || async move {
                optional_at_server.fetch_add(1, Ordering::Relaxed);
                "optional"
            }))
            .route("/kit/9-Print.txt", get(move || async move {
                print_at_server.fetch_add(1, Ordering::Relaxed);
                "print"
            }))
            .route("/kit/cancel.zip", get(move || async move {
                cancel_at_server.cancel();
                zip_bytes("Garmin/map.img", b"map")
            }))
            .route("/kit/10-Tracks/", get(move || async move {
                tracks_at_server.fetch_add(1, Ordering::Relaxed);
                "<a href='nested/'>nested</a>"
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let root = Url::parse(&format!("http://{address}/kit/")).unwrap();
        let entries = read_listing(&client().unwrap(), &root, &root).await.unwrap();
        for (scope, expected) in [(Scope::Minimal, 4), (Scope::WithoutPrint, 5), (Scope::Full, 6)] {
            let plan = Plan { root: root.clone(), name: format!("kit-{}", scope.index()), entries: entries.clone() };
            let progress = Progress::default();
            let dest = download_scoped(plan, dir.path().to_path_buf(), scope, progress.clone()).await.unwrap();
            assert_eq!(progress.snapshot().completed, expected);
            assert_eq!(progress.snapshot().files, expected);
            assert!(progress.snapshot().core_ready);
            assert_eq!(progress.snapshot().percent(), 100.0);
            assert_eq!(std::fs::read_dir(dest.join("10-Tracks")).unwrap().count(), 0);
            assert_eq!(dest.join("6-Optional.txt").is_file(), scope != Scope::Minimal);
            assert_eq!(dest.join("9-Print.txt").is_file(), scope == Scope::Full);
            let kit = crate::local_kit::read_downloaded_kit(&dest).unwrap();
            assert_eq!(kit.grid_source.as_deref(), Some(dest.join("Data/points.gpx").as_path()));
            assert_eq!(kit.grid.unwrap().0.nodes[0].name, "A1");
        }
        assert_eq!(optional_requests.load(Ordering::Relaxed), 2);
        assert_eq!(print_requests.load(Ordering::Relaxed), 1);
        assert_eq!(tracks_requests.load(Ordering::Relaxed), 0);
        // A missing root listing entry is also OK; prepare the local folder.
        let without_tracks = entries.iter().filter(|e| e.path != Path::new("10-Tracks")).cloned().collect();
        let dest = download_scoped(Plan { root: root.clone(), name: "no-tracks-entry".into(), entries: without_tracks },
            dir.path().to_path_buf(), Scope::Minimal, Progress::default()).await.unwrap();
        assert_eq!(std::fs::read_dir(dest.join("10-Tracks")).unwrap().count(), 0);
        assert_eq!(tracks_requests.load(Ordering::Relaxed), 0);
        let mut early = entries.clone();
        early.iter_mut().find(|e| e.path == Path::new("4-Garmin.zip")).unwrap().url = root.join("cancel.zip").unwrap();
        let result = download_scoped(Plan { root: root.clone(), name: "early-cancel".into(), entries: early }, dir.path().to_path_buf(), Scope::Minimal, cancel_early.clone()).await;
        assert!(matches!(result, Err(Error::Partial { cause, .. }) if matches!(*cause, Error::Cancelled)));
        assert!(!cancel_early.snapshot().core_ready);
        assert_eq!(cancel_early.snapshot().completed, 3);
        assert!(!dir.path().join("early-cancel/4-Garmin.zip").exists());
        // A failing required ZIP must never mark the core ready, even if a
        // previous archive and coordinate file have completed publication.
        let mut entries = entries;
        entries.iter_mut().find(|e| e.path == Path::new("4-Garmin.zip")).unwrap().url = root.join("missing").unwrap();
        let progress = Progress::default();
        let result = download_scoped(Plan { root, name: "broken".into(), entries }, dir.path().to_path_buf(), Scope::Minimal, progress.clone()).await;
        assert!(matches!(result, Err(Error::Partial { .. })));
        assert!(!progress.snapshot().core_ready);
        assert_eq!(progress.snapshot().completed, 3);
        server.abort();
    }

    #[test]
    fn publication_merges_directories_but_never_replaces_files() {
        let dir = tempfile::tempdir().unwrap();
        let staging = dir.path().join("staging");
        let dest = dir.path().join("kit");
        std::fs::create_dir_all(staging.join("Data")).unwrap();
        std::fs::create_dir_all(dest.join("Data")).unwrap();
        std::fs::write(staging.join("Data/file"), b"new").unwrap();
        std::fs::write(staging.join("Data/second"), b"second").unwrap();
        let archive = staging.join("maps.zip");
        std::fs::write(&archive, b"zip").unwrap();
        std::fs::write(dest.join("Data/file"), b"old").unwrap();
        assert!(publish_file(&staging, &dest, &archive).is_err());
        assert_eq!(std::fs::read(dest.join("Data/file")).unwrap(), b"old");
        assert!(!dest.join("Data/second").exists());
        assert!(!dest.join("maps.zip").exists());
        std::fs::remove_file(dest.join("Data/file")).unwrap();
        publish_file(&staging, &dest, &archive).unwrap();
        assert_eq!(std::fs::read(dest.join("Data/file")).unwrap(), b"new");
        assert_eq!(std::fs::read(dest.join("Data/second")).unwrap(), b"second");
        assert!(dest.join("maps.zip").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn published_directory_symlink_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("kit");
        let outside = dir.path().join("outside");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("Data")).unwrap();
        assert!(target_directory(&root, Path::new("Data")).is_err());
        let staging = dir.path().join("staging");
        std::fs::create_dir_all(staging.join("Data")).unwrap();
        std::fs::write(staging.join("Data/file"), b"new").unwrap();
        assert!(publish_file(&staging, &root, &staging.join("maps.zip")).is_err());
        assert!(!outside.join("file").exists());
    }
}
