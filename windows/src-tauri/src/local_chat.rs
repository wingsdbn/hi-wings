// Chat with a model server the user runs: Ollama, LM Studio, or any other
// server that speaks the OpenAI API (vLLM, llama.cpp, Unsloth…) — the same
// integration as LocalChat.swift, plus that last one.
//
// The answer is streamed token by token. Each step goes to the island as a
// `chat-delta` event carrying the text visible so far, and the island shows it
// growing; the reply of the command is the finished text. `<think>` blocks of
// reasoning models stay hidden while open and are dropped from the answer.
//
// Nothing leaves the machine unless the user pointed the server address
// somewhere else: that address is the only place this module talks to.

use std::net::ToSocketAddrs;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use reqwest::Url;
use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};

use crate::chat::{self, Chat, ChatContext, ChatReply, ModelInfo};
use crate::island::WINDOW_LABEL;
use crate::settings::Settings;
use crate::i18n::{t, tf};
use crate::{net, secrets};

/// Credential store entry of the key of the user's own OpenAI-compatible server.
pub const CUSTOM_KEY: &str = "openai-compatible-key";

const MAX_TOKENS: u32 = 4096;
/// A text file is sent inline up to this many characters; the rest is cut.
const MAX_INLINE_CHARS: usize = 24_000;
/// The island is told about new text at most this often.
const DELTA_INTERVAL: Duration = Duration::from_millis(1000 / 15);
/// Ceilings for a streamed answer: one event line, and the whole answer.
const MAX_LINE: usize = 1024 * 1024;
const MAX_ANSWER: usize = 4 * 1024 * 1024;
/// Ollama and LM Studio ignore the key, but some clients insist on sending one.
const NO_KEY: &str = "ollama";
/// Models that embed or rank rather than chat are left out of the list.
const NOT_CHAT: &[&str] = &["embed", "bge-", "all-minilm", "clip", "rerank"];

// ── The custom server's key ───────────────────────────────────────────────────
//
// The key is stored together with the one address it was entered for, and is
// only ever sent there. The address in the settings, or the one given to
// "Connect", can be changed from the page; the key cannot follow it. And a key
// never goes over plain http to another machine.

#[derive(Serialize, serde::Deserialize)]
struct BoundKey {
    url: String,
    key: String,
}

fn may_carry_key(url: &Url) -> bool {
    url.scheme() == "https" || net::is_loopback_url(url)
}

/// Settings → Local models: stores the key for the address typed next to it.
pub fn set_custom_key(typed_url: &str, key: &str) -> Result<(), String> {
    let url = net::normalise_server_url(typed_url)?;
    if !may_carry_key(&url) {
        return Err(t("A key is only sent over https, or to a server on this computer."));
    }
    let bound = BoundKey { url: url.as_str().trim_end_matches('/').to_string(), key: key.trim().to_string() };
    let value = serde_json::to_string(&bound).map_err(|e| e.to_string())?;
    secrets::set(CUSTOM_KEY, &value)
}

/// The key, if it was entered for exactly this address.
fn custom_key_for(url: &Url) -> Option<String> {
    let stored = secrets::get(CUSTOM_KEY)?;
    key_for(&stored, url)
}

fn key_for(stored: &str, url: &Url) -> Option<String> {
    let bound: BoundKey = serde_json::from_str(stored).ok()?;
    (may_carry_key(url) && bound.url == url.as_str().trim_end_matches('/') && !bound.key.is_empty())
        .then_some(bound.key)
}

/// A model server as the settings describe it.
pub struct Server {
    pub id: &'static str,
    pub name: &'static str,
    /// As stored: empty until the user connects it.
    pub url: String,
    pub key: Option<String>,
}

/// Ollama, LM Studio or "custom", from the settings; None for any other id.
pub fn server(settings: &Settings, id: &str) -> Option<Server> {
    let (id, name, url, key) = match id {
        "ollama" => ("ollama", "Ollama", &settings.ollama_url, None),
        "lmstudio" => ("lmstudio", "LM Studio", &settings.lmstudio_url, None),
        "custom" => {
            let key = net::normalise_server_url(&settings.custom_url).ok().and_then(|u| custom_key_for(&u));
            ("custom", crate::i18n::n_("OpenAI-compatible server"), &settings.custom_url, key)
        }
        _ => return None,
    };
    Some(Server { id, name, url: url.clone(), key })
}

/// The usual address of a server on this machine; none for "custom". Ollama's
/// own OLLAMA_HOST wins when it is set, as the Ollama CLI does.
fn usual_address(id: &str) -> Option<String> {
    match id {
        "ollama" => Some(
            std::env::var("OLLAMA_HOST")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .unwrap_or_else(|| "http://127.0.0.1:11434".into()),
        ),
        "lmstudio" => Some("http://127.0.0.1:1234".into()),
        _ => None,
    }
}

fn bearer(key: Option<&str>) -> String {
    format!("Bearer {}", key.filter(|k| !k.is_empty()).unwrap_or(NO_KEY))
}

