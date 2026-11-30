// « OK Wings »'s brain: Claude with the user's key and hi-wings's tools —
// pills, music, the user's own data, opening an app, preparing an email (the
// mail app opens with it filled in; the user sends it) and Anthropic's web
// search. The conversation lives in memory only and is forgotten 90 s after
// the last turn. Port of ClaudeVoiceBrain.swift.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

const FAST_MODEL: &str = "claude-haiku-4-5";
const FORGET_AFTER: Duration = Duration::from_secs(90);

pub struct Brain {
    messages: Vec<Value>,
    last: Instant,
}

impl Default for Brain {
    fn default() -> Self {
        Self { messages: Vec::new(), last: Instant::now() }
    }
}

pub struct Reply {
    pub text: String,
    pub acted: bool,
    /// Why there is no answer, in the words of whoever refused — each provider's
    /// module already phrases and translates its own failure. Empty when the
    /// turn went through. Without this the island could only offer one guess,
    /// and that guess named Claude whatever had actually answered.
    pub trouble: String,
}

fn tools() -> Vec<Value> {
    vec![
        json!({
            "name": "pills",
            "description": "Add, remove, set as main or list the pills shown in the island at the top of the screen. At most 4 pills besides the main one: remove one first if needed.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["add", "remove", "set_main", "list"] },
                    "names": { "type": "array", "items": { "type": "string" }, "description": "Pill names as listed (e.g. Stripe, GitHub, Cursor). Empty for list." }
                },
                "required": ["action"]
            }
        }),
        json!({
            "name": "music",
            "description": "Control Spotify: play or pause, next, previous, set the volume, or search a song, an artist or a playlist in Spotify.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "action": { "type": "string", "enum": ["play_pause", "next", "previous", "set_volume", "search"] },
                    "query": { "type": "string", "description": "What to search, for search." },
                    "volume": { "type": "integer", "description": "0-100 for set_volume." }
                },
                "required": ["action"]
            }
        }),
        json!({
            "name": "service_info",
            "description": "Read the user's real data that hi-wings already has, as JSON: the active pills, the agent sessions (Claude Code, Codex…) and what they are doing, Claude or Codex plan usage, Spotify now playing, and the services' latest data (Stripe, GitHub, Vercel, Resend, n8n, Notion, Cal.com).",
            "input_schema": { "type": "object", "properties": {} }
        }),
        json!({
            "name": "open_app",
            "description": "Open an app on this computer by name (Firefox, VS Code, Notion, Spotify…).",
            "input_schema": { "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] }
        }),
        json!({
            "name": "prepare_email",
            "description": "Open the user's mail app with an email filled in, for them to check and send (it is never sent automatically). The recipient must be an email address.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "recipient": { "type": "string", "description": "An email address." },
                    "subject": { "type": "string" },
                    "body": { "type": "string", "description": "The full email text, written for the user." }
                },
                "required": ["recipient", "subject", "body"]
            }
        }),
        json!({ "type": "web_search_20250305", "name": "web_search", "max_uses": 3 }),
    ]
}

fn system_prompt(pills: &str) -> String {
    let t = crate::platform::local_time();
    let os = if cfg!(windows) { "Windows" } else { "Linux" };
    format!(
        "You are Plume, a voice assistant living at the top of the screen of the user's {os} computer, a bit like Jarvis: \
quick, warm, a little playful. It is {:04}-{:02}-{:02} {:02}:{:02}.\n\
Everything you write is read aloud: answer in the language the user spoke, in one or two short sentences, \
no markdown, no lists, no emojis, no links.\n\
Act with the tools instead of describing: pills, music, service_info for the user's own data, open_app, \
prepare_email, and web_search for anything current (weather, news, scores, prices, facts you are not sure of). \
Never invent the user's data.\n\
Email: gather the recipient's address, the subject and what to say (write the text yourself from what the user \
wants to say, in the language they used), asking for what is missing one short question at a time, then call \
prepare_email. The email is never sent by you: the user checks it in their mail app and sends it.\n\
When you need an answer from the user, end with one short question. Otherwise never end with a question.\n\
Pills: {pills}",
        t.year, t.month, t.day, t.hour, t.minute
    )
}

/// Says in the log who answers, the first time and whenever it changes.
///
/// Not knowing which endpoint a turn went to is what made a week of 401s
/// unreadable: the field said Claude, the requests went to Anthropic, and the
/// key belonged to OpenRouter. One line settles it for good.
fn log_provider(name: &str) {
    static LAST: Mutex<String> = Mutex::new(String::new());
    let mut last = LAST.lock().unwrap();
    if *last != name {
        crate::log::line(format!("voice: answers come from {name}"));
        *last = name.to_string();
    }
}

