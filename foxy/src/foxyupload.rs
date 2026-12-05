//! FoxyUpload: a small passive-mode plain FTP client, with no temporary remote filenames.
//! The complete PLT/WPT/GPX files are prepared by the UI before the network job starts.
//! WARNING: standard FTP sends credentials and data without encryption.
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

const SERVICE: &str = "FoxyXplorer.FoxyUpload";
const ACCOUNT: &str = "ftp-connection";
const RETRIES: usize = 5;
const IO_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REPLY_TIMEOUT: Duration = Duration::from_secs(60);
const LOG_LINES: usize = 240;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Profile {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: String,
}

impl Profile {
    pub fn validate(&self) -> Result<(), String> {
        if self.host.trim().is_empty() || self.username.trim().is_empty() || self.password.is_empty() || self.port == 0 {
            return Err(crate::t!("msg_0263").into());
        }
        for s in [&self.host, &self.username, &self.password] {
            if s.contains('\n') || s.contains('\r') { return Err(crate::t!("msg_0264").into()); }
        }
        if self.host.contains('/') || self.host.contains('\\') || self.host.contains(':') {
            return Err(crate::t!("msg_0265").into());
        }
        Ok(())
    }
}

fn credential_entry() -> Result<keyring::Entry, String> {
    keyring::Entry::new(SERVICE, ACCOUNT).map_err(|e| format!("{}: {e}", crate::t!("msg_0266")))
}

/// All connection fields (including hostname) are stored ONLY in the OS keyring.
/// Nothing is written to config.json or session files.
pub fn load_profile() -> Result<Option<Profile>, String> {
    let entry = credential_entry()?;
    match entry.get_password() {
        Ok(json) => {
            let profile: Profile = serde_json::from_str(&json).map_err(|e| format!("{}: {e}", crate::t!("msg_0267")))?;
            profile.validate()?;
            Ok(Some(profile))
        }
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(e) => Err(format!("{}: {e}", crate::t!("msg_0268"))),
    }
}

pub fn save_profile(profile: &Profile) -> Result<(), String> {
    profile.validate()?;
    let json = serde_json::to_string(profile).map_err(|e| e.to_string())?;
    credential_entry()?.set_password(&json).map_err(|e| format!("{}: {e}", crate::t!("msg_0269")))
}

/// Local filesystem-safe basename; all track exports remain inside 10-Tracks.
pub fn safe_filename(name: &str) -> String {
    let clean: String = name.trim().chars().take(150).map(|c| {
        if c.is_control() || "/\\:*?\"<>|".contains(c) { '_' } else { c }
    }).collect();
    let clean = clean.trim_matches(|c: char| c == '.' || c == ' ');
    if clean.is_empty() { "track".to_string() } else { clean.to_string() }
}

/// A single folder name under the FTP login's home directory.
pub fn validate_folder(folder: &str) -> Result<&str, String> {
    let name = folder.trim();
    if name.is_empty() || name == "." || name == ".." || name.len() > 180
        || name.chars().any(|c| c.is_control() || c == '/' || c == '\\') {
        return Err(crate::t!("msg_0270").into());
    }
    Ok(name)
}

#[derive(Debug, Clone)]
pub struct FailedFile {
    pub file: PathBuf,
    pub error: String,
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    pub uploaded: usize,
    pub skipped_grid: bool,
    pub failures: Vec<FailedFile>,
    pub cancelled: bool,
}

#[derive(Clone)]
pub struct Plan {
    pub profile: Profile,
    pub remote_folder: String,
    pub grid: Option<PathBuf>,
    pub files: Vec<PathBuf>,
}

/// A dedicated worker rather than a runtime blocking task: shutting down the
/// GUI must not wait for a stalled FTP connection or a system DNS resolver.
#[derive(Clone)]
pub struct Job(Arc<Mutex<JobState>>);

struct JobState {
    started: Instant,
    total: usize,
    completed: usize,
    cancelled: bool,
    log: VecDeque<String>,
    report: Option<Report>,
    sockets: [Option<TcpStream>; 2],
}

pub struct Snapshot {
    pub total: usize,
    pub completed: usize,
    pub cancelled: bool,
    pub elapsed: Duration,
    pub log: Vec<String>,
}

