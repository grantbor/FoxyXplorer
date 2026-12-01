//! FoxySync stage 3: authenticated LAN connection and encrypted one-way
//! transfer of geographic files from OK to Coordinator. 2OK and automatic
//! map import remain separate stages.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ring::{aead, agreement, digest, hkdf, rand, signature};
use ring::rand::SecureRandom;
use ring::signature::KeyPair;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{mpsc, watch};
use tokio::time::{interval, timeout, MissedTickBehavior};

use super::{Channel, FileStamp, Phase, Role, scan, transfer, exchange};

pub const TCP_PORT: u16 = 40721;
pub const DISCOVERY_PORT: u16 = 40722;
const DISCOVER: &[u8] = b"FOXY_SYNC_V4_DISCOVER";
const OFFER: &[u8] = b"FOXY_SYNC_V4_COORDINATOR";
const HELLO_CONTEXT: &[u8] = b"FoxySync-v4-signed-hello";
const MAX_FRAME: usize = 96 * 1024;
const CHUNK_SIZE: usize = 8192;

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub phase: Phase,
    pub message: Option<String>,
    pub code: Option<String>,
    pub peer_left: bool,
    pub received_seq: u64,
    pub last_event: Option<String>,
    pub recent_events: Vec<(u64, String)>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self { phase: Phase::Waiting, message: None, code: None,
            peer_left: false, received_seq: 0, last_event: None, recent_events: Vec::new() }
    }
}

pub struct Service {
    state: Mutex<Snapshot>,
    shutdown: watch::Sender<bool>,
    approve: watch::Sender<bool>,
}

impl Service {
    pub fn new() -> Arc<Self> {
        let (shutdown, _) = watch::channel(false);
        let (approve, _) = watch::channel(false);
        Arc::new(Self { state: Mutex::new(Snapshot::default()), shutdown, approve })
    }

    pub fn snapshot(&self) -> Snapshot {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn status(&self, phase: Phase, message: Option<String>, code: Option<String>) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.phase = phase;
        state.message = message;
        state.code = code;
        // Clear the one-shot remote-departure notice when a new handshake starts.
        if matches!(phase, Phase::Pairing | Phase::Connected) {
            state.peer_left = false;
        }
    }

    fn peer_left(&self, role: Role) {
        let other = if role == Role::Coordinator { "ОК" } else { "Коорд" };
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // The partner's Goodbye ends this connection, NOT our FoxySync service.
        state.phase = Phase::Waiting;
        state.message = Some(format!("{other} вышел"));
        state.code = None;
        state.peer_left = true;
        trace(&format!("remote Goodbye: {other} вышел; stay Waiting"));
    }

    fn notice(&self, message: String) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.received_seq = state.received_seq.wrapping_add(1);
        state.last_event = Some(message.clone());
        let seq = state.received_seq;
        state.recent_events.push((seq, message));
        if state.recent_events.len() > 32 { state.recent_events.remove(0); }
    }

    fn received_file(&self, path: &Path, from: Role, conflict: bool) {
        let sender = if from == Role::Coordinator { "Координатора" } else { "ОК" };
        let filename = path.file_name().unwrap_or_else(|| path.as_os_str());
        let mut message = format!("FoxySync: {} от {}", filename.to_string_lossy(), sender);
        if conflict { message.push_str(" (совпадение имени: сохранены обе версии)"); }
        self.notice(message);
    }

    fn rejected_file(&self, path: &Path) {
        self.notice(format!("FoxySync: файл {} не передан: запрещён или превышен лимит 2OK", path.display()));
    }

    pub fn confirm_pairing(&self) {
        if self.snapshot().phase == Phase::Pairing {
            self.approve.send_replace(true);
        }
    }

    pub fn stop(&self) {
        trace("local Stop requested");
        self.shutdown.send_replace(true);
    }

    /// The service is stopped ONLY by its own shutdown signal. A remote
    /// Goodbye, TCP failure or a temporary listener error is not permission
    /// to turn FoxySync off on this computer.
    pub async fn run(self: Arc<Self>, role: Role, manual_ip: String, tracks: PathBuf) {
        let mut stop = self.shutdown.subscribe();
        loop {
            if *stop.borrow() { break; }
            let result = if role == Role::Coordinator {
                run_coordinator(&self, tracks.clone()).await
            } else {
                run_cartographer(&self, manual_ip.clone(), tracks.clone()).await
            };
            if *stop.borrow() { break; }
            // A worker exiting unexpectedly (including errors after a Goodbye)
            // MUST NOT leave the peer permanently disabled. Restart in 2 s.
            let reason = match result {
                Ok(()) => "Сетевой цикл FoxySync завершился; повторный запуск…".to_owned(),
                Err(message) => format!("Сетевая ошибка FoxySync: {message}. Повторный запуск…"),
            };
            trace(&format!("{}: {reason}", role.as_config()));
            self.status(Phase::Lost, Some(reason), None);
            tokio::select! {
                _ = stop.changed() => break,
                _ = tokio::time::sleep(Duration::from_secs(2)) => {},
            }
        }
        trace(&format!("{}: local service stopped", role.as_config()));
    }
}

/// Set FOXY_SYNC_DEBUG=1 to log all lifecycle transitions to stderr.
/// No keys, verification codes or file contents are logged.
fn trace(message: &str) {
    if std::env::var_os("FOXY_SYNC_DEBUG").is_some() {
        eprintln!("[FoxySync] {message}");
    }
}

fn identity_dir() -> PathBuf {
    crate::config::path().parent().unwrap_or(std::path::Path::new(".")).to_path_buf()
}

fn identity_path() -> PathBuf { identity_dir().join("foxysync_identity_v2.key") }
fn pin_path() -> PathBuf { identity_dir().join("foxysync_peer_v2.json") }

pub fn has_peer() -> bool { pin_path().exists() }

/// The private identity survives an explicit unpair; only trusted-peer pin is removed.
/// Can be called only while the UI service is off.
pub fn forget_peer() -> Result<(), String> {
    match fs::remove_file(pin_path()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Не удалось сбросить привязку: {e}")),
    }
}

struct Identity {
    key: signature::Ed25519KeyPair,
    pinned_peer: Option<Vec<u8>>,
}

#[derive(Serialize, Deserialize)]
struct PeerPin { public_key: Vec<u8> }