/// Who answers one voice turn: whoever the user picked for the chat, so there
/// is one choice to make and one place to make it.
enum Backend {
    Claude,
    /// OpenAI, Google AI, OpenRouter.
    Cloud(&'static crate::openai_compat::Provider),
    /// Ollama, LM Studio, or any OpenAI-compatible server the user runs — free,
    /// offline, and no key at all.
    Local(crate::local_chat::Server),
}

impl Backend {
    fn of(settings: &crate::settings::Settings) -> Self {
        let id = settings.chat_provider.as_str();
        if let Some(p) = crate::openai_compat::provider(id) {
            return Self::Cloud(p);
        }
        if let Some(s) = crate::local_chat::server(settings, id) {
            return Self::Local(s);
        }
        Self::Claude
    }

    fn name(&self) -> &str {
        match self {
            Self::Claude => "Claude",
            Self::Cloud(p) => p.name,
            Self::Local(s) => s.name,
        }
    }
}

/// One turn, from whichever backend answers — all three speak Anthropic's shape
/// by the time the answer gets back here.
async fn one_turn(
    backend: &Backend,
    model: &str,
    system: &str,
    messages: &[Value],
    tools: &[Value],
) -> Result<Value, String> {
    match backend {
        Backend::Claude => crate::claude::voice_turn(model, system, messages, tools).await,
        Backend::Cloud(p) => crate::openai_compat::voice_turn(p, model, system, messages, tools).await,
        Backend::Local(s) => crate::local_chat::voice_turn(s, model, system, messages, tools).await,
    }
}

impl Brain {
    pub fn respond(&mut self, app: &AppHandle, transcript: &str) -> Option<Reply> {
        if self.last.elapsed() > FORGET_AFTER {
            self.messages.clear();
        }
        self.last = Instant::now();
        self.messages.push(json!({ "role": "user", "content": transcript }));
        self.trim();
        let pills = super::ask_island(app, "pills", json!({ "action": "list" })).unwrap_or_default();
        let system = crate::chat::with_user(system_prompt(&pills), transcript);
        let tools = tools();
        // Who answers is whoever the user picked for the chat, so there is one
        // choice to make and one place to make it. Anthropic keeps claude.rs;
        // every OpenAI-compatible provider goes through openai_compat, which
        // answers in the same shape, tool calls included.
        let (backend, chat_model) = app
            .try_state::<crate::Shared>()
            .map(|s| {
                let st = s.settings.lock().unwrap();
                (Backend::of(&st), crate::chat::model_for(&st, &st.chat_provider))
            })
            .unwrap_or((Backend::Claude, String::new()));
        log_provider(backend.name());
        // On Anthropic: the cheap fast model first, the chat's as a fallback.
        // Anywhere else `claude-haiku-4-5` names nothing — another provider has
        // its own catalogue — so the configured model goes first and alone,
        // otherwise every single turn pays for a request that can only fail.
        let (first, second) = if matches!(backend, Backend::Claude) && !crate::claude::on_gateway() {
            (FAST_MODEL.to_string(), chat_model)
        } else {
            (chat_model, String::new())
        };
        let mut acted = false;
        let mut spoken = String::new();
        for _ in 0..5 {
            let turn = tauri::async_runtime::block_on(async {
                match one_turn(&backend, &first, &system, &self.messages, &tools).await {
                    Ok(v) => Ok(v),
                    Err(err) if !second.is_empty() => {
                        crate::log::line(format!("voice: {err}; the chat's model instead"));
                        one_turn(&backend, &second, &system, &self.messages, &tools).await
                    }
                    Err(err) => Err(err),
                }
            });
            let turn = match turn {
                Ok(t) => t,
                Err(err) => {
                    crate::log::line(format!("voice: turn failed: {err}"));
                    if self.messages.last().is_some_and(|m| m["content"].is_string()) {
                        self.messages.pop();
                    }
                    // Always Some now: the island needs the reason, and a tool
                    // that already ran still deserves its tick.
                    return Some(Reply { text: String::new(), acted, trouble: err });
                }
            };
            let content = turn["content"].as_array().cloned().unwrap_or_default();
            self.messages.push(json!({ "role": "assistant", "content": content.clone() }));
            let text: String = content.iter().filter(|b| b["type"] == "text").filter_map(|b| b["text"].as_str()).collect::<Vec<_>>().join(" ");
            if !text.trim().is_empty() {
                spoken = text;
            }
            let stop = turn["stop_reason"].as_str().unwrap_or("end_turn");
            if stop == "pause_turn" {
                continue;
            }
            let uses: Vec<&Value> = content.iter().filter(|b| b["type"] == "tool_use").collect();
            if stop != "tool_use" || uses.is_empty() {
                break;
            }
            let mut results = Vec::new();
            for u in uses {
                let (result, did) = super::run_tool(app, u["name"].as_str().unwrap_or(""), &u["input"]);
                acted |= did;
                results.push(json!({ "type": "tool_result", "tool_use_id": u["id"], "content": result }));
            }
            self.messages.push(json!({ "role": "user", "content": results }));
            spoken.clear();
        }
        self.repair();
        Some(Reply { text: spoken_text(&crate::memory::harvest(transcript, &spoken)), acted, trouble: String::new() })
    }