// A cloned socket must not keep a passive data channel open after its owner
// finishes. In particular NLST/STOR depend on EOF before the final FTP reply.
struct SocketGuard { job: Job, slot: usize }
impl Drop for SocketGuard {
    fn drop(&mut self) {
        self.job.0.lock().unwrap().sockets[self.slot] = None;
    }
}

impl Job {
    fn new(total: usize) -> Self {
        Self(Arc::new(Mutex::new(JobState {
            started: Instant::now(), total, completed: 0, cancelled: false,
            log: VecDeque::new(), report: None, sockets: [None, None],
        })))
    }

    pub fn start(plan: Plan) -> Self {
        let job = Self::new(plan.files.len() + plan.grid.is_some() as usize);
        let worker = job.clone();
        let spawned = std::thread::Builder::new().name("foxy-ftp".into()).spawn(move || {
            worker.log(crate::t!("ftp_job_started"));
            let mut report = upload_batch(plan, &worker);
            let mut state = worker.0.lock().unwrap();
            report.cancelled = state.cancelled;
            let summary = if report.cancelled {
                crate::tf!("ftp_cancelled_status", uploaded = report.uploaded)
            } else if report.failures.is_empty() {
                crate::tf!("msg_0372", uploaded = report.uploaded)
            } else {
                crate::tf!("msg_0373", uploaded = report.uploaded, errors = report.failures.len())
            };
            Self::append(&mut state, &summary);
            state.report = Some(report);
        });
        if let Err(e) = spawned {
            let error = format!("{}: {e}", crate::t!("msg_0336"));
            job.log(&error);
            job.0.lock().unwrap().report = Some(Report {
                failures: vec![FailedFile { file: PathBuf::from("FTP"), error }],
                ..Default::default()
            });
        }
        job
    }

    fn append(state: &mut JobState, message: &str) {
        let secs = state.started.elapsed().as_secs();
        let safe: String = message.chars().take(1000)
            .map(|c| if c.is_control() { ' ' } else { c }).collect();
        if state.log.len() >= LOG_LINES { state.log.pop_front(); }
        state.log.push_back(format!("[{:02}:{:02}:{:02}] {safe}", secs / 3600, secs / 60 % 60, secs % 60));
    }

    fn log(&self, message: impl AsRef<str>) {
        Self::append(&mut self.0.lock().unwrap(), message.as_ref());
    }

    pub fn snapshot(&self) -> Snapshot {
        let state = self.0.lock().unwrap();
        Snapshot { total: state.total, completed: state.completed,
            cancelled: state.cancelled, elapsed: state.started.elapsed(),
            log: state.log.iter().rev().cloned().collect() }
    }

    pub fn take_report(&self) -> Option<Report> {
        self.0.lock().unwrap().report.take()
    }

