//! Own the selected basemap, local kit overlays, asynchronous document requests
//! and private autosave. Platform access remains in document.rs.
use crate::{
    AndroidWindow, MapChoice, TileView,
    desktop_tiles::DesktopCache,
    desktop_dem::DemDisplay,
    desktop_utm::UtmDisplay,
    desktop_wikimapia::WikimapiaDisplay,
    document::{self, Request, Selection},
    geo_layer::GeoLayer,
    geodata::{self, Dataset, Prepared, Stage},
    img_view::Viewer,
    kit::{Candidate, Kit},
    map::{self, Camera, Viewport},
    mobile_lists::{Change, ListAction, Lists},
    mobile_map_pick::{Picker, Target as PickTarget},
    mobile_history::History,
    mobile_export::ObjectId,
    mobile_upload::{Draft as UploadDraft, Batch as UploadBatch},
    mobile_cleanup::{self, Review, ResultView},
    mobile_drawing::Drawing,
    mobile_geometry_edit::Editor as GeometryEditor,
    session::{self, DisplayState, KitSource, Layer, NamedSession, NamedView, Session},
    settings::{DocumentRef, Settings, ThemeMode},
};
use foxy_services::{ftp, kit_download, online_tiles::BasemapSource};
use slint::VecModel;
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

const TRANSLATIONS_JSON: &str = include_str!("../../foxy-slint/assets/translation.json");

/// App version for the update check, like the desktop FOXY_APP_VERSION.
pub(crate) const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Desktop translation table (foxy-slint/assets/translation.json), Russian.
/// The mobile UI is Russian-only today; en values join when i18n arrives.
pub(crate) fn tr(key: &str) -> String {
    use std::sync::OnceLock;
    static TABLE: OnceLock<serde_json::Map<String, serde_json::Value>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        serde_json::from_str(TRANSLATIONS_JSON).expect("FoxyXplorer translations")
    });
    table.get(key)
        .and_then(|entry| entry.get("ru"))
        .and_then(|value| value.as_str())
        .unwrap_or(key)
        .to_owned()
}

/// Licenses and map sources, same order as the desktop About reader.
fn license_text() -> String {
    [
        "about.gpl_title", "licenses.gpl", "about.sources", "licenses.intro",
        "licenses.garmin", "licenses.hot", "licenses.otm", "licenses.sentinel",
        "licenses.esri", "licenses.dem", "licenses.wikimapia", "licenses.lucide",
        "licenses.feather",
    ].map(tr).join("\n\n")
}

fn update_message(status: &foxy_services::update_check::Status) -> String {
    use foxy_services::update_check::Status;
    match status {
        Status::NotChecked | Status::Checking => String::new(),
        Status::UpToDate => tr("about.current"),
        Status::NoReleases => tr("about.empty"),
        Status::Failed => tr("about.failed"),
        Status::Available(tag) => tr("about.available").replace("{version}", tag),
    }
}

thread_local! {
    static UPDATE_WORKER: RefCell<Option<mpsc::Receiver<foxy_services::update_check::Status>>> =
        const { RefCell::new(None) };
    static UPDATE_STATUS: RefCell<foxy_services::update_check::Status> =
        const { RefCell::new(foxy_services::update_check::Status::NotChecked) };
}

pub enum Action {
    ChooseRoot,
    ChooseImg,
    ClearImg,
    ChooseKit,
    ChooseRemote,
    EditFtp,
    EditWikimapia,
    WikimapiaClose,
    WikimapiaOpen,
    SearchNavigate(u64, usize, Option<usize>, bool),
    SyncOpen,
    SyncStart,
    SyncStop,
    SyncRefresh,
    SyncConfirm(String),
    SyncForget,
    DropOpen,
    DropStart,
    DropStop,
    DropRefresh,
    DropIp(i32),
    CancelDownload,
    ChooseGeodata,
    OpenSession,
    SaveSession,
    ClearSession,
    SelectMap(i32),
    CycleTrackDisplay,
    SelectAllOrClear(bool),
    DeleteSelected,
    History(bool),
    Fit,
    ChooseDrawTool(i32),
    DrawTap(i32, (f64, f64)),
    UndoDraw,
    FinishDraw,
    CancelDraw,
    EditGeometry,
    UndoGeometry,
    DeleteGeometryVertex,
    FinishGeometry,
    CancelGeometry,
    Dismiss,
    List(ListAction),
    MapPickRow(i32, i32, bool, f32, f32),
    MapReference(i32),
    Export(String, bool),
    OpenUpload,
    PrepareUpload(String, bool),
    SendUpload,
    CancelUpload,
    CloseUpload,
    OpenProperties,
    CenterContext,
    DeleteContext,
    CopyTrack,
    SetSimplifyTolerance(f32),
    SetTheme(i32),
    OpenLicenses,
    LicensesBack,
    OpenLink(&'static str),
    CheckUpdate,
    SimplifyTracks,
    CleanupTrack,
    OpenTrackList,
    MergeTracks,
    SplitSegments,
    ConvertArea,
    ReviewOutsideGrid,
    ReviewCenter,
    ReviewToggle(i32),
    ReviewFilter(bool),
    ReviewClear,
    ReviewLocate(i32),
    ReviewEdit(i32),
    ReviewRepeat,
    ReviewClose,
    CopyCoordinates(i32),
    OpenProjection,
    MeasurePoints,
    FinishPointDialog(bool, String, String),
    EditProjectionMag(String),
    EditProjectionTrue(String),
    EditProperty(i32,String),
    FinishProperties(bool),
    SaveProperties(String),
    SelectPropertySource,
}

struct DownloadReport {
    name: String,
    // Preserve the very profile used for the manifest, not a later edit.
    ftp: Option<(ftp::Profile, Result<Option<ftp::KitManifest>, String>)>,
}
impl DownloadReport {
    fn message(&self, local: Option<&grid::Grid>) -> String {
        let mut message = format!("Комплект скачан: {}", self.name);
        if let Some((_, result)) = &self.ftp {
            message.push_str(" · ");
            message.push_str(&ftp_result_message(result, local));
        }
        message
    }
    fn into_offer(self, source: KitSource) -> Option<FtpOffer> {
        if self.name != source.document.name {
            return None;
        }
        let (profile, result) = self.ftp?;
        Some(FtpOffer {
            source,
            profile,
            manifest: result.ok()??,
        })
    }
}

struct FtpOffer {
    source: KitSource,
    profile: ftp::Profile,
    manifest: ftp::KitManifest,
}
impl FtpOffer {
    fn can_fetch(&self, local: Option<&grid::Grid>) -> bool {
        self.manifest.counts() != (0, 0)
            && self.manifest.compare_grid(local) != ftp::GridMatch::Different
    }

    fn message(&self, local: Option<&grid::Grid>) -> String {
        let (tracks, points) = self.manifest.counts();
        let grid = match self.manifest.compare_grid(local) {
            ftp::GridMatch::Matches => "Сетки привязки совпадают.",
            ftp::GridMatch::Missing => {
                "ВНИМАНИЕ: на FTP нет сетки привязки. Скачивайте файлы только после проверки, что удалённая папка принадлежит этому комплекту."
            }
            ftp::GridMatch::Different => {
                "Сетка привязки отличается или не проверена. Скачивание заблокировано."
            }
        };
        format!(
            "Комплект: {}\nФайлы треков (PLT): {tracks}\nФайлы точек (WPT): {points}\n\n{grid}",
            self.source.document.name
        )
    }
}

fn ftp_result_message(
    result: &Result<Option<ftp::KitManifest>, String>,
    local: Option<&grid::Grid>,
) -> String {
    match result {
        Ok(None) => "На FTP нет папки комплекта".into(),
        Err(error) => format!("Ошибка проверки FTP: {error}"),
        Ok(Some(manifest)) => {
            let (tracks, points) = manifest.counts();
            let grid = match manifest.compare_grid(local) {
                ftp::GridMatch::Matches => "сетки привязки совпадают",
                ftp::GridMatch::Missing => "на FTP нет сетки привязки",
                ftp::GridMatch::Different => {
                    "сетка привязки отличается или не проверена; скачивание заблокировано"
                }
            };
            format!("FTP: PLT {tracks}, WPT {points}; {grid}")
        }
    }
}

enum PickPurpose {
    Default,
    LoadNamed,
    SaveNamed {
        _file: tempfile::NamedTempFile,
    },
    OpenNamedKit {
        name: String,
        session: NamedSession,
    },
    ClearSession,
    DeleteObjects(Vec<ObjectId>),
    FtpOffer(FtpOffer, Vec<String>),
    FtpPublish {
        _stage: tempfile::TempDir,
        source: KitSource,
    },
    Downloaded {
        _stage: tempfile::TempDir,
        report: DownloadReport,
    },
}

struct NamedContext {
    name: String,
    view: NamedView,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GeoCommit { Ordinary, Drawing, GeometryEdit }

enum WptPurpose {
    Export { plan: crate::mobile_export::Plan, save: bool },
    Upload { folder: String },
}

enum Work {
    Idle,
    Restore,
    Pick {
        next: Instant,
        purpose: PickPurpose,
    },
    PropertyCommit { saved: bool, result: Receiver<Result<Prepared,String>> },
    Cleanup { result: Receiver<Result<ResultView, String>> },
    History { redo: bool, label: String, result: Receiver<Result<Prepared,String>> },
    ExportEncoding {
        property: bool,
        save: bool,
        source: Option<KitSource>,
        result: Receiver<Result<PathBuf, String>>,
    },
    ExportAndroid { next: Instant, property: bool },
    WptPick {
        next: Instant,
        stage: tempfile::TempDir,
        source: KitSource,
        append: bool,
        purpose: WptPurpose,
    },
    AppendExport { result: Receiver<Result<crate::mobile_export::AppendOutcome, String>> },
    AppendShare { next: Instant, message: String },
    UploadPrepare { result: Receiver<Result<UploadBatch, String>> },
    UploadTransfer { job: ftp::Job, next: Instant },
    SaveNamed {
        suggested: String,
        result: Receiver<Result<tempfile::NamedTempFile, String>>,
    },
    ReadNamed {
        name: String,
        result: Receiver<Result<NamedSession, String>>,
    },
    NamedData {
        context: NamedContext,
        result: Receiver<Result<Prepared, String>>,
    },
    Download {
        progress: kit_download::Progress,
        result: Receiver<Result<(tempfile::TempDir, PathBuf, DownloadReport), String>>,
    },
    FtpScan {
        progress: kit_download::Progress,
        source: KitSource,
        profile: ftp::Profile,
        result: Receiver<Result<Option<ftp::KitManifest>, String>>,
    },
    FtpCompare {
        offer: FtpOffer,
        result: Receiver<Result<Vec<String>, String>>,
    },
    FtpFetch {
        progress: kit_download::Progress,
        job: ftp::Job,
        source: KitSource,
        missing_only: bool,
        result: Receiver<Result<tempfile::TempDir, String>>,
    },
    Kit {
        report: Option<DownloadReport>,
        path: PathBuf,
        fresh: bool,
        source: Option<KitSource>,
        named: Option<NamedContext>,
        result: Receiver<Result<(Candidate, Result<Prepared, String>), String>>,
    },
    Geodata {
        result: Receiver<Result<(Prepared, String), String>>,
        commit: GeoCommit,
    },
    SyncGeo {
        result: Receiver<Result<Option<(Prepared, String)>, String>>,
    },
    Img {
        doc: DocumentRef,
    },
}

pub struct Mobile {
    root: PathBuf,
    path: PathBuf,
    session: Session,
    settings_path: PathBuf,
    settings: Settings,
    last_theme_check: Instant,
    restore: Option<Session>,
    resume_camera: bool,
    work: Work,
    foxydrop: crate::mobile_foxydrop::MobileDrop,
    foxysync: crate::mobile_foxysync::MobileSync,
    after_network: Option<Action>,
    kit: Option<Kit>,
    geo_root: PathBuf,
    named_root: PathBuf,
    export_root: PathBuf,
    upload_root: PathBuf,
    wpt_root: PathBuf,
    upload_draft: Option<UploadDraft>,
    upload_batch: Option<UploadBatch>,
    geodata: GeoLayer,
    history: History,
    drawing: Drawing,
    geometry_editor: Option<GeometryEditor>,
    lists: Lists,
    map_picker: Picker,
    editor: Option<crate::mobile_properties::Editor>,
    projection: Option<(u64, f64)>,
    // Last field values seen by the projection-dialog sync poll.
    proj_sync: (String, String),
    review: Option<Rc<Review>>,
    review_located: Option<(f64, f64)>,
    img: Viewer,
    active: Layer,
    choices: Vec<Layer>,
    camera: Rc<Cell<Camera>>,
    last_saved: Option<Camera>,
    last_save: Instant,
    last_save_error: Option<String>,
    dirty: bool,
    warning: String,
    fit_requested: bool,
    old_kits: Vec<PathBuf>,
    rows: Rc<VecModel<TileView>>,
    xyz: DesktopCache,
    dem: DemDisplay,
    utm: UtmDisplay,
    wikimapia: WikimapiaDisplay,
    search: crate::mobile_search::Search,
    xyz_view: Option<(BasemapSource, Camera, Viewport)>,
}

impl Mobile {
    pub fn new(
        ui: &AndroidWindow,
        files: PathBuf,
        camera: Rc<Cell<Camera>>,
    ) -> std::io::Result<Self> {
        let path = files.join("mobile-session.json");
        let (saved, mut warning) = match Session::load(&path) {
            Ok(s) => {
                session::cleanup_orphans(
                    &files.join("mobile-kits"),
                    s.as_ref().and_then(|s| s.kit.as_deref()),
                );
                (s, String::new())
            }
            Err(e) => (None, format!("Не удалось открыть сессию: {e}")),
        };
        let settings_path = files.join("mobile-settings.json");
        let settings = match Settings::load(&settings_path) {
            Ok(settings) => settings,
            Err(e) => {
                if !warning.is_empty() {
                    warning.push_str(" · ");
                }
                warning.push_str(&format!("Не удалось прочитать настройки: {e}"));
                Settings::default()
            }
        };
        let resume_camera = saved.is_some();
        let session = saved.unwrap_or_else(|| Session::new(camera.get()));
        if let Some(c) = session.camera() {
            camera.set(c);
        }
        let xyz = DesktopCache::new(files.join("foxy"), files.join("foxy-slint"))?;
        let dem = DemDisplay::new(ui, files.join("foxy").join("dem").join("glo30"))?;
        let utm = UtmDisplay::default();
        utm.attach(ui);
        let wikimapia = WikimapiaDisplay::new(ui, Some(files.join("foxy").join("wikimapia").join("v1")))?;
        let rows = Rc::new(VecModel::default());
        ui.set_tiles(rows.clone().into());
        ui.set_operation_status(warning.clone().into());
        ui.set_img_busy(true);
        ui.set_settings_open(settings.root.is_none());
        ui.set_about_version(tr("about.product").replace("{version}", APP_VERSION).into());
        ui.set_online_credit(crate::desktop_tiles::attribution(BasemapSource::Esri).into());
        // Only private failed/interrupted HTTPS staging is removed on startup.
        let downloads = files.join("mobile-downloads");
        if downloads.is_dir() {
            let _ = std::fs::remove_dir_all(&downloads);
        }
        let ftp_stage = files.join("mobile-ftp");
        if ftp_stage.is_dir() {
            let _ = std::fs::remove_dir_all(&ftp_stage);
        }
        let upload_root = files.join("mobile-upload");
        let wpt_root = files.join("mobile-wpt");
        // Only abandoned private WPT snapshots are removed on startup.
        if wpt_root.is_dir() { let _ = std::fs::remove_dir_all(&wpt_root); }
        // Only private staging; public 10-Tracks copies are never removed.
        if upload_root.is_dir() { let _ = std::fs::remove_dir_all(&upload_root); }
        let geo_root = files.join("mobile-geodata-imports");
        geodata::cleanup_stages(&geo_root);
        let named_root = files.join("mobile-named-transfer");
        // Only private preparation files live here; public sessions are SAF documents.
        if named_root.is_dir() {
            let _ = std::fs::remove_dir_all(&named_root);
        }
        let geodata = GeoLayer::new(ui);
        let lists = Lists::default();
        lists.attach(ui);
        ui.set_kit_available(false);
        let mut this = Self {
            root: files.join("mobile-kits"),
            path,
            restore: Some(session.clone()),
            session,
            settings_path,
            settings,
            last_theme_check: Instant::now(),
            resume_camera,
            work: Work::Restore,
            foxydrop: crate::mobile_foxydrop::MobileDrop::new(files.join("mobile-drop")),
            foxysync: crate::mobile_foxysync::MobileSync::new(ui, &files),
            after_network: None,
            kit: None,
            geo_root,
            named_root,
            export_root: files.join("mobile-exports"),
            upload_root,
            wpt_root,
            upload_draft: None,
            upload_batch: None,
            geodata,
            history: History::default(),
            drawing: Drawing::default(),
            geometry_editor: None,
            lists,
            map_picker: Picker::default(),
            editor: None,
            projection: None,
            proj_sync: (String::new(), String::new()),
            review: None,
            review_located: None,
            img: Viewer::default(),
            active: Layer::Xyz,
            choices: Vec::new(),
            last_saved: Some(camera.get()),
            camera,
            last_save: Instant::now(),
            last_save_error: None,
            dirty: false,
            warning,
            fit_requested: false,
            old_kits: Vec::new(),
            rows,
            xyz,
            dem,
            utm,
            wikimapia,
            search: crate::mobile_search::Search::new(files.join("foxy").join("img-search").join("regional.idx")),
            xyz_view: None,
        };
        crate::mobile_properties::install(ui);
        this.update_settings(ui);
        this.update_choices(ui);
        Ok(this)
    }

    fn update_choices(&mut self, ui: &AndroidWindow) {
        let mut choices = Vec::new();
        let mut maps = Vec::<MapChoice>::new();
        // Just like desktop: regional IMG, maps of the kit, online.
        if self.img.available() {
            choices.push(Layer::Img);
            maps.push(MapChoice {
                name: ui.get_img_name(),
                kind: 1,
            });
        }
        if let Some(kit) = &self.kit {
            for (i, name) in kit.names.iter().enumerate() {
                choices.push(Layer::Kit(i));
                maps.push(MapChoice {
                    name: name.as_str().into(),
                    kind: 0,
                });
            }
        }
        // The shared desktop menu determines provider names and order.
        for source in BasemapSource::MENU {
            choices.push(Layer::from_basemap(source));
            maps.push(MapChoice {
                name: source.menu_name().into(),
                kind: 2,
            });
        }
        self.choices = choices;
        let index = self
            .choices
            .iter()
            .position(|&l| l == self.active)
            .unwrap_or(self.choices.len() - 1);
        ui.set_map_rows(Rc::new(VecModel::from(maps)).into());
        ui.set_map_index(index as i32);
    }

