//! Native About and license windows share one modal slot in the desktop.
use crate::desktop_i18n::text;
use crate::{AboutWindow, DesktopWindow, LicensesWindow};
use foxy_services::update_check::{self, Status};
use slint::{CloseRequestResponse, ComponentHandle, PlatformError};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::mpsc::{self, Receiver, TryRecvError},
};

const VERSION: &str = env!("FOXY_APP_VERSION");

fn licenses(english: bool) -> String {
    [
        "about.gpl_title", "licenses.gpl", "about.sources", "licenses.intro",
        "licenses.garmin", "licenses.hot", "licenses.otm", "licenses.sentinel",
        "licenses.esri", "licenses.dem", "licenses.wikimapia", "licenses.lucide",
        "licenses.feather",
    ].map(|key| text(key, english)).join("\n\n")
}

fn message(status: &Status, english: bool) -> String {
    let key = match status {
        Status::NotChecked | Status::Checking => return String::new(),
        Status::UpToDate => "about.current",
        Status::NoReleases => "about.empty",
        Status::Failed => "about.failed",
        Status::Available(tag) => return text("about.available", english).replace("{version}", tag),
    };
    text(key, english).to_owned()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen { Closed, About, Licenses }

pub(crate) struct About {
    parent: slint::Weak<DesktopWindow>,
    form: AboutWindow,
    sources: LicensesWindow,
    screen: Cell<Screen>,
    status: RefCell<Status>,
    worker: RefCell<Option<Receiver<Status>>>,
}

impl About {
    pub(crate) fn install(parent: &DesktopWindow) -> Result<Rc<Self>, PlatformError> {
        let this = Rc::new(Self {
            parent: parent.as_weak(),
            form: AboutWindow::new()?,
            sources: LicensesWindow::new()?,
            screen: Cell::new(Screen::Closed),
            status: RefCell::new(Status::NotChecked),
            worker: RefCell::default(),
        });
        parent.set_about_ru(text("about.title", false).into());
        parent.set_about_en(text("about.title", true).into());
        let weak = Rc::downgrade(&this);
        parent.on_show_about(move || {
            if let Some(s) = weak.upgrade() {
                s.present(match s.screen.get() {
                    Screen::Licenses => Screen::Licenses,
                    _ => Screen::About,
                });
            }
        });
        let weak = Rc::downgrade(&this);
        this.form.on_check_update(move || {
            if let Some(s) = weak.upgrade() { s.check(); }
        });
        let weak = Rc::downgrade(&this);
        this.form.on_project_link(move || {
            if let Some(s) = weak.upgrade() { s.open_link(update_check::PROJECT_URL); }
        });
        let weak = Rc::downgrade(&this);
        this.form.on_manual_link(move || {
            if let Some(s) = weak.upgrade() { s.open_link(update_check::MANUAL_URL); }
        });
        let weak = Rc::downgrade(&this);
        this.form.on_release_link(move || {
            if let Some(s) = weak.upgrade() {
                if matches!(*s.status.borrow(), Status::Available(_)) {
                    s.open_link(update_check::LATEST_URL);
                }
            }
        });
        let weak = Rc::downgrade(&this);
        this.form.on_show_sources(move || {
            if let Some(s) = weak.upgrade() { s.present(Screen::Licenses); }
        });
        let weak = Rc::downgrade(&this);
        this.form.on_dismiss(move || {
            if let Some(s) = weak.upgrade() { s.close(); }
        });
        let weak = Rc::downgrade(&this);
        this.form.window().on_close_requested(move || {
            if let Some(s) = weak.upgrade() { s.close(); }
            CloseRequestResponse::KeepWindowShown
        });
        let weak = Rc::downgrade(&this);
        this.sources.on_go_back(move || {
            if let Some(s) = weak.upgrade() { s.present(Screen::About); }
        });
        let weak = Rc::downgrade(&this);
        this.sources.window().on_close_requested(move || {
            if let Some(s) = weak.upgrade() { s.present(Screen::About); }
            CloseRequestResponse::KeepWindowShown
        });
        Ok(this)
    }

    fn localize(&self, ui: &DesktopWindow) {
        let en = ui.get_english();
        let f = &self.form;
        f.set_dark_mode(ui.get_dark_mode());
        f.set_caption(text("about.title", en).into());
        f.set_product(text("about.product", en).replace("{version}", VERSION).into());
        f.set_description(text("about.description", en).into());
        f.set_project_label(text("about.github", en).into());
        f.set_manual_label(text("about.manual", en).into());
        f.set_release_label(text("about.release", en).into());
        f.set_license(text("about.license", en).into());
        f.set_sources_label(text("about.sources", en).into());
        f.set_close_label(text("about.close", en).into());
        f.set_browser_error("".into());
        self.sources.set_dark_mode(ui.get_dark_mode());
        self.sources.set_caption(text("about.sources", en).into());
        self.sources.set_back_label(text("about.back", en).into());
        self.render(en);
    }

    fn present(&self, next: Screen) {
        let Some(ui) = self.parent.upgrade() else { return };
        if ui.get_toolbar_dialog() != 2 { return; }
        let old = self.screen.get();
        if old == Screen::Closed { self.localize(&ui); }
        let result = match next {
            Screen::About => {
                self.form.window().set_minimized(false);
                self.form.show()
            }
            Screen::Licenses => {
                if old != next { self.sources.set_contents(licenses(ui.get_english()).into()); }
                self.sources.window().set_minimized(false);
                self.sources.show()
            }
            Screen::Closed => return,
        };
        if let Err(error) = result {
            ui.set_object_action_status(error.to_string().into());
            if old != Screen::About { self.close(); }
            return;
        }
        #[cfg(target_os = "linux")]
        match next {
            Screen::About => crate::desktop_window_owner::attach_auxiliary(&ui, &self.form, "about"),
            Screen::Licenses => crate::desktop_window_owner::attach_auxiliary(&ui, &self.sources, "licenses"),
            Screen::Closed => {}
        }
        // Keep the owner blocked during both transitions. Re-activating an
        // already open reader must not lose its scroll position.
        self.screen.set(next);
        if old != next {
            match old {
                Screen::About => { let _ = self.form.hide(); }
                Screen::Licenses => {
                    let _ = self.sources.hide();
                    self.sources.set_contents("".into());
                }
                Screen::Closed => {}
            }
        }
    }

    fn close(&self) {
        self.screen.set(Screen::Closed);
        let _ = self.form.hide();
        let _ = self.sources.hide();
        self.sources.set_contents("".into());
        if let Some(ui) = self.parent.upgrade() { ui.invoke_close_toolbar_dialog(); }
    }

    fn open_link(&self, url: &'static str) {
        let Some(ui) = self.parent.upgrade() else { return };
        let error = if open::that(url).is_ok() { "" } else { text("about.open_error", ui.get_english()) };
        self.form.set_browser_error(error.into());
    }

    fn render(&self, english: bool) {
        let status = self.status.borrow();
        let checking = matches!(*status, Status::Checking);
        self.form.set_checking(checking);
        self.form.set_check_label(text(if checking { "about.checking" } else { "about.check" }, english).into());
        self.form.set_available(matches!(*status, Status::Available(_)));
        self.form.set_status(message(&status, english).into());
    }

    fn check(&self) {
        if self.screen.get() != Screen::About || self.worker.borrow().is_some() { return; }
        let Some(ui) = self.parent.upgrade() else { return };
        self.form.set_browser_error("".into());
        let (tx, rx) = mpsc::channel();
        let task = std::thread::Builder::new().name("release-check".into()).spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all().build().map_err(|_| ())
                .and_then(|rt| rt.block_on(update_check::fetch_latest_release(VERSION)));
            let _ = tx.send(Status::from_result(result, VERSION));
        });
        if task.is_ok() {
            self.worker.replace(Some(rx));
            self.status.replace(Status::Checking);
        } else {
            self.status.replace(Status::Failed);
        }
        self.render(ui.get_english());
    }

    pub(crate) fn poll(&self) {
        let result = self.worker.borrow().as_ref().map(Receiver::try_recv);
        let status = match result {
            None | Some(Err(TryRecvError::Empty)) => return,
            Some(Ok(status)) => status,
            Some(Err(TryRecvError::Disconnected)) => Status::Failed,
        };
        self.worker.replace(None);
        self.status.replace(status);
        if let Some(ui) = self.parent.upgrade() { self.render(ui.get_english()); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_locales_include_the_full_reader_and_labels() {
        for en in [false, true] {
            for key in crate::desktop_i18n::TEXT.as_object().unwrap().keys() {
                assert!(!text(key, en).trim().is_empty(), "{key}");
            }
            let body = licenses(en);
            for name in ["GNU General Public License", "Garmin IMG", "OpenStreetMap",
                "OpenTopoMap.cz", "Sentinel-2", "ESRI", "Copernicus", "Wikimapia", "Lucide", "Feather"] {
                assert!(body.contains(name), "{name}");
            }
            assert!(text("about.product", en).replace("{version}", VERSION).contains(VERSION));
        }
    }

    #[test]
    fn localized_status_only_announces_a_newer_release() {
        for en in [false, true] {
            let status = |tag: &str| Status::from_result(Ok(Some(tag.into())), "0.6.1");
            assert!(message(&status("v0.10.0"), en).contains("v0.10.0"));
            assert_eq!(message(&status("v0.6.1"), en), text("about.current", en));
            assert_eq!(message(&status("v0.5.9"), en), text("about.current", en));
            assert_eq!(message(&status("broken"), en), text("about.failed", en));
            assert_eq!(message(&Status::NoReleases, en), text("about.empty", en));
        }
    }
}