fn create_private_file(path: &std::path::Path, content: &[u8]) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    file.write_all(content).map_err(|e| e.to_string())?;
    file.sync_all().map_err(|e| e.to_string())
}

fn load_identity() -> Result<Identity, String> {
    fs::create_dir_all(identity_dir()).map_err(|e| format!("Папка FoxySync: {e}"))?;
    let path = identity_path();
    let pkcs8 = match fs::read(&path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let rng = rand::SystemRandom::new();
            let generated = signature::Ed25519KeyPair::generate_pkcs8(&rng)
                .map_err(|_| "Не удалось создать криптографический ключ".to_owned())?;
            // Do not overwrite a key that another FoxyXplorer instance created.
            if let Err(e) = create_private_file(&path, generated.as_ref()) {
                if path.exists() { fs::read(&path).map_err(|e| e.to_string())? }
                else { return Err(e); }
            } else { generated.as_ref().to_vec() }
        }
        Err(e) => return Err(format!("Не удаётся прочитать ключ FoxySync: {e}")),
    };
    let key = signature::Ed25519KeyPair::from_pkcs8(&pkcs8)
        .map_err(|_| "Повреждён постоянный ключ FoxySync; не создавайте новый поверх него".to_owned())?;
    let pinned_peer = match fs::read(pin_path()) {
        Ok(data) => {
            let pin: PeerPin = serde_json::from_slice(&data)
                .map_err(|_| "Повреждена сохранённая привязка FoxySync".to_owned())?;
            if pin.public_key.len() != 32 { return Err("Некорректный ключ партнёра FoxySync".into()); }
            Some(pin.public_key)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(format!("Не удалось прочитать привязку FoxySync: {e}")),
    };
    Ok(Identity { key, pinned_peer })
}

fn save_pin(peer: &[u8]) -> Result<(), String> {
    if peer.len() != 32 { return Err("Неверная длина ключа партнёра".into()); }
    if let Ok(existing) = fs::read(pin_path()) {
        let pin: PeerPin = serde_json::from_slice(&existing)
            .map_err(|_| "Повреждена привязка; сохранение отменено".to_owned())?;
        if pin.public_key == peer { return Ok(()); }
        return Err("Компьютер уже привязан к другому партнёру".into());
    }
    fs::create_dir_all(identity_dir()).map_err(|e| e.to_string())?;
    let data = serde_json::to_vec(&PeerPin { public_key: peer.to_vec() })
        .map_err(|e| e.to_string())?;
    // Never automatically overwrite an existing peer identity.
    create_private_file(&pin_path(), &data)
}

#[derive(Debug, Serialize, Deserialize)]
struct Hello {
    protocol: String,
    role: Role,
    identity: Vec<u8>,
    ephemeral: Vec<u8>,
    nonce: Vec<u8>,
    signature: Vec<u8>,
}

fn hello_signed_bytes(role: Role, identity: &[u8], eph: &[u8], nonce: &[u8]) -> Vec<u8> {
    let mut out = HELLO_CONTEXT.to_vec();
    out.extend_from_slice(role.as_config().as_bytes());
    out.extend_from_slice(identity);
    out.extend_from_slice(eph);
    out.extend_from_slice(nonce);
    out
}

async fn write_packet<W: AsyncWrite + Unpin>(stream: &mut W, bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() || bytes.len() > MAX_FRAME { return Err("Неверный размер сообщения FoxySync".into()); }
    stream.write_all(&(bytes.len() as u32).to_be_bytes()).await.map_err(|e| e.to_string())?;
    stream.write_all(bytes).await.map_err(|e| e.to_string())
}

async fn read_packet<R: AsyncRead + Unpin>(stream: &mut R) -> Result<Vec<u8>, String> {
    let mut size = [0u8; 4];
    stream.read_exact(&mut size).await.map_err(|e| e.to_string())?;
    let n = u32::from_be_bytes(size) as usize;
    if n == 0 || n > MAX_FRAME { return Err("Отклонено слишком большое сообщение FoxySync".into()); }
    let mut data = vec![0u8; n];
    stream.read_exact(&mut data).await.map_err(|e| e.to_string())?;
    Ok(data)
}

fn derive(prk: &hkdf::Prk, label: &'static [u8]) -> Result<[u8; 32], String> {
    let labels = [label];
    let okm = prk.expand(&labels, hkdf::HKDF_SHA256)
        .map_err(|_| "Ошибка HKDF".to_owned())?;
    let mut key = [0u8; 32];
    okm.fill(&mut key).map_err(|_| "Ошибка ключа HKDF".to_owned())?;
    Ok(key)
}

struct SecureChannel {
    stream: TcpStream,
    tx: aead::LessSafeKey,
    rx: aead::LessSafeKey,
    sent: u64,
    received: u64,
}

fn nonce(number: u64) -> aead::Nonce {
    let mut bytes = [0u8; 12];
    bytes[4..].copy_from_slice(&number.to_be_bytes());
    aead::Nonce::assume_unique_for_key(bytes)
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Eq)]
enum Wire {
    PairReady,
    Ping,
    Pong,
    Goodbye,
    GoodbyeAck,
    Offer { channel: Channel, path: String, size: u64, modified_ns: u128 },
    Decision { send: bool, rejected: bool },
    Chunk { data: Vec<u8> },
    End { sha256: Vec<u8> },
    Ack { success: bool },
}

struct SecureSender {
    write: OwnedWriteHalf,
    key: aead::LessSafeKey,
    counter: u64,
}
struct SecureReceiver {
    read: OwnedReadHalf,
    key: aead::LessSafeKey,
    counter: u64,
}

impl SecureChannel {
    fn split(self) -> (SecureSender, SecureReceiver) {
        let (read, write) = self.stream.into_split();
        (SecureSender { write, key: self.tx, counter: self.sent },
         SecureReceiver { read, key: self.rx, counter: self.received })
    }
}

