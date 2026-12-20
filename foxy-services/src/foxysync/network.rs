//! Shared FoxySync authenticated LAN transport (existing v4 protocol).
//! Includes one-way geodata and two-way 2OK transfer, but no GUI or editor.
//! The caller owns the profile directory and chooses when to run the service.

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

use super::{Channel, FileStamp, Phase, Role, scan_geodata, scan_exchange, transfer, exchange};

pub const TCP_PORT: u16 = 40721;
pub const DISCOVERY_PORT: u16 = 40722;
const DISCOVER: &[u8] = b"FOXY_SYNC_V4_DISCOVER";
const OFFER: &[u8] = b"FOXY_SYNC_V4_COORDINATOR";
const HELLO_PROTOCOL: &str = "FoxySync-v4";
const HELLO_CONTEXT: &[u8] = b"FoxySync-v4-signed-hello-pairing";
const MAX_FRAME: usize = 96 * 1024;
const CHUNK_SIZE: usize = 8192;
const EXCHANGE_RETRY: Duration = Duration::from_secs(10);

#[derive(Debug, Clone)]
pub struct Snapshot {
    pub phase: Phase,
    pub coordinator_started: bool,
    pub message: Option<String>,
    pub code: Option<String>,
    pub peer_left: bool,
    pub received_seq: u64,
    pub last_event: Option<String>,
    pub recent_events: Vec<(u64, String)>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self { phase: Phase::Waiting, coordinator_started: false, message: None, code: None,
            peer_left: false, received_seq: 0, last_event: None, recent_events: Vec::new() }
    }
}

pub struct Service {
    identity_dir: PathBuf,
    state: Mutex<Snapshot>,
    shutdown: watch::Sender<bool>,
    approve: watch::Sender<bool>,
    storage: Option<Arc<dyn super::Storage>>,
}

impl Service {
    /// The caller supplies its own profile directory (not a kit or session).
    /// A new service does not touch the disk or start any network activity.
    /// Do not run multiple services against the same profile concurrently.
    pub fn new(identity_dir: PathBuf) -> Arc<Self> {
        Self::with_storage(identity_dir, None)
    }

    pub fn with_storage(identity_dir: PathBuf, storage: Option<Arc<dyn super::Storage>>) -> Arc<Self> {
        let (shutdown, _) = watch::channel(false);
        let (approve, _) = watch::channel(false);
        Arc::new(Self { identity_dir, state: Mutex::new(Snapshot::default()), shutdown, approve, storage })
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
        self.notice(format!("FoxySync: файл {} не передан: получатель отклонил файл (причина в журнале получателя)", path.display()));
    }

    pub fn confirm_pairing(&self) {
        if let Some(code) = self.snapshot().code {
            self.confirm_displayed_code(&code);
        }
    }

