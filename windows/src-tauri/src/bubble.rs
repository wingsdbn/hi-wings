// The bubble: what you have selected, answered where you are looking.
//
// Select text in any application — a PDF, a mail, code — press the shortcut,
// and Plume answers in a small window next to the pointer. Escape closes it.
// Nothing is typed into it: a conversation belongs in the island. This is for
// the question you have about what is already on your screen.
//
// The window is built like the Flow pill (flow/pill.rs): borderless,
// transparent, always on top, out of the taskbar, parked off-screen while
// hidden so the webview stays warm. The selection is read by flow/paste.rs,
// which puts the clipboard back exactly as it was.
//
// Each bubble is one question: it carries its own empty conversation, so
// asking about a paragraph never lands in the island's chat. The memory is
// shared, though (memory.rs), because it is the same assistant.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, Runtime, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::chat::{self, Chat};

pub const LABEL: &str = "bubble";
/// Logical size. Tall enough for a paragraph, small enough to stay out of the way.
const SIZE: (f64, f64) = (420.0, 280.0);
/// Where the window waits while it is not wanted. On Windows it stays
/// *visible* there rather than hidden, exactly as the Flow pill does: a
/// hidden WebView2 stops running, so the page misses the events sent to it —
/// which is why the first bubbles opened empty and stayed on three dots.
const PARKED: (i32, i32) = (-32000, -32000);
/// How far from the pointer the bubble sits, in physical pixels.
const GAP: i32 = 18;
/// Beyond this, only the beginning of the selection is sent: a question is
/// about a paragraph, not about a whole file someone pressed Ctrl+A on.
const MAX_SELECTION: usize = 4000;

/// A question is in flight: the shortcut does nothing until it lands, so a
/// second press never starts a second turn into the same window.
static BUSY: AtomicBool = AtomicBool::new(false);

/// The app's own handle, kept at startup. The shortcuts are dispatched from a
/// Tauri plugin, which is generic over the runtime, while a chat turn needs
/// the real handle — and there is exactly one of those.
static APP: OnceLock<AppHandle> = OnceLock::new();

/// Holds `BUSY` for as long as a question is in flight and gives it back on
/// the way out — including if the turn panics, which would otherwise leave
/// the shortcut dead until hi-wings is restarted.
struct Busy;

impl Busy {
    /// None while another question is still in flight.
    fn take() -> Option<Busy> {
        (!BUSY.swap(true, Ordering::SeqCst)).then_some(Busy)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::SeqCst);
    }
}

/// What the page shows. Sent whole on every change, like the pill's state.
#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BubbleView {
    /// The selected text, as it was read.
    pub selection: String,
    /// Empty while the answer is being written.
    pub answer: String,
    /// Set instead of an answer when the turn failed, in the user's language.
    pub trouble: String,
}

fn page_url<R: Runtime>(app: &AppHandle<R>) -> WebviewUrl {
    #[cfg(dev)]
    if let Some(mut base) = app.config().build.dev_url.clone() {
        base.set_path("/bubble.html");
        return WebviewUrl::External(base);
    }
    let _ = app;
    WebviewUrl::App("bubble.html".into())
}

/// Builds the window, hidden and parked. Called once at startup so the first
/// bubble opens at once instead of waiting for a webview to start.
pub fn setup(app: &AppHandle) {
    let _ = APP.set(app.clone());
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
            // Parked again, by hand: the builder's own position does not
            // always take, and a bubble that lands on screen at startup sits
            // over whatever the user is doing until they chase it away.
            // flow/pill.rs sets it twice for exactly this reason.
            let _ = win.set_position(PhysicalPosition::new(PARKED.0, PARKED.1));
            crate::log::line("bubble: ready");
        }
        Err(err) => crate::log::line(format!("bubble: no window ({err})")),
    }
}

/// The shortcut was pressed: read what is selected and answer it.
///
/// Returns without a sound when nothing is selected. That is the common case
/// — the shortcut pressed by habit, or in a window with no text — and a
/// window appearing to say "nothing selected" would be worse than silence.
pub fn ask() {
    let Some(app) = APP.get().cloned() else { return };
    let Some(busy) = Busy::take() else { return };
    std::thread::spawn(move || {
        let _busy = busy;
        let selection = crate::flow::paste::read_selection().map(|s| clip(&s));
        let Some(selection) = selection.filter(|s| !s.trim().is_empty()) else {
            crate::log::line("bubble: nothing selected");
            return;
        };
        crate::log::line(format!("bubble: {} characters selected", selection.chars().count()));
        if let Err(err) = open(&app, &selection) {
            crate::log::line(format!("bubble: {err}"));
            return;
        }
        let started = std::time::Instant::now();
        let view = answer(&app, &selection);
        let outcome = if view.trouble.is_empty() { "answered" } else { &view.trouble };
        crate::log::line(format!("bubble: {outcome} in {:.1}s", started.elapsed().as_secs_f32()));
        show(&app, &view);
    });
}

/// At most `MAX_SELECTION` characters, never cutting one in half.
fn clip(text: &str) -> String {
    match text.char_indices().nth(MAX_SELECTION) {
        None => text.to_string(),
        Some((at, _)) => text[..at].to_string(),
    }
}

/// Places the window by the pointer and shows it with the selection alone,
/// so the user sees what was taken while the answer is being written.
fn open(app: &AppHandle, selection: &str) -> Result<(), String> {
    let win = app.get_webview_window(LABEL).ok_or("no window")?;
    place(&win)?;
    show(app, &BubbleView { selection: selection.to_string(), ..Default::default() });
    win.show().map_err(|e| e.to_string())?;
    let _ = win.set_focus();
    Ok(())
}

