//! D4.1b desktop XYZ adapter. Disk/HTTP/decode on a bounded Tokio worker pool;
//! Slint images and the view-specific memory cache stay on the GUI thread.
use crate::tile_cache::{self, Source};
use foxy_core::map::xyz::TileId;
use foxy_services::online_tiles::{self as service, BasemapSource, DecodedTile, HotPacer, OtmPause};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::{collections::{HashMap, HashSet}, path::{Path, PathBuf}, sync::Arc, time::{Duration, Instant}};
use tokio::{runtime::Runtime, task::JoinHandle};

const MAX_ENTRIES: usize = 256;
const MAX_BYTES: usize = 128 * 1024 * 1024;

fn legacy_source(source: BasemapSource) -> Source {
    match source {
        BasemapSource::Osm => Source::Osm,
        BasemapSource::OpenTopoMap => Source::Otm,
        BasemapSource::Sentinel2 => Source::Sentinel,
        BasemapSource::Esri => Source::Esri,
    }
}

pub fn attribution(source: BasemapSource) -> &'static str { legacy_source(source).attribution() }

fn disk_path(root: &Path, source: BasemapSource, id: TileId) -> PathBuf {
    source.disk_path(root, (id.z, id.x, id.y))
}

fn local_tile(root: &Path, extra: &Path, source: BasemapSource, id: TileId) -> Result<DecodedTile, String> {
    if let Some(tile) = service::load_cached_tile_offline(&disk_path(root, source, id), source) {
        return Ok(tile);
    }
    // Preserve the experiment's read-only, freshness-checked fallback.
    let pixels = tile_cache::read_supplemental_rgba(extra, legacy_source(source), id)
        .ok_or_else(|| "No local tile".to_owned())?;
    Ok(DecodedTile { width: 256, height: 256, estimated_bytes: pixels.len() * 2,
        pixels: Arc::new(pixels), reusable_until: None })
}

struct Entry {
    image: Option<Image>,
    bytes: usize,
    reusable_until: Option<u64>,
    retry_at: Option<Instant>,
    touched: u64,
}

fn reusable(entry: &Entry, continuously_visible: bool, now: u64) -> bool {
    entry.reusable_until.is_none_or(|end| now < end) || continuously_visible
}

fn retry_deadline(error: &str, now: Instant, pause: Option<Instant>) -> Option<Instant> {
    if service::is_permanently_missing_tile_error(error) { return None; }
    let delay = match error { "HTTP 403" => 15 * 60, "HTTP 429" => 5 * 60, _ => 30 };
    let retry = now + Duration::from_secs(delay);
    Some(pause.map_or(retry, |end| end.max(retry)))
}

struct Job {
    id: TileId,
    task: JoinHandle<Result<DecodedTile, String>>,
    // Cancelled tasks keep their slot until they actually finish, including
    // synchronous disk/decode work already running on a worker thread.
    cancelled: bool,
}

impl Job {
    fn cancel(&mut self) {
        if !self.cancelled { self.cancelled = true; self.task.abort(); }
    }
}

#[derive(Default)]
struct ViewDiagnostics {
    visible_since: HashMap<TileId, Instant>,
    view_started: Option<Instant>,
    last_complete: Option<(usize, usize)>,
}

pub struct DesktopCache {
    root: PathBuf,
    extra: PathBuf,
    runtime: Runtime,
    client: reqwest::Client,
    otm_client: reqwest::Client,
    pause: OtmPause,
    source: BasemapSource,
    online: bool,
    entries: HashMap<TileId, Entry>,
    visible: HashSet<TileId>,
    jobs: Vec<Job>,
    clock: u64,
    hot_pacer: HotPacer,
    diagnostics: Option<ViewDiagnostics>,
}