    pub fn cancel(&self) {
        let mut state = self.0.lock().unwrap();
        if state.cancelled || state.report.is_some() { return; }
        state.cancelled = true;
        Self::append(&mut state, crate::t!("ftp_cancel_requested"));
        for socket in state.sockets.iter().flatten() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    fn cancelled(&self) -> bool { self.0.lock().unwrap().cancelled }
    fn check(&self) -> FtpResult<()> {
        if self.cancelled() { Err(FtpError::permanent(crate::t!("ftp_cancelled"))) } else { Ok(()) }
    }
    fn register(&self, socket: &TcpStream, slot: usize) -> FtpResult<SocketGuard> {
        let mut state = self.0.lock().unwrap();
        if state.cancelled { return Err(FtpError::permanent(crate::t!("ftp_cancelled"))); }
        state.sockets[slot] = Some(socket.try_clone().map_err(|e| FtpError::temp(e.to_string()))?);
        Ok(SocketGuard { job: self.clone(), slot })
    }
    fn completed(&self) { self.0.lock().unwrap().completed += 1; }
    fn wait(&self, duration: Duration) -> FtpResult<()> {
        let until = Instant::now() + duration;
        loop {
            self.check()?;
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() { return Ok(()); }
            std::thread::sleep(remaining.min(Duration::from_millis(100)));
        }
    }
}

// The OS resolver has no portable cancellation API. Isolate it from the FTP
// worker, which can stop waiting after cancellation or a bounded deadline.
fn resolve(address: String, job: &Job) -> FtpResult<Vec<std::net::SocketAddr>> {
    let (tx, rx) = mpsc::sync_channel(1);
    let _resolver = std::thread::Builder::new().name("foxy-ftp-dns".into()).spawn(move || {
        let result = address.to_socket_addrs().map(|addrs| addrs.collect::<Vec<_>>());
        let _ = tx.send(result);
    }).map_err(|e| FtpError::temp(format!("DNS: {e}")))?;
    let deadline = Instant::now() + IO_TIMEOUT;
    loop {
        job.check()?;
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(result) => return result.map_err(|e| FtpError::temp(format!("DNS: {e}"))),
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(FtpError::temp("DNS: resolver stopped")),
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() >= deadline =>
                return Err(FtpError::temp("DNS: timeout")),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}

fn redact(message: &str, username: &str, password: &str) -> String {
    let mut result = message.to_owned();
    // Replace the longer secret first (one credential may contain the other).
    let mut secrets = [username, password];
    secrets.sort_by_key(|s| std::cmp::Reverse(s.len()));
    for secret in secrets {
        if !secret.is_empty() { result = result.replace(secret, "***"); }
    }
    result
}

#[derive(Debug)]
struct FtpError {
    message: String,
    permanent: bool,
}
impl FtpError {
    fn temp(message: impl Into<String>) -> Self { Self { message: message.into(), permanent: false } }
    fn permanent(message: impl Into<String>) -> Self { Self { message: message.into(), permanent: true } }
}
type FtpResult<T> = Result<T, FtpError>;

struct Reply { code: u16, body: String }
struct Client {
    control: BufReader<TcpStream>,
    writer: TcpStream,
    job: Job,
    username: String,
    password: String,
    _registration: SocketGuard,
}
impl Client {
    fn connect(profile: &Profile, folder: &str, job: &Job) -> FtpResult<Self> {
        let address = format!("{}:{}", profile.host, profile.port);
        job.check()?;
        job.log(format!("DNS: {}", redact(&profile.host, &profile.username, &profile.password)));
        let addrs = resolve(address, job)?;
        let mut stream = None;
        let mut last_error = crate::t!("msg_0271").to_string();
        for addr in addrs {
            job.check()?;
            job.log(format!("TCP: {addr}"));
            match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
                Ok(s) => { stream = Some(s); break; }
                Err(e) => last_error = format!("{}: {e}", crate::t!("msg_0272")),
            }
        }
        let writer = stream.ok_or_else(|| FtpError::temp(last_error))?;
        writer.set_read_timeout(Some(IO_TIMEOUT)).map_err(|e| FtpError::temp(e.to_string()))?;
        writer.set_write_timeout(Some(IO_TIMEOUT)).map_err(|e| FtpError::temp(e.to_string()))?;
        let control = BufReader::new(writer.try_clone().map_err(|e| FtpError::temp(e.to_string()))?);
        let registration = job.register(&writer, 0)?;
        let mut ftp = Self { control, writer, job: job.clone(),
            username: profile.username.clone(), password: profile.password.clone(),
            _registration: registration };
        job.log(crate::t!("ftp_wait_greeting"));
        ftp.expect(220, crate::t!("msg_0273"))?;
        let r = ftp.command(&format!("USER {}", profile.username))?;
        match r.code {
            230 => {},
            331 | 332 => { ftp.command_expect(&format!("PASS {}", profile.password), 230, crate::t!("msg_0274"))?; }
            530 => return Err(FtpError::permanent(crate::t!("msg_0275"))),
            _ => return Err(FtpError::permanent(format!("FTP USER: {}", r.code))),
        }
        ftp.command_expect("TYPE I", 200, crate::t!("msg_0276"))?;
        let reply = ftp.command(&format!("CWD {}", folder))?;
        if reply.code != 250 {
            // Create only if missing. If another client creates it concurrently, CWD still succeeds.
            let create = ftp.command(&format!("MKD {}", folder))?;
            if create.code != 257 && create.code != 250 {
                ftp.command_expect(&format!("CWD {}", folder), 250, crate::t!("msg_0277"))?;
            } else {
                ftp.command_expect(&format!("CWD {}", folder), 250, crate::t!("msg_0277"))?;
            }
        }
        Ok(ftp)
    }

    fn read_reply(&mut self) -> FtpResult<Reply> {
        let mut first_code = None;
        let mut body = String::new();
        let deadline = Instant::now() + REPLY_TIMEOUT;
        for _ in 0..100 {
            let mut bytes = Vec::new();
            // Bound both the length and total time of a multiline reply.
            loop {
                self.job.check()?;
                if Instant::now() >= deadline {
                    return Err(FtpError::temp("FTP: reply timeout"));
                }
                if bytes.len() >= 8192 {
                    return Err(FtpError::temp(crate::t!("msg_0280")));
                }
                let available = self.control.fill_buf().map_err(|e| FtpError::temp(format!("{}: {e}", crate::t!("msg_0278"))))?;
                if available.is_empty() { return Err(FtpError::temp(crate::t!("msg_0279"))); }
                let n = available.iter().position(|&b| b == b'\n').map_or(available.len(), |i| i + 1);
                if n > 8192 - bytes.len() { return Err(FtpError::temp(crate::t!("msg_0280"))); }
                bytes.extend_from_slice(&available[..n]);
                self.control.consume(n);
                if bytes.last() == Some(&b'\n') { break; }
            }
            self.job.check()?;
            let line = String::from_utf8_lossy(&bytes);
            let line = line.trim_end_matches(|c: char| c == '\r' || c == '\n');
            self.job.log(format!("< {}", redact(line, &self.username, &self.password)));
            if body.len() < 4096 { body.push_str(line); body.push('\n'); }
            let b = line.as_bytes();
            if b.len() >= 4 && b[0..3].iter().all(|c| c.is_ascii_digit()) {
                let code = line[0..3].parse::<u16>().unwrap_or(0);
                if first_code.is_none() { first_code = Some(code); }
                if b[3] == b' ' && first_code == Some(code) { return Ok(Reply { code, body }); }
            }
        }
        Err(FtpError::temp(crate::t!("msg_0280")))
    }
    fn expect(&mut self, code: u16, label: &str) -> FtpResult<Reply> {
        let r = self.read_reply()?;
        if r.code == code { Ok(r) }
        else if r.code >= 400 && r.code < 500 { Err(FtpError::temp(format!("{label}: {} {}", crate::t!("msg_0281"), r.code))) }
        else { Err(FtpError::permanent(format!("{label}: {} {}", crate::t!("msg_0281"), r.code))) }
    }
    fn command(&mut self, command: &str) -> FtpResult<Reply> {
        self.job.check()?;
        let visible = if command.starts_with("USER ") { "USER ***".into() }
            else if command.starts_with("PASS ") { "PASS ***".into() }
            else { redact(command, &self.username, &self.password) };
        self.job.log(format!("> {visible}"));
        self.writer.write_all(command.as_bytes()).and_then(|_| self.writer.write_all(b"\r\n"))
            .map_err(|e| FtpError::temp(format!("{}: {e}", crate::t!("msg_0282"))))?;
        self.read_reply()
    }
    fn quit(&mut self) {
        if self.job.cancelled() { return; }
        // QUIT is housekeeping, not part of the confirmed upload. A server
        // that forgets to reply must not stall the next file or trigger a retry.
        let short = Some(Duration::from_secs(2));
        let _ = self.writer.set_read_timeout(short);
        let _ = self.writer.set_write_timeout(short);
        if let Err(e) = self.command("QUIT") {
            if !self.job.cancelled() {
                self.job.log(format!("QUIT: {}", redact(&e.message, &self.username, &self.password)));
            }
        }
    }
    fn command_expect(&mut self, command: &str, code: u16, label: &str) -> FtpResult<Reply> {
        let reply = self.command(command)?;
        if reply.code == code { Ok(reply) }
        else if reply.code >= 400 && reply.code < 500 { Err(FtpError::temp(format!("{label}: {} {}", crate::t!("msg_0281"), reply.code))) }
        else { Err(FtpError::permanent(format!("{label}: {} {}", crate::t!("msg_0281"), reply.code))) }
    }
    fn remote_size(&mut self, name: &str) -> FtpResult<Option<u64>> {
        let r = self.command(&format!("SIZE {}", name))?;
        match r.code {
            213 => {
                let size = r.body.lines().last().unwrap_or("").split_whitespace().nth(1)
                    .and_then(|s| s.parse().ok());
                Ok(size)
            }
            550 => Ok(None),
            500 | 502 | 504 => Ok(None), // optional verification unsupported
            n => Err(FtpError::temp(format!("SIZE: {} {n}", crate::t!("msg_0281")))),
        }
    }
    fn grid_exists(&mut self, name: &str) -> FtpResult<bool> {
        let r = self.command(&format!("SIZE {}", name))?;
        match r.code {
            213 => Ok(true),
            550 => Ok(false),
            500 | 502 | 504 => Err(FtpError::permanent(crate::t!("msg_0283"))),
            n => Err(FtpError::temp(format!("{}: FTP {n}", crate::t!("msg_0284")))),
        }
    }
    /// In a dedicated kit folder any .gpx is a grid. Check different filenames
    /// too, so an existing grid is never overwritten or duplicated.
    fn any_grid_exists(&mut self, candidate: &str) -> FtpResult<bool> {
        let (mut data, registration) = self.passive_socket()?;
        let reply = self.command("NLST")?;
        match reply.code {
            125 | 150 => {
                let mut listing = Vec::new();
                let deadline = Instant::now() + REPLY_TIMEOUT;
                let mut buf = [0u8; 8192];
                loop {
                    self.job.check()?;
                    if Instant::now() >= deadline { return Err(FtpError::temp("NLST: timeout")); }
                    let n = data.read(&mut buf).map_err(|e| FtpError::temp(format!("NLST: {e}")))?;
                    if n == 0 { break; }
                    if listing.len() + n > 4 * 1024 * 1024 { return Err(FtpError::temp("NLST: listing too large")); }
                    listing.extend_from_slice(&buf[..n]);
                }
                drop(data);
                drop(registration);
                self.job.check()?;
                let finish = self.read_reply()?;
                if finish.code != 226 && finish.code != 250 {
                    return Err(FtpError::temp(format!("NLST: {} {}", crate::t!("msg_0281"), finish.code)));
                }
                let names = String::from_utf8_lossy(&listing);
                Ok(names.lines().any(|n| n.trim().to_ascii_lowercase().ends_with(".gpx")))
            }
            550 => Ok(false), // empty directory
            500 | 502 | 504 => { drop(data); drop(registration); self.grid_exists(candidate) }, // NLST unsupported
            n => Err(FtpError::temp(format!("NLST: {} {n}", crate::t!("msg_0281")))),
        }
    }
    fn delete_existing(&mut self, name: &str) -> FtpResult<()> {
        // DELE 550 can mean 'not found' (or no permission); STOR will reveal permission errors.
        let r = self.command(&format!("DELE {}", name))?;
        match r.code {
            250 | 550 => Ok(()),
            n if n >= 500 => Err(FtpError::permanent(format!("DELE: {} {n}", crate::t!("msg_0281")))),
            n => Err(FtpError::temp(format!("DELE: {} {n}", crate::t!("msg_0281")))),
        }
    }
    fn passive_socket(&mut self) -> FtpResult<(TcpStream, SocketGuard)> {
        let peer = self.writer.peer_addr().map_err(|e| FtpError::temp(e.to_string()))?;
        let r = self.command("EPSV")?;
        let port = if r.code == 229 {
            let start = r.body.find('(').ok_or_else(|| FtpError::temp(crate::t!("msg_0285")))?;
            let end = r.body[start..].find(')').map(|p| start + p).ok_or_else(|| FtpError::temp(crate::t!("msg_0285")))?;
            let inner = &r.body[start+1..end];
            inner.trim_matches(|c: char| !c.is_ascii_digit()).parse::<u16>()
                .map_err(|e| FtpError::temp(format!("{}: {e}", crate::t!("msg_0286"))))?
        } else {
            let r = self.command("PASV")?;
            if r.code != 227 { return Err(FtpError::temp(format!("PASV: {} {}", crate::t!("msg_0281"), r.code))); }
            let start = r.body.find('(').ok_or_else(|| FtpError::temp(crate::t!("msg_0287")))?;
            let end = r.body[start..].find(')').map(|p| start + p).ok_or_else(|| FtpError::temp(crate::t!("msg_0287")))?;
            let nums: Vec<u16> = r.body[start+1..end].split(',').map(str::trim).filter_map(|s| s.parse().ok()).collect();
            if nums.len() != 6 || nums[4] > 255 || nums[5] > 255 { return Err(FtpError::temp(crate::t!("msg_0288"))); }
            nums[4] * 256 + nums[5]
        };
        // Use the control-connection IP: some FTP servers return private addresses in PASV.
        let addr = std::net::SocketAddr::new(peer.ip(), port);
        self.job.check()?;
        self.job.log(format!("FTP data: {addr}"));
        let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)
            .map_err(|e| FtpError::temp(format!("FTP data: {e}")))?;
        stream.set_read_timeout(Some(IO_TIMEOUT)).map_err(|e| FtpError::temp(e.to_string()))?;
        stream.set_write_timeout(Some(IO_TIMEOUT)).map_err(|e| FtpError::temp(e.to_string()))?;
        let registration = self.job.register(&stream, 1)?;
        Ok((stream, registration))
    }
    fn send_file(&mut self, path: &Path) -> FtpResult<()> {
        let name = path.file_name().and_then(|f| f.to_str())
            .ok_or_else(|| FtpError::permanent(crate::t!("msg_0289")))?;
        if name.chars().any(|c| c == '\n' || c == '\r' || c == '/') {
            return Err(FtpError::permanent(crate::t!("msg_0290")));
        }
        let mut local = std::fs::File::open(path).map_err(|e| FtpError::permanent(format!("{}: {e}", path.display())))?;
        let length = local.metadata().map_err(|e| FtpError::permanent(e.to_string()))?.len();
        self.delete_existing(name)?;
        let (mut data, registration) = self.passive_socket()?;
        let response = self.command(&format!("STOR {}", name))?;
        if response.code != 125 && response.code != 150 {
            let message = format!("STOR {}: {} {}", name, crate::t!("msg_0281"), response.code);
            return Err(if response.code >= 400 && response.code < 500 { FtpError::temp(message) } else { FtpError::permanent(message) });
        }
        self.job.log(format!("STOR: {length} bytes"));
        let mut buf = [0u8; 64 * 1024];
        let mut sent = 0u64;
        let mut last_log = Instant::now();
        loop {
            self.job.check()?;
            let n = local.read(&mut buf).map_err(|e| FtpError::permanent(e.to_string()))?;
            if n == 0 { break; }
            data.write_all(&buf[..n]).map_err(|e| FtpError::temp(format!("{} {}: {e}", crate::t!("msg_0291"), name)))?;
            sent += n as u64;
            if last_log.elapsed() >= Duration::from_secs(1) {
                self.job.log(format!("STOR: {sent}/{length} bytes"));
                last_log = Instant::now();
            }
        }
        self.job.check()?;
        self.job.log(format!("STOR: {sent}/{length} bytes"));
        data.shutdown(Shutdown::Write).map_err(|e| FtpError::temp(format!("{}: {e}", crate::t!("msg_0292"))))?;
        drop(data);
        drop(registration);
        self.job.log(crate::t!("ftp_wait_transfer_reply"));
        let final_reply = self.read_reply()?;
        if final_reply.code != 226 && final_reply.code != 250 {
            return Err(FtpError::temp(format!("{} STOR {}: {}", crate::t!("msg_0293"), name, final_reply.code)));
        }
        if let Some(remote_len) = self.remote_size(name)? {
            if length != remote_len { return Err(FtpError::temp(format!("{}: {} {} {} {}", name, crate::t!("msg_0294"), remote_len,
                        crate::t!("msg_0295"), length))); }
        }
        Ok(())
    }
}