    /// A delayed UI action must not approve a subsequent handshake.
    pub fn confirm_displayed_code(&self, displayed: &str) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.phase != Phase::Pairing || state.code.as_deref() != Some(displayed)
            || *self.shutdown.borrow() { return false; }
        self.approve.send_replace(true);
        true
    }

    pub fn stop(&self) {
        trace("local Stop requested");
        let _state = self.state.lock().unwrap_or_else(|e| e.into_inner());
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

// The legacy filenames, key encoding and peer-pin JSON are unchanged.
fn identity_path(directory: &Path) -> PathBuf { directory.join("foxysync_identity_v2.key") }
fn pin_path(directory: &Path) -> PathBuf { directory.join("foxysync_peer_v2.json") }

pub fn has_peer(directory: &Path) -> bool { pin_path(directory).exists() }

/// The private identity survives an explicit unpair; only trusted-peer pin is removed.
/// Can be called only while the UI service is off.
pub fn forget_peer(directory: &Path) -> Result<(), String> {
    match fs::remove_file(pin_path(directory)) {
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

fn load_identity(directory: &Path) -> Result<Identity, String> {
    fs::create_dir_all(directory).map_err(|e| format!("Папка FoxySync: {e}"))?;
    let path = identity_path(directory);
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
    let pinned_peer = match fs::read(pin_path(directory)) {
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

fn save_pin(directory: &Path, peer: &[u8]) -> Result<(), String> {
    if peer.len() != 32 { return Err("Неверная длина ключа партнёра".into()); }
    if let Ok(existing) = fs::read(pin_path(directory)) {
        let pin: PeerPin = serde_json::from_slice(&existing)
            .map_err(|_| "Повреждена привязка; сохранение отменено".to_owned())?;
        if pin.public_key == peer { return Ok(()); }
        return Err("Компьютер уже привязан к другому партнёру".into());
    }
    fs::create_dir_all(directory).map_err(|e| e.to_string())?;
    let data = serde_json::to_vec(&PeerPin { public_key: peer.to_vec() })
        .map_err(|e| e.to_string())?;
    // Never automatically overwrite an existing peer identity.
    create_private_file(&pin_path(directory), &data)
}

#[derive(Debug, Serialize, Deserialize)]
struct Hello {
    protocol: String,
    role: Role,
    identity: Vec<u8>,
    ephemeral: Vec<u8>,
    nonce: Vec<u8>,
    needs_confirmation: bool,
    signature: Vec<u8>,
}

fn hello_signed_bytes(role: Role, identity: &[u8], eph: &[u8], nonce: &[u8],
    needs_confirmation: bool) -> Vec<u8> {
    let mut out = HELLO_CONTEXT.to_vec();
    out.extend_from_slice(role.as_config().as_bytes());
    out.extend_from_slice(identity);
    out.extend_from_slice(eph);
    out.extend_from_slice(nonce);
    out.push(u8::from(needs_confirmation));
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
    -> Result<(SecureChannel, Vec<u8>, String, bool), String> {
    let rng = rand::SystemRandom::new();
    let secret = agreement::EphemeralPrivateKey::generate(&agreement::X25519, &rng)
        .map_err(|_| "Не удалось создать одноразовый ключ".to_owned())?;
    let eph = secret.compute_public_key().map_err(|_| "Неверный одноразовый ключ".to_owned())?;
    let mut rnd = [0u8; 32];
    rng.fill(&mut rnd).map_err(|_| "Не удалось получить случайные данные".to_owned())?;
    let identity_public = identity.key.public_key().as_ref().to_vec();
    let needs_confirmation = identity.pinned_peer.is_none();
    let signed = hello_signed_bytes(role, &identity_public, eph.as_ref(), &rnd, needs_confirmation);
    let my_hello = Hello {
        protocol: HELLO_PROTOCOL.into(), role, identity: identity_public,
        ephemeral: eph.as_ref().to_vec(), nonce: rnd.to_vec(), needs_confirmation,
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
    let peer: Hello = serde_json::from_slice(&peer_json)
        .map_err(|_| "Неверный или несовместимый ответ партнёра FoxySync; проверьте версии на обоих компьютерах".to_owned())?;
    if peer.protocol != HELLO_PROTOCOL {
        return Err("Несовместимая версия FoxySync; обновите программу на обоих компьютерах".into());
    }
    if peer.role == role
        || peer.identity == my_hello.identity
        || peer.identity.len() != 32 || peer.ephemeral.len() != 32
        || peer.nonce.len() != 32 || peer.signature.len() != 64 {
        return Err("Несовместимый участник FoxySync".into());
    }
    if identity.pinned_peer.as_ref().is_some_and(|p| p != &peer.identity) {
        return Err("Отклонён компьютер с чужим ключом: привязка FoxySync не совпадает".into());
    }
    let signed = hello_signed_bytes(peer.role, &peer.identity, &peer.ephemeral, &peer.nonce, peer.needs_confirmation);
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
    // A reset on either computer requires fresh, explicit approval on both.
    // The flag is signed and bound into the key transcript; a remote reset
    // never overrides the pinned-peer check above.
    let confirm_both = needs_confirmation || peer.needs_confirmation;
    Ok((SecureChannel { stream, tx, rx, sent: 0, received: 0 }, peer.identity, sas, confirm_both))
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

// Wire paths use '/' on every OS. Accept the old Windows spelling as well,
// but validate each component before constructing a native PathBuf.
fn wire_component_valid(part: &str) -> bool {
    !part.is_empty() && part != "." && part != ".."
        && !part.contains(['/', '\\', ':', '\0'])
        && !part.ends_with(['.', ' '])
}

fn encode_wire_path(path: &Path) -> Option<String> {
    let parts = path.components().map(|component| {
        let std::path::Component::Normal(name) = component else { return None; };
        let name = name.to_str()?;
        wire_component_valid(name).then_some(name)
    }).collect::<Option<Vec<_>>>()?;
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn decode_wire_path(path: &str) -> Option<PathBuf> {
    let mut relative = PathBuf::new();
    for part in path.split(['/', '\\']) {
        if !wire_component_valid(part) { return None; }
        relative.push(part);
    }
    super::safe_relative(&relative).then_some(relative)
}

fn report_incoming_rejection(svc: &Service, path: &str, reason: &str) {
    let message = format!("FoxySync: входящий файл {path:?} не принят: {reason}");
    trace(&message);
    // Avoid flooding the visible log on automatic retries of the same offer.
    if svc.snapshot().last_event.as_deref() != Some(message.as_str()) {
        svc.notice(message);
    }
}

fn file_stamp_unchanged(tracks: &Path, stamp: &FileStamp) -> bool {
    let Ok(meta) = fs::symlink_metadata(tracks.join(&stamp.path)) else { return false; };
    if !meta.is_file() || meta.file_type().is_symlink() || meta.len() != stamp.size { return false; }
    meta.modified().ok().and_then(|v| v.duration_since(std::time::UNIX_EPOCH).ok())
        .is_some_and(|v| v.as_nanos() == stamp.modified_ns)
}

fn remember_exchange_rejection(svc: &Service,
    rejected: &mut BTreeMap<PathBuf, (FileStamp, Instant)>, stamp: FileStamp) {
    if !rejected.get(&stamp.path).is_some_and(|(previous, _)| previous == &stamp) {
        svc.rejected_file(&stamp.path);
    }
    rejected.insert(stamp.path.clone(), (stamp, Instant::now()));
}

// Keep the approval barrier separate from pin persistence and file transfer.
// This also permits loopback tests without touching the user's real pins.
async fn await_pair_confirmation(svc: &Service, send: &mut SecureSender,
    wire_rx: &mut mpsc::Receiver<Result<Wire, String>>, stop: &mut watch::Receiver<bool>,
    code: String, confirm_both: bool) -> Result<(), Outcome> {
    {
        // Reset approval and publish the next code under the same lock.
        let mut state = svc.state.lock().unwrap_or_else(|e| e.into_inner());
        svc.approve.send_replace(!confirm_both);
        state.phase = if confirm_both { Phase::Pairing } else { Phase::Waiting };
        state.message = if confirm_both { Some("Сверьте код на обеих машинах и подтвердите совпадение".into()) }
            else { Some("Проверка партнёра…".into()) };
        state.code = confirm_both.then_some(code);
        if confirm_both { state.peer_left = false; }
    }
    let mut local_ok_sent = false;
    let mut remote_ok = false;
    let mut approve = svc.approve.subscribe();
    let expires = tokio::time::sleep(Duration::from_secs(180));
    tokio::pin!(expires);
    loop {
        if *stop.borrow() { return Err(send_local_goodbye(send, wire_rx).await); }
        if *approve.borrow() && !local_ok_sent {
            if let Err(e) = send.send(Wire::PairReady).await { return Err(Outcome::Lost(e)); }
            local_ok_sent = true;
        }
        if local_ok_sent && remote_ok { break; }
        tokio::select! {
            _ = &mut expires => return Err(Outcome::Lost("Время подтверждения пары истекло".into())),
            _ = stop.changed() => {},
            _ = approve.changed() => {},
            message = wire_rx.recv() => match message {
                Some(Ok(Wire::PairReady)) => remote_ok = true,
                Some(Ok(Wire::Goodbye)) => return Err(receive_remote_goodbye(send, wire_rx).await),
                Some(Ok(_)) => return Err(Outcome::Lost("Неверный порядок сообщений FoxySync".into())),
                Some(Err(e)) => return Err(Outcome::Lost(e)),
                None => return Err(Outcome::Lost("Разрыв канала чтения FoxySync".into())),
            }
        }
    }
    Ok(())
}

/// The mirror may have changed outside the network loop. Never acknowledge
/// an already-current receipt without verifying the public document.
fn current_on_storage(svc: &Service, local: Option<&Path>, channel: Channel) -> Result<bool, String> {
    let Some(local) = local else { return Ok(false); };
    let Some(storage) = svc.storage.as_deref() else { return Ok(true); };
    if storage.matches_public(local)? { return Ok(true); }
    storage.refresh(channel)?;
    Ok(false)
}

async fn session(svc: &Arc<Service>, tcp: TcpStream, role: Role,
    identity: &Identity, tracks: &Path) -> Outcome {
    let mut stop = svc.shutdown.subscribe();
    let (link, peer_key, code, confirm_both) = match tokio::select! {
        _ = stop.changed() => return Outcome::Stopped,
        result = timeout(Duration::from_secs(8), handshake(tcp, role, identity)) => result,
    } {
        Ok(Ok(value)) => value,
        Ok(Err(message)) => return Outcome::Lost(message),
        Err(_) => return Outcome::Lost("Превышено время установления защищённого соединения".into()),
    };
    let (mut send, read) = link.split();
    let (_reader_guard, mut wire_rx) = start_reader(read);
    if let Err(outcome) = await_pair_confirmation(svc, &mut send, &mut wire_rx, &mut stop, code, confirm_both).await {
        return outcome;
    }
    if identity.pinned_peer.is_none() {
        if let Err(e) = save_pin(&svc.identity_dir, &peer_key) { return Outcome::Lost(e); }
    }
    svc.status(Phase::Connected, Some("Есть контакт".into()), None);

    if let Some(storage) = svc.storage.clone() {
        let result = tokio::task::spawn_blocking(move || storage.refresh(Channel::Tracks)).await;
        match result {
            Ok(Ok(())) => {},
            Ok(Err(e)) => return Outcome::Lost(e),
            Err(e) => return Outcome::Lost(e.to_string()),
        }
    }

    let mut store = if role == Role::Coordinator {
        match transfer::Store::load(tracks.to_path_buf()) {
            Ok(store) => Some(store), Err(e) => return Outcome::Lost(e),
        }
    } else { None };
    // Tracks are received only by Coordinator. 2OK is received on both sides.
    let mut exchange_store: Option<exchange::Store> = None;
    let mut exchange_error: Option<String> = None;
    // Rejected exchange files are retried, rather than marked as sent for
    // the whole connection. Keep notices once per unchanged file.
    let mut exchange_rejected = BTreeMap::<PathBuf, (FileStamp, Instant)>::new();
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
            // Operational geodata has priority over queued attachments.
            while !queue.is_empty() {
                let index = queue.iter().position(|s| s.channel == Channel::Tracks).unwrap_or(0);
                let next = queue.remove(index).unwrap();
                if observed.get(&next.path) != Some(&next) || sent.get(&next.path) == Some(&next) { continue; }
                if next.channel == Channel::Exchange {
                    if exchange_error.is_some() || exchange_store.as_ref()
                        .is_none_or(|store| store.is_received_owned(&next)) { continue; }
                }
                let Some(path) = encode_wire_path(&next.path) else {
                    svc.notice(format!("FoxySync: исходящий файл {:?} не передан: имя несовместимо с форматом путей FoxySync", next.path));
                    sent.insert(next.path.clone(), next);
                    continue;
                };
                if let Err(e) = send.send(Wire::Offer {
                    channel: next.channel, path,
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
                        let Some(rel) = decode_wire_path(&path) else {
                            report_incoming_rejection(svc, &path, "Недопустимый относительный путь");
                            if let Err(e) = send.send(Wire::Decision { send: false, rejected: true }).await { return Outcome::Lost(e); }
                            continue;
                        };
                        let offer = FileStamp { path: rel.clone(), channel, size, modified_ns };
                        let rejection = if super::classify(&rel) != Some(channel) {
                            Some("Недопустимый путь или расширение файла для этого канала")
                        } else {
                            match channel {
                                Channel::Tracks if role != Role::Coordinator => Some("Треки вне 2OK может принимать только Координатор"),
                                Channel::Tracks if size > transfer::MAX_GEO_FILE => Some("Превышен допустимый размер геоданных"),
                                Channel::Exchange if size > super::MAX_EXCHANGE_FILE => Some("Превышен допустимый размер файла 2OK"),
                                _ => None,
                            }
                        };
                        if let Some(reason) = rejection {
                            report_incoming_rejection(svc, &path, reason);
                            if let Err(e) = send.send(Wire::Decision { send: false, rejected: true }).await { return Outcome::Lost(e); }
                            continue;
                        }
                        let needed = match channel {
                            Channel::Tracks => {
                                let Some(store) = store.as_ref() else { return Outcome::Lost("Нет хранилища треков".into()); };
                                match current_on_storage(svc, store.current_local(&offer), Channel::Tracks) {
                                    Ok(current) => !current,
                                    Err(e) => return Outcome::Lost(e),
                                }
                            }
                            Channel::Exchange => {
                                let check = match (&exchange_error, exchange_store.as_ref()) {
                                    (Some(e), _) => Err(e.clone()),
                                    (None, Some(store)) => store.may_offer(&offer).and_then(|allowed| {
                                        if allowed {
                                            current_on_storage(svc, store.current_local(&offer), Channel::Exchange)
                                                .map(|current| !current)
                                        } else { Err("Превышен лимит 2OK".into()) }
                                    }),
                                    (None, None) => Err("Хранилище 2OK ещё недоступно".into()),
                                };
                                match check {
                                    Ok(needed) => needed,
                                    Err(e) => {
                                        report_incoming_rejection(svc, &path, &e);
                                        if let Err(e) = send.send(Wire::Decision { send: false, rejected: true }).await { return Outcome::Lost(e); }
                                        continue;
                                    }
                                }
                            }
                        };
                        if needed {
                            let started = match channel {
                                Channel::Tracks => {
                                    let Some(store) = store.as_ref() else { return Outcome::Lost("Нет хранилища".into()); };
                                    store.start(&offer).await.map(Receiving::Tracks)
                                }
                                Channel::Exchange => match exchange_store.as_ref() {
                                    Some(store) => store.start(&offer).await.map(Receiving::Exchange),
                                    None => Err("Хранилище 2OK недоступно".into()),
                                },
                            };
                            match started {
                                Ok(value) => incoming = Some(value),
                                Err(e) if channel == Channel::Exchange => {
                                    report_incoming_rejection(svc, &path, &e);
                                    if let Err(e) = send.send(Wire::Decision { send: false, rejected: true }).await { return Outcome::Lost(e); }
                                    continue;
                                }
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
                            if rejected && stamp.channel == Channel::Exchange {
                                remember_exchange_rejection(svc, &mut exchange_rejected, stamp);
                            } else {
                                if rejected { svc.rejected_file(&stamp.path); }
                                exchange_rejected.remove(&stamp.path);
                                sent.insert(stamp.path.clone(), stamp);
                            }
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
                        let is_exchange = matches!(&file, Receiving::Exchange(_));
                        let result = match file {
                            Receiving::Tracks(file) => {
                                let Some(store) = store.as_mut() else { return Outcome::Lost("Нет хранилища треков".into()); };
                                match file.finish_with(store, &sha256, svc.storage.as_deref()).await {
                                    Ok(transfer::FinishResult::Installed(path)) => {
                                        svc.received_file(&path, Role::Cartographer, false);
                                        Ok(())
                                    }
                                    Ok(transfer::FinishResult::IdenticalExisting(_)) => Ok(()),
                                    Err(e) => Err(e),
                                }
                            }
                            Receiving::Exchange(file) => {
                                // The store stays loaded throughout an accepted transfer.
                                let Some(store) = exchange_store.as_mut() else { return Outcome::Lost("Нет хранилища 2OK".into()); };
                                match file.finish_with(store, &sha256, svc.storage.as_deref()).await {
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
                            if let Err(wire_error) = send.send(Wire::Ack { success: false }).await { return Outcome::Lost(wire_error); }
                            if is_exchange {
                                svc.notice(format!("FoxySync: файл 2OK не принят: {e}"));
                                continue;
                            }
                            return Outcome::Lost(e);
                        }
                        if let Err(e) = send.send(Wire::Ack { success: true }).await { return Outcome::Lost(e); }
                    }
                    Wire::Ack { success } => {
                        let Some(Outgoing::AwaitAck(stamp)) = outgoing.take() else {
                            return Outcome::Lost("Подтверждение без передачи".into());
                        };
                        if !success {
                            if stamp.channel == Channel::Exchange {
                                remember_exchange_rejection(svc, &mut exchange_rejected, stamp);
                                continue;
                            }
                            return Outcome::Lost("Получатель не смог сохранить файл FoxySync".into());
                        }
                        exchange_rejected.remove(&stamp.path);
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
                let storage = svc.storage.clone();
                let result = tokio::task::spawn_blocking(move || {
                    if let Some(storage) = storage { storage.refresh(Channel::Tracks)?; }
                    scan_geodata(&root)
                }).await;
                let mut files = match result {
                    Ok(Ok(files)) => files,
                    Ok(Err(e)) => return Outcome::Lost(e),
                    Err(e) => return Outcome::Lost(format!("Ошибка проверки геоданных: {e}")),
                };
                let root = tracks.to_path_buf();
                let storage = svc.storage.clone();
                let exchange_result = tokio::task::spawn_blocking(move || {
                    if let Some(storage) = storage { storage.refresh(Channel::Exchange)?; }
                    scan_exchange(&root)
                }).await;
                let exchange_result = match exchange_result {
                    Ok(result) => result,
                    Err(e) => Err(format!("Ошибка проверки 2OK: {e}")),
                };
                // A failed 2OK scan must not invalidate the geodata manifest,
                // the authenticated connection or the already loaded ledger.
                let exchange_result = exchange_result.and_then(|entries| {
                    if exchange_store.is_none() {
                        exchange_store = Some(exchange::Store::load(tracks.to_path_buf(), role)?);
                    }
                    Ok(entries)
                });
                match exchange_result {
                    Ok(entries) => {
                        if exchange_error.take().is_some() {
                            svc.notice("FoxySync: обмен 2OK возобновлён".into());
                        }
                        files.extend(entries);
                    }
                    Err(e) => {
                        if exchange_error.is_none() {
                            svc.notice(format!("FoxySync: обмен 2OK приостановлен: {e}"));
                        }
                        exchange_error = Some(e);
                        queue.retain(|entry| entry.channel != Channel::Exchange);
                    }
                }
                exchange_rejected.retain(|path, (stamp, _)| {
                    exchange_error.is_some() || files.get(path) == Some(stamp)
                });
                // Retain a path only after two consecutive identical 1 Hz scans.
                stable.retain(|p, _| files.contains_key(p));
                observed = files;
                for (path, stamp) in observed.iter() {
                    if stamp.channel == Channel::Tracks && (role != Role::Cartographer || stamp.size > transfer::MAX_GEO_FILE) { continue; }
                    if stamp.channel == Channel::Exchange
                        && (stamp.size > super::MAX_EXCHANGE_FILE || exchange_store.as_ref()
                            .is_none_or(|store| store.is_received_owned(stamp))) { continue; }
                    let was_stable = stable.get(path) == Some(stamp);
                    stable.insert(path.clone(), stamp.clone());
                    if was_stable && sent.get(path) != Some(stamp)
                        && !exchange_rejected.get(path).is_some_and(|(previous, when)|
                            previous == stamp && when.elapsed() < EXCHANGE_RETRY)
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
    load_identity(&svc.identity_dir)?;
    // The opt-in two-client test must never expose its fixture to the LAN.
    let bind = if cfg!(test) { Ipv4Addr::LOCALHOST } else { Ipv4Addr::UNSPECIFIED };
    let tcp = TcpListener::bind((bind, TCP_PORT)).await
        .map_err(|e| format!("Не удалось открыть TCP-порт {TCP_PORT}: {e}"))?;
    let udp = UdpSocket::bind((bind, DISCOVERY_PORT)).await
        .map_err(|e| format!("Не удалось открыть UDP-порт {DISCOVERY_PORT}: {e}"))?;
    trace(&format!("coordinator: UDP listening on {bind}:{DISCOVERY_PORT}"));
    {
        let mut state = svc.state.lock().unwrap_or_else(|e| e.into_inner());
        if *svc.shutdown.borrow() { return Ok(()); }
        state.coordinator_started = true;
    }
    let mut stop = svc.shutdown.subscribe();
    let mut had_contact = false;
    let mut buf = [0u8; 256];
    loop {
        if *stop.borrow() { break; }
        let accepted = tokio::select! {
            _ = stop.changed() => break,
            ping = udp.recv_from(&mut buf) => {
                match ping {
                    Ok((len, peer)) if &buf[..len] == DISCOVER => {
                        trace(&format!("coordinator: UDP discovery from {peer}"));
                        match udp.send_to(OFFER, peer).await {
                            Ok(_) => trace(&format!("coordinator: UDP offer sent to {peer}")),
                            Err(e) => trace(&format!("coordinator: UDP offer to {peer} failed: {e}")),
                        }
                    }
                    Ok(_) => {}
                    Err(e) => return Err(format!("Ошибка приёма UDP FoxySync: {e}")),
                }
                continue;
            }
            accepted = tcp.accept() => accepted,
        };
        match accepted {
            Ok((socket, _)) => {
                // Only one session at a time; the listener stays bound.
                let identity = load_identity(&svc.identity_dir)?;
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

// A limited broadcast alone may follow the wrong route on a multi-homed host.
// Also probe each IPv4 subnet's directed broadcast address.
fn discovery_targets() -> Vec<Ipv4Addr> {
    let mut targets = vec![Ipv4Addr::BROADCAST];
    match if_addrs::get_if_addrs() {
        Ok(interfaces) => {
            for iface in interfaces {
                if let if_addrs::IfAddr::V4(addr) = iface.addr {
                    if addr.ip.is_loopback() || addr.ip.is_unspecified() { continue; }
                    if let Some(broadcast) = addr.broadcast {
                        if !targets.contains(&broadcast) {
                            targets.push(broadcast);
                        }
                    }
                }
            }
        }
        Err(e) => trace(&format!("cartographer: cannot list UDP interfaces: {e}")),
    }
    targets
}

async fn receive_discovery_offer(socket: &UdpSocket) -> std::io::Result<IpAddr> {
    let mut buf = [0u8; 256];
    loop {
        let (size, peer) = socket.recv_from(&mut buf).await?;
        if &buf[..size] == OFFER && peer.port() == DISCOVERY_PORT {
            trace(&format!("cartographer: UDP offer received from {peer}"));
            return Ok(peer.ip());
        }
        trace(&format!("cartographer: ignored unrelated UDP packet from {peer}"));
    }
}

async fn discover_peer() -> Option<IpAddr> {
    let socket = match UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await {
        Ok(socket) => socket,
        Err(e) => { trace(&format!("cartographer: UDP bind failed: {e}")); return None; }
    };
    if let Err(e) = socket.set_broadcast(true) {
        trace(&format!("cartographer: cannot enable UDP broadcast: {e}"));
        return None;
    }
    let mut sent = false;
    for target in discovery_targets() {
        match socket.send_to(DISCOVER, (target, DISCOVERY_PORT)).await {
            Ok(_) => {
                sent = true;
                trace(&format!("cartographer: UDP discovery sent to {target}:{DISCOVERY_PORT}"));
            }
            Err(e) => trace(&format!("cartographer: UDP discovery to {target} failed: {e}")),
        }
    }
    if !sent { return None; }
    match timeout(Duration::from_secs(2), receive_discovery_offer(&socket)).await {
        Ok(Ok(ip)) => Some(ip),
        Ok(Err(e)) => { trace(&format!("cartographer: UDP receive failed: {e}")); None }
        Err(_) => { trace("cartographer: UDP discovery timed out (no valid offer)"); None }
    }
}

async fn run_cartographer(svc: &Arc<Service>, manual_ip: String, tracks: PathBuf) -> Result<(), String> {
    load_identity(&svc.identity_dir)?;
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
                    let identity = load_identity(&svc.identity_dir)?;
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
    fn wire_paths_are_portable_and_accept_legacy_windows_paths() {
        let expected = Path::new("2OK").join("notes").join("task.txt");
        assert_eq!(encode_wire_path(&expected).as_deref(), Some("2OK/notes/task.txt"));
        for path in ["2OK/notes/task.txt", r"2OK\notes\task.txt"] {
            let decoded = decode_wire_path(path).unwrap();
            assert_eq!(decoded, expected);
            assert_eq!(super::super::classify(&decoded), Some(Channel::Exchange));
        }
        assert_eq!(decode_wire_path("route.plt").unwrap(), PathBuf::from("route.plt"));
    }

    #[test]
    fn wire_paths_reject_ambiguous_or_escaping_components() {
        for path in ["", "/2OK/file.txt", r"\2OK\file.txt", r"C:\2OK\file.txt",
            r"2OK\..\file.txt", "2OK/../file.txt", "2OK/./file.txt", "2OK//file.txt",
            "2OK/file.txt/", "2OK/file.txt:stream", "2OK/file.txt.", "2OK/file.txt "] {
            assert!(decode_wire_path(path).is_none(), "{path:?}");
        }
        #[cfg(unix)]
        assert!(encode_wire_path(Path::new(r"2OK\file.txt")).is_none());
    }

    #[test]
    fn distinct_signed_hello_payloads() {
        let role = Role::Coordinator;
        assert_ne!(hello_signed_bytes(role, &[1;32], &[2;32], &[3;32], false),
                   hello_signed_bytes(Role::Cartographer, &[1;32], &[2;32], &[3;32], false));
        assert_ne!(hello_signed_bytes(role, &[1;32], &[2;32], &[3;32], false),
                   hello_signed_bytes(role, &[1;32], &[3;32], &[3;32], false));
        assert_ne!(hello_signed_bytes(role, &[1;32], &[2;32], &[3;32], false),
                   hello_signed_bytes(role, &[1;32], &[2;32], &[3;32], true));
    }

    #[test]
    fn frame_size_guard_and_phase_defaults() {
        let directory = tempfile::tempdir().unwrap();
        let service = Service::new(directory.path().join("profile"));
        assert_eq!(service.snapshot().phase, Phase::Waiting);
        assert!(!directory.path().join("profile").exists());
        assert_eq!(MAX_FRAME, 96 * 1024);
    }

    #[test]
    fn only_the_current_displayed_pairing_code_is_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let service = Service::new(dir.path().to_owned());
        assert!(!service.confirm_displayed_code(""));
        service.status(Phase::Pairing, None, Some("current".into()));
        assert!(!service.confirm_displayed_code("previous"));
        assert!(!*service.approve.borrow());
        assert!(service.confirm_displayed_code("current"));
        service.stop();
        assert!(!service.confirm_displayed_code("current"));
        assert!(!has_peer(dir.path()));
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
            let (link, _, code, confirm_both) = handshake(socket, Role::Coordinator, &server_identity).await.unwrap();
            assert!(confirm_both);
            let (mut sender, mut receiver) = link.split();
            assert_eq!(receiver.recv().await.unwrap(), Wire::Ping);
            sender.send(Wire::Pong).await.unwrap();
            code
        });
        let socket = TcpStream::connect(addr).await.unwrap();
        let (link, _, code, confirm_both) = handshake(socket, Role::Cartographer, &client_identity).await.unwrap();
        assert!(confirm_both);
        let (mut sender, mut receiver) = link.split();
        sender.send(Wire::Ping).await.unwrap();
        assert_eq!(receiver.recv().await.unwrap(), Wire::Pong);
        assert_eq!(server.await.unwrap(), code);
    }

    fn pairing_test_identity() -> Identity {
        let rng = rand::SystemRandom::new();
        let data = signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        Identity { key: signature::Ed25519KeyPair::from_pkcs8(data.as_ref()).unwrap(), pinned_peer: None }
    }

    async fn pairing_test_side(svc: Arc<Service>, socket: TcpStream, role: Role, identity: Identity) {
        let (link, _, code, confirm_both) = handshake(socket, role, &identity).await.unwrap();
        let (mut send, read) = link.split();
        let (_guard, mut receiver) = start_reader(read);
        let mut stop = svc.shutdown.subscribe();
        await_pair_confirmation(&svc, &mut send, &mut receiver, &mut stop, code, confirm_both)
            .await.unwrap();
    }

    async fn check_pairing_after_reset(coord_reset: bool, ok_reset: bool) {
        let mut coord = pairing_test_identity();
        let mut ok = pairing_test_identity();
        if !coord_reset { coord.pinned_peer = Some(ok.key.public_key().as_ref().to_vec()); }
        if !ok_reset { ok.pinned_peer = Some(coord.key.public_key().as_ref().to_vec()); }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _cs_profile = tempfile::tempdir().unwrap();
        let cs = Service::new(_cs_profile.path().to_path_buf());
        let _os_profile = tempfile::tempdir().unwrap();
        let os = Service::new(_os_profile.path().to_path_buf());
        // Previous session approval must not carry over to a fresh pairing.
        cs.approve.send_replace(true);
        os.approve.send_replace(true);
        let server_svc = cs.clone();
        let mut server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            pairing_test_side(server_svc, socket, Role::Coordinator, coord).await;
        });
        let socket = TcpStream::connect(addr).await.unwrap();
        let client_svc = os.clone();
        let mut client = tokio::spawn(async move {
            pairing_test_side(client_svc, socket, Role::Cartographer, ok).await;
        });
        if coord_reset || ok_reset {
            timeout(Duration::from_secs(5), async {
                loop {
                    if cs.snapshot().phase == Phase::Pairing && os.snapshot().phase == Phase::Pairing { break; }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            let code = cs.snapshot().code.expect("Coordinator must show a code");
            assert_eq!(code.len(), 6);
            assert_eq!(os.snapshot().code.as_deref(), Some(code.as_str()));
            assert!(!*cs.approve.borrow());
            assert!(!*os.approve.borrow());
            // Confirm first on the side that still has its saved pin, if any.
            if coord_reset { os.confirm_pairing(); } else { cs.confirm_pairing(); }
            assert!(timeout(Duration::from_millis(150), &mut server).await.is_err());
            assert!(timeout(Duration::from_millis(150), &mut client).await.is_err());
            if coord_reset { cs.confirm_pairing(); } else { os.confirm_pairing(); }
        }
        timeout(Duration::from_secs(5), &mut server).await.unwrap().unwrap();
        timeout(Duration::from_secs(5), &mut client).await.unwrap().unwrap();
        if !coord_reset && !ok_reset {
            assert!(cs.snapshot().code.is_none());
            assert!(os.snapshot().code.is_none());
        }
    }

    #[tokio::test]
    async fn coordinator_only_reset_requires_both_manual_confirmations() {
        check_pairing_after_reset(true, false).await;
    }

    #[tokio::test]
    async fn cartographer_only_reset_requires_both_manual_confirmations() {
        check_pairing_after_reset(false, true).await;
    }

    #[tokio::test]
    async fn both_reset_requires_both_manual_confirmations() {
        check_pairing_after_reset(true, true).await;
    }

    #[tokio::test]
    async fn mutual_pins_allow_reconnect_without_manual_confirmation() {
        check_pairing_after_reset(false, false).await;
    }

    #[tokio::test]
    async fn remote_reset_does_not_override_a_different_pinned_key() {
        let mut coord = pairing_test_identity();
        let ok = pairing_test_identity();
        let other = pairing_test_identity();
        coord.pinned_peer = Some(other.key.public_key().as_ref().to_vec());
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            match handshake(socket, Role::Coordinator, &coord).await {
                Err(e) => assert!(e.contains("чужим ключом")),
                Ok(_) => panic!("a reset must not bypass the saved peer key"),
            }
        });
        let socket = TcpStream::connect(addr).await.unwrap();
        let _ = timeout(Duration::from_secs(5), handshake(socket, Role::Cartographer, &ok)).await;
        timeout(Duration::from_secs(5), server).await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn two_way_exchange_moves_files_once_and_keeps_originals() {
        // Real TCP, signed handshake and ChaCha20-Poly1305, two *separate* directories.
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
        let _coord_service_profile = tempfile::tempdir().unwrap();
        let coord_service = Service::new(_coord_service_profile.path().to_path_buf());
        let _ok_service_profile = tempfile::tempdir().unwrap();
        let ok_service = Service::new(_ok_service_profile.path().to_path_buf());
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

    #[tokio::test]
    async fn overflowing_exchange_preserves_tcp_geodata_and_resumes_after_cleanup() {
        // Real sessions (no reconnect loop): an unintended disconnect fails
        // the test even if a production service would reconnect automatically.
        let rng = rand::SystemRandom::new();
        let a = signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let b = signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let a = signature::Ed25519KeyPair::from_pkcs8(a.as_ref()).unwrap();
        let b = signature::Ed25519KeyPair::from_pkcs8(b.as_ref()).unwrap();
        let a_public = a.public_key().as_ref().to_vec();
        let b_public = b.public_key().as_ref().to_vec();
        let coord_key = Identity { key: a, pinned_peer: Some(b_public) };
        let ok_key = Identity { key: b, pinned_peer: Some(a_public) };
        let coord_root = std::env::temp_dir().join(format!("foxysync-quota-c-{}", exchange_test_nonce()));
        let ok_root = std::env::temp_dir().join(format!("foxysync-quota-o-{}", exchange_test_nonce()));
        for root in [&coord_root, &ok_root] {
            fs::create_dir_all(root.join("2OK")).unwrap();
            // Unsupported files also occupy the receiver's quota.
            fs::File::create(root.join("2OK/.filler.bin")).unwrap()
                .set_len(super::super::MAX_EXCHANGE_TOTAL + 1).unwrap();
        }
        fs::write(coord_root.join("2OK/order.txt"), b"order").unwrap();
        fs::write(ok_root.join("2OK/report.txt"), b"report").unwrap();
        // Valid GPX, so the real geodata receiver can install it.
        let gpx = br#"<?xml version="1.0"?><gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1"><wpt lat="55.0" lon="83.0"><name>Task</name></wpt></gpx>"#;
        fs::write(ok_root.join("route.gpx"), gpx).unwrap();
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let _coord_service_profile = tempfile::tempdir().unwrap();
        let coord_service = Service::new(_coord_service_profile.path().to_path_buf());
        let _ok_service_profile = tempfile::tempdir().unwrap();
        let ok_service = Service::new(_ok_service_profile.path().to_path_buf());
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
            while fs::read(coord_root.join("route.gpx")).ok().as_deref() != Some(gpx.as_slice()) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await.unwrap();
        assert_eq!(coord_service.snapshot().phase, Phase::Connected);
        assert_eq!(ok_service.snapshot().phase, Phase::Connected);
        assert!(!coord_root.join("2OK/report.txt").exists());
        assert!(!ok_root.join("2OK/order.txt").exists());
        assert!(coord_service.snapshot().recent_events.iter().any(|(_, m)| m.contains("2OK приостановлен")));
        assert!(ok_service.snapshot().recent_events.iter().any(|(_, m)| m.contains("2OK приостановлен")));
        // Free only OK first. The peer must reject the attachment without
        // dropping TCP; after freeing Coordinator it must retry unchanged.
        fs::remove_file(ok_root.join("2OK/.filler.bin")).unwrap();
        timeout(Duration::from_secs(12), async {
            while !ok_service.snapshot().recent_events.iter().any(|(_, m)| m.contains("report.txt") && m.contains("не передан")) {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await.unwrap();
        assert_eq!(coord_service.snapshot().phase, Phase::Connected);
        assert_eq!(ok_service.snapshot().phase, Phase::Connected);
        fs::remove_file(coord_root.join("2OK/.filler.bin")).unwrap();
        timeout(Duration::from_secs(25), async {
            loop {
                if fs::read(coord_root.join("2OK/report.txt")).ok().as_deref() == Some(b"report".as_slice())
                    && fs::read(ok_root.join("2OK/order.txt")).ok().as_deref() == Some(b"order".as_slice()) { break; }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }).await.unwrap();
        assert_eq!(coord_service.snapshot().phase, Phase::Connected);
        assert_eq!(ok_service.snapshot().phase, Phase::Connected);
        ok_service.stop();
        assert!(matches!(timeout(Duration::from_secs(8), client).await.unwrap().unwrap(), Outcome::Stopped));
        assert!(matches!(timeout(Duration::from_secs(8), server).await.unwrap().unwrap(), Outcome::RemoteGoodbye));
        fs::remove_dir_all(coord_root).unwrap();
        fs::remove_dir_all(ok_root).unwrap();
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
        let _coordinator_profile = tempfile::tempdir().unwrap();
        let coordinator = Service::new(_coordinator_profile.path().to_path_buf());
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
            let _ok_profile = tempfile::tempdir().unwrap();
            let ok = Service::new(_ok_profile.path().to_path_buf());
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
        let _ok_profile = tempfile::tempdir().unwrap();
        let ok = Service::new(_ok_profile.path().to_path_buf());
        let tracks = std::env::temp_dir().join(format!("foxysync-coord-reconnect-{}-{}",
            std::process::id(), std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir(&tracks).unwrap();
        let server_tracks = tracks.clone();
        let server = tokio::spawn(async move {
            for _ in 0..2 {
                let _svc_profile = tempfile::tempdir().unwrap();
                let svc = Service::new(_svc_profile.path().to_path_buf());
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

    #[test]
    fn identity_store_preserves_legacy_files_and_isolates_profiles() {
        let temp = tempfile::tempdir().unwrap();
        let production = temp.path().join("production");
        let development = temp.path().join("development");
        let rng = rand::SystemRandom::new();
        // Pre-create an identity in the exact legacy format, as if saved by
        // the old Iced implementation. Loading must preserve its bytes.
        fs::create_dir(&production).unwrap();
        let old_key = signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let old_public = signature::Ed25519KeyPair::from_pkcs8(old_key.as_ref()).unwrap();
        create_private_file(&production.join("foxysync_identity_v2.key"), old_key.as_ref()).unwrap();
        let dev = load_identity(&development).unwrap();
        let peer = dev.key.public_key().as_ref();
        let legacy_pin = serde_json::json!({"public_key": peer});
        let legacy_bytes = serde_json::to_vec_pretty(&legacy_pin).unwrap();
        create_private_file(&production.join("foxysync_peer_v2.json"), &legacy_bytes).unwrap();
        let loaded = load_identity(&production).unwrap();
        assert_eq!(loaded.key.public_key().as_ref(), old_public.public_key().as_ref());
        assert_eq!(loaded.pinned_peer.as_deref(), Some(peer));
        assert_ne!(loaded.key.public_key().as_ref(), peer);
        assert!(has_peer(&production));
        assert!(!has_peer(&development));
        assert_eq!(fs::read(identity_path(&production)).unwrap().as_slice(), old_key.as_ref());
        save_pin(&production, peer).unwrap();
        assert!(save_pin(&production, &[7; 32]).is_err());
        assert_eq!(fs::read(pin_path(&production)).unwrap(), legacy_bytes);
        save_pin(&development, loaded.key.public_key().as_ref()).unwrap();
        assert_eq!(serde_json::from_slice::<serde_json::Value>(&fs::read(pin_path(&development)).unwrap()).unwrap(),
            serde_json::json!({"public_key": loaded.key.public_key().as_ref()}));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for path in [identity_path(&development), pin_path(&development)] {
                assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o077, 0);
            }
        }
        forget_peer(&development).unwrap();
        forget_peer(&development).unwrap();
        assert!(!has_peer(&development));
        assert!(has_peer(&production));
        let again = load_identity(&development).unwrap();
        assert_eq!(again.key.public_key().as_ref(), peer);
        assert!(again.pinned_peer.is_none());
        assert_eq!(fs::read(pin_path(&production)).unwrap(), legacy_bytes);
    }

    #[test]
    fn identity_store_errors_do_not_replace_invalid_credentials() {
        let temp = tempfile::tempdir().unwrap();
        let blocked = temp.path().join("not-a-directory");
        fs::write(&blocked, b"existing file").unwrap();
        assert!(load_identity(&blocked).is_err());
        assert_eq!(fs::read(&blocked).unwrap().as_slice(), b"existing file");
        let profile = temp.path().join("profile");
        fs::create_dir(&profile).unwrap();
        fs::write(identity_path(&profile), b"invalid key").unwrap();
        assert!(load_identity(&profile).is_err());
        assert_eq!(fs::read(identity_path(&profile)).unwrap().as_slice(), b"invalid key");
        fs::remove_file(identity_path(&profile)).unwrap();
        load_identity(&profile).unwrap();
        let key = fs::read(identity_path(&profile)).unwrap();
        for malformed in [b"invalid JSON".as_slice(), br#"{"public_key":[1,2]}"#.as_slice()] {
            fs::write(pin_path(&profile), malformed).unwrap();
            assert!(load_identity(&profile).is_err());
            assert!(save_pin(&profile, &[1; 32]).is_err());
            assert_eq!(fs::read(pin_path(&profile)).unwrap().as_slice(), malformed);
            assert_eq!(fs::read(identity_path(&profile)).unwrap(), key);
        }
    }

    async fn exercise_persisted_pairing(approve_both: bool) {
        let temp = tempfile::tempdir().unwrap();
        let coord_profile = temp.path().join("coord-profile");
        let ok_profile = temp.path().join("ok-profile");
        let coord_tracks = temp.path().join("coord-tracks");
        let ok_tracks = temp.path().join("ok-tracks");
        fs::create_dir_all(coord_tracks.join("2OK")).unwrap();
        fs::create_dir_all(ok_tracks.join("2OK")).unwrap();
        let coord_key = load_identity(&coord_profile).unwrap();
        let ok_key = load_identity(&ok_profile).unwrap();
        let coord_public = coord_key.key.public_key().as_ref().to_vec();
        let ok_public = ok_key.key.public_key().as_ref().to_vec();
        let cs = Service::new(coord_profile.clone());
        let os = Service::new(ok_profile.clone());
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let addr = listener.local_addr().unwrap();
        let cw = cs.clone();
        let mut server = tokio::spawn(async move {
            let (socket, _) = listener.accept().await.unwrap();
            session(&cw, socket, Role::Coordinator, &coord_key, &coord_tracks).await
        });
        let ow = os.clone();
        let mut client = tokio::spawn(async move {
            let socket = TcpStream::connect(addr).await.unwrap();
            session(&ow, socket, Role::Cartographer, &ok_key, &ok_tracks).await
        });
        timeout(Duration::from_secs(5), async {
            while cs.snapshot().phase != Phase::Pairing || os.snapshot().phase != Phase::Pairing {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.unwrap();
        let code = cs.snapshot().code.unwrap();
        assert_eq!(code.len(), 6);
        assert_eq!(os.snapshot().code.as_deref(), Some(code.as_str()));
        assert!(!has_peer(&coord_profile) && !has_peer(&ok_profile));
        cs.confirm_pairing();
        assert!(timeout(Duration::from_millis(150), &mut server).await.is_err());
        assert!(timeout(Duration::from_millis(150), &mut client).await.is_err());
        assert_eq!(cs.snapshot().phase, Phase::Pairing);
        assert_eq!(os.snapshot().phase, Phase::Pairing);
        assert!(!has_peer(&coord_profile) && !has_peer(&ok_profile));
        if approve_both {
            os.confirm_pairing();
            timeout(Duration::from_secs(5), async {
                while cs.snapshot().phase != Phase::Connected || os.snapshot().phase != Phase::Connected {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            assert_eq!(load_identity(&coord_profile).unwrap().pinned_peer, Some(ok_public));
            assert_eq!(load_identity(&ok_profile).unwrap().pinned_peer, Some(coord_public));
        }
        os.stop();
        assert!(matches!(timeout(Duration::from_secs(8), client).await.unwrap().unwrap(), Outcome::Stopped));
        assert!(matches!(timeout(Duration::from_secs(8), server).await.unwrap().unwrap(), Outcome::RemoteGoodbye));
        assert_eq!(has_peer(&coord_profile), approve_both);
        assert_eq!(has_peer(&ok_profile), approve_both);
    }

    #[tokio::test]
    async fn first_pair_pins_are_saved_only_after_both_confirmations() {
        exercise_persisted_pairing(true).await;
    }

    #[tokio::test]
    async fn stopping_unconfirmed_pairing_does_not_save_pins() {
        exercise_persisted_pairing(false).await;
    }
}
