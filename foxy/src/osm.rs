use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::io::{self, Cursor, Write};
use std::fs::{self, OpenOptions};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use iced::widget::image::Handle;
use iced::task::Handle as TaskHandle;
use reqwest::Client;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use crate::BasemapSource;

pub type TileId = (u8, u32, u32);

pub const TILE_SIZE: f64 = 256.0;

// Keep both downloaded bodies and on-disk tiles bounded. A normal XYZ tile is
// 256x256; 2048 px allows higher-resolution variants without decode bombs.
const MAX_TILE_BYTES: usize = 8 * 1024 * 1024;
const MAX_TILE_DIMENSION: u32 = 2048;
static TEMP_TILE_COUNTER: AtomicU64 = AtomicU64::new(0);

pub(crate) fn format_for_source(source: BasemapSource) -> ImageFormat {
    match source {
        BasemapSource::Osm | BasemapSource::OpenTopoMap => ImageFormat::Png,
        BasemapSource::Sentinel2 | BasemapSource::Esri => ImageFormat::Jpeg,
    }
}

/// Keep the decoded image in a shareable Iced handle. Cloning the result
/// (for example after an HTTP 304) shares the pixel buffer.
#[derive(Debug, Clone)]
pub(crate) struct DecodedTile {
    pub(crate) handle: Handle,
    pub(crate) estimated_bytes: usize,
    // None is only used by the low-level decoder; HTTP loads always set a deadline.
    reusable_until: Option<u64>,
}

/// Check the real file type AND decode the full image before trusting bytes
/// from disk or HTTP. Reuse those pixels for rendering instead of asking
/// Iced to decode the same PNG/JPEG a second time.
fn decode_tile(bytes: &[u8], format: ImageFormat) -> Result<DecodedTile, String> {
    if bytes.is_empty() || bytes.len() > MAX_TILE_BYTES {
        return Err("empty or oversized map tile".into());
    }
    if image::guess_format(bytes).ok() != Some(format) {
        return Err("map tile has the wrong image format".into());
    }
    // Some JPEG decoders recover from a missing end marker by filling in
    // pixels. Such a truncated download must still be rejected as cache data.
    if format == ImageFormat::Jpeg && !bytes.windows(2).any(|b| b == [0xFF, 0xD9]) {
        return Err("truncated JPEG map tile".into());
    }
    let mut decoder = ImageReader::with_format(Cursor::new(bytes), format)
        .into_decoder().map_err(|e| format!("invalid tile header: {e}"))?;
    let dimensions = decoder.dimensions();
    if dimensions.0 == 0 || dimensions.1 == 0
        || dimensions.0 > MAX_TILE_DIMENSION || dimensions.1 > MAX_TILE_DIMENSION
    {
        return Err("map tile has invalid dimensions".into());
    }
    // Iced's encoded-image loader honours EXIF orientation. Preserve that
    // behaviour when passing predecoded pixels; absent/bad metadata is ignored.
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut decoded = DynamicImage::from_decoder(decoder)
        .map_err(|e| format!("invalid map tile: {e}"))?;
    decoded.apply_orientation(orientation);
    let rgba = decoded.into_rgba8();
    let (width, height) = rgba.dimensions();
    let pixels = rgba.into_raw();
    // Account for the retained RGBA handle and conservatively reserve another
    // RGBA-sized buffer for the renderer. This is not a measurement of RSS.
    let estimated_bytes = pixels.len().saturating_mul(2);
    Ok(DecodedTile { handle: Handle::from_rgba(width, height, pixels), estimated_bytes, reusable_until: None })
}

