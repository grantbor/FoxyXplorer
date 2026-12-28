//! Native Settings window. Only confirmed edits cross from the form into
//! the existing desktop controllers. No credential fields enter Preferences.
use crate::{
    Camera, DesktopWindow, GarminCache, NativeDialogGuard, SettingsWindow, WikimapiaDisplay,
    desktop_autosave::DesktopAutosave, desktop_foxydrop::DropDisplay,
    desktop_ftp::{self, CredentialTask, StoreError}, desktop_grid,
    desktop_properties::{parse_rgb, property_swatches, track_colors},
    desktop_search::SearchDisplay, desktop_wiki, sidebar_color,
};
use foxy_services::ftp::Profile;
use slint::{CloseRequestResponse, ComponentHandle, PlatformError, VecModel};
use std::{cell::{Cell, RefCell}, path::{Path, PathBuf}, rc::Rc};

type Shared<T> = Rc<RefCell<T>>;

pub(crate) fn location(text: &str) -> Option<(f64, f64)> {
    let (lat, lon) = foxy_core::coordinates::parse_search_coords(text, None, 0.0)?;
    Camera::from_lat_lon(lat, lon, 13.0)?;
    Some((lat, lon))
}

pub(crate) fn pack([r, g, b]: [u8; 3]) -> i32 { i32::from_be_bytes([0, r, g, b]) }
pub(crate) fn unpack(value: i32) -> [u8; 3] {
    let [_, r, g, b] = value.to_be_bytes();
    [r, g, b]
}

fn img_edit(text: &str, old: &str) -> Result<Option<Option<PathBuf>>, ()> {
    if text == old { return Ok(None); }
    let text = text.trim();
    if text.is_empty() { return Ok(Some(None)); }
    let path = PathBuf::from(text);
    if !path.is_file() || !path.extension().and_then(|e| e.to_str()).is_some_and(|s| s.eq_ignore_ascii_case("img")) {
        return Err(());
    }
    Ok(Some(Some(path)))
}

fn profile_edit(old: Option<&Profile>, host: &str, port: &str, login: &str, password: String,
    english: bool) -> Result<Option<Profile>, String> {
    let unchanged = match old {
        Some(p) => p.host == host.trim() && p.port.to_string() == port.trim() && p.username == login,
        None => host.trim().is_empty() && login.is_empty() && port.trim() == "21",
    };
    if unchanged && password.is_empty() { return Ok(None); }
    desktop_ftp::edited_profile(host, port, login, password, old, english).map(Some)
}

struct Changes {
    start: (f64, f64),
    grid: [u8; 3],
    img: Option<Option<PathBuf>>,
    key_mode: i32,
}

enum SaveError { MissingKey, KeyStore, Partial }
type Saved = Result<Option<String>, SaveError>;

// Keyring calls may require an OS unlock prompt. Only owned values go to
// this worker. Preflight key selection before touching either credential.
fn write_credentials(profile: Option<Profile>, old: Option<Profile>, mode: i32, new_key: String,
    change_key: bool) -> Result<Saved, StoreError> {
    let key = if !change_key { None } else if !new_key.is_empty() {
        Some(new_key.clone())
    } else {
        match desktop_wiki::load_key(mode) {
            Ok(value) => Some(value),
            Err("wm_key_missing") => return Ok(Err(SaveError::MissingKey)),
            Err(_) => return Ok(Err(SaveError::KeyStore)),
        }
    };
    if let Some(p) = &profile { desktop_ftp::save_profile(p)?; }
    if !new_key.is_empty() && desktop_wiki::save_personal(&new_key).is_err() {
        if profile.is_some() && desktop_ftp::restore_profile(old.as_ref()).is_err() {
            return Ok(Err(SaveError::Partial));
        }
        return Ok(Err(SaveError::KeyStore));
    }
    Ok(Ok(key))
}

#[derive(Default)]
struct Jobs {
    reading: Option<CredentialTask<Option<Profile>>>,
    checking: Option<CredentialTask<(bool, bool)>>,
    writing: Option<(Changes, CredentialTask<Saved>)>,
    original: Option<Profile>,
}

pub(crate) struct Settings {
    parent: slint::Weak<DesktopWindow>,
    form: SettingsWindow,
    garmin: Shared<GarminCache>,
    drop_display: Shared<DropDisplay>,
    kit: Shared<Option<PathBuf>>,
    autosave: Shared<DesktopAutosave>,
    wiki: Shared<WikimapiaDisplay>,
    search: Shared<SearchDisplay>,
    jobs: RefCell<Jobs>,
    original_img: RefCell<String>,
    folder: RefCell<Option<PathBuf>>,
    original_app: Cell<Option<bool>>,
    visible: Cell<bool>,
}

