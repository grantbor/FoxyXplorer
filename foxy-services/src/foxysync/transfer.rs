//! Stage 3: safe, one-way file receipt for OK geographic files.
//!
//! This module writes only into 10-Tracks and NEVER imports map objects.
//! A local file is not overwritten unless a previous FoxySync receipt owns it
//! and its on-disk metadata still matches the receipt ledger.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use ring::{digest, rand};
use ring::rand::SecureRandom;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use super::{Channel, FileStamp, choose_incoming_name, classify, safe_relative};

pub const MAX_GEO_FILE: u64 = 512 * 1024 * 1024;
const LEDGER: &str = ".foxysync-received.json";
const INCOMING: &str = ".foxysync-incoming";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Receipt {
    local: PathBuf,
    source_size: u64,
    source_modified_ns: u128,
    local_size: u64,
    local_modified_ns: u128,
    sha256: String,
    // True only for files actually installed by FoxySync. A pre-existing
    // identical local file is observed, never claimed or overwritten.
    #[serde(default = "default_owned")]
    owned: bool,
}

// Older stage-3 receipt ledgers contain only files physically installed by
// FoxySync, so their missing owned field must be interpreted as true.
fn default_owned() -> bool { true }

#[derive(Default, Serialize, Deserialize)]
struct Ledger {
    records: BTreeMap<PathBuf, Receipt>,
}

pub struct Store {
    tracks: PathBuf,
    ledger: Ledger,
}

fn stamp(path: &Path) -> Option<(u64, u128)> {
    let md = fs::symlink_metadata(path).ok()?;
    if !md.is_file() || md.file_type().is_symlink() { return None; }
    let modified = md.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    Some((md.len(), modified))
}

/// Content comparison is intentionally done only for an incoming file, not
/// during the one-second polling scan. Size is checked before streaming SHA-256.
/// A changing file is never treated as an identical stable copy.
fn same_file_digest(path: &Path, expected_size: u64, expected_hash: &[u8]) -> Result<bool, String> {
    let Some(before) = stamp(path) else { return Ok(false); };
    if before.0 != expected_size { return Ok(false); }
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut hash = digest::Context::new(&digest::SHA256);
    let mut buf = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buf).map_err(|e| e.to_string())?;
        if count == 0 { break; }
        hash.update(&buf[..count]);
    }
    if stamp(path) != Some(before) { return Ok(false); }
    Ok(hash.finish().as_ref() == expected_hash)
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes { out.push(DIGITS[(b >> 4) as usize] as char); out.push(DIGITS[(b & 15) as usize] as char); }
    out
}

fn random_hex() -> Result<String, String> {
    let rng = rand::SystemRandom::new();
    let mut b = [0u8; 16];
    rng.fill(&mut b).map_err(|_| "Не удалось получить случайное имя временного файла".to_owned())?;
    Ok(hex(&b))
}

