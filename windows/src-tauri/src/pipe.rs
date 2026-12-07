// Relay server for hiwings-hook.
//
// Windows: the named pipe `\\.\pipe\hiwings-<sid>`, one instance per connection.
// Linux: the Unix socket `$XDG_RUNTIME_DIR/hiwings.sock`. Every hook event is
// forwarded to the island as a `hook` event. `PermissionRequest` keeps its
// connection open: it waits for the island's decision and writes it back on the
// same connection, which is how approving from the island works. Antigravity's
// `PreToolUse` (tagged `agy_pre_tool`) is the other one: it is answered `ask` at
// once, or `pending` and then the click when its command is put on the card
// (agy_pre_tool below, agy_approvals.rs).
//
// Claude Code is never blocked by us. Three things guarantee it:
//   * hiwings-hook gives the connection 300 ms and exits cleanly if we are closed;
//   * we only wait for a human once the island has *confirmed* the card is on
//     screen, so a paused island or a webview that is not listening costs a few
//     hundred milliseconds, not two minutes;
//   * whatever happens we drop the connection after the decision timeout, and
//     the terminal takes over.
//
// What we write back is the bare word `allow` or `deny` — or, when the request
// was Claude Code asking a question, `{"answers":{…}}` with what was picked on
// the island. Turning either into the documented hookSpecificOutput JSON is
// hiwings-hook's job, so the wire format Claude Code expects lives in exactly
// one place.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
#[cfg(windows)]
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};
use tokio::sync::mpsc;

use crate::agy_approvals;
use crate::island::WINDOW_LABEL;
use crate::log;
use crate::session_window;

/// Slightly under hiwings-hook's own 110 s wait, so we always answer first.
const DECISION_TIMEOUT: Duration = Duration::from_secs(108);
/// How long the island gets to say "the card is up". This is the whole of B4:
/// without it, an island that is paused, hidden behind a crashed webview or
/// simply not listening would leave Claude Code staring at a prompt nobody can
/// see for nearly two minutes.
const ACK_TIMEOUT: Duration = Duration::from_millis(800);
const MAX_PAYLOAD: usize = 1 << 20;

/// What the island can say about a permission request.
pub enum Reply {
    /// The card is on screen and a human can act on it.
    Ack,
    /// A human clicked: `allow` or `deny`.
    Decision(String),
    /// Nobody can act on it — paused, or another request already holds the card.
    Decline,
}

/// Permission requests the island has been told about.
#[derive(Default)]
pub struct Pending(pub Mutex<HashMap<String, mpsc::Sender<Reply>>>);

impl Pending {
    /// The requests still waiting for a click, by id. proactive.rs watches
    /// this list across beats to tell how long an agent has been stuck; the
    /// payload (tool, command) stays in the island, so nothing an agent wrote
    /// can reach a message from here.
    pub fn waiting(&self) -> Vec<String> {
        self.0
            .lock()
            .map(|held| held.keys().cloned().collect())
            .unwrap_or_default()
    }
}

static COUNTER: AtomicU64 = AtomicU64::new(1);

/// `\\.\pipe\hiwings-<sid>` — must match hiwings-hook's `pipe_path()` exactly.
#[cfg(windows)]
pub fn pipe_name() -> String {
    let key = crate::platform::current_user_sid()
        .unwrap_or_else(|| std::env::var("USERNAME").unwrap_or_else(|_| "user".into()));
    format!(r"\\.\pipe\hiwings-{key}")
}

/// Who may touch the relay: this user and SYSTEM, nobody else.
///
/// `P` protects the list from inherited entries; `GA` is full control. Without
/// this the pipe takes Windows's default descriptor, which on this machine
/// granted **read to Everyone and to the anonymous account** — and the relay
/// carries the commands the agents run. `None` when the SID or the SDDL will
/// not come, which `open` reports rather than hides.
#[cfg(windows)]
fn guard() -> Option<crate::platform::Descriptor> {
    let sid = crate::platform::current_user_sid()?;
    crate::platform::Descriptor::from_sddl(&format!("D:P(A;;GA;;;{sid})(A;;GA;;;SY)"))
}

