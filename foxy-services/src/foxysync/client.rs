//! An explicitly started desktop peer. No UI, global config or session pointers.
//! One run owns its own result channel, including when reopening the same kit.
use super::{FileStamp, Inventory, Role, auto_import::{ImportJobs, ImportState, LoadError, load_stable},
    inventory, matches_stamp, network::{Service, Snapshot}, prepare_kit};
use crate::geodata::LoadedContent;
use std::{
    collections::HashMap, net::IpAddr, path::{Path, PathBuf},
    sync::{Arc, mpsc}, thread, time::{Duration, Instant},
};
use tokio::runtime::{Builder, Handle};

enum Event {
    Scan(u64, Result<Inventory, String>),
    Parsed(u64, FileStamp, Option<PathBuf>, Result<Option<LoadedContent>, LoadError>),
}

#[derive(Default)]
pub struct Update {
    pub changed: bool,
    pub error: Option<String>,
    pub counts: Option<(usize, Option<usize>)>,
}

pub struct Client {
    service: Arc<Service>,
    worker: Option<thread::JoinHandle<()>>,
    executor: Handle,
    stopping: bool,
    role: Role,
    tracks: PathBuf,
    grid: Option<Arc<grid::Grid>>,
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
    jobs: ImportJobs,
    next_scan: Instant,
    processed: HashMap<PathBuf, (FileStamp, Option<PathBuf>)>,
}

impl Client {
    pub fn start(profile: &Path, kit: &Path, role: Role, ip: &str,
        grid: Option<grid::Grid>) -> Result<Self, String> {
        let ip = ip.trim().to_owned();
        if role == Role::Cartographer && !ip.is_empty() && ip.parse::<IpAddr>().is_err() {
            return Err("Invalid IP / Некорректный IP-адрес".into());
        }
        let tracks = prepare_kit(kit)?;
        let runtime = Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
        let executor = runtime.handle().clone();
        let service = Service::new(profile.to_path_buf());
        let peer = service.clone();
        let dir = tracks.clone();
        let worker = thread::Builder::new().name("FoxySync".into()).spawn(move || {
            runtime.block_on(peer.run(role, ip, dir));
        }).map_err(|e| e.to_string())?;
        let (tx, rx) = mpsc::channel();
        Ok(Self {
            service, worker: Some(worker), executor, stopping: false, role, tracks,
            grid: grid.map(Arc::new), tx, rx, jobs: ImportJobs::default(),
            next_scan: Instant::now(), processed: HashMap::new(),
        })
    }

    pub fn snapshot(&self) -> Snapshot { self.service.snapshot() }
    pub fn role(&self) -> Role { self.role }
    pub fn stopping(&self) -> bool { self.stopping }
    pub fn finished(&self) -> bool { self.worker.as_ref().is_none_or(|w| w.is_finished()) }
    pub fn confirm(&self, displayed: &str) -> bool {
        !self.stopping && self.service.confirm_displayed_code(displayed)
    }

    /// Return immediately. Keep the peer until finished() before restarting
    /// so two workers can never write the same identity or receipt stores.
    pub fn stop(&mut self) {
        if self.stopping { return; }
        self.stopping = true;
        self.jobs.invalidate();
        self.service.stop();
    }

    fn scan(&mut self) {
        if Instant::now() < self.next_scan { return; }
        let Some(generation) = self.jobs.begin_scan() else { return; };
        self.next_scan = Instant::now() + Duration::from_secs(1);
        let dir = self.tracks.clone();
        let coordinator = self.role == Role::Coordinator;
        let tx = self.tx.clone();
        self.executor.spawn(async move {
            let result = tokio::task::spawn_blocking(move || inventory(&dir, coordinator))
                .await.unwrap_or_else(|e| Err(e.to_string()));
            let _ = tx.send(Event::Scan(generation, result));
        });
    }

    fn schedule(&mut self, inventory: Inventory) {
        if self.role != Role::Coordinator { return; }
        for stamp in inventory.files {
            if self.jobs.parse_slots_full() { break; }
            let owner = inventory.owned.get(&stamp.path).cloned();
            if self.processed.get(&stamp.path).is_some_and(|(s, o)| s == &stamp && o == &owner) {
                continue;
            }
            let Some(generation) = self.jobs.begin_parse(stamp.path.clone()) else { continue; };
            let (dir, grid, tx) = (self.tracks.clone(), self.grid.clone(), self.tx.clone());
            self.executor.spawn(async move {
                let input = stamp.clone();
                let result = tokio::task::spawn_blocking(move || load_stable(&dir, &input, grid.as_deref()))
                    .await.unwrap_or_else(|e| Err(LoadError::Worker(e.to_string())));
                let _ = tx.send(Event::Parsed(generation, stamp, owner, result));
            });
        }
    }