impl DesktopCache {
    pub fn new(root: PathBuf, extra: PathBuf) -> std::io::Result<Self> {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2)
            .enable_all().thread_name("foxy-desktop-tiles").build()?;
        let version = option_env!("FOXY_APP_VERSION").unwrap_or(env!("CARGO_PKG_VERSION"));
        let client = service::client(version);
        let otm_client = service::otm_client(version);
        let diagnostics = (cfg!(not(target_os = "android"))
            && std::env::var("FOXY_TILE_DIAGNOSTICS").ok().as_deref() == Some("1")).then(ViewDiagnostics::default);
        if diagnostics.is_some() {
            eprintln!("[xyz] diagnostics enabled (FOXY_TILE_DIAGNOSTICS=1); times in milliseconds");
        }
        Ok(Self { root, extra, runtime, client, otm_client, pause: OtmPause::default(),
            source: BasemapSource::Osm, online: false, entries: HashMap::new(),
            visible: HashSet::new(), jobs: Vec::new(), clock: 0, hot_pacer: HotPacer::default(), diagnostics })
    }

    pub fn image(&self, id: TileId) -> Option<Image> {
        self.entries.get(&id).and_then(|e| e.image.clone())
    }

    pub(crate) fn cached_images(&self) -> usize {
        self.entries.values().filter(|entry| entry.image.is_some()).count()
    }

    pub fn pending(&self) -> usize { self.jobs.iter().filter(|j| !j.cancelled).count() }

    pub fn failed(&self) -> usize {
        self.visible.iter().filter(|id| self.entries.get(*id).is_some_and(|e| e.image.is_none())).count()
    }

    pub fn cooling_down(&self) -> bool {
        self.online && self.source == BasemapSource::OpenTopoMap && self.pause.deadline(Instant::now()).is_some()
    }

    /// Online scheduling follows the active basemap, including restoration
    /// and transitions back from an Ozi layer or a Garmin image.
    pub fn update_basemap(&mut self, source: BasemapSource, ids: &[TileId]) -> bool {
        self.update(source, true, ids, false)
    }

    pub fn suspend(&mut self, source: BasemapSource) {
        self.update(source, false, &[], false);
    }

    /// Run on every timer tick, not only when the camera changes: finished
    /// tasks release slots and retry deadlines can expire at a stationary view.
    fn update(&mut self, source: BasemapSource, online: bool, ids: &[TileId], refresh: bool) -> bool {
        let mut changed = false;
        if source != self.source || online != self.online || refresh {
            for job in &mut self.jobs { job.cancel(); }
            self.entries.clear();
            self.visible.clear();
            if let Some(d) = self.diagnostics.as_mut() { *d = ViewDiagnostics::default(); }
            self.source = source;
            self.online = online;
            changed = true;
        }
        let current: HashSet<_> = ids.iter().copied().collect();
        let now_unix = service::unix_now();
        let previous = &self.visible;
        self.entries.retain(|id, entry| reusable(entry, current.contains(id) && previous.contains(id), now_unix));
        if let Some(d) = self.diagnostics.as_mut() {
            if online && current != *previous {
                let now = Instant::now();
                d.visible_since.retain(|id, _| current.contains(id));
                for &id in &current { d.visible_since.entry(id).or_insert(now); }
                d.view_started = Some(now);
                d.last_complete = None;
                let memory_hits = current.iter().filter(|id|
                    self.entries.get(*id).is_some_and(|entry| entry.image.is_some())).count();
                eprintln!("[xyz-view] source={source:?} tiles={} memory_hits={memory_hits} limit={} pooling={}",
                    current.len(), source.request_limit(),
                    if source == BasemapSource::OpenTopoMap { "off" } else { "on" });
            }
        }
        self.visible = current;
        for job in &mut self.jobs {
            if !self.visible.contains(&job.id) { job.cancel(); }
        }
        // Never block waiting for a task. is_finished also covers aborted jobs.
        let mut index = 0;
        while index < self.jobs.len() {
            if !self.jobs[index].task.is_finished() { index += 1; continue; }
            let job = self.jobs.swap_remove(index);
            let result = self.runtime.block_on(job.task);
            if job.cancelled || !self.visible.contains(&job.id) { continue; }
            changed = true;
            self.clock += 1;
            let entry = match result {
                Ok(Ok(tile)) => {
                    let started = self.diagnostics.as_ref().filter(|_| self.online).map(|_| Instant::now());
                    let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(tile.width, tile.height);
                    pixels.make_mut_bytes().copy_from_slice(tile.pixels.as_slice());
                    let image = Image::from_rgba8(pixels);
                    if let Some(started) = started {
                        eprintln!("[xyz-image] source={:?} z={} x={} y={} ui_image_ms={:.1}",
                            self.source, job.id.z, job.id.x, job.id.y,
                            started.elapsed().as_secs_f64() * 1000.0);
                    }
                    Entry { image: Some(image), bytes: tile.estimated_bytes,
                        reusable_until: tile.reusable_until, retry_at: None, touched: self.clock }
                }
                failed => {
                    let error = match failed { Ok(Err(e)) => e, Err(e) => e.to_string(), _ => unreachable!() };
                    if self.online { eprintln!("[desktop-tiles] {:?} {:?}: {error}", self.source, job.id); }
                    let pause = if self.source == BasemapSource::OpenTopoMap { self.pause.deadline(Instant::now()) } else { None };
                    Entry { image: None, bytes: 0, reusable_until: None,
                        retry_at: self.online.then(|| retry_deadline(&error, Instant::now(), pause)).flatten(), touched: self.clock }
                }
            };
            self.entries.insert(job.id, entry);
        }
        for id in ids {
            if let Some(entry) = self.entries.get_mut(id) { self.clock += 1; entry.touched = self.clock; }
        }
        let mut bytes: usize = self.entries.values().map(|e| e.bytes).sum();
        while self.entries.len() > MAX_ENTRIES || bytes > MAX_BYTES {
            let victim = self.entries.iter().filter(|(id, _)| !self.visible.contains(id))
                .min_by_key(|(_, entry)| entry.touched).map(|(&id, _)| id);
            let Some(victim) = victim else { break; };
            bytes = bytes.saturating_sub(self.entries.remove(&victim).unwrap().bytes);
        }
        // Global slots include cancelled jobs from previous sources/modes.
        let limit = if self.online { source.request_limit() } else { service::MAX_IN_FLIGHT };
        for &id in ids {
            if self.jobs.len() >= limit { break; }
            if self.jobs.iter().any(|j| j.id == id) { continue; }
            let now = Instant::now();
            if self.entries.get(&id).is_some_and(|e| e.retry_at.is_none_or(|at| at > now)) { continue; }
            let root = self.root.clone();
            let extra = self.extra.clone();
            let client = if source == BasemapSource::OpenTopoMap {
                self.otm_client.clone()
            } else { self.client.clone() };
            let pause = self.pause.clone();
            let hot_pacer = self.hot_pacer.clone();
            let context = self.diagnostics.as_ref().filter(|_| online).map(|d| {
                let scheduled_at = Instant::now();
                service::TileTraceContext {
                    id: (id.z, id.x, id.y),
                    visible_since: d.visible_since.get(&id).copied().unwrap_or(scheduled_at),
                    scheduled_at,
                }
            });
            let task = self.runtime.spawn(async move {
                if online {
                    service::load_http_tile_traced(&disk_path(&root, source, id), &client,
                        &source.tile_url((id.z, id.x, id.y)), source,
                        (source == BasemapSource::OpenTopoMap).then_some(&pause),
                        (source == BasemapSource::Osm).then_some(&hot_pacer), context).await
                } else { local_tile(&root, &extra, source, id) }
            });
            self.jobs.push(Job { id, task, cancelled: false });
        }
        if online && self.diagnostics.is_some() && self.jobs.is_empty() && !self.visible.is_empty() {
            let ready = self.visible.iter().filter(|id|
                self.entries.get(*id).is_some_and(|entry| entry.image.is_some())).count();
            let failed = self.failed();
            if ready + failed == self.visible.len() {
                if let Some(d) = self.diagnostics.as_mut() {
                    if d.last_complete != Some((ready, failed)) {
                        d.last_complete = Some((ready, failed));
                        if let Some(started) = d.view_started {
                            eprintln!("[xyz-view-done] source={source:?} tiles={} ready={ready} failed={failed} elapsed_ms={:.1} cooldown={}",
                                ready + failed, started.elapsed().as_secs_f64() * 1000.0,
                                source == BasemapSource::OpenTopoMap && self.pause.deadline(Instant::now()).is_some());
                        }
                    }
                }
            }
        }
        changed
    }
}

