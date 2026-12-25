//! Only this boundary knows about Android document URIs and JNI.
use crate::settings::DocumentRef;
use jni::{
    JavaVM,
    objects::{JObject, JString, JValue},
};
use slint::android::AndroidApp;
use std::{fs::File, os::fd::FromRawFd, path::PathBuf};

pub enum Selection {
    Pending(String),
    Cancelled,
    Failed(String),
    File(File, DocumentRef),
    Root(DocumentRef),
    Kit {
        path: PathBuf,
        document: DocumentRef,
    },
    Geodata(PathBuf),
    SessionSaved {
        name: String,
        warning: String,
    },
    ClearSession,
    DeleteObjects,
    Download {
        input: String,
        extended: bool,
        ftp: Option<foxy_services::ftp::Profile>,
    },
    FtpSaved(String),
    WikimapiaSaved(String),
    FtpProfile(foxy_services::ftp::Profile),
    FtpConfirmed(bool),
    FtpPublished(String),
}

#[derive(Clone, Copy)]
pub enum Request<'a> {
    ChooseRoot,
    ChooseImg(&'a str),
    ChooseKit(&'a str),
    ChooseRemote(&'a str),
    EditFtp,
    EditWikimapia,
    PublishKit {
        root: &'a str,
        path: &'a str,
    },
    ChooseSession(&'a str),
    ReopenKit {
        root: &'a str,
        name: &'a str,
    },
    SaveSession {
        root: &'a str,
        path: &'a str,
        suggested: &'a str,
    },
    ConfirmClearSession,
    ConfirmDeleteObjects(&'a str),
    ReopenImg {
        root: &'a str,
        uri: &'a str,
    },
    ChooseGeodata {
        root: &'a str,
        kit: &'a str,
        name: &'a str,
        excluded: &'a str,
    },
    ConfirmFtp(&'a str, bool),
    FtpNotice(&'a str),
    PublishFtp {
        root: &'a str,
        kit: &'a str,
        name: &'a str,
        path: &'a str,
        missing_only: bool,
    },
    Poll,
    ReleaseRoot(&'a str),
}

pub fn picker(app: &AndroidApp, request: Request<'_>) -> Selection {
    match call(app, request) {
        Ok(result) => result,
        Err(err) => Selection::Failed(format!("Диалог Android: {err}")),
    }
}

fn call(app: &AndroidApp, request: Request<'_>) -> jni::errors::Result<Selection> {
    // SAFETY: AndroidApp keeps the VM and its global Activity reference alive
    // for this call.
    let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }?;
    let mut env = vm.attach_current_thread()?;
    let result = env.with_local_frame(8, |env| {
        // SAFETY: this thread is attached. Wrap a fresh local reference, never
        // the Activity's global reference. The local frame releases it on return.
        let activity = unsafe {
            let raw = env.get_raw();
            let local = (**raw)
                .NewLocalRef
                .ok_or(jni::errors::Error::JNIEnvMethodNotFound("NewLocalRef"))?;
            JObject::from_raw(local(raw, app.activity_as_ptr().cast()))
        };
        if activity.is_null() {
            return Err(jni::errors::Error::NullPtr("FoxyActivity"));
        }
        match request {
            Request::ChooseRoot => {
                env.call_method(&activity, "chooseRoot", "()V", &[])?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::EditWikimapia => {
                env.call_method(&activity, "editWikimapia", "()V", &[])?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::EditFtp => {
                env.call_method(&activity, "editFtp", "()V", &[])?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::ConfirmClearSession => {
                env.call_method(&activity, "confirmClearSession", "()V", &[])?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::ConfirmDeleteObjects(message) => {
                let message = JObject::from(env.new_string(message)?);
                env.call_method(&activity, "confirmDeleteObjects", "(Ljava/lang/String;)V",
                    &[JValue::Object(&message)])?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::ConfirmFtp(message, _) | Request::FtpNotice(message) => {
                let allow = matches!(request, Request::ConfirmFtp(..));
                let missing = matches!(request, Request::ConfirmFtp(_, true));
                let message = JObject::from(env.new_string(message)?);
                env.call_method(
                    &activity,
                    "confirmFtp",
                    "(Ljava/lang/String;ZZ)V",
                    &[JValue::Object(&message), JValue::Bool(u8::from(allow)), JValue::Bool(u8::from(missing))],
                )?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::ChooseImg(uri)
            | Request::ChooseRemote(uri)
            | Request::ChooseKit(uri)
            | Request::ChooseSession(uri)
            | Request::ReleaseRoot(uri) => {
                let method = match request {
                    Request::ChooseImg(_) => "chooseImg",
                    Request::ChooseKit(_) => "chooseKit",
                    Request::ChooseRemote(_) => "chooseRemote",
                    Request::ChooseSession(_) => "chooseSession",
                    _ => "releaseRoot",
                };
                let uri = JObject::from(env.new_string(uri)?);
                env.call_method(
                    &activity,
                    method,
                    "(Ljava/lang/String;)V",
                    &[JValue::Object(&uri)],
                )?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::ReopenImg { root, uri }
            | Request::ReopenKit { root, name: uri }
            | Request::PublishKit { root, path: uri } => {
                let method = match request {
                    Request::ReopenImg { .. } => "reopenImg",
                    Request::PublishKit { .. } => "publishKit",
                    _ => "reopenKit",
                };
                let root = JObject::from(env.new_string(root)?);
                let uri = JObject::from(env.new_string(uri)?);
                env.call_method(
                    &activity,
                    method,
                    "(Ljava/lang/String;Ljava/lang/String;)V",
                    &[JValue::Object(&root), JValue::Object(&uri)],
                )?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::SaveSession {
                root,
                path,
                suggested,
            } => {
                let root = JObject::from(env.new_string(root)?);
                let path = JObject::from(env.new_string(path)?);
                let suggested = JObject::from(env.new_string(suggested)?);
                env.call_method(
                    &activity,
                    "saveSession",
                    "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
                    &[
                        JValue::Object(&root),
                        JValue::Object(&path),
                        JValue::Object(&suggested),
                    ],
                )?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::ChooseGeodata { root, kit, name, excluded } => {
                let root = JObject::from(env.new_string(root)?);
                let kit = JObject::from(env.new_string(kit)?);
                let name = JObject::from(env.new_string(name)?);
                let excluded = JObject::from(env.new_string(excluded)?);
                env.call_method(&activity, "chooseGeoSource",
                    "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
                    &[JValue::Object(&root), JValue::Object(&kit), JValue::Object(&name),
                      JValue::Object(&excluded)])?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::PublishFtp { root, kit, name, path, missing_only } => {
                let root = JObject::from(env.new_string(root)?);
                let kit = JObject::from(env.new_string(kit)?);
                let name = JObject::from(env.new_string(name)?);
                let path = JObject::from(env.new_string(path)?);
                env.call_method(&activity, "publishFtp",
                    "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Z)V",
                    &[JValue::Object(&root), JValue::Object(&kit), JValue::Object(&name),
                      JValue::Object(&path), JValue::Bool(u8::from(missing_only))])?;
                return Ok(Selection::Pending(String::new()));
            }
            Request::Poll => {}
        }
        let string = |env: &mut jni::JNIEnv<'_>, method| -> jni::errors::Result<String> {
            let value = JString::from(
                env.call_method(&activity, method, "()Ljava/lang/String;", &[])?
                    .l()?,
            );
            Ok(env.get_string(&value)?.into())
        };
        let fd = env.call_method(&activity, "takeImgFd", "()I", &[])?.i()?;
        let file = match fd {
            -1 => return Ok(Selection::Pending(string(env, "importProgress")?)),
            -2 => return Ok(Selection::Cancelled),
            -4 => {
                return Ok(Selection::Kit {
                    path: PathBuf::from(string(env, "documentReference")?),
                    document: DocumentRef {
                        name: string(env, "imgLabel")?,
                        uri: string(env, "kitReference")?,
                    },
                });
            }
            -6 => {
                return Ok(Selection::Geodata(PathBuf::from(string(
                    env,
                    "documentReference",
                )?)));
            }
            -5 => {
                return Ok(Selection::Root(DocumentRef {
                    name: string(env, "imgLabel")?,
                    uri: string(env, "documentReference")?,
                }));
            }
            -7 => {
                return Ok(Selection::SessionSaved {
                    name: string(env, "imgLabel")?,
                    warning: string(env, "documentReference")?,
                });
            }
            -8 => return Ok(Selection::ClearSession),
            -14 => return Ok(Selection::DeleteObjects),
            -9 => {
                let profile = string(env, "takeDownloadCredentials")?;
                let ftp = if profile.is_empty() {
                    None
                } else {
                    match serde_json::from_str::<foxy_services::ftp::Profile>(&profile) {
                        Ok(profile) => Some(profile),
                        Err(_) => return Ok(Selection::Failed("Некорректный FTP-профиль".into())),
                    }
                };
                return Ok(Selection::Download {
                    input: string(env, "imgLabel")?,
                    extended: string(env, "documentReference")? == "1",
                    ftp,
                });
            }
            -10 => return Ok(Selection::FtpSaved(string(env, "imgLabel")?)),
            -16 => return Ok(Selection::WikimapiaSaved(string(env, "imgLabel")?)),
            -11 => {
                let profile = string(env, "takeDownloadCredentials")?;
                return Ok(
                    match serde_json::from_str::<foxy_services::ftp::Profile>(&profile) {
                        Ok(profile) => Selection::FtpProfile(profile),
                        Err(_) => Selection::Failed("Некорректный FTP-профиль".into()),
                    },
                );
            }
            -12 => return Ok(Selection::FtpConfirmed(false)),
            -15 => return Ok(Selection::FtpConfirmed(true)),
            -13 => return Ok(Selection::FtpPublished(string(env, "imgLabel")?)),
            // SAFETY: takeImgFd detaches a live descriptor once. Adopt it before
            // any other fallible operation so an error also closes the file.
            0.. => Some(unsafe { File::from_raw_fd(fd) }),
            _ => None,
        };
        let label = string(env, "imgLabel")?;
        Ok(match file {
            Some(file) => Selection::File(
                file,
                DocumentRef {
                    name: label,
                    uri: string(env, "documentReference")?,
                },
            ),
            None => Selection::Failed(label),
        })
    });
    if result.is_err() {
        let _ = env.exception_clear();
    }
    result
}

/// Holds a global Activity reference for the HTTP worker, not a local JNI
/// reference tied to the event loop. The destination is immutable per run.
pub struct DropTarget {
    bridge: ActivityBridge,
    source: crate::session::KitSource,
    closed: std::sync::atomic::AtomicBool,
    saved: std::sync::atomic::AtomicUsize,
    error: std::sync::Mutex<String>,
    gate: std::sync::Mutex<()>,
}

struct ActivityBridge {
    vm: JavaVM,
    activity: jni::objects::GlobalRef,
}
impl ActivityBridge {
    fn new(app: &AndroidApp) -> jni::errors::Result<Self> {
        // AndroidApp owns the VM and Activity while the reference is created.
        let vm = unsafe { JavaVM::from_raw(app.vm_as_ptr().cast()) }?;
        let activity = {
            let mut env = vm.attach_current_thread()?;
            env.with_local_frame(4, |env| {
                let local = unsafe {
                    let raw = env.get_raw();
                    let new_ref = (**raw).NewLocalRef
                        .ok_or(jni::errors::Error::JNIEnvMethodNotFound("NewLocalRef"))?;
                    JObject::from_raw(new_ref(raw, app.activity_as_ptr().cast()))
                };
                if local.is_null() {
                    return Err(jni::errors::Error::NullPtr("FoxyActivity"));
                }
                env.new_global_ref(local)
            })?
        };
        Ok(Self { vm, activity })
    }
    fn call(&self, method: &str, args: &[&str]) -> Result<String, String> {
        let mut env = self.vm.attach_current_thread().map_err(|e| e.to_string())?;
        let result: jni::errors::Result<String> = env.with_local_frame(16, |env| {
            let objects = args.iter().map(|arg| env.new_string(*arg).map(JObject::from))
                .collect::<jni::errors::Result<Vec<_>>>()?;
            let values = objects.iter().map(JValue::Object).collect::<Vec<_>>();
            let signature = format!("({})Ljava/lang/String;", "Ljava/lang/String;".repeat(args.len()));
            let string = JString::from(env.call_method(self.activity.as_obj(), method, signature, &values)?.l()?);
            Ok(env.get_string(&string)?.into())
        });
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        result.map_err(|e| e.to_string())
    }
}
/// Only private, decrypted credentials needed by the map worker cross JNI.
pub fn wikimapia_key(app: &AndroidApp) -> Result<String, &'static str> {
    let bridge = ActivityBridge::new(app).map_err(|_| "wm_key_error")?;
    let result = bridge.call("readWikimapiaForMap", &[]).map_err(|_| "wm_key_error")?;
    let key = result.strip_prefix("ok:").ok_or("wm_key_error")?.trim();
    if key.is_empty() { Err("wm_key_missing") } else { Ok(key.to_owned()) }
}

pub fn open_wikimapia_url(app: &AndroidApp, url: &str) -> Result<(), &'static str> {
    let bridge = ActivityBridge::new(app).map_err(|_| "Не удалось открыть Wikimapia")?;
    let result = bridge.call("openWikimapiaUrl", &[url]).map_err(|_| "Не удалось открыть Wikimapia")?;
    if result == "ok" { Ok(()) } else { Err("Не удалось открыть Wikimapia") }
}

/// FTP name comparison and upload preparation own a stable SAF destination.
/// The bridge runs in a worker, just like DropTarget and SyncStorage.
pub struct FtpStorage {
    bridge: ActivityBridge,
    source: crate::session::KitSource,
}

impl FtpStorage {
    pub fn new(app: &AndroidApp, source: crate::session::KitSource) -> Result<Self, String> {
        Ok(Self { bridge: ActivityBridge::new(app).map_err(|e| e.to_string())?, source })
    }
    pub fn local_names(&self) -> Result<Vec<String>, String> {
        let source = &self.source;
        let result = self.bridge.call("ftpLocalNames", &[
            &source.root, &source.document.uri, &source.document.name,
        ])?;
        serde_json::from_str(&result).map_err(|_| result)
    }
    pub fn profile(&self) -> Result<foxy_services::ftp::Profile, String> {
        let json = self.bridge.call("readFtpForUpload", &[])
            .map_err(|_| "FTP-профиль недоступен. Проверьте настройки.".to_owned())?;
        serde_json::from_str(&json).map_err(|_| "Настройте FTP-профиль в настройках приложения.".into())
    }
    pub fn publish(&self, directory: &std::path::Path) -> Result<Vec<String>, String> {
        let source = &self.source;
        let result = self.bridge.call("publishUpload", &[
            &source.root, &source.document.uri, &source.document.name,
            directory.to_str().ok_or("Некорректный путь подготовки FTP")?,
        ])?;
        serde_json::from_str(&result).map_err(|_| result)
    }
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct WptDestination {
    pub directory: String,
    pub parent_id: String,
    pub name: String,
    pub file_id: String,
}

impl WptDestination {
    pub fn relative(&self) -> String {
        if self.directory.is_empty() { self.name.clone() }
        else { format!("{}/{}", self.directory, self.name) }
    }
}

impl FtpStorage {
    pub fn begin_wpt_choice(&self, stage: &std::path::Path, mode: &str, daily: &str) -> Result<(), String> {
        let source = &self.source;
        let result = self.bridge.call("beginWptChoice", &[
            &source.root, &source.document.uri, &source.document.name,
            stage.to_str().ok_or("Некорректная подготовка WPT")?, mode, daily,
        ])?;
        if result.is_empty() { Ok(()) } else { Err(result) }
    }

    pub fn publish_wpt(&self, stage: &std::path::Path, destination: &WptDestination,
        changed: bool) -> Result<String, String> {
        let source = &self.source;
        let target = serde_json::to_string(destination).map_err(|e| e.to_string())?;
        let result = self.bridge.call("publishWpt", &[
            &source.root, &source.document.uri, &source.document.name,
            stage.to_str().ok_or("Некорректная подготовка WPT")?, &target,
            if changed { "write" } else { "verify" },
        ])?;
        if let Some(warning) = result.strip_prefix("ok:") { Ok(warning.to_owned()) }
        else { Err(result.strip_prefix("error:").unwrap_or(&result).to_owned()) }
    }
}

pub enum WptSelection { Pending, Cancelled, Destination(WptDestination) }

pub fn poll_wpt_choice(app: &AndroidApp) -> Result<WptSelection, String> {
    let status = ActivityBridge::new(app).map_err(|e| e.to_string())?.call("pollWptChoice", &[])?;
    match status.as_str() {
        "pending" => Ok(WptSelection::Pending),
        "cancelled" => Ok(WptSelection::Cancelled),
        _ if status.starts_with("error:") => Err(status[6..].to_owned()),
        _ => serde_json::from_str(&status).map(WptSelection::Destination)
            .map_err(|_| "Некорректный выбор WPT".into()),
    }
}

/// Native delivery receives only a completed private export file.
pub fn begin_export(app: &AndroidApp, path: &std::path::Path, save: bool,
    source: Option<&crate::session::KitSource>) -> Result<(), String> {
    let path = path.to_str().ok_or("Некорректный путь экспорта")?;
    let (root, kit, name) = source.map(|s| (s.root.as_str(), s.document.uri.as_str(),
        s.document.name.as_str())).unwrap_or(("", "", ""));
    let bridge = ActivityBridge::new(app).map_err(|e| e.to_string())?;
    let result = bridge.call("beginExport", &[path, if save { "save" } else { "share" }, root, kit, name])?;
    if result.is_empty() { Ok(()) } else { Err(result) }
}

pub fn poll_export(app: &AndroidApp) -> Result<String, String> {
    ActivityBridge::new(app).map_err(|e| e.to_string())?.call("pollExport", &[])
}

/// Set the native dialog theme and read Android's effective system night mode.
pub fn apply_theme(app: &AndroidApp, mode: &str) -> Result<bool, String> {
    let result = ActivityBridge::new(app).map_err(|e| e.to_string())?
        .call("applyFoxyTheme", &[mode])?;
    match result.as_str() {
        "dark" => Ok(true),
        "light" => Ok(false),
        _ => Err("Некорректный ответ Android о теме".into()),
    }
}

/// Android TextView provides touch selection handles without enabling editing.
pub fn select_property_source(app: &AndroidApp, source: &str) -> Result<(), String> {
    let result = ActivityBridge::new(app).map_err(|e| e.to_string())?
        .call("selectPropertySource", &[source])?;
    if result.is_empty() { Ok(()) } else { Err(result) }
}

pub fn copy_coordinate_text(app: &AndroidApp, text: &str) -> Result<(), String> {
    let result = ActivityBridge::new(app).map_err(|e| e.to_string())?
        .call("copyCoordinateText", &[text])?;
    if result.is_empty() { Ok(()) } else { Err(result) }
}

pub fn list_haptic(app: &AndroidApp) {
    if let Ok(bridge) = ActivityBridge::new(app) { let _ = bridge.call("listHaptic", &[]); }
}

pub fn open_url(app: &AndroidApp, url: &str) -> Result<(), String> {
    let result = ActivityBridge::new(app).map_err(|e| e.to_string())?
        .call("openUrl", &[url])?;
    if result.is_empty() { Ok(()) } else { Err(result) }
}

pub fn drop_ips(app: &AndroidApp) -> Vec<std::net::Ipv4Addr> {
    ActivityBridge::new(app).map_err(|e| e.to_string())
        .and_then(|b| b.call("localDropIps", &[]))
        .unwrap_or_default().lines().filter_map(|line| line.parse().ok()).collect()
}
impl DropTarget {
    pub fn new(app: &AndroidApp, source: crate::session::KitSource) -> Result<Self, String> {
        Ok(Self {
            bridge: ActivityBridge::new(app).map_err(|e| e.to_string())?,
            source, closed: false.into(), saved: 0.into(),
            error: Default::default(), gate: Default::default(),
        })
    }
    pub fn close(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::Release);
    }
    pub fn closed(&self) -> bool {
        self.closed.load(std::sync::atomic::Ordering::Acquire)
    }
    pub fn saved(&self) -> usize {
        self.saved.load(std::sync::atomic::Ordering::Relaxed)
    }
    pub fn error(&self) -> String {
        self.error.lock().map(|e| e.clone()).unwrap_or_default()
    }
    pub fn probe(&self) -> Result<(), String> {
        let source = &self.source;
        let result = self.bridge.call("prepareDrop", &[&source.root, &source.document.uri, &source.document.name])?;
        if result.is_empty() { Ok(()) } else { Err(result) }
    }
    pub fn publish(&self, path: &std::path::Path, name: &str) -> std::io::Result<()> {
        let _guard = self.gate.lock().map_err(|_| std::io::Error::other("FoxyDrop storage lock"))?;
        if self.closed() {
            return Err(std::io::Error::other("FoxyDrop stopped"));
        }
        let source = &self.source;
        let result = self.bridge.call("publishDrop", &[
            &source.root, &source.document.uri, &source.document.name,
            path.to_str().ok_or_else(|| std::io::Error::other("Invalid staging path"))?, name,
        ]).and_then(|s| if s.is_empty() { Ok(()) } else { Err(s) });
        match result {
            Ok(()) => {
                self.saved.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Ok(())
            }
            Err(e) => {
                if let Ok(mut error) = self.error.lock() { *error = e.clone(); }
                Err(std::io::Error::other(e))
            }
        }
    }
}

/// Shared FoxySync scans ordinary paths in a private persistent mirror.
/// The public Android tree is accessed only through this bridge.
pub struct SyncStorage {
    bridge: ActivityBridge,
    source: crate::session::KitSource,
    tracks: PathBuf,
    closed: std::sync::atomic::AtomicBool,
    foreground_finished: std::sync::atomic::AtomicBool,
}

impl SyncStorage {
    pub fn new(app: &AndroidApp, source: crate::session::KitSource, tracks: PathBuf) -> Result<Self, String> {
        let bridge = ActivityBridge::new(app).map_err(|e| e.to_string())?;
        let result = bridge.call("beginSync", &[])?;
        if !result.is_empty() { return Err(result); }
        Ok(Self { bridge, source, tracks, closed: false.into(), foreground_finished: false.into() })
    }

    pub fn close(&self) {
        if !self.closed.swap(true, std::sync::atomic::Ordering::AcqRel) {
            let _ = self.bridge.call("cancelSync", &[]);
        }
    }

    pub fn await_foreground(&self) -> Result<(), String> {
        self.foreground_call("awaitSyncForeground")
    }

    pub fn foreground_status(&self) -> Result<(), String> {
        self.foreground_call("syncForegroundStatus")
    }

    fn foreground_call(&self, method: &str) -> Result<(), String> {
        if self.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err("FoxySync остановлен".into());
        }
        let result = self.bridge.call(method, &[])?;
        if result.is_empty() { Ok(()) } else { Err(result) }
    }

    pub fn finish_foreground(&self) {
        self.close();
        if !self.foreground_finished.swap(true, std::sync::atomic::Ordering::AcqRel) {
            let _ = self.bridge.call("finishSync", &[]);
        }
    }

    fn call(&self, method: &str, extra: &[&str]) -> Result<(), String> {
        if self.closed.load(std::sync::atomic::Ordering::Acquire) {
            return Err("FoxySync остановлен".into());
        }
        let source = &self.source;
        let mut args = vec![source.root.as_str(), source.document.uri.as_str(), source.document.name.as_str(),
            self.tracks.to_str().ok_or("Некорректный путь кэша FoxySync")?];
        args.extend_from_slice(extra);
        let result = self.bridge.call(method, &args)?;
        if result.is_empty() { Ok(()) } else { Err(result) }
    }
}

impl Drop for SyncStorage {
    fn drop(&mut self) { self.finish_foreground(); }
}

impl foxy_services::foxysync::Storage for SyncStorage {
    fn refresh(&self, channel: foxy_services::foxysync::Channel) -> Result<(), String> {
        use foxy_services::foxysync::Channel;
        self.call("refreshSync", &[match channel {
            Channel::Tracks => "tracks", Channel::Exchange => "exchange",
        }])
    }
    fn matches_public(&self, relative: &std::path::Path) -> Result<bool, String> {
        match self.call("checkSync", &[relative.to_str().ok_or("Некорректный относительный путь")?]) {
            Ok(()) => Ok(true),
            Err(e) if e == "changed" => Ok(false),
            Err(e) => Err(e),
        }
    }
    fn publish(&self, temp: &std::path::Path, relative: &std::path::Path, replace_owned: bool) -> Result<(), String> {
        self.call("publishSync", &[
            temp.to_str().ok_or("Некорректный временный путь")?,
            relative.to_str().ok_or("Некорректный относительный путь")?,
            if replace_owned { "true" } else { "false" },
        ])
    }
}