impl Settings {
    pub(crate) fn install(parent: &DesktopWindow, garmin: &Shared<GarminCache>,
        drop_display: &Shared<DropDisplay>, kit: &Shared<Option<PathBuf>>, autosave: &Shared<DesktopAutosave>,
        wiki: &Shared<WikimapiaDisplay>, search: &Shared<SearchDisplay>) -> Result<Rc<Self>, PlatformError> {
        let form = SettingsWindow::new()?;
        form.set_basic(Rc::new(VecModel::from(property_swatches(&track_colors()))).into());
        form.set_extended(Rc::new(VecModel::from(property_swatches(
            &foxy_core::track_style::EXTENDED_TRACK_PALETTE))).into());
        let this = Rc::new(Self {
            parent: parent.as_weak(), form, garmin: garmin.clone(), drop_display: drop_display.clone(),
            kit: kit.clone(), autosave: autosave.clone(), wiki: wiki.clone(), search: search.clone(),
            jobs: RefCell::default(), original_img: RefCell::default(), folder: RefCell::default(),
            original_app: Cell::new(None), visible: Cell::new(false),
        });
        let weak = Rc::downgrade(&this);
        parent.on_show_settings(move || { if let Some(s) = weak.upgrade() { s.show(); } });
        let weak = Rc::downgrade(&this);
        this.form.on_finish(move |apply| {
            if let Some(s) = weak.upgrade() { s.finish(apply); }
        });
        let weak = Rc::downgrade(&this);
        this.form.window().on_close_requested(move || {
            if let Some(s) = weak.upgrade() { s.finish(false); }
            CloseRequestResponse::KeepWindowShown
        });
        let weak = Rc::downgrade(&this);
        this.form.on_choose_img(move || { if let Some(s) = weak.upgrade() { s.pick(true); } });
        let weak = Rc::downgrade(&this);
        this.form.on_choose_folder(move || { if let Some(s) = weak.upgrade() { s.pick(false); } });
        let weak = Rc::downgrade(&this);
        this.form.on_load_profile(move || { if let Some(s) = weak.upgrade() { s.read_profile(); } });
        let weak = Rc::downgrade(&this);
        this.form.on_check_key_mode(move || { if let Some(s) = weak.upgrade() { s.check_mode(); } });
        let child = this.form.as_weak();
        this.form.on_preview_color(move |code| {
            if let (Some(form), Some(rgb)) = (child.upgrade(), parse_rgb(code.as_str())) {
                form.set_sample_color(sidebar_color(rgb));
            }
        });
        Ok(this)
    }

