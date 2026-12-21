//! FoxyUpload: a small passive-mode plain FTP client for uploads and kit imports.
//! The complete PLT/WPT/GPX files are prepared by the UI before the network job starts.
//! WARNING: standard FTP sends credentials and data without encryption.
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

// The caller supplies its translation function explicitly; there is no GUI,
// credential store or global locale in the transport.
pub type Translate = fn(&'static str) -> &'static str;

macro_rules! format_message {
    ($job:ident, $key:literal $(, $name:ident = $value:expr)* $(,)?) => {{
        let mut result = $job.text($key).to_string();
        for (name, value) in [$( (stringify!($name), ($value).to_string()), )*] {
            result = result.replace(&format!("{{{name}}}"), &value);
        }
        result
    }};
}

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
    pub fn validate(&self, translate: Translate) -> Result<(), String> {
        if self.host.trim().is_empty() || self.username.trim().is_empty() || self.password.is_empty() || self.port == 0 {
            return Err(translate("msg_0263").into());
        }
        for s in [&self.host, &self.username, &self.password] {
            if s.contains('\n') || s.contains('\r') { return Err(translate("msg_0264").into()); }
        }
        if self.host.contains('/') || self.host.contains('\\') || self.host.contains(':') {
            return Err(translate("msg_0265").into());
        }
        Ok(())
    }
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
pub fn validate_folder(folder: &str, translate: Translate) -> Result<&str, String> {
    let name = folder.trim();
    if name.is_empty() || name == "." || name == ".." || name.len() > 180
        || name.chars().any(|c| c.is_control() || c == '/' || c == '\\') {
        return Err(translate("msg_0270").into());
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
pub struct Job(Arc<Mutex<JobState>>, Translate);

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
    pub fn new(total: usize, translate: Translate) -> Self {
        Self(Arc::new(Mutex::new(JobState {
            started: Instant::now(), total, completed: 0, cancelled: false,
            log: VecDeque::new(), report: None, sockets: [None, None],
        })), translate)
    }

    fn text(&self, key: &'static str) -> &'static str { (self.1)(key) }

    pub fn start(plan: Plan, translate: Translate) -> Self {
        let job = Self::new(plan.files.len() + plan.grid.is_some() as usize, translate);
        let worker = job.clone();
        let spawned = std::thread::Builder::new().name("foxy-ftp".into()).spawn(move || {
            worker.log(worker.text("ftp_job_started"));
            let mut report = upload_batch(plan, &worker);
            let mut state = worker.0.lock().unwrap();
            report.cancelled = state.cancelled;
            let summary = if report.cancelled {
                format_message!(worker, "ftp_cancelled_status", uploaded = report.uploaded)
            } else if report.failures.is_empty() {
                format_message!(worker, "msg_0372", uploaded = report.uploaded)
            } else {
                format_message!(worker, "msg_0373", uploaded = report.uploaded, errors = report.failures.len())
            };
            Self::append(&mut state, &summary);
            state.report = Some(report);
        });
        if let Err(e) = spawned {
            let error = format!("{}: {e}", job.text("msg_0336"));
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
        Self::append(&mut state, self.text("ftp_cancel_requested"));
        for socket in state.sockets.iter().flatten() {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    fn cancelled(&self) -> bool { self.0.lock().unwrap().cancelled }
    fn check(&self) -> FtpResult<()> {
        if self.cancelled() { Err(FtpError::permanent(self.text("ftp_cancelled"))) } else { Ok(()) }
    }
    fn register(&self, socket: &TcpStream, slot: usize) -> FtpResult<SocketGuard> {
        let mut state = self.0.lock().unwrap();
        if state.cancelled { return Err(FtpError::permanent(self.text("ftp_cancelled"))); }
        state.sockets[slot] = Some(socket.try_clone().map_err(|e| FtpError::temp(e.to_string()))?);
        Ok(SocketGuard { job: self.clone(), slot })
    }
    fn completed(&self) { self.0.lock().unwrap().completed += 1; }
    fn set_total(&self, total: usize) {
        let mut state = self.0.lock().unwrap();
        state.total = total;
        state.completed = 0;
    }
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
    fn login(profile: &Profile, job: &Job) -> FtpResult<Self> {
        let address = format!("{}:{}", profile.host, profile.port);
        job.check()?;
        job.log(format!("DNS: {}", redact(&profile.host, &profile.username, &profile.password)));
        let addrs = resolve(address, job)?;
        let mut stream = None;
        let mut last_error = job.text("msg_0271").to_string();
        for addr in addrs {
            job.check()?;
            job.log(format!("TCP: {addr}"));
            match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
                Ok(s) => { stream = Some(s); break; }
                Err(e) => last_error = format!("{}: {e}", job.text("msg_0272")),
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
        job.log(job.text("ftp_wait_greeting"));
        ftp.expect(220, job.text("msg_0273"))?;
        let r = ftp.command(&format!("USER {}", profile.username))?;
        match r.code {
            230 => {},
            331 | 332 => { ftp.command_expect(&format!("PASS {}", profile.password), 230, job.text("msg_0274"))?; }
            530 => return Err(FtpError::permanent(job.text("msg_0275"))),
            _ => return Err(FtpError::permanent(format!("FTP USER: {}", r.code))),
        }
        ftp.command_expect("TYPE I", 200, job.text("msg_0276"))?;
        Ok(ftp)
    }

    fn connect(profile: &Profile, folder: &str, job: &Job) -> FtpResult<Self> {
        let mut ftp = Self::login(profile, job)?;
        let reply = ftp.command(&format!("CWD {}", folder))?;
        if reply.code != 250 {
            // Create only if missing. If another client creates it concurrently, CWD still succeeds.
            let create = ftp.command(&format!("MKD {}", folder))?;
            if create.code != 257 && create.code != 250 {
                ftp.command_expect(&format!("CWD {}", folder), 250, job.text("msg_0277"))?;
            } else {
                ftp.command_expect(&format!("CWD {}", folder), 250, job.text("msg_0277"))?;
            }
        }
        Ok(ftp)
    }

    fn read_reply(&mut self) -> FtpResult<Reply> {
        let translate = self.job.1;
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
                    return Err(FtpError::temp(translate("msg_0280")));
                }
                let available = self.control.fill_buf().map_err(|e| FtpError::temp(format!("{}: {e}", translate("msg_0278"))))?;
                if available.is_empty() { return Err(FtpError::temp(translate("msg_0279"))); }
                let n = available.iter().position(|&b| b == b'\n').map_or(available.len(), |i| i + 1);
                if n > 8192 - bytes.len() { return Err(FtpError::temp(translate("msg_0280"))); }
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
        Err(FtpError::temp(translate("msg_0280")))
    }
    fn expect(&mut self, code: u16, label: &str) -> FtpResult<Reply> {
        let r = self.read_reply()?;
        if r.code == code { Ok(r) }
        else if r.code >= 400 && r.code < 500 { Err(FtpError::temp(format!("{label}: {} {}", self.job.text("msg_0281"), r.code))) }
        else { Err(FtpError::permanent(format!("{label}: {} {}", self.job.text("msg_0281"), r.code))) }
    }
    fn command(&mut self, command: &str) -> FtpResult<Reply> {
        self.job.check()?;
        let visible = if command.starts_with("USER ") { "USER ***".into() }
            else if command.starts_with("PASS ") { "PASS ***".into() }
            else { redact(command, &self.username, &self.password) };
        self.job.log(format!("> {visible}"));
        self.writer.write_all(command.as_bytes()).and_then(|_| self.writer.write_all(b"\r\n"))
            .map_err(|e| FtpError::temp(format!("{}: {e}", self.job.text("msg_0282"))))?;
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
        else if reply.code == 530 && command.starts_with("PASS ") {
            Err(FtpError::permanent(format!("{} (530)", self.job.text("msg_0275"))))
        }
        else if reply.code >= 400 && reply.code < 500 { Err(FtpError::temp(format!("{label}: {} {}", self.job.text("msg_0281"), reply.code))) }
        else { Err(FtpError::permanent(format!("{label}: {} {}", self.job.text("msg_0281"), reply.code))) }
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
            n => Err(FtpError::temp(format!("SIZE: {} {n}", self.job.text("msg_0281")))),
        }
    }
    fn grid_exists(&mut self, name: &str) -> FtpResult<bool> {
        let r = self.command(&format!("SIZE {}", name))?;
        match r.code {
            213 => Ok(true),
            550 => Ok(false),
            500 | 502 | 504 => Err(FtpError::permanent(self.job.text("msg_0283"))),
            n => Err(FtpError::temp(format!("{}: FTP {n}", self.job.text("msg_0284")))),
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
                    return Err(FtpError::temp(format!("NLST: {} {}", self.job.text("msg_0281"), finish.code)));
                }
                let names = String::from_utf8_lossy(&listing);
                Ok(names.lines().any(|n| n.trim().to_ascii_lowercase().ends_with(".gpx")))
            }
            550 => Ok(false), // empty directory
            500 | 502 | 504 => { drop(data); drop(registration); self.grid_exists(candidate) }, // NLST unsupported
            n => Err(FtpError::temp(format!("NLST: {} {n}", self.job.text("msg_0281")))),
        }
    }
    /// Receive a bounded data transfer. Do not accept partial content unless
    /// the server also confirms the transfer on the control connection.
    fn receive(&mut self, command: &str, output: &mut impl Write, limit: u64) -> FtpResult<u64> {
        let (mut data, registration) = self.passive_socket()?;
        let reply = self.command(command)?;
        if !matches!(reply.code, 125 | 150) {
            return Err(FtpError::temp(format!("{}: FTP {}", command, reply.code)));
        }
        let mut buf = [0u8; 64 * 1024];
        let mut total = 0u64;
        let deadline = Instant::now() + Duration::from_secs(300);
        loop {
            self.job.check()?;
            if Instant::now() >= deadline { return Err(FtpError::temp(format!("{command}: timeout"))); }
            let n = data.read(&mut buf).map_err(|e| FtpError::temp(format!("FTP data: {e}")))?;
            if n == 0 { break; }
            total += n as u64;
            if total > limit { return Err(FtpError::permanent(self.job.text("kit_ftp_limit"))); }
            output.write_all(&buf[..n]).map_err(|e| FtpError::permanent(e.to_string()))?;
        }
        drop(data);
        drop(registration);
        self.job.check()?;
        let finish = self.read_reply()?;
        if !matches!(finish.code, 226 | 250) {
            return Err(FtpError::temp(format!("{}: FTP {}", command, finish.code)));
        }
        self.job.log(format!("{}: {total} bytes", command.split_whitespace().next().unwrap_or("FTP")));
        Ok(total)
    }

    fn kit_listing(&mut self, folder: &str) -> FtpResult<Vec<String>> {
        // MLSD is preferred because it distinguishes files from directories.
        // Older FTP servers may only support NLST, as used by FoxyUpload.
        let mut listing = Vec::new();
        let (mut data, registration) = self.passive_socket()?;
        let reply = self.command("MLSD")?;
        if matches!(reply.code, 500 | 501 | 502 | 504) {
            drop(data);
            drop(registration);
            self.receive("NLST", &mut listing, 4 * 1024 * 1024)?;
            let names = std::str::from_utf8(&listing)
                .map_err(|_| FtpError::permanent(self.job.text("kit_ftp_names")))?;
            return kit_names(self.job.1, names.lines().map(|line| {
                let line = line.strip_prefix("./").unwrap_or(line);
                line.strip_prefix(folder).and_then(|tail| tail.strip_prefix('/')).unwrap_or(line)
            }));
        }
        if !matches!(reply.code, 125 | 150) {
            return Err(FtpError::temp(format!("MLSD: FTP {}", reply.code)));
        }
        let deadline = Instant::now() + REPLY_TIMEOUT;
        let mut buf = [0u8; 8192];
        loop {
            self.job.check()?;
            if Instant::now() >= deadline { return Err(FtpError::temp("MLSD: timeout")); }
            let n = data.read(&mut buf).map_err(|e| FtpError::temp(format!("MLSD: {e}")))?;
            if n == 0 { break; }
            if listing.len() + n > 4 * 1024 * 1024 {
                return Err(FtpError::permanent(self.job.text("kit_ftp_limit")));
            }
            listing.extend_from_slice(&buf[..n]);
        }
        drop(data);
        drop(registration);
        let finish = self.read_reply()?;
        if !matches!(finish.code, 226 | 250) {
            return Err(FtpError::temp(format!("MLSD: FTP {}", finish.code)));
        }
        let names = std::str::from_utf8(&listing)
            .map_err(|_| FtpError::permanent(self.job.text("kit_ftp_names")))?;
        let mut files = Vec::new();
        for line in names.lines().filter(|line| !line.is_empty()) {
            let (facts, name) = line.split_once(' ')
                .ok_or_else(|| FtpError::permanent(self.job.text("kit_ftp_names")))?;
            if facts.split(';').any(|fact| fact.eq_ignore_ascii_case("type=file")) {
                files.push(name);
            } else if !facts.split(';').any(|fact| ["type=dir", "type=cdir", "type=pdir"].iter()
                .any(|kind| fact.eq_ignore_ascii_case(kind)))
                && ["plt", "wpt", "gpx"].iter().any(|ext| extension(name, ext)) {
                // An unrecognized type might be a grid; do not silently assume
                // that the remote grid is absent.
                return Err(FtpError::permanent(self.job.text("kit_ftp_names")));
            }
        }
        kit_names(self.job.1, files.into_iter())
    }

    fn delete_existing(&mut self, name: &str) -> FtpResult<()> {
        // DELE 550 can mean 'not found' (or no permission); STOR will reveal permission errors.
        let r = self.command(&format!("DELE {}", name))?;
        match r.code {
            250 | 550 => Ok(()),
            n if n >= 500 => Err(FtpError::permanent(format!("DELE: {} {n}", self.job.text("msg_0281")))),
            n => Err(FtpError::temp(format!("DELE: {} {n}", self.job.text("msg_0281")))),
        }
    }
    fn passive_socket(&mut self) -> FtpResult<(TcpStream, SocketGuard)> {
        let peer = self.writer.peer_addr().map_err(|e| FtpError::temp(e.to_string()))?;
        let r = self.command("EPSV")?;
        let port = if r.code == 229 {
            let start = r.body.find('(').ok_or_else(|| FtpError::temp(self.job.text("msg_0285")))?;
            let end = r.body[start..].find(')').map(|p| start + p).ok_or_else(|| FtpError::temp(self.job.text("msg_0285")))?;
            let inner = &r.body[start+1..end];
            inner.trim_matches(|c: char| !c.is_ascii_digit()).parse::<u16>()
                .map_err(|e| FtpError::temp(format!("{}: {e}", self.job.text("msg_0286"))))?
        } else {
            let r = self.command("PASV")?;
            if r.code != 227 { return Err(FtpError::temp(format!("PASV: {} {}", self.job.text("msg_0281"), r.code))); }
            let start = r.body.find('(').ok_or_else(|| FtpError::temp(self.job.text("msg_0287")))?;
            let end = r.body[start..].find(')').map(|p| start + p).ok_or_else(|| FtpError::temp(self.job.text("msg_0287")))?;
            let nums: Vec<u16> = r.body[start+1..end].split(',').map(str::trim).filter_map(|s| s.parse().ok()).collect();
            if nums.len() != 6 || nums[4] > 255 || nums[5] > 255 { return Err(FtpError::temp(self.job.text("msg_0288"))); }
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
            .ok_or_else(|| FtpError::permanent(self.job.text("msg_0289")))?;
        if name.chars().any(|c| c == '\n' || c == '\r' || c == '/') {
            return Err(FtpError::permanent(self.job.text("msg_0290")));
        }
        let mut local = std::fs::File::open(path).map_err(|e| FtpError::permanent(format!("{}: {e}", path.display())))?;
        let length = local.metadata().map_err(|e| FtpError::permanent(e.to_string()))?.len();
        self.delete_existing(name)?;
        let (mut data, registration) = self.passive_socket()?;
        let response = self.command(&format!("STOR {}", name))?;
        if response.code != 125 && response.code != 150 {
            let message = format!("STOR {}: {} {}", name, self.job.text("msg_0281"), response.code);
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
            data.write_all(&buf[..n]).map_err(|e| FtpError::temp(format!("{} {}: {e}", self.job.text("msg_0291"), name)))?;
            sent += n as u64;
            if last_log.elapsed() >= Duration::from_secs(1) {
                self.job.log(format!("STOR: {sent}/{length} bytes"));
                last_log = Instant::now();
            }
        }
        self.job.check()?;
        self.job.log(format!("STOR: {sent}/{length} bytes"));
        data.shutdown(Shutdown::Write).map_err(|e| FtpError::temp(format!("{}: {e}", self.job.text("msg_0292"))))?;
        drop(data);
        drop(registration);
        self.job.log(self.job.text("ftp_wait_transfer_reply"));
        let final_reply = self.read_reply()?;
        if final_reply.code != 226 && final_reply.code != 250 {
            return Err(FtpError::temp(format!("{} STOR {}: {}", self.job.text("msg_0293"), name, final_reply.code)));
        }
        verify_sent_length(self.job.1, name, sent, length)?;
        if let Some(remote_len) = self.remote_size(name)? {
            if length != remote_len { return Err(FtpError::temp(format!("{}: {} {} {} {}", name, self.job.text("msg_0294"), remote_len,
                        self.job.text("msg_0295"), length))); }
        }
        Ok(())
    }
}

// SIZE is optional on FTP servers. The local byte count must agree even if
// the server cannot report the remote size (e.g. a local file was truncated).
fn verify_sent_length(translate: Translate, name: &str, sent: u64, expected: u64) -> FtpResult<()> {
    if sent == expected { return Ok(()); }
    Err(FtpError::temp(format!("STOR {}: {} {} {} {}", name, translate("msg_0294"), sent,
        translate("msg_0295"), expected)))
}

// The kit browser deliberately uses only CWD, listing and RETR. It must not
// call the upload connection helper, which creates missing remote directories.
const GRID_LIMIT: u64 = 32 * 1024 * 1024;
const GRID_BATCH_LIMIT: u64 = 64 * 1024 * 1024;
const GEODATA_LIMIT: u64 = 512 * 1024 * 1024;
const BATCH_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
const KIT_FILE_LIMIT: usize = 10_000;

fn extension(name: &str, ext: &str) -> bool {
    Path::new(name).extension().and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn kit_names<'a>(translate: Translate, names: impl Iterator<Item = &'a str>) -> FtpResult<Vec<String>> {
    let mut result = Vec::new();
    for name in names {
        if !["plt", "wpt", "gpx"].iter().any(|ext| extension(name, ext)) { continue; }
        if !crate::kit_download::safe_name(name) || name.trim_start() != name || name.len() > 240 {
            return Err(FtpError::permanent(translate("kit_ftp_names")));
        }
        result.push(name.to_owned());
        if result.len() > KIT_FILE_LIMIT { return Err(FtpError::permanent(translate("kit_ftp_limit"))); }
    }
    result.sort();
    result.dedup();
    Ok(result)
}

// The named intersections are the actual reference grid. Ignore XML formatting,
// waypoint order, and decorative GPX track lines. No coordinate tolerance is
// assumed: even a shifted node must prevent an automatic import.
fn grid_nodes(mut grid: grid::Grid) -> Vec<grid::Node> {
    grid.nodes.sort_by(|a, b| a.name.cmp(&b.name)
        .then_with(|| a.lat.total_cmp(&b.lat)).then_with(|| a.lon.total_cmp(&b.lon)));
    grid.nodes
}

#[derive(Debug, Clone, PartialEq)]
pub struct KitManifest {
    pub(crate) folder: String,
    files: Vec<String>,
    // None for a GPX which could not be parsed as a reference grid.
    grids: Vec<(String, Option<Vec<grid::Node>>)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridMatch { Missing, Matches, Different }

impl KitManifest {
    pub fn counts(&self) -> (usize, usize) {
        (self.files.iter().filter(|n| extension(n, "plt")).count(),
         self.files.iter().filter(|n| extension(n, "wpt")).count())
    }
    /// Filename comparison only, not a byte/content comparison. Case-fold
    /// conservatively for mobile SAF and case-insensitive local filesystems.
    fn missing_names(&self, existing: &[String]) -> Vec<String> {
        let existing: std::collections::HashSet<_> = existing.iter().map(|name| name.to_lowercase()).collect();
        self.files.iter().filter(|name| !existing.contains(&name.to_lowercase())).cloned().collect()
    }
    pub fn missing_counts(&self, existing: &[String]) -> (usize, usize) {
        let names = self.missing_names(existing);
        (names.iter().filter(|n| extension(n, "plt")).count(),
         names.iter().filter(|n| extension(n, "wpt")).count())
    }
    pub fn compare_grid(&self, local: Option<&grid::Grid>) -> GridMatch {
        if self.grids.is_empty() { return GridMatch::Missing; }
        let Some(local) = local else { return GridMatch::Different; };
        let nodes = grid_nodes(local.clone());
        if !nodes.is_empty() && self.grids.iter().all(|(_, remote)| remote.as_ref() == Some(&nodes)) {
            GridMatch::Matches
        } else { GridMatch::Different }
    }
}

fn enter_kit(profile: &Profile, folder: &str, job: &Job) -> FtpResult<Option<Client>> {
    profile.validate(job.1).map_err(FtpError::permanent)?;
    validate_folder(folder, job.1).map_err(FtpError::permanent)?;
    let mut ftp = Client::login(profile, job)?;
    let reply = ftp.command(&format!("CWD {folder}"))?;
    match reply.code {
        250 => Ok(Some(ftp)),
        550 => { ftp.quit(); Ok(None) },
        code => Err(FtpError::temp(format!("CWD: FTP {code}"))),
    }
}

fn read_kit_manifest(ftp: &mut Client, folder: &str) -> FtpResult<KitManifest> {
    let mut files = Vec::new();
    let mut grids = Vec::new();
    let mut total = 0u64;
    for name in ftp.kit_listing(folder)? {
        if extension(&name, "gpx") {
            let mut bytes = Vec::new();
            total += ftp.receive(&format!("RETR {name}"), &mut bytes, GRID_LIMIT.min(GRID_BATCH_LIMIT - total))?;
            let nodes = grid::Grid::from_gpx(&geoio::text::decode(&bytes)).ok().map(grid_nodes);
            grids.push((name, nodes));
        } else { files.push(name); }
    }
    Ok(KitManifest { folder: folder.into(), files, grids })
}

/// The same cancellable, socket-owning worker mechanism as FoxyUpload. Dropping
/// the pending result (e.g. HTTPS failure) cancels FTP without blocking the GUI.
pub struct KitRead<T> {
    job: Job,
    receiver: tokio::sync::oneshot::Receiver<Result<T, String>>,
    finished: bool,
}
impl<T> Drop for KitRead<T> {
    fn drop(&mut self) {
        if !self.finished { self.job.cancel(); }
    }
}
impl<T: Send + 'static> KitRead<T> {
    fn start(profile: Profile, job: Job, operation: impl FnOnce(&Profile, &Job) -> FtpResult<T> + Send + 'static) -> Self {
        let worker = job.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let spawned = std::thread::Builder::new().name("foxy-ftp-read".into()).spawn(move || {
            let result = operation(&profile, &worker)
                .map_err(|e| redact(&e.message, &profile.username, &profile.password));
            if let Err(error) = &result {
                worker.log(format!("{}: {error}", worker.text("ftp_error")));
            }
            let _ = sender.send(result);
        });
        if let Err(error) = spawned {
            job.log(format!("{}: {error}", job.text("msg_0336")));
        }
        Self { job, receiver, finished: false }
    }
    pub async fn wait(mut self, progress: &crate::kit_download::Progress) -> Result<T, String> {
        let result = tokio::select! {
            result = &mut self.receiver => result,
            _ = progress.cancelled() => {
                self.job.cancel();
                (&mut self.receiver).await
            }
        };
        self.finished = true;
        result.map_err(|_| self.job.text("msg_0336").to_string())?
    }
}

pub fn scan_kit(profile: Profile, folder: String, translate: Translate) -> KitRead<Option<KitManifest>> {
    KitRead::start(profile, Job::new(0, translate), move |profile, job| {
        let Some(mut ftp) = enter_kit(profile, &folder, job)? else { return Ok(None); };
        let manifest = read_kit_manifest(&mut ftp, &folder)?;
        ftp.quit();
        Ok(Some(manifest))
    })
}

// Keep downloads out of the visible tracks folder until every RETR succeeded.
// A name collision must never overwrite a local file; retain the extension and
// add a numeric suffix. On failure roll back only files created by this batch.
fn persist_imports(staged: Vec<(String, tempfile::NamedTempFile)>, directory: &Path, job: &Job) -> FtpResult<Vec<PathBuf>> {
    let mut published = Vec::new();
    let result = (|| {
        for (name, mut file) in staged {
            let path = Path::new(&name);
            let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("geodata");
            let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("plt");
            let mut index = 0;
            loop {
                job.check()?;
                let destination = directory.join(if index == 0 { name.clone() } else { format!("{stem} ({index}).{ext}") });
                match file.persist_noclobber(&destination) {
                    Ok(_) => { published.push(destination); break; }
                    Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists && index < 10_000 => {
                        file = e.file;
                        index += 1;
                    }
                    Err(e) => return Err(FtpError::permanent(e.error.to_string())),
                }
            }
        }
        job.check()?;
        Ok(())
    })();
    if let Err(e) = result {
        for path in &published { let _ = std::fs::remove_file(path); }
        return Err(e);
    }
    Ok(published)
}

pub fn fetch_kit(profile: Profile, manifest: KitManifest, kit: PathBuf, job: Job) -> KitRead<Vec<PathBuf>> {
    fetch_kit_missing(profile, manifest, kit, job, &[])
}

/// Retain the full manifest for both revalidation checks, even when only
/// a subset of its PLT/WPT names is requested.
pub fn fetch_kit_missing(profile: Profile, manifest: KitManifest, kit: PathBuf, job: Job,
    existing: &[String]) -> KitRead<Vec<PathBuf>> {
    let names = manifest.missing_names(existing);
    job.set_total(names.len());
    KitRead::start(profile, job, move |profile, job| {
        job.log(job.text("kit_ftp_fetching"));
        let Some(mut ftp) = enter_kit(profile, &manifest.folder, job)? else {
            return Err(FtpError::permanent(job.text("kit_ftp_changed")));
        };
        // The confirmation applies to the actual listing and grid seen earlier.
        // Recheck before any geodata download and once more before publication.
        if read_kit_manifest(&mut ftp, &manifest.folder)? != manifest {
            return Err(FtpError::permanent(job.text("kit_ftp_changed")));
        }
        let directory = kit.join("10-Tracks");
        std::fs::create_dir_all(&directory).map_err(|e| FtpError::permanent(e.to_string()))?;
        if !std::fs::symlink_metadata(&directory).map_err(|e| FtpError::permanent(e.to_string()))?.file_type().is_dir() {
            return Err(FtpError::permanent(job.text("kit_ftp_names")));
        }
        let mut staged = Vec::new();
        let mut total = 0u64;
        for name in &names {
            job.check()?;
            let mut file = tempfile::NamedTempFile::new_in(&directory).map_err(|e| FtpError::permanent(e.to_string()))?;
            total += ftp.receive(&format!("RETR {name}"), file.as_file_mut(), GEODATA_LIMIT.min(BATCH_LIMIT - total))?;
            staged.push((name.clone(), file));
            job.completed();
        }
        if read_kit_manifest(&mut ftp, &manifest.folder)? != manifest {
            return Err(FtpError::permanent(job.text("kit_ftp_changed")));
        }
        ftp.quit();
        let paths = persist_imports(staged, &directory, job)?;
        job.log(format_message!(job, "kit_ftp_saved", count = paths.len()));
        Ok(paths)
    })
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
            job.log(format_message!(job, "ftp_retry_wait", seconds = seconds));
            job.wait(Duration::from_secs(seconds)).map_err(|e| e.message)?;
        }
        job.check().map_err(|e| e.message)?;
        attempts = attempt;
        job.log(format_message!(job, "ftp_attempt", attempt = attempt, total = RETRIES,
            file = redact(&file.file_name().unwrap_or_default().to_string_lossy(),
                &plan.profile.username, &plan.profile.password)));
        let result: FtpResult<bool> = (|| {
            let mut ftp = Client::connect(&plan.profile, &plan.remote_folder, job)?;
            if grid && !grid_absence_confirmed {
                let name = file.file_name().and_then(|n| n.to_str()).ok_or_else(|| FtpError::permanent(job.text("msg_0296")))?;
                if ftp.any_grid_exists(name)? {
                    job.log(job.text("msg_0307"));
                    ftp.quit();
                    return Ok(true);
                }
                grid_absence_confirmed = true;
            }
            ftp.send_file(file)?;
            job.log(job.text("ftp_file_confirmed"));
            ftp.quit();
            Ok(false)
        })();
        match result {
            Ok(skipped) => return Ok(skipped),
            Err(e) => {
                if job.cancelled() { return Err(job.text("ftp_cancelled").into()); }
                last_error = redact(&e.message, &plan.profile.username, &plan.profile.password);
                job.log(format!("{}: {}", job.text("ftp_error"), last_error));
                if e.permanent { break; }
            }
        }
    }
    Err(format_message!(job, "msg_0401", error = last_error, attempts = attempts))
}

fn upload_batch(plan: Plan, job: &Job) -> Report {
    let mut report = Report::default();
    if let Err(err) = plan.profile.validate(job.1).and_then(|_| validate_folder(&plan.remote_folder, job.1).map(|_| ())) {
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

    fn test_translate(key: &'static str) -> &'static str { key }

    #[test]
    fn missing_names_compare_case_insensitively_without_changing_manifest() {
        let manifest = KitManifest {
            folder: "Kit".into(),
            files: vec!["Lisa.PLT".into(), "Waypoints.wpt".into(), "Veter.plt".into()],
            grids: Vec::new(),
        };
        let existing = vec!["lisa.plt".into(), "WAYPOINTS.WPT".into(), "Unrelated.plt".into()];
        assert_eq!(manifest.missing_counts(&existing), (1, 0));
        assert_eq!(manifest.missing_names(&existing), vec!["Veter.plt".to_owned()]);
        assert_eq!(manifest.counts(), (2, 1));
        assert_eq!(manifest.missing_counts(&[]), (2, 1));
    }

    #[test]
    fn translation_is_owned_by_each_job_and_validation_is_explicit() {
        fn first(key: &'static str) -> &'static str {
            match key {
                "ftp_cancel_requested" => "first",
                "msg_0263" => "missing profile",
                "ftp_retry_wait" => "wait {seconds}",
                _ => key,
            }
        }
        fn second(key: &'static str) -> &'static str {
            match key { "ftp_cancel_requested" => "second", _ => key }
        }
        let a = Job::new(0, first);
        let b = Job::new(0, second);
        a.cancel();
        b.cancel();
        assert!(a.snapshot().log[0].ends_with("first"));
        assert!(b.snapshot().log[0].ends_with("second"));
        assert_eq!(format_message!(a, "ftp_retry_wait", seconds = 4), "wait 4");
        let p = Profile { host: String::new(), port: 21, username: "test".into(), password: "test".into() };
        assert_eq!(p.validate(first).unwrap_err(), "missing profile");
    }

    #[test]
    fn ftp_checks_sent_count_even_without_remote_size() {
        assert!(verify_sent_length(test_translate, "track.plt", 10, 10).is_ok());
        assert!(verify_sent_length(test_translate, "track.plt", 9, 10).is_err());
        assert!(verify_sent_length(test_translate, "track.plt", 11, 10).is_err());
    }

    #[test]
    fn ftp_folder_rejects_traversal() {
        for bad in ["", "..", "foo/bar", "foo\\bar", "hello\nworld"] {
            assert!(validate_folder(bad, test_translate).is_err());
        }
        assert_eq!(validate_folder("Search_2026", test_translate).unwrap(), "Search_2026");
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
        assert!(good.validate(test_translate).is_ok());
        let mut bad = good.clone(); bad.host = "ftp://example.com".into();
        assert!(bad.validate(test_translate).is_err());
        bad.host = "example.com".into(); bad.password = "p\nWORD".into();
        assert!(bad.validate(test_translate).is_err());
    }

    #[test]
    fn kit_ftp_grid_comparison_is_order_independent_and_fail_closed() {
        let local = grid::Grid::from_gpx(r#"<gpx><wpt lat="55" lon="83"><name>A1</name></wpt><wpt lat="56" lon="84"><name>B1</name></wpt></gpx>"#).unwrap();
        let remote = grid::Grid::from_gpx(r#"<gpx><wpt lat="56.0" lon="84.0"><name>B1</name></wpt><wpt lat="55.0" lon="83.0"><name>A1</name></wpt></gpx>"#).unwrap();
        let mut manifest = KitManifest { folder: "kit".into(), files: vec!["a.PLT".into(), "b.wpt".into()],
            grids: vec![("grid.gpx".into(), Some(grid_nodes(remote)))] };
        assert_eq!(manifest.counts(), (1, 1));
        assert_eq!(manifest.compare_grid(Some(&local)), GridMatch::Matches);
        assert_eq!(manifest.compare_grid(None), GridMatch::Different);
        let mut shifted = local.clone();
        shifted.nodes[0].lat += 0.00001;
        assert_eq!(manifest.compare_grid(Some(&shifted)), GridMatch::Different);
        manifest.grids.push(("broken.gpx".into(), None));
        assert_eq!(manifest.compare_grid(Some(&local)), GridMatch::Different);
        manifest.grids.clear();
        assert_eq!(manifest.compare_grid(Some(&local)), GridMatch::Missing);
    }

    #[test]
    fn kit_ftp_names_reject_traversal_and_keep_unicode_and_case() {
        assert!(kit_names(test_translate, ["../grid.gpx"].into_iter()).is_err());
        assert!(kit_names(test_translate, ["a\\b.plt"].into_iter()).is_err());
        assert!(kit_names(test_translate, ["NUL.wpt"].into_iter()).is_err());
        assert_eq!(kit_names(test_translate, ["Лиса.PLT", "points.WpT", "image.png", "points.WpT"].into_iter()).unwrap(),
            vec!["points.WpT".to_string(), "Лиса.PLT".to_string()]);
    }

    #[tokio::test]
    async fn kit_ftp_scan_and_confirmed_fetch_are_read_only_and_preserve_local_files() {
        for legacy in [false, true] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let profile = test_plan(&listener, Vec::new()).profile;
            let server = std::thread::spawn(move || {
                let mut requests = Vec::new();
                for _ in 0..2 {
                    let (mut stream, _) = listener.accept().unwrap();
                    stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                    stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    stream.write_all(b"220 Ready\r\n").unwrap();
                    let mut passive = None;
                    loop {
                        let mut line = String::new();
                        assert!(reader.read_line(&mut line).unwrap() > 0);
                        let cmd = line.trim_end();
                        let (verb, arg) = cmd.split_once(' ').unwrap_or((cmd, ""));
                        match verb {
                            "USER" => stream.write_all(b"331 test-user accepted\r\n").unwrap(),
                            "PASS" => stream.write_all(b"230 test-password accepted\r\n").unwrap(),
                            "TYPE" => stream.write_all(b"200 Binary\r\n").unwrap(),
                            "CWD" => { assert_eq!(arg, "kit"); stream.write_all(b"250 OK\r\n").unwrap(); }
                            "EPSV" => {
                                let data = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                                write!(stream, "229 Entering Extended Passive Mode (|||{}|)\r\n", data.local_addr().unwrap().port()).unwrap();
                                passive = Some(data);
                            }
                            "MLSD" if legacy => {
                                drop(passive.take());
                                stream.write_all(b"502 Unsupported\r\n").unwrap();
                            }
                            "MLSD" | "NLST" | "RETR" => {
                                let content: &[u8] = match (verb, arg) {
                                    ("MLSD", _) => b"type=file; track.PLT\r\ntype=file; points.wpt\r\ntype=file; grid.gpx\r\ntype=dir; directory.plt\r\n",
                                    ("NLST", _) => b"track.PLT\r\npoints.wpt\r\ngrid.gpx\r\n",
                                    ("RETR", "track.PLT") => b"new track",
                                    ("RETR", "points.wpt") => b"points",
                                    ("RETR", "grid.gpx") => b"<gpx><wpt lat=\"55\" lon=\"83\"><name>A1</name></wpt></gpx>",
                                    _ => panic!("unexpected data command: {cmd}"),
                                };
                                requests.push(cmd.to_owned());
                                stream.write_all(b"150 Opening data\r\n").unwrap();
                                let (mut data, _) = passive.take().unwrap().accept().unwrap();
                                data.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
                                data.write_all(content).unwrap();
                                drop(data);
                                stream.write_all(b"226 Transfer complete\r\n").unwrap();
                            }
                            "QUIT" => { stream.write_all(b"221 Bye\r\n").unwrap(); break; }
                            _ => panic!("read-only client sent unexpected command: {cmd}"),
                        }
                    }
                }
                requests
            });
            let progress = crate::kit_download::Progress::default();
            let manifest = scan_kit(profile.clone(), "kit".into(), test_translate).wait(&progress).await.unwrap().unwrap();
            assert_eq!(manifest.counts(), (1, 1));
            let local = grid::Grid::from_gpx(r#"<gpx><wpt lat="55" lon="83"><name>A1</name></wpt></gpx>"#).unwrap();
            assert_eq!(manifest.compare_grid(Some(&local)), GridMatch::Matches);
            let kit = tempfile::tempdir().unwrap();
            let tracks = kit.path().join("10-Tracks");
            std::fs::create_dir(&tracks).unwrap();
            std::fs::write(tracks.join("track.PLT"), b"old track").unwrap();
            // The interactive download gets a fresh journal, not the background scan journal.
            let job = Job::new(0, test_translate);
            assert!(job.snapshot().log.is_empty());
            let paths = fetch_kit(profile, manifest, kit.path().to_path_buf(), job.clone()).wait(&progress).await.unwrap();
            let fetched = job.snapshot();
            assert!(!fetched.cancelled);
            assert_eq!((fetched.completed, fetched.total), (2, 2));
            assert!(fetched.log.iter().any(|line| line.contains("> RETR track.PLT")));
            assert!(fetched.log.iter().any(|line| line.contains("< 226 Transfer complete")));
            assert_eq!(fetched.log.iter().filter(|line| line.contains("> CWD kit")).count(), 1);
            assert!(fetched.log.iter().any(|line| line.contains("> USER ***")));
            assert!(fetched.log.iter().any(|line| line.contains("> PASS ***")));
            assert!(fetched.log.iter().all(|line| !line.contains("test-user") && !line.contains("test-password")));
            assert_eq!(paths.len(), 2);
            assert_eq!(std::fs::read(tracks.join("track.PLT")).unwrap().as_slice(), b"old track");
            assert_eq!(std::fs::read(tracks.join("track (1).PLT")).unwrap().as_slice(), b"new track");
            assert_eq!(std::fs::read(tracks.join("points.wpt")).unwrap().as_slice(), b"points");
            assert!(!tracks.join("grid.gpx").exists());
            let requests = server.join().unwrap();
            assert_eq!(requests.iter().filter(|cmd| *cmd == "RETR track.PLT").count(), 1);
            assert_eq!(requests.iter().filter(|cmd| *cmd == "RETR points.wpt").count(), 1);
            assert_eq!(requests.iter().filter(|cmd| *cmd == "RETR grid.gpx").count(), 3);
            assert!(requests[1] == "RETR grid.gpx"); // scan retrieved only the grid
        }
    }

    #[tokio::test]
    async fn kit_ftp_missing_folder_is_not_created() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let profile = test_plan(&listener, Vec::new()).profile;
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            stream.write_all(b"220 Ready\r\n").unwrap();
            for (verb, response) in [("USER", "331 Password\r\n"), ("PASS", "230 OK\r\n"),
                ("TYPE", "200 Binary\r\n"), ("CWD", "550 Not found\r\n"), ("QUIT", "221 Bye\r\n")] {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                assert_eq!(line.split_whitespace().next(), Some(verb));
                stream.write_all(response.as_bytes()).unwrap();
            }
        });
        assert!(scan_kit(profile, "missing".into(), test_translate).wait(&crate::kit_download::Progress::default()).await.unwrap().is_none());
        server.join().unwrap();
    }

    #[tokio::test]
    async fn kit_ftp_read_error_and_cancel_keep_log() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let profile = test_plan(&listener, Vec::new()).profile;
        let job = Job::new(0, test_translate);
        let read: KitRead<()> = KitRead::start(profile.clone(), job.clone(), |profile, _| {
            Err(FtpError::permanent(format!("server rejected {} / {}", profile.username, profile.password)))
        });
        let progress = crate::kit_download::Progress::default();
        assert_eq!(read.wait(&progress).await.unwrap_err(), "server rejected *** / ***");
        let snapshot = job.snapshot();
        assert!(!snapshot.cancelled);
        assert!(snapshot.log.iter().any(|line| line.contains("server rejected *** / ***")));
        assert!(snapshot.log.iter().all(|line| !line.contains("test-user") && !line.contains("test-password")));

        let job = Job::new(0, test_translate);
        let read = KitRead::start(profile, job.clone(), |_, job| job.wait(Duration::from_secs(30)));
        let progress = crate::kit_download::Progress::default();
        progress.cancel();
        assert!(read.wait(&progress).await.is_err());
        let snapshot = job.snapshot();
        assert!(snapshot.cancelled);
        assert!(snapshot.log.len() >= 2); // cancellation request and final error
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
        let job = Job::start(plan, test_translate);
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
        let job = Job::start(plan, test_translate);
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
        let job = Job::new(1, test_translate);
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