/// Write to an adjacent, uniquely named .part file, then rename on the same
/// filesystem. On any I/O error the temporary file is removed. A cache write
/// failure does not prevent a valid tile from being shown on the map.
fn write_tile_atomically(disk: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = disk.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "tile has no parent directory")
    })?;
    fs::create_dir_all(parent)?;
    let filename = disk.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "tile has no file name")
    })?.to_string_lossy();
    let counter = TEMP_TILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!(".{filename}.{}.{counter}.part", std::process::id()));
    let result = (|| {
        let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, disk)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

fn read_cached_tile(disk: &Path, format: ImageFormat) -> Option<DecodedTile> {
    let size = fs::metadata(disk).ok()?.len();
    if size == 0 || size > MAX_TILE_BYTES as u64 { return None; }
    let bytes = fs::read(disk).ok()?;
    decode_tile(&bytes, format).ok()
}

/// Bound network memory even if the provider omits Content-Length.
async fn read_tile_body(mut response: reqwest::Response) -> Result<Vec<u8>, String> {
    if response.content_length().is_some_and(|len| len > MAX_TILE_BYTES as u64) {
        return Err("map tile response is too large".into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
        if chunk.len() > MAX_TILE_BYTES - bytes.len() {
            return Err("map tile response is too large".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}


// A provider-wide cooldown, shared by all three hosts and surviving layer
// switches. Check at the point of HTTP dispatch, not just in the UI callback:
// an aborted or late tile request must not bypass a server's rate limit.
#[derive(Clone)]
pub(crate) struct OtmPause {
    until: Arc<Mutex<Option<Instant>>>,
    slots: Arc<tokio::sync::Semaphore>,
}

impl Default for OtmPause {
    fn default() -> Self {
        Self {
            until: Arc::new(Mutex::new(None)),
            slots: Arc::new(tokio::sync::Semaphore::new(BasemapSource::OpenTopoMap.request_limit())),
        }
    }
}

impl OtmPause {
    pub(crate) fn deadline(&self, now: Instant) -> Option<Instant> {
        (*self.until.lock().unwrap_or_else(|e| e.into_inner())).filter(|end| *end > now)
    }

    fn record(&self, status: u16, retry_after: Option<&str>, now: Instant, unix_now: u64) {
        let minimum = match status {
            403 => 15 * 60,
            429 => 5 * 60,
            _ => return,
        };
        let seconds = retry_after.and_then(|value| {
            value.trim().parse::<u64>().ok().or_else(|| {
                let date = chrono::DateTime::parse_from_rfc2822(value).ok()?;
                Some((date.timestamp().max(0) as u64).saturating_sub(unix_now))
            })
        }).unwrap_or(0).max(minimum);
        let end = now.checked_add(Duration::from_secs(seconds))
            .unwrap_or_else(|| now + Duration::from_secs(24 * 3600));
        let mut deadline = self.until.lock().unwrap_or_else(|e| e.into_inner());
        *deadline = Some(deadline.map_or(end, |old| old.max(end)));
    }
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs()
}

// Keep the ordinary image layout and store HTTP validators in a sidecar.
// Existing OpenTopoMap metadata remains readable.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
struct HttpMetadata {
    etag: Option<String>,
    #[serde(default)]
    last_modified: Option<String>,
    max_age: u64,
    fresh_until: u64,
    must_revalidate: bool,
    no_cache: bool,
}

fn header_text<'a>(headers: &'a reqwest::header::HeaderMap, name: reqwest::header::HeaderName) -> Option<&'a str> {
    headers.get(name)?.to_str().ok()
}

fn http_metadata(headers: &reqwest::header::HeaderMap, previous: Option<&HttpMetadata>, now: u64, default_max_age: u64)
    -> (HttpMetadata, bool)
{
    use reqwest::header::{AGE, CACHE_CONTROL, DATE, ETAG, EXPIRES, LAST_MODIFIED, VARY};
    let mut meta = previous.cloned().unwrap_or(HttpMetadata { max_age: default_max_age, ..Default::default() });
    if let Some(etag) = header_text(headers, ETAG) {
        meta.etag = Some(etag.to_owned());
    }
    if let Some(value) = header_text(headers, LAST_MODIFIED) {
        meta.last_modified = Some(value.to_owned());
    }
    let mut no_store = headers.get_all(VARY).iter().filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(',')).any(|v| v.trim() == "*");
    let mut max_age = None;
    if headers.contains_key(CACHE_CONTROL) {
        meta.no_cache = false;
        meta.must_revalidate = false;
        for directive in headers.get_all(CACHE_CONTROL).iter().filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(',')).map(str::trim) {
            let (name, value) = directive.split_once('=').unwrap_or((directive, ""));
            let name = name.trim();
            if name.eq_ignore_ascii_case("no-store") { no_store = true; }
            if name.eq_ignore_ascii_case("no-cache") { meta.no_cache = true; }
            if name.eq_ignore_ascii_case("must-revalidate") { meta.must_revalidate = true; }
            if name.eq_ignore_ascii_case("max-age") {
                let value = value.trim().trim_matches('"').parse::<u64>().unwrap_or(0);
                max_age = Some(max_age.map_or(value, |old: u64| old.min(value)));
            }
        }
        // A new Cache-Control field replaces the old one (also for 304).
        meta.max_age = default_max_age;
    }
    let date_seconds = |name| header_text(headers, name)
        .and_then(|value| chrono::DateTime::parse_from_rfc2822(value).ok())
        .map(|date| date.timestamp().max(0) as u64);
    let date = date_seconds(DATE).unwrap_or(now);
    if let Some(max_age) = max_age.or_else(|| headers.contains_key(EXPIRES).then(|| date_seconds(EXPIRES).map_or(0, |expires| expires.saturating_sub(date)))) {
        meta.max_age = max_age;
    }
    let age = header_text(headers, AGE).and_then(|value| value.parse::<u64>().ok()).unwrap_or(0)
        .max(now.saturating_sub(date));
    meta.fresh_until = now.saturating_add(if meta.no_cache { 0 } else { meta.max_age.saturating_sub(age) });
    (meta, no_store)
}

fn read_http_metadata(path: &Path) -> Option<HttpMetadata> {
    if fs::metadata(path).ok()?.len() > 16 * 1024 { return None; }
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

fn save_http_metadata(path: &Path, meta: &HttpMetadata) -> bool {
    let Ok(bytes) = serde_json::to_vec(meta) else { return false; };
    if let Err(e) = write_tile_atomically(path, &bytes) {
        eprintln!("cannot cache tile metadata {}: {e}", path.display());
        return false;
    }
    true
}

fn metadata_path(disk: &Path, source: BasemapSource) -> PathBuf {
    disk.with_extension(if source == BasemapSource::OpenTopoMap { "otm-meta" } else { "http-meta" })
}

fn default_freshness(source: BasemapSource) -> u64 {
    // Local fallback only when the server does not supply an explicit lifetime.
    // Keep the existing conservative OpenTopoMap policy; ESRI likewise has no
    // invented freshness period. HOT and the year-specific mosaic can use a
    // modest fallback to avoid repeated downloads of responses without a TTL.
    match source {
        BasemapSource::Osm | BasemapSource::Sentinel2 => 7 * 24 * 3600,
        BasemapSource::OpenTopoMap | BasemapSource::Esri => 0,
    }
}

fn remove_cached_pair(disk: &Path, sidecar: &Path) {
    let _ = fs::remove_file(disk);
    let _ = fs::remove_file(sidecar);
}

impl DecodedTile {
    fn with_http_policy(mut self, meta: Option<&HttpMetadata>, no_store: bool) -> Self {
        self.reusable_until = Some(if no_store { 0 } else {
            meta.filter(|m| !m.no_cache).map_or(0, |m| m.fresh_until)
        });
        self
    }
}

async fn fetch_http_tile(client: &Client, url: &str, pause: Option<&OtmPause>,
    etag: Option<&str>, last_modified: Option<&str>) -> Result<reqwest::Response, String>
{
    if pause.is_some_and(|p| p.deadline(Instant::now()).is_some()) {
        return Err("OpenTopoMap.cz: provider cooldown".into());
    }
    let mut request = client.get(url);
    if let Some(etag) = etag {
        request = request.header(reqwest::header::IF_NONE_MATCH, etag);
    }
    if let Some(value) = last_modified {
        request = request.header(reqwest::header::IF_MODIFIED_SINCE, value);
    }
    let response = request.send().await.map_err(|e| e.to_string())?;
    if let Some(pause) = pause {
        pause.record(response.status().as_u16(), header_text(response.headers(), reqwest::header::RETRY_AFTER), Instant::now(), unix_now());
    }
    Ok(response)
}

pub(crate) async fn load_http_tile(disk: &Path, client: &Client, url: &str,
    source: BasemapSource, pause: Option<&OtmPause>) -> Result<DecodedTile, String>
{
    let metadata_path = metadata_path(disk, source);
    let format = format_for_source(source);
    let cached = read_cached_tile(disk, format);
    let meta = if cached.is_some() { read_http_metadata(&metadata_path) } else {
        remove_cached_pair(disk, &metadata_path);
        None
    };
    if meta.as_ref().is_some_and(|meta| unix_now() < meta.fresh_until && !meta.no_cache) {
        if let Some(tile) = cached.as_ref() { return Ok(tile.clone().with_http_policy(meta.as_ref(), false)); }
    }
    let valid_header = |value: &str| reqwest::header::HeaderValue::from_str(value).is_ok();
    let etag = meta.as_ref().and_then(|meta| meta.etag.as_deref()).filter(|v| valid_header(v));
    let last_modified = meta.as_ref().and_then(|meta| meta.last_modified.as_deref()).filter(|v| valid_header(v));
    let allow_stale = meta.as_ref().is_none_or(|m| !m.must_revalidate && !m.no_cache);
    let result = async {
        // The extra provider-wide semaphore/cooldown is specific to OTM.
        let _slot = match pause {
            Some(p) => Some(p.slots.acquire().await.map_err(|e| e.to_string())?),
            None => None,
        };
        let response = fetch_http_tile(client, url, pause, etag, last_modified).await?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_MODIFIED && (etag.is_some() || last_modified.is_some()) {
            let tile = cached.as_ref().ok_or_else(|| "304 without a cached tile".to_owned())?;
            let (new_meta, no_store) = http_metadata(response.headers(), meta.as_ref(), unix_now(), default_freshness(source));
            if no_store || !save_http_metadata(&metadata_path, &new_meta) {
                remove_cached_pair(disk, &metadata_path);
            }
            return Ok(tile.clone().with_http_policy(Some(&new_meta), no_store));
        }
        if status != reqwest::StatusCode::OK { return Err(format!("HTTP {}", status.as_u16())); }
        let (new_meta, no_store) = http_metadata(response.headers(), None, unix_now(), default_freshness(source));
        let bytes = read_tile_body(response).await?;
        let tile = decode_tile(&bytes, format)?;
        // Never keep a validator for an older image if either write fails.
        let _ = fs::remove_file(&metadata_path);
        if no_store {
            remove_cached_pair(disk, &metadata_path);
        } else if let Err(e) = write_tile_atomically(disk, &bytes) {
            eprintln!("cannot cache tile {}: {e}", disk.display());
            remove_cached_pair(disk, &metadata_path);
        } else if !save_http_metadata(&metadata_path, &new_meta) {
            remove_cached_pair(disk, &metadata_path);
        }
        Ok(tile.with_http_policy(Some(&new_meta), no_store))
    }.await;
    match result {
        Err(error) if is_permanently_missing_tile_error(&error) => {
            remove_cached_pair(disk, &metadata_path);
            Err(error)
        }
        Err(_) if allow_stale && cached.is_some() => Ok(cached.unwrap().with_http_policy(meta.as_ref(), false)),
        other => other,
    }
}

// Bound the total number of in-flight requests, not just each batch.
pub(crate) const MAX_IN_FLIGHT: usize = 4;

// Retain a useful working set around the viewport, but do not accumulate
// every online tile ever visited in memory. Account for the RGBA handle
// and conservatively reserve an equally sized renderer buffer.
const MAX_MEMORY_TILES: usize = 256;
const MAX_MEMORY_ESTIMATED_BYTES: usize = 128 * 1024 * 1024;

#[derive(Clone, Copy)]
struct MemoryUse {
    last_access: u64,
    estimated_bytes: usize,
    reusable_until: Option<u64>,
}


// Transient failures remain retryable; a disconnected client must not leave
// permanent holes on the map. Delays are deliberately bounded to avoid
// hammering tile providers when the network is down.
#[derive(Debug, Clone, Copy)]
pub(crate) struct TileRetry {
    attempts: u32,
    retry_at: Instant,
}

impl TileRetry {
    pub(crate) fn after_failure(previous: Option<&Self>, now: Instant) -> Self {
        let attempts = previous.map_or(1, |s| s.attempts.saturating_add(1));
        let wait_secs = match attempts {
            1 => 2,
            2 => 5,
            3 => 10,
            4 => 20,
            _ => 30,
        };
        Self { attempts, retry_at: now + Duration::from_secs(wait_secs) }
    }

    pub(crate) fn ready(&self, now: Instant) -> bool {
        now >= self.retry_at
    }

    pub(crate) fn defer_until(&mut self, deadline: Instant) {
        self.retry_at = self.retry_at.max(deadline);
    }

    pub(crate) fn attempts(&self) -> u32 {
        self.attempts
    }
}

// Keep retry history for the visible tiles and a bounded set of neighbours.
// A long offline journey must not retain an entry for every failed tile.
const MAX_OFFSCREEN_RETRIES: usize = 4096;
const OFFSCREEN_RETRY_RETENTION: Duration = Duration::from_secs(300);

pub(crate) fn prune_tile_retries(
    retries: &mut HashMap<TileId, TileRetry>, visible: &[TileId], now: Instant,
) {
    if retries.is_empty() { return; }
    let visible: HashSet<_> = visible.iter().copied().collect();
    retries.retain(|id, retry| visible.contains(id)
        || now.saturating_duration_since(retry.retry_at) < OFFSCREEN_RETRY_RETENTION);
    // Evict the oldest offscreen deadlines first, never a visible retry.
    if retries.len() <= MAX_OFFSCREEN_RETRIES { return; }
    let mut offscreen: Vec<_> = retries.iter()
        .filter(|(id, _)| !visible.contains(*id))
        .map(|(id, retry)| (*id, retry.retry_at)).collect();
    let excess = offscreen.len().saturating_sub(MAX_OFFSCREEN_RETRIES);
    if excess == 0 { return; }
    offscreen.sort_unstable_by_key(|&(id, deadline)| (deadline, id));
    for (id, _) in offscreen.into_iter().take(excess) { retries.remove(&id); }
}

// Keep all scheduling decisions testable without an HTTP client or an Iced App.
// A cached None represents a genuinely missing tile (HTTP 404/410).
pub(crate) fn plan_tile_requests(
    visible: &[TileId],
    cached: &HashMap<TileId, Option<Handle>>,
    pending: &HashSet<TileId>,
    retries: &HashMap<TileId, TileRetry>,
    now: Instant,
    request_limit: usize,
) -> Vec<TileId> {
    let free_slots = request_limit.saturating_sub(pending.len());
    visible.iter().copied()
        .filter(|id| !cached.contains_key(id) && !pending.contains(id))
        .filter(|id| retries.get(id).is_none_or(|retry| retry.ready(now)))
        .take(free_slots)
        .collect()
}

// Start from tiles near the middle of the visible region. This matters when
// bandwidth is limited: central tiles should not wait behind a whole row.
pub(crate) fn prioritize_visible_tiles(tiles: &mut [TileId]) {
    let Some(min_x) = tiles.iter().map(|t| t.1).min() else { return };
    let max_x = tiles.iter().map(|t| t.1).max().unwrap_or(min_x);
    let min_y = tiles.iter().map(|t| t.2).min().unwrap_or(0);
    let max_y = tiles.iter().map(|t| t.2).max().unwrap_or(min_y);
    let mid_x2 = i128::from(min_x) + i128::from(max_x);
    let mid_y2 = i128::from(min_y) + i128::from(max_y);
    let distance = |id: &TileId| {
        let dx = 2 * i128::from(id.1) - mid_x2;
        let dy = 2 * i128::from(id.2) - mid_y2;
        dx * dx + dy * dy
    };
    tiles.sort_unstable_by_key(|id| (distance(id), *id));
}

// Each attempt has its own token: completion of an aborted request must not
// unmark a newer request for the same coordinates, even from the same source.
struct InFlightTile {
    token: u64,
    handle: TaskHandle,
}

pub(crate) fn is_permanently_missing_tile_error(error: &str) -> bool {
    matches!(error, "HTTP 404" | "HTTP 410")
}

#[derive(Debug, Clone, Copy)]
pub struct OsmCacheConfig {
    pub max_age_days: u64,
    pub max_total_size: u64,
    pub cleanup_interval_secs: u64,
}

impl Default for OsmCacheConfig {
    fn default() -> Self {
        Self {
            max_age_days: 90,
            max_total_size: 2 * 1024 * 1024 * 1024, // 2 GiB
            cleanup_interval_secs: 24 * 3600,
        }
    }
}

pub struct OsmCache {
    pub mem: RefCell<HashMap<TileId, Option<Handle>>>,
    pub pending: RefCell<HashSet<TileId>>,
    pub dir: PathBuf,
    pub source: BasemapSource,
    memory_use: RefCell<HashMap<TileId, MemoryUse>>,
    memory_clock: Cell<u64>,
    previous_view: RefCell<HashSet<TileId>>,
    in_flight: HashMap<TileId, InFlightTile>,
    next_request_token: u64,
    pub(crate) otm_pause: OtmPause,
}

impl OsmCache {
    pub fn new(cfg: &OsmCacheConfig) -> Self {
        let dir = dirs::cache_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("foxy");       // ← без .join("osm")
        let _ = std::fs::create_dir_all(&dir);
        cleanup_if_needed(&dir, cfg);
        Self {
            mem: RefCell::new(HashMap::new()),
            pending: RefCell::new(HashSet::new()),
            dir,
            source: BasemapSource::Osm,
            memory_use: RefCell::new(HashMap::new()),
            memory_clock: Cell::new(0),
            previous_view: RefCell::new(HashSet::new()),
            in_flight: HashMap::new(),
            next_request_token: 0,
            otm_pause: OtmPause::default(),
        }
    }

    pub fn set_source(&mut self, source: BasemapSource) {
        if self.source != source {
            self.abort_all_requests();
            self.source = source;
            self.mem.borrow_mut().clear();
            self.pending.borrow_mut().clear();
            self.memory_use.borrow_mut().clear();
            self.memory_clock.set(0);
            self.previous_view.borrow_mut().clear();
        }
    }

    // A new map position releases real HTTP tasks, not just their pending
    // markers. Only visible requests continue to occupy one of four slots.
    pub(crate) fn abort_offscreen_requests(&mut self, visible: &[TileId]) {
        let visible: HashSet<TileId> = visible.iter().copied().collect();
        let old: Vec<TileId> = self.in_flight.keys().copied()
            .filter(|id| !visible.contains(id)).collect();
        for id in old {
            if let Some(request) = self.in_flight.remove(&id) {
                request.handle.abort();
            }
            self.pending.borrow_mut().remove(&id);
        }
    }

    pub(crate) fn abort_all_requests(&mut self) {
        for (_, request) in self.in_flight.drain() {
            request.handle.abort();
        }
        self.pending.borrow_mut().clear();
    }

    pub(crate) fn next_request_token(&mut self) -> u64 {
        self.next_request_token = self.next_request_token.wrapping_add(1);
        self.next_request_token
    }

    pub(crate) fn register_request(&mut self, id: TileId, token: u64, handle: TaskHandle) {
        // A previous attempt must not silently keep running in a slot.
        if let Some(previous) = self.in_flight.insert(id, InFlightTile { token, handle }) {
            previous.handle.abort();
        }
        self.pending.borrow_mut().insert(id);
    }

    // Returns false for late messages from cancelled/replaced tasks.
    pub(crate) fn finish_request(&mut self, id: TileId, token: u64) -> bool {
        if self.in_flight.get(&id).is_none_or(|r| r.token != token) {
            return false;
        }
        self.in_flight.remove(&id);
        self.pending.borrow_mut().remove(&id);
        true
    }

    pub fn disk_path(&self, id: TileId) -> PathBuf {
        let (src, ext) = match self.source {
            BasemapSource::Osm => ("osm", "png"),
            BasemapSource::OpenTopoMap => ("otm", "png"),
            BasemapSource::Sentinel2 => ("s2", "jpg"),
            BasemapSource::Esri => ("esri", "jpg"),
        };
        self.dir
            .join(src)
            .join(id.0.to_string())
            .join(id.1.to_string())
            .join(format!("{}.{}", id.2, ext))
    }

    // Touch on drawing and insertion, not on disk access or map movement.
    // The counter avoids modifying file times or relying on clock precision.
    fn touch(&self, id: TileId, cost: Option<usize>) {
        let tick = self.memory_clock.get().saturating_add(1);
        self.memory_clock.set(tick);
        let mut usage = self.memory_use.borrow_mut();
        let entry = usage.entry(id).or_insert(MemoryUse {
            last_access: tick,
            estimated_bytes: cost.unwrap_or(0),
            reusable_until: None,
        });
        entry.last_access = tick;
        if let Some(cost) = cost {
            entry.estimated_bytes = cost;
        }
    }

    pub fn get(&self, id: TileId) -> Option<Option<Handle>> {
        let tile = self.mem.borrow().get(&id).cloned();
        if tile.is_some() {
            self.touch(id, None);
        }
        tile
    }

    pub fn insert(&self, id: TileId, h: Option<Handle>, estimated_bytes: usize) {
        self.mem.borrow_mut().insert(id, h);
        self.touch(id, Some(estimated_bytes));
        if let Some(entry) = self.memory_use.borrow_mut().get_mut(&id) {
            entry.reusable_until = None;
        }
    }

    pub(crate) fn insert_decoded(&self, id: TileId, tile: DecodedTile) {
        self.insert(id, Some(tile.handle), tile.estimated_bytes);
        if let Some(entry) = self.memory_use.borrow_mut().get_mut(&id) {
            entry.reusable_until = tile.reusable_until;
        }
    }

    // Protect all currently visible tiles, even if an unusually large window
    // requires more than the nominal budget. Never cause a visible tile to be
    // evicted and immediately re-requested by the next scheduler pass.
    pub(crate) fn memory_stats(&self) -> (usize, usize) {
        let tiles = self.mem.borrow();
        let usage = self.memory_use.borrow();
        let bytes = tiles.keys().fold(0usize, |total, id|
            total.saturating_add(usage.get(id).map_or(0, |u| u.estimated_bytes)));
        (tiles.len(), bytes)
    }

    pub fn prune_for_view(&self, visible: &[TileId]) -> bool {
        let current: HashSet<_> = visible.iter().copied().collect();
        let mut previous = self.previous_view.borrow_mut();
        let now = unix_now();
        let mut changed_visible = false;
        // Active display is not a new HTTP cache lookup. Expired and no-store
        // images can finish their continuous display, but cannot be reused on
        // a later visit. This avoids an immediate re-request loop for max-age=0.
        {
            let mut tiles = self.mem.borrow_mut();
            let mut usage = self.memory_use.borrow_mut();
            usage.retain(|id, entry| {
                let keep = entry.reusable_until.is_none_or(|end| now < end)
                    || (current.contains(id) && previous.contains(id));
                if !keep {
                    tiles.remove(id);
                    changed_visible |= current.contains(id);
                }
                keep
            });
        }
        *previous = current;
        self.prune_with_limits(visible, MAX_MEMORY_TILES, MAX_MEMORY_ESTIMATED_BYTES);
        changed_visible
    }

    fn prune_with_limits(&self, visible: &[TileId], max_tiles: usize, max_bytes: usize) {
        let mut tiles = self.mem.borrow_mut();
        let mut usage = self.memory_use.borrow_mut();
        let mut estimated_total = tiles.keys().fold(0usize, |total, id| {
            total.saturating_add(usage.get(id).map_or(0, |u| u.estimated_bytes))
        });
        if tiles.len() <= max_tiles && estimated_total <= max_bytes {
            return;
        }

        let protected: HashSet<TileId> = visible.iter().copied().collect();
        let mut candidates: Vec<(TileId, u64)> = tiles.keys()
            .filter(|id| !protected.contains(*id))
            .map(|id| (*id, usage.get(id).map_or(0, |u| u.last_access)))
            .collect();
        candidates.sort_unstable_by_key(|&(id, access)| (access, id));
        for (id, _) in candidates {
            if tiles.len() <= max_tiles && estimated_total <= max_bytes {
                break;
            }
            tiles.remove(&id);
            if let Some(removed) = usage.remove(&id) {
                estimated_total = estimated_total.saturating_sub(removed.estimated_bytes);
            }
        }
    }

}

struct CacheFile {
    path: PathBuf,
    sidecar: PathBuf,
    mtime: SystemTime,
    size: u64,
}

// Only traverse real cache directories, never symlinks to other trees.
fn is_real_directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir())
}

