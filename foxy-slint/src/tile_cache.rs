//! XYZ experiment: production cache is read-only. Optional network loading
//! uses a separate directory and only the currently viewed OSM HOT tiles.
//! The worker performs all I/O; Slint Image handles stay on the UI thread.
use crate::map::TileId;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::{collections::{HashMap, HashSet}, fs::File, io::{Cursor, Read, Write}, path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc::{self, Receiver, SyncSender}}, thread, time::{Duration, Instant, SystemTime, UNIX_EPOCH}};

const MAX_FILE: usize = 8 * 1024 * 1024;
pub const MAX_ENTRIES: usize = 256;
const MAX_PENDING: usize = 8;
const SIDE: u32 = 256;

#[derive(Debug, Clone, Copy)]
pub enum Source { Osm, Otm, Sentinel, Esri }
impl Source {
    pub fn parse(s: &str) -> Option<Self> {
        match s { "osm" => Some(Self::Osm), "otm" => Some(Self::Otm),
            "s2" => Some(Self::Sentinel), "esri" => Some(Self::Esri), _ => None }
    }
    pub fn dir(self) -> &'static str { match self {
        Self::Osm => "osm", Self::Otm => "otm", Self::Sentinel => "s2", Self::Esri => "esri",
    } }
    pub fn zoom_bounds(self) -> (u8, u8) { match self {
        Self::Osm | Self::Esri => (0, 19), Self::Otm => (1, 18), Self::Sentinel => (0, 14),
    } }
    fn format(self) -> ImageFormat { match self {
        Self::Osm | Self::Otm => ImageFormat::Png, Self::Sentinel | Self::Esri => ImageFormat::Jpeg,
    } }
    fn ext(self) -> &'static str { match self.format() { ImageFormat::Png => "png", _ => "jpg" } }
    pub fn attribution(self) -> &'static str { match self {
        Self::Osm => "© OpenStreetMap contributors, Tiles courtesy of Humanitarian OpenStreetMap Team",
        Self::Otm => "Map data: © OpenStreetMap contributors, SRTM | Map style: © OpenTopoMap, OpenTopoMap.cz (CC-BY-SA)",
        Self::Sentinel => "Sentinel-2 cloudless by EOX IT Services GmbH (Contains modified Copernicus Sentinel data 2024) — CC BY 4.0",
        Self::Esri => "Sources: Esri, DigitalGlobe, GeoEye, i-cubed, USDA FSA, USGS, AEX, Getmapping, Aerogrid, IGN, IGP, swisstopo, and the GIS User Community",
    } }
    pub fn path(self, root: &Path, id: TileId) -> PathBuf {
        root.join(self.dir()).join(id.z.to_string()).join(id.x.to_string()).join(format!("{}.{}", id.y, self.ext()))
    }
}

enum Decoded { Ready(Vec<u8>), Missing, Invalid(String) }

fn decode(bytes: &[u8], format: ImageFormat) -> Result<Vec<u8>, String> {
    if bytes.is_empty() || bytes.len() > MAX_FILE { return Err("empty/oversized tile".into()); }
    if image::guess_format(bytes).ok() != Some(format) { return Err("wrong image format".into()); }
    if format == ImageFormat::Jpeg && !bytes.windows(2).any(|b| b == [0xff, 0xd9]) {
        return Err("truncated JPEG".into());
    }
    let decoder = ImageReader::with_format(Cursor::new(bytes), format).into_decoder().map_err(|e| e.to_string())?;
    // All four cached XYZ sources currently use 256x256 tiles. Keep S2.1
    // deliberately limited to this size; never allocate an arbitrary image.
    if decoder.dimensions() != (SIDE, SIDE) { return Err("expected a 256x256 tile".into()); }
    DynamicImage::from_decoder(decoder).map(|d| d.into_rgba8().into_raw()).map_err(|e| e.to_string())
}

fn read_tile(root: &Path, source: Source, id: TileId) -> Decoded {
    let path = source.path(root, id);
    // Refuse special files (FIFOs/devices) in the cache.
    match std::fs::metadata(&path) {
        Ok(m) if !m.is_file() => return Decoded::Invalid("not a regular tile file".into()),
        Ok(_) => {},
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Decoded::Missing,
        Err(e) => return Decoded::Invalid(e.to_string()),
    }
    let file = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Decoded::Missing,
        Err(e) => return Decoded::Invalid(e.to_string()),
    };
    let mut bytes = Vec::new();
    if let Err(e) = file.take((MAX_FILE + 1) as u64).read_to_end(&mut bytes) {
        return Decoded::Invalid(e.to_string());
    }
    match decode(&bytes, source.format()) {
        Ok(pixels) => Decoded::Ready(pixels), Err(e) => Decoded::Invalid(e),
    }
}

