//! Production XYZ HTTP cache, independent of the UI renderer and event loop.
//! The caller owns the Tokio runtime, cache root, task scheduling and images.
//! This module preserves the Iced disk layout, validators and provider policy.

use std::io::{self, Cursor, Write};
use std::fs::{self, OpenOptions};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use reqwest::Client;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};

pub type TileId = (u8, u32, u32);

// Bound the total number of in-flight requests, not just each batch.
pub const MAX_IN_FLIGHT: usize = 4;

// Interactive HOT dispatch budget and provider-specific HTTP deadline.
const HOT_DISPATCH_INTERVAL: Duration = Duration::from_millis(250);
const OTM_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BasemapSource {
    Osm,
    Sentinel2,
    Esri,
    OpenTopoMap,
}

impl BasemapSource {
    // Preserve existing numeric layer IDs; menu ordering is independent.
    pub const MENU: [Self; 4] = [Self::Osm, Self::OpenTopoMap, Self::Sentinel2, Self::Esri];

    pub const fn index(self) -> usize {
        match self { Self::Osm => 0, Self::Sentinel2 => 1, Self::Esri => 2, Self::OpenTopoMap => 3 }
    }

    pub fn from_index(index: usize) -> Option<Self> {
        Self::MENU.into_iter().find(|source| source.index() == index)
    }

    pub const fn menu_name(self) -> &'static str {
        match self {
            Self::Osm => "Openstreetmap (HOT)",
            Self::OpenTopoMap => "OpenTopoMap.cz",
            Self::Sentinel2 => "Sentinel-2 cloudless",
            Self::Esri => "ESRI World Imagery",
        }
    }

    pub const fn zoom_bounds(self) -> (u8, u8) {
        match self {
            Self::Osm | Self::Esri => (0, 19),
            Self::Sentinel2 => (0, 14),
            Self::OpenTopoMap => (1, 18),
        }
    }

    pub const fn request_limit(self) -> usize {
        match self { Self::OpenTopoMap => 2, _ => MAX_IN_FLIGHT }
    }

    pub fn tile_url(self, id: TileId) -> String {
        let (z, x, y) = id;
        match self {
            Self::Osm => format!("https://tile-a.openstreetmap.fr/hot/{z}/{x}/{y}.png"),
            Self::OpenTopoMap => {
                // Leaflet's default a/b/c sharding; a single shared request budget.
                let subdomain = ['a', 'b', 'c'][((u64::from(x) + u64::from(y)) % 3) as usize];
                format!("https://tile-{subdomain}.opentopomap.cz/{z}/{x}/{y}.png")
            }
            Self::Sentinel2 => format!("https://tiles.maps.eox.at/wmts/1.0.0/s2cloudless-2024_3857/default/g/{z}/{y}/{x}.jpg"),
            Self::Esri => format!("https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}.jpg"),
        }
    }
    /// Legacy disk layout, shared with the existing Iced cache.
    pub fn disk_path(self, root: &Path, id: TileId) -> PathBuf {
        let (src, ext) = match self {
            Self::Osm => ("osm", "png"),
            Self::OpenTopoMap => ("otm", "png"),
            Self::Sentinel2 => ("s2", "jpg"),
            Self::Esri => ("esri", "jpg"),
        };
        root.join(src).join(id.0.to_string()).join(id.1.to_string())
            .join(format!("{}.{}", id.2, ext))
    }
}

// Keep both downloaded bodies and on-disk tiles bounded. A normal XYZ tile is
// 256x256; 2048 px allows higher-resolution variants without decode bombs.
const MAX_TILE_BYTES: usize = 8 * 1024 * 1024;
const MAX_TILE_DIMENSION: u32 = 2048;
static TEMP_TILE_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn format_for_source(source: BasemapSource) -> ImageFormat {
    match source {
        BasemapSource::Osm | BasemapSource::OpenTopoMap => ImageFormat::Png,
        BasemapSource::Sentinel2 | BasemapSource::Esri => ImageFormat::Jpeg,
    }
}

/// Renderer-independent RGBA pixels. Cloning the result (for example after
/// an HTTP 304) shares the pixel buffer. No GUI handles cross this boundary.
#[derive(Debug, Clone)]
pub struct DecodedTile {
    pub width: u32,
    pub height: u32,
    pub pixels: Arc<Vec<u8>>,
    pub estimated_bytes: usize,
    // None is only used by the low-level decoder; HTTP loads always set a deadline.
    pub reusable_until: Option<u64>,
}