impl SecureSender {
    async fn send(&mut self, msg: Wire) -> Result<(), String> {
        let mut bytes = serde_json::to_vec(&msg).map_err(|e| e.to_string())?;
        self.key.seal_in_place_append_tag(nonce(self.counter), aead::Aad::empty(), &mut bytes)
            .map_err(|_| "Ошибка шифрования FoxySync".to_owned())?;
        self.counter = self.counter.checked_add(1).ok_or("Исчерпаны номера сообщений")?;
        timeout(Duration::from_secs(15), write_packet(&mut self.write, &bytes))
            .await.map_err(|_| "Превышено время записи пакета FoxySync".to_owned())?
    }
}
impl SecureReceiver {
    async fn recv(&mut self) -> Result<Wire, String> {
        let mut bytes = read_packet(&mut self.read).await?;
        let plain = self.key.open_in_place(nonce(self.counter), aead::Aad::empty(), &mut bytes)
            .map_err(|_| "Проверка зашифрованного пакета FoxySync не прошла".to_owned())?;
        self.counter = self.counter.checked_add(1).ok_or("Исчерпаны номера сообщений")?;
        serde_json::from_slice(plain).map_err(|e| format!("Неверное сообщение FoxySync: {e}"))
    }
}

// Graceful shutdown is required even for a voluntary departure. Simply
// sending Goodbye and dropping TcpStream can reset the peer's socket if a
// heartbeat (Ping/Pong) was already in flight. A reset would be reported as a
// network failure rather than as the explicit departure.
//
// Both halves remain alive until the peer acknowledges the departure and the
// TCP write direction is shut down. Timeouts keep UI Stop responsive if the
// network disappears in the meantime.
async fn finish_tcp_goodbye(
    sender: &mut SecureSender,
    receiver: &mut mpsc::Receiver<Result<Wire, String>>,
) {
    let _ = sender.write.shutdown().await;
    let drain = async {
        while let Some(frame) = receiver.recv().await {
            if frame.is_err() { break; }
        }
    };
    let _ = timeout(Duration::from_secs(2), drain).await;
}

/// The user stopped FoxySync on THIS machine. Keep receiving until the
/// remote side confirms Goodbye, so pending heartbeats cannot cause RST.
async fn send_local_goodbye(
    sender: &mut SecureSender,
    receiver: &mut mpsc::Receiver<Result<Wire, String>>,
) -> Outcome {
    if sender.send(Wire::Goodbye).await.is_ok() {
        trace("local Goodbye sent; waiting for GoodbyeAck");
        let await_ack = async {
            loop {
                match receiver.recv().await {
                    Some(Ok(Wire::GoodbyeAck)) => { trace("remote GoodbyeAck received"); break; },
                    Some(Ok(Wire::Goodbye)) => {
                        // Both users may have clicked Stop simultaneously.
                        let _ = sender.send(Wire::GoodbyeAck).await;
                        break;
                    }
                    Some(Ok(Wire::Ping)) => {
                        // Answer heartbeats already in flight until Ack arrives.
                        if sender.send(Wire::Pong).await.is_err() { break; }
                    }
                    Some(Ok(_)) => {} // In-flight file messages can be discarded.
                    Some(Err(_)) | None => break,
                }
            }
        };
        let _ = timeout(Duration::from_secs(3), await_ack).await;
        finish_tcp_goodbye(sender, receiver).await;
    }
    Outcome::Stopped
}

/// The PARTNER left voluntarily. Acknowledge it before closing so their
/// Goodbye is not converted into Broken pipe / Connection reset by peer.
async fn receive_remote_goodbye(
    sender: &mut SecureSender,
    receiver: &mut mpsc::Receiver<Result<Wire, String>>,
) -> Outcome {
    trace("remote Goodbye received; sending GoodbyeAck");
    let _ = sender.send(Wire::GoodbyeAck).await;
    finish_tcp_goodbye(sender, receiver).await;
    Outcome::RemoteGoodbye
}

// A single long-lived reader owns the stream. Canceling mpsc::Receiver::recv()
// does not cancel a partially read frame (unlike read_exact in select!).
struct ReaderGuard(tokio::task::JoinHandle<()>);
impl Drop for ReaderGuard {
    fn drop(&mut self) { self.0.abort(); }
}

fn start_reader(mut read: SecureReceiver) -> (ReaderGuard, mpsc::Receiver<Result<Wire, String>>) {
    let (tx, rx) = mpsc::channel(16);
    let handle = tokio::spawn(async move {
        loop {
            let answer = read.recv().await;
            let failed = answer.is_err();
            if tx.send(answer).await.is_err() || failed { break; }
        }
    });
    (ReaderGuard(handle), rx)
}