// The supplemental cache is private to the experiment. Respect explicit
// freshness for newly downloaded tiles; the pre-existing desktop cache
// remains a deliberately read-only offline benchmark snapshot.
fn unix_seconds(time: SystemTime) -> u64 { time.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() }
fn expiry_path(path: &Path) -> PathBuf { path.with_extension("slint-expiry") }

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path.parent().ok_or_else(|| std::io::Error::other("no tile parent"))?;
    std::fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_all()?;
    tmp.persist(path).map(|_| ()).map_err(|e| e.error)
}

fn save_download(path: &Path, bytes: &[u8], expires: u64) -> std::io::Result<()> {
    // Publish the data before its freshness record. A failed sidecar write
    // leaves a tile that will be treated as missing/stale on the next load.
    write_atomic(path, bytes)?;
    write_atomic(&expiry_path(path), expires.to_string().as_bytes())
}

fn read_supplemental(root: &Path, source: Source, id: TileId) -> Decoded {
    let expiry = expiry_path(&source.path(root, id));
    // The tiny sidecar is generated by us. Bound even externally edited files.
    let mut text = String::new();
    if !std::fs::metadata(&expiry).is_ok_and(|m| m.is_file() && m.len() <= 64) { return Decoded::Missing; }
    let Ok(file) = File::open(expiry) else { return Decoded::Missing; };
    if file.take(64).read_to_string(&mut text).is_err() { return Decoded::Missing; }
    let now = unix_seconds(SystemTime::now());
    if !text.trim().parse::<u64>().is_ok_and(|deadline| deadline > now) { return Decoded::Missing; }
    read_tile(root, source, id)
}

// Reuse the read-only experimental fallback in the desktop shell.
#[allow(dead_code)]
pub(crate) fn read_supplemental_rgba(root: &Path, source: Source, id: TileId) -> Option<Vec<u8>> {
    match read_supplemental(root, source, id) {
        Decoded::Ready(bytes) => Some(bytes),
        _ => None,
    }
}

// A fresh cached response can be reused for our offline comparison, but
// no-store/no-cache, expired responses and Vary:* cannot. No revalidation
// is attempted in this experiment; expired supplemental tiles are fetched
// again only when a person views them in --fetch-missing mode.
fn freshness(headers: &reqwest::header::HeaderMap, now: SystemTime) -> Option<u64> {
    use reqwest::header::{AGE, CACHE_CONTROL, DATE, EXPIRES, VARY};
    if headers.get_all(VARY).iter().any(|v| {
        v.to_str().map_or(true, |v| v.split(',').any(|s| s.trim() == "*"))
    }) { return None; }
    let mut max_age = None::<u64>;
    for value in headers.get_all(CACHE_CONTROL).iter() {
        for directive in value.to_str().ok()?.split(',') {
            let (name, value) = directive.trim().split_once('=').unwrap_or((directive.trim(), ""));
            if name.trim().eq_ignore_ascii_case("no-store") || name.trim().eq_ignore_ascii_case("no-cache") { return None; }
            if name.trim().eq_ignore_ascii_case("max-age") {
                let n = value.trim().trim_matches('"').parse::<u64>().ok()?;
                max_age = Some(max_age.map_or(n, |old| old.min(n)));
            }
        }
    }
    let date = headers.get(DATE).and_then(|v| v.to_str().ok())
        .and_then(|v| httpdate::parse_http_date(v).ok()).unwrap_or(now);
    let age = headers.get(AGE).and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok()).unwrap_or(0)
        .max(now.duration_since(date).unwrap_or_default().as_secs());
    let lifetime = if let Some(max_age) = max_age { max_age }
        else if let Some(expires) = headers.get(EXPIRES) {
            httpdate::parse_http_date(expires.to_str().ok()?).ok()?.duration_since(date).ok()?.as_secs()
        } else { 7 * 24 * 3600 };
    // Bound lifetime even for a nonsensical or extremely large header.
    let remaining = lifetime.saturating_sub(age).min(365 * 24 * 3600);
    (remaining > 0).then(|| unix_seconds(now).saturating_add(remaining))
}