fn send_with_retry(plan: &Plan, file: &Path, grid: bool, job: &Job) -> Result<bool, String> {
    let mut last_error = String::new();
    let mut attempts = 0;
    // Once we have proved the grid is absent, retries may replace OUR partial upload.
    // If the probe itself fails, try the probe again and never delete an old grid.
    let mut grid_absence_confirmed = false;
    for attempt in 1..=RETRIES {
        if attempt > 1 {
            let seconds = 1 << (attempt - 2);
            job.log(crate::tf!("ftp_retry_wait", seconds = seconds));
            job.wait(Duration::from_secs(seconds)).map_err(|e| e.message)?;
        }
        job.check().map_err(|e| e.message)?;
        attempts = attempt;
        job.log(crate::tf!("ftp_attempt", attempt = attempt, total = RETRIES,
            file = redact(&file.file_name().unwrap_or_default().to_string_lossy(),
                &plan.profile.username, &plan.profile.password)));
        let result: FtpResult<bool> = (|| {
            let mut ftp = Client::connect(&plan.profile, &plan.remote_folder, job)?;
            if grid && !grid_absence_confirmed {
                let name = file.file_name().and_then(|n| n.to_str()).ok_or_else(|| FtpError::permanent(crate::t!("msg_0296")))?;
                if ftp.any_grid_exists(name)? {
                    job.log(crate::t!("msg_0307"));
                    ftp.quit();
                    return Ok(true);
                }
                grid_absence_confirmed = true;
            }
            ftp.send_file(file)?;
            job.log(crate::t!("ftp_file_confirmed"));
            ftp.quit();
            Ok(false)
        })();
        match result {
            Ok(skipped) => return Ok(skipped),
            Err(e) => {
                if job.cancelled() { return Err(crate::t!("ftp_cancelled").into()); }
                last_error = redact(&e.message, &plan.profile.username, &plan.profile.password);
                job.log(format!("{}: {}", crate::t!("ftp_error"), last_error));
                if e.permanent { break; }
            }
        }
    }
    Err(crate::tf!("msg_0401", error = last_error, attempts = attempts))
}