fn unreachable(url: &Url) -> String {
    tf("Cannot reach {url}. Is the server running?", &[("url", url.as_str().trim_end_matches('/'))])
}

fn base_url(server: &Server) -> Result<Url, String> {
    if server.url.trim().is_empty() {
        return Err(tf("Connect {name} in Settings → Local models first.", &[("name", &t(server.name))]));
    }
    net::normalise_server_url(&server.url)
}

/// What the "Connect" button reports: the address as it will be stored, the
/// chat models the server has, and whether the address is this machine.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Connected {
    pub url: String,
    pub models: Vec<String>,
    pub loopback: bool,
}

/// Settings → Local models → Connect: does the server answer, and which models
/// does it have? An empty address means the usual one on this machine.
pub async fn connect(id: &str, typed: &str) -> Result<Connected, String> {
    let raw = if typed.trim().is_empty() { usual_address(id).unwrap_or_default() } else { typed.to_string() };
    let url = net::normalise_server_url(&raw)?;
    let key = if id == "custom" { custom_key_for(&url) } else { None };
    let models = list(&url, key.as_deref()).await?;
    Ok(Connected {
        url: url.as_str().trim_end_matches('/').to_string(),
        models,
        loopback: net::is_loopback_url(&url),
    })
}

/// The models of a connected server, for the picker in the chat view.
pub async fn models(server: &Server) -> Result<Vec<ModelInfo>, String> {
    let url = base_url(server)?;
    let models = list(&url, server.key.as_deref()).await?;
    if models.is_empty() {
        return Err(tf("No models yet. Download one in {name} first.", &[("name", &t(server.name))]));
    }
    Ok(models.into_iter().map(|id| ModelInfo { label: id.clone(), id }).collect())
}

/// `GET /v1/models`, chat models only, or why the server can't be reached.
async fn list(base: &Url, key: Option<&str>) -> Result<Vec<String>, String> {
    let response = net::client(base, Duration::from_secs(5))?
        .get(net::join(base, "v1/models"))
        .header("Authorization", bearer(key))
        .send()
        .await
        .map_err(|_| unreachable(base))?;
    if matches!(response.status().as_u16(), 401 | 403) {
        return Err(t("The server refused the key. Check it, then connect again."));
    }
    if !response.status().is_success() {
        return Err(unreachable(base));
    }
    let bytes = net::read_capped(response, net::MAX_BODY).await?;
    let body: Value = serde_json::from_slice(&bytes).map_err(|_| unreachable(base))?;
    parse_models(&body).ok_or_else(|| unreachable(base))
}

fn parse_models(body: &Value) -> Option<Vec<String>> {
    let items = body.get("data")?.as_array()?;
    Some(
        items
            .iter()
            .filter_map(|m| m.get("id").and_then(Value::as_str))
            .filter(|id| !NOT_CHAT.iter().any(|n| id.to_lowercase().contains(n)))
            .map(str::to_string)
            .collect(),
    )
}

// ── Messages ──────────────────────────────────────────────────────────────────

/// What a dropped file adds to the first message: text inline (cut), anything
/// else by name only.
fn file_note(name: &str, path: &str) -> String {
    let ext = std::path::Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    let binary = matches!(ext.as_str(), "pdf" | "jpg" | "jpeg" | "png" | "gif" | "webp");
    // Read no more than the inline limit can use (4 bytes per character at most).
    let text = if binary { None } else { read_prefix(path, MAX_INLINE_CHARS * 4) };
    match text {
        Some(text) if !text.is_empty() => {
            let mut body: String = text.chars().take(MAX_INLINE_CHARS).collect();
            if body.len() < text.len() {
                body.push_str("\n[truncated]");
            }
            format!("File: {name}\nFile contents:\n{body}")
        }
        _ => format!("File: {name}"),
    }
}

/// The first `limit` bytes of a file as UTF-8 text (a character cut in half at
/// the end is dropped), or None for a file that is not text.
fn read_prefix(path: &str, limit: usize) -> Option<String> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(limit as u64).read_to_end(&mut bytes).ok()?;
    match String::from_utf8(bytes) {
        Ok(text) => Some(text),
        Err(e) if e.utf8_error().error_len().is_none() => {
            let valid = e.utf8_error().valid_up_to();
            let mut bytes = e.into_bytes();
            bytes.truncate(valid);
            String::from_utf8(bytes).ok()
        }
        Err(_) => None,
    }
}

/// The question with its context in front of it. The chat's tool loop
/// (chat.rs) builds its first message with this too.
pub(crate) fn user_text(first: bool, context: Option<&ChatContext>, query: &str) -> String {
    match context.filter(|_| first) {
        Some(ChatContext::File { name, path }) => format!("{}\n\n{query}", file_note(name, path)),
        Some(ChatContext::Window { app_name, title, url }) => {
            format!("{}\n\n{query}", chat::window_line(app_name, title, url.as_deref()))
        }
        None => query.to_string(),
    }
}