    fn select(&mut self, ui: &AndroidWindow, layer: Layer) {
        let source = layer.basemap_source();
        if self.active != layer {
            // Cancel old-provider jobs and invalidate their image rows before
            // any tile for the new provider is shown. Disk caches are distinct.
            let previous_source = self.active.basemap_source();
            self.xyz.suspend(source.or(previous_source).unwrap_or(BasemapSource::Esri));
            self.xyz_view = None;
            self.rows.set_vec(Vec::new());
            if let Some(cache) = self.kit.as_mut().and_then(|k| k.cache.as_mut()) {
                cache.suspend();
            }
            self.img.suspend();
            self.active = layer;
            ui.set_online_paused(false);
            ui.set_tile_ready(0);
            ui.set_tile_total(0);
            ui.set_tile_pending(0);
            ui.set_tile_failed(0);
        }
        ui.set_img_active(layer == Layer::Img);
        ui.set_xyz_active(source.is_some());
        ui.set_local_active(matches!(layer, Layer::Kit(_)));
        if let Some(source) = source {
            ui.set_online_credit(crate::desktop_tiles::attribution(source).into());
        }
        self.update_choices(ui);
    }

    fn fallback(&self) -> Layer {
        if self.kit.as_ref().is_some_and(|k| !k.names.is_empty()) {
            Layer::Kit(0)
        } else if self.img.available() {
            Layer::Img
        } else {
            Layer::Xyz
        }
    }

    fn show_error(ui: &AndroidWindow, error: String) {
        if error.is_empty() { return; }
        let current = ui.get_error_notice();
        if current.is_empty() {
            ui.set_error_notice(error.into());
        } else if current.as_str() != error {
            ui.set_error_notice(format!("{current}\n\n{error}").into());
        }
    }

    fn message(&mut self, ui: &AndroidWindow, message: String) {
        if self.restore.is_some() {
            if !self.warning.is_empty() {
                self.warning.push_str(" · ");
            }
            self.warning.push_str(&message);
        }
        ui.set_operation_status(message.into());
    }

    fn display_state(&self, ui: &AndroidWindow) -> DisplayState {
        DisplayState {
            grid: ui.get_show_grid(),
            grid_labels: ui.get_show_grid_labels(),
            utm: ui.get_show_utm_grid(),
            wiki: ui.get_show_wiki(),
            area_labels: ui.get_show_area_labels(),
            dem: ui.get_show_dem(),
            wikimapia: ui.get_show_wikimapia(),
            track_display: self.geodata.track_display(),
        }
    }

    fn apply_display_state(&mut self, ui: &AndroidWindow, display: DisplayState) {
        // Restore only after the new camera and basemap have been chosen:
        // online overlays must not request the startup/default viewport.
        self.wikimapia.close(ui);
        ui.set_show_grid(display.grid);
        ui.set_show_grid_labels(display.grid_labels);
        ui.set_show_utm_grid(display.utm);
        ui.set_show_wiki(display.wiki);
        ui.set_show_area_labels(display.area_labels);
        ui.set_show_dem(display.dem);
        ui.set_show_wikimapia(display.wikimapia);
        if self.geodata.set_track_display(ui, display.track_display) {
            self.lists.update(ui, self.geodata.data(), self.geodata.display_colors());
        }
    }

    fn save(&mut self, ui: &AndroidWindow, _app: &slint::android::AndroidApp) {
        self.session.display = self.display_state(ui);
        self.session.layer = self.active;
        self.session.set_camera(self.camera.get());
        self.last_save = Instant::now();
        match self.session.save(&self.path) {
            Ok(()) => {
                self.last_saved = Some(self.camera.get());
                self.last_save_error = None;
                self.dirty = false;
                for old in self.old_kits.drain(..) {
                    if self.session.kit.as_ref() != Some(&old) {
                        session::remove_kit(&self.root, &old);
                    }
                }
            }
            Err(e) => {
                self.dirty = true;
                let message = format!("Не удалось сохранить сессию: {e}");
                if self.last_save_error.as_deref() != Some(message.as_str()) {
                    Self::show_error(ui, message.clone());
                    self.last_save_error = Some(message);
                }
            }
        }
    }

    fn finish_restore(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp) {
        if let Some(saved) = self.restore.take() {
            let desired = if !self.resume_camera ||
                (self.kit.is_none() && saved.kit.is_some() && saved.name.is_none()) {
                // First startup or missing restored kit: keep the original
                // local IMG / Esri fallback. Otherwise remember the actual
                // user-selected layer, even in a session without a kit.
                self.fallback()
            } else if self.choices.contains(&saved.layer) {
                saved.layer
            } else {
                self.fallback()
            };
            self.select(ui, desired);
            if self.resume_camera {
                if let Some(c) = saved.camera() {
                    self.camera.set(c);
                }
            }
            self.apply_display_state(ui, saved.display);
        }
        ui.set_img_busy(false);
        if !self.warning.is_empty() {
            Self::show_error(ui, self.warning.clone());
        }
        ui.set_operation_status("".into());
        self.work = Work::Idle;
        self.save(ui, app);
        self.warning.clear();
    }

    fn request(
        &mut self,
        ui: &AndroidWindow,
        app: &slint::android::AndroidApp,
        request: Request<'_>,
        status: &str,
    ) {
        self.request_with(ui, app, request, status, PickPurpose::Default);
    }

    fn request_with(
        &mut self,
        ui: &AndroidWindow,
        app: &slint::android::AndroidApp,
        request: Request<'_>,
        status: &str,
        purpose: PickPurpose,
    ) {
        ui.set_img_busy(true);
        ui.set_operation_status(status.into());
        match document::picker(app, request) {
            Selection::Pending(_) => {
                self.work = Work::Pick {
                    next: Instant::now(),
                    purpose,
                }
            }
            Selection::Failed(e) => match purpose {
                PickPurpose::OpenNamedKit { name, session } => {
                    eprintln!("[android-session] kit unavailable: {e}");
                    self.open_detached_named(ui, app, name, session);
                }
                _ => self.fail(ui, app, e),
            },
            _ => self.fail(ui, app, "Неожиданный ответ Android".into()),
        }
    }

    fn restore_img(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp) {
        if let (Some(root), Some(img)) = (self.settings.root.clone(), self.settings.img.clone()) {
            self.request(
                ui,
                app,
                Request::ReopenImg {
                    root: &root.uri,
                    uri: &img.uri,
                },
                "Восстановление IMG…",
            );
        } else {
            self.finish_restore(ui, app);
        }
    }

    // Called at startup, on an explicit setting change, and at a low rate in
    // System mode. Changing theme never replaces Activity, camera or session.
    pub fn refresh_theme(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp) {
        self.last_theme_check = Instant::now();
        let mode = self.settings.theme;
        match document::apply_theme(app, mode.as_str()) {
            Ok(dark) => { if dark != ui.get_dark_mode() { ui.set_dark_mode(dark); } }
            Err(e) => {
                // Keep explicit choices usable if the Android bridge fails.
                if mode != ThemeMode::System { ui.set_dark_mode(mode == ThemeMode::Dark); }
                eprintln!("[theme] {e}");
            }
        }
    }

    fn update_settings(&self, ui: &AndroidWindow) {
        ui.set_theme_mode(self.settings.theme.index());
        ui.set_simplify_tenths(self.settings.simplify_tenths as f32);
        ui.set_workspace_configured(self.settings.root.is_some());
        ui.set_workspace_name(
            self.settings
                .root
                .as_ref()
                .map(|r| r.name.as_str())
                .unwrap_or("Не выбрана")
                .into(),
        );
        ui.set_img_configured(self.settings.img.is_some());
        ui.set_configured_img_name(
            self.settings
                .img
                .as_ref()
                .map(|i| i.name.as_str())
                .unwrap_or("Не выбрана")
                .into(),
        );
    }

    fn set_root(
        &mut self,
        ui: &AndroidWindow,
        app: &slint::android::AndroidApp,
        root: DocumentRef,
    ) {
        let changed = self.settings.root.as_ref().map(|r| &r.uri) != Some(&root.uri);
        let mut candidate = self.settings.clone();
        let old = candidate.root.replace(root.clone());
        if changed {
            candidate.img = None;
        }
        if let Err(e) = candidate.save(&self.settings_path) {
            if changed {
                let _ = document::picker(app, Request::ReleaseRoot(&root.uri));
            }
            self.fail(ui, app, format!("Не удалось сохранить настройки: {e}"));
            return;
        }
        self.settings = candidate;
        if changed {
            self.session.name = None;
            self.img.clear(ui);
            self.search.set_img(ui, None, false);
            if self.active == Layer::Img {
                self.select(ui, self.fallback());
            }
            if let Some(old) = old {
                let _ = document::picker(app, Request::ReleaseRoot(&old.uri));
            }
        }
        self.update_choices(ui);
        self.update_settings(ui);
        self.save(ui, app);
        // Reselecting the same directory can repair a revoked grant.
        if !self.img.available() {
            if let Some(img) = self.settings.img.clone() {
                self.request(
                    ui,
                    app,
                    Request::ReopenImg {
                        root: &root.uri,
                        uri: &img.uri,
                    },
                    "Восстановление IMG…",
                );
                return;
            }
        }
        ui.set_img_busy(false);
        self.work = Work::Idle;
        ui.set_operation_status("Рабочая папка подключена".into());
    }

    fn clear_img(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp) {
        let mut candidate = self.settings.clone();
        candidate.img = None;
        if let Err(e) = candidate.save(&self.settings_path) {
            self.fail(ui, app, format!("Не удалось сохранить настройки: {e}"));
            return;
        }
        self.settings = candidate;
        self.img.clear(ui);
        self.search.set_img(ui, None, false);
        if self.active == Layer::Img {
            self.select(ui, self.fallback());
        }
        self.update_choices(ui);
        self.update_settings(ui);
        ui.set_operation_status("".into());
        self.save(ui, app);
    }

    fn fail(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp, error: String) {
        eprintln!("[android-mobile] {error}");
        if self.restore.is_some() {
            self.message(ui, error);
            self.finish_restore(ui, app);
        } else {
            ui.set_img_busy(false);
            ui.set_operation_status("".into());
            Self::show_error(ui, error);
            self.work = Work::Idle;
        }
    }

    fn start_download(
        &mut self,
        ui: &AndroidWindow,
        app: &slint::android::AndroidApp,
        input: String,
        extended: bool,
        profile: Option<ftp::Profile>,
    ) {
        let directory = self.root.with_file_name("mobile-downloads");
        let (tx, rx) = mpsc::channel();
        let progress = kit_download::Progress::default();
        let worker = progress.clone();
        let scope = if extended {
            kit_download::MobileScope::Extended
        } else {
            kit_download::MobileScope::Minimal
        };
        let spawned = thread::Builder::new()
            .name("mobile-kit-download".into())
            .spawn(move || {
                let result = (|| {
                    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
                    let stage = tempfile::Builder::new()
                        .prefix("kit-")
                        .tempdir_in(&directory)
                        .map_err(|e| e.to_string())?;
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|e| e.to_string())?;
                    runtime.block_on(async {
                        let plan = kit_download::check_mobile(input, scope, worker.clone())
                            .await
                            .map_err(|e| e.to_string())?;
                        let name = plan.name().to_owned();
                        let path = kit_download::download_mobile(
                            plan,
                            stage.path().to_owned(),
                            scope,
                            worker.clone(),
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                        let ftp = if let Some(profile) = profile {
                            worker.checking_ftp();
                            let result =
                                ftp::scan_kit(profile.clone(), name.clone(), ftp_translation)
                                    .wait(&worker)
                                    .await;
                            Some((profile, result))
                        } else {
                            None
                        };
                        Ok((stage, path, DownloadReport { name, ftp }))
                    })
                })();
                let _ = tx.send(result);
            });
        match spawned {
            Ok(_) => {
                ui.set_download_active(true);
                ui.set_operation_status("Проверка комплекта…".into());
                self.work = Work::Download {
                    progress,
                    result: rx,
                };
            }
            Err(e) => self.fail(ui, app, e.to_string()),
        }
    }

    fn start_kit(
        &mut self,
        ui: &AndroidWindow,
        app: &slint::android::AndroidApp,
        path: PathBuf,
        fresh: bool,
        source: Option<KitSource>,
        named: Option<(NamedContext, Dataset)>,
        report: Option<DownloadReport>,
    ) {
        ui.set_operation_status("Чтение карт, сетки и Wiki…".into());
        let root = self.root.join(&path);
        // Reselecting the same granted directory refreshes the map copy,
        // not the manually imported data. Never carry data to another kit.
        let (named, named_data) = match named {
            Some((context, data)) => (Some(context), Some(data)),
            None => (None, None),
        };
        let saved_overlays = named.as_ref().map(|c| c.view.overlays.clone());
        let carry = (named.is_none()
            && fresh
            && source.is_some()
            && self.session.kit_source == source
            && self.kit.is_some())
        .then(|| self.geodata.data().clone());
        let hidden = self.restore.as_ref().and_then(|s| s.geo_hidden.clone());
        let (tx, rx) = mpsc::channel();
        match thread::Builder::new()
            .name("foxy-local-kit".into())
            .spawn(move || {
                let result = (|| {
                    if let Some(overlays) = saved_overlays {
                        Candidate::save_overlays(&root, overlays.as_ref())?;
                    }
                    Candidate::read(&root)
                })().and_then(|candidate| {
                    let geodata = if let Some(data) = named_data {
                        let prepared = Prepared::new(data)?;
                        prepared.data.save(&root)?;
                        Ok(prepared)
                    } else if let Some(data) = carry {
                        let prepared = Prepared::new(data)?;
                        prepared.data.save(&root)?;
                        Ok(prepared)
                    } else if fresh {
                        Prepared::new(Dataset::default())
                    } else {
                        Prepared::restore(&root, hidden.as_deref())
                    };
                    Ok((candidate, geodata))
                });
                let _ = tx.send(result);
            }) {
            Ok(_) => {
                self.work = Work::Kit {
                    report,
                    path,
                    fresh,
                    source,
                    named,
                    result: rx,
                };
            }
            Err(e) => self.kit_failed(ui, app, path, fresh, e.to_string()),
        }
    }

    fn choose_geodata(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp) {
        let Some(kit) = &self.kit else {
            return;
        };
        let Some(source) = self.session.kit_source.clone() else {
            ui.set_operation_status(
                "Повторно выберите текущий комплект для подключения исходной папки 10-Tracks"
                    .into(),
            );
            return;
        };
        if self.settings.root.as_ref().map(|r| &r.uri) != Some(&source.root) {
            ui.set_operation_status("Выберите комплект в текущей рабочей папке".into());
            return;
        }
        let excluded = kit.grid_file.clone().unwrap_or_default();
        self.request(
            ui,
            app,
            Request::ChooseGeodata {
                root: &source.root,
                kit: &source.document.uri,
                name: &source.document.name,
                excluded: &excluded,
            },
            "Выберите файлы из 10-Tracks…",
        );
    }

    fn current_ftp_source(&self) -> Option<KitSource> {
        self.kit.as_ref()?;
        let source = self.session.kit_source.as_ref()?;
        (self.settings.root.as_ref()?.uri == source.root).then(|| source.clone())
    }

    fn ftp_done(&mut self, ui: &AndroidWindow, message: String) {
        self.work = Work::Idle;
        ui.set_download_active(false);
        ui.set_img_busy(false);
        ui.set_operation_status(message.into());
    }

    fn ftp_notice(
        &mut self,
        ui: &AndroidWindow,
        app: &slint::android::AndroidApp,
        message: String,
    ) {
        ui.set_download_active(false);
        self.request(ui, app, Request::FtpNotice(&message), "");
    }

    fn start_ftp_scan(
        &mut self,
        ui: &AndroidWindow,
        app: &slint::android::AndroidApp,
        profile: ftp::Profile,
    ) {
        let Some(source) = self.current_ftp_source() else {
            self.fail(ui, app, "Откройте комплект из рабочей папки".into());
            return;
        };
        let progress = kit_download::Progress::default();
        let worker_progress = progress.clone();
        let worker_profile = profile.clone();
        let name = source.document.name.clone();
        let (tx, rx) = mpsc::channel();
        match thread::Builder::new()
            .name("mobile-ftp-scan".into())
            .spawn(move || {
                let result = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|e| e.to_string())
                    .and_then(|runtime| {
                        runtime.block_on(async {
                            ftp::scan_kit(worker_profile, name, ftp_translation)
                                .wait(&worker_progress)
                                .await
                        })
                    });
                let _ = tx.send(result);
            }) {
            Ok(_) => {
                ui.set_download_active(true);
                ui.set_img_busy(true);
                ui.set_operation_status("Проверка папки FTP и сетки привязки…".into());
                self.work = Work::FtpScan {
                    progress,
                    source,
                    profile,
                    result: rx,
                };
            }
            Err(e) => self.fail(ui, app, e.to_string()),
        }
    }

    fn offer_ftp(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp, offer: FtpOffer) {
        let local = self.kit.as_ref().and_then(Kit::source_grid);
        if self.current_ftp_source().as_ref() != Some(&offer.source) {
            self.ftp_done(
                ui,
                "Текущий комплект изменился. Проверьте FTP заново.".into(),
            );
            return;
        }
        let mut message = offer.message(local);
        if !offer.can_fetch(local) {
            if offer.manifest.counts() == (0, 0) {
                message.push_str("\nФайлов PLT или WPT нет.");
            }
            self.ftp_notice(ui, app, message);
            return;
        }
        let storage = match document::FtpStorage::new(app, offer.source.clone()) {
            Ok(storage) => storage,
            Err(e) => { self.ftp_notice(ui, app, e); return; }
        };
        let (tx, rx) = mpsc::channel();
        match thread::Builder::new().name("mobile-ftp-compare".into()).spawn(move || {
            let _ = tx.send(storage.local_names());
        }) {
            Ok(_) => {
                ui.set_img_busy(true);
                ui.set_operation_status("Сравнение имён файлов в 10-Tracks…".into());
                self.work = Work::FtpCompare { offer, result: rx };
            }
            Err(e) => self.ftp_notice(ui, app, format!("Не удалось проверить 10-Tracks: {e}")),
        }
    }

    fn offer_ftp_choice(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp,
        offer: FtpOffer, existing: Vec<String>) {
        if self.current_ftp_source().as_ref() != Some(&offer.source) {
            self.ftp_done(ui, "Текущий комплект изменился. Проверьте FTP заново.".into()); return;
        }
        let local = self.kit.as_ref().and_then(Kit::source_grid);
        let mut message = offer.message(local);
        let (tracks, points) = offer.manifest.missing_counts(&existing);
        message.push_str(&format!("\n\nОтсутствуют в 10-Tracks: PLT {tracks}, WPT {points}."));
        if tracks + points == 0 {
            message.push_str("\nВсе имена уже есть. При необходимости можно скачать все файлы повторно.");
        }
        message.push_str("\nСравнение только по имени, без проверки содержимого. Повторно скачанные файлы сохраняются с суффиксами, без перезаписи.");
        self.request_with(ui, app, Request::ConfirmFtp(&message, tracks + points > 0),
            "", PickPurpose::FtpOffer(offer, existing));
    }

