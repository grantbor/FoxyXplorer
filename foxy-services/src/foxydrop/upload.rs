use axum::{extract::{Multipart, State}, http::StatusCode, Json};
use serde::Serialize;
use std::{path::{Path, PathBuf}, sync::{Arc, RwLock}, time::Duration};
use tokio::{fs, io::AsyncWriteExt, sync::Semaphore, time::timeout};

pub const MAX_SIZE: u64 = 100 * 1024 * 1024;
const UPLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

pub struct UploadState {
    pub directory: Arc<RwLock<PathBuf>>,
    pub permits: Arc<Semaphore>,
    pub locale: super::Locale,
    pub publisher: Option<super::UploadPublisher>,
    pub stopping: tokio::sync::watch::Receiver<bool>,
}

#[derive(Serialize)]
pub struct UploadReply { message: &'static str }

type Reply = (StatusCode, Json<UploadReply>);
fn reply(code: StatusCode, message: &'static str) -> Reply {
    (code, Json(UploadReply { message }))
}

// Create the temporary file and its cleanup guard together, before awaiting
// any operation. The open handle is dropped before its TempPath on cancellation.
fn create_upload_temp(dir: &Path) -> std::io::Result<(std::fs::File, tempfile::TempPath)> {
    Ok(tempfile::Builder::new().prefix(".foxydrop-").suffix(".part")
        .tempfile_in(dir)?.into_parts())
}

fn safe_name(raw: &str) -> Option<(String, String)> {
    // Браузеры могут прислать как Unix-, так и Windows-путь.
    let name = raw.rsplit(|ch| ch == '/' || ch == '\\').next()?.trim();
    let (stem, ext) = name.rsplit_once('.')?;
    let ext = ext.to_ascii_lowercase();
    if !matches!(ext.as_str(), "gpx" | "ms" | "plt" | "kml" | "wpt" | "fit" | "trk") { return None; }

    let mut clean = String::new();
    for ch in stem.trim().trim_matches('.').chars() {
        let ch = if ch.is_control() || "<>:\"/\\|?*".contains(ch) { '_' } else { ch };
        if clean.len() + ch.len_utf8() > 160 { break; }
        clean.push(ch);
    }
    clean = clean.trim_end_matches(|ch| ch == ' ' || ch == '.').to_string();
    if clean.trim().is_empty() { clean = "upload".to_string(); }
    // Windows: зарезервированные имена устройств (CON, PRN, NUL, COM1, ...).
    let upper = clean.to_ascii_uppercase();
    if matches!(upper.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (upper.len() == 4 && (upper.starts_with("COM") || upper.starts_with("LPT"))
            && upper.as_bytes()[3].is_ascii_digit() && upper.as_bytes()[3] != b'0') {
        clean.insert(0, '_');
    }
    Some((clean, ext))
}

async fn persist_file(tmp: &Path, dir: &Path, stem: &str, ext: &str, locale: super::Locale) -> std::io::Result<()> {
    for i in 0..10_000u32 {
        let name = if i == 0 { format!("{stem}.{ext}") } else { format!("{stem} ({i}).{ext}") };
        let target = dir.join(name);
        // hard_link — атомарная операция "создать, только если ещё нет".
        // Работает на ext4, NTFS, APFS; не перезаписывает существующие файлы.
        match fs::hard_link(tmp, &target).await {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, locale.text("msg_0414")))
}

pub async fn handle(State(state): State<Arc<UploadState>>, mut multipart: Multipart) -> Reply {
    let _permit = match Arc::clone(&state.permits).try_acquire_owned() {
        Ok(p) => p,
        Err(_) => return reply(StatusCode::TOO_MANY_REQUESTS, state.locale.text("msg_0415")),
    };
    let mut stopping = state.stopping.clone();
    let first = tokio::select! {
        biased;
        _ = super::server::stopped(&mut stopping) => return reply(StatusCode::SERVICE_UNAVAILABLE, state.locale.text("msg_0415")),
        result = timeout(UPLOAD_IDLE_TIMEOUT, multipart.next_field()) => result,
    };
    let mut field = match first {
        Ok(Ok(Some(f))) => f,
        Ok(_) => return reply(StatusCode::BAD_REQUEST, state.locale.text("msg_0415")),
        Err(_) => return reply(StatusCode::REQUEST_TIMEOUT, state.locale.text("msg_0415")),
    };
    let (stem, ext) = match field.file_name().and_then(safe_name) {
        Some(parts) => parts,
        None => return reply(StatusCode::UNSUPPORTED_MEDIA_TYPE, state.locale.text("msg_0416")),
    };
    let dir = match state.directory.read() {
        Ok(g) => g.clone(),
        Err(_) => return reply(StatusCode::INTERNAL_SERVER_ERROR, state.locale.text("msg_0415")),
    };
    if !dir.is_dir() { return reply(StatusCode::INTERNAL_SERVER_ERROR, state.locale.text("msg_0415")); }

    let (file, tempfile) = match create_upload_temp(&dir) {
        Ok(parts) => parts,
        Err(_) => return reply(StatusCode::INTERNAL_SERVER_ERROR, state.locale.text("msg_0415")),
    };
    let mut out = tokio::fs::File::from_std(file);
    let mut received: u64 = 0;
    loop {
        let chunk = tokio::select! {
            biased;
            _ = super::server::stopped(&mut stopping) => return reply(StatusCode::SERVICE_UNAVAILABLE, state.locale.text("msg_0415")),
            result = timeout(UPLOAD_IDLE_TIMEOUT, field.chunk()) => result,
        };
        match chunk {
            Ok(Ok(Some(data))) => {
                received = received.saturating_add(data.len() as u64);
                if received > MAX_SIZE {
                    return reply(StatusCode::PAYLOAD_TOO_LARGE, state.locale.text("msg_0415"));
                }
                if out.write_all(&data).await.is_err() {
                    return reply(StatusCode::INTERNAL_SERVER_ERROR, state.locale.text("msg_0415"));
                }
            }
            Ok(Ok(None)) => break,
            Ok(Err(_)) => return reply(StatusCode::BAD_REQUEST, state.locale.text("msg_0415")),
            Err(_) => return reply(StatusCode::REQUEST_TIMEOUT, state.locale.text("msg_0415")),
        }
    }
    if out.flush().await.is_err() || out.sync_all().await.is_err() { return reply(StatusCode::INTERNAL_SERVER_ERROR, state.locale.text("msg_0415")); }
    drop(out);
    // A fully written file may finish publishing if Stop races with the final
    // link operation, but an interrupted upload must never publish a partial.
    if *stopping.borrow() { return reply(StatusCode::SERVICE_UNAVAILABLE, state.locale.text("msg_0415")); }
    let result = if let Some(publish) = state.publisher.clone() {
        let name = format!("{stem}.{ext}");
        // Own the staging guard in the worker even if the HTTP connection
        // is cancelled. Never confirm the upload before public storage commits.
        tokio::task::spawn_blocking(move || publish(&tempfile, &name))
            .await.map_err(std::io::Error::other).and_then(|result| result)
    } else {
        persist_file(&tempfile, &dir, &stem, &ext, state.locale).await
    };
    if result.is_err() {
        return reply(StatusCode::INTERNAL_SERVER_ERROR, state.locale.text("msg_0415"));
    }
    reply(StatusCode::OK, state.locale.text("msg_0417"))
}

#[cfg(test)]
mod tests {
    use super::{safe_name, persist_file};
    #[test]
    fn upload_limit_is_100_mib() {
        assert_eq!(super::MAX_SIZE, 100 * 1024 * 1024);
    }

    #[test]
    fn extensions_and_path_traversal() {
        assert_eq!(safe_name("../photo.jpg"), None);
        assert_eq!(safe_name("C:\\temp\\track.GPX"), Some(("track".into(), "gpx".into())));
        assert_eq!(safe_name("../../very?bad.wpt"), Some(("very_bad".into(), "wpt".into())));
        assert_eq!(safe_name("track.TRK"), Some(("track".into(), "trk".into())));
        assert_eq!(safe_name("course.fit"), Some(("course".into(), "fit".into())));
        assert_eq!(safe_name("C:\\gps\\activity.FIT"), Some(("activity".into(), "fit".into())));
    }
    #[test]
    fn windows_reserved_names() {
        assert_eq!(safe_name("CON.gpx"), Some(("_CON".into(), "gpx".into())));
        assert_eq!(safe_name("con .plt"), Some(("_con".into(), "plt".into())));
    }

    #[test]
    fn interrupted_upload_cleans_staging_file() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let (file, path) = super::create_upload_temp(dir.path()).unwrap();
        let mut out = file;
        out.write_all(b"partial").unwrap();
        let name = path.to_path_buf();
        assert!(name.exists());
        drop(out);
        drop(path);
        assert!(!name.exists());
    }

    #[tokio::test]
    async fn file_names_do_not_overwrite() {
        let temporary = tempfile::tempdir().unwrap();
        let dir = temporary.path();
        let source = dir.join(".part");
        tokio::fs::write(&source, b"new data").await.unwrap();
        tokio::fs::write(dir.join("track.gpx"), b"existing").await.unwrap();
        persist_file(&source, dir, "track", "gpx", super::super::test_locale()).await.unwrap();
        assert_eq!(tokio::fs::read(dir.join("track.gpx")).await.unwrap(), b"existing");
        assert_eq!(tokio::fs::read(dir.join("track (1).gpx")).await.unwrap(), b"new data");
    }
}
