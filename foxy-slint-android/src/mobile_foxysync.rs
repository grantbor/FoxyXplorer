//! Native Android controller; all protocol, crypto and file policy live in foxy-services.
use crate::{AndroidWindow, document::{self, SyncStorage}, session::KitSource};
use foxy_services::foxysync::{self, Channel, Phase, Role, Storage, network::{self, Service}};
use std::{net::{IpAddr, Ipv4Addr}, path::PathBuf, rc::Rc,
    sync::{Arc, mpsc}, thread};
use slint::{SharedString, VecModel};

struct Live {
    role: Role,
    tracks: PathBuf,
    storage: Arc<SyncStorage>,
    service: Arc<Service>,
    worker: thread::JoinHandle<()>,
    prepared: mpsc::Receiver<Result<(), String>>,
    ready: bool,
    start_error: Option<String>,
    stopping: bool,
}
pub struct MobileSync {
    root: PathBuf,
    profile: PathBuf,
    live: Option<Live>,
    ips: Vec<Ipv4Addr>,
    locked: bool,
    last_seq: u64,
    needs_import: bool,
    last_code: String,
}
impl MobileSync {
    pub fn new(ui: &AndroidWindow, files: &std::path::Path) -> Self {
        let profile = files.join("mobile-sync-profile");
        let prefs = std::fs::read_to_string(profile.join("preferences.txt")).unwrap_or_default();
        let mut lines = prefs.lines();
        ui.set_sync_role(if Role::from_config(lines.next().unwrap_or_default()) == Role::Coordinator { 1 } else { 0 });
        ui.set_sync_peer_ip(lines.next().unwrap_or_default().into());
        ui.set_sync_pinned(network::has_peer(&profile));
        Self { root: files.join("mobile-sync"), profile, live: None, ips: vec![], locked: false,
            last_seq: 0, needs_import: false, last_code: String::new() }
    }
    pub fn active(&self) -> bool { self.live.is_some() }
    pub fn locked(&self) -> bool { self.locked }
    pub fn open(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp, source: &KitSource) {
        ui.set_sync_folder(format!("{}/10-Tracks", source.document.name).into());
        ui.set_sync_open(true);
        ui.set_sync_forget_armed(false);
        if !self.active() { self.refresh(ui, app); }
    }
    pub fn refresh(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp) {
        if self.active() { return; }
        let previous = usize::try_from(ui.get_sync_ip_index()).ok().and_then(|i| self.ips.get(i).copied());
        let mut ips = foxy_services::foxydrop::local_ipv4_addresses();
        ips.extend(document::drop_ips(app));
        ips.retain(|ip| !ip.is_loopback() && !ip.is_unspecified() && !ip.is_link_local()
            && !ip.is_broadcast() && !ip.is_multicast());
        ips.sort_by_key(|ip| {
            let o = ip.octets();
            (if o[0] == 192 && o[1] == 168 { 0 } else if o[0] == 10 { 1 }
             else if ip.is_private() { 2 } else { 3 }, o)
        });
        ips.dedup();
        self.ips = ips;
        let index = previous.and_then(|ip| self.ips.iter().position(|v| *v == ip))
            .map(|i| i as i32).unwrap_or(if self.ips.is_empty() { -1 } else { 0 });
        let rows: Vec<SharedString> = self.ips.iter().map(|ip| ip.to_string().into()).collect();
        ui.set_sync_ips(Rc::new(VecModel::from(rows)).into());
        ui.set_sync_ip_index(index);
    }
    pub fn start(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp, source: KitSource) {
        if self.active() { return; }
        let role = if ui.get_sync_role() == 1 { Role::Coordinator } else { Role::Cartographer };
        let ip = ui.get_sync_peer_ip().trim().to_owned();
        if role == Role::Cartographer && !ip.is_empty() && ip.parse::<IpAddr>().is_err() {
            ui.set_sync_details("Некорректный IP координатора".into());
            return;
        }
        let identity = format!("{}\n{}", source.root, source.document.uri);
        let id = ring::digest::digest(&ring::digest::SHA256, identity.as_bytes());
        let key = id.as_ref().iter().map(|b| format!("{b:02x}")).collect::<String>();
        let tracks = self.root.join(key).join(foxysync::FOLDER);
        let tracks = match std::fs::create_dir_all(&tracks).and_then(|_| tracks.canonicalize()) {
            Ok(tracks) => tracks,
            Err(e) => { ui.set_sync_details(e.to_string().into()); return; }
        };
        let storage = match SyncStorage::new(app, source, tracks.clone()) {
            Ok(storage) => Arc::new(storage),
            Err(e) => { ui.set_sync_details(e.into()); return; }
        };
        let service = Service::with_storage(self.profile.clone(), Some(storage.clone()));
        let peer = service.clone();
        let target = storage.clone();
        let path = tracks.clone();
        let manual = ip.clone();
        let (tx, prepared) = mpsc::channel();
        let worker = thread::Builder::new().name("foxy-mobile-sync".into()).spawn(move || {
            // Complete the first SAF mirror before opening a listener or
            // discovering a peer. This avoids stale receipt acknowledgements.
            let initial = target.await_foreground().and_then(|_| target.refresh(Channel::Tracks));
            if initial.is_ok() { let _ = target.refresh(Channel::Exchange); }
            let runtime = initial.and_then(|_| tokio::runtime::Builder::new_current_thread()
                .enable_all().build().map_err(|e| e.to_string()));
            match runtime {
                Ok(runtime) => {
                    let _ = tx.send(Ok(()));
                    runtime.block_on(async {
                        let running = peer.clone().run(role, manual, path);
                        tokio::pin!(running);
                        let monitor = async {
                            loop {
                                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                                if let Err(e) = target.foreground_status() { break e; }
                            }
                        };
                        tokio::select! {
                            _ = &mut running => {},
                            error = monitor => {
                                // Notification Stop / system service loss also stops
                                // the protocol, independent of the Slint event loop.
                                peer.stop();
                                target.close();
                                running.await;
                                let _ = tx.send(Err(error));
                            }
                        }
                    });
                }
                Err(e) => { let _ = tx.send(Err(e)); }
            }
            target.finish_foreground();
        });
        match worker {
            Ok(worker) => {
                self.live = Some(Live { role, tracks, storage, service, worker, prepared, ready: false, start_error: None, stopping: false });
                self.last_seq = 0;
                self.needs_import = role == Role::Coordinator;
                self.last_code.clear();
                ui.set_sync_active(true);
                ui.set_sync_status("Подготовка папки обмена…".into());
                ui.set_sync_details("".into());
                ui.set_sync_events("".into());
                ui.set_sync_code("".into());
                ui.set_sync_confirmed(false);
                ui.set_sync_forget_armed(false);
                let result = std::fs::create_dir_all(&self.profile)
                    .and_then(|_| foxy_services::atomic_write::write(&self.profile.join("preferences.txt"),
                        format!("{}\n{}\n", role.as_config(), ip)));
                if let Err(e) = result { ui.set_sync_details(e.to_string().into()); }
            }
            Err(e) => {
                storage.finish_foreground();
                ui.set_sync_details(e.to_string().into());
            }
        }
    }