fn collect_files(dir: &Path, source: BasemapSource, out: &mut Vec<CacheFile>) {
    if !is_real_directory(dir) { return; }
    let Ok(entries) = fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else { continue };
        if kind.is_dir() {
            collect_files(&path, source, out);
        } else if kind.is_file() {
            let ext = if format_for_source(source) == ImageFormat::Png { "png" } else { "jpg" };
            let sidecar = metadata_path(&path, source);
            if path.extension().and_then(|s| s.to_str()) == sidecar.extension().and_then(|s| s.to_str()) {
                if !path.with_extension(ext).is_file() { let _ = fs::remove_file(&path); }
                continue;
            }
            if path.extension().and_then(|s| s.to_str()) != Some(ext) { continue; }
            if let Ok(meta) = entry.metadata() {
                if let Ok(mut mtime) = meta.modified() {
                    let mut size = meta.len();
                    if let Ok(extra) = fs::metadata(&sidecar) {
                        size = size.saturating_add(extra.len());
                        // A successful HTTP 304 renews the sidecar, not the image.
                        if let Ok(updated) = extra.modified() { mtime = mtime.max(updated); }
                    }
                    out.push(CacheFile { path, sidecar, mtime, size });
                }
            }
        }
    }
}

fn remove_cache_file(file: &CacheFile) -> bool {
    // If the image cannot be removed, preserve its validators and restrictions.
    if fs::remove_file(&file.path).is_ok() {
        let _ = fs::remove_file(&file.sidecar);
        true
    } else { false }
}

