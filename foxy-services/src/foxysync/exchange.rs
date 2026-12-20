//! Bidirectional 2OK inbox.  No map import, no deletion propagation.
//! Each side keeps a receipt ledger so incoming files never bounce back.
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use ring::{digest, rand};
use ring::rand::SecureRandom;
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use super::{classify, safe_relative, Channel, FileStamp, Role, MAX_EXCHANGE_FILE, MAX_EXCHANGE_TOTAL};

const LEDGER: &str = ".foxysync-2ok-received.json";
const INCOMING: &str = ".foxysync-incoming";

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Receipt {
    local: PathBuf,
    source_size: u64,
    source_modified_ns: u128,
    local_size: u64,
    local_modified_ns: u128,
    owned: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Ledger { records: BTreeMap<PathBuf, Receipt> }

pub struct Store { tracks: PathBuf, role: Role, ledger: Ledger }

fn file_stamp(path: &Path) -> Option<(u64, u128)> {
    let md = fs::symlink_metadata(path).ok()?;
    if !md.is_file() || md.file_type().is_symlink() { return None; }
    let mtime = md.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_nanos();
    Some((md.len(), mtime))
}

fn hex_rand() -> Result<String, String> {
    let mut bytes = [0u8; 16];
    rand::SystemRandom::new().fill(&mut bytes)
        .map_err(|_| "Не удалось получить случайное имя FoxySync".to_owned())?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn safe_parents(root: &Path, relative: &Path) -> Result<(), String> {
    if !safe_relative(relative) { return Err("Опасный путь обмена FoxySync".into()); }
    let root_md = fs::symlink_metadata(root).map_err(|e| e.to_string())?;
    if !root_md.is_dir() || root_md.file_type().is_symlink() {
        return Err("10-Tracks — недопустимый каталог".into());
    }
    let mut at = root.to_path_buf();
    for comp in relative.parent().into_iter().flat_map(|p| p.components()) {
        at.push(comp.as_os_str());
        match fs::symlink_metadata(&at) {
            Ok(m) if !m.is_dir() || m.file_type().is_symlink() => {
                return Err(format!("Недопустимый промежуточный каталог: {}", at.display()));
            }
            Ok(_) => {},
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(&at).map_err(|e| e.to_string())?;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(())
}

fn digest_equal(path: &Path, size: u64, hash: &[u8]) -> Result<bool, String> {
    let Some(before) = file_stamp(path) else { return Ok(false); };
    if before.0 != size { return Ok(false); }
    let mut file = fs::File::open(path).map_err(|e| e.to_string())?;
    let mut ctx = digest::Context::new(&digest::SHA256);
    let mut buf = [0u8; 64 * 1024];
    loop {
        let count = file.read(&mut buf).map_err(|e| e.to_string())?;
        if count == 0 { break; }
        ctx.update(&buf[..count]);
    }
    Ok(file_stamp(path) == Some(before) && ctx.finish().as_ref() == hash)
}

/// Count actual files in 2OK (including unsupported formats), avoiding symlinks.
/// Called only on an incoming offer or finish, never by the 1 Hz scanner.
fn total_bytes(exchange: &Path) -> Result<u64, String> {
    let root = fs::symlink_metadata(exchange).map_err(|e| e.to_string())?;
    if !root.is_dir() || root.file_type().is_symlink() {
        return Err("Папка 2OK недоступна или является символической ссылкой".into());
    }
    let mut dirs = vec![exchange.to_path_buf()];
    let mut sum = 0u64;
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let md = fs::symlink_metadata(entry.path()).map_err(|e| e.to_string())?;
            if md.file_type().is_symlink() { continue; }
            if md.is_dir() { dirs.push(entry.path()); }
            else if md.is_file() { sum = sum.saturating_add(md.len()); }
        }
    }
    Ok(sum)
}

impl Store {
    pub fn load(tracks: PathBuf, role: Role) -> Result<Self, String> {
        let ledger = match fs::read(tracks.join(LEDGER)) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|e| format!("Повреждён журнал 2OK: {e}"))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ledger::default(),
            Err(e) => return Err(e.to_string()),
        };
        Ok(Self { tracks, role, ledger })
    }

    fn receipt_valid(&self, receipt: &Receipt) -> bool {
        classify(&receipt.local) == Some(Channel::Exchange)
            && super::existing_safe_parents(&self.tracks, &receipt.local)
            && file_stamp(&self.tracks.join(&receipt.local))
                == Some((receipt.local_size, receipt.local_modified_ns))
    }

    /// True only for unchanged files installed by the peer. Never re-send them.
    pub fn is_received_owned(&self, local: &FileStamp) -> bool {
        if local.channel != Channel::Exchange { return false; }
        self.ledger.records.values().any(|r| r.owned && r.local == local.path
            && r.local_size == local.size && r.local_modified_ns == local.modified_ns)
    }

    pub fn already_current(&self, remote: &FileStamp) -> bool {
        if remote.channel != Channel::Exchange { return false; }
        self.ledger.records.get(&remote.path).is_some_and(|r| {
            r.source_size == remote.size && r.source_modified_ns == remote.modified_ns
                && self.receipt_valid(r)
        })
    }

    pub(super) fn current_local(&self, offer: &FileStamp) -> Option<&Path> {
        if !self.already_current(offer) { return None; }
        self.ledger.records.get(&offer.path).map(|r| r.local.as_path())
    }

    fn selected_path(&self, remote: &Path) -> Result<PathBuf, String> {
        if let Some(record) = self.ledger.records.get(remote) {
            // Reuse a still-owned destination, or a deleted one not occupied by a local file.
            if record.owned && classify(&record.local) == Some(Channel::Exchange)
                && (self.receipt_valid(record) || !self.tracks.join(&record.local).exists()) {
                return Ok(record.local.clone());
            }
        }
        if !self.tracks.join(remote).exists()
            && !self.ledger.records.iter().any(|(source, r)| source.as_path() != remote && r.local.as_path() == remote && r.owned) {
            return Ok(remote.to_path_buf());
        }
        let parent = remote.parent().ok_or("Неизвестный каталог 2OK")?;
        let stem = remote.file_stem().ok_or("Нет имени файла 2OK")?.to_string_lossy();
        let ext = remote.extension().ok_or("Нет расширения 2OK")?.to_string_lossy();
        let suffix = if self.role == Role::Coordinator { "_fromOK" } else { "_fromCoord" };
        for i in 1..=10000 {
            let number = if i == 1 { String::new() } else { format!("_{i}") };
            let candidate = parent.join(format!("{stem}{suffix}{number}.{ext}"));
            if !self.tracks.join(&candidate).exists()
                && !self.ledger.records.iter().any(|(source, r)| source != remote && r.local == candidate && r.owned) {
                return Ok(candidate);
            }
        }
        Err("Не найдено свободное имя в 2OK".into())
    }

    fn identical_local(&self, remote: &FileStamp, hash: &[u8]) -> Result<Option<(PathBuf, bool)>, String> {
        let mut candidates = Vec::new();
        if let Some(r) = self.ledger.records.get(&remote.path) {
            // Keep a managed destination stable across updates.
            if r.owned && self.receipt_valid(r) {
                if digest_equal(&self.tracks.join(&r.local), remote.size, hash)? {
                    return Ok(Some((r.local.clone(), true)));
                }
                return Ok(None);
            }
            candidates.push(r.local.clone());
        }
        candidates.push(remote.path.clone());
        let parent = remote.path.parent().unwrap_or(Path::new(""));
        let stem = remote.path.file_stem().unwrap_or_default().to_string_lossy();
        let ext = remote.path.extension().unwrap_or_default().to_string_lossy();
        let suffix = if self.role == Role::Coordinator { "_fromOK" } else { "_fromCoord" };
        for i in 1..=256 {
            let number = if i == 1 { String::new() } else { format!("_{i}") };
            let candidate = parent.join(format!("{stem}{suffix}{number}.{ext}"));
            if !self.tracks.join(&candidate).exists() { break; }
            candidates.push(candidate);
        }
        candidates.dedup();
        for candidate in candidates {
            if classify(&candidate) != Some(Channel::Exchange)
                || !super::existing_safe_parents(&self.tracks, &candidate) { continue; }
            let owned = self.ledger.records.get(&remote.path)
                .is_some_and(|r| r.local == candidate && r.owned && self.receipt_valid(r));
            if digest_equal(&self.tracks.join(&candidate), remote.size, hash)? {
                return Ok(Some((candidate, owned)));
            }
        }
        Ok(None)
    }

    fn within_quota(&self, destination: &Path, new_size: u64) -> Result<bool, String> {
        let root = self.tracks.join("2OK");
        let total = total_bytes(&root)?;
        let previous = file_stamp(&self.tracks.join(destination)).map_or(0, |v| v.0);
        Ok(total.saturating_sub(previous).saturating_add(new_size) <= MAX_EXCHANGE_TOTAL)
    }

    pub fn may_offer(&self, remote: &FileStamp) -> Result<bool, String> {
        if remote.channel != Channel::Exchange || classify(&remote.path) != Some(Channel::Exchange)
            || remote.size > MAX_EXCHANGE_FILE {
            return Ok(false);
        }
        // Do not reject an already current receipt when the folder is near quota.
        if self.already_current(remote) { return Ok(true); }
        let destination = self.selected_path(&remote.path)?;
        self.within_quota(&destination, remote.size)
    }

    pub async fn start(&self, offer: &FileStamp) -> Result<Incoming, String> {
        if !super::existing_safe_parents(&self.tracks, Path::new("2OK")) {
            return Err("Недопустимый каталог 10-Tracks".into());
        }
        if !self.may_offer(offer)? { return Err("Неподдерживаемый файл или превышен лимит 2OK".into()); }
        let root = self.tracks.join(INCOMING);
        match fs::symlink_metadata(&root) {
            Ok(m) if !m.is_dir() || m.file_type().is_symlink() => {
                return Err("Недопустимая папка временных файлов FoxySync".into());
            }
            Ok(_) => {},
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => fs::create_dir(&root).map_err(|e| e.to_string())?,
            Err(e) => return Err(e.to_string()),
        }
        let temp = root.join(format!("{}.part", hex_rand()?));
        let file = tokio::fs::OpenOptions::new().write(true).create_new(true).open(&temp)
            .await.map_err(|e| e.to_string())?;
        Ok(Incoming { offer: offer.clone(), temp, file: Some(file),
            count: 0, hash: digest::Context::new(&digest::SHA256) })
    }

    fn save_receipt(&mut self, offer: &FileStamp, local: PathBuf, owned: bool) -> Result<(), String> {
        let (size, mtime) = file_stamp(&self.tracks.join(&local))
            .ok_or("Файл исчез при записи журнала 2OK")?;
        let previous = self.ledger.records.insert(offer.path.clone(), Receipt {
            local, source_size: offer.size, source_modified_ns: offer.modified_ns,
            local_size: size, local_modified_ns: mtime, owned,
        });
        let result = (|| {
            let data = serde_json::to_vec_pretty(&self.ledger).map_err(|e| e.to_string())?;
            let temp = self.tracks.join(format!(".foxysync-2ok-{}.tmp", hex_rand()?));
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
                self.ledger.records.insert(offer.path.clone(), previous);
            } else {
                self.ledger.records.remove(&offer.path);
            }
        }
        result
    }
}