/// The two parties derive the same displayed code from both signed hellos
/// and the ephemeral DH secret. It must be verbally compared by the humans.
async fn handshake(mut stream: TcpStream, role: Role, identity: &Identity)
    -> Result<(SecureChannel, Vec<u8>, String), String> {
    let rng = rand::SystemRandom::new();
    let secret = agreement::EphemeralPrivateKey::generate(&agreement::X25519, &rng)
        .map_err(|_| "Не удалось создать одноразовый ключ".to_owned())?;
    let eph = secret.compute_public_key().map_err(|_| "Неверный одноразовый ключ".to_owned())?;
    let mut rnd = [0u8; 32];
    rng.fill(&mut rnd).map_err(|_| "Не удалось получить случайные данные".to_owned())?;
    let identity_public = identity.key.public_key().as_ref().to_vec();
    let signed = hello_signed_bytes(role, &identity_public, eph.as_ref(), &rnd);
    let my_hello = Hello {
        protocol: "FoxySync-v3".into(), role, identity: identity_public,
        ephemeral: eph.as_ref().to_vec(), nonce: rnd.to_vec(),
        signature: identity.key.sign(&signed).as_ref().to_vec(),
    };
    let local_json = serde_json::to_vec(&my_hello).map_err(|e| e.to_string())?;
    let peer_json = if role == Role::Cartographer {
        write_packet(&mut stream, &local_json).await?;
        read_packet(&mut stream).await?
    } else {
        let received = read_packet(&mut stream).await?;
        write_packet(&mut stream, &local_json).await?;
        received
    };
    let peer: Hello = serde_json::from_slice(&peer_json).map_err(|_| "Неверный ответ партнёра".to_owned())?;
    if peer.protocol != "FoxySync-v3" || peer.role == role
        || peer.identity == my_hello.identity
        || peer.identity.len() != 32 || peer.ephemeral.len() != 32
        || peer.nonce.len() != 32 || peer.signature.len() != 64 {
        return Err("Несовместимый участник FoxySync".into());
    }
    if identity.pinned_peer.as_ref().is_some_and(|p| p != &peer.identity) {
        return Err("Отклонён компьютер с чужим ключом: привязка FoxySync не совпадает".into());
    }
    let signed = hello_signed_bytes(peer.role, &peer.identity, &peer.ephemeral, &peer.nonce);
    signature::UnparsedPublicKey::new(&signature::ED25519, &peer.identity)
        .verify(&signed, &peer.signature)
        .map_err(|_| "Не удалось проверить подпись партнёра".to_owned())?;

    // Fixed transcript ordering: Coordinator first, Cartographer second.
    let mut transcript = b"FoxySync-v3-transcript".to_vec();
    if role == Role::Coordinator { transcript.extend_from_slice(&local_json); transcript.extend_from_slice(&peer_json); }
    else { transcript.extend_from_slice(&peer_json); transcript.extend_from_slice(&local_json); }
    let hash = digest::digest(&digest::SHA256, &transcript);
    let their_ephemeral = agreement::UnparsedPublicKey::new(&agreement::X25519, &peer.ephemeral);
    let (to_coord, to_ok, sas) = agreement::agree_ephemeral(secret, &their_ephemeral, |shared| {
        let salt = hkdf::Salt::new(hkdf::HKDF_SHA256, hash.as_ref());
        let prk = salt.extract(shared);
        let kc = derive(&prk, b"FoxySync-v3-to-coordinator")?;
        let ko = derive(&prk, b"FoxySync-v3-to-cartographer")?;
        let mut sas_data = b"FoxySync-v3-verify".to_vec();
        sas_data.extend_from_slice(hash.as_ref());
        sas_data.extend_from_slice(shared);
        let digest = digest::digest(&digest::SHA256, &sas_data);
        let code = u32::from_be_bytes(digest.as_ref()[..4].try_into().unwrap()) % 1_000_000;
        Ok::<_, String>((kc, ko, format!("{code:06}")))
    }).map_err(|_| "Ошибка обмена ключами".to_owned())??;
    let (tx_bytes, rx_bytes) = if role == Role::Coordinator { (to_ok, to_coord) } else { (to_coord, to_ok) };
    let tx = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::CHACHA20_POLY1305, &tx_bytes)
        .map_err(|_| "Не удалось создать ключ передачи".to_owned())?);
    let rx = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::CHACHA20_POLY1305, &rx_bytes)
        .map_err(|_| "Не удалось создать ключ приёма".to_owned())?);
    Ok((SecureChannel { stream, tx, rx, sent: 0, received: 0 }, peer.identity, sas))
}

#[derive(Debug)]
enum Outcome { Stopped, RemoteGoodbye, Lost(String) }

enum Outgoing {
    Offered(FileStamp),
    Sending { stamp: FileStamp, file: tokio::fs::File,
        remaining: u64, hash: digest::Context },
    AwaitAck(FileStamp),
}

enum Receiving {
    Tracks(transfer::Incoming),
    Exchange(exchange::Incoming),
}

impl Receiving {
    async fn chunk(&mut self, data: &[u8]) -> Result<(), String> {
        match self {
            Self::Tracks(value) => value.chunk(data).await,
            Self::Exchange(value) => value.chunk(data).await,
        }
    }
}

fn file_stamp_unchanged(tracks: &Path, stamp: &FileStamp) -> bool {
    let Ok(meta) = fs::symlink_metadata(tracks.join(&stamp.path)) else { return false; };
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() != stamp.size { return false; }
    meta.modified().ok().and_then(|v| v.duration_since(std::time::UNIX_EPOCH).ok())
        .is_some_and(|v| v.as_nanos() == stamp.modified_ns)
}