    pub fn confirm(&mut self, ui: &AndroidWindow, code: &str) {
        if self.live.as_ref().is_some_and(|l| !l.stopping && l.service.confirm_displayed_code(code)) {
            ui.set_sync_confirmed(true);
        }
    }

    pub fn forget(&mut self, ui: &AndroidWindow) {
        if self.active() || !ui.get_sync_forget_armed() { return; }
        ui.set_sync_forget_armed(false);
        ui.set_sync_details(network::forget_peer(&self.profile).err().unwrap_or_default().into());
        ui.set_sync_pinned(network::has_peer(&self.profile));
    }

    pub fn stop(&mut self, ui: &AndroidWindow) {
        if let Some(live) = &mut self.live {
            live.stopping = true;
            live.service.stop();
            live.storage.close();
            ui.set_sync_stopping(true);
            ui.set_sync_status("Остановка…".into());
            ui.set_sync_code("".into());
            self.needs_import = false;
        }
    }

    pub fn poll(&mut self, ui: &AndroidWindow) {
        let Some(live) = &mut self.live else { return; };
        while let Ok(event) = live.prepared.try_recv() {
            match event {
                Ok(()) => live.ready = true,
                Err(e) => live.start_error = Some(e),
            }
        }
        let snapshot = live.service.snapshot();
        if snapshot.coordinator_started && !self.locked {
            self.locked = true;
            ui.set_sync_blocked(true);
        }
        if live.worker.is_finished() {
            let mut live = self.live.take().unwrap();
            let stopped = live.stopping;
            live.storage.close();
            let _ = live.worker.join();
            while let Ok(event) = live.prepared.try_recv() {
                if let Err(e) = event { live.start_error = Some(e); }
            }
            ui.set_sync_active(false);
            ui.set_sync_stopping(false);
            ui.set_sync_phase(0);
            ui.set_sync_code("".into());
            ui.set_sync_confirmed(false);
            ui.set_sync_status("Выключен".into());
            ui.set_sync_pinned(network::has_peer(&self.profile));
            self.needs_import = false;
            if let Some(e) = live.start_error.filter(|_| !stopped) { ui.set_sync_details(e.into()); }
            else if !stopped { ui.set_sync_details("Служба FoxySync завершена".into()); }
            return;
        }
        if live.stopping || !live.ready { return; }
        let (phase, status) = match snapshot.phase {
            Phase::Off => (0, "Выключен"),
            Phase::Waiting if live.role == Role::Coordinator && !snapshot.coordinator_started => (1, "Запуск Координатора…"),
            Phase::Waiting if live.role == Role::Coordinator => (1, "Ожидание ОК"),
            Phase::Waiting => (1, "Ожидание Координатора"),
            Phase::Pairing => (2, "Сопряжение устройств"),
            Phase::Connected => (3, "Есть контакт"),
            Phase::Lost => (4, "Связь потеряна · переподключение"),
        };
        ui.set_sync_phase(phase);
        ui.set_sync_status(status.into());
        let code = if phase == 2 { snapshot.code.unwrap_or_default() } else { String::new() };
        if code != self.last_code {
            self.last_code = code.clone();
            ui.set_sync_confirmed(false);
            ui.set_sync_code(code.clone().into());
            if !code.is_empty() && !ui.get_img_busy() && !ui.get_settings_open() && !ui.get_drop_open() {
                ui.set_sync_open(true);
            }
        }
        if snapshot.received_seq != self.last_seq {
            self.last_seq = snapshot.received_seq;
            self.needs_import |= live.role == Role::Coordinator;
            ui.set_sync_events(snapshot.recent_events.iter().rev().take(5)
                .map(|(_, msg)| msg.as_str()).collect::<Vec<_>>().join("\n").into());
        }
        ui.set_sync_pinned(network::has_peer(&self.profile));
        let mut details = if phase == 2 || phase == 3 { String::new() } else { snapshot.message.unwrap_or_default() };
        if self.locked { details.push_str("\nFoxyDrop отключён до выхода из приложения."); }
        ui.set_sync_details(details.trim().into());
    }

    pub fn take_import(&mut self) -> Option<PathBuf> {
        let live = self.live.as_ref()?;
        if !self.needs_import || !live.ready || live.stopping || live.role != Role::Coordinator
            || !live.service.snapshot().coordinator_started { return None; }
        self.needs_import = false;
        Some(live.tracks.clone())
    }
    pub fn shutdown(&mut self) {
        if let Some(live) = self.live.take() {
            live.service.stop();
            live.storage.close();
            let _ = live.worker.join();
        }
    }
}
impl Drop for MobileSync {
    fn drop(&mut self) { self.shutdown(); }
}
