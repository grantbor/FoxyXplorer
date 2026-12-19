//! Slint's GUI-thread controller for the shared FoxyDrop HTTP service.
//! No Slint handles cross threads; one owned runtime serializes start/stop.
use crate::DesktopWindow;
use foxy_services::foxydrop::{self, DropService, Locale, Phase};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use std::{net::{Ipv4Addr, SocketAddr}, path::{Path, PathBuf}, rc::Rc,
    sync::{Arc, atomic::{AtomicBool, Ordering}}};
use tokio::{runtime::Runtime, task::JoinHandle};

// The desktop owns the locale, not the shared service. HTTP handlers may
// read it on the runtime threads while the user changes the GUI language.
static ENGLISH: AtomicBool = AtomicBool::new(false);
fn language() -> &'static str { if ENGLISH.load(Ordering::Relaxed) { "en" } else { "ru" } }
fn translate(key: &'static str) -> &'static str { text(key, language() == "en") }
fn locale() -> Locale { Locale { language, translate } }
fn text(key: &'static str, english: bool) -> &'static str {
    let (en, ru) = match key {
        "msg_0409" => ("FoxyDrop is already running", "FoxyDrop уже запущен"),
        "msg_0410" => ("Upload folder not found: {folder}", "Не найдена папка загрузки: {folder}"),
        "msg_0411" => ("Upload folder is not writable: {error}", "Нет доступа для записи в папку: {error}"),
        "msg_0412" => ("Could not open port: {error}", "Невозможно открыть порт: {error}"),
        "msg_0413" => ("Could not start FoxyDrop: {error}", "Невозможно запустить FoxyDrop: {error}"),
        "msg_0414" => ("Too many matching filenames", "Слишком много совпадающих имён"),
        "msg_0415" => ("Upload failed", "Сбой загрузки"),
        "msg_0416" => ("Unsupported file type", "Неподдерживаемый тип"),
        "msg_0417" => ("Uploaded successfully", "Успешно загружено"),
        "msg_0418" => ("Upload files", "Загрузить файлы"),
        "msg_0419" => ("Uploading…", "Загрузка…"),
        "msg_0382" => ("No local IPv4 address found", "Не найден IPv4-адрес локальной сети"),
        "msg_0383" => ("The server stopped unexpectedly", "Сервер неожиданно остановился"),
        _ => return key,
    };
    if english { en } else { ru }
}

pub(crate) const PREFERRED_PORT: u16 = 8070;

enum Pending {
    Start(JoinHandle<Result<SocketAddr, String>>),
    Stop(JoinHandle<()>),
}
impl Pending {
    fn finished(&self) -> bool {
        match self { Self::Start(job) => job.is_finished(), Self::Stop(job) => job.is_finished() }
    }
}

pub(crate) struct DropDisplay {
    service: Arc<DropService>,
    runtime: Option<Runtime>,
    pending: Option<Pending>,
    address: Option<SocketAddr>,
    ips: Vec<Ipv4Addr>,
    selected: Option<Ipv4Addr>,
    error: String,
    stop_after_start: bool,
    preferred_port: u16,
}

impl Default for DropDisplay {
    fn default() -> Self { Self::new(PREFERRED_PORT) }
}

impl DropDisplay {
    pub(crate) fn new(preferred_port: u16) -> Self {
        Self { service: Arc::new(DropService::new(PathBuf::new(), locale())), runtime: None,
            pending: None, address: None, ips: Vec::new(), selected: None,
            error: String::new(), stop_after_start: false, preferred_port }
    }

    fn phase(&self) -> Phase {
        match &self.pending {
            Some(Pending::Start(_)) => Phase::Starting,
            Some(Pending::Stop(_)) => Phase::Stopping,
            None if self.address.is_some() => Phase::Running,
            None => Phase::Stopped,
        }
    }

    fn refresh_ips(&mut self) {
        if self.phase() != Phase::Stopped { return; }
        self.ips = foxydrop::local_ipv4_addresses();
        if !self.selected.is_some_and(|ip| self.ips.contains(&ip)) {
            self.selected = self.ips.first().copied();
        }
    }

    fn select(&mut self, index: i32) {
        if self.phase() != Phase::Stopped { return; }
        if let Some(ip) = usize::try_from(index).ok().and_then(|i| self.ips.get(i)).copied() {
            self.selected = Some(ip);
            self.error.clear();
        }
    }

    fn choose_directory(&mut self, directory: PathBuf) -> bool {
        // Do not redirect an active upload or an in-flight start.
        if self.phase() != Phase::Stopped { return false; }
        let changed = self.service.directory() != directory;
        self.service.set_directory(directory);
        self.error.clear();
        changed
    }

    // Session metadata, including a missing directory, is retained exactly.
    // Start performs validation; no automatic directory creation or service
    // startup. A legacy default applies only during the initial import.
    fn load_folder(&mut self, session: Option<&foxy_core::session::Session>) {
        self.retire_for_workspace();
        // Unlike a manual folder edit, this belongs to the new workspace.
        // Any still-draining requests own the previous service/directory.
        self.service.set_directory(session.map(|s| PathBuf::from(&s.foxydrop_folder)).unwrap_or_default());
    }

    pub(crate) fn restore_folder(&mut self, ui: &DesktopWindow, session: Option<&foxy_core::session::Session>) {
        self.load_folder(session);
        self.publish(ui);
    }

    pub(crate) fn capture_folder(&self, session: &mut foxy_core::session::Session) {
        session.foxydrop_folder = self.service.directory().to_string_lossy().into_owned();
    }

    fn change_kit(&mut self, previous: Option<&Path>, next: &Path) {
        let same = previous.and_then(|p| std::path::absolute(p).ok())
            .is_some_and(|p| p.as_path() == next);
        self.retire_for_workspace();
        if !same { self.service.set_directory(PathBuf::new()); }
    }

    pub(crate) fn kit_changed(&mut self, ui: &DesktopWindow, previous: Option<&Path>, next: &Path) {
        self.change_kit(previous, next);
        self.publish(ui);
    }

    // A committed workspace change silently retires the old service. Its
    // router retains its own directory Arc until all accepted connections
    // have ended; changing the new service's folder cannot redirect an old
    // request. The GUI remains responsive and Start stays disabled until the
    // previous listener and connections have been joined.
    fn retire_for_workspace(&mut self) {
        self.error.clear();
        if self.phase() == Phase::Stopped { return; }
        let replacement = Arc::new(DropService::new(self.service.directory(), locale()));
        let old = std::mem::replace(&mut self.service, replacement);
        let pending = self.pending.take();
        let stopping = old.stop(); // signal an already running listener now
        self.address = None;
        self.stop_after_start = false;
        let runtime = self.runtime.as_ref().expect("active FoxyDrop owns a runtime");
        self.pending = Some(Pending::Stop(runtime.spawn(async move {
            match pending {
                Some(Pending::Start(job)) => { let _ = job.await; }
                Some(Pending::Stop(job)) => { let _ = job.await; }
                None => {}
            }
            if let Some(join) = stopping { DropService::finish_stop(join).await; }
            // Start may have installed its listener after the first stop.
            if let Some(join) = old.stop() { DropService::finish_stop(join).await; }
        })));
    }

    fn start_on(&mut self, ip: Ipv4Addr, port: u16) {
        if self.phase() != Phase::Stopped { return; }
        self.error.clear();
        self.stop_after_start = false;
        if self.runtime.is_none() {
            match tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build() {
                Ok(runtime) => self.runtime = Some(runtime),
                Err(error) => { self.error = translate("msg_0413").replace("{error}", &error.to_string()); return; }
            }
        }
        let service = self.service.clone();
        self.pending = Some(Pending::Start(self.runtime.as_ref().unwrap().spawn(async move {
            service.start(ip, port).await
        })));
    }

    fn start_selected(&mut self) {
        if self.phase() != Phase::Stopped { return; }
        // Revalidate the chosen IP, but never silently expose the server on
        // a different interface if the network changed since the dialog opened.
        let selected = self.selected;
        self.refresh_ips();
        let Some(ip) = selected.filter(|ip| self.ips.contains(ip)) else {
            self.error = if self.ips.is_empty() { translate("msg_0382").into() }
                else if language() == "en" { "Network addresses changed; select an IP and press Start again.".into() }
                else { "Сетевые адреса изменились; выберите IP и снова нажмите «Запустить».".into() };
            return;
        };
        if self.service.directory().as_os_str().is_empty() {
            self.error = if language() == "en" { "Choose an upload folder first.".into() }
                else { "Сначала выберите папку загрузки.".into() };
            return;
        }
        self.start_on(ip, self.preferred_port);
    }

    fn request_stop(&mut self) {
        match self.phase() {
            Phase::Starting => { self.stop_after_start = true; }
            Phase::Running => {
                self.address = None;
                if let Some(join) = self.service.stop() {
                    self.pending = Some(Pending::Stop(self.runtime.as_ref().unwrap().spawn(DropService::finish_stop(join))));
                }
            }
            Phase::Stopped | Phase::Stopping => {}
        }
    }

    // Called only on the GUI thread. block_on consumes completed join
    // handles, never waits on the server or its asynchronous shutdown.
    fn advance(&mut self) -> bool {
        if self.pending.as_ref().is_some_and(Pending::finished) {
            match self.pending.take().unwrap() {
                Pending::Start(job) => match self.runtime.as_ref().unwrap().block_on(job) {
                    Ok(Ok(addr)) => {
                        self.address = Some(addr);
                        if self.stop_after_start { self.request_stop(); }
                    }
                    Ok(Err(error)) => self.error = error,
                    Err(error) => self.error = translate("msg_0413").replace("{error}", &error.to_string()),
                },
                Pending::Stop(job) => {
                    if let Err(error) = self.runtime.as_ref().unwrap().block_on(job) {
                        self.error = error.to_string();
                    }
                }
            }
            self.stop_after_start = false;
            return true;
        }
        if self.phase() == Phase::Running && !self.service.is_running() {
            self.request_stop();
            self.error = translate("msg_0383").into();
            return true;
        }
        false
    }

    fn publish(&self, ui: &DesktopWindow) {
        ui.set_foxydrop_phase(match self.phase() { Phase::Stopped => 0, Phase::Starting => 1, Phase::Running => 2, Phase::Stopping => 3 });
        ui.set_foxydrop_waiting_to_stop(self.stop_after_start);
        ui.set_foxydrop_ips(Rc::new(VecModel::from(self.ips.iter().map(|ip| SharedString::from(ip.to_string())).collect::<Vec<_>>())).into());
        ui.set_foxydrop_ip_index(self.selected.and_then(|ip| self.ips.iter().position(|v| *v == ip)).map_or(-1, |i| i as i32));
        ui.set_foxydrop_folder(self.service.directory().to_string_lossy().as_ref().into());
        ui.set_foxydrop_error(self.error.as_str().into());
        let url = self.address.map(foxydrop::url).unwrap_or_default();
        let qr = qr_pixels(&url).map(|(side, bytes)| {
            let mut pixels = SharedPixelBuffer::<Rgba8Pixel>::new(side, side);
            pixels.make_mut_bytes().copy_from_slice(&bytes);
            Image::from_rgba8(pixels)
        }).unwrap_or_default();
        ui.set_foxydrop_url(url.into());
        ui.set_foxydrop_qr(qr);
    }

    pub(crate) fn open(&mut self, ui: &DesktopWindow) {
        ENGLISH.store(ui.get_english(), Ordering::Relaxed);
        self.refresh_ips();
        self.publish(ui);
        ui.set_foxydrop_dialog_open(true);
    }
    pub(crate) fn select_ip(&mut self, ui: &DesktopWindow, index: i32) { self.select(index); self.publish(ui); }
    pub(crate) fn refresh(&mut self, ui: &DesktopWindow) { self.refresh_ips(); self.error.clear(); self.publish(ui); }
    pub(crate) fn folder_picker_start(&self, kit: Option<&Path>) -> Option<PathBuf> {
        let current = self.service.directory();
        if current.is_dir() { return Some(current); }
        // Match Iced: suggest only an existing 10-Tracks, never create it
        // or silently select the kit root as the receive folder.
        let tracks = kit?.join("10-Tracks");
        tracks.is_dir().then_some(tracks)
    }
    pub(crate) fn can_choose_folder(&self) -> bool { self.phase() == Phase::Stopped }
    pub(crate) fn set_folder(&mut self, ui: &DesktopWindow, folder: PathBuf) -> bool {
        let changed = self.choose_directory(folder);
        self.publish(ui);
        changed
    }
    pub(crate) fn start(&mut self, ui: &DesktopWindow) { self.start_selected(); self.publish(ui); }
    pub(crate) fn stop(&mut self, ui: &DesktopWindow) { self.error.clear(); self.request_stop(); self.publish(ui); }
    pub(crate) fn poll(&mut self, ui: &DesktopWindow) {
        ENGLISH.store(ui.get_english(), Ordering::Relaxed);
        if self.advance() { self.publish(ui); }
    }

    // Normal window close signals Stop and hides the window in one action.
    // Join the pending transition after the event loop returns, also covering
    // exceptional exit and an outstanding Start or workspace retirement.
    pub(crate) fn shutdown(&mut self) {
        let Some(runtime) = self.runtime.take() else { return; };
        if let Some(pending) = self.pending.take() {
            match pending {
                Pending::Start(job) => { let _ = runtime.block_on(job); }
                Pending::Stop(job) => { let _ = runtime.block_on(job); }
            }
        }
        if let Some(join) = self.service.stop() { runtime.block_on(DropService::finish_stop(join)); }
        self.address = None;
        self.stop_after_start = false;
        runtime.shutdown_timeout(std::time::Duration::from_secs(2));
    }
}
impl Drop for DropDisplay {
    fn drop(&mut self) { self.shutdown(); }
}

// Integer module raster, opaque white background and four-module quiet zone.
fn qr_pixels(url: &str) -> Option<(u32, Vec<u8>)> {
    if url.is_empty() { return None; }
    let qr = foxydrop::qr_matrix(url)?;
    let module = 6usize;
    let side = (qr.width + 8) * module;
    let mut rgba = vec![255; side * side * 4];
    for y in 0..qr.width {
        for x in 0..qr.width {
            if !qr.dark[y * qr.width + x] { continue; }
            for py in (y + 4) * module..(y + 5) * module {
                for px in (x + 4) * module..(x + 5) * module {
                    let i = (py * side + px) * 4;
                    rgba[i..i+3].fill(0);
                }
            }
        }
    }
    Some((side as u32, rgba))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{net::TcpListener, time::{Duration, Instant}};

    fn settle(display: &mut DropDisplay) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while display.pending.is_some() {
            display.advance();
            assert!(Instant::now() < deadline, "FoxyDrop phase did not complete");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn desktop_lifecycle_is_explicit_and_stop_releases_socket() {
        let folder = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let mut display = DropDisplay::default();
        assert_eq!(display.phase(), Phase::Stopped);
        assert!(display.runtime.is_none());
        display.choose_directory(folder.path().to_path_buf());
        let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = occupied.local_addr().unwrap().port();
        display.start_on(Ipv4Addr::LOCALHOST, port);
        assert_eq!(display.phase(), Phase::Starting);
        display.choose_directory(other.path().to_path_buf());
        assert_eq!(display.service.directory(), folder.path());
        settle(&mut display);
        assert_eq!(display.phase(), Phase::Running);
        let address = display.address.unwrap();
        assert_ne!(address.port(), port);
        assert!(display.service.is_running());
        let response = reqwest::blocking::Client::builder().no_proxy().timeout(Duration::from_secs(5)).build().unwrap()
            .get(foxydrop::url(address)).send().unwrap();
        assert!(response.status().is_success());
        drop(response);
        display.request_stop();
        settle(&mut display);
        assert_eq!(display.phase(), Phase::Stopped);
        assert!(display.address.is_none());
        assert!(std::net::TcpStream::connect_timeout(&address, Duration::from_millis(500)).is_err());
        display.start_on(Ipv4Addr::LOCALHOST, 0);
        settle(&mut display);
        assert_eq!(display.phase(), Phase::Running);
        display.request_stop();
        settle(&mut display);
        assert_eq!(display.phase(), Phase::Stopped);
        display.start_on(Ipv4Addr::LOCALHOST, 0);
        // A main-window close while Start is pending must not leave a server.
        display.request_stop();
        settle(&mut display);
        assert_eq!(display.phase(), Phase::Stopped);
        assert!(!display.service.is_running());
        display.shutdown();
        assert!(display.runtime.is_none());
    }

    #[test]
    fn session_folder_round_trip_and_kit_reset_never_start_server() {
        use foxy_core::session::{load_session_from, write_session_to};
        use crate::{PreviewState, default_camera, desktop_session::{self, ViewFlags}};
        let dir = tempfile::tempdir().unwrap();
        let kit = dir.path().join("kit");
        let tracks = kit.join("10-Tracks");
        std::fs::create_dir_all(&tracks).unwrap();
        let path = dir.path().join("test.foxy");
        let mut display = DropDisplay::default();
        assert_eq!(display.folder_picker_start(Some(&kit)), Some(tracks.clone()));
        assert_eq!(display.folder_picker_start(Some(dir.path())), None);
        assert!(display.choose_directory(tracks.clone()));
        let flags = ViewFlags { grid: true, utm: false, labels: true, wiki: false,
            area_labels: true, dem: false, dark: false };
        let mut snapshot = desktop_session::snapshot(&PreviewState::default(), default_camera(), flags, None, None).unwrap();
        display.capture_folder(&mut snapshot);
        write_session_to(&snapshot, &path).unwrap();
        let loaded = load_session_from(&path).unwrap();
        let mut restored = DropDisplay::default();
        restored.load_folder(Some(&loaded));
        assert_eq!(restored.service.directory(), tracks);
        assert!(restored.runtime.is_none());
        restored.change_kit(Some(&kit), &kit);
        assert_eq!(restored.service.directory(), tracks);
        restored.change_kit(Some(&kit), &dir.path().join("other"));
        restored.capture_folder(&mut snapshot);
        assert!(snapshot.foxydrop_folder.is_empty());
        restored.load_folder(Some(&loaded));
        let missing = dir.path().join("missing");
        snapshot.foxydrop_folder = missing.to_string_lossy().into_owned();
        restored.load_folder(Some(&snapshot));
        assert_eq!(restored.service.directory(), missing);
        assert!(!missing.exists());
        restored.load_folder(None);
        assert!(restored.service.directory().as_os_str().is_empty());
        assert_eq!(load_session_from(&path).unwrap().foxydrop_folder, loaded.foxydrop_folder);
        assert!(restored.runtime.is_none());
    }

    #[test]
    fn workspace_change_retires_running_server_without_redirecting_uploads() {
        use std::io::Write;
        let first = tempfile::tempdir().unwrap();
        let next = tempfile::tempdir().unwrap();
        let mut display = DropDisplay::default();
        assert!(display.choose_directory(first.path().to_path_buf()));
        std::fs::write(first.path().join("keep.plt"), b"complete").unwrap();
        display.start_on(Ipv4Addr::LOCALHOST, 0);
        settle(&mut display);
        let address = display.address.unwrap();
        let old = display.service.clone();
        let mut stream = std::net::TcpStream::connect(address).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        let prefix = "--test\r\nContent-Disposition: form-data; name=\"file\"; filename=\"unfinished.plt\"\r\n\r\n";
        write!(stream, "POST /upload HTTP/1.1\r\nHost: {address}\r\nContent-Type: multipart/form-data; boundary=test\r\nContent-Length: {}\r\n\r\n{prefix}", prefix.len() + 16_384).unwrap();
        stream.write_all(&[b'x'; 4096]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(8);
        while !std::fs::read_dir(first.path()).unwrap().any(|entry| entry.unwrap().path().extension().is_some_and(|ext| ext == "part")) {
            assert!(Instant::now() < deadline, "upload did not enter staging");
            std::thread::sleep(Duration::from_millis(10));
        }
        display.change_kit(Some(first.path()), next.path());
        assert_eq!(display.phase(), Phase::Stopping);
        assert!(display.address.is_none());
        assert!(display.service.directory().as_os_str().is_empty());
        assert_eq!(old.directory(), first.path());
        // A second workspace change while Stop is pending is allowed.
        let flags = crate::desktop_session::ViewFlags { grid: true, utm: false, labels: true,
            wiki: false, area_labels: true, dem: false, dark: false };
        let mut session = crate::desktop_session::snapshot(&crate::PreviewState::default(), crate::default_camera(), flags, None, None).unwrap();
        session.foxydrop_folder = next.path().to_string_lossy().into_owned();
        display.load_folder(Some(&session));
        assert_eq!(display.service.directory(), next.path());
        assert!(!display.can_choose_folder());
        assert_eq!(old.directory(), first.path());
        settle(&mut display);
        assert_eq!(display.phase(), Phase::Stopped);
        assert!(!old.is_running());
        assert!(std::net::TcpStream::connect_timeout(&address, Duration::from_millis(500)).is_err());
        assert_eq!(std::fs::read(first.path().join("keep.plt")).unwrap().as_slice(), b"complete");
        assert_eq!(std::fs::read_dir(first.path()).unwrap().count(), 1);
        assert_eq!(std::fs::read_dir(next.path()).unwrap().count(), 0);
        drop(stream);
        display.start_on(Ipv4Addr::LOCALHOST, 0);
        settle(&mut display);
        assert_eq!(display.phase(), Phase::Running);
        let address = display.address.unwrap();
        // One normal close requests Stop and joins on event-loop exit.
        display.request_stop();
        display.shutdown();
        assert!(std::net::TcpStream::connect_timeout(&address, Duration::from_millis(500)).is_err());
        assert!(display.runtime.is_none());
    }

    #[test]
    fn workspace_change_during_start_never_leaves_a_listener() {
        let folder = tempfile::tempdir().unwrap();
        let mut display = DropDisplay::default();
        assert!(display.choose_directory(folder.path().to_path_buf()));
        display.start_on(Ipv4Addr::LOCALHOST, 0);
        let old = display.service.clone();
        assert_eq!(display.phase(), Phase::Starting);
        display.load_folder(None);
        assert_eq!(display.phase(), Phase::Stopping);
        assert!(display.service.directory().as_os_str().is_empty());
        assert_eq!(old.directory(), folder.path());
        settle(&mut display);
        assert_eq!(display.phase(), Phase::Stopped);
        assert!(!old.is_running());
        assert!(old.stop().is_none());
        assert!(display.address.is_none());
        assert!(display.choose_directory(folder.path().to_path_buf()));
        display.start_on(Ipv4Addr::LOCALHOST, 0);
        settle(&mut display);
        assert_eq!(display.phase(), Phase::Running);
        display.shutdown();
    }

    #[test]
    fn invalid_directory_is_an_error_and_retry_is_possible() {
        let folder = tempfile::tempdir().unwrap();
        let mut display = DropDisplay::default();
        display.choose_directory(folder.path().join("missing"));
        display.start_on(Ipv4Addr::LOCALHOST, 0);
        settle(&mut display);
        assert_eq!(display.phase(), Phase::Stopped);
        assert!(!display.error.is_empty());
        display.choose_directory(folder.path().to_path_buf());
        display.start_on(Ipv4Addr::LOCALHOST, 0);
        settle(&mut display);
        let address = display.address.unwrap();
        display.shutdown();
        assert!(std::net::TcpStream::connect_timeout(&address, Duration::from_millis(500)).is_err());
    }

    #[test]
    fn qr_has_exact_modules_and_four_module_quiet_zone() {
        let url = "http://192.168.1.2:8070";
        let matrix = foxydrop::qr_matrix(url).unwrap();
        let (side, bytes) = qr_pixels(url).unwrap();
        let side = side as usize;
        assert_eq!(side, (matrix.width + 8) * 6);
        assert_eq!(bytes.len(), side * side * 4);
        for y in 0..side {
            for x in 0..side {
                let dark = x/6 >= 4 && y/6 >= 4 && x/6 < matrix.width + 4 && y/6 < matrix.width + 4
                    && matrix.dark[(y/6 - 4) * matrix.width + x/6 - 4];
                let v = if dark { 0 } else { 255 };
                assert_eq!(&bytes[(y*side+x)*4..(y*side+x)*4+4], &[v,v,v,255]);
            }
        }
        assert!(qr_pixels("").is_none());
    }

    #[test]
    fn both_locales_cover_all_shared_server_keys() {
        for i in 409..=419 {
            // text accepts the same static literals the shared service uses.
            let key = ["msg_0409", "msg_0410", "msg_0411", "msg_0412", "msg_0413", "msg_0414", "msg_0415",
                "msg_0416", "msg_0417", "msg_0418", "msg_0419"][i-409];
            for english in [false, true] { assert_ne!(text(key, english), key); }
        }
    }
}
