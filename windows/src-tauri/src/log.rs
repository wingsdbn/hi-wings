// Small append-only log at %LOCALAPPDATA%\hi-wings\hiwings.log (Windows) or
// ~/.local/share/hiwings/hiwings.log (Linux) — the equivalent of nbLog() in
// HookServer.swift. Nothing leaves the machine.

use std::io::Write;

use crate::{platform, settings};

pub fn line(message: impl AsRef<str>) {
    let t = platform::local_time();
    let stamp = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    );
    let dir = settings::local_dir();
    if platform::ensure_private_dir(&dir).is_err() {
        return;
    }
    let path = dir.join("hiwings.log");
    // Keep it from growing forever: past ~1 MB the file becomes `.1` and a new
    // one starts, so two generations and never more than ~2 MB.
    //
    // It used to delete the file outright, which emptied the log exactly when
    // it had most to say: whatever filled a megabyte is what one would want to
    // read, and the first line after the deletion is the one that triggered it.
    if std::fs::metadata(&path).map(|m| m.len() > 1_000_000).unwrap_or(false) {
        if let Err(err) = std::fs::rename(&path, path.with_extension("log.1")) {
            // The old file could not be moved: dropping it is still better than
            // a log that grows without end, and this line lands in the new one.
            let _ = std::fs::remove_file(&path);
            let _ = err;
        }
    }
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    // Readable by us only, like the macOS log.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    if let Ok(mut file) = options.open(path) {
        let _ = writeln!(file, "{stamp} {}", message.as_ref());
    }
}