fn request_body(model: &str, system: &str, history: &[Value], user: &Value) -> Value {
    let mut messages = vec![json!({ "role": "system", "content": system })];
    messages.extend(history.iter().cloned());
    messages.push(user.clone());
    json!({ "model": model, "messages": messages, "stream": true, "max_tokens": MAX_TOKENS })
}

/// One question with a system prompt of its own, no conversation and nothing
/// shown: for work the user never sees, like reading back what they said to
/// find what is worth remembering (memory.rs).
///
/// Deliberately not `send`: that one carries Plume's whole prompt, the user's
/// instructions and the memory itself, which is exactly the noise a small
/// model loses a side instruction in.
pub async fn ask(server: &Server, model: &str, system: &str, question: &str) -> Result<String, String> {
    let base = base_url(server)?;
    if model.is_empty() {
        return Err(t("Pick a model above the chat box first."));
    }
    let user = json!({ "role": "user", "content": question });
    let body = request_body(model, system, &[], &user);
    Ok(stream(&base, server.key.as_deref(), model, &body, |_| {}).await?.text)
}

/// One chat turn with a model server; the island gets the streamed text as `chat-delta` events.
pub async fn send(
    app: &AppHandle,
    chat: &Chat,
    server: &Server,
    model: &str,
    query: String,
    context: Option<ChatContext>,
) -> Result<ChatReply, String> {
    send_with(chat, server, model, query, context, |visible| {
        let _ = app.emit_to(WINDOW_LABEL, "chat-delta", visible);
    })
    .await
}

/// The same turn, with the streamed text handed to `on_delta` instead (the phone link uses this).
pub async fn send_with(
    chat: &Chat,
    server: &Server,
    model: &str,
    query: String,
    context: Option<ChatContext>,
    on_delta: impl FnMut(String),
) -> Result<ChatReply, String> {
    let base = base_url(server)?;
    if model.is_empty() {
        return Err(t("Pick a model above the chat box first."));
    }
    let turn = chat.begin(server.id);
    let user = json!({ "role": "user", "content": user_text(turn.first, context.as_ref(), &query) });
    let body = request_body(model, &chat::system_prompt(false, &query), &turn.history, &user);

    let mut on_delta = on_delta;
    let answer = match stream(&base, server.key.as_deref(), model, &body, &mut on_delta).await {
        Ok(answer) => answer.text,
        // The server was not there. If it is Ollama on this computer and the
        // user simply had not started it, start it and ask once more rather
        // than handing them an address and a question mark.
        Err(first) => {
            if !wake(server, &base) {
                return Err(first);
            }
            stream(&base, server.key.as_deref(), model, &body, &mut on_delta).await?.text
        }
    };
    if answer.is_empty() {
        return Err(t("No response text."));
    }
    let plain = chat::plain_question(turn.first, context.as_ref(), &query);
    chat.commit(&turn, user, json!({ "role": "assistant", "content": answer }), &plain, &answer);
    Ok(ChatReply::text(answer))
}

// ── One turn with tools: « OK Wings » and the chat ────────────────────────────

/// One turn of a conversation with tools, answered in Anthropic's shape — the
/// voice's (voice/brain.rs) and the chat's (chat.rs) alike. The translation is
/// openai_compat's: a model server speaks the same chat-completions API, so
/// the quirks live in one place and only the transport differs here — this
/// address, this server's bearer, this server's error words.
///
/// Streamed, like an ordinary turn: the text goes out through `on_delta` as it
/// comes, so the chat still shows a small model writing, and the tool calls
/// are put back together from their fragments before anything is run. The
/// voice passes a `on_delta` that does nothing: it says the answer whole.
pub async fn tool_turn(
    server: &Server,
    model: &str,
    system: &str,
    messages: &[Value],
    tools: &[Value],
    max_tokens: u32,
    on_delta: impl FnMut(String),
) -> Result<Value, String> {
    let base = base_url(server)?;
    if model.is_empty() {
        return Err(t("Pick a model above the chat box first."));
    }
    let mut body = json!({
        "model": model,
        "messages": crate::openai_compat::messages_for_openai(system, messages),
        "stream": true,
        "max_tokens": max_tokens,
    });
    // No tools at all rather than an empty list: a server that validates the
    // field refuses `"tools": []`, and the last round of the chat's loop asks
    // for an answer with no tools on purpose (chat.rs).
    let offered = crate::openai_compat::tools_for_openai(tools);
    if !offered.is_empty() {
        body["tools"] = json!(offered);
    }
    let mut on_delta = on_delta;
    let answer = match stream(&base, server.key.as_deref(), model, &body, &mut on_delta).await {
        Ok(answer) => answer,
        // The same second chance an ordinary turn gets: Ollama not started yet
        // is not a model refusing the tools, and without this the first
        // question after a reboot would quietly lose them.
        Err(first) => {
            if !wake(server, &base) {
                return Err(first);
            }
            stream(&base, server.key.as_deref(), model, &body, &mut on_delta).await?
        }
    };
    Ok(crate::openai_compat::turn_from_openai(&answer.as_openai()))
}