    /// Keeps the last exchanges, never cutting between a tool call and its result.
    fn trim(&mut self) {
        if self.messages.len() <= 24 {
            return;
        }
        let mut cut = self.messages.len() - 24;
        while cut < self.messages.len() && !(self.messages[cut]["role"] == "user" && self.messages[cut]["content"].is_string()) {
            cut += 1;
        }
        self.messages.drain(..cut.min(self.messages.len() - 1));
    }

    /// The API refuses a history ending on a tool call with no result after it.
    fn repair(&mut self) {
        let Some(last) = self.messages.last() else { return };
        if last["role"] != "assistant" {
            return;
        }
        let calls = last["content"].as_array().is_some_and(|c| c.iter().any(|b| b["type"] == "tool_use"));
        if calls {
            self.messages.pop();
        }
    }
}

/// What Claude wrote, ready to be said: citations and markdown left out.
pub fn spoken_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut skip = 0;
    for c in text.chars() {
        match c {
            '[' => skip += 1,
            ']' if skip > 0 => skip -= 1,
            '*' | '#' | '`' | '_' if skip == 0 => {}
            _ if skip == 0 => out.push(c),
            _ => {}
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The chat and the voice are one assistant, so they answer to one name.
    /// They did not: the chat said Plume and the voice said hi-wings, and the
    /// user's own instructions, which come last, overrode both with a third.
    /// Plume is the name — hi-wings is the app it lives in.
    #[test]
    fn the_voice_and_the_chat_give_the_same_name() {
        let voice = system_prompt("");
        assert!(voice.starts_with("You are Plume,"), "{}", &voice[..40]);
        let chat = crate::chat::system_prompt_for_tests(Some("Louis"), false);
        assert!(chat.starts_with("You are Plume,"), "{}", &chat[..40]);
    }

    #[test]
    fn markdown_and_citations_are_not_read_aloud() {
        assert_eq!(spoken_text("**Done** — Stripe [1] is in the island."), "Done — Stripe is in the island.");
        assert_eq!(spoken_text("  Il fait  20 °C à Bordeaux. "), "Il fait 20 °C à Bordeaux.");
    }

    /// The routing decision, which is the whole of the voice's provider choice.
    /// It used to be « Anthropic, always », and that is why a key belonging to
    /// OpenRouter spent a week being refused by api.anthropic.com.
    #[test]
    fn the_backend_follows_the_chat_provider() {
        let mut s = crate::settings::Settings::default();

        s.chat_provider = "openrouter".into();
        assert!(matches!(Backend::of(&s), Backend::Cloud(p) if p.id == "openrouter"));

        s.chat_provider = "ollama".into();
        s.ollama_url = "http://127.0.0.1:11434".into();
        assert!(matches!(Backend::of(&s), Backend::Local(ref srv) if srv.id == "ollama"));

        s.chat_provider = "anthropic".into();
        assert!(matches!(Backend::of(&s), Backend::Claude));

        // An id nobody knows must not quietly become a cloud provider: Claude
        // is the one backend whose failure says so plainly.
        s.chat_provider = "une-chose-inconnue".into();
        assert!(matches!(Backend::of(&s), Backend::Claude));
    }

    #[test]
    fn each_backend_says_its_own_name_for_the_log() {
        let mut s = crate::settings::Settings::default();
        s.chat_provider = "openrouter".into();
        assert_eq!(Backend::of(&s).name(), "OpenRouter");
        s.chat_provider = "ollama".into();
        s.ollama_url = "http://127.0.0.1:11434".into();
        assert_eq!(Backend::of(&s).name(), "Ollama");
        assert_eq!(Backend::Claude.name(), "Claude");
    }

    #[test]
    fn every_tool_has_a_schema() {
        for tool in tools() {
            assert!(tool["name"].is_string());
            assert!(tool.get("input_schema").is_some() || tool["type"] == "web_search_20250305");
        }
    }
}
