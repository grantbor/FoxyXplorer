//! Linux native auxiliary window ownership. A shared application ID alone
//! does not describe the transient relationship to the window manager.
//!
//! Do not use Winit's raw parent-window attribute: it is not an XDG toplevel
//! parent and on X11 would create an embedded child, not a resizable window.
use crate::{DesktopWindow, TrackListWindow, TrackPropertiesWindow, WaypointPropertiesWindow};
use slint::{ComponentHandle, PlatformError, Window};
use slint::winit_030::{WinitWindowAccessor, winit};
use winit::platform::wayland::WindowExtWayland;
use winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use winit::window::Window as NativeWindow;

// The protocol request index is fixed by stable xdg-shell.xml:
// destroy=0, set_parent=1, set_title=2, set_app_id=3.
const XDG_TOPLEVEL_SET_PARENT: u32 = 1;

/// No ownership of the native objects is transferred. Both Winit windows
/// stay borrowed throughout the call, on Slint's GUI thread.
fn attach_native(parent: &NativeWindow, child: &NativeWindow, tag: &str) -> Result<&'static str, String> {
    if parent.id() == child.id() {
        return Err("refusing to make a window its own parent".into());
    }
    let p_display = parent.display_handle().map_err(|e| e.to_string())?;
    let c_display = child.display_handle().map_err(|e| e.to_string())?;
    match (p_display.as_raw(), c_display.as_raw()) {
        (RawDisplayHandle::Wayland(p), RawDisplayHandle::Wayland(c)) => {
            if p.display != c.display {
                return Err("Wayland windows belong to different displays".into());
            }
            let p_top = parent.xdg_toplevel().ok_or("Wayland parent has no xdg_toplevel")?;
            let c_top = child.xdg_toplevel().ok_or("Wayland child has no xdg_toplevel")?;
            if p_top == c_top {
                return Err("Wayland toplevels are identical".into());
            }
            use wayland_sys::{client::*, common::wl_argument, ffi_dispatch};
            let lib = wayland_client_option().ok_or("cannot load libwayland-client")?;
            let p_proxy = p_top.as_ptr().cast::<wl_proxy>();
            let c_proxy = c_top.as_ptr().cast::<wl_proxy>();
            // SAFETY: Winit 0.30.13 exposes borrowed live xdg_toplevel proxies.
            // Both native windows are alive, distinct and on the same display.
            // set_parent is a version-1 request with one object argument; it
            // neither creates nor destroys proxies or takes their ownership.
            // The GUI event loop continues to own all dispatch and lifetime.
            unsafe {
                // Reject anything except the actual stable xdg_toplevel role.
                let p_class = ffi_dispatch!(lib, wl_proxy_get_class, p_proxy);
                let c_class = ffi_dispatch!(lib, wl_proxy_get_class, c_proxy);
                if p_class.is_null() || c_class.is_null()
                    || std::ffi::CStr::from_ptr(p_class) != c"xdg_toplevel"
                    || std::ffi::CStr::from_ptr(c_class) != c"xdg_toplevel"
                {
                    return Err("unexpected Wayland proxy class".into());
                }
                let mut arg = wl_argument { o: p_top.as_ptr().cast_const() };
                ffi_dispatch!(lib, wl_proxy_marshal_array, c_proxy,
                    XDG_TOPLEVEL_SET_PARENT, &mut arg);
                let child_id = ffi_dispatch!(lib, wl_proxy_get_id, c_proxy);
                let parent_id = ffi_dispatch!(lib, wl_proxy_get_id, p_proxy);
                eprintln!("[{tag}] backend=wayland child={child_id} parent={parent_id} request=xdg_toplevel.set_parent");
            }
            // The normal Winit event loop flushes the request. Request a
            // redraw as well, without running a nested Wayland roundtrip.
            child.request_redraw();
            Ok("wayland")
        }
        (RawDisplayHandle::Xlib(p), RawDisplayHandle::Xlib(c)) => {
            let display = p.display.ok_or("X11 parent has no Display")?;
            if c.display != Some(display) {
                return Err("X11 windows belong to different displays".into());
            }
            let p_handle = parent.window_handle().map_err(|e| e.to_string())?;
            let c_handle = child.window_handle().map_err(|e| e.to_string())?;
            let (RawWindowHandle::Xlib(p), RawWindowHandle::Xlib(c)) =
                (p_handle.as_raw(), c_handle.as_raw()) else {
                return Err("X11 window IDs are unavailable".into());
            };
            if p.window == 0 || c.window == 0 || p.window == c.window {
                return Err("invalid X11 parent or child window ID".into());
            }
            let xlib = x11_dl::xlib::Xlib::open().map_err(|e| e.to_string())?;
            // SAFETY: the display and both XIDs are borrowed from live,
            // distinct Winit windows on the same X connection. This sets an
            // ICCCM hint, not XReparentWindow. No resources are transferred.
            unsafe {
                let dpy = display.as_ptr().cast::<x11_dl::xlib::Display>();
                let status = (xlib.XSetTransientForHint)(dpy, c.window, p.window);
                (xlib.XFlush)(dpy);
                if status == 0 { return Err("XSetTransientForHint failed".into()); }
            }
            eprintln!("[{tag}] backend=x11 child={} parent={} request=WM_TRANSIENT_FOR", c.window, p.window);
            Ok("x11")
        }
        _ => Err("unsupported or mixed Linux native window handles".into()),
    }
}

