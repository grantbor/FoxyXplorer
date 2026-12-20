use super::upload::{self, UploadState};
use axum::{extract::DefaultBodyLimit, routing::{get, post}, Router, response::Html};
use hyper::server::conn::http1;
use hyper_util::{rt::{TokioIo, TokioTimer}, service::TowerToHyperService};
use std::{net::{IpAddr, Ipv4Addr, SocketAddr}, path::PathBuf, sync::{Arc, Mutex, RwLock}, time::Duration};
use tokio::{net::TcpListener, sync::{oneshot, watch, Semaphore}, task::{JoinHandle, JoinSet}};

const STOP_GRACE: Duration = Duration::from_secs(5);

pub(super) async fn stopped(stop: &mut watch::Receiver<bool>) {
    // Dropping the owner is also a shutdown, not a reason to keep waiting.
    drop(stop.wait_for(|value| *value).await);
}

// Own every accepted connection rather than aborting axum::serve's outer
// accept task (which does not own its internally spawned connections).
// Same Axum router and HTTP/1 protocol, with a bounded drain and an explicit
// join of even the clients that never finish sending headers or their body.
async fn serve(listener: TcpListener, router: Router, stop: watch::Sender<bool>,
    mut shutdown: oneshot::Receiver<()>) {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            _ = &mut shutdown => break,
            _ = connections.join_next(), if !connections.is_empty() => {},
            accepted = listener.accept() => match accepted {
                Ok((stream, _)) => {
                    let service = TowerToHyperService::new(router.clone());
                    let mut stopping = stop.subscribe();
                    connections.spawn(async move {
                        let mut builder = http1::Builder::new();
                        builder.timer(TokioTimer::new()).header_read_timeout(Duration::from_secs(30));
                        let connection = builder.serve_connection(TokioIo::new(stream), service);
                        tokio::pin!(connection);
                        tokio::select! {
                            _ = connection.as_mut() => {},
                            _ = stopped(&mut stopping) => {
                                connection.as_mut().graceful_shutdown();
                                let _ = connection.await;
                            }
                        }
                    });
                }
                Err(error) => {
                    eprintln!("FoxyDrop: {error}");
                    tokio::select! {
                        _ = &mut shutdown => break,
                        _ = tokio::time::sleep(Duration::from_millis(100)) => {},
                    }
                }
            }
        }
    }
    drop(listener);
    // Wake stalled multipart reads so normal RAII cleanup completes before
    // the connection is joined. Do not start accepting again during drain.
    stop.send_replace(true);
    if tokio::time::timeout(STOP_GRACE, async {
        while connections.join_next().await.is_some() {}
    }).await.is_err() {
        connections.abort_all();
        while connections.join_next().await.is_some() {}
    }
}

struct LiveServer {
    shutdown: oneshot::Sender<()>,
    join: JoinHandle<()>,
}

/// Потокобезопасное управление сервером. Срок жизни не связан с модальным окном.
/// При уничтожении App сигнал остановки отправляется автоматически.
pub struct DropService {
    live: Mutex<Option<LiveServer>>,
    // Serialise competing start requests; UI owns the Starting/Stopping phases.
    start_gate: tokio::sync::Mutex<()>,
    directory: Arc<RwLock<PathBuf>>,
    locale: super::Locale,
    publisher: Option<super::UploadPublisher>,
}

impl DropService {
    pub fn new(directory: PathBuf, locale: super::Locale) -> Self {
        Self { live: Mutex::new(None), start_gate: tokio::sync::Mutex::new(()),
            directory: Arc::new(RwLock::new(directory)), locale, publisher: None }
    }

    /// For platforms where the public destination is not a filesystem path.
    pub fn with_publisher(directory: PathBuf, locale: super::Locale, publisher: super::UploadPublisher) -> Self {
        let mut service = Self::new(directory, locale);
        service.publisher = Some(publisher);
        service
    }

    pub fn set_directory(&self, directory: PathBuf) {
        if let Ok(mut d) = self.directory.write() { *d = directory; }
    }