/// One pipe instance, with that descriptor on it.
///
/// A descriptor that cannot be built does not take the relay down with it: the
/// pipe opens with the default one, as it always did, and the log says the
/// traffic is readable. A relay that refuses to start would leave Claude Code
/// with no island at all, which is the worse failure of the two.
#[cfg(windows)]
fn open(name: &str, first: bool) -> std::io::Result<NamedPipeServer> {
    let mut options = ServerOptions::new();
    options.first_pipe_instance(first);
    match guard() {
        Some(held) => {
            let mut attrs = held.attributes();
            // Safety: `held` outlives the call, and `attrs` points into it.
            unsafe { options.create_with_security_attributes_raw(name, (&raw mut attrs).cast()) }
        }
        None => {
            log::line("relay pipe: no descriptor of our own, so its traffic is readable by any local account".to_string());
            options.create(name)
        }
    }
}

#[cfg(windows)]
pub fn start(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let name = pipe_name();
        // first_pipe_instance also means we refuse to join a pipe somebody else
        // already owns under our name, rather than serving on top of it.
        let mut server = match open(&name, true) {
            Ok(s) => s,
            Err(err) => {
                log::line(format!("cannot open the relay pipe: {err}"));
                return;
            }
        };
        loop {
            if server.connect().await.is_err() {
                // A failed instance never connects again (#853): listen on a fresh one.
                if let Ok(fresh) = open(&name, false) {
                    server = fresh;
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
                continue;
            }
            // Hand the connected instance to a task and listen on a fresh one.
            let next = match open(&name, false) {
                Ok(s) => s,
                Err(err) => {
                    log::line(format!("cannot reopen the relay pipe: {err}"));
                    return;
                }
            };
            let connected = std::mem::replace(&mut server, next);
            let app = app.clone();
            tauri::async_runtime::spawn(async move { handle(app, connected).await });
        }
    });
}

#[cfg(target_os = "linux")]
pub fn start(app: AppHandle) {
    use std::os::unix::fs::PermissionsExt;
    use tokio::net::UnixListener;

    tauri::async_runtime::spawn(async move {
        let Some(path) = crate::platform::relay_socket_path() else {
            log::line("no private runtime directory ($XDG_RUNTIME_DIR) — Claude Code hooks are inactive");
            return;
        };
        // A socket file left behind by a crash answers nothing and can go. One
        // that answers belongs to a hi-wings that is still running: like
        // first_pipe_instance on Windows, we refuse to serve on top of it.
        if path.exists() {
            if std::os::unix::net::UnixStream::connect(&path).is_ok() {
                log::line("another hi-wings already serves the relay socket");
                return;
            }
            let _ = std::fs::remove_file(&path);
        }
        let listener = match UnixListener::bind(&path) {
            Ok(l) => l,
            Err(err) => {
                log::line(format!("cannot open the relay socket: {err}"));
                return;
            }
        };
        // The runtime directory is already 0700; this is belt and braces.
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        let uid = unsafe { libc::getuid() };
        loop {
            let stream = match listener.accept().await {
                Ok((stream, _)) => stream,
                Err(_) => {
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    continue;
                }
            };
            // Only the relay run by our own user may drive the island.
            if !matches!(stream.peer_cred(), Ok(c) if c.uid() == uid) {
                log::line("refused a relay connection from another user");
                continue;
            }
            let app = app.clone();
            tauri::async_runtime::spawn(async move { handle(app, stream).await });
        }
    });
}

/// One accepted relay connection, whatever carries it.
trait Relay: AsyncRead + AsyncWrite + Unpin {
    /// Ends the conversation once everything has been written.
    fn finish(&mut self) {}
    /// The relay process on the other end, where the OS says.
    fn client_pid(&self) -> Option<u32> {
        None
    }
}

#[cfg(windows)]
impl Relay for NamedPipeServer {
    fn finish(&mut self) {
        let _ = self.disconnect();
    }
    fn client_pid(&self) -> Option<u32> {
        use std::os::windows::io::AsRawHandle;
        crate::platform::pipe_client_pid(self.as_raw_handle())
    }
}