// Interrupted atomic writes can leave .part files. Sweep only online-map
// subtrees; never delete DEM .part files from the shared foxy cache root.
fn cleanup_abandoned_tile_parts(root: &Path) {
    fn visit(dir: &Path, now: SystemTime) {
        if !is_real_directory(dir) { return; }
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                visit(&path, now);
            } else if kind.is_file() {
                let Some(name) = path.file_name().and_then(|s| s.to_str()) else { continue };
                if !(name.starts_with('.') && name.ends_with(".part")
                    && (name.contains(".png.") || name.contains(".jpg.") || name.contains(".otm-meta.") || name.contains(".http-meta."))) {
                    continue;
                }
                let expired = entry.metadata().ok()
                    .and_then(|meta| meta.modified().ok())
                    .and_then(|modified| now.duration_since(modified).ok())
                    .is_some_and(|age| age > Duration::from_secs(24 * 3600));
                if expired { let _ = fs::remove_file(path); }
            }
        }
    }
    let now = SystemTime::now();
    for source in ["osm", "otm", "s2", "esri"] {
        visit(&root.join(source), now);
    }
}

fn remove_empty_dirs(dir: &Path) {
    if !is_real_directory(dir) { return; }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            remove_empty_dirs(&path);
            if std::fs::read_dir(&path)
                .map(|mut d| d.next().is_none())
                .unwrap_or(false)
            {
                let _ = std::fs::remove_dir(&path);
            }
        }
    }
}

fn cleanup_cache(dir: &Path, cfg: &OsmCacheConfig) {
    let now = SystemTime::now();
    let max_age = Duration::from_secs(cfg.max_age_days * 24 * 3600);

    let mut files: Vec<CacheFile> = Vec::new();
    let sources = [("osm", BasemapSource::Osm), ("otm", BasemapSource::OpenTopoMap),
        ("s2", BasemapSource::Sentinel2), ("esri", BasemapSource::Esri)];
    for (name, source) in sources { collect_files(&dir.join(name), source, &mut files); }
    let mut total_size: u64 = files.iter().map(|f| f.size).sum();

    // Проход 1: удалить всё старше max_age_days.
    files.retain(|f| {
        if now
            .duration_since(f.mtime)
            .map(|age| age > max_age)
            .unwrap_or(false)
        {
            if remove_cache_file(f) {
                total_size = total_size.saturating_sub(f.size);
                return false;
            }
        }
        true
    });

    // Проход 2: если всё ещё больше max_total_size — удалить самые старые.
    if total_size > cfg.max_total_size {
        files.sort_by(|a, b| a.mtime.cmp(&b.mtime));
        for f in &files {
            if total_size <= cfg.max_total_size {
                break;
            }
            if remove_cache_file(f) {
                total_size = total_size.saturating_sub(f.size);
            }
        }
    }

    // Sweep abandoned online tile writes without touching DEM cache.
    cleanup_abandoned_tile_parts(dir);

    // Проход 3: убрать пустые подкаталоги.
    for (name, _) in sources { remove_empty_dirs(&dir.join(name)); }
}

fn cleanup_if_needed(dir: &Path, cfg: &OsmCacheConfig) {
    let marker = dir.join(".last_cleanup");
    let now = SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    if let Ok(content) = std::fs::read_to_string(&marker) {
        if let Ok(last) = content.trim().parse::<u64>() {
            if now.saturating_sub(last) < cfg.cleanup_interval_secs {
                return;
            }
        }
    }

    cleanup_cache(dir, cfg);
    let _ = std::fs::write(&marker, now.to_string());
}

pub fn client() -> Client {
    let user_agent = format!(
        "FoxyXplorer/{} (+https://github.com/grantbor/FoxyXplorer)",
        env!("CARGO_PKG_VERSION")
    );
    Client::builder()
        .user_agent(user_agent)
        .timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(10))
        .https_only(true)
        .build()
        .expect("reqwest client")
}

/// Зум OSM под текущий масштаб (метров на пиксель экрана).
pub fn zoom_for_scale(scale_m_per_px: f64, lat_deg: f64) -> u8 {
    let coslat = lat_deg.to_radians().cos().abs().max(1e-6);
    let ideal = (156543.03392 * coslat / scale_m_per_px).log2();
    (ideal.round() as i32).clamp(0, 19) as u8
}

/// Мировые пиксели Web Mercator по (lon, lat, z).
fn world_px(lon: f64, lat: f64, z: u8) -> (f64, f64) {
    let n = TILE_SIZE * 2f64.powi(z as i32);
    let x = (lon + 180.0) / 360.0 * n;
    let lat_r = lat.to_radians();
    let y = (1.0 - (lat_r.tan() + 1.0 / lat_r.cos()).ln() / std::f64::consts::PI) / 2.0 * n;
    (x, y)
}

/// Обратное: мировые пиксели → (lon, lat).
fn px_world(x: f64, y: f64, z: u8) -> (f64, f64) {
    let n = TILE_SIZE * 2f64.powi(z as i32);
    let lon = x / n * 360.0 - 180.0;
    let lat_r = (std::f64::consts::PI * (1.0 - 2.0 * y / n)).sinh().atan();
    (lon, lat_r.to_degrees())
}