fn upload_batch(plan: Plan, job: &Job) -> Report {
    let mut report = Report::default();
    if let Err(err) = plan.profile.validate().and_then(|_| validate_folder(&plan.remote_folder).map(|_| ())) {
        report.failures.push(FailedFile { file: PathBuf::from("FTP"), error: err });
        return report;
    }
    if let Some(grid) = plan.grid.as_ref().filter(|_| !job.cancelled()) {
        match send_with_retry(&plan, grid, true, job) {
            Ok(skipped) => { report.skipped_grid = skipped; if !skipped { report.uploaded += 1; } }
            Err(error) => report.failures.push(FailedFile { file: grid.clone(), error }),
        }
        job.completed();
    }
    for file in &plan.files {
        if job.cancelled() { break; }
        match send_with_retry(&plan, file, false, job) {
            Ok(_) => report.uploaded += 1,
            Err(error) => report.failures.push(FailedFile { file: file.clone(), error }),
        }
        job.completed();
    }
    report.cancelled = job.cancelled();
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ftp_folder_rejects_traversal() {
        for bad in ["", "..", "foo/bar", "foo\\bar", "hello\nworld"] {
            assert!(validate_folder(bad).is_err());
        }
        assert_eq!(validate_folder("Search_2026").unwrap(), "Search_2026");
    }
    #[test]
    fn filename_cannot_escape_tracks_directory() {
        assert_eq!(safe_filename("../Test:Track"), "_Test_Track");
        assert_eq!(safe_filename(""), "track");
        assert_eq!(safe_filename("Track_01"), "Track_01");
    }
    #[test]
    fn credentials_reject_ftp_url_and_newline() {
        let good = Profile { host: "ftp.example.com".into(), port: 21, username: "user".into(), password: "secret".into() };
        assert!(good.validate().is_ok());
        let mut bad = good.clone(); bad.host = "ftp://example.com".into();
        assert!(bad.validate().is_err());
        bad.host = "example.com".into(); bad.password = "p\nWORD".into();
        assert!(bad.validate().is_err());
    }

    fn test_plan(listener: &std::net::TcpListener, files: Vec<PathBuf>) -> Plan {
        Plan { profile: Profile { host: "127.0.0.1".into(),
            port: listener.local_addr().unwrap().port(), username: "test-user".into(),
            password: "test-password".into() }, remote_folder: "kit".into(), grid: None, files }
    }

    fn wait_report(job: &Job) -> Report {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(report) = job.take_report() { return report; }
            assert!(Instant::now() < deadline, "FTP job did not finish");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn ftp_cancel_interrupts_silent_server_and_stops_batch() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let plan = test_plan(&listener, vec!["first.plt".into(), "second.plt".into()]);
        let (ready_tx, ready_rx) = mpsc::channel();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            ready_tx.send(()).unwrap();
            // No greeting: the worker is waiting for 220. Cancellation must
            // close the socket without waiting for the normal 15 s timeout.
            let mut byte = [0u8; 1];
            assert!(match stream.read(&mut byte) {
                Ok(0) => true,
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => true,
                _ => false,
            });
        });
        let job = Job::start(plan);
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        job.cancel();
        let report = wait_report(&job);
        assert!(report.cancelled);
        assert_eq!(report.uploaded, 0);
        assert_eq!(report.failures.len(), 1);
        assert_eq!(job.snapshot().completed, 1);
        server.join().unwrap();
    }

    #[test]
    fn ftp_upload_logs_replies_without_credentials() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("track.plt");
        std::fs::write(&file, b"track").unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let plan = test_plan(&listener, vec![file]);
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            stream.write_all(b"220-test server\r\n220 Ready\r\n").unwrap();
            let mut passive = None;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                let cmd = line.trim_end();
                match cmd.split(' ').next().unwrap() {
                    "USER" => stream.write_all(b"331 test-user accepted\r\n").unwrap(),
                    "PASS" => stream.write_all(b"230 test-password accepted\r\n").unwrap(),
                    "TYPE" => stream.write_all(b"200 Binary\r\n").unwrap(),
                    "CWD" => stream.write_all(b"250 Directory changed\r\n").unwrap(),
                    "DELE" => stream.write_all(b"550 Not found\r\n").unwrap(),
                    "EPSV" => {
                        let data = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                        write!(stream, "229 Entering Extended Passive Mode (|||{}|)\r\n", data.local_addr().unwrap().port()).unwrap();
                        passive = Some(data);
                    }
                    "STOR" => {
                        stream.write_all(b"150 Opening data\r\n").unwrap();
                        let (mut data, _) = passive.take().unwrap().accept().unwrap();
                        data.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                        let mut content = Vec::new();
                        data.read_to_end(&mut content).unwrap();
                        assert_eq!(content.as_slice(), b"track");
                        stream.write_all(b"226 Transfer complete\r\n").unwrap();
                    }
                    "SIZE" => stream.write_all(b"213 5\r\n").unwrap(),
                    "QUIT" => { stream.write_all(b"221 Goodbye\r\n").unwrap(); break; }
                    _ => panic!("unexpected command"),
                }
            }
        });
        let job = Job::start(plan);
        let report = wait_report(&job);
        assert_eq!(report.uploaded, 1);
        assert!(report.failures.is_empty());
        let log = job.snapshot().log.join("\n");
        assert!(log.contains("< 226 Transfer complete"));
        assert!(log.contains("> USER ***"));
        assert!(log.contains("> PASS ***"));
        assert!(!log.contains("test-user"));
        assert!(!log.contains("test-password"));
        server.join().unwrap();
    }

    #[test]
    fn ftp_cancel_closes_registered_data_socket_and_log_is_bounded() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let socket = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let job = Job::new(1);
        let _registration = job.register(&socket, 1).unwrap();
        for n in 0..LOG_LINES+20 { job.log(format!("line {n}")); }
        assert_eq!(job.snapshot().log.len(), LOG_LINES);
        job.cancel();
        let mut byte = [0u8; 1];
        assert!(match peer.read(&mut byte) {
            Ok(0) => true,
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset => true,
            _ => false,
        });
        assert!(job.register(&socket, 0).is_err());
        assert!(job.wait(Duration::from_secs(1)).is_err());
    }

}