struct Network { client: reqwest::blocking::Client, last: Option<Instant>, stopped: bool }
impl Network {
    fn new() -> Result<Self, reqwest::Error> {
        let client = reqwest::blocking::Client::builder()
            .user_agent("FoxyXplorer-Slint/0.1 (+https://github.com/grantbor/FoxyXplorer)")
            .https_only(true).redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(5)).timeout(Duration::from_secs(10)).build()?;
        Ok(Self { client, last: None, stopped: false })
    }
    fn fetch(&mut self, root: &Path, id: TileId) -> Result<Vec<u8>, String> {
        self.last = Some(Instant::now());
        let url = format!("https://tile-a.openstreetmap.fr/hot/{}/{}/{}.png", id.z, id.x, id.y);
        let response = self.client.get(&url).send().map_err(|e| e.to_string())?;
        if response.status() != reqwest::StatusCode::OK {
            return Err(format!("HTTP {}", response.status()));
        }
        let expires = freshness(response.headers(), SystemTime::now()).ok_or("response forbids fresh local reuse")?;
        if response.content_length().is_some_and(|n| n > MAX_FILE as u64) {
            return Err("oversized HTTP tile".into());
        }
        let mut bytes = Vec::new();
        response.take((MAX_FILE + 1) as u64).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        let pixels = decode(&bytes, ImageFormat::Png)?;
        save_download(&Source::Osm.path(root, id), &bytes, expires).map_err(|e| e.to_string())?;
        Ok(pixels)
    }
}

struct Entry { image: Option<Image>, touched: u64, revision: u64, network_tried: bool }
#[derive(Debug, Default, Clone, Copy)]
pub struct Stats { pub reads: u64, pub loaded: u64, pub missing: u64, pub invalid: u64, pub worker_ms: f64,
    pub net_attempts: u64, pub net_loaded: u64 }
#[derive(Clone, Copy)]
enum DiskStatus { Loaded, Missing, Invalid }
struct Response { id: TileId, tile: Decoded, disk: DiskStatus, ms: f64, network_tried: bool, attempted: bool, downloaded: bool }
struct Request { id: TileId, network: bool }

pub struct Cache {
    requests: Option<SyncSender<Request>>,
    network_visible: Arc<Mutex<HashSet<TileId>>>,
    online: bool,
    responses: Receiver<Response>,
    worker: Option<thread::JoinHandle<()>>,
    entries: HashMap<TileId, Entry>,
    pending: HashSet<TileId>,
    clock: u64,
    pub stats: Stats,
    pub disconnected: bool,
}