/// By the pointer, pushed back inside whichever screen it is on so the bubble
/// is never half off the edge.
fn place<R: Runtime>(win: &WebviewWindow<R>) -> Result<(), String> {
    let cursor = win.cursor_position().map_err(|e| e.to_string())?;
    let size = win.outer_size().map_err(|e| e.to_string())?;
    let (w, h) = (size.width as i32, size.height as i32);
    let mut x = cursor.x as i32 + GAP;
    let mut y = cursor.y as i32 + GAP;
    if let Ok(Some(screen)) = win.monitor_from_point(cursor.x, cursor.y) {
        let pos = screen.position();
        let area = screen.size();
        let (left, top) = (pos.x, pos.y);
        let (right, bottom) = (pos.x + area.width as i32, pos.y + area.height as i32);
        // Past the right or bottom edge: on the other side of the pointer.
        if x + w > right {
            x = (cursor.x as i32 - GAP - w).max(left);
        }
        if y + h > bottom {
            y = (cursor.y as i32 - GAP - h).max(top);
        }
        x = x.clamp(left, (right - w).max(left));
        y = y.clamp(top, (bottom - h).max(top));
    }
    win.set_position(PhysicalPosition::new(x, y)).map_err(|e| e.to_string())
}

fn show(app: &AppHandle, view: &BubbleView) {
    let _ = app.emit_to(LABEL, "bubble", view);
}

/// What the question says about the text under it. Short on purpose: the
/// answer has to fit a small window, and the user is mid-task.
const ABOUT_SELECTION: &str =
    "Answer about the text below, in the user's language. Be brief: a few sentences at most, no preamble, no headings.";

/// One turn, with a conversation of its own: a bubble never writes into the
/// island's chat. Whichever provider the user picked answers, and the memory
/// is filled and read as usual (chat::send).
fn answer(app: &AppHandle, selection: &str) -> BubbleView {
    let Some(shared) = app.try_state::<crate::Shared>() else {
        return trouble(selection, crate::i18n::t("hi-wings is still starting."));
    };
    let settings = shared.settings.lock().unwrap().clone();
    crate::log::line(format!("bubble: asking {}", settings.chat_provider));
    let query = format!("{ABOUT_SELECTION}\n\n---\n{selection}");

    // The turn runs on Tauri's own async runtime and the answer comes back
    // through a channel. `block_on` from this plain thread looked simpler and
    // hung for ever: it waited on a future nothing was polling, so not one
    // request ever left for the provider, and the bubble sat on its three
    // dots. The island never hit this — a Tauri command is already async.
    let (tx, rx) = std::sync::mpsc::channel();
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let chat = Chat::default();
        // Prose only: a bubble is a few sentences about a selection, with
        // nowhere to show what an answer touched.
        // Nothing decorates a bubble turn, so the two are the same string.
        let asked = query.clone();
        let _ = tx.send(chat::send(&app, &chat, &settings, query, asked, None, false).await);
    });
    let turn = rx.recv().unwrap_or_else(|_| Err(crate::i18n::t("No response text.")));
    match turn {
        Ok(reply) => BubbleView { selection: selection.to_string(), answer: reply.text, trouble: String::new() },
        Err(err) => trouble(selection, err),
    }
}

fn trouble(selection: &str, text: String) -> BubbleView {
    BubbleView { selection: selection.to_string(), answer: String::new(), trouble: text }
}

/// Escape, or a click outside: the page asks for this.
#[tauri::command]
pub fn bubble_close(app: AppHandle) {
    if let Some(win) = app.get_webview_window(LABEL) {
        // Parked rather than hidden on Windows, so the page keeps running and
        // is listening when the next bubble opens.
        let _ = win.set_position(PhysicalPosition::new(PARKED.0, PARKED.1));
        if !cfg!(windows) {
            let _ = win.hide();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shortcut_comes_back_even_when_a_turn_falls_over() {
        assert!(!BUSY.load(Ordering::SeqCst));
        {
            let _busy = Busy::take().expect("free to start");
            assert!(BUSY.load(Ordering::SeqCst));
            assert!(Busy::take().is_none(), "a second press does nothing while one is in flight");
        }
        assert!(!BUSY.load(Ordering::SeqCst), "given back on the way out");
        // And a thread that panics gives it back too, which is the whole point.
        let panicked = std::thread::spawn(|| {
            let _busy = Busy::take().expect("free again");
            panic!("the turn fell over");
        })
        .join();
        assert!(panicked.is_err());
        assert!(!BUSY.load(Ordering::SeqCst), "a panic must not leave the bubble dead");
        assert!(Busy::take().is_some());
    }

    #[test]
    fn a_long_selection_is_clipped_and_never_cut_mid_character() {
        let long = "é".repeat(MAX_SELECTION + 100);
        let clipped = clip(&long);
        assert_eq!(clipped.chars().count(), MAX_SELECTION);
        assert!(clipped.chars().all(|c| c == 'é'));
        assert_eq!(clip("court"), "court");
    }

    #[test]
    fn the_question_carries_the_selection_under_its_own_instruction() {
        let query = format!("{ABOUT_SELECTION}\n\n---\nle texte choisi");
        assert!(query.starts_with("Answer about the text below"));
        assert!(query.ends_with("---\nle texte choisi"));
        assert!(ABOUT_SELECTION.contains("Be brief"), "a bubble is small: the answer must be too");
    }

    #[test]
    fn a_failed_turn_is_shown_as_trouble_and_keeps_the_selection() {
        let v = trouble("ce que j'avais choisi", "Cannot reach the server.".into());
        assert_eq!(v.selection, "ce que j'avais choisi");
        assert!(v.answer.is_empty());
        assert_eq!(v.trouble, "Cannot reach the server.");
    }
}