// ── Streaming ─────────────────────────────────────────────────────────────────

/// What a whole answer carried: the text, and the tool calls the model asked
/// for. A turn without tools leaves `calls` empty and reads as it always did.
#[derive(Default, Debug, PartialEq)]
pub struct Streamed {
    pub text: String,
    /// OpenAI's shape, put back together from its fragments.
    pub calls: Vec<Value>,
}

impl Streamed {
    /// The same answer as one non-streamed reply, so `turn_from_openai` reads
    /// it exactly as it reads a provider that answers all at once.
    fn as_openai(&self) -> Value {
        json!({ "choices": [{ "message": { "content": self.text, "tool_calls": self.calls } }] })
    }
}

/// What one server-sent event line carries. Anything else — other lines,
/// `[DONE]`, a delta with neither content nor a call, such as a reasoning-only
/// one — is None.
#[derive(Debug, PartialEq)]
enum Event {
    Text(String),
    /// Tool call fragments, each with the index of the call it belongs to.
    Calls(Vec<Value>),
    Fail(String),
}

fn parse_sse_line(line: &str) -> Option<Event> {
    let payload = line.strip_prefix("data:")?.trim_start();
    if payload == "[DONE]" {
        return None;
    }
    let json: Value = serde_json::from_str(payload).ok()?;
    if let Some(msg) = json.pointer("/error/message").and_then(Value::as_str) {
        return Some(Event::Fail(msg.to_string()));
    }
    let delta = json.pointer("/choices/0/delta")?;
    if let Some(text) = delta.get("content").and_then(Value::as_str).filter(|t| !t.is_empty()) {
        return Some(Event::Text(text.to_string()));
    }
    let calls = delta.get("tool_calls")?.as_array()?;
    (!calls.is_empty()).then(|| Event::Calls(calls.clone()))
}

/// Puts a streamed tool call back together.
///
/// A call arrives in pieces: the index first with its id and name, then the
/// arguments a few characters at a time, which is why a half-parsed call can
/// never be run. The index — not the order the fragments arrive in — says
/// which call a piece belongs to, because a model asking for two tools at once
/// interleaves them.
fn merge_calls(calls: &mut Vec<Value>, fragments: &[Value]) {
    for fragment in fragments {
        let at = fragment["index"].as_u64().unwrap_or(0) as usize;
        while calls.len() <= at {
            calls.push(json!({ "id": "", "type": "function", "function": { "name": "", "arguments": "" } }));
        }
        let call = &mut calls[at];
        if let Some(id) = fragment["id"].as_str().filter(|v| !v.is_empty()) {
            call["id"] = json!(id);
        }
        if let Some(name) = fragment.pointer("/function/name").and_then(Value::as_str).filter(|v| !v.is_empty()) {
            call["function"]["name"] = json!(name);
        }
        if let Some(part) = fragment.pointer("/function/arguments").and_then(Value::as_str) {
            let mut args = call["function"]["arguments"].as_str().unwrap_or("").to_string();
            args.push_str(part);
            call["function"]["arguments"] = json!(args);
        }
    }
}

/// Removes finished `<think>…</think>` blocks (reasoning models such as DeepSeek-R1).
fn filter_thinking_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<think>") {
        let Some(len) = rest[start..].find("</think>") else { break };
        out.push_str(&rest[..start]);
        rest = &rest[start + len + "</think>".len()..];
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// For the text shown while streaming: finished blocks go, and so does
/// everything after a block that has not been closed yet.
fn progressive_filter(text: &str) -> String {
    let cleaned = filter_thinking_blocks(text);
    // Stop at whichever comes first: a thinking block still being written, or
    // a memory marker, which the user never sees at all (memory.rs). Without
    // this the marker would show for a moment and then be taken back.
    let cut = [cleaned.find("<think>"), cleaned.find(crate::memory::MARKER_START)]
        .into_iter()
        .flatten()
        .min();
    match cut {
        Some(at) => cleaned[..at].trim().to_string(),
        None => cleaned,
    }
}