    pub fn directory(&self) -> PathBuf {
        self.directory.read().map(|d| d.clone()).unwrap_or_default()
    }

    pub fn is_running(&self) -> bool {
        self.live.lock().map(|l| l.as_ref().is_some_and(|s| !s.join.is_finished())).unwrap_or(false)
    }

    /// The caller must wait for finish_stop before starting again. A UI stop
    /// during a pending start is handled when the start result arrives, just
    /// as in the original Iced phase machine.
    pub async fn start(&self, ip: Ipv4Addr, preferred_port: u16) -> Result<SocketAddr, String> {
        let _start = self.start_gate.lock().await;
        if self.is_running() { return Err(self.locale.text("msg_0409").into()); }
        let folder = self.directory.read().map_err(|e| e.to_string())?.clone();
        if !folder.is_dir() { return Err(self.locale.format("msg_0410", "folder", folder.display())); }
        // Проверяем право записи до открытия сокета.
        let probe = tempfile::Builder::new().prefix(".foxydrop-check-").tempfile_in(&folder)
            .map_err(|e| self.locale.format("msg_0411", "error", e))?;
        // Tie the browser queue to this listener. An old tab may otherwise
        // send remaining files to another kit after a restart on the same port.
        // This is a generation ID, not authentication.
        let run = probe.path().file_name().unwrap().to_string_lossy().into_owned();
        probe.close().map_err(|e| self.locale.format("msg_0411", "error", e))?;

        let requested = SocketAddr::new(IpAddr::V4(ip), preferred_port);
        let listener = match TcpListener::bind(requested).await {
            Ok(listener) => listener,
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                TcpListener::bind(SocketAddr::new(IpAddr::V4(ip), 0)).await
                    .map_err(|e| self.locale.format("msg_0412", "error", e))?
            }
            Err(e) => return Err(self.locale.format("msg_0413", "error", e)),
        };
        let address = listener.local_addr().map_err(|e| e.to_string())?;
        let (stop, stopping) = watch::channel(false);
        let state = Arc::new(UploadState {
            stopping,
            directory: Arc::clone(&self.directory),
            permits: Arc::new(Semaphore::new(2)),
            locale: self.locale,
            publisher: self.publisher.clone(),
        });
        let locale = self.locale;
        let endpoint = format!("/upload/{run}");
        let router = Router::new()
            .route("/", get(move || {
                let page = super::page::render(locale, &run);
                async move { ([("cache-control", "no-store")], Html(page)) }
            }))
            .route(&endpoint, post(upload::handle))
            .route("/upload", post(upload::handle))
            .layer(DefaultBodyLimit::max(upload::MAX_SIZE as usize + 1024 * 1024))
            .with_state(state);
        let (tx, rx) = oneshot::channel::<()>();
        let join = tokio::spawn(serve(listener, router, stop, rx));
        self.live.lock().map_err(|e| e.to_string())?.replace(LiveServer { shutdown: tx, join });
        Ok(address)
    }

    /// Инициирует shutdown сразу; возвращает задачу ожидания, не блокируя интерфейс.
    pub fn stop(&self) -> Option<JoinHandle<()>> {
        let running = self.live.lock().ok()?.take()?;
        let _ = running.shutdown.send(());
        Some(running.join)
    }

    pub async fn finish_stop(join: JoinHandle<()>) {
        // serve owns the drain deadline and joins aborted connections before
        // returning. Do not abort the accept task from outside that boundary.
        let _ = join.await;
    }
}