/// Dropping the stream closes it; the relay reads up to our newline first.
#[cfg(target_os = "linux")]
impl Relay for tokio::net::UnixStream {
    /// SO_PEERCRED: the process that connected, as the kernel saw it.
    fn client_pid(&self) -> Option<u32> {
        let pid = self.peer_cred().ok()?.pid()?;
        u32::try_from(pid).ok().filter(|pid| *pid > 1)
    }
}

async fn handle(app: AppHandle, mut pipe: impl Relay) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match pipe.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.contains(&b'\n') || buf.len() > MAX_PAYLOAD {
                    break;
                }
            }
            Err(_) => return,
        }
    }
    let line = match buf.iter().position(|b| *b == b'\n') {
        Some(i) => &buf[..i],
        None => &buf[..],
    };
    let Ok(mut payload) = serde_json::from_slice::<Value>(line) else { return };
    if !payload.is_object() {
        return;
    }

    let event = payload
        .get("hook_event_name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();

    note_session_window(&pipe, &payload, &event);
    crate::herdr::observe(&payload, &event);
    // Counts for the weekly recap — never the command, path or prompt itself.
    crate::recap::observe(&app, &payload);

    // Antigravity's PreToolUse: its relay waits for one line (agy_approvals.rs).
    if event == "PreToolUse" && payload.get("hiwings_kind").and_then(Value::as_str) == Some(agy_approvals::KIND) {
        agy_pre_tool(app, pipe, payload).await;
        return;
    }

    if event != "PermissionRequest" {
        // The status line relay calls in with every Claude Code update: not log-worthy.
        if event != "StatusLine" {
            log::line(format!("hook {event}"));
        }
        let _ = app.emit_to(WINDOW_LABEL, "hook", payload);
        pipe.finish();
        return;
    }

    let id = format!("{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed));
    let (tx, mut rx) = mpsc::channel::<Reply>(4);
    {
        let pending = app.state::<Pending>();
        pending.0.lock().unwrap().insert(id.clone(), tx);
    }
    crate::recap::note_request(&app, &id, &payload);
    payload["request_id"] = json!(id);
    log::line(format!("hook PermissionRequest id={id}"));
    let _ = app.emit_to(WINDOW_LABEL, "hook", payload);

    // Answered in the terminal (or the app) instead: Claude Code ends the relay,
    // its end of the connection closes, and the island must drop the card at
    // once rather than keep offering a question that is already settled.
    let decision = tokio::select! {
        d = wait_for_decision(&id, &mut rx) => d,
        () = client_gone(&mut pipe) => {
            log::line(format!("hook id={id} answered elsewhere"));
            crate::recap::forget_request(&app, &id);
            None
        }
    };
    app.state::<Pending>().0.lock().unwrap().remove(&id);

    // No decision: say nothing at all. hiwings-hook then writes nothing to stdout
    // and Claude Code asks in the terminal, exactly as if hi-wings were closed.
    // The island is told, so a card that came up late (or is still up after the
    // long wait) goes instead of holding the view with nobody to answer (#857).
    match decision {
        Some(d) => {
            let _ = pipe.write_all(format!("{d}\n").as_bytes()).await;
            let _ = pipe.flush().await;
        }
        None => {
            let _ = app.emit_to(WINDOW_LABEL, "approval-expired", &id);
        }
    }
    pipe.finish();
}

/// Antigravity is about to run a tool and its relay waits for a line. The island always
/// gets the event, as for any agent. Then, when Approve commands from the notch is on and
/// none of Antigravity's rules covers the command, the card comes up as a permission
/// request: once the island says it is on screen the relay is told `pending` (it then
/// waits for the click instead of a few seconds), and Allow, Deny or Reply in terminal
/// (`ask`) follow. Anything else — no card, no ack, no click in time — is `ask`, and
/// Antigravity shows its own prompt. The same flow as the Mac's processAgyApproval.
async fn agy_pre_tool(app: AppHandle, mut pipe: impl Relay, payload: Value) {
    let enabled = app.state::<crate::Shared>().settings.lock().unwrap().agy_approvals_enabled;
    let gate = agy_approvals::gate(&payload, enabled, &crate::platform::home_dir());
    log::line("hook PreToolUse");
    let _ = app.emit_to(WINDOW_LABEL, "hook", payload.clone());
    let Some(gate) = gate else {
        reply_line(&mut pipe, "ask").await;
        pipe.finish();
        return;
    };

    let id = format!("{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed));
    let (tx, mut rx) = mpsc::channel::<Reply>(4);
    app.state::<Pending>().0.lock().unwrap().insert(id.clone(), tx);
    crate::recap::note_request(&app, &id, &payload);
    let mut card = payload;
    card["hook_event_name"] = json!("PermissionRequest");
    card["request_id"] = json!(id);
    card["tool_input"]["command"] = json!(gate.command);
    log::line(format!("hook Antigravity command waits for the island id={id}"));
    let _ = app.emit_to(WINDOW_LABEL, "hook", card);

    // The relay hung up (Antigravity stopped waiting, or the turn was cancelled): the
    // card goes, nothing is written.
    let first = tokio::select! {
        r = tokio::time::timeout(ACK_TIMEOUT, rx.recv()) => r.ok().flatten(),
        () = client_gone(&mut pipe) => {
            agy_settled(&app, &id, "answered elsewhere");
            return;
        }
    };
    let decision = match first {
        Some(Reply::Ack) => {
            reply_line(&mut pipe, "pending").await;
            tokio::select! {
                r = tokio::time::timeout(gate.wait, rx.recv()) => match r {
                    Ok(Some(Reply::Decision(d))) => Some(d),
                    Ok(Some(_)) | Ok(None) => None,
                    Err(_) => {
                        log::line(format!("hook id={id} timed out — Antigravity asks"));
                        None
                    }
                },
                () = client_gone(&mut pipe) => {
                    agy_settled(&app, &id, "answered elsewhere");
                    return;
                }
            }
        }
        // A click that beats the ack is still a click.
        Some(Reply::Decision(d)) => Some(d),
        Some(Reply::Decline) | None => None,
    };
    app.state::<Pending>().0.lock().unwrap().remove(&id);
    // Only a click on Allow or Deny is a decision; `ask` hands the command back to
    // Antigravity's own prompt, where its Always allow lives.
    let word = match decision.as_deref() {
        Some("allow") => "allow",
        Some("deny") => "deny",
        _ => "ask",
    };
    log::line(format!("hook id={id} answered {word}"));
    if word == "ask" {
        crate::recap::forget_request(&app, &id);
        let _ = app.emit_to(WINDOW_LABEL, "approval-expired", &id);
    }
    reply_line(&mut pipe, word).await;
    pipe.finish();
}

/// The relay left before an answer: forget the request, take the card down.
fn agy_settled(app: &AppHandle, id: &str, why: &str) {
    log::line(format!("hook id={id} {why}"));
    app.state::<Pending>().0.lock().unwrap().remove(id);
    crate::recap::forget_request(app, id);
    let _ = app.emit_to(WINDOW_LABEL, "approval-expired", id);
}

async fn reply_line(pipe: &mut impl Relay, word: &str) {
    let _ = pipe.write_all(format!("{word}\n").as_bytes()).await;
    let _ = pipe.flush().await;
}

/// Resolves once the relay has gone (end of stream or a broken pipe). It sends
/// nothing after its one line, so any read result means it is done.
async fn client_gone(pipe: &mut impl Relay) {
    let mut probe = [0u8; 64];
    loop {
        match pipe.read(&mut probe).await {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
    }
}

/// Finds, once per session, the window it runs in — see session_window.rs.
///
/// Only while the session is unknown, so the process snapshot is not taken on
/// every event. The relay must still be running for its parents to be found:
/// a permission request always is (it waits for us), a quick event may already
/// have exited, and then a later event of the session tries again.
fn note_session_window(pipe: &impl Relay, payload: &Value, event: &str) {
    let Some(session) = payload.get("session_id").and_then(Value::as_str) else { return };
    if event == "SessionEnd" {
        session_window::forget(session);
        return;
    }
    if session_window::known(session) {
        return;
    }
    let Some(relay) = pipe.client_pid() else { return };
    let ancestors = crate::platform::process_ancestors(relay);
    // No ancestors: the relay was already gone, so try again next time. Some,
    // but none with a window (a classic console): settled, VS Code it is.
    if !ancestors.is_empty() {
        session_window::remember(session, crate::platform::window_owners(&ancestors));
    }
}

/// Two waits: a short one for "the card is up", then the long one for a human.
async fn wait_for_decision(id: &str, rx: &mut mpsc::Receiver<Reply>) -> Option<String> {
    match tokio::time::timeout(ACK_TIMEOUT, rx.recv()).await {
        Ok(Some(Reply::Ack)) => {}
        // A click that beats the ack is still a click.
        Ok(Some(Reply::Decision(d))) => {
            log::line(format!("hook id={id} answered {}", loggable(&d)));
            return Some(d);
        }
        Ok(Some(Reply::Decline)) => {
            log::line(format!("hook id={id} not shown — terminal takes over"));
            return None;
        }
        Ok(None) => return None,
        Err(_) => {
            log::line(format!("hook id={id} island never acknowledged — terminal takes over"));
            return None;
        }
    }

    match tokio::time::timeout(DECISION_TIMEOUT, rx.recv()).await {
        Ok(Some(Reply::Decision(d))) => {
            log::line(format!("hook id={id} answered {}", loggable(&d)));
            Some(d)
        }
        Ok(Some(Reply::Decline)) => {
            log::line(format!("hook id={id} released without a decision"));
            None
        }
        _ => {
            log::line(format!("hook id={id} timed out — terminal takes over"));
            None
        }
    }
}

/// The log says a question was answered, never with what.
fn loggable(decision: &str) -> &str {
    if decision.starts_with('{') { "a question" } else { decision }
}

fn send(app: &AppHandle, request_id: &str, reply: Reply, keep: bool) {
    let sender = {
        let pending = app.state::<Pending>();
        let mut map = pending.0.lock().unwrap();
        if keep { map.get(request_id).cloned() } else { map.remove(request_id) }
    };
    match sender {
        Some(tx) => {
            let _ = tx.try_send(reply);
        }
        None => log::line(format!("reply for id={request_id} — no pending request")),
    }
}

/// The island has the card on screen; the long wait may begin.
pub fn acknowledge(app: &AppHandle, request_id: &str) {
    send(app, request_id, Reply::Ack, true);
}

/// Nobody can act on this one — paused, or another card already holds the view.
pub fn decline(app: &AppHandle, request_id: &str) {
    log::line(format!("decline id={request_id}"));
    send(app, request_id, Reply::Decline, false);
}

/// Called by the island's Allow / Deny buttons. Only ever a bare word: turning
/// it into Claude Code's JSON is hiwings-hook's job.
pub fn answer(app: &AppHandle, request_id: &str, decision: &str) {
    let word = match decision {
        "allow" | "always" => "allow",
        _ => "deny",
    };
    log::line(format!("decision id={request_id} {word}"));
    send(app, request_id, Reply::Decision(word.to_string()), false);
}

/// Called when an option is picked for a question Claude Code asked. `answers`
/// maps each question's text to the chosen label, which is the shape
/// AskUserQuestion takes them in.
pub fn answer_question(app: &AppHandle, request_id: &str, answers: &HashMap<String, serde_json::Value>) {
    log::line(format!("decision id={request_id} answered a question"));
    // One line: the relay reads up to the first newline.
    let line = json!({ "answers": answers }).to_string();
    send(app, request_id, Reply::Decision(line), false);
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Relay for tokio::io::DuplexStream {}

    fn block_on<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
    }

    /// The descriptor is not only built, it is **on the pipe**: the test opens
    /// one and reads its list back out of Windows.
    ///
    /// Before this, a pipe created with no descriptor took the default one,
    /// which on this machine read
    /// `(A;;FA;;;SY)(A;;FA;;;BA)(A;;FA;;;BA)(A;;FR;;;WD)(A;;FR;;;AN)` —
    /// Everyone and the anonymous account could read the relay, and the relay
    /// carries the commands the agents run.
    #[cfg(windows)]
    #[test]
    fn the_relay_pipe_is_readable_by_this_user_and_nobody_else() {
        use std::os::windows::io::AsRawHandle;

        use ::windows::core::PWSTR;
        use ::windows::Win32::Foundation::{HANDLE, HLOCAL, LocalFree};
        use ::windows::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SE_KERNEL_OBJECT,
            SDDL_REVISION_1,
        };
        use ::windows::Win32::Security::{
            DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
        };

        let Some(mine) = crate::platform::current_user_sid() else {
            return; // No SID, no descriptor: `open` says so in the log and goes on.
        };
        // What we asked for names this account. What Windows then stores is
        // canonicalised — `GA` becomes `FA` on a pipe, and a SID that has a
        // well-known alias comes back as the alias (`LA` for the built-in
        // administrator) — so the two are checked apart: the request by its
        // SID, the stored list by the rights it grants.
        assert!(guard().is_some(), "no descriptor could be built for {mine}");
        let name = format!(r"\\.\pipe\hiwings-test-{}", std::process::id());
        let sddl = block_on(async {
            let server = open(&name, true).expect("the test pipe opens");
            let mut raw = PSECURITY_DESCRIPTOR::default();
            unsafe {
                let rc = GetSecurityInfo(
                    HANDLE(server.as_raw_handle()),
                    SE_KERNEL_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    None,
                    None,
                    None,
                    None,
                    Some(&mut raw),
                );
                assert_eq!(rc.0, 0, "the pipe has no descriptor to read");
                let mut text = PWSTR::null();
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    raw,
                    SDDL_REVISION_1,
                    DACL_SECURITY_INFORMATION,
                    &mut text,
                    None,
                )
                .expect("the descriptor reads back as SDDL");
                let out = text.to_string().unwrap_or_default();
                let _ = LocalFree(Some(HLOCAL(text.as_ptr().cast())));
                let _ = LocalFree(Some(HLOCAL(raw.0)));
                out
            }
        });
        assert!(sddl.starts_with("D:P"), "the list is not protected from inherited entries: {sddl}");
        // The two the default descriptor let in, and the whole point of this.
        assert!(!sddl.contains(";WD)"), "Everyone can still read the relay: {sddl}");
        assert!(!sddl.contains(";AN)"), "the anonymous account can still read the relay: {sddl}");
        // Two entries and no more: this account and SYSTEM. A third would be
        // somebody nobody put there on purpose.
        let allowed: Vec<&str> = sddl.match_indices("(A;;").map(|(at, _)| &sddl[at..]).collect();
        assert_eq!(allowed.len(), 2, "the list is not the two entries it should be: {sddl}");
        assert!(sddl.contains(";SY)"), "SYSTEM is not on the list: {sddl}");
        // Full control, whichever spelling Windows kept.
        assert!(
            sddl.matches("(A;;FA;;;").count() + sddl.matches("(A;;GA;;;").count() == 2,
            "an entry grants something other than full control: {sddl}"
        );
    }

    /// The card's fast exit: the relay hanging up (Claude Code ended it because
    /// the prompt was answered in the terminal) is seen at once, and a relay
    /// that is still waiting is not mistaken for one that left.
    #[test]
    fn a_relay_that_hangs_up_is_seen_at_once() {
        block_on(async {
            let (mut ours, theirs) = tokio::io::duplex(64);
            let waiting = tokio::time::timeout(Duration::from_millis(50), client_gone(&mut ours)).await;
            assert!(waiting.is_err(), "a live relay must not count as gone");
            drop(theirs);
            let gone = tokio::time::timeout(Duration::from_millis(50), client_gone(&mut ours)).await;
            assert!(gone.is_ok(), "a closed relay must be seen within the poll");
        });
    }
}