    fn tr(&self, en: &'static str, ru: &'static str) -> &'static str {
        if self.form.get_english() { en } else { ru }
    }

    fn show(&self) {
        let Some(ui) = self.parent.upgrade() else { return };
        if ui.get_toolbar_dialog() != 1 || NativeDialogGuard::active() { return; }
        let f = &self.form;
        if !self.visible.get() {
            f.set_english(ui.get_english());
            f.set_dark_mode(ui.get_dark_mode());
            f.set_language_en(ui.get_english());
            f.set_night(ui.get_dark_mode());
            f.set_location(ui.get_start_location());
            f.set_tolerance(ui.get_simplify_tenths());
            f.set_sidebar(ui.get_sidebar_visible());
            let path = self.garmin.borrow().preferred_path().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
            f.set_img_path(path.as_str().into());
            self.original_img.replace(path);
            f.set_img_editable(!ui.get_garmin_opening());
            let index = ui.get_grid_color_index();
            let rgb = desktop_grid::manual_color(index).unwrap_or_else(|| unpack(ui.get_custom_grid()));
            let [r, g, b] = rgb;
            f.set_manual(index != 0);
            f.set_grid_hex(format!("#{r:02X}{g:02X}{b:02X}").into());
            f.set_sample_color(sidebar_color(rgb));
            let app = desktop_wiki::application_key().is_some();
            let pref = if app { desktop_wiki::preference(ui.get_key_mode()) } else { Some(false) };
            self.original_app.set(pref);
            f.set_app_available(app && pref.is_some());
            f.set_use_app(pref.unwrap_or(true));
            f.set_folder(ui.get_foxydrop_folder());
            f.set_folder_editable(self.drop_display.borrow().can_choose_folder());
            f.set_sync_blocked(ui.get_sync_blocked());
            f.set_upload(ui.get_ftp_enabled() && !ui.get_sync_blocked());
            f.set_profile_ready(false);
            f.set_ftp_password_stored(false);
            f.set_wm_key_stored(false);
            f.set_port("21".into());
            f.set_profile_status("".into());
            f.set_error_message("".into());
            f.invoke_reset_editor();
        }
        f.window().set_minimized(false);
        if let Err(error) = f.show() {
            ui.set_object_action_status(error.to_string().into());
            self.close(&ui);
            return;
        }
        self.visible.set(true);
        #[cfg(target_os = "linux")]
        crate::desktop_window_owner::attach_settings(&ui, f);
    }

    fn close(&self, ui: &DesktopWindow) {
        self.visible.set(false);
        self.jobs.replace(Jobs::default());
        self.folder.replace(None);
        let f = &self.form;
        f.set_password("".into());
        f.set_personal("".into());
        f.set_host("".into());
        f.set_login("".into());
        f.set_profile_ready(false);
        f.set_ftp_password_stored(false);
        f.set_wm_key_stored(false);
        if let Err(error) = f.hide() { eprintln!("[settings] {error}"); }
        ui.invoke_close_toolbar_dialog();
    }

    fn pick(&self, img: bool) {
        let f = &self.form;
        if !self.visible.get() || f.get_saving() { return; }
        let Some(_guard) = NativeDialogGuard::enter() else { return };
        let parent = f.window().window_handle();
        let mut dialog = rfd::FileDialog::new().set_parent(&parent);
        if img {
            if !f.get_img_editable() { return; }
            let current = f.get_img_path();
            if let Some(dir) = Path::new(current.as_str()).parent().filter(|d| d.is_dir()) {
                dialog = dialog.set_directory(dir);
            }
            if let Some(path) = dialog.add_filter("Garmin IMG", &["img", "IMG"]).pick_file() {
                f.set_img_path(path.to_string_lossy().as_ref().into());
            }
        } else {
            if !self.drop_display.borrow().can_choose_folder() { return; }
            let initial = self.folder.borrow().clone().or_else(||
                self.drop_display.borrow().folder_picker_start(self.kit.borrow().as_deref()));
            if let Some(dir) = initial { dialog = dialog.set_directory(dir); }
            if let Some(path) = dialog.pick_folder() {
                f.set_folder(path.to_string_lossy().as_ref().into());
                self.folder.replace(Some(path));
            }
        }
    }

    fn check_mode(&self) {
        if !self.visible.get() || self.original_app.get().is_some() || self.form.get_saving() { return; }
        let mut jobs = self.jobs.borrow_mut();
        if jobs.checking.is_some() { return; }
        jobs.checking = CredentialTask::start(false, || {
            let stored = desktop_wiki::personal_key().ok().flatten().is_some();
            Ok((desktop_wiki::prefer_application(), stored))
        }).ok();
        if jobs.checking.is_none() {
            self.form.set_app_available(true);
            self.original_app.set(Some(true));
        }
    }

    fn read_profile(&self) {
        let f = &self.form;
        if !self.visible.get() || f.get_sync_blocked() || f.get_profile_ready() || f.get_saving() { return; }
        let mut jobs = self.jobs.borrow_mut();
        if jobs.reading.is_some() { return; }
        match CredentialTask::start(false, desktop_ftp::load_profile) {
            Ok(job) => {
                jobs.reading = Some(job);
                f.set_profile_status(self.tr("Reading FTP profile…", "Чтение FTP-профиля…").into());
            }
            Err(_) => f.set_profile_status(StoreError::Worker.text(f.get_english()).into()),
        }
    }

    pub(crate) fn poll(&self) {
        if !self.visible.get() || NativeDialogGuard::active() { return; }
        let Some(ui) = self.parent.upgrade() else { return };
        let f = &self.form;
        let mut jobs = self.jobs.borrow_mut();
        if let Some(result) = jobs.checking.as_mut().and_then(CredentialTask::poll) {
            jobs.checking = None;
            let (value, stored) = result.unwrap_or((true, false));
            self.original_app.set(Some(value));
            f.set_use_app(value);
            f.set_wm_key_stored(stored);
            f.set_app_available(true);
        }
        if let Some(result) = jobs.reading.as_mut().and_then(CredentialTask::poll) {
            jobs.reading = None;
            match result {
                Ok(profile) => {
                    if let Some(p) = &profile {
                        f.set_host(p.host.as_str().into());
                        f.set_port(p.port.to_string().into());
                        f.set_login(p.username.as_str().into());
                    }
                    f.set_ftp_password_stored(profile.is_some());
                    jobs.original = profile;
                    f.set_profile_ready(true);
                    f.set_profile_status("".into());
                }
                Err(error) => f.set_profile_status(error.text(f.get_english()).into()),
            }
        }
        let Some((changes, mut job)) = jobs.writing.take() else { return };
        let Some(result) = job.poll() else { jobs.writing = Some((changes, job)); return };
        drop(jobs);
        f.set_saving(false);
        match result {
            Ok(Ok(key)) => self.commit(&ui, changes, key),
            Ok(Err(SaveError::MissingKey)) => self.error(1, self.tr("Enter a personal Wikimapia key.", "Введите личный ключ Wikimapia.")),
            Ok(Err(SaveError::KeyStore)) => self.error(1, self.tr("Cannot save or read the Wikimapia key.", "Не удалось сохранить или прочитать ключ Wikimapia.")),
            Ok(Err(SaveError::Partial)) => self.error(2, self.tr("Key save failed. Check the FTP profile before retrying.", "Ошибка записи ключа. Проверьте FTP-профиль перед повтором.")),
            Err(error) => self.error(2, error.text(f.get_english())),
        }
    }

    fn error(&self, page: i32, text: &str) {
        self.form.set_page(page);
        self.form.set_error_message(text.into());
    }

    fn finish(&self, apply: bool) {
        let Some(ui) = self.parent.upgrade() else { return };
        let f = &self.form;
        if !self.visible.get() || f.get_saving() || NativeDialogGuard::active() { return; }
        if !apply { self.close(&ui); return; }
        let Some(start) = location(f.get_location().as_str()) else {
            self.error(0, self.tr("Invalid start location.", "Недопустимая стартовая локация."));
            return;
        };
        let Ok(img) = img_edit(f.get_img_path().as_str(), self.original_img.borrow().as_str()) else {
            self.error(1, self.tr("Choose an existing IMG file.", "Выберите существующий файл IMG."));
            return;
        };
        let grid = match parse_rgb(f.get_grid_hex().as_str()) {
            Some(rgb) => rgb,
            None if !f.get_manual() => unpack(ui.get_custom_grid()),
            None => { self.error(1, self.tr("Enter a color as #RRGGBB.", "Введите цвет в формате #RRGGBB.")); return; }
        };
        if self.folder.borrow().as_ref().is_some_and(|p| !p.is_dir() || !self.drop_display.borrow().can_choose_folder()) {
            self.error(2, self.tr("Cannot change the FoxyDrop folder.", "Невозможно сменить папку FoxyDrop."));
            return;
        }
        let old = self.jobs.borrow().original.clone();
        let profile = if f.get_profile_ready() {
            match profile_edit(old.as_ref(), f.get_host().as_str(), f.get_port().as_str(), f.get_login().as_str(),
                f.get_password().to_string(), f.get_english()) {
                Ok(edit) => edit,
                Err(error) => { self.error(2, &error); return; }
            }
        } else { None };
        let key = if f.get_use_app() { String::new() } else { f.get_personal().trim().to_owned() };
        let change_key = !key.is_empty() || self.original_app.get().is_some_and(|v| v != f.get_use_app());
        let key_mode = if change_key { i32::from(f.get_use_app()) } else { ui.get_key_mode() };
        let changes = Changes { start, grid, img, key_mode };
        if profile.is_none() && !change_key {
            self.commit(&ui, changes, None);
            return;
        }
        match CredentialTask::start(true, move || write_credentials(profile, old, key_mode, key, change_key)) {
            Ok(job) => {
                self.jobs.borrow_mut().writing = Some((changes, job));
                f.set_error_message("".into());
                f.set_saving(true);
            }
            Err(_) => self.error(2, StoreError::Worker.text(f.get_english())),
        }
    }

    fn commit(&self, ui: &DesktopWindow, changes: Changes, key: Option<String>) {
        let f = &self.form;
        ui.set_start_location(format!("{} {}", changes.start.0, changes.start.1).into());
        ui.set_english(f.get_language_en());
        ui.set_dark_mode(f.get_night());
        ui.set_simplify_tenths(f.get_tolerance().round().clamp(1.0, 100.0));
        ui.set_sidebar_visible(f.get_sidebar());
        ui.set_custom_grid(pack(changes.grid));
        ui.set_grid_color_index(if f.get_manual() { 6 } else { 0 });
        ui.set_key_mode(changes.key_mode);
        if let Some(key) = key { self.wiki.borrow_mut().settings_key(ui, key); }
        if !ui.get_sync_blocked() && !f.get_sync_blocked() { ui.set_ftp_enabled(f.get_upload()); }
        if let Some(path) = self.folder.take() {
            if self.drop_display.borrow_mut().set_folder(ui, path) {
                ui.set_import_dirty(true);
                ui.set_session_save_status("".into());
            }
        }
        if let Some(edit) = changes.img {
            self.search.borrow_mut().reset_source(ui);
            ui.set_garmin_error("".into());
            ui.set_garmin_hover_text("".into());
            if let Some(path) = edit {
                self.garmin.borrow_mut().request_open(path);
                ui.set_garmin_opening(true);
                ui.set_local_active(false);
                ui.set_garmin_active(true);
            } else {
                self.garmin.borrow_mut().clear();
                ui.set_garmin_name("".into());
                ui.set_garmin_opening(false);
                if ui.get_garmin_active() { ui.set_local_active(ui.get_local_index() >= 0); }
                ui.set_garmin_active(false);
            }
        }
        self.autosave.borrow_mut().request_soon();
        self.close(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Preferences;

    #[test]
    fn start_location_uses_existing_parser_and_camera_bounds() {
        for value in ["55.016359 82.945971", "55.016359, 82.945971"] {
            assert_eq!(location(value), Some((55.016359, 82.945971)));
        }
        assert!(location("55°26.5' 82°12.25'").is_some());
        assert!(location("55°26'34.87\" 82°12'10.5\"").is_some());
        for value in ["", "A1", "90,0", "55,200", "bad"] { assert!(location(value).is_none()); }
    }

    #[test]
    fn old_and_new_grid_preferences_round_trip_without_credentials() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..=5 {
            assert_eq!(Preferences::parse(&format!("grid_color={index}")).grid_color, index);
        }
        for grid_color in [0, 6] {
            for grid_rgb in [[0, 0, 0], [255, 255, 255], [39, 78, 123]] {
                assert_eq!(unpack(pack(grid_rgb)), grid_rgb);
                let prefs = Preferences {
                    start: (55.016359, 82.945971), grid_color, grid_rgb, key_mode: 0,
                    ftp_enabled: true, ..Preferences::default()
                };
                prefs.save(dir.path()).unwrap();
                assert_eq!(Preferences::load(dir.path()), prefs);
                let text = std::fs::read_to_string(dir.path().join("desktop-prefs.txt")).unwrap();
                for field in ["password=", "host=", "login=", "personal=", "api_key="] {
                    assert!(!text.contains(field));
                }
            }
        }
        assert_eq!(Preferences::parse("start_location=bad\ngrid_rgb=bad\nwikimapia_key_mode=bad"), Preferences::default());
    }

    #[test]
    fn unchanged_missing_img_does_not_block_unrelated_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("missing.IMG");
        let text = path.to_str().unwrap();
        assert_eq!(img_edit(text, text), Ok(None));
        assert_eq!(img_edit("", text), Ok(Some(None)));
        assert!(img_edit(text, "").is_err());
        std::fs::write(&path, b"").unwrap();
        assert_eq!(img_edit(text, ""), Ok(Some(Some(path.clone()))));
        let wrong = dir.path().join("file.gpx");
        std::fs::write(&wrong, b"").unwrap();
        assert!(img_edit(wrong.to_str().unwrap(), "").is_err());
    }

    #[test]
    fn upload_permission_is_independent_of_profile_edits() {
        let p = Profile { host: "ftp.example.com".into(), port: 21, username: "test".into(), password: "example".into() };
        assert!(profile_edit(None, "", "21", "", String::new(), false).unwrap().is_none());
        assert!(profile_edit(Some(&p), &p.host, "21", "test", String::new(), false).unwrap().is_none());
        for (host, port, user) in [("other.example.com", "21", "test"), (&*p.host, "22", "test"),
            (&*p.host, "21", "other"), (&*p.host, "0", "test")] {
            assert!(profile_edit(Some(&p), host, port, user, String::new(), false).is_err());
        }
        let edit = profile_edit(Some(&p), &p.host, "22", "test", "new".into(), true).unwrap().unwrap();
        assert_eq!(edit.port, 22);
        assert!(edit.password == "new");
        assert!(matches!(write_credentials(None, None, -1, String::new(), false), Ok(Ok(None))));
    }
}