async fn session(svc: &Arc<Service>, tcp: TcpStream, role: Role,
    identity: &Identity, tracks: &Path) -> Outcome {
    let mut stop = svc.shutdown.subscribe();
    let (link, peer_key, code) = match tokio::select! {
        _ = stop.changed() => return Outcome::Stopped,
        result = timeout(Duration::from_secs(8), handshake(tcp, role, identity)) => result,
    } {
        Ok(Ok(value)) => value,
        Ok(Err(message)) => return Outcome::Lost(message),
        Err(_) => return Outcome::Lost("Превышено время установления защищённого соединения".into()),
    };
    let (mut send, read) = link.split();
    let (_reader_guard, mut wire_rx) = start_reader(read);
    let first_pairing = identity.pinned_peer.is_none();
    svc.approve.send_replace(!first_pairing);
    svc.status(if first_pairing { Phase::Pairing } else { Phase::Waiting },
        if first_pairing { Some("Сверьте код на обеих машинах и подтвердите совпадение".into()) }
        else { Some("Проверка партнёра…".into()) },
        first_pairing.then_some(code));
    let mut local_ok_sent = false;
    let mut remote_ok = false;
    let mut approve = svc.approve.subscribe();
    let expires = tokio::time::sleep(Duration::from_secs(180));
    tokio::pin!(expires);
    loop {
        if *stop.borrow() { return send_local_goodbye(&mut send, &mut wire_rx).await; }
        if *approve.borrow() && !local_ok_sent {
            if let Err(e) = send.send(Wire::PairReady).await { return Outcome::Lost(e); }
            local_ok_sent = true;
        }
        if local_ok_sent && remote_ok { break; }
        tokio::select! {
            _ = &mut expires => return Outcome::Lost("Время подтверждения пары истекло".into()),
            _ = stop.changed() => {},
            _ = approve.changed() => {},
            message = wire_rx.recv() => match message {
                Some(Ok(Wire::PairReady)) => remote_ok = true,
                Some(Ok(Wire::Goodbye)) => return receive_remote_goodbye(&mut send, &mut wire_rx).await,
                Some(Ok(_)) => return Outcome::Lost("Неверный порядок сообщений FoxySync".into()),
                Some(Err(e)) => return Outcome::Lost(e),
                None => return Outcome::Lost("Разрыв канала чтения FoxySync".into()),
            }
        }
    }
    if first_pairing {
        if let Err(e) = save_pin(&peer_key) { return Outcome::Lost(e); }
    }
    svc.status(Phase::Connected, Some("Есть контакт".into()), None);

    let mut store = if role == Role::Coordinator {
        match transfer::Store::load(tracks.to_path_buf()) {
            Ok(store) => Some(store), Err(e) => return Outcome::Lost(e),
        }
    } else { None };
    // Tracks are received only by Coordinator. 2OK is received on both sides.
    let mut exchange_store = match exchange::Store::load(tracks.to_path_buf(), role) {
        Ok(value) => value, Err(e) => return Outcome::Lost(e),
    };
    let mut incoming: Option<Receiving> = None;
    let mut outgoing: Option<Outgoing> = None;
    let mut stable = BTreeMap::<PathBuf, FileStamp>::new();
    let mut observed = BTreeMap::<PathBuf, FileStamp>::new();
    let mut sent = BTreeMap::<PathBuf, FileStamp>::new();
    let mut queue = VecDeque::<FileStamp>::new();
    let mut heartbeats = interval(Duration::from_secs(2));
    heartbeats.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut file_scans = interval(Duration::from_secs(1));
    file_scans.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let mut last_seen = Instant::now();

    loop {
        if *stop.borrow() { return send_local_goodbye(&mut send, &mut wire_rx).await; }
        if outgoing.is_none() {
            while let Some(next) = queue.pop_front() {
                if observed.get(&next.path) != Some(&next) || sent.get(&next.path) == Some(&next) { continue; }
                if next.channel == Channel::Exchange && exchange_store.is_received_owned(&next) { continue; }
                let Some(path) = next.path.to_str() else { continue; };
                if let Err(e) = send.send(Wire::Offer {
                    channel: next.channel, path: path.to_owned(),
                    size: next.size, modified_ns: next.modified_ns,
                }).await { return Outcome::Lost(e); }
                outgoing = Some(Outgoing::Offered(next));
                break;
            }
        }
        tokio::select! {
            biased;
            _ = stop.changed() => {},
            message = wire_rx.recv() => {
                let message = match message {
                    Some(Ok(message)) => message,
                    Some(Err(e)) => return Outcome::Lost(e),
                    None => return Outcome::Lost("Партнёр закрыл канал".into()),
                };
                last_seen = Instant::now();
                match message {
                    Wire::Ping => {
                        if let Err(e) = send.send(Wire::Pong).await { return Outcome::Lost(e); }
                    }
                    Wire::Pong => {},
                    Wire::Goodbye => return receive_remote_goodbye(&mut send, &mut wire_rx).await,
                    Wire::Offer { channel, path, size, modified_ns } => {
                        if incoming.is_some() { return Outcome::Lost("Несколько одновременных файлов".into()); }
                        let rel = PathBuf::from(path);
                        let offer = FileStamp { path: rel.clone(), channel, size, modified_ns };
                        let permitted = super::classify(&rel) == Some(channel)
                            && match channel {
                                Channel::Tracks => role == Role::Coordinator && size <= transfer::MAX_GEO_FILE,
                                Channel::Exchange => size <= super::MAX_EXCHANGE_FILE,
                            };
                        if !permitted {
                            if let Err(e) = send.send(Wire::Decision { send: false, rejected: true }).await { return Outcome::Lost(e); }
                            continue;
                        }
                        let needed = match channel {
                            Channel::Tracks => {
                                let Some(store) = store.as_ref() else { return Outcome::Lost("Нет хранилища треков".into()); };
                                !store.already_current(&offer)
                            }
                            Channel::Exchange => {
                                if !exchange_store.may_offer(&offer).unwrap_or(false) {
                                    // A large or unsafe attachment is rejected without disconnecting.
                                    if let Err(e) = send.send(Wire::Decision { send: false, rejected: true }).await { return Outcome::Lost(e); }
                                    continue;
                                }
                                !exchange_store.already_current(&offer)
                            }
                        };
                        if needed {
                            let started = match channel {
                                Channel::Tracks => {
                                    let Some(store) = store.as_ref() else { return Outcome::Lost("Нет хранилища".into()); };
                                    store.start(&offer).await.map(Receiving::Tracks)
                                }
                                Channel::Exchange => exchange_store.start(&offer).await.map(Receiving::Exchange),
                            };
                            match started {
                                Ok(value) => incoming = Some(value),
                                Err(e) => return Outcome::Lost(e),
                            }
                        }
                        if let Err(e) = send.send(Wire::Decision { send: needed, rejected: false }).await { return Outcome::Lost(e); }
                    }
                    Wire::Decision { send: need, rejected } => {
                        let Some(Outgoing::Offered(stamp)) = outgoing.take() else {
                            return Outcome::Lost("Ответ на непредложенный файл".into());
                        };
                        if !need {
                            if rejected { svc.rejected_file(&stamp.path); }
                            sent.insert(stamp.path.clone(), stamp);
                        } else {
                            if !file_stamp_unchanged(tracks, &stamp) {
                                return Outcome::Lost("Исходный файл изменился во время подготовки передачи".into());
                            }
                            let path = tracks.join(&stamp.path);
                            let file = match tokio::fs::File::open(&path).await {
                                Ok(f) => f, Err(e) => return Outcome::Lost(e.to_string()),
                            };
                            if stamp.size == 0 {
                                let hash = digest::digest(&digest::SHA256, &[]);
                                if let Err(e) = send.send(Wire::End { sha256: hash.as_ref().to_vec() }).await {
                                    return Outcome::Lost(e);
                                }
                                outgoing = Some(Outgoing::AwaitAck(stamp));
                            } else {
                                outgoing = Some(Outgoing::Sending {
                                    remaining: stamp.size, stamp, file,
                                    hash: digest::Context::new(&digest::SHA256),
                                });
                            }
                        }
                    }
                    Wire::Chunk { data } => {
                        let Some(file) = incoming.as_mut() else { return Outcome::Lost("Неожиданный блок файла".into()); };
                        if let Err(e) = file.chunk(&data).await { return Outcome::Lost(e); }
                    }
                    Wire::End { sha256 } => {
                        let Some(file) = incoming.take() else { return Outcome::Lost("Неожиданный конец файла".into()); };
                        let result = match file {
                            Receiving::Tracks(file) => {
                                let Some(store) = store.as_mut() else { return Outcome::Lost("Нет хранилища треков".into()); };
                                match file.finish(store, &sha256).await {
                                    Ok(transfer::FinishResult::Installed(path)) => {
                                        svc.received_file(&path, Role::Cartographer, false);
                                        Ok(())
                                    }
                                    Ok(transfer::FinishResult::IdenticalExisting(_)) => Ok(()),
                                    Err(e) => Err(e),
                                }
                            }
                            Receiving::Exchange(file) => {
                                match file.finish(&mut exchange_store, &sha256).await {
                                    Ok(exchange::FinishResult::Installed { path, conflict }) => {
                                        let from = if role == Role::Coordinator { Role::Cartographer } else { Role::Coordinator };
                                        svc.received_file(&path, from, conflict);
                                        Ok(())
                                    }
                                    Ok(exchange::FinishResult::Identical) => Ok(()),
                                    Err(e) => Err(e),
                                }
                            }
                        };
                        if let Err(e) = result {
                            let _ = send.send(Wire::Ack { success: false }).await;
                            return Outcome::Lost(e);
                        }
                        if let Err(e) = send.send(Wire::Ack { success: true }).await { return Outcome::Lost(e); }
                    }
                    Wire::Ack { success } => {
                        let Some(Outgoing::AwaitAck(stamp)) = outgoing.take() else {
                            return Outcome::Lost("Подтверждение без передачи".into());
                        };
                        if !success { return Outcome::Lost("Получатель не смог сохранить файл FoxySync".into()); }
                        sent.insert(stamp.path.clone(), stamp);
                    }
                    _ => return Outcome::Lost("Сообщение FoxySync недопустимо в текущем состоянии".into()),
                }
            }
            _ = heartbeats.tick() => {
                if last_seen.elapsed() > Duration::from_secs(15) {
                    return Outcome::Lost("Нет ответа партнёра более 15 секунд".into());
                }
                if let Err(e) = send.send(Wire::Ping).await { return Outcome::Lost(e); }
            }
            _ = file_scans.tick() => {
                let root = tracks.to_path_buf();
                let result = tokio::task::spawn_blocking(move || scan(&root)).await;
                let files = match result {
                    Ok(Ok(files)) => files,
                    Ok(Err(e)) => return Outcome::Lost(e),
                    Err(e) => return Outcome::Lost(format!("Ошибка проверки файлов: {e}")),
                };
                // Retain a path only after two consecutive identical 1 Hz scans.
                stable.retain(|p, _| files.contains_key(p));
                observed = files;
                for (path, stamp) in observed.iter() {
                    if stamp.channel == Channel::Tracks && (role != Role::Cartographer || stamp.size > transfer::MAX_GEO_FILE) { continue; }
                    if stamp.channel == Channel::Exchange
                        && (stamp.size > super::MAX_EXCHANGE_FILE || exchange_store.is_received_owned(stamp)) { continue; }
                    let was_stable = stable.get(path) == Some(stamp);
                    stable.insert(path.clone(), stamp.clone());
                    if was_stable && sent.get(path) != Some(stamp)
                        && !queue.iter().any(|entry| entry.path == *path)
                        && !matches!(&outgoing, Some(Outgoing::Offered(s)) | Some(Outgoing::Sending{stamp:s,..}) | Some(Outgoing::AwaitAck(s)) if s.path == *path) {
                        queue.push_back(stamp.clone());
                    }
                }
            }
            _ = tokio::task::yield_now(), if matches!(&outgoing, Some(Outgoing::Sending{..})) => {
                let Some(Outgoing::Sending { stamp, mut file, mut remaining, mut hash }) = outgoing.take() else { unreachable!() };
                let mut bytes = vec![0u8; (remaining as usize).min(CHUNK_SIZE)];
                let count = match file.read(&mut bytes).await {
                    Ok(n) if n > 0 => n,
                    Ok(_) => return Outcome::Lost("Исходный файл внезапно закончился".into()),
                    Err(e) => return Outcome::Lost(e.to_string()),
                };
                bytes.truncate(count);
                hash.update(&bytes);
                remaining -= count as u64;
                if let Err(e) = send.send(Wire::Chunk { data: bytes }).await { return Outcome::Lost(e); }
                if remaining > 0 {
                    outgoing = Some(Outgoing::Sending { stamp, file, remaining, hash });
                } else {
                    if !file_stamp_unchanged(tracks, &stamp) {
                        return Outcome::Lost("Исходный файл изменился во время передачи".into());
                    }
                    let digest = hash.finish();
                    if let Err(e) = send.send(Wire::End { sha256: digest.as_ref().to_vec() }).await {
                        return Outcome::Lost(e);
                    }
                    outgoing = Some(Outgoing::AwaitAck(stamp));
                }
            }
        }
    }
}

