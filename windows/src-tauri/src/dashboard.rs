// The dashboard: what is waiting for you, without asking.
//
// A panel you put somewhere on your screen and leave there — today's events,
// the mail you have not read, the agents at work. You glance at it; you never
// open it.
//
// It is fed by the island, not by Rust. The island is where the picture is
// already composed: the integrations push their data to it (integrations.rs
// emits only to the island's window), the mail store feeds it, and the agent
// sessions live in its own page. Rebuilding that here would mean a second
// copy of it, always slightly behind. So the island sends a snapshot through
// `dashboard_publish` and this file passes it to the window — the shape
// phone_link already uses to send the island's picture to a phone.
//
// Nothing is published while the panel is closed: the island asks Rust
// whether anyone is watching (`dashboard_open`) before it builds anything, so
// a closed dashboard costs nothing at all.
//
// Window pitfalls, all of them paid for on 1 December (see Plume/HI-WINGS.md):
// the label must be in capabilities/default.json or Rust can never speak to
// the page; on Windows it must be created *visible* and parked off-screen or
// the webview stops running; and the parked position is set twice, because
// the builder's own does not always take.

use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, Runtime, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

pub const LABEL: &str = "dashboard";
/// Logical size: a column, not a second screen.
const SIZE: (f64, f64) = (320.0, 420.0);
/// Where it waits while it is closed.
const PARKED: (i32, i32) = (-32000, -32000);
/// How far from the screen's edge it sits when it has no saved spot.
const MARGIN: i32 = 24;

/// Someone is watching: the island builds and publishes only while this is on.
static OPEN: AtomicBool = AtomicBool::new(false);

/// A drag is in flight: a second mousedown never starts a second follower.
static DRAGGING: AtomicBool = AtomicBool::new(false);
/// How often the panel catches up with the pointer, about 60 times a second.
const DRAG_STEP: std::time::Duration = std::time::Duration::from_millis(16);

fn page_url<R: Runtime>(app: &AppHandle<R>) -> WebviewUrl {
    #[cfg(dev)]
    if let Some(mut base) = app.config().build.dev_url.clone() {
        base.set_path("/dashboard.html");
        return WebviewUrl::External(base);
    }
    let _ = app;
    WebviewUrl::App("dashboard.html".into())
}

/// Builds the panel, parked. Called once at startup so opening it is instant.
pub fn setup(app: &AppHandle) {
    if app.get_webview_window(LABEL).is_some() {
        return;
    }
    let builder = WebviewWindowBuilder::new(app, LABEL, page_url(app))
        .additional_browser_args(crate::BROWSER_ARGS)
        .title("hi-wings")
        .inner_size(SIZE.0, SIZE.1)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .visible_on_all_workspaces(true)
        .maximizable(false)
        .minimizable(false)
        .closable(false)
        .disable_drag_drop_handler()
        .position(PARKED.0 as f64, PARKED.1 as f64)
        .visible(cfg!(windows));
    match builder.build() {
        Ok(win) => {
            let _ = win.set_position(PhysicalPosition::new(PARKED.0, PARKED.1));
            crate::log::line("dashboard: ready");
        }
        Err(err) => crate::log::line(format!("dashboard: no window ({err})")),
    }
}

/// True while the panel is on screen. The island reads this before it builds
/// a snapshot: a closed dashboard must cost nothing.
#[tauri::command]
pub fn dashboard_open() -> bool {
    OPEN.load(Ordering::Relaxed)
}

/// Shows it or puts it away. The shortcut and the tray both land here.
#[tauri::command]
pub fn dashboard_toggle(app: AppHandle) -> bool {
    let showing = !OPEN.load(Ordering::Relaxed);
    set_open(&app, showing);
    showing
}

pub fn set_open<R: Runtime>(app: &AppHandle<R>, showing: bool) {
    let Some(win) = app.get_webview_window(LABEL) else { return };
    OPEN.store(showing, Ordering::Relaxed);
    if showing {
        let _ = place(&win);
        let _ = win.show();
        // The island hears this and sends its first snapshot at once, instead
        // of the panel sitting empty until something happens to change.
        let _ = app.emit_to(crate::island::WINDOW_LABEL, "dashboard-wanted", true);
    } else {
        let _ = win.set_position(PhysicalPosition::new(PARKED.0, PARKED.1));
        if !cfg!(windows) {
            let _ = win.hide();
        }
        let _ = app.emit_to(crate::island::WINDOW_LABEL, "dashboard-wanted", false);
    }
}