/// Posts the request and reads the event stream. `on_delta` gets the visible
/// text at most 15 times a second, and once more at the end; the result is the
/// whole answer without its thinking, and whatever tools it asked for.
async fn stream(
    base: &Url,
    key: Option<&str>,
    model: &str,
    body: &Value,
    mut on_delta: impl FnMut(String),
) -> Result<Streamed, String> {
    let mut reply = net::client(base, Duration::from_secs(300))?
        .post(net::join(base, "v1/chat/completions"))
        .header("Authorization", bearer(key))
        .json(body)
        .send()
        .await
        .map_err(|_| unreachable(base))?;

    let status = reply.status();
    if status.as_u16() == 404 {
        return Err(tf("{model} isn't installed. Pick another model above the chat box.", &[("model", model)]));
    }
    if !status.is_success() {
        let body = net::read_capped(reply, net::MAX_ERROR_BODY).await.unwrap_or_default();
        let detail = net::error_detail(&body);
        return Err(if detail.is_empty() { format!("HTTP {}", status.as_u16()) } else { detail });
    }

    let mut accumulated = String::new();
    let mut calls: Vec<Value> = Vec::new();
    let mut pending = Vec::<u8>::new();
    let mut last = Instant::now().checked_sub(DELTA_INTERVAL).unwrap_or_else(Instant::now);
    while let Some(chunk) = reply.chunk().await.map_err(|_| unreachable(base))? {
        pending.extend_from_slice(&chunk);
        // Whole lines only: a chunk may end in the middle of one, or of a character.
        while let Some(end) = pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = pending.drain(..=end).collect();
            let line = String::from_utf8_lossy(&line);
            match parse_sse_line(line.trim_end()) {
                Some(Event::Text(delta)) => accumulated.push_str(&delta),
                Some(Event::Calls(fragments)) => merge_calls(&mut calls, &fragments),
                Some(Event::Fail(message)) => return Err(message),
                None => {}
            }
        }
        if pending.len() > MAX_LINE || accumulated.len() > MAX_ANSWER {
            return Err(t("The server's answer is too large."));
        }
        if last.elapsed() >= DELTA_INTERVAL {
            last = Instant::now();
            on_delta(progressive_filter(&accumulated));
        }
    }
    // A last line without its newline.
    match parse_sse_line(String::from_utf8_lossy(&pending).trim_end()) {
        Some(Event::Text(delta)) => accumulated.push_str(&delta),
        Some(Event::Calls(fragments)) => merge_calls(&mut calls, &fragments),
        _ => {}
    }
    // The last state always goes out, whatever the throttle skipped.
    on_delta(progressive_filter(&accumulated));
    Ok(Streamed { text: filter_thinking_blocks(&accumulated), calls })
}

// ── Starting Ollama when it is not running ────────────────────────────────────

/// Where Ollama installs itself on Windows, when it is not on the PATH.
#[cfg(windows)]
const OLLAMA_FALLBACK: &str = r"AppData\Local\Programs\Ollama\ollama.exe";

/// How long to give `ollama serve` to answer, and how often to ask.
const WAKE_STEP: Duration = Duration::from_millis(300);
const WAKE_TRIES: usize = 40;

/// Starts Ollama, when that is what failed and starting it is the right thing
/// to do. True only when it was not answering, was started here, and answers
/// now — so the turn is worth asking again.
///
/// Only Ollama, and only on this computer: another address is someone else's
/// server, and LM Studio has no command to start it with. Nothing is stopped
/// when hi-wings quits either: Ollama is the user's own program, not ours
/// (unlike the WhatsApp gateway, which hi-wings installs itself).
fn wake(server: &Server, base: &Url) -> bool {
    if server.id != "ollama" || !is_this_computer(base) {
        return false;
    }
    let mut cmd = match ollama_command() {
        Some(cmd) => cmd,
        None => {
            crate::log::line("ollama: not installed, or not where hi-wings looks");
            return false;
        }
    };
    cmd.arg("serve").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    crate::platform::no_console(&mut cmd);
    match cmd.spawn() {
        Ok(child) => crate::log::line(format!("ollama: started it (pid {})", child.id())),
        Err(err) => {
            crate::log::line(format!("ollama: could not start it: {err}"));
            return false;
        }
    }
    for _ in 0..WAKE_TRIES {
        std::thread::sleep(WAKE_STEP);
        if answers(base) {
            return true;
        }
    }
    crate::log::line("ollama: started but still not answering");
    false
}

/// Ollama from the PATH, or from where it installs itself.
fn ollama_command() -> Option<Command> {
    #[cfg(windows)]
    {
        let fallback = crate::platform::home_dir().join(OLLAMA_FALLBACK);
        if fallback.is_file() {
            return Some(Command::new(fallback));
        }
    }
    Some(Command::new("ollama"))
}

