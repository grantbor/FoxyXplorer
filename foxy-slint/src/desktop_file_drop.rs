//! Winit emits one DroppedFile per path. Group a burst before starting
//! the normal background importer so the first file cannot lock out the rest.
use crate::{DesktopWindow, tracklist_busy};
use slint::{
    ComponentHandle, Timer, TimerMode,
    winit_030::{EventResult, WinitWindowAccessor, winit::event::WindowEvent},
};
use std::{cell::RefCell, path::PathBuf, rc::Rc, time::Duration};

#[derive(Debug, PartialEq)]
pub(crate) enum DropAction {
    Kit(PathBuf),
    Import(Vec<PathBuf>),
    Garmin,
    Unsupported,
}

fn classify(paths: Vec<PathBuf>) -> DropAction {
    if let [path] = paths.as_slice() {
        if path.is_dir() {
            return DropAction::Kit(path.clone());
        }
        match path.extension().and_then(|v| v.to_str()) {
            Some(ext) if ext.eq_ignore_ascii_case("map") => {
                if let Some(parent) = path.parent() {
                    return DropAction::Kit(parent.to_owned());
                }
            }
            Some(ext) if ext.eq_ignore_ascii_case("img") => return DropAction::Garmin,
            _ => {}
        }
    }
    if !paths.is_empty()
        && paths.iter().all(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|v| v.to_str())
                    .is_some_and(|ext| {
                        matches!(
                            ext.to_ascii_lowercase().as_str(),
                            "gpx" | "plt" | "wpt" | "kml" | "klm" | "fit" | "ms" | "trk"
                        )
                    })
        })
    {
        DropAction::Import(paths)
    } else {
        DropAction::Unsupported
    }
}

fn available(ui: &DesktopWindow) -> bool {
    !tracklist_busy(ui) && ui.get_track_structure_allowed()
}

pub(crate) fn install(ui: &DesktopWindow, handle: impl Fn(&DesktopWindow, DropAction) + 'static) {
    let pending = Rc::new(RefCell::new(Vec::new()));
    let timer = Timer::default();
    let weak = ui.as_weak();
    let handle = Rc::new(handle);
    ui.window().on_winit_window_event(move |_, event| {
        let WindowEvent::DroppedFile(path) = event else {
            return EventResult::Propagate;
        };
        let Some(ui) = weak.upgrade() else {
            return EventResult::Propagate;
        };
        if !available(&ui) {
            pending.borrow_mut().clear();
            timer.stop();
            return EventResult::PreventDefault;
        }
        pending.borrow_mut().push(path.clone());
        let paths = pending.clone();
        let target = weak.clone();
        let apply = handle.clone();
        timer.start(
            TimerMode::SingleShot,
            Duration::from_millis(60),
            move || {
                let paths = paths.take();
                if let Some(ui) = target.upgrade().filter(available) {
                    apply(&ui, classify(paths));
                }
            },
        );
        EventResult::PreventDefault
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_drop_routes_whole_batches_and_single_kits() {
        let dir = tempfile::tempdir().unwrap();
        let kit = dir.path().to_owned();
        let files = vec![kit.join("Лес 1.GPX"), kit.join("2.wpt")];
        for path in &files {
            std::fs::write(path, b"").unwrap();
        }
        assert_eq!(classify(files.clone()), DropAction::Import(files.clone()));
        assert_eq!(classify(vec![kit.clone()]), DropAction::Kit(kit.clone()));
        assert_eq!(
            classify(vec![kit.join("1.MaP")]),
            DropAction::Kit(kit.clone())
        );
        assert_eq!(classify(vec![kit.join("x.IMG")]), DropAction::Garmin);
        assert_eq!(
            classify(vec![files[0].clone(), kit]),
            DropAction::Unsupported
        );
    }
}