fn safe_parents(root: &Path, relative: &Path) -> Result<(), String> {
    if !safe_relative(relative) { return Err("Опасный относительный путь".into()); }
    if fs::symlink_metadata(root).map_err(|e| e.to_string())?.file_type().is_symlink() {
        return Err("Каталог 10-Tracks — символическая ссылка".into());
    }
    let mut at = root.to_path_buf();
    for component in relative.parent().into_iter().flat_map(|p| p.components()) {
        at.push(component.as_os_str());
        match fs::symlink_metadata(&at) {
            Ok(m) if !m.is_dir() || m.file_type().is_symlink() => {
                return Err(format!("Запрещённая папка: {}", at.display()));
            }
            Ok(_) => {},
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&at).map_err(|e| format!("{}: {e}", at.display()))?;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

impl Store {
    pub fn load(tracks: PathBuf) -> Result<Self, String> {
        let ledger = match fs::read(tracks.join(LEDGER)) {
            Ok(bytes) => serde_json::from_slice::<Ledger>(&bytes)
                .map_err(|e| format!("Повреждён журнал приёмов FoxySync: {e}"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ledger::default(),
            Err(e) => return Err(e.to_string()),
        };
        Ok(Self { tracks, ledger })
    }

    /// Map owned local file paths to the sender's original relative path.
    /// Never claim a pre-existing identical coordinator file as sync-owned.
    pub fn owned_local_sources(&self) -> HashMap<PathBuf, PathBuf> {
        self.ledger.records.iter()
            .filter(|(source, receipt)| {
                receipt.owned && safe_relative(source)
                    && safe_relative(&receipt.local)
                    && classify(&receipt.local) == Some(Channel::Tracks)
                    && self.record_still_valid(source)
            })
            .map(|(source, receipt)| (receipt.local.clone(), source.clone()))
            .collect()
    }

    fn record_still_valid(&self, source: &Path) -> bool {
        let Some(record) = self.ledger.records.get(source) else { return false; };
        if !safe_relative(&record.local) || classify(&record.local) != Some(Channel::Tracks) { return false; }
        super::existing_safe_parents(&self.tracks, &record.local)
            && stamp(&self.tracks.join(&record.local)) == Some((record.local_size, record.local_modified_ns))
    }

    fn owned_and_unchanged(&self, source: &Path) -> bool {
        self.ledger.records.get(source).is_some_and(|r| r.owned)
            && self.record_still_valid(source)
    }

    pub fn already_current(&self, offer: &FileStamp) -> bool {
        self.ledger.records.get(&offer.path).is_some_and(|r| {
            r.source_size == offer.size && r.source_modified_ns == offer.modified_ns
                && self.record_still_valid(&offer.path)
        })
    }

    pub(super) fn current_local(&self, offer: &FileStamp) -> Option<&Path> {
        if !self.already_current(offer) { return None; }
        self.ledger.records.get(&offer.path).map(|r| r.local.as_path())
    }

    fn destination(&self, source: &Path) -> Result<PathBuf, String> {
        // Preserve the established alias when a sync-owned file was removed.
        if let Some(record) = self.ledger.records.get(source) {
            if record.owned && safe_relative(&record.local)
                && classify(&record.local) == Some(Channel::Tracks)
                && !self.tracks.join(&record.local).exists() {
                return Ok(record.local.clone());
            }
        }
        // If a locally edited copy has lost the original metadata, never overwrite it.
        let aliases: HashMap<PathBuf, PathBuf> = self.ledger.records.iter()
            .filter(|(path, _)| self.owned_and_unchanged(path))
            .map(|(path, record)| (path.clone(), record.local.clone())).collect();
        let mut aliases = aliases;
        choose_incoming_name(source, &mut aliases, &self.tracks)
    }

    /// On first contact, an identical file already present at the coordinator
    /// is NOT duplicated, even if the receipt ledger has never seen it. Search
    /// the original filename and existing _fromOK aliases; never take ownership
    /// of an arbitrary pre-existing file, even when its hash matches.
    async fn identical_local(&self, offer: &FileStamp, checksum: &[u8]) -> Result<Option<(PathBuf, bool)>, String> {
        let mut candidates = Vec::new();
        if let Some(record) = self.ledger.records.get(&offer.path) {
            // Once FoxySync owns an unmodified destination, keep that mapping
            // even if another local file happens to be identical to an update.
            // Never unexpectedly switch the managed destination back to it.
            if record.owned && self.owned_and_unchanged(&offer.path) {
                let local = self.tracks.join(&record.local);
                let hash = checksum.to_vec();
                let size = offer.size;
                let identical = tokio::task::spawn_blocking(move || same_file_digest(&local, size, &hash))
                    .await.map_err(|e| format!("Ошибка сравнения файла: {e}"))??;
                return Ok(identical.then(|| (record.local.clone(), true)));
            }
            candidates.push(record.local.clone());
        }
        candidates.push(offer.path.clone());
        let parent = offer.path.parent().unwrap_or(Path::new(""));
        let stem = offer.path.file_stem().unwrap_or_default().to_string_lossy();
        let ext = offer.path.extension().unwrap_or_default().to_string_lossy();
        // Scan only existing contiguous aliases. In the normal case this is
        // one existence check. A missing receipt ledger won't cause copies.
        for number in 1..=256 {
            let suffix = if number == 1 { "_fromOK".to_string() }
                else { format!("_fromOK_{number}") };
            let name = format!("{stem}{suffix}.{ext}");
            let candidate = parent.join(name);
            if !self.tracks.join(&candidate).exists() { break; }
            candidates.push(candidate);
        }
        candidates.dedup();
        for candidate in candidates {
            if !safe_relative(&candidate) || classify(&candidate) != Some(Channel::Tracks) { continue; }
            if !super::existing_safe_parents(&self.tracks, &candidate) { continue; }
            let absolute = self.tracks.join(&candidate);
            let hash = checksum.to_vec();
            let size = offer.size;
            let identical = tokio::task::spawn_blocking(move || same_file_digest(&absolute, size, &hash))
                .await.map_err(|e| format!("Ошибка сравнения файла: {e}"))??;
            if identical {
                // Pre-existing files without an owned receipt must remain
                // locally owned even if their bytes match the OK's file.
                return Ok(Some((candidate, false)));
            }
        }
        Ok(None)
    }

    pub async fn start(&self, offer: &FileStamp) -> Result<Incoming, String> {
        if offer.channel != Channel::Tracks || classify(&offer.path) != Some(Channel::Tracks)
            || offer.size > MAX_GEO_FILE {
            return Err("Отклонён недопустимый геофайл".into());
        }
        if !super::existing_safe_parents(&self.tracks, &offer.path) {
            return Err("Недопустимый каталог 10-Tracks".into());
        }
        // The final destination is selected again AFTER verifying the checksum.
        // At that point an identical pre-existing file may make a copy unnecessary.
        let incoming_dir = self.tracks.join(INCOMING);
        match fs::symlink_metadata(&incoming_dir) {
            Ok(m) if !m.is_dir() || m.file_type().is_symlink() => {
                return Err("Временный каталог FoxySync подменён".into());
            }
            Ok(_) => {},
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&incoming_dir).map_err(|e| e.to_string())?;
            }
            Err(e) => return Err(e.to_string()),
        }
        let path = incoming_dir.join(format!("{}.part", random_hex()?));
        let file = tokio::fs::OpenOptions::new().write(true).create_new(true).open(&path)
            .await.map_err(|e| e.to_string())?;
        Ok(Incoming {
            offer: offer.clone(), temp: path, file: Some(file),
            count: 0, hash: digest::Context::new(&digest::SHA256),
        })
    }

    fn record(&mut self, source: &FileStamp, destination: PathBuf, digest: &[u8], owned: bool) -> Result<(), String> {
        let local = self.tracks.join(&destination);
        let (size, modified) = stamp(&local).ok_or("Приёмный файл исчез после записи")?;
        let receipt = Receipt {
            local: destination, source_size: source.size, source_modified_ns: source.modified_ns,
            local_size: size, local_modified_ns: modified, sha256: hex(digest), owned,
        };
        let previous = self.ledger.records.insert(source.path.clone(), receipt);
        let result = (|| {
            let data = serde_json::to_vec_pretty(&self.ledger).map_err(|e| e.to_string())?;
            let temp = self.tracks.join(format!(".foxysync-ledger-{}.tmp", random_hex()?));
            let mut options = OpenOptions::new();
            options.write(true).create_new(true);
            #[cfg(unix)] {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut writer = options.open(&temp).map_err(|e| e.to_string())?;
            let result = (|| {
                writer.write_all(&data).map_err(|e| e.to_string())?;
                writer.sync_all().map_err(|e| e.to_string())?;
                drop(writer);
                fs::rename(&temp, self.tracks.join(LEDGER)).map_err(|e| e.to_string())
            })();
            if result.is_err() { let _ = fs::remove_file(temp); }
            result
        })();
        if result.is_err() {
            if let Some(previous) = previous {
                self.ledger.records.insert(source.path.clone(), previous);
            } else {
                self.ledger.records.remove(&source.path);
            }
        }
        result
    }
}

/// Only Installed creates a new file or replaces a previously sync-owned file.
/// IdenticalExisting never touches a local file and needs no UI notification.
#[derive(Debug, PartialEq, Eq)]
pub enum FinishResult {
    Installed(PathBuf),
    IdenticalExisting(PathBuf),
}

pub struct Incoming {
    offer: FileStamp,
    temp: PathBuf,
    file: Option<tokio::fs::File>,
    count: u64,
    hash: digest::Context,
}

impl Incoming {
    pub async fn chunk(&mut self, bytes: &[u8]) -> Result<(), String> {
        if bytes.is_empty() || bytes.len() > 8192 || self.count.saturating_add(bytes.len() as u64) > self.offer.size {
            return Err("Неправильный размер блока передачи FoxySync".into());
        }
        self.file.as_mut().ok_or("Файл приёма уже закрыт")?
            .write_all(bytes).await.map_err(|e| e.to_string())?;
        self.hash.update(bytes);
        self.count += bytes.len() as u64;
        Ok(())
    }

    pub async fn finish(self, store: &mut Store, remote_hash: &[u8]) -> Result<FinishResult, String> {
        self.finish_with(store, remote_hash, None).await
    }

    pub(super) async fn finish_with(mut self, store: &mut Store, remote_hash: &[u8],
        storage: Option<&dyn super::Storage>) -> Result<FinishResult, String> {
        if self.count != self.offer.size || remote_hash.len() != 32 {
            return Err("Неполная передача геофайла".into());
        }
        let hash = std::mem::replace(&mut self.hash, digest::Context::new(&digest::SHA256)).finish();
        if hash.as_ref() != remote_hash { return Err("SHA-256 файла не совпал".into()); }
        if let Some(mut file) = self.file.take() {
            file.flush().await.map_err(|e| e.to_string())?;
            file.sync_all().await.map_err(|e| e.to_string())?;
        }
        if !super::existing_safe_parents(&store.tracks, &self.offer.path) {
            return Err("Недопустимый каталог 10-Tracks".into());
        }
        // Prefer reusing an existing identical file, including after a ledger
        // reset or reconnect. Do not silently adopt it as a sync-owned file.
        if let Some((existing, owned)) = store.identical_local(&self.offer, remote_hash).await? {
            if let Some(storage) = storage {
                if !storage.matches_public(&existing)? {
                    return Err("Исходный файл изменился после проверки FoxySync".into());
                }
            }
            store.record(&self.offer, existing.clone(), remote_hash, owned)?;
            // Drop removes the temporary .part; the pre-existing file is intact.
            return Ok(FinishResult::IdenticalExisting(existing));
        }
        // If a former identical LOCAL file has now diverged from OK, create
        // _fromOK rather than overwriting the coordinator's original.
        let destination = store.destination(&self.offer.path)?;
        safe_parents(&store.tracks, &destination)?;
        let target = store.tracks.join(&destination);
        if target.symlink_metadata().map(|m| m.file_type().is_symlink()).unwrap_or(false) {
            return Err("Нельзя переписать символическую ссылку".into());
        }
        let replace_owned = store.owned_and_unchanged(&self.offer.path)
            && store.ledger.records.get(&self.offer.path).is_some_and(|r| r.local == destination);
        if let Some(storage) = storage {
            storage.publish(&self.temp, &destination, replace_owned)?;
        }
        super::install_received(&self.temp, &target, replace_owned)
            .map_err(|e| format!("Установка принятого файла: {e}"))?;
        self.temp = PathBuf::new();
        store.record(&self.offer, destination.clone(), remote_hash, true)?;
        Ok(FinishResult::Installed(destination))
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        drop(self.file.take());
        if !self.temp.as_os_str().is_empty() { let _ = fs::remove_file(&self.temp); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn existing_local_file_gets_alias_and_receipts_are_idempotent() {
        let root = std::env::temp_dir().join(format!("foxysync-transfer-{}", random_hex().unwrap()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("route.plt"), b"locally owned").unwrap();
        let store = Store::load(root.clone()).unwrap();
        assert_eq!(store.destination(Path::new("route.plt")).unwrap(), PathBuf::from("route_fromOK.plt"));
        fs::remove_dir_all(&root).unwrap();
    }
    #[tokio::test]
    async fn verified_upload_keeps_local_file_and_updates_same_from_ok_copy() {
        let root = std::env::temp_dir().join(format!("foxysync-stage3-{}", random_hex().unwrap()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("route.plt"), b"COORDINATOR ORIGINAL").unwrap();
        let mut store = Store::load(root.clone()).unwrap();
        let path = PathBuf::from("route.plt");
        for (index, content) in [b"GPX source 1".as_slice(), b"GPX source 2".as_slice()].into_iter().enumerate() {
            let offer = FileStamp { path: path.clone(), channel: Channel::Tracks,
                size: content.len() as u64, modified_ns: (index + 1) as u128 };
            assert!(!store.already_current(&offer));
            let mut receiver = store.start(&offer).await.unwrap();
            receiver.chunk(content).await.unwrap();
            let checksum = digest::digest(&digest::SHA256, content);
            let chosen = receiver.finish(&mut store, checksum.as_ref()).await.unwrap();
            assert_eq!(chosen, FinishResult::Installed(PathBuf::from("route_fromOK.plt")));
            assert!(store.already_current(&offer));
            assert_eq!(fs::read(root.join("route_fromOK.plt")).unwrap(), content);
        }
        assert_eq!(fs::read(root.join("route.plt")).unwrap(), b"COORDINATOR ORIGINAL");
        let restored = Store::load(root.clone()).unwrap();
        assert_eq!(restored.ledger.records.len(), 1);
        fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn corrupted_upload_never_replaces_existing_file() {
        let root = std::env::temp_dir().join(format!("foxysync-corrupt-{}", random_hex().unwrap()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("route.plt"), b"LOCAL").unwrap();
        let mut store = Store::load(root.clone()).unwrap();
        let offer = FileStamp { path: PathBuf::from("route.plt"), channel: Channel::Tracks,
            size: 3, modified_ns: 1 };
        let mut receiver = store.start(&offer).await.unwrap();
        receiver.chunk(b"abc").await.unwrap();
        assert!(receiver.finish(&mut store, &[0u8; 32]).await.is_err());
        assert_eq!(fs::read(root.join("route.plt")).unwrap(), b"LOCAL");
        assert!(!root.join("route_fromOK.plt").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn identical_local_file_does_not_duplicate_and_is_not_owned() {
        let root = std::env::temp_dir().join(format!("foxysync-identical-{}", random_hex().unwrap()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("route.plt"), b"same bytes").unwrap();
        let mut store = Store::load(root.clone()).unwrap();
        let offer = FileStamp { path: PathBuf::from("route.plt"), channel: Channel::Tracks,
            size: 10, modified_ns: 777 };
        let mut receiver = store.start(&offer).await.unwrap();
        receiver.chunk(b"same bytes").await.unwrap();
        let checksum = digest::digest(&digest::SHA256, b"same bytes");
        assert_eq!(receiver.finish(&mut store, checksum.as_ref()).await.unwrap(),
            FinishResult::IdenticalExisting(PathBuf::from("route.plt")));
        assert!(!root.join("route_fromOK.plt").exists());
        assert_eq!(fs::read(root.join("route.plt")).unwrap(), b"same bytes");
        assert!(!store.ledger.records[Path::new("route.plt")].owned);
        assert!(store.already_current(&offer));
        // Restart preserves the receipt, so the file is not sent again.
        let mut store = Store::load(root.clone()).unwrap();
        assert!(store.already_current(&offer));
        // Later different contents from OK create an alias, never overwrite
        // the coordinator's identical-at-start but locally owned original.
        let changed = b"new remote version";
        let offer2 = FileStamp { size: changed.len() as u64, modified_ns: 778, ..offer };
        let mut receiver = store.start(&offer2).await.unwrap();
        receiver.chunk(changed).await.unwrap();
        let checksum = digest::digest(&digest::SHA256, changed);
        assert_eq!(receiver.finish(&mut store, checksum.as_ref()).await.unwrap(),
            FinishResult::Installed(PathBuf::from("route_fromOK.plt")));
        assert_eq!(fs::read(root.join("route.plt")).unwrap(), b"same bytes");
        assert_eq!(fs::read(root.join("route_fromOK.plt")).unwrap(), changed);
        assert!(store.ledger.records[Path::new("route.plt")].owned);
        fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn identical_preexisting_from_ok_alias_is_reused_after_ledger_loss() {
        let root = std::env::temp_dir().join(format!("foxysync-alias-{}", random_hex().unwrap()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("route.plt"), b"different local").unwrap();
        fs::write(root.join("route_fromOK.plt"), b"same remote").unwrap();
        let mut store = Store::load(root.clone()).unwrap();
        let bytes = b"same remote";
        let offer = FileStamp { path: PathBuf::from("route.plt"), channel: Channel::Tracks,
            size: bytes.len() as u64, modified_ns: 100 };
        let mut receiver = store.start(&offer).await.unwrap();
        receiver.chunk(bytes).await.unwrap();
        let hash = digest::digest(&digest::SHA256, bytes);
        assert_eq!(receiver.finish(&mut store, hash.as_ref()).await.unwrap(),
            FinishResult::IdenticalExisting(PathBuf::from("route_fromOK.plt")));
        assert!(!root.join("route_fromOK_2.plt").exists());
        assert!(store.already_current(&offer));
        assert!(!store.ledger.records[Path::new("route.plt")].owned);
        fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn same_size_different_bytes_are_not_mistaken_for_identical() {
        let root = std::env::temp_dir().join(format!("foxysync-hash-{}", random_hex().unwrap()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("route.plt"), b"abcd").unwrap();
        let mut store = Store::load(root.clone()).unwrap();
        let offer = FileStamp { path: PathBuf::from("route.plt"), channel: Channel::Tracks,
            size: 4, modified_ns: 101 };
        let mut receiver = store.start(&offer).await.unwrap();
        receiver.chunk(b"wxyz").await.unwrap();
        let hash = digest::digest(&digest::SHA256, b"wxyz");
        assert_eq!(receiver.finish(&mut store, hash.as_ref()).await.unwrap(),
            FinishResult::Installed(PathBuf::from("route_fromOK.plt")));
        assert_eq!(fs::read(root.join("route.plt")).unwrap(), b"abcd");
        assert_eq!(fs::read(root.join("route_fromOK.plt")).unwrap(), b"wxyz");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn older_receipts_default_to_sync_owned() {
        let record: Receipt = serde_json::from_str(
            r#"{"local":"route_fromOK.plt","source_size":1,"source_modified_ns":2,"local_size":1,"local_modified_ns":3,"sha256":"00"}"#
        ).unwrap();
        assert!(record.owned);
    }

    #[tokio::test]
    async fn failed_receipt_write_is_not_reported_as_current() {
        let root = tempfile::tempdir().unwrap();
        let mut store = Store::load(root.path().to_path_buf()).unwrap();
        // Force the ledger rename to fail after the verified file is installed.
        fs::create_dir(root.path().join(LEDGER)).unwrap();
        let offer = FileStamp { path: PathBuf::from("route.plt"), channel: Channel::Tracks,
            size: 3, modified_ns: 1 };
        let mut incoming = store.start(&offer).await.unwrap();
        incoming.chunk(b"abc").await.unwrap();
        let hash = digest::digest(&digest::SHA256, b"abc");
        assert!(incoming.finish(&mut store, hash.as_ref()).await.is_err());
        assert!(!store.already_current(&offer));
        assert!(store.ledger.records.is_empty());
        assert_eq!(fs::read(root.path().join("route.plt")).unwrap(), b"abc");
        assert_eq!(fs::read_dir(root.path().join(INCOMING)).unwrap().count(), 0);
    }

    #[test]
    fn prevents_remote_traversal_and_executables() {
        assert_ne!(classify(Path::new("../danger.plt")), Some(Channel::Tracks));
        assert_ne!(classify(Path::new("2OK/a.jpg")), Some(Channel::Tracks));
        assert_ne!(classify(Path::new("payload.exe")), Some(Channel::Tracks));
    }

    #[tokio::test]
    async fn dropping_partial_receipt_preserves_local_file_and_leaves_no_receipt() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("2OK")).unwrap();
        fs::write(root.path().join("route.plt"), b"local").unwrap();
        let store = Store::load(root.path().to_path_buf()).unwrap();
        let offer = FileStamp { channel: Channel::Tracks, path: PathBuf::from("route.plt"), size: 12, modified_ns: 7 };
        let mut incoming = store.start(&offer).await.unwrap();
        incoming.chunk(b"remote").await.unwrap();
        // Settle any pending file I/O before simulating a dropped connection.
        incoming.file.as_mut().unwrap().flush().await.unwrap();
        assert!(incoming.temp.exists());
        drop(incoming);
        assert_eq!(fs::read(root.path().join("route.plt")).unwrap(), b"local");
        assert_eq!(fs::read_dir(root.path().join(INCOMING)).unwrap().count(), 0);
        assert!(!root.path().join(LEDGER).exists());
        assert!(!store.already_current(&offer));
    }
}