async fn run_coordinator(svc: &Arc<Service>, tracks: PathBuf) -> Result<(), String> {
    // Validate the identity before starting the listener; reload it before
    // each new connection so a freshly approved pin is used for retries.
    load_identity()?;
    let tcp = TcpListener::bind((Ipv4Addr::UNSPECIFIED, TCP_PORT)).await
        .map_err(|e| format!("Не удалось открыть TCP-порт {TCP_PORT}: {e}"))?;
    let udp = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, DISCOVERY_PORT)).await
        .map_err(|e| format!("Не удалось открыть UDP-порт {DISCOVERY_PORT}: {e}"))?;
    let mut stop = svc.shutdown.subscribe();
    let mut had_contact = false;
    let mut buf = [0u8; 256];
    loop {
        if *stop.borrow() { break; }
        let accepted = tokio::select! {
            _ = stop.changed() => break,
            ping = udp.recv_from(&mut buf) => {
                if let Ok((len, peer)) = ping {
                    if &buf[..len] == DISCOVER { let _ = udp.send_to(OFFER, peer).await; }
                }
                continue;
            }
            accepted = tcp.accept() => accepted,
        };
        match accepted {
            Ok((socket, _)) => {
                // Only one session at a time; the listener stays bound.
                let identity = load_identity()?;
                trace("coordinator: accepted a new TCP connection");
                match session(svc, socket, Role::Coordinator, &identity, &tracks).await {
                    Outcome::Stopped => break,
                    Outcome::RemoteGoodbye => {
                        trace("coordinator: remote Goodbye; keep listener open");
                        had_contact = true;
                        svc.peer_left(Role::Coordinator);
                        // Keep TCP/UDP listeners bound for the partner's next Start.
                        continue;
                    }
                    Outcome::Lost(e) => {
                        trace(&format!("coordinator: session lost: {e}"));
                        if svc.snapshot().phase == Phase::Connected { had_contact = true; }
                        svc.status(if had_contact { Phase::Lost } else { Phase::Waiting }, Some(e), None);
                    }
                }
            }
            Err(e) => return Err(format!("Ошибка ожидания ОК: {e}")),
        }
    }
    Ok(())
}