impl Cache {
    pub fn new(root: PathBuf, extra: PathBuf, source: Source, online: bool) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel::<Request>(MAX_PENDING);
        let (result_tx, responses) = mpsc::channel();
        let network_visible = Arc::new(Mutex::new(HashSet::<TileId>::new()));
        let visible = network_visible.clone();
        let worker = thread::Builder::new().name("slint-tile-reader".into()).spawn(move || {
            // Construct and destroy the blocking client on this dedicated thread.
            let mut network = if online { match Network::new() {
                Ok(n) => Some(n),
                Err(e) => { eprintln!("[slint-cache] HTTP disabled: {e}"); None }
            }} else { None };
            while let Ok(Request { id, network: allow_network }) = rx.recv() {
                let start = Instant::now();
                // Prefer the existing production file; a separate snapshot
                // can fill a hole, including a corrupt production file.
                let original = read_tile(&root, source, id);
                let mut tile = if matches!(&original, Decoded::Ready(_)) { original } else {
                    match read_supplemental(&extra, source, id) {
                        Decoded::Missing => original,
                        other => other,
                    }
                };
                let disk = match &tile { Decoded::Ready(_) => DiskStatus::Loaded,
                    Decoded::Missing => DiskStatus::Missing, Decoded::Invalid(_) => DiskStatus::Invalid };
                let mut network_tried = false;
                let mut downloaded = false;
                let mut attempted = false;
                if allow_network && !matches!(&tile, Decoded::Ready(_)) {
                    network_tried = true;
                    if let Some(n) = network.as_mut().filter(|n| !n.stopped) {
                        // At most one request every 500 ms, one in flight.
                        // Recheck the actually displayed view after the delay.
                        if let Some(last) = n.last {
                            thread::sleep(Duration::from_millis(500).saturating_sub(last.elapsed()));
                        }
                        let still_visible = visible.lock().unwrap_or_else(|e| e.into_inner()).contains(&id);
                        if still_visible {
                            attempted = true;
                            match n.fetch(&extra, id) {
                                Ok(pixels) => { tile = Decoded::Ready(pixels); downloaded = true; }
                                Err(e) => {
                                    // Do not retry failures/429 or keep asking
                                    // a provider that refused a request.
                                    n.stopped = true;
                                    eprintln!("[slint-cache] HTTP stopped at {:?}: {e}; restart to retry", id);
                                }
                            }
                        } else { network_tried = false; }
                    }
                }
                if result_tx.send(Response { id, tile, disk, ms: start.elapsed().as_secs_f64() * 1000.0,
                    network_tried, attempted, downloaded }).is_err() { break; }
            }
        })?;
        Ok(Self { requests: Some(tx), responses, worker: Some(worker), entries: HashMap::new(),
            network_visible, online, pending: HashSet::new(), clock: 0, stats: Stats::default(), disconnected: false })
    }

    /// Drain at most MAX_PENDING responses, since each request stays pending
    /// until its reply is drained. Decode and file access never happen here.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        loop {
            let response = match self.responses.try_recv() {
                Ok(r) => r,
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    changed |= !self.disconnected;
                    self.disconnected = true;
                    self.pending.clear();
                    break;
                }
            };
            self.pending.remove(&response.id);
            self.stats.reads += 1;
            self.stats.worker_ms += response.ms;
            match response.disk {
                DiskStatus::Loaded => self.stats.loaded += 1,
                DiskStatus::Missing => self.stats.missing += 1,
                DiskStatus::Invalid => self.stats.invalid += 1,
            }
            self.stats.net_attempts += response.attempted as u64;
            self.stats.net_loaded += response.downloaded as u64;
            let image = match response.tile {
                Decoded::Ready(bytes) => {
                    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(SIDE, SIDE);
                    pixels.make_mut_bytes().copy_from_slice(&bytes);
                    Some(Image::from_rgba8(pixels))
                }
                Decoded::Missing => None,
                Decoded::Invalid(e) => {
                    if self.stats.invalid <= 8 { eprintln!("[slint-s2] invalid tile {:?}: {e}", response.id); }
                    None
                }
            };
            self.clock += 1;
            self.entries.insert(response.id, Entry { image, touched: self.clock, revision: self.clock, network_tried: response.network_tried });
            changed = true;
        }
        changed
    }

    pub fn image(&self, id: TileId) -> Option<Image> {
        self.entries.get(&id).and_then(|e| e.image.clone())
    }
    // A revision changes only on a fresh decode, not on LRU touches.
    pub fn image_with_revision(&self, id: TileId) -> Option<(Image,u64)> {
        let entry = self.entries.get(&id)?;
        Some((entry.image.clone()?,entry.revision))
    }
    pub fn forget_missing(&mut self) {
        // Recheck local holes when beginning a new preparation, including
        // files added by the desktop app since the previous attempt.
        self.entries.retain(|_, entry| entry.image.is_some());
    }
    pub fn ready(&self, id: TileId) -> bool { self.entries.get(&id).is_some_and(|e| e.image.is_some()) }
    pub fn known(&self, id: TileId) -> bool { self.entries.contains_key(&id) }
    pub fn is_pending(&self, id: TileId) -> bool { self.pending.contains(&id) }
    pub fn pending(&self) -> usize { self.pending.len() }
    pub fn len(&self) -> usize { self.entries.len() }
    pub fn pixel_bytes(&self) -> usize {
        self.entries.values().filter(|e| e.image.is_some()).count() * SIDE as usize * SIDE as usize * 4
    }

    /// Prefer the current viewport, retain positive and negative entries, and
    /// limit outstanding work. At most eight obsolete jobs can remain queued.
    pub fn update(&mut self, visible: &[TileId], interactive: bool) {
        let visible_set: HashSet<_> = visible.iter().copied().collect();
        let online = self.online && interactive;
        *self.network_visible.lock().unwrap_or_else(|e| e.into_inner()) =
            if online { visible_set.clone() } else { HashSet::new() };
        for &id in visible {
            if let Some(entry) = self.entries.get_mut(&id) {
                self.clock += 1;
                entry.touched = self.clock;
            }
        }
        while self.entries.len() > MAX_ENTRIES {
            let Some(victim) = self.entries.iter().filter(|(id, _)| !visible_set.contains(*id))
                .min_by_key(|(_, entry)| entry.touched).map(|(&id, _)| id) else { break };
            self.entries.remove(&victim);
        }
        if self.disconnected { return; }
        let Some(tx) = &self.requests else { return };
        for &id in visible {
            if self.pending.len() >= MAX_PENDING { break; }
            if self.pending.contains(&id) { continue; }
            if self.entries.get(&id).is_some_and(|e| e.image.is_some() || !online || e.network_tried) { continue; }
            match tx.try_send(Request { id, network: online }) {
                Ok(()) => { self.pending.insert(id); }
                Err(mpsc::TrySendError::Full(_)) => break,
                Err(mpsc::TrySendError::Disconnected(_)) => { self.disconnected = true; break; }
            }
        }
    }
}

