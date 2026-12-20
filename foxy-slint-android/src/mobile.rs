//! Own the selected basemap, local kit overlays, asynchronous document requests
//! and private autosave. Platform access remains in document.rs.
use crate::{
    AndroidWindow, MapChoice, TileView,
    desktop_tiles::DesktopCache,
    document::{self, Request, Selection},
    geo_layer::GeoLayer,
    geodata::{self, Dataset, Prepared, Stage},
    img_view::Viewer,
    kit::{Candidate, Kit},
    map::{self, Camera, Viewport},
    mobile_lists::{Change, ListAction, Lists},
    session::{self, KitSource, Layer, NamedSession, NamedView, Session},
    settings::{DocumentRef, Settings},
};
use foxy_services::online_tiles::BasemapSource;
use slint::VecModel;
use std::{
    cell::Cell,
    path::PathBuf,
    rc::Rc,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

pub enum Action {
    ChooseRoot,
    ChooseImg,
    ClearImg,
    ChooseKit,
    ChooseGeodata,
    OpenSession,
    SaveSession,
    ClearSession,
    SelectMap(i32),
    Fit,
    Dismiss,
    List(ListAction),
}

enum PickPurpose {
    Default,
    LoadNamed,
    SaveNamed { _file: tempfile::NamedTempFile },
    OpenNamedKit { name: String, session: NamedSession },
    ClearSession,
}

struct NamedContext {
    name: String,
    view: NamedView,
}

enum Work {
    Idle,
    Restore,
    Pick {
        next: Instant,
        purpose: PickPurpose,
    },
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
    Kit {
        path: PathBuf,
        fresh: bool,
        source: Option<KitSource>,
        named: Option<NamedContext>,
        result: Receiver<Result<(Candidate, Result<Prepared, String>), String>>,
    },
    Geodata {
        result: Receiver<Result<(Prepared, String), String>>,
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
    restore: Option<Session>,
    resume_camera: bool,
    work: Work,
    kit: Option<Kit>,
    geo_root: PathBuf,
    named_root: PathBuf,
    geodata: GeoLayer,
    lists: Lists,
    img: Viewer,
    active: Layer,
    choices: Vec<Layer>,
    camera: Rc<Cell<Camera>>,
    last_saved: Option<Camera>,
    last_save: Instant,
    dirty: bool,
    warning: String,
    fit_requested: bool,
    old_kits: Vec<PathBuf>,
    rows: Rc<VecModel<TileView>>,
    xyz: DesktopCache,
    xyz_view: Option<(Camera, Viewport)>,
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
        let rows = Rc::new(VecModel::default());
        ui.set_tiles(rows.clone().into());
        ui.set_operation_status(warning.clone().into());
        ui.set_img_busy(true);
        ui.set_settings_open(settings.root.is_none());
        ui.set_online_credit(crate::desktop_tiles::attribution(BasemapSource::Esri).into());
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
            resume_camera,
            work: Work::Restore,
            kit: None,
            geo_root,
            named_root,
            geodata,
            lists,
            img: Viewer::default(),
            active: Layer::Xyz,
            choices: Vec::new(),
            last_saved: Some(camera.get()),
            camera,
            last_save: Instant::now(),
            dirty: false,
            warning,
            fit_requested: false,
            old_kits: Vec::new(),
            rows,
            xyz,
            xyz_view: None,
        };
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
        choices.push(Layer::Xyz);
        maps.push(MapChoice {
            name: BasemapSource::Esri.menu_name().into(),
            kind: 2,
        });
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
        if self.active != layer {
            self.xyz.suspend(BasemapSource::Esri);
            self.xyz_view = None;
            self.rows.set_vec(Vec::new());
            if let Some(cache) = self.kit.as_mut().and_then(|k| k.cache.as_mut()) {
                cache.suspend();
            }
            self.img.suspend();
            self.active = layer;
            ui.set_img_active(layer == Layer::Img);
            ui.set_xyz_active(layer == Layer::Xyz);
            ui.set_local_active(matches!(layer, Layer::Kit(_)));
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

    fn message(&mut self, ui: &AndroidWindow, message: String) {
        if self.restore.is_some() {
            if !self.warning.is_empty() {
                self.warning.push_str(" · ");
            }
            self.warning.push_str(&message);
        }
        ui.set_operation_status(message.into());
    }

    fn save(&mut self, ui: &AndroidWindow, _app: &slint::android::AndroidApp) {
        self.session.layer = self.active;
        self.session.set_camera(self.camera.get());
        self.last_save = Instant::now();
        match self.session.save(&self.path) {
            Ok(()) => {
                self.last_saved = Some(self.camera.get());
                self.dirty = false;
                for old in self.old_kits.drain(..) {
                    if self.session.kit.as_ref() != Some(&old) {
                        session::remove_kit(&self.root, &old);
                    }
                }
            }
            Err(e) => {
                self.dirty = true;
                ui.set_operation_status(format!("Не удалось сохранить сессию: {e}").into());
            }
        }
    }

    fn finish_restore(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp) {
        if let Some(saved) = self.restore.take() {
            let desired = if self.kit.is_none() && saved.name.is_none() {
                // In the absence of a restored kit the configured IMG is
                // always the default, with the online layer as fallback.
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
        }
        ui.set_img_busy(false);
        ui.set_operation_status(self.warning.clone().into());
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
            Selection::Failed(e) => self.fail(ui, app, e),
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

    fn update_settings(&self, ui: &AndroidWindow) {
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
        self.message(ui, error);
        if self.restore.is_some() {
            self.finish_restore(ui, app);
        } else {
            ui.set_img_busy(false);
            self.work = Work::Idle;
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
    ) {
        ui.set_operation_status("Чтение карт, сетки и Wiki…".into());
        let root = self.root.join(&path);
        // Reselecting the same granted directory refreshes the map copy,
        // not the manually imported data. Never carry data to another kit.
        let (named, named_data) = match named {
            Some((context, data)) => (Some(context), Some(data)),
            None => (None, None),
        };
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
                let result = Candidate::read(&root).and_then(|candidate| {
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
                excluded: &excluded,
            },
            "Выберите файлы из 10-Tracks…",
        );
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
            Ok(_) => self.work = Work::Geodata { result: rx },
            Err(e) => self.fail(ui, app, e.to_string()),
        }
    }

    fn save_named(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp) {
        let Some(root) = self.settings.root.as_ref() else {
            ui.set_settings_open(true);
            ui.set_operation_status("Сначала укажите рабочую папку".into());
            return;
        };
        let kit_name = if self.kit.is_some() {
            let Some(source) = self
                .session
                .kit_source
                .as_ref()
                .filter(|s| s.root == root.uri)
            else {
                self.fail(
                    ui,
                    app,
                    "Повторно выберите текущий комплект в рабочей папке".into(),
                );
                return;
            };
            Some(source.document.name.clone())
        } else {
            None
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
        let view = NamedView {
            kit: kit_name,
            layer: self.active,
            map_name,
            position: [lat, lon, camera.zoom],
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
            let context = NamedContext {
                name,
                view: named.view,
            };
            self.clear_current(ui, app, Some(context));
            return;
        };
        let Some(root) = self.settings.root.clone() else {
            self.fail(ui, app, "Рабочая папка не подключена".into());
            return;
        };
        // Reuse the already imported map copy of the exact current kit.
        // Named data replaces, rather than merges with, the live dataset.
        let same = self.kit.is_some()
            && self
                .session
                .kit_source
                .as_ref()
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

    fn apply_named_view(&mut self, ui: &AndroidWindow, context: NamedContext) -> String {
        let NamedContext { name, view } = context;
        self.session.name = Some(name.clone());
        let desired = match view.layer {
            Layer::Kit(index) => view.map_name.as_ref().and_then(|name| {
                let names = &self.kit.as_ref()?.names;
                if names.get(index) == Some(name) {
                    Some(Layer::Kit(index))
                } else {
                    names.iter().position(|n| n == name).map(Layer::Kit)
                }
            }),
            layer => Some(layer).filter(|l| self.choices.contains(l)),
        };
        let fallback = desired.is_none();
        self.select(ui, desired.unwrap_or_else(|| self.fallback()));
        if let Some(camera) = view.camera() {
            self.camera.set(camera);
        }
        let title = session::display_name(&name);
        if fallback {
            format!("Сессия открыта: {title} · Сохранённая подложка недоступна")
        } else {
            format!("Сессия открыта: {title}")
        }
    }

    fn clear_current(
        &mut self,
        ui: &AndroidWindow,
        app: &slint::android::AndroidApp,
        named: Option<NamedContext>,
    ) {
        if let Some(old) = self.session.kit.take() {
            self.old_kits.push(old);
        }
        self.kit = None;
        self.geodata.clear(ui);
        self.lists.reset(ui);
        self.lists.update(ui, self.geodata.data());
        ui.set_kit_available(false);
        ui.set_grid_lines("".into());
        ui.set_grid_nodes("".into());
        ui.set_grid_labels(Default::default());
        ui.set_wiki_labels(Default::default());
        self.rows.set_vec(Vec::new());
        self.xyz_view = None;
        self.xyz.suspend(BasemapSource::Esri);
        self.img.suspend();
        self.fit_requested = false;
        let camera = Camera::from_lat_lon(crate::START_LAT, crate::START_LON, crate::START_ZOOM)
            .expect("valid default camera");
        self.camera.set(camera);
        self.session = Session::new(camera);
        self.update_choices(ui);
        let message = if let Some(context) = named {
            self.apply_named_view(ui, context)
        } else {
            self.select(ui, self.fallback());
            "Сессия очищена".into()
        };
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
        self.message(ui, format!("Ошибка комплекта: {e}"));
        if self.restore.is_some() {
            self.restore_img(ui, app);
        } else {
            ui.set_img_busy(false);
            self.work = Work::Idle;
        }
    }

    pub fn action(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp, action: Action) {
        if ui.get_img_busy() {
            return;
        }
        match action {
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
            Action::Fit => {
                // Fitting is performed on the next valid viewport.
                self.fit_requested = true;
            }
            Action::Dismiss => ui.set_operation_status("".into()),
            Action::List(action) => {
                if self.kit.is_none() || ui.get_settings_open() {
                    return;
                }
                let changed = self.lists.action(ui, self.geodata.data_mut(), action);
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

    pub fn tick(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp, v: Viewport) {
        let now = Instant::now();
        let work = std::mem::replace(&mut self.work, Work::Idle);
        match work {
            Work::Idle => {}
            Work::Restore => {
                if let Some(path) = self.restore.as_ref().and_then(|s| s.kit.clone()) {
                    let source = self.restore.as_ref().and_then(|s| s.kit_source.clone());
                    self.start_kit(ui, app, path, false, source, None);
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
                        (Selection::ClearSession, PickPurpose::ClearSession) => {
                            self.clear_current(ui, app, None);
                        }
                        (Selection::File(file, doc), PickPurpose::LoadNamed) => {
                            self.read_named(ui, app, file, doc.name);
                        }
                        (
                            Selection::Kit { path, document },
                            purpose @ (PickPurpose::Default | PickPurpose::OpenNamedKit { .. }),
                        ) => match session::relative_kit(&self.root, &path) {
                            Ok(rel) => {
                                let source = self.settings.root.as_ref().map(|r| KitSource {
                                    root: r.uri.clone(),
                                    document,
                                });
                                let named = match purpose {
                                    PickPurpose::OpenNamedKit { name, session } => Some((
                                        NamedContext {
                                            name,
                                            view: session.view,
                                        },
                                        session.data,
                                    )),
                                    _ => None,
                                };
                                self.start_kit(ui, app, rel, true, source, named);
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
                    self.geodata.replace(ui, prepared);
                    self.session.geo_hidden = Some(self.geodata.data().hidden_ids());
                    self.lists.reset(ui);
                    self.lists.update(ui, self.geodata.data());
                    let message = self.apply_named_view(ui, context);
                    ui.set_img_busy(false);
                    ui.set_operation_status(message.into());
                    self.save(ui, app);
                }
            },
            Work::Kit {
                path,
                fresh,
                source,
                named,
                result,
            } => match result.try_recv() {
                Err(TryRecvError::Empty) => {
                    self.work = Work::Kit {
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
                        let mut warning = kit.warning.clone();
                        match prepared {
                            Ok(prepared) => {
                                self.geodata.replace(ui, prepared);
                                self.session.geo_hidden = Some(self.geodata.data().hidden_ids());
                            }
                            Err(e) => {
                                self.geodata.clear(ui);
                                if !warning.is_empty() {
                                    warning.push_str(" · ");
                                }
                                warning
                                    .push_str(&format!("Не удалось восстановить геоданные: {e}"));
                            }
                        }
                        self.session.kit_source = source;
                        self.lists.update(ui, self.geodata.data());
                        ui.set_kit_available(true);
                        if fresh && named.is_none() {
                            if let Some(c) = kit.fit(v) {
                                self.camera.set(c);
                            }
                        }
                        self.kit = Some(kit);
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
                        }
                    }
                },
            },
            Work::Geodata { result } => match result.try_recv() {
                Err(TryRecvError::Empty) => self.work = Work::Geodata { result },
                Err(TryRecvError::Disconnected) => {
                    self.fail(ui, app, "Поток импорта остановлен".into())
                }
                Ok(Err(e)) => self.fail(ui, app, e),
                Ok(Ok((prepared, message))) => {
                    self.geodata.replace(ui, prepared);
                    self.lists.update(ui, self.geodata.data());
                    self.session.geo_hidden = Some(self.geodata.data().hidden_ids());
                    ui.set_img_busy(false);
                    ui.set_operation_status(message.into());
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
                Layer::Xyz => self.kit.as_ref().and_then(|k| k.fit(v)),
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
            Layer::Xyz if self.restore.is_none() => {
                let (_, placements) = map::visible(c, v, 0, 19);
                let ids: Vec<_> = placements.iter().map(|p| p.id).collect();
                // Production worker releases slots and retries transient
                // network errors even while the viewport is stationary.
                let changed = self.xyz.update_basemap(BasemapSource::Esri, &ids);
                if self.xyz_view != Some((c, v)) || changed {
                    self.xyz_view = Some((c, v));
                    // The shared placement snaps adjoining edges in physical
                    // pixels relative to the viewport. A fractional absolute
                    // viewport origin or renderer edge antialiasing can still
                    // expose the background between independent images.
                    // Overlap opaque XYZ images by one physical pixel on the
                    // right and bottom; keep the camera/overlay projection
                    // and the IMG/OZF2 raster paths unchanged.
                    let overlap = (1.0 / v.dpi) as f32;
                    self.rows.set_vec(
                        placements
                            .into_iter()
                            .filter_map(|p| {
                                self.xyz.image(p.id).map(|picture| TileView {
                                    left: p.x,
                                    top: p.y,
                                    tile_width: p.w + overlap,
                                    tile_height: p.h + overlap,
                                    picture,
                                })
                            })
                            .collect::<Vec<TileView>>(),
                    );
                }
            }
            Layer::Xyz => {}
        }
        if let Some(kit) = self.kit.as_mut() {
            let local = match self.active {
                Layer::Kit(i) => Some(i),
                _ => None,
            };
            kit.update_overlays(ui, v, c, local);
        }
        self.geodata.update(ui, v, c);
        if self.restore.is_none()
            && !ui.get_img_busy()
            && self.last_save.elapsed() >= Duration::from_millis(750)
            && (self.dirty || self.last_saved != Some(c))
        {
            self.save(ui, app);
        }
    }

    pub fn shutdown(&mut self, ui: &AndroidWindow, app: &slint::android::AndroidApp) {
        if self.restore.is_none() && (self.dirty || self.last_saved != Some(self.camera.get())) {
            self.save(ui, app);
        }
    }
}