impl Drop for DropService {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.live.lock() {
            if let Some(running) = guard.take() {
                let _ = running.shutdown.send(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{test_locale, url};
    use tokio::{io::AsyncWriteExt, net::TcpStream, time::{sleep, timeout}};

    const BOUNDARY: &str = "foxy-drop-test-boundary";
    const WAIT: Duration = Duration::from_secs(8);

    fn client() -> reqwest::Client {
        reqwest::Client::builder().no_proxy().timeout(WAIT).build().unwrap()
    }

    fn prefix(name: &str) -> String {
        format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: application/octet-stream\r\n\r\n")
    }

    async fn upload_file(client: &reqwest::Client, addr: SocketAddr, name: &str,
                         bytes: &[u8]) -> (u16, String) {
        upload_to(client, addr, "/upload", name, bytes).await
    }

    async fn upload_to(client: &reqwest::Client, addr: SocketAddr, endpoint: &str,
                       name: &str, bytes: &[u8]) -> (u16, String) {
        let mut body = prefix(name).into_bytes();
        body.extend_from_slice(bytes);
        body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
        let response = client.post(format!("{}{endpoint}", url(addr)))
            .header("Content-Type", format!("multipart/form-data; boundary={BOUNDARY}"))
            .header("Connection", "close")
            .body(body).send().await.unwrap();
        let code = response.status().as_u16();
        (code, response.text().await.unwrap())
    }

    fn file_names(dir: &std::path::Path) -> Vec<String> {
        let mut names: Vec<_> = std::fs::read_dir(dir).unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    #[tokio::test]
    async fn platform_publisher_controls_http_success() {
        let stage = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let folder = destination.path().to_owned();
        let service = DropService::with_publisher(stage.path().to_owned(), test_locale(),
            Arc::new(move |path, name| {
                if name == "fail.gpx" {
                    return Err(std::io::Error::other("simulated storage failure"));
                }
                std::fs::copy(path, folder.join(name)).map(|_| ())
            }));
        let addr = service.start(Ipv4Addr::LOCALHOST, 0).await.unwrap();
        let client = client();
        assert_eq!(upload_file(&client, addr, "track.GPX", b"complete").await.0, 200);
        assert_eq!(std::fs::read(destination.path().join("track.gpx")).unwrap(), b"complete");
        assert_eq!(upload_file(&client, addr, "fail.gpx", b"rejected").await.0, 500);
        assert_eq!(file_names(destination.path()), vec!["track.gpx".to_owned()]);
        stop(&service, addr).await;
        assert!(file_names(stage.path()).is_empty());
    }

    async fn wait_until(mut condition: impl FnMut() -> bool) {
        timeout(WAIT, async {
            while !condition() { sleep(Duration::from_millis(20)).await; }
        }).await.expect("FoxyDrop state did not settle");
    }

    async fn stop(service: &DropService, addr: SocketAddr) {
        DropService::finish_stop(service.stop().expect("server was started")).await;
        assert!(!service.is_running());
        assert!(service.stop().is_none());
        assert!(timeout(WAIT, TcpStream::connect(addr)).await.unwrap().is_err());
    }

    #[tokio::test]
    async fn explicit_start_port_fallback_and_restart() {
        let dir = tempfile::tempdir().unwrap();
        let service = DropService::new(dir.path().to_path_buf(), test_locale());
        assert!(!service.is_running());
        assert!(service.stop().is_none());
        let occupied = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let preferred = occupied.local_addr().unwrap().port();
        let address = service.start(Ipv4Addr::LOCALHOST, preferred).await.unwrap();
        assert_eq!(address.ip(), IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_ne!(address.port(), preferred);
        assert!(service.is_running());
        assert_eq!(service.start(Ipv4Addr::LOCALHOST, 0).await.unwrap_err(),
                   "FoxyDrop is already running");
        let response = client().get(url(address)).header("Connection", "close")
            .send().await.unwrap();
        assert!(response.status().is_success());
        let html = response.text().await.unwrap();
        assert!(html.contains("lang=\"en\""));
        assert!(html.contains("Upload file"));
        assert!(html.contains(".fit,.trk"));
        assert!(html.contains("multiple"));
        let old_endpoint = html.split_once("fetch('").unwrap().1.split_once('\'').unwrap().0;
        assert!(old_endpoint.starts_with("/upload/"));
        assert!(file_names(dir.path()).is_empty());
        stop(&service, address).await;
        let next = service.start(Ipv4Addr::LOCALHOST, 0).await.unwrap();
        assert_eq!(upload_to(&client(), next, old_endpoint, "old.gpx", b"stale").await.0, 404);
        assert!(file_names(dir.path()).is_empty());
        let next_page = client().get(url(next)).send().await.unwrap().text().await.unwrap();
        let endpoint = next_page.split_once("fetch('").unwrap().1.split_once('\'').unwrap().0;
        for name in ["one.gpx", "two.wpt", "three.plt"] {
            assert_eq!(upload_to(&client(), next, endpoint, name, name.as_bytes()).await.0, 200);
            assert_eq!(std::fs::read(dir.path().join(name)).unwrap(), name.as_bytes());
        }
        stop(&service, next).await;
        drop(occupied);
        let address = service.start(Ipv4Addr::LOCALHOST, preferred).await.unwrap();
        assert_eq!(address.port(), preferred);
        stop(&service, address).await;
    }

    #[tokio::test]
    async fn missing_directory_and_duplicate_start_do_not_leave_a_server() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing");
        let service = DropService::new(missing.clone(), test_locale());
        assert!(service.start(Ipv4Addr::LOCALHOST, 0).await.unwrap_err()
            .contains("Upload folder not found"));
        assert!(!missing.exists());
        assert!(!service.is_running());
        assert!(service.stop().is_none());
        service.set_directory(dir.path().to_path_buf());
        let (first, second) = tokio::join!(service.start(Ipv4Addr::LOCALHOST, 0),
                                        service.start(Ipv4Addr::LOCALHOST, 0));
        let address = match (first, second) {
            (Ok(addr), Err(_)) | (Err(_), Ok(addr)) => addr,
            other => panic!("expected one successful start: {other:?}"),
        };
        stop(&service, address).await;
    }

    #[tokio::test]
    async fn real_http_uploads_preserve_bytes_names_and_destination() {
        let first = tempfile::tempdir().unwrap();
        let second = tempfile::tempdir().unwrap();
        let service = DropService::new(first.path().to_path_buf(), test_locale());
        let address = service.start(Ipv4Addr::LOCALHOST, 0).await.unwrap();
        let client = client();
        let data = b"\x00\x01test\xff\r\n";
        for extension in ["GPX", "MS", "PLT", "KML", "WPT", "FIT", "TRK"] {
            let name = format!("test.{extension}");
            let (code, message) = upload_file(&client, address, &name, data).await;
            assert_eq!(code, 200);
            assert!(message.contains("Uploaded successfully"));
            assert_eq!(std::fs::read(first.path().join(name.to_ascii_lowercase())).unwrap().as_slice(), &data[..]);
        }
        let (code, _) = upload_file(&client, address, "test.GPX", b"different").await;
        assert_eq!(code, 200);
        assert_eq!(std::fs::read(first.path().join("test.gpx")).unwrap().as_slice(), &data[..]);
        assert_eq!(std::fs::read(first.path().join("test (1).gpx")).unwrap().as_slice(), b"different");
        let (code, message) = upload_file(&client, address, "test.jpg", b"not allowed").await;
        assert_eq!(code, 415);
        assert!(message.contains("Unsupported file type"));
        assert_eq!(file_names(first.path()).len(), 8);
        service.set_directory(second.path().to_path_buf());
        assert_eq!(service.directory().as_path(), second.path());
        assert_eq!(upload_file(&client, address, "test.gpx", data).await.0, 200);
        assert_eq!(file_names(second.path()), vec!["test.gpx"]);
        assert_eq!(file_names(first.path()).len(), 8);
        service.set_directory(second.path().join("absent"));
        assert_eq!(upload_file(&client, address, "test.plt", data).await.0, 500);
        assert!(!service.directory().exists());
        stop(&service, address).await;
    }

    // Start a real multipart upload but deliberately omit the remaining bytes
    // and closing boundary. The connection owns the in-flight request.
    async fn partial_upload(addr: SocketAddr, name: &str) -> TcpStream {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let start = prefix(name);
        let header = format!("POST /upload HTTP/1.1\r\nHost: {addr}\r\nContent-Type: multipart/form-data; boundary={BOUNDARY}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", start.len() + 16_384);
        stream.write_all(header.as_bytes()).await.unwrap();
        stream.write_all(start.as_bytes()).await.unwrap();
        stream.write_all(&[b'x'; 4096]).await.unwrap();
        stream
    }

    #[tokio::test]
    async fn concurrent_upload_limit_and_disconnect_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let service = DropService::new(dir.path().to_path_buf(), test_locale());
        let address = service.start(Ipv4Addr::LOCALHOST, 0).await.unwrap();
        let a = partial_upload(address, "a.plt").await;
        let b = partial_upload(address, "b.plt").await;
        wait_until(|| {
            let names = file_names(dir.path());
            names.len() == 2 && names.iter().all(|n| n.starts_with(".foxydrop-") && n.ends_with(".part"))
        }).await;
        assert_eq!(upload_file(&client(), address, "third.plt", b"busy").await.0, 429);
        drop(a);
        drop(b);
        wait_until(|| file_names(dir.path()).is_empty()).await;
        assert_eq!(upload_file(&client(), address, "third.plt", b"ready").await.0, 200);
        assert_eq!(file_names(dir.path()), vec!["third.plt"]);
        stop(&service, address).await;
    }

    #[tokio::test]
    async fn stop_cancels_stalled_uploads_and_incomplete_headers_before_restart() {
        use tokio::io::AsyncReadExt;
        let dir = tempfile::tempdir().unwrap();
        let service = DropService::new(dir.path().to_path_buf(), test_locale());
        let address = service.start(Ipv4Addr::LOCALHOST, 0).await.unwrap();
        std::fs::write(dir.path().join("existing.plt"), b"keep me").unwrap();
        let mut a = partial_upload(address, "a.plt").await;
        let mut b = partial_upload(address, "b.plt").await;
        wait_until(|| file_names(dir.path()).iter().filter(|n| n.ends_with(".part")).count() == 2).await;
        let mut headers = TcpStream::connect(address).await.unwrap();
        headers.write_all(b"GET / HTTP/1.1\r\nHost:").await.unwrap();
        timeout(WAIT, stop(&service, address)).await.expect("stop timed out");
        assert_eq!(file_names(dir.path()), vec!["existing.plt"]);
        assert_eq!(std::fs::read(dir.path().join("existing.plt")).unwrap(), b"keep me");
        // Existing connections must close, not just the listening socket.
        for stream in [&mut a, &mut b, &mut headers] {
            let mut response = Vec::new();
            let result = timeout(WAIT, stream.read_to_end(&mut response)).await;
            assert!(result.is_ok(), "a stopped connection stayed open");
        }
        let next = service.start(Ipv4Addr::LOCALHOST, address.port()).await.unwrap();
        assert_eq!(upload_file(&client(), next, "next.wpt", b"new data").await.0, 200);
        assert_eq!(file_names(dir.path()), vec!["existing.plt", "next.wpt"]);
        stop(&service, next).await;
    }

    #[tokio::test]
    async fn dropping_active_service_cleans_staging_and_listener() {
        let dir = tempfile::tempdir().unwrap();
        let service = DropService::new(dir.path().to_path_buf(), test_locale());
        let address = service.start(Ipv4Addr::LOCALHOST, 0).await.unwrap();
        let stream = partial_upload(address, "unfinished.gpx").await;
        wait_until(|| file_names(dir.path()).iter().any(|n| n.ends_with(".part"))).await;
        drop(service);
        wait_until(|| file_names(dir.path()).is_empty()).await;
        assert!(timeout(WAIT, TcpStream::connect(address)).await.unwrap().is_err());
        drop(stream);
    }

    #[tokio::test]
    async fn dropping_idle_service_releases_listener() {
        let dir = tempfile::tempdir().unwrap();
        let service = DropService::new(dir.path().to_path_buf(), test_locale());
        let address = service.start(Ipv4Addr::LOCALHOST, 0).await.unwrap();
        drop(service);
        timeout(WAIT, async {
            loop {
                // Binding, not connecting, avoids adding connections during shutdown.
                if TcpListener::bind(address).await.is_ok() { break; }
                sleep(Duration::from_millis(20)).await;
            }
        }).await.expect("listener still bound after dropping the service");
    }
}