    fn start_ftp_fetch(
        &mut self,
        ui: &AndroidWindow,
        app: &slint::android::AndroidApp,
        offer: FtpOffer,
        mut existing: Vec<String>,
        missing_only: bool,
    ) {
        let local = self.kit.as_ref().and_then(Kit::source_grid);
        if self.current_ftp_source().as_ref() != Some(&offer.source) || !offer.can_fetch(local) {
            self.ftp_done(
                ui,
                "Комплект или сетка изменились. Проверьте FTP заново.".into(),
            );
            return;
        }
        let FtpOffer {
            source,
            profile,
            manifest,
        } = offer;
        let progress = kit_download::Progress::default();
        let worker_progress = progress.clone();
        if !missing_only { existing.clear(); }
        let (tracks, points) = manifest.missing_counts(&existing);
        if tracks + points == 0 {
            self.ftp_done(ui, "Все файлы уже присутствуют в 10-Tracks".into()); return;
        }
        let job = ftp::Job::new(tracks + points, ftp_translation);
        let worker_job = job.clone();
        let directory = self.root.with_file_name("mobile-ftp");
        let (tx, rx) = mpsc::channel();
        match thread::Builder::new()
            .name("mobile-ftp-fetch".into())
            .spawn(move || {
                let result = (|| {
                    std::fs::create_dir_all(&directory).map_err(|e| e.to_string())?;
                    let stage = tempfile::Builder::new()
                        .prefix("ftp-")
                        .tempdir_in(&directory)
                        .map_err(|e| e.to_string())?;
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|e| e.to_string())?;
                    let paths = runtime.block_on(async {
                        ftp::fetch_kit_missing(profile, manifest, stage.path().to_owned(), worker_job, &existing)
                            .wait(&worker_progress)
                            .await
                    })?;
                    if paths.is_empty() {
                        return Err("FTP не вернул файлов".into());
                    }
                    Ok(stage)
                })();
                let _ = tx.send(result);
            }) {
            Ok(_) => {
                ui.set_download_active(true);
                ui.set_img_busy(true);
                ui.set_operation_status("Скачивание геоданных с FTP…".into());
                self.work = Work::FtpFetch {
                    progress,
                    job,
                    source,
                    missing_only,
                    result: rx,
                };
            }
            Err(e) => self.fail(ui, app, e.to_string()),
        }
    }

    fn start_geodata(
        &mut self,
        ui: &AndroidWindow,
        app: &slint::android::AndroidApp,
        path: PathBuf,
    ) {
        let stage = match Stage::open(&self.geo_root, &path) {
            Ok(stage) => stage,
            Err(e) => {
                self.fail(ui, app, e);
                return;
            }
        };
        let (Some(kit), Some(relative)) = (&self.kit, &self.session.kit) else {
            self.fail(ui, app, "Комплект не открыт".into());
            return;
        };
        let root = self.root.join(relative);
        let grid = kit.source_grid().cloned();
        let excluded = kit.grid_file.clone();
        let data = self.geodata.data().clone();
        ui.set_operation_status("Чтение геоданных…".into());
        let (tx, rx) = mpsc::channel();
        match thread::Builder::new()
            .name("foxy-geodata".into())
            .spawn(move || {
                let _ = tx.send(geodata::import(
                    stage,
                    &root,
                    data,
                    grid.as_ref(),
                    excluded.as_deref(),
                ));
            }) {
            Ok(_) => self.work = Work::Geodata { result: rx, commit: GeoCommit::Ordinary },
            Err(e) => self.fail(ui, app, e.to_string()),
        }
    }

    fn save_named(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp) {
        let Some(root) = self.settings.root.as_ref() else {
            ui.set_settings_open(true);
            ui.set_operation_status("Сначала укажите рабочую папку".into());
            return;
        };
        let kit_name = if let Some(source) = self.session.kit_source.as_ref() {
            if source.root != root.uri {
                self.fail(ui, app, "Повторно выберите текущий комплект в рабочей папке".into());
                return;
            }
            Some(source.document.name.clone())
        } else {
            self.session.kit_hint.clone()
        };
        let map_name = match self.active {
            Layer::Kit(i) => self.kit.as_ref().and_then(|k| k.names.get(i)).cloned(),
            _ => None,
        };
        let camera = self.camera.get();
        let (lat, lon) = camera.lat_lon();
        let suggested = self
            .session
            .name
            .clone()
            .or_else(|| kit_name.clone())
            .unwrap_or_else(|| "Сессия".into());
        let layer = match self.active {
            Layer::Kit(index) => self.kit.as_ref().and_then(|k| k.cache.as_ref())
                .map_or(self.active, |c| Layer::Kit(c.session_layer(index as i32))),
            layer => layer,
        };
        let view = NamedView {
            kit: kit_name,
            layer,
            map_name,
            position: [lat, lon, camera.zoom],
            display: self.display_state(ui),
            overlays: self.kit.as_ref().map(Kit::capture_overlays),
        };
        let session = NamedSession::new(view, self.geodata.data().clone());
        let dir = self.named_root.clone();
        let (tx, rx) = mpsc::channel();
        ui.set_img_busy(true);
        ui.set_operation_status("Подготовка сессии…".into());
        match thread::Builder::new()
            .name("foxy-session-save".into())
            .spawn(move || {
                let result = std::fs::create_dir_all(&dir)
                    .map_err(|e| e.to_string())
                    .and_then(|()| session.write(&dir));
                let _ = tx.send(result);
            }) {
            Ok(_) => {
                self.work = Work::SaveNamed {
                    suggested,
                    result: rx,
                }
            }
            Err(e) => self.fail(ui, app, e.to_string()),
        }
    }

    fn read_named(
        &mut self,
        ui: &AndroidWindow,
        app: &slint::android::AndroidApp,
        file: std::fs::File,
        name: String,
    ) {
        ui.set_operation_status("Чтение сессии…".into());
        let (tx, rx) = mpsc::channel();
        match thread::Builder::new()
            .name("foxy-session-read".into())
            .spawn(move || {
                let _ = tx.send(NamedSession::read(file));
            }) {
            Ok(_) => self.work = Work::ReadNamed { name, result: rx },
            Err(e) => self.fail(ui, app, e.to_string()),
        }
    }

    fn load_named(
        &mut self,
        ui: &AndroidWindow,
        app: &slint::android::AndroidApp,
        name: String,
        named: NamedSession,
    ) {
        let Some(kit_name) = named.view.kit.clone() else {
            self.open_detached_named(ui, app, name, named);
            return;
        };
        let Some(root) = self.settings.root.clone() else {
            self.open_detached_named(ui, app, name, named);
            return;
        };
        // Reuse a current identical kit/overlay snapshot; otherwise prepare
        // a new private copy before replacing the live session.
        let same = self.kit.as_ref().is_some_and(|kit|
            named.view.overlays.as_ref().is_none_or(|o| *o == kit.capture_overlays()))
            && self.session.kit_source.as_ref()
                .is_some_and(|s| s.root == root.uri && s.document.name == kit_name);
        if same {
            if let Some(relative) = self.session.kit.as_ref() {
                let path = self.root.join(relative);
                let context = NamedContext {
                    name,
                    view: named.view,
                };
                let (tx, rx) = mpsc::channel();
                ui.set_operation_status("Восстановление геоданных сессии…".into());
                match thread::Builder::new()
                    .name("foxy-session-data".into())
                    .spawn(move || {
                        let result = Prepared::new(named.data).and_then(|prepared| {
                            prepared.data.save(&path)?;
                            Ok(prepared)
                        });
                        let _ = tx.send(result);
                    }) {
                    Ok(_) => {
                        self.work = Work::NamedData {
                            context,
                            result: rx,
                        }
                    }
                    Err(e) => self.fail(ui, app, e.to_string()),
                }
                return;
            }
        }
        // Keep the live session until the new kit and its data are prepared.
        self.request_with(
            ui,
            app,
            Request::ReopenKit {
                root: &root.uri,
                name: &kit_name,
            },
            "Открытие комплекта сессии…",
            PickPurpose::OpenNamedKit {
                name,
                session: named,
            },
        );
    }

    fn open_detached_named(
        &mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp,
        name: String, named: NamedSession,
    ) {
        // A private mapless working copy supports edits and autosave without
        // granting access to a similarly named public folder.
        let result = (|| -> Result<PathBuf, String> {
            std::fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
            let dir = tempfile::Builder::new().prefix("kit-")
                .tempdir_in(&self.root).map_err(|e| e.to_string())?;
            let path = dir.path().join("session");
            std::fs::create_dir_all(path.join("10-Tracks")).map_err(|e| e.to_string())?;
            let relative = session::relative_kit(&self.root, &path).map_err(|e| e.to_string())?;
            let _ = dir.keep();
            Ok(relative)
        })();
        match result {
            Ok(path) => self.start_kit(ui, app, path, true, None,
                Some((NamedContext { name, view: named.view }, named.data)), None),
            Err(e) => self.fail(ui, app, e),
        }
    }

    fn apply_named_view(&mut self, ui: &AndroidWindow, context: NamedContext) -> String {
        self.search.reset_session(ui);
        let NamedContext { name, view } = context;
        self.session.name = Some(name.clone());
        self.session.kit_hint = view.kit.clone();
        let detached = view.kit.is_some() && self.session.kit_source.is_none();
        let desired = match view.layer {
            Layer::Kit(index) => view.map_name.as_ref().and_then(|name| {
                let kit = self.kit.as_ref()?;
                let mut matching = kit.names.iter().enumerate().filter(|(_, n)| *n == name);
                let first = matching.next()?.0;
                if matching.next().is_none() {
                    Some(Layer::Kit(first))
                } else {
                    kit.cache.as_ref()?.index_for_session_layer(index)
                        .filter(|&i| kit.names.get(i) == Some(name)).map(Layer::Kit)
                }
            }),
            layer => Some(layer).filter(|l| self.choices.contains(l)),
        };
        let fallback = desired.is_none();
        self.select(ui, desired.unwrap_or_else(|| self.fallback()));
        if let Some(camera) = view.camera() {
            self.camera.set(camera);
        }
        self.apply_display_state(ui, view.display);
        let title = session::display_name(&name);
        let mut message = format!("Сессия открыта: {title}");
        if detached { message.push_str(" · Комплект недоступен, геоданные восстановлены"); }
        if fallback { message.push_str(" · Сохранённая подложка недоступна"); }
        message
    }

    fn clear_current(
        &mut self,
        ui: &AndroidWindow,
        app: &slint::android::AndroidApp,
    ) {
        if let Some(old) = self.session.kit.take() {
            self.old_kits.push(old);
        }
        self.kit = None;
        self.search.reset_session(ui);
        self.wikimapia.close(ui);
        self.drawing.cancel(ui);
        ui.set_grid_available(false);
        ui.set_wiki_available(false);
        self.history.clear(ui);
        self.geodata.clear(ui);
        self.lists.reset(ui);
        self.lists.update(ui, self.geodata.data(), self.geodata.display_colors());
        ui.set_kit_available(false);
        ui.set_grid_lines("".into());
        ui.set_grid_nodes("".into());
        ui.set_grid_labels(Default::default());
        ui.set_wiki_labels(Default::default());
        self.rows.set_vec(Vec::new());
        self.xyz_view = None;
        self.xyz.suspend(self.active.basemap_source().unwrap_or(BasemapSource::Esri));
        self.img.suspend();
        ui.set_online_paused(false);
        self.fit_requested = false;
        let camera = Camera::from_lat_lon(crate::START_LAT, crate::START_LON, crate::START_ZOOM)
            .expect("valid default camera");
        self.camera.set(camera);
        self.session = Session::new(camera);
        self.update_choices(ui);
        self.select(ui, self.fallback());
        let message = "Сессия очищена";
        ui.set_img_busy(false);
        self.work = Work::Idle;
        ui.set_operation_status(message.into());
        self.save(ui, app);
    }

    fn kit_failed(
        &mut self,
        ui: &AndroidWindow,
        app: &slint::android::AndroidApp,
        path: PathBuf,
        fresh: bool,
        e: String,
    ) {
        if fresh {
            session::remove_kit(&self.root, &path);
        }
        let error = format!("Ошибка комплекта: {e}");
        if self.restore.is_some() {
            self.message(ui, error);
            self.restore_img(ui, app);
        } else {
            ui.set_img_busy(false);
            ui.set_operation_status("".into());
            Self::show_error(ui, error);
            self.work = Work::Idle;
        }
    }

    fn confirm_delete_objects(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp, ids: Vec<ObjectId>) {
        if self.kit.is_none() || ids.is_empty() { return; }
        let mut message = format!("Удалить из сессии объектов: {}? Исходные файлы останутся на диске.", ids.len());
        if self.geodata.data().has_managed_objects(&ids) {
            message.push_str(" Отмена удаления не восстановит управляемые объекты FoxySync.");
        }
        ui.set_object_menu(0);
        self.request_with(ui, app, Request::ConfirmDeleteObjects(&message),
            "", PickPurpose::DeleteObjects(ids));
    }

    fn start_history(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp, redo: bool) {
        if self.drawing.has_points() || self.geometry_editor.is_some() { return; }
        let Some(relative) = self.session.kit.as_ref() else { return; };
        let Some((target,label)) = self.history.target(redo) else { return; };
        let current = self.geodata.data().clone();
        let path = self.root.join(relative);
        let (tx,rx) = mpsc::channel();
        match thread::Builder::new().name("foxy-history".into()).spawn(move || {
            let result = current.restore_history(target).and_then(Prepared::new).and_then(|prepared| {
                prepared.data.save(&path)?;
                Ok(prepared)
            });
            let _ = tx.send(result);
        }) {
            Ok(_) => {
                ui.set_object_menu(0);
                ui.set_img_busy(true);
                ui.set_operation_status(if redo { "Повтор действия…" } else { "Отмена действия…" }.into());
                self.work = Work::History { redo, label, result: rx };
            }
            Err(e) => self.fail(ui, app, e.to_string()),
        }
    }

    // Only successful local edits enter history. Selection, visibility,
    // map layers, export and external FoxySync updates never create steps.
    fn record_history(&mut self, ui: &AndroidWindow, after: &Dataset, label: &str) {
        self.history.record(self.geodata.data(), after,
            if label.is_empty() { "изменение геоданных" } else { label });
        self.history.publish(ui);
    }

    fn remove_objects(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp, ids: Vec<ObjectId>) {
        let Some(relative) = self.session.kit.as_ref() else {
            self.fail(ui, app, "Комплект не открыт".into());
            return;
        };
        let path = self.root.join(relative);
        let mut data = self.geodata.data().clone();
        ui.set_operation_status("Удаление из сессии…".into());
        let (tx, rx) = mpsc::channel();
        match thread::Builder::new().name("foxy-remove-objects".into()).spawn(move || {
            let result = (|| {
                let (tracks, points) = data.remove_objects(&ids)?;
                let prepared = Prepared::new(data)?;
                prepared.data.save(&path)?;
                Ok((prepared, format!("Удалено из сессии: треков {tracks}, точек {points}")))
            })();
            let _ = tx.send(result);
        }) {
            Ok(_) => self.work = Work::Geodata { result: rx, commit: GeoCommit::Ordinary },
            Err(e) => self.fail(ui, app, e.to_string()),
        }
    }

    /// Commit generated objects through the same snapshot/geometry worker as imports.
    fn generated_object(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp,
        update: impl FnOnce(Dataset) -> Result<(Dataset, String), String> + Send + 'static) {
        self.generated_object_with_kind(ui, app, GeoCommit::Ordinary, update);
    }

    fn generated_object_with_kind(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp,
        commit: GeoCommit, update: impl FnOnce(Dataset) -> Result<(Dataset, String), String> + Send + 'static) {
        let Some(relative) = self.session.kit.as_ref() else { return; };
        let path = self.root.join(relative);
        let data = self.geodata.data().clone();
        let (tx, rx) = mpsc::channel();
        match thread::Builder::new().name("foxy-create-object".into()).spawn(move || {
            let result = update(data).and_then(|(data, message)| {
                let prepared = Prepared::new(data)?;
                prepared.data.save(&path)?;
                Ok((prepared, message))
            });
            let _ = tx.send(result);
        }) {
            Ok(_) => {
                ui.set_img_busy(true);
                ui.set_operation_status(if commit == GeoCommit::GeometryEdit {
                    "Сохранение геометрии…"
                } else { "Создание объекта…" }.into());
                self.work = Work::Geodata { result: rx, commit };
            }
            Err(e) => self.fail(ui, app, e.to_string()),
        }
    }

    pub fn geometry_press(&mut self, ui:&AndroidWindow, v:Viewport, p:(f64,f64))->bool {
        if ui.get_img_busy() || ui.get_active_tool()!=4 {return false;}
        let c=self.camera.get();
        self.geometry_editor.as_mut().is_some_and(|editor| editor.press(ui,v,c,p))
    }

    pub fn geometry_move(&mut self, ui:&AndroidWindow, v:Viewport, p:(f64,f64)) {
        let c=self.camera.get();
        if let Some(editor)=self.geometry_editor.as_mut() {editor.move_to(ui,v,c,p);}
    }

    pub fn geometry_release(&mut self, ui:&AndroidWindow, v:Viewport, p:(f64,f64), cancel:bool) {
        let c=self.camera.get();
        if let Some(editor)=self.geometry_editor.as_mut() {editor.release(ui,v,c,p,cancel);}
    }

    pub fn geometry_abort(&mut self, ui:&AndroidWindow) {
        if let Some(editor)=self.geometry_editor.as_mut() {editor.abort(ui);}
    }

    fn close_geometry(&mut self, ui:&AndroidWindow) {
        self.geometry_editor=None;
        GeometryEditor::clear_ui(ui);
        self.geodata.edit_exclude(ui,None);
    }

    fn close_review(&mut self, ui: &AndroidWindow) {
        self.review = None;
        self.review_located = None;
        ui.set_review_rows(Default::default());
        ui.set_review_map_only(false);
        ui.set_review_marker_visible(false);
        ui.set_point_dialog(0);
    }