    /// Only the editor thread calls this. Deferring a poll during an edit
    /// keeps at most one scan and four parses in flight, never a file backlog.
    pub fn poll(&mut self, model: &mut ImportState<'_>) -> Update {
        let mut update = Update::default();
        if self.stopping || self.finished() { return update; }
        if self.role == Role::Coordinator && !self.snapshot().coordinator_started { return update; }
        while let Ok(event) = self.rx.try_recv() {
            match event {
                Event::Scan(generation, result) => {
                    if !self.jobs.finish_scan(generation) { continue; }
                    match result {
                        Err(e) => update.error = Some(e),
                        Ok(inv) => {
                            update.counts = Some((inv.tracks, inv.exchange));
                            self.schedule(inv);
                        }
                    }
                }
                Event::Parsed(generation, stamp, owner, result) => {
                    if self.role != Role::Coordinator || !self.jobs.finish_parse(generation, &stamp.path)
                        || !matches_stamp(&self.tracks.join(&stamp.path), &stamp) { continue; }
                    match result {
                        Ok(Some(content)) => {
                            match model.install(&self.tracks, &stamp, owner.as_deref(), self.grid.as_deref(), content) {
                                Ok(()) => update.changed = true,
                                Err(e) => update.error = Some(format!("{}: {e}", stamp.path.display())),
                            }
                        }
                        Ok(None) => {} // kit grid
                        Err(e) if e.is_stale() => continue,
                        Err(e) => update.error = Some(format!("{}: {e}", stamp.path.display())),
                    }
                    self.processed.insert(stamp.path.clone(), (stamp, owner));
                }
            }
        }
        self.scan();
        update
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.stop();
        if let Some(worker) = self.worker.take() { let _ = worker.join(); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::foxysync::{Phase, network::has_peer};
    use foxy_core::domain::FileSource;
    use std::fs;

    #[test]
    fn startup_validation_precedes_network_and_identity_creation() {
        let temp = tempfile::tempdir().unwrap();
        let profile = temp.path().join("profile");
        assert!(Client::start(&profile, temp.path(), Role::Coordinator, "", None).is_err());
        assert!(Client::start(&profile, temp.path(), Role::Cartographer, "invalid", None).is_err());
        assert!(!profile.exists());
        assert!(!temp.path().join("10-Tracks").exists());
    }

    fn wait(mut ready: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !ready() {
            assert!(Instant::now() < deadline, "FoxySync loopback timeout");
            thread::sleep(Duration::from_millis(40));
        }
    }

    // Test build binds both listeners to loopback. Run separately because
    // this exercises the actual service ports, including immediate restart.
    #[test]
    #[ignore = "requires free localhost TCP 40721 and UDP 40722"]
    fn desktop_pair_transfer_import_and_reconnect() {
        let temp = tempfile::tempdir().unwrap();
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        let ac = a.join("profile");
        let bc = b.join("profile");
        let ad = a.join("10-Tracks");
        let bd = b.join("10-Tracks");
        for dir in [&ad, &bd] { fs::create_dir_all(dir.join("2OK")).unwrap(); }
        fs::write(ad.join("2OK/order.txt"), b"order").unwrap();
        fs::write(bd.join("2OK/report.txt"), b"report").unwrap();
        fs::write(bd.join("task.gpx"), br#"<gpx><wpt lat="55.1" lon="83.1"><name>Task</name></wpt></gpx>"#).unwrap();

        let mut coord = Client::start(&ac, &a, Role::Coordinator, "", None).unwrap();
        wait(|| coord.snapshot().coordinator_started);
        let start_ok = || Client::start(&bc, &b, Role::Cartographer, "127.0.0.1", None).unwrap();
        let mut ok = start_ok();
        wait(|| coord.snapshot().code.is_some() && ok.snapshot().code.is_some());
        let code = coord.snapshot().code.unwrap();
        assert!(ok.snapshot().code.as_deref() == Some(code.as_str()));
        assert!(!coord.confirm("wrong"));
        assert!(coord.confirm(&code) && ok.confirm(&code));
        wait(|| coord.snapshot().phase == Phase::Connected && ok.snapshot().phase == Phase::Connected);
        assert!(has_peer(&ac) && has_peer(&bc));
        let mut tracks = Vec::new();
        let mut points = Vec::new();
        let mut next = 1;
        let mut ts = HashMap::new();
        let mut ws = HashMap::new();
        let hidden = Default::default();
        let mut model = ImportState {
            tracks: &mut tracks, waypoints: &mut points, next_id: &mut next,
            sync_track_slots: &mut ts, sync_waypoint_slots: &mut ws, sync_dismissed: &hidden,
        };
        wait(|| {
            let update = coord.poll(&mut model);
            assert!(update.error.is_none(), "{:?}", update.error);
            model.waypoints.len() == 1 && matches!(&model.waypoints[0].source, FileSource::Synced { .. })
                && bd.join("2OK/order.txt").exists() && ad.join("2OK/report.txt").exists()
        });
        assert_eq!(fs::read(bd.join("2OK/order.txt")).unwrap(), b"order");
        assert_eq!(fs::read(ad.join("2OK/report.txt")).unwrap(), b"report");
        let id = model.waypoints[0].id;
        Arc::make_mut(&mut model.waypoints[0]).visible = false;
        fs::write(bd.join("task.gpx"), br#"<gpx><wpt lat="55.2" lon="83.2"><name>Updated</name></wpt></gpx>"#).unwrap();
        wait(|| {
            coord.poll(&mut model);
            model.waypoints.len() == 1 && model.waypoints[0].name == "Updated"
        });
        assert_eq!(model.waypoints[0].id, id);
        assert!(!model.waypoints[0].visible);
        ok.stop();
        wait(|| ok.finished() && coord.snapshot().phase != Phase::Connected);
        drop(ok);
        let mut again = start_ok();
        wait(|| again.snapshot().phase == Phase::Connected && coord.snapshot().phase == Phase::Connected);
        coord.stop();
        assert!(!coord.poll(&mut model).changed);
        wait(|| coord.finished() && again.snapshot().phase != Phase::Connected);
        assert!(!again.finished());
        again.stop();
        wait(|| again.finished());
    }
}