/// Check the real file type AND decode the full image before trusting bytes
/// from disk or HTTP. Reuse those pixels for rendering instead of asking
/// Iced to decode the same PNG/JPEG a second time.
pub fn decode_tile(bytes: &[u8], format: ImageFormat) -> Result<DecodedTile, String> {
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
    // Preserve the production decoder's EXIF orientation behaviour;
    // absent/bad metadata is ignored.
    let orientation = decoder.orientation().unwrap_or(image::metadata::Orientation::NoTransforms);
    let mut decoded = DynamicImage::from_decoder(decoder)
        .map_err(|e| format!("invalid map tile: {e}"))?;
    decoded.apply_orientation(orientation);
    let rgba = decoded.into_rgba8();
    let (width, height) = rgba.dimensions();
    let pixels = rgba.into_raw();
    // Account for the retained pixels and conservatively reserve another
    // RGBA-sized buffer for the renderer. This is not a measurement of RSS.
    let estimated_bytes = pixels.len().saturating_mul(2);
    Ok(DecodedTile { width, height, pixels: Arc::new(pixels), estimated_bytes, reusable_until: None })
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

/// Optional diagnostic context supplied by the interactive scheduler. The
/// provider service itself does not read environment variables or enable logs.
#[derive(Clone, Copy)]
pub struct TileTraceContext {
    pub id: TileId,
    pub visible_since: Instant,
    pub scheduled_at: Instant,
}

#[derive(Clone, Copy, Debug)]
enum TilePhase { DiskRead, DiskDecode, Metadata, ProviderWait, Headers, Body, Decode, DiskWrite }

struct TileTrace {
    source: BasemapSource,
    context: TileTraceContext,
    started: Instant,
    phases: [Option<Duration>; 8],
    active: Option<(TilePhase, Instant)>,
    cache_present: bool,
    http_status: Option<u16>,
    bytes: Option<usize>,
    outcome: &'static str,
    cache_write: &'static str,
    error: Option<String>,
}

impl TileTrace {
    fn new(source: BasemapSource, context: TileTraceContext) -> Self {
        Self { source, context, started: Instant::now(), phases: [None; 8], active: None,
            cache_present: false, http_status: None, bytes: None, outcome: "cancelled",
            cache_write: "-", error: None }
    }

    fn finish_phase(&mut self) {
        if let Some((phase, start)) = self.active.take() {
            let slot = &mut self.phases[phase as usize];
            *slot = Some(slot.unwrap_or_default() + start.elapsed());
        }
    }

    fn begin(&mut self, phase: TilePhase) {
        self.finish_phase();
        self.active = Some((phase, Instant::now()));
    }
}

impl Drop for TileTrace {
    fn drop(&mut self) {
        let interrupted = self.active.map(|(phase, _)| phase);
        self.finish_phase();
        let phase = |p: TilePhase| self.phases[p as usize]
            .map_or_else(|| "-".to_owned(), |d| format!("{:.1}", d.as_secs_f64() * 1000.0));
        let (z, x, y) = self.context.id;
        eprintln!(
            "[xyz-tile] source={:?} z={z} x={x} y={y} result={} cached={} http={} bytes={} visible_to_submit_ms={:.1} worker_queue_ms={:.1} disk_read_ms={} disk_decode_ms={} metadata_ms={} provider_wait_ms={} headers_ms={} body_ms={} decode_ms={} disk_write_ms={} cache_write={} worker_ms={:.1} interrupted={:?} error={:?}",
            self.source, self.outcome, self.cache_present,
            self.http_status.map_or_else(|| "-".to_owned(), |status| status.to_string()),
            self.bytes.map_or_else(|| "-".to_owned(), |bytes| bytes.to_string()),
            self.context.scheduled_at.saturating_duration_since(self.context.visible_since).as_secs_f64() * 1000.0,
            self.started.saturating_duration_since(self.context.scheduled_at).as_secs_f64() * 1000.0,
            phase(TilePhase::DiskRead), phase(TilePhase::DiskDecode), phase(TilePhase::Metadata),
            phase(TilePhase::ProviderWait), phase(TilePhase::Headers), phase(TilePhase::Body),
            phase(TilePhase::Decode), phase(TilePhase::DiskWrite), self.cache_write,
            self.started.elapsed().as_secs_f64() * 1000.0,
            if self.outcome == "cancelled" { interrupted } else { None }, self.error);
    }
}

fn read_cached_tile(disk: &Path, format: ImageFormat, mut trace: Option<&mut TileTrace>) -> Option<DecodedTile> {
    if let Some(t) = trace.as_deref_mut() { t.begin(TilePhase::DiskRead); }
    let read = (|| {
        let size = fs::metadata(disk).ok()?.len();
        if size == 0 || size > MAX_TILE_BYTES as u64 { return None; }
        fs::read(disk).ok()
    })();
    if let Some(t) = trace.as_deref_mut() { t.finish_phase(); }
    let bytes = read?;
    if let Some(t) = trace.as_deref_mut() { t.begin(TilePhase::DiskDecode); }
    let tile = decode_tile(&bytes, format).ok();
    if let Some(t) = trace.as_deref_mut() { t.finish_phase(); }
    tile
}

/// Explicit offline preview: no HTTP, no validation sidecar changes and no
/// deletion of stale or damaged files. As in the previous offline desktop
/// preview this reads the existing local snapshot, not an HTTP cache lookup.
pub fn load_cached_tile_offline(disk: &Path, source: BasemapSource) -> Option<DecodedTile> {
    if !disk.is_file() { return None; }
    read_cached_tile(disk, format_for_source(source), None)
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
pub struct OtmPause {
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
    pub fn deadline(&self, now: Instant) -> Option<Instant> {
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

pub fn unix_now() -> u64 {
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

async fn fetch_http_tile(client: &Client, url: &str, source: BasemapSource, pause: Option<&OtmPause>,
    etag: Option<&str>, last_modified: Option<&str>) -> Result<reqwest::Response, String>
{
    if pause.is_some_and(|p| p.deadline(Instant::now()).is_some()) {
        return Err("OpenTopoMap.cz: provider cooldown".into());
    }
    let mut request = client.get(url);
    // A stalled OTM request occupies one of just two provider slots.
    // Keep retries/cooldown and the default deadline for other sources unchanged.
    if source == BasemapSource::OpenTopoMap {
        request = request.timeout(OTM_REQUEST_TIMEOUT);
    }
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

/// Optional dispatch pacing for interactive clients. Fresh cache hits do not
/// consume a slot. The lock is held across the wait, so cancelling a waiter
/// cannot reserve a long sequence of future dispatch times.
#[derive(Clone, Default)]
pub struct HotPacer(Arc<tokio::sync::Mutex<Option<Instant>>>);

impl HotPacer {
    async fn wait(&self) {
        let mut last = self.0.lock().await;
        if let Some(start) = *last {
            tokio::time::sleep(HOT_DISPATCH_INTERVAL.saturating_sub(start.elapsed())).await;
        }
        *last = Some(Instant::now());
    }
}

pub async fn load_http_tile(disk: &Path, client: &Client, url: &str,
    source: BasemapSource, pause: Option<&OtmPause>) -> Result<DecodedTile, String>
{
    load_http_tile_paced(disk, client, url, source, pause, None).await
}

pub async fn load_http_tile_paced(disk: &Path, client: &Client, url: &str,
    source: BasemapSource, pause: Option<&OtmPause>, hot_pacer: Option<&HotPacer>) -> Result<DecodedTile, String>
{
    load_http_tile_traced(disk, client, url, source, pause, hot_pacer, None).await
}

pub async fn load_http_tile_traced(disk: &Path, client: &Client, url: &str,
    source: BasemapSource, pause: Option<&OtmPause>, hot_pacer: Option<&HotPacer>,
    context: Option<TileTraceContext>) -> Result<DecodedTile, String>
{
    let mut trace = context.map(|context| TileTrace::new(source, context));
    let metadata_path = metadata_path(disk, source);
    let format = format_for_source(source);
    let cached = read_cached_tile(disk, format, trace.as_mut());
    if let Some(t) = trace.as_mut() { t.cache_present = cached.is_some(); t.begin(TilePhase::Metadata); }
    let meta = if cached.is_some() { read_http_metadata(&metadata_path) } else {
        remove_cached_pair(disk, &metadata_path);
        None
    };
    if let Some(t) = trace.as_mut() { t.finish_phase(); }
    if meta.as_ref().is_some_and(|meta| unix_now() < meta.fresh_until && !meta.no_cache) {
        if let Some(tile) = cached.as_ref() {
            if let Some(t) = trace.as_mut() { t.outcome = "fresh-cache"; }
            return Ok(tile.clone().with_http_policy(meta.as_ref(), false));
        }
    }
    let valid_header = |value: &str| reqwest::header::HeaderValue::from_str(value).is_ok();
    let etag = meta.as_ref().and_then(|meta| meta.etag.as_deref()).filter(|v| valid_header(v));
    let last_modified = meta.as_ref().and_then(|meta| meta.last_modified.as_deref()).filter(|v| valid_header(v));
    let allow_stale = meta.as_ref().is_none_or(|m| !m.must_revalidate && !m.no_cache);
    let result = async {
        // The extra provider-wide semaphore/cooldown is specific to OTM.
        if let Some(t) = trace.as_mut() { t.begin(TilePhase::ProviderWait); }
        let _slot = match pause {
            Some(p) => Some(p.slots.acquire().await.map_err(|e| e.to_string())?),
            None => None,
        };
        if source == BasemapSource::Osm {
            if let Some(pacer) = hot_pacer { pacer.wait().await; }
        }
        if let Some(t) = trace.as_mut() { t.begin(TilePhase::Headers); }
        let response = fetch_http_tile(client, url, source, pause, etag, last_modified).await;
        if let Some(t) = trace.as_mut() { t.finish_phase(); }
        let response = response?;
        let status = response.status();
        if let Some(t) = trace.as_mut() { t.http_status = Some(status.as_u16()); }
        if status == reqwest::StatusCode::NOT_MODIFIED && (etag.is_some() || last_modified.is_some()) {
            let tile = cached.as_ref().ok_or_else(|| "304 without a cached tile".to_owned())?;
            let (new_meta, no_store) = http_metadata(response.headers(), meta.as_ref(), unix_now(), default_freshness(source));
            if let Some(t) = trace.as_mut() { t.begin(TilePhase::DiskWrite); }
            let saved = !no_store && save_http_metadata(&metadata_path, &new_meta);
            if !saved {
                remove_cached_pair(disk, &metadata_path);
            }
            if let Some(t) = trace.as_mut() {
                t.finish_phase();
                t.cache_write = if no_store { "no-store" } else if saved { "metadata" } else { "failed" };
                t.outcome = "revalidated";
            }
            return Ok(tile.clone().with_http_policy(Some(&new_meta), no_store));
        }
        if status != reqwest::StatusCode::OK { return Err(format!("HTTP {}", status.as_u16())); }
        let (new_meta, no_store) = http_metadata(response.headers(), None, unix_now(), default_freshness(source));
        if let Some(t) = trace.as_mut() { t.begin(TilePhase::Body); }
        let bytes = read_tile_body(response).await;
        if let Some(t) = trace.as_mut() { t.finish_phase(); }
        let bytes = bytes?;
        if let Some(t) = trace.as_mut() { t.bytes = Some(bytes.len()); t.begin(TilePhase::Decode); }
        let tile = decode_tile(&bytes, format);
        if let Some(t) = trace.as_mut() { t.finish_phase(); }
        let tile = tile?;
        // Never keep a validator for an older image if either write fails.
        if let Some(t) = trace.as_mut() { t.begin(TilePhase::DiskWrite); }
        let _ = fs::remove_file(&metadata_path);
        let write_outcome = if no_store {
            remove_cached_pair(disk, &metadata_path);
            "no-store"
        } else if let Err(e) = write_tile_atomically(disk, &bytes) {
            eprintln!("cannot cache tile {}: {e}", disk.display());
            remove_cached_pair(disk, &metadata_path);
            "failed"
        } else if !save_http_metadata(&metadata_path, &new_meta) {
            remove_cached_pair(disk, &metadata_path);
            "failed"
        } else { "stored" };
        if let Some(t) = trace.as_mut() {
            t.finish_phase();
            t.cache_write = write_outcome;
            t.outcome = "download";
        }
        Ok(tile.with_http_policy(Some(&new_meta), no_store))
    }.await;
    match result {
        Err(error) if is_permanently_missing_tile_error(&error) => {
            if let Some(t) = trace.as_mut() { t.outcome = "error"; t.error = Some(error.clone()); }
            remove_cached_pair(disk, &metadata_path);
            Err(error)
        }
        Err(error) if allow_stale && cached.is_some() => {
            if let Some(t) = trace.as_mut() { t.outcome = "stale-cache"; t.error = Some(error); }
            Ok(cached.unwrap().with_http_policy(meta.as_ref(), false))
        }
        Err(error) => {
            if let Some(t) = trace.as_mut() { t.outcome = "error"; t.error = Some(error.clone()); }
            Err(error)
        }
        other => other,
    }
}

pub fn is_permanently_missing_tile_error(error: &str) -> bool {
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

pub fn cleanup_if_needed(dir: &Path, cfg: &OsmCacheConfig) {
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

pub fn client(version: &str) -> Client {
    build_client(version, true)
}

/// OTM experiment: do not reuse pooled connections. Keep the same HTTPS,
/// TLS, timeout and User-Agent configuration as the ordinary client.
pub fn otm_client(version: &str) -> Client {
    build_client(version, false)
}

fn build_client(version: &str, reuse_connections: bool) -> Client {
    let user_agent = format!(
        "FoxyXplorer/{} (+https://github.com/grantbor/FoxyXplorer)",
        version
    );
    let builder = Client::builder()
        .user_agent(user_agent)
        .timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(10))
        .https_only(true);
    let builder = if reuse_connections { builder } else { builder.pool_max_idle_per_host(0) };
    builder.build().expect("reqwest client")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hot_pacer_spaces_dispatches() {
        let pacer = HotPacer::default();
        pacer.wait().await;
        let start = (*pacer.0.lock().await).unwrap();
        pacer.wait().await;
        let end = (*pacer.0.lock().await).unwrap();
        assert!(end.duration_since(start) >= HOT_DISPATCH_INTERVAL);
    }

    #[test]
    fn provider_ids_urls_and_disk_paths_are_stable() {
        let source = BasemapSource::OpenTopoMap;
        assert_eq!(BasemapSource::MENU, [BasemapSource::Osm, source, BasemapSource::Sentinel2, BasemapSource::Esri]);
        for (index, expected) in [BasemapSource::Osm, BasemapSource::Sentinel2, BasemapSource::Esri, source].into_iter().enumerate() {
            assert_eq!(expected.index(), index);
            assert_eq!(BasemapSource::from_index(index), Some(expected));
        }
        assert_eq!(BasemapSource::from_index(4), None);
        assert_eq!(source.tile_url((14, 9904, 5121)), "https://tile-b.opentopomap.cz/14/9904/5121.png");
        assert_eq!(source.tile_url((15, 23954, 10398)), "https://tile-c.opentopomap.cz/15/23954/10398.png");
        assert_eq!(BasemapSource::Osm.tile_url((13, 1, 2)), "https://tile-a.openstreetmap.fr/hot/13/1/2.png");
        assert_eq!(BasemapSource::Sentinel2.tile_url((14, 1, 2)), "https://tiles.maps.eox.at/wmts/1.0.0/s2cloudless-2024_3857/default/g/14/2/1.jpg");
        assert_eq!(BasemapSource::Esri.tile_url((19, 1, 2)), "https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/19/2/1.jpg");
        let id = (14, 9904, 5121);
        for (source, path, sidecar, format, bounds, limit) in [
            (BasemapSource::Osm, "osm/14/9904/5121.png", "http-meta", ImageFormat::Png, (0, 19), 4),
            (BasemapSource::OpenTopoMap, "otm/14/9904/5121.png", "otm-meta", ImageFormat::Png, (1, 18), 2),
            (BasemapSource::Sentinel2, "s2/14/9904/5121.jpg", "http-meta", ImageFormat::Jpeg, (0, 14), 4),
            (BasemapSource::Esri, "esri/14/9904/5121.jpg", "http-meta", ImageFormat::Jpeg, (0, 19), 4),
        ] {
            let disk = source.disk_path(Path::new(""), id);
            assert_eq!(disk, PathBuf::from(path));
            assert_eq!(metadata_path(&disk, source), disk.with_extension(sidecar));
            assert_eq!(format_for_source(source), format);
            assert_eq!(source.zoom_bounds(), bounds);
            assert_eq!(source.request_limit(), limit);
        }
    }

    #[test]
    fn opentopomap_budget_and_cooldown_are_provider_wide() {
        let now = Instant::now();
        let pause = OtmPause::default();
        let shared = pause.clone();
        let first = shared.slots.try_acquire().unwrap();
        let second = shared.slots.try_acquire().unwrap();
        assert!(pause.slots.try_acquire().is_err());
        drop(first);
        assert!(pause.slots.try_acquire().is_ok());
        drop(second);
        shared.record(429, Some("600"), now, 0);
        assert_eq!(pause.deadline(now), Some(now + Duration::from_secs(600)));
        shared.record(403, None, now, 0);
        let deadline = now + Duration::from_secs(900);
        assert_eq!(pause.deadline(now), Some(deadline));
        shared.record(429, Some("1"), now, 0);
        assert_eq!(shared.deadline(now), Some(deadline));
        assert!(shared.deadline(deadline).is_none());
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

    fn assert_tile_pixels(tile: DecodedTile, w: u32, h: u32, expected: &[u8]) {
        assert_eq!((tile.width, tile.height), (w, h));
        assert_eq!(&tile.pixels[..], expected);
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