    fn cleanup_worker(&mut self, ui: &AndroidWindow, message: &str,
        update: impl FnOnce(Dataset, &std::path::Path) -> Result<ResultView, String> + Send + 'static) {
        let Some(relative) = self.session.kit.as_ref() else { return; };
        let path = self.root.join(relative);
        let data = self.geodata.data().clone();
        let (tx, rx) = mpsc::channel();
        match thread::Builder::new().name("foxy-track-cleanup".into()).spawn(move || {
            let _ = tx.send(update(data, &path));
        }) {
            Ok(_) => {
                ui.set_object_menu(0);
                ui.set_review_map_only(false);
                ui.set_img_busy(true);
                if self.review.is_some() {
                    ui.set_review_notice("Обработка трека…".into());
                } else {
                    ui.set_operation_status(message.into());
                }
                self.work = Work::Cleanup { result: rx };
            }
            Err(e) => {
                if self.review.is_some() { ui.set_review_notice(e.to_string().into()); }
                else { Self::show_error(ui, e.to_string()); }
            }
        }
    }

    /// Poll the projection dialog fields from the mobile loop: the Android
    /// backend emits neither LineEdit.edited nor usable property callbacks,
    /// so the two-way recalculation compares the fields against the last
    /// values seen here. The cache includes our own writes, so user input is
    /// never overwritten and no recalculation ping-pong occurs.
    pub fn sync_projection_dialog(&mut self, ui: &AndroidWindow) {
        if ui.get_point_dialog() != 1 {
            self.proj_sync = (String::new(), String::new());
            return;
        }
        let Some((_, declination)) = self.projection else { return; };
        let mag = ui.get_point_dialog_azimuth().to_string();
        let true_az = ui.get_point_dialog_true_azimuth().to_string();
        let parse = |s: &str| s.trim().replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite());
        if mag != self.proj_sync.0 {
            if let Some(v) = parse(&mag) {
                let t = format!("{:.0}", foxy_core::map::true_from_magnetic(v, declination));
                if ui.get_point_dialog_true_azimuth().as_str() != t {
                    ui.set_point_dialog_true_azimuth(t.clone().into());
                }
                self.proj_sync = (mag, t);
                return;
            }
        }
        if true_az != self.proj_sync.1 {
            if let Some(v) = parse(&true_az) {
                let m = format!("{:.0}", foxy_core::map::magnetic_from_true(v, declination));
                if ui.get_point_dialog_azimuth().as_str() != m {
                    ui.set_point_dialog_azimuth(m.clone().into());
                }
                self.proj_sync = (m, true_az);
                return;
            }
        }
        self.proj_sync = (mag, true_az);
    }

    fn current_declination(&self) -> Option<f64> {
        let (lat, lon) = self.camera.get().lat_lon();
        let (year, ordinal) = foxy_services::calendar::local_today();
        declination::declination_deg(lat, lon, year, ordinal).ok().filter(|d| d.is_finite())
    }

    fn close_properties(&mut self, ui: &AndroidWindow) {
        self.editor = None;
        ui.set_draft_waypoint_labels(Default::default());
        ui.set_prop_open(false);
        ui.set_prop_notice("".into());
    }

    fn open_new_waypoint(&mut self, ui:&AndroidWindow, point:(f64,f64), from_map:bool,
        source_name:Option<&str>) {
        if self.kit.is_none() || self.session.kit.is_none() || self.editor.is_some()
            || self.geometry_editor.is_some() || self.drawing.has_points()
            || ui.get_active_tool() != (if from_map { 0 } else { 5 }) || ui.get_prop_open() || ui.get_settings_open()
            || ui.get_sync_open() || ui.get_drop_open() || ui.get_upload_open()
            || ui.get_point_dialog()!=0 { return; }
        let mut waypoint=match self.geodata.data().new_waypoint_draft(point.0,point.1) {
            Ok(w)=>w,
            Err(e)=>{ui.set_operation_status(e.into());return;}
        };
        // A reference point has an authoritative name and geographic
        // position. Keep the original f64 pair; never snap to the tap or
        // round-trip through the coordinate field's display string.
        if let Some(name) = source_name.filter(|name| !name.trim().is_empty()) {
            waypoint.name = name.to_owned();
        }
        let editor=crate::mobile_properties::Editor::new_waypoint(
            waypoint,self.current_declination().unwrap_or(f64::NAN));
        editor.publish(ui);
        self.editor=Some(editor);
        ui.set_prop_notice("".into());
        ui.set_object_menu(0);
        ui.set_prop_open(true);
    }

    fn commit_properties(&mut self, ui: &AndroidWindow, saved: bool) {
        let Some(editor) = self.editor.as_ref() else { return; };
        let data = match editor.commit(self.geodata.data(), saved) {
            Ok(Some(data)) => data,
            Ok(None) => {
                self.close_properties(ui);
                if saved { ui.set_operation_status("Файл сохранён".into()); }
                return;
            }
            Err(e) => {
                ui.set_prop_notice(if saved { format!("Файл сохранён, но свойства не применены: {e}") } else { e }.into());
                return;
            }
        };
        let Some(relative) = self.session.kit.as_ref() else { return; };
        let path = self.root.join(relative);
        let (tx,rx) = mpsc::channel();
        match thread::Builder::new().name("foxy-properties".into()).spawn(move || {
            let result = Prepared::new(data).and_then(|prepared| {
                prepared.data.save(&path)?;
                Ok(prepared)
            });
            let _ = tx.send(result);
        }) {
            Ok(_) => {
                ui.set_img_busy(true);
                ui.set_prop_notice("Применение свойств…".into());
                self.work = Work::PropertyCommit { saved, result:rx };
            }
            Err(e) => ui.set_prop_notice(e.to_string().into()),
        }
    }

    fn start_export_plan(&mut self, ui:&AndroidWindow, plan:crate::mobile_export::Plan,
        save:bool, property:bool) {
        let root=self.export_root.clone();
        let source=self.current_ftp_source();
        let (tx,rx)=mpsc::channel();
        match thread::Builder::new().name("foxy-export".into()).spawn(move || {
            let _=tx.send(plan.write(&root));
        }) {
            Ok(_) => {
                ui.set_img_busy(true);
                if property { ui.set_prop_notice("Подготовка файла…".into()); }
                else { ui.set_operation_status("Подготовка файла…".into()); }
                self.work=Work::ExportEncoding{property,save,source,result:rx};
            }
            Err(e)=>if property {ui.set_prop_notice(e.to_string().into());}
                else {Self::show_error(ui, e.to_string());}
        }
    }

    fn export_message(&self,ui:&AndroidWindow,property:bool,message:String) {
        ui.set_img_busy(false);
        if property {ui.set_prop_notice(message.into());}
        else if message.is_empty() || message == "Файл сохранён" {
            ui.set_operation_status(message.into());
        } else {
            ui.set_operation_status("".into());
            Self::show_error(ui, message);
        }
    }

    fn start_wpt_pick(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp,
        source: KitSource, append: bool, purpose: WptPurpose) -> Result<(), String> {
        std::fs::create_dir_all(&self.wpt_root).map_err(|e| e.to_string())?;
        let stage = tempfile::Builder::new().prefix("wpt-").tempdir_in(&self.wpt_root)
            .map_err(|e| e.to_string())?;
        let storage = document::FtpStorage::new(app, source.clone())?;
        let mode = match &purpose {
            WptPurpose::Export { .. } => "append",
            WptPurpose::Upload { .. } if append => "ftp",
            WptPurpose::Upload { .. } => "new",
        };
        storage.begin_wpt_choice(stage.path(), mode, &UploadDraft::default_wpt())?;
        ui.set_img_busy(true);
        if matches!(&purpose, WptPurpose::Upload { .. }) {
            ui.set_upload_error("".into());
            ui.set_upload_status("Выбор файла WPT…".into());
            ui.set_upload_phase(1);
        } else {
            ui.set_operation_status("".into());
        }
        self.work = Work::WptPick { next: Instant::now(), stage, source, append, purpose };
        Ok(())
    }

    fn wpt_pick_finished(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp,
        source: KitSource, stage: tempfile::TempDir, append: bool, purpose: WptPurpose,
        destination: document::WptDestination) {
        let target = crate::mobile_wpt::Target::new(stage, destination, append);
        let target = target.and_then(|target| {
            if self.current_ftp_source().as_ref() != Some(&source) {
                return Err("Исходный комплект изменился; повторите выбор".into());
            }
            if self.geodata.data().protected_wpt_destination(&target.relative()) {
                return Err("Это принятый файл FoxySync. Выберите другой WPT.".into());
            }
            Ok(target)
        });
        match (target, purpose) {
            (Err(error), purpose) => self.wpt_pick_failed(ui, &purpose, Some(error)),
            (Ok(target), WptPurpose::Export { plan, save }) => {
                let storage = match document::FtpStorage::new(app, source) {
                    Ok(storage) => storage,
                    Err(error) => { self.export_message(ui, false, error); return; }
                };
                let root = self.export_root.clone();
                let (tx, rx) = mpsc::channel();
                match thread::Builder::new().name("mobile-wpt-append".into()).spawn(move || {
                    let _ = tx.send(plan.write_append(&root, storage, target, !save));
                }) {
                    Ok(_) => {
                        ui.set_operation_status("Дополнение WPT…".into());
                        self.work = Work::AppendExport { result: rx };
                    }
                    Err(e) => self.export_message(ui, false, e.to_string()),
                }
            }
            (Ok(target), WptPurpose::Upload { folder }) => {
                self.start_upload_prepare(ui, app, folder, Some(target));
            }
        }
    }

    fn wpt_pick_failed(&self, ui: &AndroidWindow, purpose: &WptPurpose, error: Option<String>) {
        ui.set_img_busy(false);
        match purpose {
            WptPurpose::Export { .. } => self.export_message(ui, false, error.unwrap_or_default()),
            WptPurpose::Upload { .. } => {
                ui.set_upload_phase(0);
                ui.set_upload_status("".into());
                ui.set_upload_error(error.unwrap_or_default().into());
            }
        }
    }

    fn open_upload(&mut self, ui: &AndroidWindow) {
        if ui.get_object_menu() != 1 || self.foxysync.locked() || self.foxysync.active() { return; }
        let Some(source) = self.current_ftp_source() else {
            ui.set_operation_status("Откройте комплект из рабочей папки".into()); return;
        };
        let draft = match UploadDraft::new(self.geodata.data(), self.lists.context()) {
            Ok(draft) => draft,
            Err(e) => { ui.set_operation_status(e.into()); return; }
        };
        ui.set_object_menu(0);
        ui.set_upload_folder(source.document.name.into());
        ui.set_upload_wpt(UploadDraft::default_wpt().into());
        ui.set_upload_has_points(draft.has_points());
        ui.set_upload_summary(draft.summary().into());
        ui.set_upload_status("".into());
        ui.set_upload_log("".into());
        ui.set_upload_error("".into());
        ui.set_upload_percent(0.0);
        ui.set_upload_remaining(false);
        ui.set_upload_cancelling(false);
        ui.set_upload_phase(0);
        self.upload_draft = Some(draft);
        self.upload_batch = None;
        ui.set_upload_open(true);
    }

    fn prepare_upload(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp,
        folder: String, append: bool) {
        if !ui.get_upload_open() || ui.get_upload_phase() != 0 { return; }
        if self.foxysync.active() || self.foxysync.locked() {
            ui.set_upload_error("Остановите FoxySync перед отправкой на FTP.".into()); return;
        }
        let folder = match ftp::validate_folder(&folder, ftp_translation) {
            Ok(folder) => folder.to_owned(),
            Err(e) => { ui.set_upload_error(e.into()); return; }
        };
        let (Some(draft), Some(source)) = (self.upload_draft.as_ref(), self.current_ftp_source()) else {
            ui.set_upload_error("Комплект недоступен".into()); return;
        };
        if draft.has_points() {
            ui.set_upload_wpt(UploadDraft::default_wpt().into());
            if let Err(e) = self.start_wpt_pick(ui, app, source, append, WptPurpose::Upload { folder }) {
                ui.set_upload_error(e.into());
            }
        } else { self.start_upload_prepare(ui, app, folder, None); }
    }

    fn start_upload_prepare(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp,
        folder: String, target: Option<crate::mobile_wpt::Target>) {
        if self.foxysync.active() || self.foxysync.locked() {
            ui.set_img_busy(false); ui.set_upload_phase(0);
            ui.set_upload_error("Остановите FoxySync перед отправкой на FTP.".into()); return;
        }
        let (Some(draft), Some(source), Some(kit), Some(relative)) = (
            self.upload_draft.clone(), self.current_ftp_source(), self.kit.as_ref(), self.session.kit.as_ref()
        ) else {
            ui.set_img_busy(false); ui.set_upload_phase(0); ui.set_upload_error("Комплект недоступен".into()); return;
        };
        let storage = match document::FtpStorage::new(app, source) {
            Ok(storage) => storage,
            Err(e) => { ui.set_img_busy(false); ui.set_upload_phase(0); ui.set_upload_error(e.into()); return; }
        };
        let path = self.root.join(relative);
        let root = self.upload_root.clone();
        let grid = kit.source_grid().cloned();
        let grid_source = kit.grid_source.clone();
        let (tx, rx) = mpsc::channel();
        match thread::Builder::new().name("mobile-ftp-prepare".into()).spawn(move || {
            let result = draft.prepare(storage, &root, &path, grid.as_ref(), grid_source.as_deref(),
                &folder, target, ftp_translation);
            let _ = tx.send(result);
        }) {
            Ok(_) => {
                ui.set_upload_error("".into());
                ui.set_upload_status("Подготовка файлов и сохранение в 10-Tracks…".into());
                ui.set_upload_phase(1);
                ui.set_img_busy(true);
                self.work = Work::UploadPrepare { result: rx };
            }
            Err(e) => {
                ui.set_img_busy(false);
                ui.set_upload_phase(0);
                ui.set_upload_error(e.to_string().into());
            }
        }
    }

    fn send_upload(&mut self, ui: &AndroidWindow) {
        if !ui.get_upload_open() || !matches!(ui.get_upload_phase(), 2 | 4) { return; }
        if self.foxysync.active() || self.foxysync.locked() {
            ui.set_upload_error("Остановите FoxySync перед отправкой на FTP.".into()); return;
        }
        let Some(batch) = self.upload_batch.as_ref() else { return; };
        if batch.remaining() == 0 { return; }
        let job = batch.start(ftp_translation);
        ui.set_upload_error("".into());
        ui.set_upload_log("".into());
        ui.set_upload_status("Начало FTP-передачи…".into());
        ui.set_upload_percent(0.0);
        ui.set_upload_cancelling(false);
        ui.set_upload_phase(3);
        ui.set_img_busy(true);
        self.work = Work::UploadTransfer { job, next: Instant::now() };
    }

    fn close_upload(&mut self, ui: &AndroidWindow) {
        self.upload_draft = None;
        self.upload_batch = None;
        ui.set_upload_open(false);
    }

    pub fn map_tap(&mut self, ui: &AndroidWindow, v: Viewport, c: Camera, point: (f64, f64)) {
        if ui.get_img_busy() || ui.get_active_tool() != 0
            || ui.get_settings_open() || ui.get_drop_open() || ui.get_sync_open()
            || ui.get_prop_open() || ui.get_point_dialog() != 0 || ui.get_upload_open()
            || ui.get_search_open() || self.geometry_editor.is_some() || self.drawing.has_points() { return; }
        // Only a completed long touch reaches here. A new long touch
        // replaces the candidate list at its own position.
        ui.set_object_menu(0);
        let place = self.wikimapia.place_at(ui, v, c, point, false);
        self.wikimapia.close(ui);
        self.map_picker.open(ui, self.geodata.data(), self.geodata.display_colors(),
            self.kit.as_ref(), v, c, point, self.lists.selected(), self.geodata.search_revision(), place);
    }

    fn copy_map_coordinates(&self, ui: &AndroidWindow, app: &slint::android::AndroidApp, point: (f64,f64)) {
        let text = foxy_core::coordinates::format_decimal_pair(point.1, point.0);
        match document::copy_coordinate_text(app, &text) {
            Ok(()) => ui.set_operation_status("Координаты скопированы".into()),
            Err(e) => ui.set_operation_status(e.into()),
        }
    }

    fn create_map_waypoint(&mut self, ui: &AndroidWindow, point: (f64,f64), source_name: Option<&str>) {
        if self.kit.is_none() {
            ui.set_operation_status("Для создания точки откройте комплект".into());
            return;
        }
        self.open_new_waypoint(ui, point, true, source_name);
    }

    fn map_pick_row(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp,
        token: i32, row: i32, long: bool, x: f32, y: f32) {
        let Some(target) = self.map_picker.target(ui, token, row, self.geodata.search_revision()) else { return; };
        // Changing rows dismisses the previous action strip, not the
        // candidate list or its shared selection.
        ui.set_object_menu(0);
        ui.set_map_reference_open(false);
        match target {
            PickTarget::Copy(point) if !long => {
                self.map_picker.invalidate(ui);
                self.copy_map_coordinates(ui, app, point);
            }
            PickTarget::Create(point) if !long => {
                self.map_picker.invalidate(ui);
                self.create_map_waypoint(ui, point, None);
            }
            PickTarget::Object(id) => {
                if long { document::list_haptic(app); }
                self.lists.object_gesture(ui, self.geodata.data(), self.geodata.display_colors(), id, long, x, y);
                self.map_picker.refresh_selection(self.lists.selected());
            }
            PickTarget::Reference(_) | PickTarget::Wikimapia(..) if !long && !self.lists.selected().is_empty() => {
                self.lists.select_all_or_clear(ui, self.geodata.data(), self.geodata.display_colors(), false);
                self.map_picker.refresh_selection(self.lists.selected());
            }
            PickTarget::Reference(point) if !long => self.map_picker.show_reference(ui, point, x, y),
            PickTarget::Wikimapia(id,name) if !long => {
                self.map_picker.invalidate(ui);
                self.wikimapia.select_place(ui, id, name, false);
            }
            _ => {}
        }
    }

    fn map_reference(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp, command: i32) {
        let Some(reference) = self.map_picker.reference(ui, self.geodata.search_revision()).cloned() else { return; };
        self.map_picker.invalidate(ui);
        let point = (reference.lon, reference.lat);
        match command {
            0 => self.copy_map_coordinates(ui, app, point),
            1 => {
                if let Some(camera) = Camera::from_lat_lon(reference.lat, reference.lon, self.camera.get().zoom) {
                    self.camera.set(camera);
                }
            }
            2 => self.create_map_waypoint(ui, point, Some(reference.name.as_str())),
            _ => {}
        }
    }

    pub fn action(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp, action: Action) {
        if matches!(&action, Action::CancelUpload) {
            if let Work::UploadTransfer { job, .. } = &self.work {
                job.cancel();
                ui.set_upload_cancelling(true);
            }
            return;
        }
        if ui.get_upload_open() && !matches!(&action,
            Action::PrepareUpload(..) | Action::SendUpload | Action::CloseUpload) { return; }

        if matches!(action, Action::CancelDownload) {
            match &self.work {
                Work::Download { progress, .. } | Work::FtpScan { progress, .. } => {
                    progress.cancel()
                }
                Work::FtpFetch { progress, job, .. } => {
                    progress.cancel();
                    job.cancel();
                }
                _ => {}
            }
            return;
        }
        if ui.get_img_busy() {
            return;
        }
        if self.editor.is_some() && !matches!(&action,
            Action::EditProperty(..) | Action::FinishProperties(_) | Action::SaveProperties(_) | Action::SelectPropertySource) {
            return;
        }
        match ui.get_point_dialog() {
            0 => {},
            3 if matches!(&action, Action::ReviewToggle(_) | Action::ReviewFilter(_)
                | Action::ReviewClear | Action::ReviewLocate(_) | Action::ReviewEdit(_)
                | Action::ReviewRepeat | Action::ReviewClose | Action::ReviewOutsideGrid | Action::ReviewCenter) => {},
            1 | 2 if matches!(&action, Action::FinishPointDialog(..)) => {},
            _ => return,
        }
        if self.geometry_editor.is_some() && !matches!(&action,
            Action::ChooseDrawTool(0 | 4) | Action::UndoGeometry | Action::DeleteGeometryVertex |
            Action::FinishGeometry | Action::CancelGeometry | Action::SelectMap(_) | Action::Fit |
            Action::Dismiss | Action::SyncOpen | Action::SyncStart | Action::SyncStop |
            Action::SyncRefresh | Action::SyncConfirm(_) | Action::SyncForget | Action::DropOpen |
            Action::DropStart | Action::DropStop | Action::DropRefresh | Action::DropIp(_) |
            Action::SetTheme(_) | Action::CycleTrackDisplay) {
            ui.set_operation_status("Сначала завершите или отмените редактирование геометрии".into());
            return;
        }
        if self.drawing.has_points() && matches!(&action,
            Action::ChooseRoot | Action::ChooseKit | Action::ChooseRemote |
            Action::OpenSession | Action::ClearSession) {
            ui.set_operation_status("Сначала завершите или отмените черновик".into());
            return;
        }
        // A running listener is tied to one immutable SAF kit. Complete
        // shutdown (including SAF writes) before any request can replace it.
        if (self.foxydrop.active() || self.foxysync.active()) && matches!(action,
            Action::ChooseRoot | Action::ChooseKit | Action::ChooseRemote |
            Action::OpenSession | Action::ClearSession) {
            self.foxydrop.stop(ui);
            self.foxysync.stop(ui);
            self.after_network = Some(action);
            ui.set_img_busy(true);
            ui.set_operation_status("Остановка сетевых служб…".into());
            return;
        }
        match action {
            Action::SyncOpen => {
                if let Some(source) = self.current_ftp_source() {
                    self.foxysync.open(ui, app, &source);
                } else {
                    ui.set_operation_status("Повторно выберите комплект в рабочей папке".into());
                }
            }
            Action::SyncStart => {
                if let Some(source) = self.current_ftp_source() {
                    self.foxysync.start(ui, app, source);
                }
            }
            Action::SyncStop => self.foxysync.stop(ui),
            Action::SyncRefresh => self.foxysync.refresh(ui, app),
            Action::SyncConfirm(code) => self.foxysync.confirm(ui, &code),
            Action::SyncForget => self.foxysync.forget(ui),
            Action::DropOpen => {
                if self.foxysync.locked() { return; }
                if let Some(source) = self.current_ftp_source() {
                    self.foxydrop.open(ui, app, &source);
                } else {
                    ui.set_operation_status("Повторно выберите комплект в рабочей папке".into());
                }
            }
            Action::DropStart => {
                if self.foxysync.locked() { return; }
                if let Some(source) = self.current_ftp_source() {
                    self.foxydrop.start(ui, app, source);
                }
            }
            Action::DropStop => self.foxydrop.stop(ui),
            Action::DropRefresh => self.foxydrop.refresh(ui, app),
            Action::DropIp(i) => self.foxydrop.select(i),
            Action::CancelDownload => {}
            Action::EditFtp => self.request(ui, app, Request::EditFtp, ""),
            Action::EditWikimapia => self.request(ui, app, Request::EditWikimapia, ""),
            Action::WikimapiaClose => self.wikimapia.close(ui),
            Action::WikimapiaOpen => {
                if let Some(url) = self.wikimapia.selected_url() {
                    if let Err(e) = document::open_wikimapia_url(app, &url) {
                        ui.set_operation_status(e.into());
                    }
                }
            },
            Action::ChooseRemote => {
                if let Some(root) = self.settings.root.clone() {
                    self.request(ui, app, Request::ChooseRemote(&root.uri), "");
                } else {
                    ui.set_settings_open(true);
                    ui.set_operation_status("Сначала укажите рабочую папку".into());
                }
            }
            Action::ChooseRoot => self.request(
                ui,
                app,
                Request::ChooseRoot,
                "Выберите Foxyxplorer либо Документы для создания папки",
            ),
            Action::ChooseImg | Action::ChooseKit => {
                if let Some(root) = self.settings.root.clone() {
                    let img = matches!(action, Action::ChooseImg);
                    let (req, status) = if img {
                        (Request::ChooseImg(&root.uri), "Выберите карту IMG")
                    } else {
                        (Request::ChooseKit(&root.uri), "Выберите комплект")
                    };
                    self.request(ui, app, req, status);
                } else {
                    ui.set_settings_open(true);
                    ui.set_operation_status("Сначала укажите рабочую папку".into());
                }
            }
            Action::ChooseGeodata => self.choose_geodata(ui, app),
            Action::ClearImg => self.clear_img(ui, app),
            Action::OpenSession => {
                if let Some(root) = self.settings.root.clone() {
                    self.request_with(
                        ui,
                        app,
                        Request::ChooseSession(&root.uri),
                        "Выберите сессию…",
                        PickPurpose::LoadNamed,
                    );
                } else {
                    ui.set_settings_open(true);
                    ui.set_operation_status("Сначала укажите рабочую папку".into());
                }
            }
            Action::SaveSession => self.save_named(ui, app),
            Action::ClearSession => self.request_with(
                ui,
                app,
                Request::ConfirmClearSession,
                "",
                PickPurpose::ClearSession,
            ),
            Action::SelectMap(i) => {
                if let Ok(i) = usize::try_from(i) {
                    if let Some(&layer) = self.choices.get(i) {
                        self.select(ui, layer);
                        if ui.get_open_list() == 3 {
                            let previous = ui.get_previous_object_list();
                            ui.set_open_list(if self.kit.is_some() && matches!(previous, 1 | 2) {
                                previous
                            } else {
                                0
                            });
                            ui.set_previous_object_list(0);
                        }
                        self.save(ui, app);
                    }
                }
            }
            Action::CycleTrackDisplay => {
                self.geodata.cycle_track_display(ui);
                self.lists.update(ui, self.geodata.data(), self.geodata.display_colors());
            }
            Action::Fit => {
                // Fitting is performed on the next valid viewport.
                self.fit_requested = true;
            }
            Action::ChooseDrawTool(tool) => {
                if self.geometry_editor.is_some() {
                    self.geometry_abort(ui);
                    ui.set_active_tool(if tool == 4 {4} else {0});
                    return;
                }
                if tool != 0 && self.kit.is_none() {
                    ui.set_operation_status("Для рисования откройте комплект".into());
                    return;
                }
                ui.set_object_menu(0);
                if tool == 5 {
                    if self.drawing.has_points() {
                        ui.set_operation_status("Сначала завершите или отмените текущий черновик".into());
                        return;
                    }
                    if ui.get_active_tool()!=5 {
                        self.drawing.cancel(ui); // discard only an empty draft
                        ui.set_active_tool(5);
                        ui.set_operation_status("Коснитесь карты для создания точки".into());
                    }
                    return;
                }
                if let Err(e) = self.drawing.choose(ui, tool) { ui.set_operation_status(e.into()); }
            }
            Action::DrawTap(tool, point) => {
                if tool == 5 {
                    self.open_new_waypoint(ui,point,false,None);
                } else if self.kit.is_some() {
                    if let Err(e) = self.drawing.tap(ui, tool, point) {
                        ui.set_operation_status(e.into());
                    }
                }
            }
            Action::EditGeometry => {
                if self.drawing.has_points() {
                    ui.set_operation_status("Сначала завершите или отмените черновик рисования".into());
                    return;
                }
                if ui.get_object_menu()!=1 {return;}
                let &[ObjectId::Track(id)]=self.lists.context() else {return;};
                match self.geodata.data().geometry_source(id).and_then(GeometryEditor::new) {
                    Ok(mut editor)=>{
                        self.drawing.cancel(ui);
                        ui.set_object_menu(0);
                        ui.set_open_list(0);
                        ui.set_previous_object_list(0);
                        ui.set_tools_open(true);
                        ui.set_edit_active(true);
                        ui.set_active_tool(4);
                        editor.controls(ui);
                        self.geodata.edit_exclude(ui,Some(editor.id()));
                        ui.set_operation_status(editor.hint().into());
                        self.geometry_editor=Some(editor);
                    }
                    Err(e)=>ui.set_operation_status(e.into()),
                }
            }
            Action::UndoGeometry => {
                if let Some(editor)=self.geometry_editor.as_mut(){editor.undo(ui);}
            }
            Action::DeleteGeometryVertex => {
                if let Some(editor)=self.geometry_editor.as_mut(){
                    if let Err(e)=editor.delete(ui){ui.set_operation_status(e.into());}
                }
            }
            Action::CancelGeometry => self.close_geometry(ui),
            Action::FinishGeometry => {
                let Some(editor)=self.geometry_editor.as_ref() else {return;};
                match editor.replacement() {
                    Ok(None)=>self.close_geometry(ui),
                    Ok(Some(track))=>{
                        let source=editor.source().clone();
                        self.generated_object_with_kind(ui,app,GeoCommit::GeometryEdit,move |mut data|{
                            let name=track.name.clone();
                            data.replace_geometry(&source,track)?;
                            Ok((data,format!("Геометрия сохранена: {name}")))
                        });
                    }
                    Err(e)=>ui.set_operation_status(e.into()),
                }
            }
            Action::UndoDraw => self.drawing.undo(ui),
            Action::CancelDraw => self.drawing.cancel(ui),
            Action::FinishDraw => {
                if self.kit.is_none() { return; }
                let Some(draft) = self.drawing.for_commit() else { return; };
                ui.set_object_menu(0);
                // Keep the draft live until the worker has saved the snapshot.
                self.generated_object_with_kind(ui, app, GeoCommit::Drawing, move |mut data| {
                    let name = data.insert_drawing(&draft)?;
                    Ok((data, format!("Создан объект: {name}")))
                });
            }
            Action::Dismiss => {
                if !ui.get_img_busy() && !ui.get_download_active() {
                    ui.set_operation_status("".into());
                }
            }
            Action::CenterContext => {
                if ui.get_object_menu() != 1 || self.kit.is_none() { return; }
                let ids = self.lists.context();
                let next = crate::current_viewport(ui).and_then(|v|
                    self.geodata.data().center_objects(ids, self.camera.get(), v));
                ui.set_object_menu(0);
                if let Some(next) = next {
                    // Hide the floating list so the centered geometry isn't
                    // obscured on a phone. Keep its selection and search.
                    ui.set_open_list(0);
                    self.camera.set(next);
                    self.save(ui, app);
                } else {
                    ui.set_operation_status("Нет координат для центрирования".into());
                }
            }
            Action::SelectAllOrClear(all) => {
                if self.drawing.has_points() { return; }
                self.lists.select_all_or_clear(ui, self.geodata.data(), self.geodata.display_colors(), all);
            }
            Action::DeleteSelected => {
                if self.drawing.has_points() { return; }
                let ids = self.lists.selected().to_vec();
                self.confirm_delete_objects(ui, app, ids);
            }
            Action::History(redo) => self.start_history(ui, app, redo),
            Action::DeleteContext => {
                if ui.get_object_menu() != 1 { return; }
                let ids = self.lists.context().to_vec();
                self.confirm_delete_objects(ui, app, ids);
            }
            Action::SetTheme(index) => {
                if let Some(mode) = ThemeMode::from_index(index) {
                    if mode != self.settings.theme {
                        let mut candidate = self.settings.clone();
                        candidate.theme = mode;
                        match candidate.save(&self.settings_path) {
                            Ok(()) => {
                                self.settings = candidate;
                                self.refresh_theme(ui, app);
                            }
                            Err(e) => Self::show_error(ui, format!("Не удалось сохранить тему: {e}")),
                        }
                    }
                }
                ui.set_theme_mode(self.settings.theme.index());
            }
            Action::OpenLicenses => {
                ui.set_licenses_contents(license_text().into());
                ui.set_licenses_open(true);
            }
            Action::LicensesBack => {
                ui.set_licenses_contents("".into());
                ui.set_licenses_open(false);
            }
            Action::OpenLink(url) => {
                if let Err(error) = crate::document::open_url(app, url) {
                    Self::show_error(ui, error);
                }
            }
            Action::CheckUpdate => self.check_update(ui),
            Action::SetSimplifyTolerance(value) => {
                if !value.is_finite() { return; }
                let tenths = value.round().clamp(1.0, 100.0) as u32;
                if tenths == self.settings.simplify_tenths { return; }
                let mut candidate = self.settings.clone();
                candidate.simplify_tenths = tenths;
                match candidate.save(&self.settings_path) {
                    Ok(()) => self.settings = candidate,
                    Err(e) => Self::show_error(ui, format!("Не удалось сохранить допуск: {e}")),
                }
                ui.set_simplify_tenths(self.settings.simplify_tenths as f32);
            }
            Action::SimplifyTracks => {
                if ui.get_object_menu() != 1 || self.kit.is_none() { return; }
                let ids = match self.geodata.data().processing_ids(self.lists.context()) {
                    Ok(ids) => ids,
                    Err(e) => { ui.set_operation_status(e.into()); return; }
                };
                let tolerance = f64::from(self.settings.simplify_tenths) / 10.0;
                ui.set_object_menu(0);
                self.generated_object(ui, app, move |mut data| {
                    let (before, after) = data.simplify_tracks(&ids, tolerance)?;
                    Ok((data, format!("Упрощено треков: {} ({tolerance:.1} м), точек: {before} → {after}", ids.len())))
                });
                if ui.get_img_busy() { ui.set_operation_status("Упрощение треков…".into()); }
            }
            Action::CleanupTrack => {
                if ui.get_object_menu() != 1 || self.kit.is_none() { return; }
                let &[ObjectId::Track(id)] = self.lists.context() else { return; };
                if let Err(e) = self.geodata.data().editable_line(id) {
                    ui.set_operation_status(e.into()); return;
                }
                self.cleanup_worker(ui, "Очистка трека…", move |data, path| mobile_cleanup::clean(data, id, path));
            }
            Action::OpenTrackList => {
                if ui.get_object_menu() != 1 || self.kit.is_none() { return; }
                let &[ObjectId::Track(id)] = self.lists.context() else { return; };
                if self.geodata.data().tracklist_source(id).is_err() { return; }
                self.cleanup_worker(ui, "Открытие списка точек…", move |data, _| mobile_cleanup::open(data, id, None));
            }
            Action::MergeTracks => {
                if ui.get_object_menu() != 1 || self.kit.is_none() { return; }
                let ids = self.lists.context().to_vec();
                ui.set_object_menu(0);
                self.generated_object(ui, app, move |mut data| {
                    let name = data.merge_tracks(&ids)?;
                    Ok((data, format!("Объединено треков: {} — {name}", ids.len())))
                });
            }
            Action::SplitSegments => {
                if ui.get_object_menu() != 1 || self.kit.is_none() { return; }
                let &[ObjectId::Track(id)] = self.lists.context() else { return; };
                ui.set_object_menu(0);
                self.generated_object(ui, app, move |mut data| {
                    let count = data.split_segments(id)?;
                    Ok((data, format!("Трек разделён на {count} треков")))
                });
            }
            Action::ConvertArea => {
                if ui.get_object_menu() != 1 || self.kit.is_none() { return; }
                let &[ObjectId::Track(id)] = self.lists.context() else { return; };
                ui.set_object_menu(0);
                self.generated_object(ui, app, move |mut data| {
                    data.convert_area(id)?;
                    Ok((data, "Область преобразована в трек".into()))
                });
            }
            Action::ReviewOutsideGrid => {
                let Some(review) = self.review.as_ref() else { return; };
                if review.cleanup() || !review.matches(self.geodata.data()) { return; }
                let Some(grid) = self.kit.as_ref().and_then(Kit::display_grid).cloned() else {
                    ui.set_review_notice("В комплекте нет сетки привязки".into()); return;
                };
                let id = review.id();
                self.cleanup_worker(ui, "Поиск точек вне сетки…", move |data, _|
                    mobile_cleanup::open(data, id, Some(grid)));
            }
            Action::ReviewCenter => {
                let Some(review) = self.review.as_ref() else { return; };
                if !review.matches(self.geodata.data()) { return; }
                if let Some(camera) = crate::current_viewport(ui).and_then(|v| review.center(self.camera.get(), v)) {
                    self.camera.set(camera);
                    self.review_located = None;
                    ui.set_review_marker_visible(false);
                    ui.set_review_map_only(true);
                }
            }
            Action::ReviewToggle(row) => {
                if let Some(review) = self.review.as_ref() { review.toggle(ui, row); }
            }
            Action::ReviewFilter(only) => {
                if let Some(review) = self.review.as_ref() { review.filter(ui, only); }
            }
            Action::ReviewClear => {
                if let Some(review) = self.review.as_ref() { review.clear_selection(ui); }
            }
            Action::ReviewLocate(row) => {
                let Some(review) = self.review.as_ref() else { return; };
                let Some((lat, lon)) = review.point(row) else { return; };
                let Some(camera) = Camera::from_lat_lon(lat, lon, self.camera.get().zoom) else { return; };
                self.camera.set(camera);
                self.review_located = Some((lat,lon));
                ui.set_review_map_only(true);
            }
            Action::ReviewEdit(code) => {
                use foxy_core::tracklist::TrackListEditCommand as C;
                let Some(review) = self.review.as_ref() else { return; };
                if !review.matches(self.geodata.data()) || !review.writable() {
                    ui.set_review_notice("Трек защищён или изменился; откройте список заново".into()); return;
                }
                let id = review.id();
                let cleanup = review.cleanup();
                let keys = review.keys();
                let command = match code {
                    0 => C::Break, 1 => C::Join,
                    2 => C::Delete { leave_gap: false }, 3 => C::Delete { leave_gap: true },
                    4 => { let Some(anchor) = review.split_anchor() else { return; }; C::Split { anchor } },
                    5 => C::Stitch,
                    _ => return,
                };
                self.cleanup_worker(ui, "Обработка трека…", move |data, path| mobile_cleanup::edit(data, id, keys, command, path, cleanup));
            }
            Action::ReviewRepeat => {
                let Some(review) = self.review.as_ref() else { return; };
                if !review.cleanup() || !review.matches(self.geodata.data()) || !review.writable() { return; }
                let id = review.id();
                self.cleanup_worker(ui, "Очистка трека…", move |data, path| mobile_cleanup::clean(data, id, path));
            }
            Action::ReviewClose => self.close_review(ui),
            Action::CopyTrack => {
                if ui.get_object_menu() != 1 || self.kit.is_none() { return; }
                let &[ObjectId::Track(id)] = self.lists.context() else { return; };
                ui.set_object_menu(0);
                self.generated_object(ui, app, move |mut data| {
                    let name = data.copy_track(id)?;
                    Ok((data, format!("Создана копия: {name}")))
                });
            }
            Action::CopyCoordinates(format) => {
                if ui.get_object_menu() != 3 { return; }
                let &[ObjectId::Waypoint(id)] = self.lists.context() else { return; };
                let Some(w) = self.geodata.data().waypoints().find(|w| w.id == id) else { return; };
                if !(w.lat.abs() <= 90.0 && w.lon.abs() <= 180.0) { return; }
                let text = match format {
                    0 => foxy_core::coordinates::format_decimal_pair(w.lat, w.lon),
                    1 | 2 => foxy_core::coordinates::waypoint_sexagesimal_copy(w.lat, w.lon, format == 2),
                    _ => return,
                };
                ui.set_object_menu(0);
                if let Err(e) = document::copy_coordinate_text(app, &text) {
                    ui.set_operation_status(e.into());
                }
            }
            Action::OpenProjection => {
                if ui.get_object_menu() != 1 || self.kit.is_none() { return; }
                let &[ObjectId::Waypoint(id)] = self.lists.context() else { return; };
                let Some(w) = self.geodata.data().waypoints().find(|w| w.id == id) else { return; };
                let Some(declination) = self.current_declination() else {
                    ui.set_operation_status("Магнитное склонение недоступно".into());
                    ui.set_object_menu(0);
                    return;
                };
                ui.set_point_dialog_name(w.name.as_str().into());
                ui.set_point_dialog_declination(format!("{declination:+.2}°").into());
                ui.set_point_dialog_azimuth("0".into());
                ui.set_point_dialog_true_azimuth(format!("{:.0}", foxy_core::map::normalize_bearing(declination)).into());
                ui.set_point_dialog_distance("100".into());
                ui.set_point_dialog_error("".into());
                self.projection = Some((id, declination));
                ui.set_point_dialog(1);
            }
            Action::MeasurePoints => {
                if ui.get_object_menu() != 1 { return; }
                let &[ObjectId::Waypoint(a), ObjectId::Waypoint(b)] = self.lists.context() else { return; };
                let data = self.geodata.data();
                let (Some(from), Some(to)) = (data.waypoints().find(|w| w.id == a),
                    data.waypoints().find(|w| w.id == b)) else { return; };
                if ![from, to].iter().all(|w| w.lat.abs() <= 90.0 && w.lon.abs() <= 180.0) { return; }
                let distance = foxy_core::domain::haversine_m(from.lat, from.lon, to.lat, to.lon);
                if !distance.is_finite() { return; }
                let bearing = self.current_declination().filter(|_| distance > 0.0)
                    .map(|d| foxy_core::map::magnetic_from_true(
                        foxy_core::map::true_bearing(from.lat, from.lon, to.lat, to.lon), d))
                    .filter(|a| a.is_finite());
                let endpoint = |w: &foxy_core::domain::Waypoint| format!("{} ({:.6}, {:.6})", w.name, w.lat, w.lon);
                ui.set_point_measure_from(endpoint(from).into());
                ui.set_point_measure_to(endpoint(to).into());
                ui.set_point_measure_distance(if distance >= 1000.0 { format!("{:.2} км", distance / 1000.0) }
                    else { format!("{distance:.0} м") }.into());
                ui.set_point_measure_bearing(bearing.map_or_else(|| "—".into(), |a| format!("{:.0}°", a.round().rem_euclid(360.0))).into());
                let true_bearing = (distance > 0.0)
                    .then(|| foxy_core::map::true_bearing(from.lat, from.lon, to.lat, to.lon))
                    .map(foxy_core::map::normalize_bearing)
                    .filter(|a| a.is_finite());
                ui.set_point_measure_true_bearing(true_bearing.map_or_else(|| "—".into(), |a| format!("{:.0}°", a.round().rem_euclid(360.0))).into());
                ui.set_point_dialog(2);
            }
            Action::FinishPointDialog(apply, azimuth, distance) => {
                if ui.get_point_dialog() == 0 { return; }
                if apply && ui.get_point_dialog() == 1 {
                    let Some((id, declination)) = self.projection else { return; };
                    let parse = |s: &str| s.trim().replace(',', ".").parse::<f64>().ok().filter(|n| n.is_finite());
                    let Some(azimuth) = parse(&azimuth).filter(|n| (0.0..360.0).contains(n)) else {
                        ui.set_point_dialog_error("Азимут: от 0 до 360° (не включая 360)".into()); return;
                    };
                    let Some(distance) = parse(&distance).filter(|n| *n >= 0.0) else {
                        ui.set_point_dialog_error("Расстояние должно быть неотрицательным числом".into()); return;
                    };
                    self.projection = None;
                    ui.set_point_dialog(0);
                    self.generated_object(ui, app, move |mut data| {
                        let name = data.project_point(id, azimuth, distance, declination)?;
                        Ok((data, format!("Создана проекция: {name}")))
                    });
                } else {
                    self.projection = None;
                    ui.set_point_dialog(0);
                }
            }
            Action::EditProjectionMag(value) => {
                if ui.get_point_dialog() != 1 { return; }
                let Some((_, declination)) = self.projection else { return; };
                let Ok(v) = value.trim().replace(',', ".").parse::<f64>() else { return; };
                if !v.is_finite() { return; }
                let true_az = format!("{:.0}", foxy_core::map::true_from_magnetic(v, declination));
                if ui.get_point_dialog_true_azimuth().as_str() != true_az {
                    ui.set_point_dialog_true_azimuth(true_az.into());
                }
            }
            Action::EditProjectionTrue(value) => {
                if ui.get_point_dialog() != 1 { return; }
                let Some((_, declination)) = self.projection else { return; };
                let Ok(v) = value.trim().replace(',', ".").parse::<f64>() else { return; };
                if !v.is_finite() { return; }
                let magnetic = format!("{:.0}", foxy_core::map::magnetic_from_true(v, declination));
                if ui.get_point_dialog_azimuth().as_str() != magnetic {
                    ui.set_point_dialog_azimuth(magnetic.into());
                }
            }
            Action::OpenProperties => {
                if ui.get_object_menu()!=1 || self.kit.is_none() || ui.get_settings_open()
                    || ui.get_sync_open() || ui.get_drop_open() {return;}
                let &[id] = self.lists.context() else {return;};
                let (lat,lon)=self.camera.get().lat_lon();
                let (year,ordinal)=foxy_services::calendar::local_today();
                let declination=if matches!(id,crate::mobile_export::ObjectId::Waypoint(_)) {
                    declination::declination_deg(lat,lon,year,ordinal).unwrap_or(f64::NAN)
                } else {f64::NAN};
                let Some(editor)=crate::mobile_properties::Editor::new(self.geodata.data(),id,declination) else {return;};
                ui.set_prop_notice("".into());
                editor.publish(ui);
                self.editor=Some(editor);
                ui.set_object_menu(0);
                ui.set_prop_open(true);
            }
            Action::EditProperty(field,value) => {
                if let Some(editor)=self.editor.as_mut() {
                    editor.edit(field,&value,self.kit.as_ref().and_then(Kit::source_grid));
                    editor.publish(ui);
                    ui.set_prop_notice("".into());
                }
            }
            Action::FinishProperties(apply) => {
                if apply {self.commit_properties(ui,false);}
                else {self.close_properties(ui);}
            }
            Action::SelectPropertySource => {
                if self.editor.is_none() || !ui.get_prop_open() { return; }
                if let Err(e) = crate::document::select_property_source(app, ui.get_prop_data().source.as_str()) {
                    ui.set_prop_notice(e.into());
                }
            }
            Action::SaveProperties(ext) => {
                let Some(editor)=self.editor.as_ref() else {return;};
                let Some(format)=crate::mobile_export::Format::parse(&ext.to_lowercase()) else {return;};
                match editor.export(format) {
                    Ok(plan)=>self.start_export_plan(ui,plan,true,true),
                    Err(e)=>ui.set_prop_notice(e.into()),
                }
            }
            Action::OpenUpload => self.open_upload(ui),
            Action::PrepareUpload(folder, append) => self.prepare_upload(ui, app, folder, append),
            Action::SendUpload => self.send_upload(ui),
            Action::CancelUpload => {},
            Action::CloseUpload => self.close_upload(ui),
            Action::Export(ext, save) => {
                if ui.get_object_menu() != 2 || self.kit.is_none() ||
                    ui.get_settings_open() || ui.get_sync_open() || ui.get_drop_open() {
                    return;
                }
                ui.set_object_menu(0);
                let Some(format) = crate::mobile_export::Format::parse(&ext) else { return; };
                let plan = match crate::mobile_export::Plan::new(self.geodata.data(), self.lists.context(), format) {
                    Ok(plan) => plan,
                    Err(e) => { ui.set_operation_status(e.into()); return; }
                };
                if format == crate::mobile_export::Format::Append {
                    let Some(source) = self.current_ftp_source() else {
                        Self::show_error(ui, "Откройте комплект из рабочей папки".into()); return;
                    };
                    if let Err(e) = self.start_wpt_pick(ui, app, source, true, WptPurpose::Export { plan, save }) {
                        self.export_message(ui, false, e);
                    }
                } else { self.start_export_plan(ui,plan,save,false); }
            }
            Action::SearchNavigate(revision, row, member, fit) => {
                let Some(v) = crate::current_viewport(ui) else { return; };
                let grid = self.kit.as_ref().and_then(Kit::source_grid);
                if let Some(nav) = self.search.navigate(ui, &self.geodata, grid, self.camera.get(), v,
                    revision, row, member, fit) {
                    if let Some(id) = nav.object {
                        let (data, colors) = self.geodata.list_data_mut();
                        let Some(change) = self.lists.select_search(ui, data, colors, id) else { return; };
                        if change != Change::None {
                            self.geodata.visibility_changed(ui, change == Change::Tracks);
                            self.session.geo_hidden = Some(self.geodata.data().hidden_ids());
                        }
                    }
                    self.camera.set(nav.camera);
                    self.fit_requested = false;
                    self.save(ui, app);
                }
            }
            Action::MapPickRow(token, row, long, x, y) => self.map_pick_row(ui, app, token, row, long, x, y),
            Action::MapReference(command) => self.map_reference(ui, app, command),
            Action::List(action) => {
                self.map_picker.invalidate(ui);
                if self.kit.is_none() || ui.get_settings_open() || ui.get_sync_open() || ui.get_drop_open() {
                    return;
                }
                if matches!(&action, ListAction::Gesture(_, _, true, _, _)) {
                    document::list_haptic(app);
                }
                let (data, colors) = self.geodata.list_data_mut();
                let changed = self.lists.action(ui, data, colors, action);
                if changed != Change::None {
                    self.geodata
                        .visibility_changed(ui, changed == Change::Tracks);
                    self.session.geo_hidden = Some(self.geodata.data().hidden_ids());
                    // Small metadata only, never serialize all vertices on a tap.
                    self.save(ui, app);
                }
            }
        }
    }

    pub fn dismiss_search(&mut self, ui: &AndroidWindow) {
        self.search.close(ui);
    }

    /// Manual update check against GitHub releases, like the desktop About.
    fn check_update(&self, ui: &AndroidWindow) {
        let busy = UPDATE_WORKER.with(|worker| worker.borrow().is_some());
        if busy { return; }
        let (tx, rx) = mpsc::channel();
        let task = std::thread::Builder::new().name("release-check".into()).spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all().build().map_err(|_| ())
                .and_then(|rt| rt.block_on(
                    foxy_services::update_check::fetch_latest_release(APP_VERSION)));
            let _ = tx.send(foxy_services::update_check::Status::from_result(result, APP_VERSION));
        });
        match task {
            Ok(_) => {
                UPDATE_WORKER.with(|worker| *worker.borrow_mut() = Some(rx));
                UPDATE_STATUS.with(|status| *status.borrow_mut() =
                    foxy_services::update_check::Status::Checking);
            }
            Err(_) => {
                UPDATE_STATUS.with(|status| *status.borrow_mut() =
                    foxy_services::update_check::Status::Failed);
            }
        }
        let status = UPDATE_STATUS.with(|status| status.borrow().clone());
        ui.set_update_status(update_message(&status).into());
        ui.set_update_busy(true);
    }

    /// Publishes a finished update check to the UI, called from tick().
    fn poll_update(&self, ui: &AndroidWindow) {
        let result = UPDATE_WORKER.with(|worker| {
            worker.borrow().as_ref().map(mpsc::Receiver::try_recv)
        });
        let status = match result {
            None | Some(Err(mpsc::TryRecvError::Empty)) => return,
            Some(Ok(status)) => status,
            Some(Err(mpsc::TryRecvError::Disconnected)) =>
                foxy_services::update_check::Status::Failed,
        };
        UPDATE_WORKER.with(|worker| *worker.borrow_mut() = None);
        UPDATE_STATUS.with(|cell| *cell.borrow_mut() = status.clone());
        ui.set_update_status(update_message(&status).into());
        ui.set_update_busy(false);
        ui.set_update_available(matches!(status, foxy_services::update_check::Status::Available(_)));
    }

    pub fn tick(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp, v: Viewport) {
        self.map_picker.prune(ui, self.geodata.search_revision(), v, self.camera.get());
        if self.settings.theme == ThemeMode::System && self.last_theme_check.elapsed() >= Duration::from_secs(1) {
            self.refresh_theme(ui, app);
        }
        self.poll_update(ui);
        self.foxydrop.poll(ui);
        self.foxysync.poll(ui);
        if self.foxysync.locked() {
            if self.foxydrop.active() { self.foxydrop.stop(ui); }
            if ui.get_drop_open() { ui.set_drop_open(false); }
        }
        if !self.foxydrop.active() && !self.foxysync.active() {
            if let Some(action) = self.after_network.take() {
                ui.set_img_busy(false);
                ui.set_operation_status("".into());
                self.action(ui, app, action);
            }
        }
        let now = Instant::now();
        let work = std::mem::replace(&mut self.work, Work::Idle);
        match work {
            Work::Idle => {
                // Keep the draft and its base revision stable. Network transfer
                // continues; pending map auto-import resumes after the editor closes.
                if self.editor.is_none() && self.geometry_editor.is_none() && ui.get_point_dialog() == 0 && !ui.get_upload_open() && let (Some(tracks), Some(kit), Some(relative)) =
                    (self.foxysync.take_import(), self.kit.as_ref(), self.session.kit.as_ref()) {
                    // Session.kit is relative to the private mobile-kits root,
                    // exactly as in the ordinary geodata import.
                    let path = self.root.join(relative);
                    let data = self.geodata.data().clone();
                    let grid = kit.source_grid().cloned();
                    let (tx, rx) = mpsc::channel();
                    match thread::Builder::new().name("foxy-sync-import".into()).spawn(move || {
                        let result = geodata::sync_import(&tracks, &path, data, grid.as_ref());
                        let _ = tx.send(result);
                    }) {
                        Ok(_) => {
                            ui.set_img_busy(true);
                            ui.set_operation_status("Импорт FoxySync…".into());
                            self.work = Work::SyncGeo { result: rx };
                        }
                        Err(e) => Self::show_error(ui, e.to_string()),
                    }
                }
            }
            Work::PropertyCommit { saved, result } => match result.try_recv() {
                Err(TryRecvError::Empty) => self.work=Work::PropertyCommit{saved,result},
                Err(TryRecvError::Disconnected) => {
                    ui.set_img_busy(false);ui.set_prop_notice("Применение свойств прервано".into());
                }
                Ok(Err(e)) => {
                    ui.set_img_busy(false);
                    ui.set_prop_notice(if saved {format!("Файл сохранён, но свойства не применены: {e}")} else {e}.into());
                }
                Ok(Ok(prepared)) => {
                    let label = if self.editor.as_ref().is_some_and(|e| e.is_new_point()) {
                        "создание точки"
                    } else { "свойства объекта" };
                    self.record_history(ui, &prepared.data, label);
                    self.geodata.replace(ui,prepared);
                    self.lists.update(ui, self.geodata.data(), self.geodata.display_colors());
                    self.session.geo_hidden=Some(self.geodata.data().hidden_ids());
                    ui.set_img_busy(false);
                    let created=self.editor.as_ref().is_some_and(|editor|editor.is_new_point());
                    self.close_properties(ui);
                    ui.set_operation_status(if created {"Точка создана"} else if saved {"Файл сохранён"} else {""}.into());
                    self.save(ui,app);
                }
            },
            Work::WptPick { next, stage, source, append, purpose } => {
                if now < next {
                    self.work = Work::WptPick { next, stage, source, append, purpose };
                } else {
                    match document::poll_wpt_choice(app) {
                        Ok(document::WptSelection::Pending) => {
                            self.work = Work::WptPick { next: now + Duration::from_millis(100), stage, source, append, purpose };
                        }
                        Ok(document::WptSelection::Destination(destination)) => {
                            self.wpt_pick_finished(ui, app, source, stage, append, purpose, destination);
                        }
                        Ok(document::WptSelection::Cancelled) => self.wpt_pick_failed(ui, &purpose, None),
                        Err(error) => self.wpt_pick_failed(ui, &purpose, Some(error)),
                    }
                }
            }
            Work::AppendExport { result } => match result.try_recv() {
                Err(TryRecvError::Empty) => self.work = Work::AppendExport { result },
                Err(TryRecvError::Disconnected) => self.export_message(ui, false, "Подготовка WPT прервана".into()),
                Ok(Err(e)) => self.export_message(ui, false, e),
                Ok(Ok(outcome)) => {
                    if let Some(path) = outcome.path {
                        match document::begin_export(app, &path, false, None) {
                            Ok(()) => self.work = Work::AppendShare { next: now, message: outcome.message },
                            Err(error) => self.export_message(ui, false, format!("{} · Не удалось поделиться: {error}", outcome.message)),
                        }
                    } else {
                        ui.set_img_busy(false);
                        ui.set_operation_status(outcome.message.into());
                    }
                }
            },
            Work::AppendShare { next, message } => {
                if now < next { self.work = Work::AppendShare { next, message }; }
                else {
                    match document::poll_export(app) {
                        Ok(status) if status == "pending" => {
                            self.work = Work::AppendShare { next: now + Duration::from_millis(100), message };
                        }
                        Ok(status) if status == "shared" || status == "cancelled" => {
                            ui.set_img_busy(false);
                            ui.set_operation_status(message.into());
                        }
                        result => {
                            let error = match result {
                                Ok(s) => s.strip_prefix("error:").unwrap_or(&s).to_owned(),
                                Err(e) => e,
                            };
                            self.export_message(ui, false, format!("{message} · Не удалось поделиться: {error}"));
                        }
                    }
                }
            }
            Work::UploadPrepare { result } => match result.try_recv() {
                Err(TryRecvError::Empty) => self.work = Work::UploadPrepare { result },
                outcome => {
                    ui.set_img_busy(false);
                    ui.set_upload_status("".into());
                    match outcome {
                        Ok(Ok(batch)) => {
                            ui.set_upload_summary(batch.details().into());
                            ui.set_upload_phase(2);
                            ui.set_upload_remaining(true);
                            self.upload_batch = Some(batch);
                            self.upload_draft = None;
                        }
                        failure => {
                            let error = match failure {
                                Ok(Err(e)) => e,
                                _ => "Подготовка FTP прервана".into(),
                            };
                            ui.set_upload_error(error.into());
                            ui.set_upload_phase(0);
                        }
                    }
                }
            },
            Work::UploadTransfer { job, next } => {
                if now < next {
                    self.work = Work::UploadTransfer { job, next };
                } else {
                    let report = job.take_report();
                    let snapshot = job.snapshot();
                    ui.set_upload_cancelling(snapshot.cancelled);
                    ui.set_upload_status(format!("Обработано: {}/{} · {} с",
                        snapshot.completed, snapshot.total, snapshot.elapsed.as_secs()).into());
                    ui.set_upload_percent(if snapshot.total == 0 { 0.0 } else {
                        (100.0 * snapshot.completed as f32 / snapshot.total as f32).min(100.0)
                    });
                    let log = snapshot.log.join("\n");
                    if ui.get_upload_log().as_str() != log.as_str() { ui.set_upload_log(log.into()); }
                    if let Some(report) = report {
                        if let Some(batch) = self.upload_batch.as_mut() {
                            ui.set_upload_status(batch.finish(&report, &snapshot).into());
                            ui.set_upload_remaining(batch.remaining() > 0);
                        } else {
                            ui.set_upload_status("Пакет отправки недоступен".into());
                            ui.set_upload_remaining(false);
                        }
                        ui.set_upload_phase(4);
                        ui.set_upload_cancelling(false);
                        ui.set_img_busy(false);
                    } else {
                        self.work = Work::UploadTransfer { job, next: now + Duration::from_millis(150) };
                    }
                }
            }
            Work::ExportEncoding { property, save, source, result } => match result.try_recv() {
                Err(TryRecvError::Empty) => self.work = Work::ExportEncoding { property, save, source, result },
                Err(TryRecvError::Disconnected) => self.export_message(ui,property,"Прервано формирование файла".into()),
                Ok(Err(e)) => self.export_message(ui,property,format!("Экспорт: {e}")),
                Ok(Ok(path)) => match document::begin_export(app, &path, save, source.as_ref()) {
                    Ok(()) => {
                        if property {ui.set_prop_notice("Выберите место сохранения…".into());}
                        else {ui.set_operation_status("".into());}
                        self.work = Work::ExportAndroid { next: now, property };
                    }
                    Err(e) => self.export_message(ui,property,format!("Экспорт: {e}")),
                }
            },
            Work::ExportAndroid { next, property } => {
                if now < next {
                    self.work = Work::ExportAndroid { next, property };
                } else {
                    match document::poll_export(app) {
                        Ok(status) if status == "pending" => {
                            self.work = Work::ExportAndroid { next: now + Duration::from_millis(100), property };
                        }
                        Ok(status) if property && status=="saved" => {
                            ui.set_img_busy(false);
                            self.commit_properties(ui,true);
                        }
                        result => {
                            let message = match result {
                                Ok(s) if s == "shared" || s == "cancelled" => String::new(),
                                Ok(s) if s == "saved" => "Файл сохранён".into(),
                                Ok(s) => s.strip_prefix("error:").unwrap_or(&s).to_owned(),
                                Err(e) => format!("Экспорт: {e}"),
                            };
                            self.export_message(ui,property,message);
                        }
                    }
                }
            }
            Work::Restore => {
                if let Some(path) = self.restore.as_ref().and_then(|s| s.kit.clone()) {
                    let source = self.restore.as_ref().and_then(|s| s.kit_source.clone());
                    self.start_kit(ui, app, path, false, source, None, None);
                } else {
                    self.restore_img(ui, app);
                }
            }
            Work::Pick { next, purpose } => {
                if now < next {
                    self.work = Work::Pick { next, purpose };
                } else {
                    match (document::picker(app, Request::Poll), purpose) {
                        (Selection::Pending(progress), purpose) => {
                            if !progress.is_empty() {
                                ui.set_operation_status(progress.into());
                            }
                            self.work = Work::Pick {
                                next: now + Duration::from_millis(100),
                                purpose,
                            };
                        }
                        (Selection::Cancelled, _) => {
                            if self.restore.is_some() {
                                self.finish_restore(ui, app);
                            } else {
                                ui.set_img_busy(false);
                                ui.set_operation_status("".into());
                            }
                        }
                        (Selection::Failed(e), PickPurpose::OpenNamedKit { name, session }) => {
                            eprintln!("[android-session] kit unavailable: {e}");
                            self.open_detached_named(ui, app, name, session);
                        }
                        (Selection::Failed(e), _) => self.fail(ui, app, e),
                        (
                            Selection::SessionSaved { name, warning },
                            PickPurpose::SaveNamed { .. },
                        ) => {
                            self.session.name = Some(name.clone());
                            ui.set_img_busy(false);
                            let mut message =
                                format!("Сессия сохранена: {}", session::display_name(&name));
                            if !warning.is_empty() {
                                message.push_str(" · ");
                                message.push_str(&warning);
                            }
                            ui.set_operation_status(message.into());
                            self.save(ui, app);
                        }
                        (Selection::FtpProfile(profile), PickPurpose::Default) => {
                            self.start_ftp_scan(ui, app, profile);
                        }
                        (Selection::FtpConfirmed(missing_only), PickPurpose::FtpOffer(offer, existing)) => {
                            self.start_ftp_fetch(ui, app, offer, existing, missing_only);
                        }
                        (Selection::FtpPublished(message), PickPurpose::FtpPublish { .. }) => {
                            self.ftp_done(ui, message);
                        }
                        (Selection::Geodata(path), PickPurpose::FtpPublish { source, .. }) => {
                            if self.current_ftp_source().as_ref() == Some(&source) {
                                self.start_geodata(ui, app, path);
                            } else {
                                // Drop the exact private import stage without reading it.
                                let _ = Stage::open(&self.geo_root, &path);
                                self.ftp_done(
                                    ui,
                                    "Файлы с FTP сохранены. Комплект изменился; импорт не запущен."
                                        .into(),
                                );
                            }
                        }
                        (Selection::WikimapiaSaved(message), PickPurpose::Default) => {
                            if ui.get_show_wikimapia() {
                                self.wikimapia.set_key(ui, document::wikimapia_key(app));
                            }
                            ui.set_img_busy(false);
                            ui.set_operation_status(message.into());
                        }
                        (Selection::FtpSaved(message), PickPurpose::Default) => {
                            ui.set_img_busy(false);
                            ui.set_operation_status(message.into());
                        }
                        (
                            Selection::Download {
                                input,
                                extended,
                                ftp,
                            },
                            PickPurpose::Default,
                        ) => {
                            self.start_download(ui, app, input, extended, ftp);
                        }
                        (Selection::ClearSession, PickPurpose::ClearSession) => {
                            self.clear_current(ui, app);
                        }
                        (Selection::DeleteObjects, PickPurpose::DeleteObjects(ids)) => {
                            self.remove_objects(ui, app, ids);
                        }
                        (Selection::File(file, doc), PickPurpose::LoadNamed) => {
                            self.read_named(ui, app, file, doc.name);
                        }
                        (
                            Selection::Kit { path, document },
                            purpose @ (PickPurpose::Default
                            | PickPurpose::OpenNamedKit { .. }
                            | PickPurpose::Downloaded { .. }),
                        ) => match session::relative_kit(&self.root, &path) {
                            Ok(rel) => {
                                let source = self.settings.root.as_ref().map(|r| KitSource {
                                    root: r.uri.clone(),
                                    document,
                                });
                                let (named, report) = match purpose {
                                    PickPurpose::OpenNamedKit { name, session } => (
                                        Some((
                                            NamedContext {
                                                name,
                                                view: session.view,
                                            },
                                            session.data,
                                        )),
                                        None,
                                    ),
                                    PickPurpose::Downloaded { report, .. } => (None, Some(report)),
                                    _ => (None, None),
                                };
                                self.start_kit(ui, app, rel, true, source, named, report);
                            }
                            Err(e) => self.fail(ui, app, e.to_string()),
                        },
                        (Selection::Geodata(path), PickPurpose::Default) => {
                            self.start_geodata(ui, app, path)
                        }
                        (Selection::Root(root), PickPurpose::Default) => {
                            self.set_root(ui, app, root)
                        }
                        (Selection::File(file, doc), PickPurpose::Default) => {
                            let keep_camera = self.kit.is_some()
                                || (self.restore.is_some() && self.resume_camera);
                            let target = keep_camera.then(|| self.camera.get());
                            ui.set_operation_status(format!("Открытие {}…", doc.name).into());
                            match self
                                .img
                                .open(file, doc.name.clone(), v, target, !keep_camera)
                            {
                                Ok(()) => self.work = Work::Img { doc },
                                Err(e) => self.fail(ui, app, e),
                            }
                        }
                        _ => self.fail(ui, app, "Неожиданный ответ Android".into()),
                    }
                }
            }
            Work::SaveNamed { suggested, result } => match result.try_recv() {
                Err(TryRecvError::Empty) => self.work = Work::SaveNamed { suggested, result },
                Err(TryRecvError::Disconnected) => {
                    self.fail(ui, app, "Поток сохранения остановлен".into())
                }
                Ok(Err(e)) => self.fail(ui, app, format!("Не удалось подготовить сессию: {e}")),
                Ok(Ok(file)) => {
                    if let Some(root) = self.settings.root.clone() {
                        let path = file.path().to_string_lossy().into_owned();
                        self.request_with(
                            ui,
                            app,
                            Request::SaveSession {
                                root: &root.uri,
                                path: &path,
                                suggested: &suggested,
                            },
                            "Введите имя сессии…",
                            PickPurpose::SaveNamed { _file: file },
                        );
                    } else {
                        self.fail(ui, app, "Рабочая папка не подключена".into());
                    }
                }
            },
            Work::ReadNamed { name, result } => match result.try_recv() {
                Err(TryRecvError::Empty) => self.work = Work::ReadNamed { name, result },
                Err(TryRecvError::Disconnected) => {
                    self.fail(ui, app, "Поток чтения остановлен".into())
                }
                Ok(Err(e)) => self.fail(ui, app, format!("Не удалось прочитать сессию: {e}")),
                Ok(Ok(named)) => self.load_named(ui, app, name, named),
            },
            Work::NamedData { context, result } => match result.try_recv() {
                Err(TryRecvError::Empty) => self.work = Work::NamedData { context, result },
                Err(TryRecvError::Disconnected) => {
                    self.fail(ui, app, "Поток восстановления остановлен".into())
                }
                Ok(Err(e)) => self.fail(ui, app, format!("Не удалось восстановить геоданные: {e}")),
                Ok(Ok(prepared)) => {
                    self.history.clear(ui);
                    self.geodata.replace_session(ui, prepared, context.view.display.track_display);
                    self.session.geo_hidden = Some(self.geodata.data().hidden_ids());
                    self.lists.reset(ui);
                    self.lists.update(ui, self.geodata.data(), self.geodata.display_colors());
                    let message = self.apply_named_view(ui, context);
                    ui.set_img_busy(false);
                    ui.set_operation_status(message.into());
                    self.save(ui, app);
                }
            },
            Work::Download { progress, result } => match result.try_recv() {
                Err(TryRecvError::Empty) => {
                    let p = progress.snapshot();
                    let phase = if p.cancelled {
                        "Отмена…"
                    } else {
                        match p.phase {
                            kit_download::ProgressPhase::Scanning => "Проверка каталога HTTPS",
                            kit_download::ProgressPhase::Downloading => "Скачивание",
                            kit_download::ProgressPhase::Extracting => "Распаковка ZIP",
                            kit_download::ProgressPhase::Publishing => "Подготовка файлов",
                            kit_download::ProgressPhase::CheckingFtp => "Проверка FTP",
                        }
                    };
                    ui.set_operation_status(
                        format!(
                            "{phase} · {}/{} · {} МиБ",
                            p.completed,
                            p.files,
                            p.bytes / (1024 * 1024)
                        )
                        .into(),
                    );
                    self.work = Work::Download { progress, result };
                }
                ready => {
                    ui.set_download_active(false);
                    match ready {
                        Ok(Ok((stage, path, report))) if !progress.snapshot().cancelled => {
                            if let Some(root) = self.settings.root.clone() {
                                self.request_with(
                                    ui,
                                    app,
                                    Request::PublishKit {
                                        root: &root.uri,
                                        path: &path.to_string_lossy(),
                                    },
                                    "Сохранение комплекта…",
                                    PickPurpose::Downloaded {
                                        _stage: stage,
                                        report,
                                    },
                                );
                            } else {
                                self.fail(ui, app, "Рабочая папка не подключена".into());
                            }
                        }
                        _ if progress.snapshot().cancelled => {
                            ui.set_img_busy(false);
                            ui.set_operation_status("Скачивание отменено".into());
                        }
                        Ok(Err(e)) => {
                            self.fail(ui, app, format!("Не удалось скачать комплект: {e}"))
                        }
                        Err(_) => self.fail(ui, app, "Поток скачивания остановлен".into()),
                        Ok(Ok(_)) => unreachable!(),
                    }
                }
            },
            Work::FtpScan {
                progress,
                source,
                profile,
                result,
            } => match result.try_recv() {
                Err(TryRecvError::Empty) => {
                    if progress.snapshot().cancelled {
                        ui.set_operation_status("Отмена проверки FTP…".into());
                    }
                    self.work = Work::FtpScan {
                        progress,
                        source,
                        profile,
                        result,
                    };
                }
                ready => {
                    ui.set_download_active(false);
                    if progress.snapshot().cancelled {
                        self.ftp_done(ui, "Проверка FTP отменена".into());
                    } else {
                        match ready {
                            Ok(Ok(Some(manifest))) => self.offer_ftp(
                                ui,
                                app,
                                FtpOffer {
                                    source,
                                    profile,
                                    manifest,
                                },
                            ),
                            Ok(Ok(None)) => {
                                self.ftp_notice(ui, app, "На FTP нет папки комплекта".into())
                            }
                            Ok(Err(e)) => {
                                self.ftp_notice(ui, app, format!("Ошибка проверки FTP: {e}"))
                            }
                            Err(_) => self.ftp_done(ui, "Поток проверки FTP остановлен".into()),
                        }
                    }
                }
            },
            Work::FtpCompare { offer, result } => match result.try_recv() {
                Err(TryRecvError::Empty) => self.work = Work::FtpCompare { offer, result },
                Ok(Ok(existing)) => self.offer_ftp_choice(ui, app, offer, existing),
                Ok(Err(e)) => self.ftp_notice(ui, app, e),
                Err(_) => self.ftp_notice(ui, app, "Сравнение имён файлов прервано".into()),
            },
            Work::FtpFetch {
                progress,
                job,
                source,
                missing_only,
                result,
            } => match result.try_recv() {
                Err(TryRecvError::Empty) => {
                    let p = job.snapshot();
                    let phase = if progress.snapshot().cancelled {
                        "Отмена FTP…"
                    } else {
                        "Скачивание геоданных с FTP"
                    };
                    ui.set_operation_status(
                        format!("{phase} · {}/{}", p.completed, p.total).into(),
                    );
                    self.work = Work::FtpFetch {
                        progress,
                        job,
                        source,
                        missing_only,
                        result,
                    };
                }
                ready => {
                    ui.set_download_active(false);
                    if progress.snapshot().cancelled || job.snapshot().cancelled {
                        self.ftp_done(ui, "Скачивание с FTP отменено".into());
                    } else {
                        match ready {
                            Ok(Ok(stage))
                                if self.current_ftp_source().as_ref() == Some(&source) =>
                            {
                                let path = stage.path().join("10-Tracks");
                                self.request_with(
                                    ui,
                                    app,
                                    Request::PublishFtp {
                                        root: &source.root,
                                        kit: &source.document.uri,
                                        name: &source.document.name,
                                        path: &path.to_string_lossy(),
                                        missing_only,
                                    },
                                    "Сохранение геоданных в 10-Tracks…",
                                    PickPurpose::FtpPublish {
                                        _stage: stage,
                                        source: source.clone(),
                                    },
                                );
                            }
                            Ok(Ok(_)) => self.ftp_done(
                                ui,
                                "Текущий комплект изменился. Файлы не сохранены.".into(),
                            ),
                            Ok(Err(e)) => {
                                self.ftp_done(ui, format!("Ошибка скачивания с FTP: {e}"))
                            }
                            Err(_) => self.ftp_done(ui, "Поток скачивания FTP остановлен".into()),
                        }
                    }
                }
            },
            Work::Kit {
                report,
                path,
                fresh,
                source,
                named,
                result,
            } => match result.try_recv() {
                Err(TryRecvError::Empty) => {
                    self.work = Work::Kit {
                        report,
                        path,
                        fresh,
                        source,
                        named,
                        result,
                    }
                }
                Err(TryRecvError::Disconnected) => {
                    self.kit_failed(ui, app, path, fresh, "Поток чтения остановлен".into())
                }
                Ok(candidate) => match candidate
                    .and_then(|(candidate, geodata)| Ok((candidate.install()?, geodata)))
                {
                    Err(e) => self.kit_failed(ui, app, path, fresh, e),
                    Ok((kit, prepared)) => {
                        let same = named.is_none()
                            && fresh
                            && self.kit.is_some()
                            && source.is_some()
                            && self.session.kit_source == source;
                        if !same {
                            self.search.reset_session(ui);
                            self.history.clear(ui);
                            self.lists.reset(ui);
                            if fresh {
                                self.session.name = None;
                            }
                        }
                        if let Some(old) = self.session.kit.replace(path.clone()) {
                            if old != path {
                                self.old_kits.push(old);
                            }
                        }
                        let mut warning = report
                            .as_ref()
                            .map(|r| r.message(kit.source_grid()))
                            .unwrap_or_default();
                        if !kit.warning.is_empty() {
                            if !warning.is_empty() {
                                warning.push_str(" · ");
                            }
                            warning.push_str(&kit.warning);
                        }
                        match prepared {
                            Ok(prepared) => {
                                if same {
                                    self.geodata.replace(ui, prepared);
                                } else {
                                    // Named/automatic restore owns its palette. A genuinely
                                    // new kit keeps the original reset-to-properties rule.
                                    let mode = named.as_ref().map(|context| context.view.display.track_display)
                                        .or_else(|| self.restore.as_ref().map(|saved| saved.display.track_display))
                                        .unwrap_or_default();
                                    self.geodata.replace_session(ui, prepared, mode);
                                }
                                self.session.geo_hidden = Some(self.geodata.data().hidden_ids());
                            }
                            Err(e) => {
                                self.history.clear(ui);
                                self.geodata.clear(ui);
                                if !warning.is_empty() {
                                    warning.push_str(" · ");
                                }
                                warning
                                    .push_str(&format!("Не удалось восстановить геоданные: {e}"));
                            }
                        }
                        if fresh {
                            self.session.kit_hint = named.as_ref().and_then(|c| c.view.kit.clone())
                                .or_else(|| source.as_ref().map(|s| s.document.name.clone()));
                        }
                        self.session.kit_source = source;
                        self.lists.update(ui, self.geodata.data(), self.geodata.display_colors());
                        ui.set_kit_available(true);
                        ui.set_grid_available(kit.has_grid());
                        ui.set_wiki_available(kit.has_wiki());
                        if fresh && named.is_none() {
                            if let Some(c) = kit.fit(v) {
                                self.camera.set(c);
                            }
                        }
                        self.kit = Some(kit);
                        self.drawing.cancel(ui);
                        // Even if both kits use slot zero, the old raster must disappear.
                        self.rows.set_vec(Vec::new());
                        self.xyz_view = None;
                        self.img.suspend();
                        self.update_choices(ui);
                        if let Some(context) = named {
                            let message = self.apply_named_view(ui, context);
                            if !warning.is_empty() {
                                warning = format!("{message} · {warning}");
                            } else {
                                warning = message;
                            }
                        } else {
                            self.select(ui, self.fallback());
                        }
                        if !warning.is_empty() {
                            self.message(ui, warning.clone());
                        }
                        if self.restore.is_some() {
                            self.restore_img(ui, app);
                        } else {
                            ui.set_img_busy(false);
                            ui.set_operation_status(warning.into());
                            self.save(ui, app);
                            // The download dialog explicitly requested the FTP
                            // check. Offer the exact checked manifest only once,
                            // after the new kit was successfully installed.
                            let notice =
                                report
                                    .as_ref()
                                    .and_then(|r| r.ftp.as_ref())
                                    .map(|(_, result)| {
                                        ftp_result_message(
                                            result,
                                            self.kit.as_ref().and_then(Kit::source_grid),
                                        )
                                    });
                            if let Some(offer) = report.and_then(|r| {
                                self.current_ftp_source()
                                    .and_then(|source| r.into_offer(source))
                            }) {
                                self.offer_ftp(ui, app, offer);
                            } else if let Some(message) = notice {
                                self.ftp_notice(ui, app, message);
                            }
                        }
                    }
                },
            },
            Work::SyncGeo { result } => match result.try_recv() {
                Err(TryRecvError::Empty) => self.work = Work::SyncGeo { result },
                Err(TryRecvError::Disconnected) => {
                    ui.set_img_busy(false);
                    ui.set_operation_status("".into());
                    Self::show_error(ui, "Импорт FoxySync прерван".into());
                }
                Ok(Err(e)) => {
                    ui.set_img_busy(false);
                    ui.set_operation_status("".into());
                    Self::show_error(ui, format!("FoxySync: импорт на карту: {e}"));
                }
                Ok(Ok(None)) => {
                    ui.set_img_busy(false);
                    ui.set_operation_status("".into());
                }
                Ok(Ok(Some((prepared, message)))) => {
                    self.geodata.replace(ui, prepared);
                    self.lists.update(ui, self.geodata.data(), self.geodata.display_colors());
                    self.session.geo_hidden = Some(self.geodata.data().hidden_ids());
                    ui.set_img_busy(false);
                    ui.set_operation_status(message.into());
                    self.save(ui, app);
                }
            },
            Work::Cleanup { result } => match result.try_recv() {
                Err(TryRecvError::Empty) => self.work = Work::Cleanup { result },
                Err(TryRecvError::Disconnected) => {
                    ui.set_img_busy(false);
                    if self.review.is_some() { ui.set_review_notice("Обработка трека прервана".into()); }
                    else { Self::show_error(ui, "Обработка трека прервана".into()); }
                }
                Ok(Err(e)) => {
                    ui.set_img_busy(false);
                    if self.review.is_some() { ui.set_review_notice(e.into()); }
                    else { Self::show_error(ui, e); }
                }
                Ok(Ok(result)) => {
                    if let Some(prepared) = result.prepared {
                        self.record_history(ui, &prepared.data, &result.status);
                        self.geodata.replace(ui, prepared);
                        self.lists.update(ui, self.geodata.data(), self.geodata.display_colors());
                        self.session.geo_hidden = Some(self.geodata.data().hidden_ids());
                        self.save(ui, app);
                    }
                    ui.set_img_busy(false);
                    ui.set_operation_status(result.status.into());
                    self.review_located = None;
                    if let Some(seed) = result.review {
                        let review = Review::new(seed);
                        review.publish(ui);
                        self.review = Some(review);
                        ui.set_review_map_only(false);
                        ui.set_point_dialog(3);
                    } else { self.close_review(ui); }
                }
            },
            Work::Geodata { result, commit } => match result.try_recv() {
                Err(TryRecvError::Empty) => self.work = Work::Geodata { result, commit },
                Err(TryRecvError::Disconnected) => {
                    self.fail(ui, app, "Обработка геоданных прервана".into())
                }
                Ok(Err(e)) => self.fail(ui, app, e),
                Ok(Ok((prepared, message))) => {
                    self.record_history(ui, &prepared.data, &message);
                    if commit == GeoCommit::Drawing { self.drawing.committed(ui); }
                    if commit == GeoCommit::GeometryEdit {
                        self.geometry_editor = None;
                        GeometryEditor::clear_ui(ui);
                    }
                    self.geodata.replace(ui, prepared);
                    self.lists.update(ui, self.geodata.data(), self.geodata.display_colors());
                    self.session.geo_hidden = Some(self.geodata.data().hidden_ids());
                    ui.set_img_busy(false);
                    ui.set_operation_status(message.into());
                    self.save(ui, app);
                }
            },
            Work::History { redo, label, result } => match result.try_recv() {
                Err(TryRecvError::Empty) => self.work = Work::History { redo, label, result },
                Err(TryRecvError::Disconnected) => self.fail(ui, app, "Восстановление истории прервано".into()),
                Ok(Err(e)) => self.fail(ui, app, format!("Не удалось восстановить историю: {e}")),
                Ok(Ok(prepared)) => {
                    self.history.complete(redo, self.geodata.data(), &prepared.data);
                    self.history.publish(ui);
                    self.geodata.replace(ui, prepared);
                    self.lists.update(ui, self.geodata.data(), self.geodata.display_colors());
                    self.session.geo_hidden = Some(self.geodata.data().hidden_ids());
                    ui.set_img_busy(false);
                    ui.set_operation_status(format!("{}: {label}", if redo {"Повтор"} else {"Отмена"}).into());
                    self.save(ui, app);
                }
            },
            Work::Img { doc } => self.work = Work::Img { doc },
        }

        if let Some(result) = self
            .img
            .tick(ui, v, &self.camera, self.active == Layer::Img)
        {
            if let Work::Img { doc } = std::mem::replace(&mut self.work, Work::Idle) {
                match result {
                    Ok(()) => {
                        self.search.set_img(ui, self.img.index_source(), true);
                        let mut warning = String::new();
                        if self.restore.is_none() || self.settings.img.as_ref() != Some(&doc) {
                            self.settings.img = Some(doc);
                            if let Err(e) = self.settings.save(&self.settings_path) {
                                warning = format!("IMG открыт, но настройки не сохранены: {e}");
                            }
                        }
                        self.update_settings(ui);
                        if !matches!(self.active, Layer::Kit(_)) {
                            self.select(ui, Layer::Img);
                        } else {
                            self.update_choices(ui);
                        }
                        if self.restore.is_some() {
                            if !warning.is_empty() {
                                self.message(ui, warning);
                            }
                            self.finish_restore(ui, app);
                        } else {
                            ui.set_img_busy(false);
                            ui.set_operation_status(warning.into());
                            self.save(ui, app);
                        }
                    }
                    Err(e) => self.fail(ui, app, format!("Ошибка IMG: {e}")),
                }
            }
        }

        if std::mem::take(&mut self.fit_requested) {
            let fit = match self.active {
                Layer::Img => self.img.fit(v),
                Layer::Kit(i) => self
                    .kit
                    .as_ref()
                    .and_then(|k| k.cache.as_ref()?.fit_camera(i, v)),
                Layer::Xyz | Layer::Osm | Layer::OpenTopoMap | Layer::Sentinel2 =>
                    self.kit.as_ref().and_then(|k| k.fit(v)),
            };
            if let Some(c) = fit {
                self.camera.set(c);
                self.save(ui, app);
            }
        }
        let c = self.camera.get();
        match self.active {
            Layer::Kit(i) => {
                if let Some(cache) = self.kit.as_mut().and_then(|k| k.cache.as_mut()) {
                    cache.update(ui, &self.rows, i, v, c, false);
                }
            }
            Layer::Img => {}
            layer @ (Layer::Xyz | Layer::Osm | Layer::OpenTopoMap | Layer::Sentinel2)
                if self.restore.is_none() => {
                let source = layer.basemap_source().expect("online layer");
                let (min_z, max_z) = source.zoom_bounds();
                let (_, placements) = map::visible(c, v, min_z, max_z);
                // Same priority as desktop: center of the current view first,
                // no neighboring-area or higher-zoom prefetch.
                let mut prioritized: Vec<_> = placements.iter().collect();
                prioritized.sort_by(|a,b| {
                    let distance = |p: &foxy_core::map::xyz::Placement| {
                        (f64::from(p.x + p.w / 2.0) - v.w / 2.0).powi(2)
                            + (f64::from(p.y + p.h / 2.0) - v.h / 2.0).powi(2)
                    };
                    distance(a).total_cmp(&distance(b))
                });
                let ids: Vec<_> = prioritized.iter().map(|p| p.id).collect();
                // The shared production worker applies each source's pacing,
                // freshness, retry delays, and OpenTopoMap provider cooldown.
                let changed = self.xyz.update_basemap(source, &ids);
                ui.set_tile_total(placements.len() as i32);
                ui.set_tile_pending(self.xyz.pending() as i32);
                ui.set_tile_failed(self.xyz.failed() as i32);
                ui.set_online_paused(self.xyz.cooling_down());
                if self.xyz_view != Some((source, c, v)) || changed {
                    self.xyz_view = Some((source, c, v));
                    // The shared placement snaps adjoining edges in physical
                    // pixels relative to the viewport. A fractional absolute
                    // viewport origin or renderer edge antialiasing can still
                    // expose the background between independent images.
                    // Overlap opaque XYZ images by one physical pixel on the
                    // right and bottom; keep the camera/overlay projection
                    // and the IMG/OZF2 raster paths unchanged.
                    let overlap = (1.0 / v.dpi) as f32;
                    let rows = placements.into_iter().filter_map(|p| {
                        self.xyz.image(p.id).map(|picture| TileView {
                            left: p.x,
                            top: p.y,
                            tile_width: p.w + overlap,
                            tile_height: p.h + overlap,
                            picture,
                        })
                    }).collect::<Vec<TileView>>();
                    ui.set_tile_ready(rows.len() as i32);
                    self.rows.set_vec(rows);
                }
            }
            Layer::Xyz | Layer::Osm | Layer::OpenTopoMap | Layer::Sentinel2 => {}
        }
        if let Some(kit) = self.kit.as_mut() {
            let local = match self.active {
                Layer::Kit(i) => Some(i),
                _ => None,
            };
            kit.update_overlays(ui, v, c, local);
        }
        // UTM is independent of the kit and the reference grid. Apply the
        // desktop automatic color policy to every active basemap.
        let local_name = match self.active {
            Layer::Kit(i) => self.kit.as_ref()
                .and_then(|kit| kit.cache.as_ref()?.grid_name(i as i32)),
            _ => None,
        };
        let utm_color = foxy_services::grid_style::effective_grid_color(
            false, [255, 0, 0], self.active.basemap_source(), local_name,
        );
        self.utm.update(ui, v, c, false, utm_color, Some((176.0, 82.0)));
        let satellite = foxy_services::grid_style::is_satellite_basemap(self.active.basemap_source(), local_name);
        // Changing to a drawing/editing tool or a dialog must not leave the
        // details scheduler parked on an invisible selected place.
        if ui.get_wm_selected() && (ui.get_search_open() || ui.get_img_busy() || ui.get_active_tool() != 0 || ui.get_settings_open()
            || ui.get_drop_open() || ui.get_sync_open() || ui.get_prop_open()
            || ui.get_point_dialog() != 0 || ui.get_upload_open()) {
            self.wikimapia.close(ui);
        }
        self.wikimapia.update_for(ui, v, c, false, None, ui.get_wm_map_moving(),
            satellite, || document::wikimapia_key(app));
        self.search.tick(ui, &self.geodata, self.kit.as_ref().and_then(Kit::source_grid), c, v);
        self.dem.update(ui, v, c, false);
        self.geodata.update(ui, v, c, self.lists.selected());
        self.drawing.update(ui, v, c);
        if let Some(editor)=self.geometry_editor.as_mut(){editor.update(ui,v,c);}
        if let Some(editor)=self.editor.as_mut(){editor.update_preview(ui,v,c);}
        if ui.get_point_dialog() == 3 && ui.get_review_map_only() {
            let mark = self.review_located.and_then(|(lat, lon)| foxy_core::map::xyz::project_world(lat, lon))
                .map(|world| c.projection(v).world_to_screen(world));
            if let Some((x,y)) = mark {
                ui.set_review_marker_x(x as f32);
                ui.set_review_marker_y(y as f32);
                ui.set_review_marker_visible(x >= 0.0 && x <= v.w && y >= 0.0 && y <= v.h);
            } else { ui.set_review_marker_visible(false); }
        } else { ui.set_review_marker_visible(false); }
        // Visibility buttons need not move the camera or edit geodata.
        // Save changed display preferences on the next idle tick, while
        // ordinary camera-only autosave retains its existing throttle.
        if self.restore.is_none()
            && !ui.get_img_busy()
            && (self.session.display != self.display_state(ui)
                || (self.last_save.elapsed() >= Duration::from_millis(750)
                    && (self.dirty || self.last_saved != Some(c))))
        {
            self.save(ui, app);
        }
    }

    pub fn shutdown(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp) {
        self.foxysync.shutdown();
        self.foxydrop.shutdown();
        if self.restore.is_none() && (self.dirty || self.last_saved != Some(self.camera.get())
            || self.session.display != self.display_state(ui)) {
            self.save(ui, app);
        }
    }
}