impl Drop for Cache {
    fn drop(&mut self) {
        self.network_visible.lock().unwrap_or_else(|e| e.into_inner()).clear();
        drop(self.requests.take());
        // No new HTTP requests after closing. At most one in-flight request
        // (bounded timeout) and eight local reads can remain.
        if let Some(worker) = self.worker.take() { let _ = worker.join(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;

    #[test]
    fn supplemental_expiry_and_isolation() {
        let primary = tempfile::tempdir().unwrap();
        let extra = tempfile::tempdir().unwrap();
        let id = TileId { z: 13, x: 1, y: 2 };
        let path = Source::Osm.path(extra.path(), id);
        let mut png = Vec::new();
        let pixels = vec![127; 256 * 256 * 4];
        image::codecs::png::PngEncoder::new(&mut png).write_image(&pixels, 256, 256, image::ExtendedColorType::Rgba8).unwrap();
        let now = unix_seconds(SystemTime::now());
        save_download(&path, &png, now.saturating_add(3600)).unwrap();
        assert!(matches!(read_supplemental(extra.path(), Source::Osm, id), Decoded::Ready(bytes) if bytes == pixels));
        assert!(!Source::Osm.path(primary.path(), id).exists());
        save_download(&path, &png, now).unwrap();
        assert!(matches!(read_supplemental(extra.path(), Source::Osm, id), Decoded::Missing));
    }

    #[test]
    fn reject_explicitly_nonreusable_http_tiles() {
        use reqwest::header::{HeaderMap, HeaderValue, CACHE_CONTROL, AGE, EXPIRES};
        let now = UNIX_EPOCH + Duration::from_secs(2_000_000_000);
        let mut headers = HeaderMap::new();
        assert_eq!(freshness(&headers, now), Some(2_000_604_800));
        for value in ["no-store", "public, no-cache", "max-age=0"] {
            headers.insert(CACHE_CONTROL, HeaderValue::from_static(value));
            assert_eq!(freshness(&headers, now), None, "{value}");
        }
        headers.insert(CACHE_CONTROL, HeaderValue::from_static("public, max-age=60, must-revalidate"));
        assert_eq!(freshness(&headers, now), Some(2_000_000_060));
        headers.insert(AGE, HeaderValue::from_static("60"));
        assert_eq!(freshness(&headers, now), None);
        headers.clear();
        headers.insert(EXPIRES, HeaderValue::from_str(&httpdate::fmt_http_date(now + Duration::from_secs(120))).unwrap());
        assert_eq!(freshness(&headers, now), Some(2_000_000_120));
    }

    #[test]
    fn xyz_layout_matches_foxy() {
        let id = TileId { z: 13, x: 5986, y: 2590 };
        let root = Path::new("cache");
        assert_eq!(Source::Osm.path(root, id), root.join("osm").join("13").join("5986").join("2590.png"));
        assert_eq!(Source::Esri.path(root, id), root.join("esri").join("13").join("5986").join("2590.jpg"));
    }
    #[test]
    fn only_valid_bounded_tiles_are_decoded() {
        let mut png = Vec::new();
        let pixels = vec![127; 256 * 256 * 4];
        image::codecs::png::PngEncoder::new(&mut png).write_image(&pixels, 256, 256, image::ExtendedColorType::Rgba8).unwrap();
        assert_eq!(decode(&png, ImageFormat::Png).unwrap(), pixels);
        assert!(decode(&png, ImageFormat::Jpeg).is_err());
        assert!(decode(&png[..20], ImageFormat::Png).is_err());
        let mut small = Vec::new();
        image::codecs::png::PngEncoder::new(&mut small).write_image(&[0; 4], 1, 1, image::ExtendedColorType::Rgba8).unwrap();
        assert!(decode(&small, ImageFormat::Png).is_err());
    }
}