/// Where the user last dragged it, when that spot is still on a screen; the
/// top right of the screen the pointer is on otherwise. A saved spot from a
/// monitor that has been unplugged would put the panel out of reach, so it is
/// checked against the screens that exist now, as desktop.rs checks Plume's.
fn place<R: Runtime>(win: &WebviewWindow<R>) -> Result<(), String> {
    let size = win.outer_size().map_err(|e| e.to_string())?;
    if let Some(spot) = crate::settings::load().dashboard_spot {
        let (x, y) = (spot.x as i32, spot.y as i32);
        let on_a_screen = win
            .available_monitors()
            .map(|screens| screens.iter().any(|s| holds(s, x, y)))
            .unwrap_or(false);
        if on_a_screen {
            return win.set_position(PhysicalPosition::new(x, y)).map_err(|e| e.to_string());
        }
    }
    let screen = win
        .cursor_position()
        .ok()
        .and_then(|p| win.monitor_from_point(p.x, p.y).ok().flatten())
        .or_else(|| win.primary_monitor().ok().flatten())
        .ok_or("no screen")?;
    let pos = screen.position();
    let area = screen.size();
    let x = pos.x + area.width as i32 - size.width as i32 - MARGIN;
    let y = pos.y + MARGIN;
    win.set_position(PhysicalPosition::new(x, y)).map_err(|e| e.to_string())
}

/// The island's picture of what is waiting, passed straight to the panel.
/// Only the island may send it: another page could otherwise draw anything it
/// liked in a window that looks like hi-wings.
#[tauri::command]
pub fn dashboard_publish(window: WebviewWindow, app: AppHandle, snapshot: Value) -> Result<(), String> {
    if window.label() != crate::island::WINDOW_LABEL {
        return Err("only the island may publish to the dashboard".into());
    }
    if !OPEN.load(Ordering::Relaxed) {
        return Ok(());
    }
    let _ = app.emit_to(LABEL, "dashboard", snapshot);
    Ok(())
}

/// The panel's top-left corner is on this screen. Only the corner: a panel
/// hanging a little over an edge is still reachable, one on a screen that is
/// gone is not.
fn holds(screen: &tauri::Monitor, x: i32, y: i32) -> bool {
    let pos = screen.position();
    let size = screen.size();
    x >= pos.x && y >= pos.y && x < pos.x + size.width as i32 && y < pos.y + size.height as i32
}

/// Drags the panel with the pointer until the button comes up, then keeps
/// where it was left.
///
/// Rust follows the cursor rather than the page: once a drag starts, the
/// pointer leaves the window at once and the page stops hearing about it.
/// desktop.rs carries Plume the same way, with the same two primitives.
#[tauri::command]
pub fn dashboard_drag(app: AppHandle) {
    let Some(win) = app.get_webview_window(LABEL) else { return };
    if DRAGGING.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let _held = Dragging;
        let Some((cx, cy)) = crate::platform::cursor_physical() else { return };
        let Ok(origin) = win.outer_position() else { return };
        // Where the pointer sits inside the panel: the panel keeps that spot
        // under it, instead of jumping its corner to the cursor.
        let (dx, dy) = (cx - origin.x as f64, cy - origin.y as f64);
        while crate::platform::left_button_down() {
            if let Some((x, y)) = crate::platform::cursor_physical() {
                let _ = win.set_position(PhysicalPosition::new((x - dx) as i32, (y - dy) as i32));
            }
            std::thread::sleep(DRAG_STEP);
        }
        let Ok(end) = win.outer_position() else { return };
        let mut settings = crate::settings::load();
        settings.dashboard_spot = Some(crate::settings::DesktopSpot {
            x: end.x as f64,
            y: end.y as f64,
            space: "screen".into(),
        });
        let _ = crate::settings::save(&settings);
        crate::log::line(format!("dashboard: left at {}, {}", end.x, end.y));
    });
}

/// Holds `DRAGGING` for as long as the drag lasts, and gives it back however
/// the thread ends.
struct Dragging;

impl Drop for Dragging {
    fn drop(&mut self) {
        DRAGGING.store(false, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_dashboard_is_the_default_and_costs_nothing() {
        // The island asks this before it builds anything at all.
        assert!(!OPEN.load(Ordering::Relaxed));
    }

    #[test]
    fn the_panel_is_a_column_not_a_second_screen() {
        // It sits on a 1366×768 laptop without taking it over: the width is
        // under a quarter of it, and it is taller than it is wide.
        assert!(SIZE.0 < 1366.0 / 4.0, "too wide: {}", SIZE.0);
        assert!(SIZE.1 > SIZE.0);
        assert!(SIZE.1 < 768.0, "taller than the screen it sits on");
    }
}