async fn discover_peer() -> Option<IpAddr> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await.ok()?;
    socket.set_broadcast(true).ok()?;
    socket.send_to(DISCOVER, (Ipv4Addr::BROADCAST, DISCOVERY_PORT)).await.ok()?;
    let mut buf = [0u8; 256];
    let (size, peer) = timeout(Duration::from_millis(800), socket.recv_from(&mut buf)).await.ok()?.ok()?;
    (&buf[..size] == OFFER).then_some(peer.ip())
}

async fn run_cartographer(svc: &Arc<Service>, manual_ip: String, tracks: PathBuf) -> Result<(), String> {
    load_identity()?;
    let manual = if manual_ip.trim().is_empty() { None } else {
        Some(manual_ip.trim().parse::<IpAddr>()
            .map_err(|_| "Некорректный IP Координатора (требуется IPv4/IPv6)".to_owned())?)
    };
    let mut stop = svc.shutdown.subscribe();
    let mut had_contact = false;
    let mut partner_stopped = false;
    loop {
        if *stop.borrow() { break; }
        let ip = if let Some(ip) = manual { Some(ip) } else {
            tokio::select! {
                _ = stop.changed() => break,
                ip = discover_peer() => ip,
            }
        };
        if let Some(ip) = ip {
            let addr = SocketAddr::new(ip, TCP_PORT);
            let attempt = tokio::select! {
                _ = stop.changed() => break,
                attempt = timeout(Duration::from_secs(3), TcpStream::connect(addr)) => attempt,
            };
            match attempt {
                Ok(Ok(stream)) => {
                    let identity = load_identity()?;
                    match session(svc, stream, Role::Cartographer, &identity, &tracks).await {
                        Outcome::Stopped => break,
                        Outcome::RemoteGoodbye => {
                            trace("cartographer: remote Goodbye; continue reconnection attempts");
                            had_contact = true;
                            partner_stopped = true;
                            svc.peer_left(Role::Cartographer);
                            // Continue retries, but retain the useful "Коорд вышел" notice.
                        }
                        Outcome::Lost(e) => {
                            trace(&format!("cartographer: session lost: {e}"));
                            if svc.snapshot().phase == Phase::Connected { had_contact = true; }
                            partner_stopped = false;
                            svc.status(if had_contact { Phase::Lost } else { Phase::Waiting }, Some(e), None);
                        }
                    }
                }
                Ok(Err(e)) => if !partner_stopped {
                    svc.status(if had_contact { Phase::Lost } else { Phase::Waiting },
                        Some(format!("Не удаётся подключиться к {addr}: {e}")), None);
                },
                Err(_) => if !partner_stopped {
                    svc.status(if had_contact { Phase::Lost } else { Phase::Waiting },
                        Some("Координатор не отвечает".into()), None);
                },
            }
        }
        tokio::select! {
            _ = stop.changed() => break,
            _ = tokio::time::sleep(Duration::from_secs(2)) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinct_signed_hello_payloads() {
        let role = Role::Coordinator;
        assert_ne!(hello_signed_bytes(role, &[1;32], &[2;32], &[3;32]),
                   hello_signed_bytes(Role::Cartographer, &[1;32], &[2;32], &[3;32]));
        assert_ne!(hello_signed_bytes(role, &[1;32], &[2;32], &[3;32]),
                   hello_signed_bytes(role, &[1;32], &[3;32], &[3;32]));
    }

    #[test]
    fn frame_size_guard_and_phase_defaults() {
        assert_eq!(Service::new().snapshot().phase, Phase::Waiting);
        assert_eq!(MAX_FRAME, 96 * 1024);
    }

    #[tokio::test]
    async fn encrypted_loopback_uses_same_pairing_code_and_correct_key_direction() {
        fn make_identity() -> Identity {
            let rng = rand::SystemRandom::new();
            let data = signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
            Identity { key: signature::Ed25519KeyPair::from_pkcs8(data.as_ref()).unwrap(), pinned_peer: None }
        }
        let server_identity = make_identity();
        let client_identity = make_identity();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            let (link, _, code) = handshake(socket, Role::Coordinator, &server_identity).await.unwrap();
            let (mut sender, mut receiver) = link.split();
            assert_eq!(receiver.recv().await.unwrap(), Wire::Ping);
            sender.send(Wire::Pong).await.unwrap();
            code
        });
        let socket = TcpStream::connect(addr).await.unwrap();
        let (link, _, code) = handshake(socket, Role::Cartographer, &client_identity).await.unwrap();
        let (mut sender, mut receiver) = link.split();
        sender.send(Wire::Ping).await.unwrap();
        assert_eq!(receiver.recv().await.unwrap(), Wire::Pong);
        assert_eq!(server.await.unwrap(), code);
    }

    #[tokio::test]
    async fn two_way_exchange_moves_files_once_and_keeps_originals() {
        // Real TCP, signed handshake and AES-GCM, two *separate* directories.
        let rng = rand::SystemRandom::new();
        let a = signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let b = signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let a = signature::Ed25519KeyPair::from_pkcs8(a.as_ref()).unwrap();
        let b = signature::Ed25519KeyPair::from_pkcs8(b.as_ref()).unwrap();
        let a_public = a.public_key().as_ref().to_vec();
        let b_public = b.public_key().as_ref().to_vec();
        let coord_key = Identity { key: a, pinned_peer: Some(b_public) };
        let ok_key = Identity { key: b, pinned_peer: Some(a_public) };
        let coord_root = std::env::temp_dir().join(format!("foxysync-v5-c-{}", exchange_test_nonce()));
        let ok_root = std::env::temp_dir().join(format!("foxysync-v5-o-{}", exchange_test_nonce()));
        std::fs::create_dir_all(coord_root.join("2OK")).unwrap();
        std::fs::create_dir_all(ok_root.join("2OK")).unwrap();
        std::fs::write(coord_root.join("2OK/order.txt"), b"from coordinator").unwrap();
        std::fs::write(ok_root.join("2OK/report.jpg"), b"from cartographer").unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let coord_service = Service::new();
        let ok_service = Service::new();
        let cs = coord_service.clone();
        let croot = coord_root.clone();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            session(&cs, socket, Role::Coordinator, &coord_key, &croot).await
        });
        let socket = TcpStream::connect(addr).await.unwrap();
        let os = ok_service.clone();
        let oroot = ok_root.clone();
        let client = tokio::spawn(async move {
            session(&os, socket, Role::Cartographer, &ok_key, &oroot).await
        });
        timeout(Duration::from_secs(12), async {
            loop {
                if std::fs::read(ok_root.join("2OK/order.txt")).ok().as_deref()
                    == Some(b"from coordinator".as_slice())
                    && std::fs::read(coord_root.join("2OK/report.jpg")).ok().as_deref()
                    == Some(b"from cartographer".as_slice()) {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await.unwrap();
        // The freshly received files must not be sent back as a second copy.
        tokio::time::sleep(Duration::from_secs(3)).await;
        assert_eq!(coord_service.snapshot().received_seq, 1);
        assert_eq!(ok_service.snapshot().received_seq, 1);
        assert!(!coord_root.join("2OK/order_fromOK.txt").exists());
        assert!(!ok_root.join("2OK/report_fromCoord.jpg").exists());
        ok_service.stop();
        assert!(matches!(timeout(Duration::from_secs(8), client).await.unwrap().unwrap(), Outcome::Stopped));
        assert!(matches!(timeout(Duration::from_secs(8), server).await.unwrap().unwrap(), Outcome::RemoteGoodbye));
        std::fs::remove_dir_all(coord_root).unwrap();
        std::fs::remove_dir_all(ok_root).unwrap();
    }

    fn exchange_test_nonce() -> String {
        let mut bytes = [0u8; 8];
        rand::SystemRandom::new().fill(&mut bytes).unwrap();
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[tokio::test]
    async fn repeated_goodbye_preserves_active_partner_and_accepts_reconnection() {
        // Both directions use real signed handshakes and encrypted frames on
        // loopback. Peer public keys are pre-pinned to avoid global config.
        let rng = rand::SystemRandom::new();
        let a = signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let b = signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let a = signature::Ed25519KeyPair::from_pkcs8(a.as_ref()).unwrap();
        let b = signature::Ed25519KeyPair::from_pkcs8(b.as_ref()).unwrap();
        let a_public = a.public_key().as_ref().to_vec();
        let b_public = b.public_key().as_ref().to_vec();
        let coord_identity = Identity { key: a, pinned_peer: Some(b_public) };
        let ok_identity = Arc::new(Identity { key: b, pinned_peer: Some(a_public) });
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let coordinator = Service::new();
        let coordinator_worker = coordinator.clone();
        let tracks = std::env::temp_dir().join(format!("foxysync-test-reconnect-{}-{}",
            std::process::id(), std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir(&tracks).unwrap();
        let server_tracks = tracks.clone();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let (tcp, _) = timeout(Duration::from_secs(8), listener.accept()).await.unwrap().unwrap();
                let outcome = timeout(Duration::from_secs(8), session(
                    &coordinator_worker, tcp, Role::Coordinator, &coord_identity, &server_tracks
                )).await.unwrap();
                assert!(matches!(&outcome, Outcome::RemoteGoodbye), "unexpected server outcome: {outcome:?}");
                coordinator_worker.peer_left(Role::Coordinator);
                assert_eq!(coordinator_worker.snapshot().phase, Phase::Waiting);
                assert!(!*coordinator_worker.shutdown.borrow());
            }
        });
        for _ in 0..2 {
            let ok = Service::new();
            let ok_worker = ok.clone();
            let ok_identity = ok_identity.clone();
            let tcp = TcpStream::connect(addr).await.unwrap();
            let client_tracks = tracks.clone();
            let client = tokio::spawn(async move {
                session(&ok_worker, tcp, Role::Cartographer, &ok_identity, &client_tracks).await
            });
            timeout(Duration::from_secs(6), async {
                while ok.snapshot().phase != Phase::Connected {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            ok.stop();
            let outcome = timeout(Duration::from_secs(8), client).await.unwrap().unwrap();
            assert!(matches!(&outcome, Outcome::Stopped), "unexpected client outcome: {outcome:?}");
        }
        timeout(Duration::from_secs(8), server).await.unwrap().unwrap();
        std::fs::remove_dir_all(&tracks).unwrap();
    }

    #[tokio::test]
    async fn coordinator_goodbye_keeps_cartographer_ready_for_next_start() {
        let rng = rand::SystemRandom::new();
        let a = signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let b = signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let a = signature::Ed25519KeyPair::from_pkcs8(a.as_ref()).unwrap();
        let b = signature::Ed25519KeyPair::from_pkcs8(b.as_ref()).unwrap();
        let b_public = b.public_key().as_ref().to_vec();
        let a_public = a.public_key().as_ref().to_vec();
        let coordinator_identity = Arc::new(Identity { key: a, pinned_peer: Some(b_public) });
        let cartographer_identity = Identity { key: b, pinned_peer: Some(a_public) };
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let ok = Service::new();
        let tracks = std::env::temp_dir().join(format!("foxysync-coord-reconnect-{}-{}",
            std::process::id(), std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir(&tracks).unwrap();
        let server_tracks = tracks.clone();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let svc = Service::new();
                let worker = svc.clone();
                let identity = coordinator_identity.clone();
                let (tcp, _) = timeout(Duration::from_secs(8), listener.accept()).await.unwrap().unwrap();
                let one_tracks = server_tracks.clone();
                let connection = tokio::spawn(async move {
                    session(&worker, tcp, Role::Coordinator, &identity, &one_tracks).await
                });
                timeout(Duration::from_secs(6), async {
                    while svc.snapshot().phase != Phase::Connected {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                }).await.unwrap();
                svc.stop();
                let outcome = timeout(Duration::from_secs(8), connection).await.unwrap().unwrap();
                assert!(matches!(&outcome, Outcome::Stopped), "server outcome: {outcome:?}");
            }
        });
        for _ in 0..2 {
            let tcp = timeout(Duration::from_secs(8), TcpStream::connect(addr)).await.unwrap().unwrap();
            let outcome = timeout(Duration::from_secs(8), session(
                &ok, tcp, Role::Cartographer, &cartographer_identity, &tracks
            )).await.unwrap();
            assert!(matches!(&outcome, Outcome::RemoteGoodbye), "cartographer outcome: {outcome:?}");
            ok.peer_left(Role::Cartographer);
            assert_eq!(ok.snapshot().phase, Phase::Waiting);
            assert!(!*ok.shutdown.borrow());
        }
        timeout(Duration::from_secs(8), server).await.unwrap().unwrap();
        std::fs::remove_dir_all(&tracks).unwrap();
    }
}