pub enum FinishResult {
    Installed { path: PathBuf, conflict: bool },
    Identical,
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
        if bytes.is_empty() || bytes.len() > 8192
            || self.count.saturating_add(bytes.len() as u64) > self.offer.size {
            return Err("Неправильный блок файла 2OK".into());
        }
        self.file.as_mut().ok_or("Временный файл закрыт")?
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
            return Err("Неполная передача 2OK".into());
        }
        let computed = std::mem::replace(&mut self.hash, digest::Context::new(&digest::SHA256)).finish();
        if computed.as_ref() != remote_hash { return Err("SHA-256 файла 2OK не совпал".into()); }
        if let Some(mut f) = self.file.take() {
            f.flush().await.map_err(|e| e.to_string())?;
            f.sync_all().await.map_err(|e| e.to_string())?;
        }
        if !super::existing_safe_parents(&store.tracks, Path::new("2OK")) {
            return Err("Недопустимый каталог 10-Tracks".into());
        }
        if let Some((existing, owned)) = store.identical_local(&self.offer, remote_hash)? {
            if let Some(storage) = storage {
                if !storage.matches_public(&existing)? {
                    return Err("Исходный файл изменился после проверки FoxySync".into());
                }
            }
            store.save_receipt(&self.offer, existing, owned)?;
            return Ok(FinishResult::Identical);
        }
        let path = store.selected_path(&self.offer.path)?;
        if !store.within_quota(&path, self.offer.size)? { return Err("Превышен лимит 2OK".into()); }
        safe_parents(&store.tracks, &path)?;
        let target = store.tracks.join(&path);
        if target.symlink_metadata().map(|m| m.file_type().is_symlink()).unwrap_or(false) {
            return Err("Нельзя заменять символическую ссылку".into());
        }
        let conflict = path != self.offer.path;
        let replace_owned = store.ledger.records.get(&self.offer.path)
            .is_some_and(|r| r.owned && r.local == path && store.receipt_valid(r));
        if let Some(storage) = storage {
            storage.publish(&self.temp, &path, replace_owned)?;
        }
        super::install_received(&self.temp, &target, replace_owned)
            .map_err(|e| format!("Установка файла 2OK: {e}"))?;
        self.temp = PathBuf::new();
        store.save_receipt(&self.offer, path.clone(), true)?;
        Ok(FinishResult::Installed { path, conflict })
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

    fn temp_root() -> PathBuf {
        let root = std::env::temp_dir().join(format!("foxysync-2ok-test-{}", hex_rand().unwrap()));
        fs::create_dir_all(root.join("2OK")).unwrap();
        root
    }
    fn offer(name: &str, data: &[u8], mtime: u128) -> FileStamp {
        FileStamp { channel: Channel::Exchange, path: PathBuf::from(name),
            size: data.len() as u64, modified_ns: mtime }
    }
    async fn receive(store: &mut Store, remote: FileStamp, data: &[u8]) -> FinishResult {
        let mut incoming = store.start(&remote).await.unwrap();
        incoming.chunk(data).await.unwrap();
        let hash = digest::digest(&digest::SHA256, data);
        incoming.finish(store, hash.as_ref()).await.unwrap()
    }

    #[tokio::test]
    async fn first_receive_and_restart_never_echoes() {
        let root = temp_root();
        let mut store = Store::load(root.clone(), Role::Coordinator).unwrap();
        let stamp = offer("2OK/photo.jpg", b"file", 12);
        assert!(matches!(receive(&mut store, stamp.clone(), b"file").await,
            FinishResult::Installed { conflict: false, .. }));
        let local = super::super::scan_exchange(&root).unwrap().get(&stamp.path).unwrap().clone();
        assert!(store.is_received_owned(&local));
        assert!(store.already_current(&stamp));
        let store = Store::load(root.clone(), Role::Coordinator).unwrap();
        assert!(store.is_received_owned(&local));
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn differing_simultaneous_names_preserve_both_versions() {
        let root = temp_root();
        fs::write(root.join("2OK/task.txt"), b"local").unwrap();
        let mut store = Store::load(root.clone(), Role::Cartographer).unwrap();
        let stamp = offer("2OK/task.txt", b"remote", 13);
        match receive(&mut store, stamp.clone(), b"remote").await {
            FinishResult::Installed { path, conflict } => {
                assert_eq!(path, PathBuf::from("2OK/task_fromCoord.txt"));
                assert!(conflict);
            }
            _ => panic!("expected a conflict copy"),
        }
        assert_eq!(fs::read(root.join("2OK/task.txt")).unwrap().as_slice(), b"local");
        assert_eq!(fs::read(root.join("2OK/task_fromCoord.txt")).unwrap().as_slice(), b"remote");
        let copy = super::super::scan_exchange(&root).unwrap()
            .get(&PathBuf::from("2OK/task_fromCoord.txt")).unwrap().clone();
        assert!(store.is_received_owned(&copy));
        // Later remote update goes to the same managed alias.
        let updated = offer("2OK/task.txt", b"revision", 14);
        assert!(matches!(receive(&mut store, updated, b"revision").await,
            FinishResult::Installed { conflict: true, .. }));
        assert_eq!(fs::read(root.join("2OK/task.txt")).unwrap().as_slice(), b"local");
        assert_eq!(fs::read(root.join("2OK/task_fromCoord.txt")).unwrap().as_slice(), b"revision");
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn identical_name_and_bytes_dont_create_copy() {
        let root = temp_root();
        fs::write(root.join("2OK/same.pdf"), b"equal").unwrap();
        let mut store = Store::load(root.clone(), Role::Coordinator).unwrap();
        let stamp = offer("2OK/same.pdf", b"equal", 21);
        assert!(matches!(receive(&mut store, stamp, b"equal").await, FinishResult::Identical));
        assert!(!root.join("2OK/same_fromOK.pdf").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn quota_is_rechecked_after_accepting_a_file() {
        let root = temp_root();
        let mut store = Store::load(root.clone(), Role::Coordinator).unwrap();
        let stamp = offer("2OK/task.txt", b"task", 42);
        let mut input = store.start(&stamp).await.unwrap();
        input.chunk(b"task").await.unwrap();
        let filler = root.join("2OK/filler.bin");
        fs::File::create(&filler).unwrap().set_len(MAX_EXCHANGE_TOTAL).unwrap();
        let hash = digest::digest(&digest::SHA256, b"task");
        assert!(input.finish(&mut store, hash.as_ref()).await.is_err());
        assert!(!root.join("2OK/task.txt").exists());
        assert!(!store.already_current(&stamp));
        assert_eq!(fs::read_dir(root.join(INCOMING)).unwrap().count(), 0);
        fs::remove_file(filler).unwrap();
        assert!(matches!(receive(&mut store, stamp, b"task").await,
            FinishResult::Installed { .. }));
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn failed_exchange_receipt_does_not_mark_file_current_or_owned() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("2OK")).unwrap();
        let mut store = Store::load(root.path().to_path_buf(), Role::Coordinator).unwrap();
        fs::create_dir(root.path().join(LEDGER)).unwrap();
        let stamp = offer("2OK/task.txt", b"task", 42);
        let mut incoming = store.start(&stamp).await.unwrap();
        incoming.chunk(b"task").await.unwrap();
        let hash = digest::digest(&digest::SHA256, b"task");
        assert!(incoming.finish(&mut store, hash.as_ref()).await.is_err());
        assert!(!store.already_current(&stamp));
        assert!(store.ledger.records.is_empty());
        assert_eq!(fs::read(root.path().join("2OK/task.txt")).unwrap(), b"task");
        assert_eq!(fs::read_dir(root.path().join(INCOMING)).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn identical_file_outside_exchange_tree_is_not_accepted() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("2OK")).unwrap();
        fs::write(outside.path().join("task.txt"), b"same").unwrap();
        symlink(outside.path(), root.path().join("2OK/link")).unwrap();
        let mut store = Store::load(root.path().to_path_buf(), Role::Coordinator).unwrap();
        let stamp = offer("2OK/link/task.txt", b"same", 42);
        let mut incoming = store.start(&stamp).await.unwrap();
        incoming.chunk(b"same").await.unwrap();
        let hash = digest::digest(&digest::SHA256, b"same");
        assert!(incoming.finish(&mut store, hash.as_ref()).await.is_err());
        assert!(!store.already_current(&stamp));
        assert!(store.ledger.records.is_empty());
        assert_eq!(fs::read(outside.path().join("task.txt")).unwrap(), b"same");
    }

    #[tokio::test]
    async fn bad_digest_cannot_install_file() {
        let root = temp_root();
        let store = Store::load(root.clone(), Role::Coordinator).unwrap();
        let stamp = offer("2OK/bad.png", b"bad", 33);
        let mut input = store.start(&stamp).await.unwrap();
        input.chunk(b"bad").await.unwrap();
        assert!(input.finish(&mut Store::load(root.clone(), Role::Coordinator).unwrap(), &[0u8;32]).await.is_err());
        assert!(!root.join("2OK/bad.png").exists());
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn dropping_partial_receipt_preserves_local_file_and_leaves_no_receipt() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("2OK")).unwrap();
        fs::write(root.path().join("2OK/task.txt"), b"local").unwrap();
        let store = Store::load(root.path().to_path_buf(), Role::Coordinator).unwrap();
        let offer = FileStamp { channel: Channel::Exchange, path: PathBuf::from("2OK/task.txt"), size: 12, modified_ns: 7 };
        let mut incoming = store.start(&offer).await.unwrap();
        incoming.chunk(b"remote").await.unwrap();
        // Settle any pending file I/O before simulating a dropped connection.
        incoming.file.as_mut().unwrap().flush().await.unwrap();
        assert!(incoming.temp.exists());
        drop(incoming);
        assert_eq!(fs::read(root.path().join("2OK/task.txt")).unwrap(), b"local");
        assert_eq!(fs::read_dir(root.path().join(INCOMING)).unwrap().count(), 0);
        assert!(!root.path().join(LEDGER).exists());
        assert!(!store.already_current(&offer));
    }
}
