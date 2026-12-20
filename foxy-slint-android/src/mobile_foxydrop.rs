//! Own the listener independently of the dialog, with a fixed SAF destination.
use crate::{AndroidWindow, document::{self, DropTarget}, session::KitSource};
use foxy_services::foxydrop::{self, DropService, Locale, Phase};
use slint::{Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, VecModel};
use std::{
    net::{Ipv4Addr, SocketAddr}, path::PathBuf, rc::Rc,
    sync::{Arc, mpsc}, thread, time::Duration,
};
use tokio::sync::oneshot;

enum Event {
    Running(SocketAddr),
    Finished(Result<(), String>),
}
struct Live {
    target: Arc<DropTarget>,
    stop: Option<oneshot::Sender<()>>,
    events: mpsc::Receiver<Event>,
    thread: thread::JoinHandle<()>,
}
pub struct MobileDrop {
    root: PathBuf,
    live: Option<Live>,
    phase: Phase,
    ips: Vec<Ipv4Addr>,
    selected: i32,
}
impl MobileDrop {
    pub fn new(root: PathBuf) -> Self {
        // Only private upload staging; never remove SAF documents here.
        if root.is_dir() { let _ = std::fs::remove_dir_all(&root); }
        Self { root, live: None, phase: Phase::Stopped, ips: vec![], selected: -1 }
    }
    pub fn active(&self) -> bool { self.live.is_some() }
    fn phase(&mut self, ui: &AndroidWindow, phase: Phase) {
        self.phase = phase;
        ui.set_drop_phase(match phase {
            Phase::Stopped => 0, Phase::Starting => 1,
            Phase::Running => 2, Phase::Stopping => 3,
        });
    }
    pub fn open(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp, source: &KitSource) {
        ui.set_drop_folder(format!("{}/10-Tracks", source.document.name).into());
        ui.set_drop_open(true);
        if !self.active() { self.refresh(ui, app); }
    }
    pub fn refresh(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp) {
        if self.active() { return; }
        let previous = usize::try_from(self.selected).ok().and_then(|i| self.ips.get(i).copied());
        let mut ips = foxydrop::local_ipv4_addresses();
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
        self.selected = previous.and_then(|ip| self.ips.iter().position(|v| *v == ip))
            .map(|i| i as i32).unwrap_or(if self.ips.is_empty() { -1 } else { 0 });
        let rows: Vec<SharedString> = self.ips.iter().map(|ip| ip.to_string().into()).collect();
        ui.set_drop_ips(ModelRc::from(Rc::new(VecModel::from(rows))));
        ui.set_drop_ip_index(self.selected);
    }
    pub fn select(&mut self, index: i32) {
        if !self.active() { self.selected = index; }
    }
    pub fn start(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp, source: KitSource) {
        if self.active() { return; }
        let Some(ip) = usize::try_from(self.selected).ok().and_then(|i| self.ips.get(i).copied()) else {
            ui.set_drop_error("Выберите IP-адрес".into());
            return;
        };
        let target = match DropTarget::new(app, source) {
            Ok(target) => Arc::new(target),
            Err(e) => { ui.set_drop_error(e.into()); return; }
        };
        ui.set_drop_error("".into());
        ui.set_drop_saved(0);
        let (stop, stop_rx) = oneshot::channel();
        let (tx, events) = mpsc::channel();
        let root = self.root.clone();
        let worker_target = target.clone();
        match thread::Builder::new().name("foxy-mobile-drop".into()).spawn(move || {
            let result = run(root, ip, worker_target.clone(), stop_rx, &tx);
            worker_target.close();
            let _ = tx.send(Event::Finished(result));
        }) {
            Ok(thread) => {
                self.live = Some(Live { target, stop: Some(stop), events, thread });
                self.phase(ui, Phase::Starting);
            }
            Err(e) => ui.set_drop_error(e.to_string().into()),
        }
    }
    pub fn stop(&mut self, ui: &AndroidWindow) {
        if let Some(live) = &mut self.live {
            live.target.close();
            if let Some(stop) = live.stop.take() { let _ = stop.send(()); }
            self.phase(ui, Phase::Stopping);
            ui.set_drop_url("".into());
            ui.set_drop_qr(Image::default());
        }
    }
    pub fn poll(&mut self, ui: &AndroidWindow) {
        if self.live.is_none() { return; }
        let (saved, error) = {
            let live = self.live.as_ref().unwrap();
            (live.target.saved().min(i32::MAX as usize) as i32, live.target.error())
        };
        if ui.get_drop_saved() != saved { ui.set_drop_saved(saved); }
        if !error.is_empty() && ui.get_drop_error().as_str() != error { ui.set_drop_error(error.into()); }
        loop {
            let result = self.live.as_ref().unwrap().events.try_recv();
            match result {
                Ok(Event::Running(addr)) if self.phase == Phase::Starting => {
                    let url = foxydrop::url(addr);
                    ui.set_drop_qr(qr(&url));
                    ui.set_drop_url(url.into());
                    self.phase(ui, Phase::Running);
                }
                Ok(Event::Running(_)) => {}
                Ok(Event::Finished(result)) => {
                    self.complete(ui, result.err());
                    break;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.complete(ui, Some("FoxyDrop: сервер завершился неожиданно".into()));
                    break;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
    }
    fn complete(&mut self, ui: &AndroidWindow, error: Option<String>) {
        if let Some(live) = self.live.take() {
            live.target.close();
            let _ = live.thread.join();
            ui.set_drop_saved(live.target.saved().min(i32::MAX as usize) as i32);
            let error = error.unwrap_or_else(|| live.target.error());
            if !error.is_empty() { ui.set_drop_error(error.into()); }
        }
        self.phase(ui, Phase::Stopped);
        ui.set_drop_url("".into());
        ui.set_drop_qr(Image::default());
    }
    pub fn shutdown(&mut self) {
        if let Some(mut live) = self.live.take() {
            live.target.close();
            if let Some(stop) = live.stop.take() { let _ = stop.send(()); }
            let _ = live.thread.join();
        }
    }
}
impl Drop for MobileDrop {
    fn drop(&mut self) { self.shutdown(); }
}

fn run(root: PathBuf, ip: Ipv4Addr, target: Arc<DropTarget>,
       mut stop: oneshot::Receiver<()>, tx: &mpsc::Sender<Event>) -> Result<(), String> {
    if target.closed() { return Ok(()); }
    target.probe()?;
    if target.closed() { return Ok(()); }
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let root = root.canonicalize().map_err(|e| e.to_string())?;
    let stage = tempfile::Builder::new().prefix("drop-").tempdir_in(root).map_err(|e| e.to_string())?;
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2)
        .enable_all().build().map_err(|e| e.to_string())?;
    let publisher = target.clone();
    let service = DropService::with_publisher(stage.path().to_owned(), Locale {
        language: || "ru", translate,
    }, Arc::new(move |path, name| publisher.publish(path, name)));
    let result = runtime.block_on(async {
        let address = service.start(ip, 8070).await?;
        if !target.closed() { let _ = tx.send(Event::Running(address)); }
        let result = loop {
            tokio::select! {
                _ = &mut stop => break Ok(()),
                _ = tokio::time::sleep(Duration::from_millis(250)) => {
                    if !service.is_running() { break Err("FoxyDrop: сервер остановился".into()); }
                }
            }
        };
        target.close();
        if let Some(join) = service.stop() { DropService::finish_stop(join).await; }
        result
    });
    target.close();
    drop(service);
    // Runtime drop joins blocking SAF publications even when the HTTP
    // connection was aborted. Only then may the kit change or staging vanish.
    drop(runtime);
    result
}

fn qr(url: &str) -> Image {
    let Some(matrix) = foxydrop::qr_matrix(url) else { return Image::default(); };
    let scale = 8;
    let size = (matrix.width + 8) * scale;
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(size as u32, size as u32);
    for (i, pixel) in buffer.make_mut_slice().iter_mut().enumerate() {
        let x = i % size / scale;
        let y = i / size / scale;
        let dark = x >= 4 && y >= 4 && x < matrix.width + 4 && y < matrix.width + 4
            && matrix.dark[(y - 4) * matrix.width + x - 4];
        let value = if dark { 0 } else { 255 };
        *pixel = Rgba8Pixel { r: value, g: value, b: value, a: 255 };
    }
    Image::from_rgba8(buffer)
}

// The same Russian browser messages as the desktop controller.
fn translate(key: &'static str) -> &'static str {
    match key {
        "msg_0409" => "FoxyDrop уже запущен",
        "msg_0410" => "Не найдена папка загрузки: {folder}",
        "msg_0411" => "Нет доступа для записи в папку: {error}",
        "msg_0412" => "Невозможно открыть порт: {error}",
        "msg_0413" => "Невозможно запустить FoxyDrop: {error}",
        "msg_0414" => "Слишком много совпадающих имён",
        "msg_0415" => "Сбой загрузки",
        "msg_0416" => "Неподдерживаемый тип",
        "msg_0417" => "Успешно загружено",
        "msg_0418" => "Загрузить файлы",
        "msg_0419" => "Загрузка…",
        _ => key,
    }
}
