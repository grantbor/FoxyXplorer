use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use iced::widget::image::Handle;
use iced::task::Handle as TaskHandle;
use reqwest::Client;
use crate::BasemapSource;
use foxy_services::online_tiles::{self, OtmPause, cleanup_if_needed, unix_now};
pub use foxy_services::online_tiles::{TileId, OsmCacheConfig, is_permanently_missing_tile_error};
#[cfg(test)]
use foxy_services::online_tiles::{MAX_IN_FLIGHT, format_for_source};

pub use foxy_core::map::{TILE_SIZE, zoom_for_scale};
use foxy_core::map::{world_px, px_world};

/// The renderer adapter stays in Iced; the HTTP loader returns ordinary pixels.
#[derive(Debug, Clone)]
pub(crate) struct DecodedTile {
    pub(crate) handle: Handle,
    pub(crate) estimated_bytes: usize,
    reusable_until: Option<u64>,
}

impl From<online_tiles::DecodedTile> for DecodedTile {
    fn from(tile: online_tiles::DecodedTile) -> Self {
        // Normally uniquely owned after the HTTP loader returns. Avoid copying
        // pixels when converting to an Iced handle in the original task.
        Self {
            handle: Handle::from_rgba(tile.width, tile.height, Arc::unwrap_or_clone(tile.pixels)),
            estimated_bytes: tile.estimated_bytes,
            reusable_until: tile.reusable_until,
        }
    }
}

pub(crate) async fn load_http_tile(disk: &Path, client: &Client, url: &str,
    source: BasemapSource, pause: Option<&OtmPause>) -> Result<DecodedTile, String>
{
    online_tiles::load_http_tile(disk, client, url, source, pause).await.map(DecodedTile::from)
}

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
        self.source.disk_path(&self.dir, id)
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

pub fn client() -> Client {
    online_tiles::client(env!("CARGO_PKG_VERSION"))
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
    use std::{fs, io::Cursor};
    use image::ImageFormat;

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

    #[tokio::test]
    async fn opentopomap_budget_and_cooldown_survive_source_switches() {
        let mut cache = memory_cache_for_test();
        let source = BasemapSource::OpenTopoMap;
        let visible = [(14, 1, 2), (14, 2, 2), (14, 3, 2)];
        let now = Instant::now();
        assert_eq!(plan_tile_requests(&visible, &HashMap::new(), &HashSet::new(), &HashMap::new(), now, source.request_limit()), visible[..2].to_vec());
        let pending = HashSet::from([visible[0], visible[1]]);
        assert!(plan_tile_requests(&visible, &HashMap::new(), &pending, &HashMap::new(), now, source.request_limit()).is_empty());
        cache.set_source(source);
        let shared = cache.otm_pause.clone();
        let dir = tempfile::tempdir().unwrap();
        let disk = dir.path().join("tile.png");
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
            socket.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 600\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.unwrap();
        };
        let client = Client::builder().no_proxy().build().unwrap();
        let load = load_http_tile(&disk, &client, &url, source, Some(&shared));
        let (_, result) = tokio::time::timeout(Duration::from_secs(5), async { tokio::join!(server, load) }).await.unwrap();
        assert_eq!(result.unwrap_err(), "HTTP 429");
        let deadline = shared.deadline(Instant::now()).unwrap();
        cache.set_source(BasemapSource::Esri);
        cache.set_source(source);
        assert_eq!(cache.otm_pause.deadline(Instant::now()), Some(deadline));
        let mut retry = TileRetry::after_failure(None, now);
        retry.defer_until(deadline);
        assert!(!retry.ready(deadline - Duration::from_secs(1)));
        assert!(retry.ready(deadline));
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
        let dir = tempfile::tempdir().unwrap();
        let disk = dir.path().join("17.png");
        let bytes = test_tile(ImageFormat::Png);
        fs::write(&disk, &bytes).unwrap();
        let cache = memory_cache_for_test();
        let old = (14, 10, 17);
        let visible = (14, 10, 18);
        cache.insert(old, Some(Handle::from_bytes(bytes.clone())), 100);
        cache.insert(visible, Some(fake_handle()), 100);
        cache.prune_with_limits(&[visible], 1, 100);
        assert!(cache.get(old).is_none());
        // An existing production sidecar must still be readable after extraction.
        fs::write(disk.with_extension("http-meta"), serde_json::to_vec(&serde_json::json!({
            "etag": null, "last_modified": null, "max_age": 600,
            "fresh_until": unix_now() + 600, "must_revalidate": true, "no_cache": false
        })).unwrap()).unwrap();
        let loaded = load_http_tile(&disk, &Client::new(), "invalid-url", BasemapSource::Osm, None).await.unwrap();
        assert_decoded_tile(loaded, &bytes, ImageFormat::Png);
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

    #[test]
    fn expired_memory_tile_is_kept_for_continuous_display_but_not_next_visit() {
        let cache = memory_cache_for_test();
        let a = (10, 5, 5);
        let b = (10, 6, 5);
        cache.prune_for_view(&[a]);
        let mut tile = online_tiles::decode_tile(&test_tile(ImageFormat::Png), ImageFormat::Png).unwrap();
        tile.reusable_until = Some(0);
        let tile = DecodedTile::from(tile);
        cache.insert_decoded(a, tile);
        cache.prune_for_view(&[a]);
        assert!(cache.get(a).is_some());
        cache.prune_for_view(&[b]);
        assert!(cache.get(a).is_none());
        cache.prune_for_view(&[a]);
        assert!(cache.get(a).is_none());
    }

}