/// None means the Winit window has not been created yet. Do not retain native
/// pointers beyond a callback or attempt to change the backend in response.
fn attach(parent: &Window, child: &Window, tag: &str) -> Option<Result<&'static str, String>> {
    parent.with_winit_window(|p| child.with_winit_window(|c| attach_native(p, c, tag))).flatten()
}

fn report(tag: &str, result: Result<&'static str, String>) {
    match result {
        Ok(backend) => eprintln!("[{tag}] backend={backend} owner_request=sent"),
        Err(error) => eprintln!("[{tag}] owner_request=failed: {error}"),
    }
}

pub(crate) fn attach_tracklist(parent: &DesktopWindow, child: &TrackListWindow) {
    attach_auxiliary(parent, child, "tracklist-window");
}

pub(crate) fn attach_track_properties(parent: &DesktopWindow, child: &TrackPropertiesWindow) {
    attach_auxiliary(parent, child, "track-properties");
}

pub(crate) fn attach_waypoint_properties(parent: &DesktopWindow, child: &WaypointPropertiesWindow) {
    attach_auxiliary(parent, child, "waypoint-properties");
}

pub(crate) fn attach_settings(parent: &DesktopWindow, child: &crate::SettingsWindow) {
    attach_auxiliary(parent, child, "settings");
}

pub(crate) fn attach_auxiliary<C: ComponentHandle + 'static>(parent: &DesktopWindow, child: &C, tag: &'static str) {
    if let Some(result) = attach(parent.window(), child.window(), tag) {
        report(tag, result);
        return;
    }
    // Slint may defer native window creation until the event loop activates
    // it. Retry once on that loop with weak component handles; never keep a
    // closed component alive and never invoke native APIs on a hidden window.
    let parent = parent.as_weak();
    let child = child.as_weak();
    slint::Timer::single_shot(std::time::Duration::from_millis(0), move || {
        let (Some(parent), Some(child)) = (parent.upgrade(), child.upgrade()) else { return; };
        if !parent.window().is_visible() || !child.window().is_visible() { return; }
        match attach(parent.window(), child.window(), tag) {
            Some(result) => report(tag, result),
            None => eprintln!("[{tag}] owner_request=failed: native windows not ready"),
        }
    });
}

/// Standard Wayland has no query or inverse request for minimization, and
/// Winit 0.30 cannot unminimize a Wayland window. Slint's hide/show destroys
/// and recreates the native Wayland surface while retaining the component.
/// Do this only on explicit reopen, never on sync or when the parent gains
/// focus. Release the borrowed native window before calling hide().
pub(crate) fn prepare_tracklist_reopen(child: &TrackListWindow) -> Result<(), PlatformError> {
    if !child.window().is_visible() { return Ok(()); }
    let wayland = child.window().with_winit_window(|window| {
        window.display_handle().is_ok_and(|handle| {
            matches!(handle.as_raw(), RawDisplayHandle::Wayland(_))
        })
    });
    if wayland == Some(true) {
        child.hide()?;
        eprintln!("[tracklist-window] backend=wayland reopen=remap");
    }
    Ok(())
}

/// X11 has a native restore operation; don't recreate that window. Ask for
/// focus only in response to the explicit TrackList command.
pub(crate) fn focus_tracklist_x11(child: &TrackListWindow) {
    let _ = child.window().with_winit_window(|window| {
        if window.display_handle().is_ok_and(|handle| {
            matches!(handle.as_raw(), RawDisplayHandle::Xlib(_))
        }) {
            window.set_minimized(false);
            window.focus_window();
            eprintln!("[tracklist-window] backend=x11 reopen=restore_request");
        }
    });
}