pub fn visible_tiles(
    cx: f64,
    cy: f64,
    scale: f64,
    view_w: f64,
    view_h: f64,
    zoom_bounds: (u8, u8),
) -> (u8, Vec<TileId>) {
    let (_lon_c, lat_c) = crate::util::geo::lonlat_of(cx, cy);
    let z = zoom_for_scale(scale, lat_c).clamp(zoom_bounds.0, zoom_bounds.1);

    let half_w_m = view_w / 2.0 * scale;
    let half_h_m = view_h / 2.0 * scale;

    let corners = [
        (cx - half_w_m, cy + half_h_m), // NW
        (cx + half_w_m, cy - half_h_m), // SE
    ];

    let mut xs = [0.0f64; 2];
    let mut ys = [0.0f64; 2];
    for (i, (mx, my)) in corners.iter().enumerate() {
        let (lon, lat) = crate::util::geo::lonlat_of(*mx, *my);
        let (px, py) = world_px(lon, lat, z);
        xs[i] = px;
        ys[i] = py;
    }

    let x0 = (xs[0].min(xs[1]) / TILE_SIZE).floor() as i64;
    let x1 = (xs[0].max(xs[1]) / TILE_SIZE).floor() as i64;
    let y0 = (ys[0].min(ys[1]) / TILE_SIZE).floor() as i64;
    let y1 = (ys[0].max(ys[1]) / TILE_SIZE).floor() as i64;

    let max_tile = (2u32.pow(z as u32) - 1) as i64;
    let mut out = Vec::new();
    for ty in y0..=y1 {
        if ty < 0 || ty > max_tile {
            continue;
        }
        for tx in x0..=x1 {
            if tx < 0 || tx > max_tile {
                continue;
            }
            out.push((z, tx as u32, ty as u32));
        }
    }
    (z, out)
}