// The shared FTP transport still uses legacy keys. The desktop adapter
// holds the same vocabulary; translation.json no longer has these entries.
fn ftp_translation(key: &'static str) -> &'static str {
    match key {
        "ftp_attempt" => "{file}: попытка {attempt}/{total}",
        "ftp_cancel_requested" => "Запрошена отмена; закрытие сетевых соединений",
        "ftp_cancelled" => "Загрузка отменена",
        "ftp_cancelled_status" => "Загрузка отменена; подтверждено файлов: {uploaded}",
        "ftp_error" => "Ошибка",
        "ftp_file_confirmed" => "Передача файла подтверждена",
        "ftp_job_started" => "Начало FTP-загрузки",
        "ftp_retry_wait" => "Повтор через {seconds} с",
        "ftp_wait_greeting" => "Ожидание приветствия сервера (220)",
        "ftp_wait_transfer_reply" => "Ожидание подтверждения передачи (226/250)",
        "kit_ftp_changed" => "Содержимое FTP-папки или сетка изменились после проверки. Автоматическая загрузка отменена.",
        "kit_ftp_fetching" => "Скачивание треков и точек с FTP-сервера…",
        "kit_ftp_limit" => "Превышено ограничение объёма данных FTP.",
        "kit_ftp_names" => "Недопустимое имя файла или каталога FTP.",
        "kit_ftp_saved" => "Скачивание с FTP завершено. Сохранено файлов: {count}.",
        "msg_0263" => "Заполните FTP-сервер, порт, логин и пароль",
        "msg_0264" => "Недопустимый символ в параметрах FTP",
        "msg_0265" => "Укажите имя FTP-сервера без ftp:// и без порта (порт — отдельно)",
        "msg_0270" => "Укажите простое имя папки FTP (без /, \\ и управляющих символов)",
        "msg_0271" => "Нет доступных адресов FTP",
        "msg_0272" => "Подключение",
        "msg_0273" => "Приветствие FTP",
        "msg_0274" => "Авторизация",
        "msg_0275" => "Неверный логин или пароль FTP",
        "msg_0276" => "Бинарный режим",
        "msg_0277" => "Папка FTP",
        "msg_0278" => "Ответ FTP",
        "msg_0279" => "FTP закрыл соединение",
        "msg_0280" => "Слишком длинный ответ FTP",
        "msg_0281" => "ответ FTP",
        "msg_0282" => "Команда FTP",
        "msg_0283" => "FTP-сервер не поддерживает SIZE; существующую сетку нельзя безопасно проверить",
        "msg_0284" => "Проверка сетки",
        "msg_0285" => "Некорректный EPSV",
        "msg_0286" => "Некорректный порт EPSV",
        "msg_0287" => "Некорректный PASV",
        "msg_0288" => "Некорректный адрес PASV",
        "msg_0289" => "Недопустимое имя файла",
        "msg_0290" => "Недопустимое имя FTP-файла",
        "msg_0291" => "Передача",
        "msg_0292" => "Завершение передачи",
        "msg_0293" => "Завершение",
        "msg_0294" => "размер",
        "msg_0295" => "вместо",
        "msg_0296" => "Имя сетки не UTF-8",
        "msg_0307" => "Существующая сетка на сервере не изменена.",
        "msg_0336" => "Ошибка сетевой задачи",
        "msg_0372" => "FTP: передано {uploaded} файлов",
        "msg_0373" => "FTP: передано {uploaded}, ошибок {errors} — требуется вмешательство",
        "msg_0401" => "{error} (не удалось за {attempts} попыток или ошибка постоянная)",
        _ => key,
    }
}

impl Drop for Mobile {
    fn drop(&mut self) {
        match &self.work {
            Work::Download { progress, .. } | Work::FtpScan { progress, .. } => progress.cancel(),
            Work::FtpFetch { progress, job, .. } => {
                progress.cancel();
                job.cancel();
            }
            Work::UploadTransfer { job, .. } => job.cancel(),
            _ => {}
        }
    }
}