/// Loopback only: an address elsewhere is a server hi-wings has no business
/// starting, and could not start anyway.
fn is_this_computer(base: &Url) -> bool {
    let host = base.host_str().unwrap_or("").trim_start_matches('[').trim_end_matches(']');
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

/// One quick knock on the door, blocking: `wake` runs off the async runtime.
fn answers(base: &Url) -> bool {
    let Ok(url) = base.join("api/tags") else { return false };
    std::net::TcpStream::connect_timeout(
        &match (url.host_str().unwrap_or("127.0.0.1"), url.port_or_known_default().unwrap_or(11434))
            .to_socket_addrs()
        {
            Ok(mut addrs) => match addrs.next() {
                Some(addr) => addr,
                None => return false,
            },
            Err(_) => return false,
        },
        Duration::from_millis(400),
    )
    .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Not named `server`: the module already has one, and shadowing it here
    /// would break every other test in this file.
    fn a_server(id: &'static str, url: &str) -> Server {
        Server { id, name: id, url: url.into(), key: None }
    }

    /// hi-wings starts Ollama on this computer and nothing else, ever. A URL
    /// somewhere else is another person's server; LM Studio and a custom
    /// server have no command to start them with.
    #[test]
    fn only_ollama_on_this_computer_is_ever_started() {
        for url in ["http://127.0.0.1:11434", "http://localhost:11434", "http://[::1]:11434"] {
            assert!(is_this_computer(&Url::parse(url).unwrap()), "{url}");
        }
        for url in ["http://192.168.1.20:11434", "https://ollama.example.com", "http://ollama.local:11434"] {
            assert!(!is_this_computer(&Url::parse(url).unwrap()), "{url}");
        }
        // The id decides as much as the address does.
        let elsewhere = Url::parse("http://192.168.1.20:11434").unwrap();
        assert!(!wake(&a_server("ollama", "http://192.168.1.20:11434"), &elsewhere));
        let here = Url::parse("http://127.0.0.1:1234").unwrap();
        assert!(!wake(&a_server("lmstudio", "http://127.0.0.1:1234"), &here));
        assert!(!wake(&a_server("custom", "http://127.0.0.1:8080"), &here));
    }

    #[test]
    fn nothing_answers_on_a_port_with_no_server() {
        // Port 1 needs root everywhere and is never a model server.
        assert!(!answers(&Url::parse("http://127.0.0.1:1").unwrap()));
    }
    use crate::net::tests::serve_once;

    fn block_on<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(f)
    }

    fn url(s: &str) -> Url {
        net::normalise_server_url(s).unwrap()
    }

    #[test]
    fn only_content_deltas_are_taken_from_the_event_stream() {
        let line = r#"data: {"choices":[{"delta":{"content":"Hel"}}]}"#;
        assert_eq!(parse_sse_line(line), Some(Event::Text("Hel".into())));
        let line = r#"data:{"choices":[{"delta":{"content":"lo"}}]}"#;
        assert_eq!(parse_sse_line(line), Some(Event::Text("lo".into())));
        assert_eq!(parse_sse_line("data: [DONE]"), None);
        assert_eq!(parse_sse_line(""), None);
        assert_eq!(parse_sse_line(": keep-alive"), None);
        assert_eq!(parse_sse_line(r#"data: {"choices":[{"delta":{"role":"assistant"}}]}"#), None);
        assert_eq!(parse_sse_line(r#"data: {"choices":[{"delta":{"content":null,"reasoning_content":"x"}}]}"#), None);
        assert_eq!(parse_sse_line("data: not json"), None);
        assert_eq!(parse_sse_line(r#"data: {"error":{"message":"out of memory"}}"#), Some(Event::Fail("out of memory".into())));
        // A tool call rides in the same stream, in its own field.
        let line = r#"data: {"choices":[{"delta":{"content":"","tool_calls":[{"index":0,"id":"c1"}]}}]}"#;
        assert_eq!(parse_sse_line(line), Some(Event::Calls(vec![json!({"index":0,"id":"c1"})])));
        assert_eq!(parse_sse_line(r#"data: {"choices":[{"delta":{"tool_calls":[]}}]}"#), None);
    }

    /// The fragments of a streamed tool call, back together. Half a call can
    /// never be run, and two tools asked for at once arrive interleaved: the
    /// index, not the order, says which call a piece belongs to.
    #[test]
    fn a_streamed_tool_call_is_put_back_together_from_its_fragments() {
        let mut calls = Vec::new();
        merge_calls(&mut calls, &[json!({"index":0,"id":"c1","function":{"name":"open_app","arguments":""}})]);
        merge_calls(&mut calls, &[json!({"index":0,"function":{"arguments":"{\"name\":"}})]);
        // A second tool starts before the first one's arguments are finished.
        merge_calls(&mut calls, &[json!({"index":1,"id":"c2","function":{"name":"pills","arguments":"{}"}})]);
        merge_calls(&mut calls, &[json!({"index":0,"function":{"arguments":"\"Firefox\"}"}})]);
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["id"], "c1");
        assert_eq!(calls[0]["function"]["name"], "open_app");
        assert_eq!(calls[0]["function"]["arguments"], r#"{"name":"Firefox"}"#);
        assert_eq!(calls[1]["function"]["name"], "pills");

        // And read back as a turn, the arguments are a tool_use's input again.
        let turn = crate::openai_compat::turn_from_openai(
            &Streamed { text: "One moment.".into(), calls }.as_openai(),
        );
        assert_eq!(turn["stop_reason"], "tool_use");
        let content = turn["content"].as_array().unwrap();
        assert_eq!(content[0], json!({"type":"text","text":"One moment."}));
        assert_eq!(content[1]["name"], "open_app");
        assert_eq!(content[1]["input"], json!({"name":"Firefox"}));
        // No call at all: an ordinary answer, and no tool_use block.
        let plain = crate::openai_compat::turn_from_openai(&Streamed { text: "Hi.".into(), calls: Vec::new() }.as_openai());
        assert_eq!(plain["stop_reason"], "end_turn");
        assert_eq!(plain["content"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn finished_thinking_blocks_go_and_an_open_one_hides_what_follows() {
        assert_eq!(filter_thinking_blocks("<think>hmm</think>\n\nThe answer."), "The answer.");
        assert_eq!(filter_thinking_blocks("a<think>x</think>b<think>y</think>c"), "abc");
        assert_eq!(filter_thinking_blocks("plain"), "plain");
        // Streaming: nothing of an unfinished block shows.
        assert_eq!(progressive_filter("Sure. <think>let me think"), "Sure.");
        assert_eq!(progressive_filter("<think>still thinking"), "");
        assert_eq!(progressive_filter("<think>done</think>Visible <think>again"), "Visible");
        // A tag that is only half written is not a block yet.
        assert_eq!(progressive_filter("text <thi"), "text <thi");
        // A memory marker is never shown, not even while it is being written.
        assert_eq!(progressive_filter("Bonjour David.

[[remember: he"), "Bonjour David.");
        assert_eq!(progressive_filter("Done.
[[remember: a fact]]"), "Done.");
        assert_eq!(progressive_filter("See [the docs](x) for that."), "See [the docs](x) for that.");
    }

    #[test]
    fn the_request_streams_with_system_history_and_the_new_turn() {
        let history = vec![json!({"role":"user","content":"a"}), json!({"role":"assistant","content":"b"})];
        let body = request_body("llama3.2", "sys", &history, &json!({"role":"user","content":"c"}));
        assert_eq!(body["stream"], true);
        assert_eq!(body["model"], "llama3.2");
        assert_eq!(body["messages"].as_array().unwrap().len(), 4);
        assert_eq!(body["messages"][0]["role"], "system");
    }

    #[test]
    fn a_key_is_sent_as_the_bearer_and_without_one_the_placeholder_is() {
        assert_eq!(bearer(Some("sk-abc")), "Bearer sk-abc");
        assert_eq!(bearer(Some("")), "Bearer ollama");
        assert_eq!(bearer(None), "Bearer ollama");
    }

    #[test]
    fn a_server_that_is_not_connected_says_so() {
        let s = Settings::default();
        let ollama = server(&s, "ollama").unwrap();
        assert_eq!(base_url(&ollama).unwrap_err(), "Connect Ollama in Settings → Local models first.");
        assert!(server(&s, "openai").is_none());
        assert_eq!(usual_address("lmstudio").as_deref(), Some("http://127.0.0.1:1234"));
        assert_eq!(usual_address("custom"), None);
    }

    #[test]
    fn the_model_list_leaves_out_embedding_models_and_says_when_nothing_answers() {
        let body = br#"{"data":[{"id":"llama3.2"},{"id":"nomic-embed-text"},{"id":"BGE-large"},{"id":"qwen2.5-coder"}]}"#;
        let u = serve_once("200 OK", &format!("Content-Length: {}\r\n", body.len()), body.to_vec());
        assert_eq!(block_on(list(&url(&u), None)).unwrap(), vec!["llama3.2", "qwen2.5-coder"]);

        let u = serve_once("500 Internal Server Error", "Content-Length: 2\r\n", b"{}".to_vec());
        assert!(block_on(list(&url(&u), None)).unwrap_err().starts_with("Cannot reach"));
        let u = serve_once("200 OK", "Content-Length: 8\r\n", b"not json".to_vec());
        assert!(block_on(list(&url(&u), None)).unwrap_err().starts_with("Cannot reach"));
        assert!(block_on(list(&url("http://127.0.0.1:1"), None)).unwrap_err().starts_with("Cannot reach"));
        let u = serve_once("401 Unauthorized", "Content-Length: 2\r\n", b"{}".to_vec());
        assert!(block_on(list(&url(&u), Some("bad"))).unwrap_err().contains("refused the key"));
    }

    #[test]
    fn connect_cleans_a_pasted_address_and_reports_whether_it_is_this_machine() {
        let body = br#"{"data":[{"id":"m"}]}"#;
        let u = serve_once("200 OK", &format!("Content-Length: {}\r\n", body.len()), body.to_vec());
        let c = block_on(connect("lmstudio", &format!("{u}/v1/"))).unwrap();
        assert_eq!(c.url, u);
        assert_eq!(c.models, vec!["m"]);
        assert!(c.loopback);
        assert_eq!(block_on(connect("custom", " ")).unwrap_err(), "Enter the server address first.");
        assert!(block_on(connect("custom", "file:///etc")).is_err());
    }

    #[test]
    fn the_stream_is_read_line_by_line_and_thinking_stays_hidden() {
        let events = [
            r#"{"choices":[{"delta":{"content":"<think>\nstep "}}]}"#,
            r#"{"choices":[{"delta":{"content":"one\n</think>"}}]}"#,
            r#"{"choices":[{"delta":{"content":null,"reasoning_content":"internal"}}]}"#,
            r###"{"choices":[{"delta":{"content":"## Answer\n\n"}}]}"###,
            r#"{"choices":[{"delta":{"content":"- **item 1**\n"}}]}"#,
            r#"{"choices":[{"delta":{"content":"```python\nprint('hello')\n```"}}]}"#,
        ];
        let mut body = String::new();
        for e in events {
            body.push_str(&format!("data: {e}\n\n"));
        }
        body.push_str("data: [DONE]\n\n");
        let u = serve_once("200 OK", "Content-Type: text/event-stream\r\n", body.into_bytes());
        let mut seen = Vec::new();
        let answer = block_on(stream(&url(&u), None, "m", &json!({}), |v| seen.push(v))).unwrap().text;
        assert_eq!(answer, "## Answer\n\n- **item 1**\n```python\nprint('hello')\n```");
        assert_eq!(seen.last().unwrap(), &answer);
        assert!(seen.iter().all(|v| !v.contains("step") && !v.contains("internal")));
    }

    #[test]
    fn stream_errors_say_what_happened() {
        let u = serve_once("404 Not Found", "Content-Length: 2\r\n", b"{}".to_vec());
        let err = block_on(stream(&url(&u), None, "unknown-model", &json!({}), |_| {})).unwrap_err();
        assert_eq!(err, "unknown-model isn't installed. Pick another model above the chat box.");
        let body = br#"{"error":{"message":"context too long"}}"#;
        let u = serve_once("400 Bad Request", &format!("Content-Length: {}\r\n", body.len()), body.to_vec());
        assert_eq!(block_on(stream(&url(&u), None, "m", &json!({}), |_| {})).unwrap_err(), "context too long");
        let u = serve_once("200 OK", "", b"data: {\"error\":{\"message\":\"crashed\"}}\n".to_vec());
        assert_eq!(block_on(stream(&url(&u), None, "m", &json!({}), |_| {})).unwrap_err(), "crashed");
    }

    #[test]
    fn an_endless_line_is_cut_off() {
        let u = serve_once("200 OK", "", vec![b'x'; MAX_LINE + 10]);
        let err = block_on(stream(&url(&u), None, "m", &json!({}), |_| {})).unwrap_err();
        assert_eq!(err, "The server's answer is too large.");
    }

    #[test]
    fn text_files_go_inline_cut_and_everything_else_by_name() {
        let dir = std::env::temp_dir().join(format!("hiwings-local-chat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let txt = dir.join("notes.txt");
        std::fs::write(&txt, "é".repeat(MAX_INLINE_CHARS + 500)).unwrap();
        let note = file_note("notes.txt", txt.to_str().unwrap());
        let body = note.strip_prefix("File: notes.txt\nFile contents:\n").expect("inline text");
        let body = body.strip_suffix("\n[truncated]").expect("marked as cut");
        assert_eq!(body.chars().count(), MAX_INLINE_CHARS);

        let small = dir.join("small.md");
        std::fs::write(&small, "# hi").unwrap();
        assert_eq!(file_note("small.md", small.to_str().unwrap()), "File: small.md\nFile contents:\n# hi");

        let png = dir.join("pic.png");
        std::fs::write(&png, "not really a picture").unwrap();
        assert_eq!(file_note("pic.png", png.to_str().unwrap()), "File: pic.png");
        assert_eq!(file_note("gone.txt", "/no/such/file"), "File: gone.txt");
        let bin = dir.join("blob.bin");
        std::fs::write(&bin, [0xff, 0xfe, 0x00, 0x80]).unwrap();
        assert_eq!(file_note("blob.bin", bin.to_str().unwrap()), "File: blob.bin");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_custom_key_only_goes_to_the_address_it_was_entered_for() {
        let url = |u: &str| net::normalise_server_url(u).unwrap();
        let stored = serde_json::to_string(&BoundKey { url: "https://llm.example.com".into(), key: "sk-1".into() }).unwrap();
        assert_eq!(key_for(&stored, &url("https://llm.example.com")).as_deref(), Some("sk-1"));
        assert_eq!(key_for(&stored, &url("https://attacker.example")), None);
        assert_eq!(key_for(&stored, &url("http://llm.example.com")), None);
        // A plain string (the page can write one through secret_set) binds nothing.
        assert_eq!(key_for("sk-raw", &url("https://llm.example.com")), None);
        let local = serde_json::to_string(&BoundKey { url: "http://127.0.0.1:8080".into(), key: "k".into() }).unwrap();
        assert_eq!(key_for(&local, &url("http://127.0.0.1:8080")).as_deref(), Some("k"));
        assert!(!may_carry_key(&url("http://192.168.1.20:8080")));
    }
}