pub fn tile_screen_rect(
    id: TileId,
    cx: f64,
    cy: f64,
    scale: f64,
    view_w: f64,
    view_h: f64,
) -> iced::Rectangle {
    let (z, tx, ty) = id;
    let (lon_tl, lat_tl) = px_world(tx as f64 * TILE_SIZE, ty as f64 * TILE_SIZE, z);
    let (lon_br, lat_br) = px_world(
        (tx as f64 + 1.0) * TILE_SIZE,
        (ty as f64 + 1.0) * TILE_SIZE,
        z,
    );
    let (mx_tl, my_tl) = crate::util::geo::merc_of(lon_tl, lat_tl);
    let (mx_br, my_br) = crate::util::geo::merc_of(lon_br, lat_br);
    let hw = view_w / 2.0;
    let hh = view_h / 2.0;
    let sx0 = hw + (mx_tl - cx) / scale;
    let sy0 = hh - (my_tl - cy) / scale;
    let sx1 = hw + (mx_br - cx) / scale;
    let sy1 = hh - (my_br - cy) / scale;
    iced::Rectangle {
        x: sx0.min(sx1) as f32,
        y: sy0.min(sy1) as f32,
        width: (sx1 - sx0).abs() as f32,
        height: (sy1 - sy0).abs() as f32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opentopomap_layer_ids_urls_and_zoom_are_compatible() {
        let source = BasemapSource::OpenTopoMap;
        assert_eq!(BasemapSource::MENU, [BasemapSource::Osm, source, BasemapSource::Sentinel2, BasemapSource::Esri]);
        for (index, expected) in [BasemapSource::Osm, BasemapSource::Sentinel2, BasemapSource::Esri, source].into_iter().enumerate() {
            assert_eq!(expected.index(), index);
            assert_eq!(BasemapSource::from_index(index), Some(expected));
        }
        assert_eq!(BasemapSource::from_index(4), None);
        assert_eq!(source.tile_url((14, 9904, 5121)), "https://tile-b.opentopomap.cz/14/9904/5121.png");
        assert_eq!(source.tile_url((15, 23954, 10398)), "https://tile-c.opentopomap.cz/15/23954/10398.png");
        assert_eq!(BasemapSource::Sentinel2.tile_url((14, 1, 2)), "https://tiles.maps.eox.at/wmts/1.0.0/s2cloudless-2024_3857/default/g/14/2/1.jpg");
        assert_eq!(BasemapSource::Esri.tile_url((19, 1, 2)), "https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/19/2/1.jpg");
        let (cx, cy) = crate::util::geo::merc_of(37.6, 55.75);
        for (scale, expected) in [(0.01, 18), (1_000_000.0, 1)] {
            let (z, tiles) = visible_tiles(cx, cy, scale, 1.0, 1.0, source.zoom_bounds());
            assert_eq!(z, expected);
            assert!(!tiles.is_empty());
            assert!(tiles.iter().all(|tile| tile.0 == expected));
        }
        let mut cache = memory_cache_for_test();
        let id = (14, 9904, 5121);
        assert_eq!(cache.disk_path(id), PathBuf::from("osm/14/9904/5121.png"));
        cache.set_source(source);
        assert_eq!(cache.disk_path(id), PathBuf::from("otm/14/9904/5121.png"));
        assert_eq!(format_for_source(source), ImageFormat::Png);
    }

    #[test]
    fn retries_expire_offscreen_but_visible_and_deferred_retries_survive() {
        let start = Instant::now();
        let now = start + Duration::from_secs(400);
        let old = TileRetry::after_failure(None, start);
        let mut deferred = old;
        deferred.defer_until(now + Duration::from_secs(600));
        let visible = (14, 1, 1);
        let expired = (14, 2, 1);
        let paused = (14, 3, 1);
        let mut retries = HashMap::from([(visible, old), (expired, old), (paused, deferred)]);
        prune_tile_retries(&mut retries, &[visible], now);
        assert!(retries.contains_key(&visible));
        assert!(!retries.contains_key(&expired));
        assert!(!retries[&paused].ready(now));
        assert_eq!(retries.len(), 2);
    }

    #[test]
    fn offline_retry_history_is_bounded_without_evicting_visible_tiles() {
        let now = Instant::now();
        let visible = (14, 0, 0);
        let mut retries = HashMap::from([(visible, TileRetry::after_failure(None, now))]);
        for x in 1..=(MAX_OFFSCREEN_RETRIES as u32 + 10) {
            retries.insert((14, x, 0), TileRetry::after_failure(None, now));
        }
        prune_tile_retries(&mut retries, &[visible], now);
        assert_eq!(retries.len(), MAX_OFFSCREEN_RETRIES + 1);
        assert!(retries.contains_key(&visible));
        assert!(!retries.contains_key(&(14, 1, 0)));
        assert!(retries.contains_key(&(14, MAX_OFFSCREEN_RETRIES as u32 + 10, 0)));
    }

    #[test]
    fn opentopomap_budget_and_cooldown_are_provider_wide() {
        let mut cache = memory_cache_for_test();
        let source = BasemapSource::OpenTopoMap;
        let visible = [(14, 1, 2), (14, 2, 2), (14, 3, 2)];
        let now = Instant::now();
        assert_eq!(plan_tile_requests(&visible, &HashMap::new(), &HashSet::new(), &HashMap::new(), now, source.request_limit()), visible[..2].to_vec());
        let pending = HashSet::from([visible[0], visible[1]]);
        assert!(plan_tile_requests(&visible, &HashMap::new(), &pending, &HashMap::new(), now, source.request_limit()).is_empty());
        cache.set_source(source);
        let shared = cache.otm_pause.clone();
        let first = shared.slots.try_acquire().unwrap();
        let second = shared.slots.try_acquire().unwrap();
        assert!(cache.otm_pause.slots.try_acquire().is_err());
        drop(first);
        assert!(cache.otm_pause.slots.try_acquire().is_ok());
        drop(second);
        shared.record(429, Some("600"), now, 0);
        cache.set_source(BasemapSource::Esri);
        cache.set_source(source);
        assert_eq!(cache.otm_pause.deadline(now), Some(now + Duration::from_secs(600)));
        shared.record(403, None, now, 0);
        let deadline = now + Duration::from_secs(900);
        assert_eq!(cache.otm_pause.deadline(now), Some(deadline));
        shared.record(429, Some("1"), now, 0);
        assert_eq!(shared.deadline(now), Some(deadline));
        assert!(shared.deadline(deadline).is_none());
        let mut retry = TileRetry::after_failure(None, now);
        retry.defer_until(deadline);
        assert!(!retry.ready(deadline - Duration::from_secs(1)));
        assert!(retry.ready(deadline));
    }

    #[test]
    fn opentopomap_http_metadata_respects_max_age_and_age() {
        use reqwest::header::{HeaderMap, HeaderValue, CACHE_CONTROL, AGE, ETAG, EXPIRES, DATE};
        let mut headers = HeaderMap::new();
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("max-age=1074"));
        headers.insert(AGE, HeaderValue::from_static("74"));
        headers.insert(ETAG, HeaderValue::from_static("\"tile-1\""));
        let (meta, no_store) = http_metadata(&headers, None, 1000, 0);
        assert_eq!(meta.fresh_until, 2000);
        assert_eq!(meta.etag.as_deref(), Some("\"tile-1\""));
        assert!(!no_store);
        // A 304 without a new cache policy retains the old max-age and ETag.
        let (updated, _) = http_metadata(&HeaderMap::new(), Some(&meta), 2000, 0);
        assert_eq!(updated.fresh_until, 3074);
        assert_eq!(updated.etag, meta.etag);
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("no-store, no-cache, must-revalidate, max-age=100"));
        let (uncached, no_store) = http_metadata(&headers, None, 1000, 0);
        assert!(no_store && uncached.no_cache && uncached.must_revalidate);
        assert_eq!(uncached.fresh_until, 1000);
        let mut expires_headers = HeaderMap::new();
        expires_headers.insert(DATE, HeaderValue::from_static("Sat, 05 Dec 2026 08:26:48 GMT"));
        expires_headers.insert(EXPIRES, HeaderValue::from_static("Sat, 05 Dec 2026 08:44:42 GMT"));
        let now = chrono::DateTime::parse_from_rfc2822("Sat, 05 Dec 2026 08:26:48 GMT").unwrap().timestamp() as u64;
        let (expires, _) = http_metadata(&expires_headers, None, now, 0);
        assert_eq!(expires.fresh_until, now + 1074);
    }

    #[tokio::test]
    async fn opentopomap_fresh_cache_and_stale_offline_fallback() {
        let dir = test_dir("otm-cache-fallback");
        let disk = dir.join("1.png");
        let sidecar = disk.with_extension("otm-meta");
        let bytes = test_tile(ImageFormat::Png);
        fs::write(&disk, &bytes).unwrap();
        let pause = OtmPause::default();
        pause.record(403, None, Instant::now(), unix_now());
        let client = Client::new();
        let mut meta = HttpMetadata { fresh_until: unix_now() + 600, must_revalidate: true, ..Default::default() };
        save_http_metadata(&sidecar, &meta);
        // With must-revalidate, only a fresh disk hit can succeed during a cooldown.
        assert_decoded_tile(load_http_tile(&disk, &client, "invalid-url", BasemapSource::OpenTopoMap, Some(&pause)).await.unwrap(), &bytes, ImageFormat::Png);
        meta.fresh_until = 0;
        save_http_metadata(&sidecar, &meta);
        assert!(load_http_tile(&disk, &client, "invalid-url", BasemapSource::OpenTopoMap, Some(&pause)).await.is_err());
        meta.must_revalidate = false;
        save_http_metadata(&sidecar, &meta);
        assert_decoded_tile(load_http_tile(&disk, &client, "invalid-url", BasemapSource::OpenTopoMap, Some(&pause)).await.unwrap(), &bytes, ImageFormat::Png);
        assert!(load_http_tile(&dir.join("missing.png"), &client, "invalid-url", BasemapSource::OpenTopoMap, Some(&pause)).await.is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn opentopomap_revalidates_expired_tile_with_etag() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let dir = test_dir("otm-etag");
        let disk = dir.join("2.png");
        let sidecar = disk.with_extension("otm-meta");
        let bytes = test_tile(ImageFormat::Png);
        fs::write(&disk, &bytes).unwrap();
        save_http_metadata(&sidecar, &HttpMetadata {
            etag: Some("\"tile-1\"".into()), max_age: 60, fresh_until: 0, ..Default::default()
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/tile.png", listener.local_addr().unwrap());
        let server = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            while !request.ends_with(b"\r\n\r\n") {
                let size = socket.read(&mut buffer).await.unwrap();
                assert!(size > 0 && request.len() < 16 * 1024);
                request.extend_from_slice(&buffer[..size]);
            }
            assert!(String::from_utf8_lossy(&request).to_ascii_lowercase().contains("if-none-match: \"tile-1\""));
            socket.write_all(b"HTTP/1.1 304 Not Modified\r\nCache-Control: max-age=600\r\nETag: \"tile-1\"\r\nConnection: close\r\n\r\n").await.unwrap();
        };
        let client = Client::builder().no_proxy().build().unwrap();
        let pause = OtmPause::default();
        let load = load_http_tile(&disk, &client, &url, BasemapSource::OpenTopoMap, Some(&pause));
        let (_, loaded) = tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(server, load) }).await.unwrap();
        assert_decoded_tile(loaded.unwrap(), &bytes, ImageFormat::Png);
        assert_eq!(fs::read(&disk).unwrap(), bytes);
        assert!(read_http_metadata(&sidecar).unwrap().fresh_until > unix_now());
        fs::remove_dir_all(dir).unwrap();
    }

    fn memory_cache_for_test() -> OsmCache {
        OsmCache {
            mem: RefCell::new(HashMap::new()),
            pending: RefCell::new(HashSet::new()),
            dir: PathBuf::new(),
            source: BasemapSource::Osm,
            memory_use: RefCell::new(HashMap::new()),
            memory_clock: Cell::new(0),
            previous_view: RefCell::new(HashSet::new()),
            in_flight: HashMap::new(),
            next_request_token: 0,
            otm_pause: OtmPause::default(),
        }
    }

    fn fake_task_handle() -> TaskHandle {
        let (_, handle) = iced::Task::<()>::none().abortable();
        handle
    }

    #[test]
    fn viewport_change_aborts_obsolete_requests_and_frees_slots() {
        let mut cache = memory_cache_for_test();
        let visible = (12, 3, 5);
        let old = (12, 9, 9);
        let first = fake_task_handle();
        let old_handle = first.clone();
        let token_1 = cache.next_request_token();
        cache.register_request(old, token_1, first);
        let second = fake_task_handle();
        let retained = second.clone();
        let token_2 = cache.next_request_token();
        cache.register_request(visible, token_2, second);

        cache.abort_offscreen_requests(&[visible]);
        assert!(old_handle.is_aborted());
        assert!(!retained.is_aborted());
        assert_eq!(cache.pending.borrow().len(), 1);
        assert!(cache.pending.borrow().contains(&visible));
        let empty = HashMap::new();
        assert_eq!(plan_tile_requests(&[(12, 4, 5)], &empty,
            &cache.pending.borrow(), &HashMap::new(), Instant::now(), MAX_IN_FLIGHT), vec![(12, 4, 5)]);
    }

    #[test]
    fn cancelled_result_cannot_replace_new_attempt_for_same_tile() {
        let mut cache = memory_cache_for_test();
        let id = (11, 42, 42);
        let token_1 = cache.next_request_token();
        let old_handle = fake_task_handle();
        let old_copy = old_handle.clone();
        cache.register_request(id, token_1, old_handle);
        cache.abort_all_requests();
        assert!(old_copy.is_aborted());

        let token_2 = cache.next_request_token();
        cache.register_request(id, token_2, fake_task_handle());
        assert!(!cache.finish_request(id, token_1));
        assert!(cache.pending.borrow().contains(&id));
        assert!(cache.finish_request(id, token_2));
        assert!(!cache.pending.borrow().contains(&id));
    }

    #[test]
    fn basemap_change_aborts_requests_and_clears_pending() {
        let mut cache = memory_cache_for_test();
        let id = (8, 2, 6);
        let handle = fake_task_handle();
        let observed = handle.clone();
        let token = cache.next_request_token();
        cache.register_request(id, token, handle);
        cache.set_source(BasemapSource::Esri);
        assert!(observed.is_aborted());
        assert!(cache.pending.borrow().is_empty());
        assert!(!cache.finish_request(id, token));
    }

    #[test]
    fn prioritize_center_tiles_instead_of_top_left_row() {
        let mut tiles: Vec<_> = (0..3).flat_map(|y| (0..3).map(move |x| (12, x, y))).collect();
        prioritize_visible_tiles(&mut tiles);
        assert_eq!(tiles[0], (12, 1, 1));
        assert!(tiles[1..5].iter().all(|id| {
            let dx = (id.1 as i32 - 1).abs();
            let dy = (id.2 as i32 - 1).abs();
            dx + dy == 1
        }));
    }

    fn fake_handle() -> Handle {
        // Memory eviction must not decode or inspect image bytes.
        Handle::from_bytes(vec![0])
    }

    #[test]
    fn memory_cache_evicts_least_recently_used_and_respects_byte_budget() {
        let cache = memory_cache_for_test();
        let ids: Vec<TileId> = (0..4).map(|x| (10, x, 5)).collect();
        for &id in &ids {
            cache.insert(id, Some(fake_handle()), 10);
        }
        // id[0] is recently drawn, while id[1] is visible and protected.
        assert!(cache.get(ids[0]).is_some());
        cache.prune_with_limits(&[ids[1]], 3, 25);
        assert_eq!(cache.mem.borrow().len(), 2);
        assert!(cache.get(ids[0]).is_some());
        assert!(cache.get(ids[1]).is_some());
        assert!(cache.get(ids[2]).is_none());
        assert!(cache.get(ids[3]).is_none());
        assert_eq!(cache.memory_use.borrow().len(), 2);
    }

    #[test]
    fn memory_cache_never_evicts_visible_tiles_even_above_budget() {
        let cache = memory_cache_for_test();
        let ids: Vec<TileId> = (0..5).map(|x| (11, x, 7)).collect();
        for &id in &ids {
            cache.insert(id, Some(fake_handle()), 1_024);
        }
        cache.prune_with_limits(&ids, 2, 2_048);
        assert_eq!(cache.mem.borrow().len(), ids.len());
        // Once the viewport changes, off-screen tiles can be removed.
        cache.prune_with_limits(&[ids[3]], 2, 2_048);
        assert_eq!(cache.mem.borrow().len(), 2);
        assert!(cache.get(ids[3]).is_some());
    }

    #[test]
    fn memory_cache_evicts_missing_markers_and_resets_on_source_change() {
        let mut cache = memory_cache_for_test();
        let missing = (12, 8, 9);
        let other = (12, 8, 10);
        cache.insert(missing, None, 1);
        cache.insert(other, Some(fake_handle()), 100);
        cache.prune_with_limits(&[other], 1, 100);
        assert!(cache.get(missing).is_none());
        assert!(cache.get(other).is_some());
        cache.pending.borrow_mut().insert(other);
        cache.set_source(BasemapSource::Esri);
        assert!(cache.mem.borrow().is_empty());
        assert!(cache.memory_use.borrow().is_empty());
        assert!(cache.pending.borrow().is_empty());
    }

    #[tokio::test]
    async fn evicted_memory_tile_remains_usable_from_disk_without_network() {
        let dir = test_dir("memory-eviction-disk");
        let disk = dir.join("17.png");
        let bytes = test_tile(ImageFormat::Png);
        fs::write(&disk, &bytes).unwrap();
        let cache = memory_cache_for_test();
        let old = (14, 10, 17);
        let visible = (14, 10, 18);
        cache.insert(old, Some(Handle::from_bytes(bytes.clone())), 100);
        cache.insert(visible, Some(fake_handle()), 100);
        cache.prune_with_limits(&[visible], 1, 100);
        assert!(cache.get(old).is_none());
        assert!(save_http_metadata(&metadata_path(&disk, BasemapSource::Osm), &HttpMetadata {
            fresh_until: unix_now() + 600, must_revalidate: true, ..Default::default()
        }));
        let loaded = load_http_tile(&disk, &Client::new(), "invalid-url", BasemapSource::Osm, None).await.unwrap();
        assert_decoded_tile(loaded, &bytes, ImageFormat::Png);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn memory_cache_estimate_includes_handle_and_renderer_pixels() {
        let bytes = test_tile(ImageFormat::Png);
        let tile = decode_tile(&bytes, ImageFormat::Png).unwrap();
        assert_eq!(tile.estimated_bytes, 2 * 2 * 4 * 2);
    }

    #[test]
    fn decoded_png_preserves_color_and_alpha() {
        let rgba = vec![255, 0, 0, 255, 0, 255, 0, 128, 0, 0, 255, 0];
        let image = image::RgbaImage::from_raw(3, 1, rgba.clone()).unwrap();
        let mut encoded = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(image).write_to(&mut encoded, ImageFormat::Png).unwrap();
        let tile = decode_tile(&encoded.into_inner(), ImageFormat::Png).unwrap();
        assert_tile_pixels(tile.clone(), 3, 1, &rgba);
        assert_eq!(tile.estimated_bytes, rgba.len() * 2);
    }

    #[test]
    fn decoded_jpeg_preserves_exif_orientation() {
        let mut encoded = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(image::RgbImage::from_fn(3, 2, |x, y| {
            image::Rgb([(x * 80) as u8, (y * 100) as u8, 40])
        })).write_to(&mut encoded, ImageFormat::Jpeg).unwrap();
        let jpeg = encoded.into_inner();
        // Insert an APP1 Exif block containing a little-endian TIFF IFD
        // with orientation=6 (rotate 90 degrees clockwise).
        let exif = b"Exif\0\0II\x2a\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0";
        let mut oriented = jpeg[..2].to_vec();
        oriented.extend_from_slice(&[0xff, 0xe1]);
        oriented.extend_from_slice(&((exif.len() + 2) as u16).to_be_bytes());
        oriented.extend_from_slice(exif);
        oriented.extend_from_slice(&jpeg[2..]);
        let expected = image::load_from_memory_with_format(&jpeg, ImageFormat::Jpeg)
            .unwrap().rotate90().into_rgba8();
        assert_tile_pixels(decode_tile(&oriented, ImageFormat::Jpeg).unwrap(),
            2, 3, expected.as_raw());
    }

    #[test]
    fn completed_tile_frees_slot_for_next_visible_tile() {
        let ids: Vec<TileId> = (0..8).map(|x| (8, x, 5)).collect();
        let cached = HashMap::new();
        let mut pending: HashSet<TileId> = ids[..4].iter().copied().collect();
        let failures = HashMap::new();
        let now = Instant::now();

        assert!(plan_tile_requests(&ids, &cached, &pending, &failures, now, MAX_IN_FLIGHT).is_empty());
        pending.remove(&ids[0]);
        assert_eq!(plan_tile_requests(&ids, &cached, &pending, &failures, now, MAX_IN_FLIGHT), vec![ids[0]]);
        // Once the completed tile is cached, the next missing tile is selected.
        let mut cached = HashMap::new();
        cached.insert(ids[0], Some(Handle::from_bytes(vec![1])));
        assert_eq!(plan_tile_requests(&ids, &cached, &pending, &failures, now, MAX_IN_FLIGHT), vec![ids[4]]);
    }

    #[test]
    fn transient_errors_wait_and_resume_without_navigation() {
        let now = Instant::now();
        let id = (10, 3, 4);
        let visible = [id];
        let cached = HashMap::new();
        let pending = HashSet::new();
        let mut retries = HashMap::new();

        for (attempt, delay) in [(1, 2), (2, 5), (3, 10), (4, 20), (5, 30), (6, 30)] {
            let fail = TileRetry::after_failure(retries.get(&id), now);
            assert_eq!(fail.attempts(), attempt);
            retries.insert(id, fail);
            assert!(plan_tile_requests(&visible, &cached, &pending, &retries,
                now + Duration::from_secs(delay - 1), MAX_IN_FLIGHT).is_empty());
            assert_eq!(plan_tile_requests(&visible, &cached, &pending, &retries,
                now + Duration::from_secs(delay), MAX_IN_FLIGHT), vec![id]);
        }
    }

    #[test]
    fn permanently_missing_tiles_are_not_retried() {
        assert!(is_permanently_missing_tile_error("HTTP 404"));
        assert!(is_permanently_missing_tile_error("HTTP 410"));
        assert!(!is_permanently_missing_tile_error("HTTP 503"));
        assert!(!is_permanently_missing_tile_error("connection reset"));

        let id = (7, 20, 21);
        let mut cached = HashMap::new();
        cached.insert(id, None);
        assert!(plan_tile_requests(&[id], &cached, &HashSet::new(),
            &HashMap::new(), Instant::now(), MAX_IN_FLIGHT).is_empty());
    }

    fn assert_tile_pixels(tile: DecodedTile, w: u32, h: u32, expected: &[u8]) {
        let Handle::Rgba { width, height, pixels, .. } = tile.handle else {
            panic!("expected a predecoded RGBA handle");
        };
        assert_eq!((width, height), (w, h));
        assert_eq!(&pixels[..], expected);
        assert_eq!(tile.estimated_bytes, expected.len() * 2);
    }

    fn assert_decoded_tile(tile: DecodedTile, encoded: &[u8], format: ImageFormat) {
        let expected = image::load_from_memory_with_format(encoded, format).unwrap().into_rgba8();
        assert_tile_pixels(tile, expected.width(), expected.height(), expected.as_raw());
    }

    fn test_tile(format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(2, 2)
            .write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    fn test_dir(name: &str) -> PathBuf {
        let n = TEMP_TILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "foxy-online-cache-{name}-{}-{n}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    // Exercise the real HTTP/cache path with a single local response. No
    // external provider requests are necessary, including for JPEG sources.
    async fn serve_tile(disk: &Path, source: BasemapSource, status: &str,
        headers: &str, body: &[u8], expected_request: Option<&str>) -> Result<DecodedTile, String>
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/tile", listener.local_addr().unwrap());
        let server = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            let mut buffer = [0; 1024];
            while !request.ends_with(b"\r\n\r\n") {
                let size = socket.read(&mut buffer).await.unwrap();
                assert!(size > 0 && request.len() < 16 * 1024);
                request.extend_from_slice(&buffer[..size]);
            }
            if let Some(expected) = expected_request {
                assert!(String::from_utf8_lossy(&request).to_ascii_lowercase().contains(expected));
            }
            let response = format!("HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            socket.write_all(response.as_bytes()).await.unwrap();
            socket.write_all(body).await.unwrap();
        };
        let client = Client::builder().no_proxy().build().unwrap();
        let load = load_http_tile(disk, &client, &url, source, None);
        let (_, loaded) = tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(server, load) }).await.unwrap();
        loaded
    }

    #[tokio::test]
    async fn valid_disk_tile_is_reused_without_network() {
        let dir = test_dir("reuse");
        let disk = dir.join("tile.png");
        let valid = test_tile(ImageFormat::Png);
        fs::write(&disk, &valid).unwrap();
        assert!(save_http_metadata(&metadata_path(&disk, BasemapSource::Osm), &HttpMetadata {
            fresh_until: unix_now() + 600, must_revalidate: true, ..Default::default()
        }));
        let result = load_http_tile(&disk, &Client::new(), "invalid-url", BasemapSource::Osm, None).await.unwrap();
        assert_decoded_tile(result, &valid, ImageFormat::Png);
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn corrupted_cached_tile_is_replaced_once_and_then_reused_offline() {
        let dir = test_dir("repair");
        let disk = dir.join("10.png");
        let valid = test_tile(ImageFormat::Png);
        fs::write(&disk, &valid[..valid.len() / 2]).unwrap();
        let received = serve_tile(&disk, BasemapSource::Osm, "200 OK", "Cache-Control: max-age=600\r\n", &valid, None).await.unwrap();
        assert_decoded_tile(received, &valid, ImageFormat::Png);
        assert_eq!(fs::read(&disk).unwrap(), valid);
        let result = load_http_tile(&disk, &Client::new(), "invalid-url", BasemapSource::Osm, None).await.unwrap();
        assert_decoded_tile(result, &valid, ImageFormat::Png);
        assert!(fs::read_dir(&dir).unwrap().all(|e| {
            !e.unwrap().file_name().to_string_lossy().ends_with(".part")
        }));
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn malformed_download_cannot_poison_cache() {
        let dir = test_dir("bad-response");
        let disk = dir.join("11.png");
        assert!(serve_tile(&disk, BasemapSource::Osm, "200 OK", "", b"<html>upstream error</html>", None).await.is_err());
        assert!(!disk.exists());
        let valid = test_tile(ImageFormat::Png);
        assert_decoded_tile(serve_tile(&disk, BasemapSource::Osm, "200 OK", "", &valid, None).await.unwrap(), &valid, ImageFormat::Png);
        assert_eq!(fs::read(&disk).unwrap(), valid);
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn unsolicited_partial_tile_cannot_poison_cache() {
        let dir = tempfile::tempdir().unwrap();
        let disk = dir.path().join("tile.png");
        let png = test_tile(ImageFormat::Png);
        assert!(serve_tile(&disk, BasemapSource::Osm, "206 Partial Content", "", &png, None).await.is_err());
        assert!(!disk.exists());
        assert!(!metadata_path(&disk, BasemapSource::Osm).exists());
    }

    #[tokio::test]
    async fn jpeg_sources_reject_png_and_truncated_files() {
        let dir = test_dir("formats");
        let disk = dir.join("12.jpg");
        let png = test_tile(ImageFormat::Png);
        let jpeg = test_tile(ImageFormat::Jpeg);
        assert!(decode_tile(&png, ImageFormat::Jpeg).is_err());
        assert!(decode_tile(&jpeg, ImageFormat::Jpeg).is_ok());
        assert!(decode_tile(&jpeg[..jpeg.len() / 2], ImageFormat::Jpeg).is_err());
        assert!(serve_tile(&disk, BasemapSource::Esri, "200 OK", "", &png, None).await.is_err());
        assert!(!disk.exists());
        assert_decoded_tile(serve_tile(&disk, BasemapSource::Esri, "200 OK", "", &jpeg, None).await.unwrap(), &jpeg, ImageFormat::Jpeg);
        assert_eq!(fs::read(&disk).unwrap(), jpeg);
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn jpeg_revalidation_uses_last_modified_and_304() {
        let dir = test_dir("last-modified");
        let disk = dir.join("7.jpg");
        let source = BasemapSource::Sentinel2;
        let jpeg = test_tile(ImageFormat::Jpeg);
        let headers = "Cache-Control: max-age=0\r\nLast-Modified: Wed, 21 Oct 2015 07:28:00 GMT\r\n";
        serve_tile(&disk, source, "200 OK", headers, &jpeg, None).await.unwrap();
        let loaded = serve_tile(&disk, source, "304 Not Modified", "Cache-Control: max-age=600\r\n", b"",
            Some("if-modified-since: wed, 21 oct 2015 07:28:00 gmt")).await.unwrap();
        assert_decoded_tile(loaded, &jpeg, ImageFormat::Jpeg);
        assert_eq!(fs::read(&disk).unwrap(), jpeg);
        assert!(read_http_metadata(&metadata_path(&disk, source)).unwrap().fresh_until > unix_now());
        fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn no_store_removes_existing_tile_and_sidecar() {
        let dir = test_dir("no-store");
        let disk = dir.join("8.png");
        let source = BasemapSource::Osm;
        let png = test_tile(ImageFormat::Png);
        serve_tile(&disk, source, "200 OK", "Cache-Control: max-age=0\r\nETag: \"old\"\r\n", &png, None).await.unwrap();
        let loaded = serve_tile(&disk, source, "200 OK", "Cache-Control: max-age=3600\r\nCache-Control: no-store\r\n", &png, Some("if-none-match: \"old\"")).await.unwrap();
        assert_eq!(loaded.reusable_until, Some(0));
        assert!(!disk.exists());
        assert!(!metadata_path(&disk, source).exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn expired_memory_tile_is_kept_for_continuous_display_but_not_next_visit() {
        let cache = memory_cache_for_test();
        let a = (10, 5, 5);
        let b = (10, 6, 5);
        cache.prune_for_view(&[a]);
        let tile = decode_tile(&test_tile(ImageFormat::Png), ImageFormat::Png).unwrap().with_http_policy(None, true);
        cache.insert_decoded(a, tile);
        cache.prune_for_view(&[a]);
        assert!(cache.get(a).is_some());
        cache.prune_for_view(&[b]);
        assert!(cache.get(a).is_none());
        cache.prune_for_view(&[a]);
        assert!(cache.get(a).is_none());
    }

    #[test]
    fn cleanup_groups_image_and_metadata_and_uses_revalidation_time() {
        let dir = test_dir("paired-cleanup");
        let disk = dir.join("s2/10/4/2.jpg");
        let unrelated = dir.join("dem/2.jpg");
        let orphan = dir.join("s2/10/4/3.http-meta");
        fs::create_dir_all(disk.parent().unwrap()).unwrap();
        fs::create_dir_all(unrelated.parent().unwrap()).unwrap();
        fs::write(&disk, b"tile").unwrap();
        fs::write(&unrelated, b"other").unwrap();
        fs::write(&orphan, b"metadata").unwrap();
        let sidecar = metadata_path(&disk, BasemapSource::Sentinel2);
        assert!(save_http_metadata(&sidecar, &HttpMetadata::default()));
        OpenOptions::new().write(true).open(&disk).unwrap().set_times(fs::FileTimes::new().set_modified(
            SystemTime::now() - Duration::from_secs(100 * 24 * 3600))).unwrap();
        cleanup_cache(&dir, &OsmCacheConfig::default());
        assert!(disk.exists() && sidecar.exists());
        assert!(!orphan.exists());
        cleanup_cache(&dir, &OsmCacheConfig { max_total_size: 0, ..Default::default() });
        assert!(!disk.exists() && !sidecar.exists());
        assert!(unrelated.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn provider_fallback_never_overrides_explicit_expiry() {
        use reqwest::header::{HeaderMap, HeaderValue, CACHE_CONTROL, EXPIRES};
        let mut headers = HeaderMap::new();
        let fallback = default_freshness(BasemapSource::Osm);
        assert_eq!(http_metadata(&headers, None, 1000, fallback).0.fresh_until, 1000 + fallback);
        assert_eq!(http_metadata(&headers, None, 1000, default_freshness(BasemapSource::OpenTopoMap)).0.fresh_until, 1000);
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("max-age=0"));
        assert_eq!(http_metadata(&headers, None, 1000, fallback).0.fresh_until, 1000);
        headers.insert(EXPIRES, HeaderValue::from_static("0"));
        headers.remove(CACHE_CONTROL);
        assert_eq!(http_metadata(&headers, None, 1000, fallback).0.fresh_until, 1000);
    }

    #[cfg(unix)]
    #[test]
    fn cleanup_does_not_follow_symlinked_source_or_subdirectory() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let external = tempfile::tempdir().unwrap();
        let tile = external.path().join("tile.png");
        let part = external.path().join(".tile.png.123.0.part");
        let empty = external.path().join("empty");
        fs::write(&tile, b"external file").unwrap();
        fs::write(&part, b"external part").unwrap();
        fs::create_dir(&empty).unwrap();
        OpenOptions::new().write(true).open(&part).unwrap().set_times(
            fs::FileTimes::new().set_modified(SystemTime::now() - Duration::from_secs(48 * 3600))
        ).unwrap();
        symlink(external.path(), root.path().join("osm")).unwrap();
        fs::create_dir(root.path().join("otm")).unwrap();
        symlink(external.path(), root.path().join("otm/linked")).unwrap();
        cleanup_cache(root.path(), &OsmCacheConfig { max_total_size: 0, ..Default::default() });
        assert!(tile.is_file() && part.is_file() && empty.is_dir());
    }

    #[test]
    fn abandoned_online_part_cleanup_does_not_touch_dem() {
        let root = test_dir("parts");
        let source_dir = root.join("osm/8/120");
        let dem_dir = root.join("dem/glo30");
        fs::create_dir_all(&source_dir).unwrap();
        fs::create_dir_all(&dem_dir).unwrap();
        let stale = source_dir.join(".4.png.123.0.part");
        let fresh = source_dir.join(".5.png.123.1.part");
        let dem = dem_dir.join("download.part");
        fs::write(&stale, b"old").unwrap();
        fs::write(&fresh, b"active").unwrap();
        fs::write(&dem, b"dem").unwrap();
        let file = OpenOptions::new().write(true).open(&stale).unwrap();
        file.set_times(fs::FileTimes::new().set_modified(
            SystemTime::now() - Duration::from_secs(48 * 3600))).unwrap();
        cleanup_abandoned_tile_parts(&root);
        assert!(!stale.exists());
        assert!(fresh.exists());
        assert!(dem.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
