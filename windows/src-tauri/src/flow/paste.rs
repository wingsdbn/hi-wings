// The words go where you type: onto the clipboard (kept out of the clipboard
// history), Ctrl+V in the app in front, and the clipboard gets back what it
// held 700 ms later — unless something else was copied meanwhile.

use std::sync::Mutex;
use std::time::Duration;

use arboard::Clipboard;

/// One clipboard for the app's whole life: on X11 the text stays served only
/// while its owner lives.
static CLIPBOARD: Mutex<Option<Clipboard>> = Mutex::new(None);

fn with_clipboard<T>(f: impl FnOnce(&mut Clipboard) -> T) -> Option<T> {
    let mut slot = CLIPBOARD.lock().unwrap();
    if slot.is_none() {
        *slot = Clipboard::new().ok();
    }
    slot.as_mut().map(f)
}

fn set_text(clipboard: &mut Clipboard, text: &str) -> Result<(), arboard::Error> {
    #[cfg(windows)]
    {
        use arboard::SetExtWindows;
        clipboard.set().exclude_from_history().exclude_from_cloud().text(text.to_string())
    }
    #[cfg(target_os = "linux")]
    {
        use arboard::SetExtLinux;
        clipboard.set().exclude_from_history().text(text.to_string())
    }
}

/// Copies `text` and leaves it there (the dictation could not be pasted).
pub fn copy(text: &str) -> bool {
    with_clipboard(|c| set_text(c, text).is_ok()).unwrap_or(false)
}

/// What happened to the words.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Pasted,
    /// On the clipboard only: the keystroke could not be sent.
    Copied,
    Failed,
}

/// Pastes `text` in the app in front. `shift` sends Ctrl+Shift+V (terminals).
pub fn paste(text: &str, shift: bool) -> Outcome {
    let previous = with_clipboard(|c| c.get_text().ok()).flatten();
    if with_clipboard(|c| set_text(c, text)).map(|r| r.is_ok()) != Some(true) {
        return Outcome::Failed;
    }
    // Give the clipboard a moment to be announced before the app reads it.
    std::thread::sleep(Duration::from_millis(40));
    if let Err(err) = super::os::send_paste(shift) {
        crate::log::line(format!("flow: paste keystroke failed: {err}"));
        return Outcome::Copied;
    }
    let ours = text.to_string();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(700));
        let Some(previous) = previous else { return };
        with_clipboard(|c| {
            // Something else was copied meanwhile: leave it.
            if c.get_text().ok().as_deref() == Some(ours.as_str()) {
                let _ = c.set_text(previous);
            }
        });
    });
    Outcome::Pasted
}

// ── Reading what the user has selected ────────────────────────────────────────

/// How often to look at the clipboard after Ctrl+C, and for how long in all.
/// An application answers the keystroke when it gets round to it, and while
/// it is writing, the clipboard is locked and cannot be read at all: waiting
/// a guessed 120 ms and reading once gave nothing on a webview, which is how
/// this was found. Asking again until it changes costs nothing when the app
/// is quick, and still works when it is not.
#[cfg(windows)]
const COPY_STEP: Duration = Duration::from_millis(60);
#[cfg(windows)]
const COPY_TRIES: usize = 20;

/// The text selected in whatever application is in front, or none when there
/// is no selection to read.
///
/// On Windows there is no way to ask an application what is selected, so this
/// presses Ctrl+C for the user and puts the clipboard back exactly as it was
/// — the same care `paste` takes, in the other direction. A copy that changes
/// nothing means nothing was selected, and nothing is returned: better no
/// answer than an answer about whatever the user copied an hour ago.
#[cfg(windows)]
pub fn read_selection() -> Option<String> {
    let previous = with_clipboard(|c| c.get_text().ok()).flatten();
    // Emptied first, so whatever turns up afterwards is the selection and
    // nothing else. Comparing before and after instead would miss the very
    // case the user is most likely to hit: copying a paragraph, then asking
    // about that same paragraph — identical text, read as "nothing selected".
    with_clipboard(|c| c.clear().ok());
    if let Err(err) = super::os::send_copy() {
        crate::log::line(format!("flow: copy keystroke failed: {err}"));
        restore(previous.as_deref());
        return None;
    }
    let taken = wait_for_copy();
    // The user's clipboard goes back to what it held, selection or not: it
    // was emptied either way.
    restore(previous.as_deref());
    taken
}

/// Puts back what the clipboard held before the selection was read.
#[cfg(windows)]
fn restore(previous: Option<&str>) {
    match previous {
        Some(text) => {
            with_clipboard(|c| set_text(c, text).ok());
        }
        // It was empty to begin with; leave it empty rather than keeping the
        // selection in it.
        None => {
            with_clipboard(|c| c.clear().ok());
        }
    }
}

/// The clipboard once something lands in it, or none once the tries run out —
/// which is what nothing being selected looks like, since it was emptied just
/// before the keystroke.
#[cfg(windows)]
fn wait_for_copy() -> Option<String> {
    for _ in 0..COPY_TRIES {
        std::thread::sleep(COPY_STEP);
        // A read that fails is the clipboard being written: ask again.
        let Some(now) = with_clipboard(|c| c.get_text().ok()).flatten() else { continue };
        if !now.trim().is_empty() {
            return Some(now);
        }
    }
    None
}

/// On X11 and Wayland the selection is served as it is made (the PRIMARY
/// selection), so it is read without touching the clipboard or pressing
/// anything.
#[cfg(target_os = "linux")]
pub fn read_selection() -> Option<String> {
    use arboard::{GetExtLinux, LinuxClipboardKind};
    with_clipboard(|c| c.get().clipboard(LinuxClipboardKind::Primary).text().ok())
        .flatten()
        .filter(|t| !t.trim().is_empty())
}