impl Drop for DesktopCache {
    fn drop(&mut self) { for job in &mut self.jobs { job.cancel(); } }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::ImageEncoder;

    #[test]
    fn xyz_automatically_resumes_for_each_provider_after_local_maps() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DesktopCache::new(dir.path().join("primary"), dir.path().join("extra")).unwrap();
        // Empty viewport exercises the scheduling policy without any HTTP.
        for source in BasemapSource::MENU {
            cache.update_basemap(source, &[]);
            assert!(cache.online);
            assert_eq!(cache.source, source);
            cache.suspend(source);
            assert!(!cache.online);
            cache.update_basemap(source, &[]);
            assert!(cache.online);
            assert_eq!(cache.pending(), 0);
        }
    }

    #[test]
    fn offline_read_preserves_bytes_and_does_not_create_cache_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("primary");
        let extra = dir.path().join("experiment");
        let id = TileId { z: 2, x: 1, y: 1 };
        let source = BasemapSource::Osm;
        assert!(local_tile(&root, &extra, source, id).is_err());
        assert!(!root.exists() && !extra.exists());
        let path = disk_path(&root, source, id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes).write_image(&[1,2,3,255],1,1,image::ExtendedColorType::Rgba8).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        let tile = local_tile(&root,&extra,source,id).unwrap();
        assert_eq!(tile.pixels.as_slice(), &[1,2,3,255]);
        assert_eq!(std::fs::read(path).unwrap(), bytes);
        assert_eq!(std::fs::read_dir(root.join("osm/2/1")).unwrap().count(), 1);
    }

    #[test]
    fn source_paths_and_retry_policy() {
        let id = TileId { z: 2, x: 1, y: 1 };
        for source in BasemapSource::MENU {
            assert_eq!(disk_path(Path::new("cache"), source, id), legacy_source(source).path(Path::new("cache"),id));
        }
        let now = Instant::now();
        assert_eq!(retry_deadline("HTTP 404",now,None),None);
        assert_eq!(retry_deadline("HTTP 429",now,None),Some(now+Duration::from_secs(300)));
        assert_eq!(retry_deadline("timeout",now,Some(now+Duration::from_secs(60))),Some(now+Duration::from_secs(60)));
    }

    #[test]
    fn switching_source_discards_even_a_completed_old_result() {
        let dir = tempfile::tempdir().unwrap();
        let mut cache = DesktopCache::new(dir.path().join("primary"),dir.path().join("extra")).unwrap();
        let id = TileId { z: 2, x: 1, y: 1 };
        let task = cache.runtime.spawn(async { Err::<DecodedTile, String>("old provider".into()) });
        // Waiting here is test-only. In the GUI we never wait for unfinished jobs.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !task.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(task.is_finished());
        cache.jobs.push(Job { id, task, cancelled: false });
        assert!(cache.update(BasemapSource::Esri, false, &[id], false));
        assert!(!cache.entries.contains_key(&id));
        assert_eq!(cache.pending(),1); // new provider, same XYZ address
    }

    #[test]
    fn non_reusable_tiles_may_finish_continuous_display_only() {
        let entry = Entry { image:None, bytes:0, reusable_until:Some(0), retry_at:None, touched:0 };
        assert!(reusable(&entry,true,1));
        assert!(!reusable(&entry,false,1));
    }
}
