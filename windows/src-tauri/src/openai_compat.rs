// Cloud providers that speak the OpenAI chat completions API: OpenAI, Google AI
// (Gemini's OpenAI-compatible endpoint, as ClaudeService.swift uses it) and
// OpenRouter. One table describes them; one client talks to all three.
//
// Same contract as claude.rs: the key never leaves the credential store and
// file bytes never cross the IPC boundary.
//
// The chat sends no tools: a chat answer is read, not acted on. « OK Wings »
// does, through `voice_turn`, which translates both ways — hi-wings's tools
// into OpenAI `functions` on the way out, `tool_calls` back into Anthropic's
// content blocks on the way in. The voice brain therefore keeps one single way
// to read a turn, whichever provider answered it.

use std::time::Duration;

use reqwest::Url;
use serde_json::{json, Value};

use crate::chat::{self, Chat, ChatContext, ChatReply, ModelInfo};
use crate::i18n::{t, tf};
use crate::{net, secrets};

pub struct Provider {
    pub id: &'static str,
    pub name: &'static str,
    pub base_url: &'static str,
    /// Credential store entry of its API key.
    pub key: &'static str,
    /// Relative to `base_url`.
    pub models_path: &'static str,
    pub default_model: &'static str,
    /// Model ids containing any of these are not chat models.
    pub not_chat: &'static [&'static str],
    /// OpenAI's reasoning models refuse `max_tokens` and want
    /// `max_completion_tokens`; the compatible APIs take the older name.
    pub max_tokens_field: &'static str,
}

pub const PROVIDERS: &[Provider] = &[
    Provider {
        id: "openai",
        name: "OpenAI",
        base_url: "https://api.openai.com/v1",
        key: "openai-api-key",
        models_path: "models",
        default_model: "gpt-4o",
        not_chat: &[
            "embed", "tts", "whisper", "dall-e", "audio", "realtime", "moderat", "codex",
            "computer-use", "transcribe", "image", "sora", "babbage", "davinci", "instruct",
        ],
        max_tokens_field: "max_completion_tokens",
    },
    Provider {
        id: "google",
        name: "Google AI",
        base_url: "https://generativelanguage.googleapis.com/v1beta/openai",
        key: "google-api-key",
        models_path: "models",
        default_model: "gemini-2.0-flash",
        not_chat: &["embed", "imagen", "veo", "aqa", "tts", "audio", "live"],
        max_tokens_field: "max_tokens",
    },
    Provider {
        id: "mistral",
        name: "Mistral",
        base_url: "https://api.mistral.ai/v1",
        key: "mistral-api-key",
        models_path: "models",
        default_model: "mistral-small-latest",
        // Embeddings, OCR and the speech models are not chat models.
        not_chat: &["embed", "ocr", "moderation", "transcribe", "voxtral"],
        max_tokens_field: "max_tokens",
    },
    Provider {
        id: "groq",
        name: "Groq",
        base_url: "https://api.groq.com/openai/v1",
        key: "groq-api-key",
        models_path: "models",
        default_model: "llama-3.3-70b-versatile",
        // Groq serves speech and safety models from the same catalogue.
        not_chat: &["whisper", "tts", "guard", "embed", "orpheus", "playai"],
        max_tokens_field: "max_tokens",
    },
    Provider {
        id: "deepseek",
        name: "DeepSeek",
        base_url: "https://api.deepseek.com/v1",
        key: "deepseek-api-key",
        models_path: "models",
        default_model: "deepseek-chat",
        not_chat: &["embed"],
        max_tokens_field: "max_tokens",
    },
    Provider {
        id: "dashscope",
        name: "Qwen (DashScope)",
        // Alibaba's OpenAI-compatible mode, as the old WINGS assistant called it.
        base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1",
        key: "dashscope-api-key",
        models_path: "models",
        default_model: "qwen-plus",
        // DashScope serves images, speech and embeddings from one catalogue.
        not_chat: &["embedding", "wanx", "paraformer", "cosyvoice", "sambert", "tts", "asr", "ocr"],
        max_tokens_field: "max_tokens",
    },
    Provider {
        id: "zhipu",
        name: "Zhipu GLM",
        // What the OpenJarvis install on this machine was quietly using: its
        // `cloud` engine pointed OPENAI_BASE_URL here, with a Zhipu key that
        // looks nothing like OpenAI's. `glm-4-flash` is free and calls tools.
        base_url: "https://open.bigmodel.cn/api/paas/v4",
        key: "zhipu-api-key",
        models_path: "models",
        default_model: "glm-4-flash",
        not_chat: &["embedding", "cogview", "cogvideo", "rerank", "tts", "asr", "charglm"],
        max_tokens_field: "max_tokens",
    },
    Provider {
        id: "openrouter",
        name: "OpenRouter",
        base_url: "https://openrouter.ai/api/v1",
        key: "openrouter-api-key",
        models_path: "models",
        // Never "openrouter/auto": it routes to a paid model, and an account
        // that never bought credit is refused with 402 after a handful of turns.
        default_model: "nvidia/nemotron-3.5-super-vl:free",
        not_chat: &[],
        max_tokens_field: "max_tokens",
    },
];

pub fn provider(id: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.id == id)
}

const MAX_TOKENS: u32 = 4096;
/// Text and code files are inlined; anything larger is skipped.
const MAX_INLINE_TEXT: u64 = 200_000;
/// Images are sent inline as data URLs; past this size they are skipped.
const MAX_IMAGE: u64 = 5_000_000;

fn url(p: &Provider, tail: &str) -> Result<Url, String> {
    let base = Url::parse(p.base_url).map_err(|e| e.to_string())?;
    Url::parse(&net::join(&base, tail)).map_err(|e| e.to_string())
}

/// The user's message for one turn: plain text, or text and an image part
/// when the first turn carries a dropped picture. Already in this provider's
/// own shape, so the chat's tool loop (chat.rs) sends it as it is.
pub(crate) fn user_message(first: bool, context: Option<&ChatContext>, query: &str) -> Value {
    let mut prefix = String::new();
    let mut image = None;
    match context.filter(|_| first) {
        Some(ChatContext::File { name, path }) => match file_part(path) {
            Some(FilePart::Image(part)) => {
                image = Some(part);
                prefix = format!("File: {name}\n\n");
            }
            Some(FilePart::Text(body)) => prefix = format!("File: {name}\nFile contents:\n{body}\n\n"),
            None => prefix = format!("File: {name}\n\n"),
        },
        Some(ChatContext::Window { app_name, title, url }) => {
            prefix = format!("{}\n\n", chat::window_line(app_name, title, url.as_deref()));
        }
        None => {}
    }
    let text = format!("{prefix}{query}");
    match image {
        None => json!({ "role": "user", "content": text }),
        Some(part) => json!({ "role": "user", "content": [part, { "type": "text", "text": text }] }),
    }
}

fn request_body(p: &Provider, model: &str, system: &str, history: &[Value], user: &Value) -> Value {
    let mut messages = vec![json!({ "role": "system", "content": system })];
    messages.extend(history.iter().cloned());
    messages.push(user.clone());
    let mut body = json!({ "model": model, "messages": messages });
    body[p.max_tokens_field] = json!(MAX_TOKENS);
    body
}

/// The answer's text, or the error the provider put in a 200 reply
/// (OpenRouter does when the upstream model fails).
fn reply_text(p: &Provider, response: &Value) -> Result<String, String> {
    let text = response
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if !text.is_empty() {
        return Ok(text);
    }
    if let Some(msg) = response.pointer("/error/message").and_then(Value::as_str) {
        return Err(format!("{}: {msg}", p.name));
    }
    Err(t("No response text."))
}

fn status_error(p: &Provider, status: u16, detail: &str) -> String {
    match status {
        401 | 403 => tf(
            "{name} rejected the API key ({status}). Check it in Settings.",
            &[("name", p.name), ("status", &status.to_string())],
        ),
        402 => tf("{name}: not enough credits (402). {detail}", &[("name", p.name), ("detail", detail)]),
        404 => tf(
            "{name}: model not found (404). Pick another one above the chat box. {detail}",
            &[("name", p.name), ("detail", detail)],
        ),
        429 => tf("{name} rate limit reached (429): {detail}", &[("name", p.name), ("detail", detail)]),
        _ => format!("{} {status}: {detail}", p.name),
    }
}

/// One chat turn with a cloud provider.
pub async fn send(
    chat: &Chat,
    p: &'static Provider,
    model: &str,
    query: String,
    context: Option<ChatContext>,
) -> Result<ChatReply, String> {
    let key = secrets::get(p.key).ok_or_else(|| tf("{name} API key missing. Add it in Settings.", &[("name", p.name)]))?;
    if model.is_empty() {
        return Err(tf("Pick a {name} model above the chat box.", &[("name", p.name)]));
    }
    let turn = chat.begin(p.id);
    let user = user_message(turn.first, context.as_ref(), &query);
    let body = request_body(p, model, &chat::system_prompt(false, &query), &turn.history, &user);

    let endpoint = url(p, "chat/completions")?;
    let response = net::client(&endpoint, Duration::from_secs(90))?
        .post(endpoint)
        .bearer_auth(&key)
        .json(&body)
        .send()
        .await
        .map_err(|e| tf("Network error: {error}", &[("error", &e.to_string())]))?;
    let status = response.status();
    if !status.is_success() {
        let body = net::read_capped(response, net::MAX_ERROR_BODY).await.unwrap_or_default();
        return Err(status_error(p, status.as_u16(), &net::error_detail(&body)));
    }
    let bytes = net::read_capped(response, net::MAX_BODY).await?;
    let json: Value = serde_json::from_slice(&bytes).map_err(|e| tf("Bad API response: {error}", &[("error", &e.to_string())]))?;
    let text = reply_text(p, &json)?;

    let plain = chat::plain_question(turn.first, context.as_ref(), &query);
    chat.commit(&turn, user, json!({ "role": "assistant", "content": text }), &plain, &text);
    Ok(ChatReply::text(text))
}

// ── One turn with tools: « OK Wings » and the chat ────────────────────────────
//
// The voice brain is written in Anthropic's dialect, because that is the only
// one that carried tools when it was written. Rather than teach it a second
// dialect — and have every tool, every stop reason and every repair exist
// twice — the translation happens here, at the wire, in three pure functions.
// The chat's tool loop (chat.rs) speaks the same dialect and comes through
// the same three.

/// hi-wings's tools in OpenAI's shape.
///
/// A tool carrying a `type` is one the provider runs on its own side
/// (Anthropic's `web_search_20250305`); nobody else has it, so it is left out
/// rather than sent as a function the model would call into the void.
pub(crate) fn tools_for_openai(tools: &[Value]) -> Vec<Value> {
    tools
        .iter()
        .filter(|t| t.get("type").is_none())
        .filter_map(|t| {
            let name = t["name"].as_str()?;
            Some(json!({
                "type": "function",
                "function": {
                    "name": name,
                    "description": t["description"].as_str().unwrap_or(""),
                    // Anthropic calls it input_schema, OpenAI parameters; the
                    // JSON Schema inside is the same. A tool with no inputs
                    // still needs an object schema or strict providers refuse.
                    "parameters": t.get("input_schema").cloned()
                        .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                }
            }))
        })
        .collect()
}

/// The brain's history in OpenAI's shape.
///
/// Three kinds of turn come in: a plain user string, an assistant turn whose
/// content is a list of blocks, and a user turn that is really a batch of tool
/// results. Only the last two need work — and a tool result becomes its own
/// `tool` message, one per call, which is how OpenAI pairs it to its call.
pub(crate) fn messages_for_openai(system: &str, messages: &[Value]) -> Vec<Value> {
    let mut out = vec![json!({ "role": "system", "content": system })];
    for m in messages {
        let blocks = m["content"].as_array();
        match (m["role"].as_str(), blocks) {
            (Some("assistant"), Some(blocks)) => {
                let text = block_text(blocks);
                let calls: Vec<Value> = blocks
                    .iter()
                    .filter(|b| b["type"] == "tool_use")
                    .map(|b| {
                        json!({
                            "id": b["id"],
                            "type": "function",
                            "function": {
                                "name": b["name"],
                                // OpenAI wants the arguments as a JSON *string*.
                                "arguments": serde_json::to_string(&b["input"]).unwrap_or_else(|_| "{}".into()),
                            }
                        })
                    })
                    .collect();
                let mut msg = json!({ "role": "assistant" });
                // Null, not "": a provider that sees an empty string may answer
                // that an assistant message needs content.
                msg["content"] = if text.is_empty() { Value::Null } else { json!(text) };
                if !calls.is_empty() {
                    msg["tool_calls"] = json!(calls);
                }
                out.push(msg);
            }
            (Some("user"), Some(blocks)) if blocks.iter().any(|b| b["type"] == "tool_result") => {
                for b in blocks.iter().filter(|b| b["type"] == "tool_result") {
                    out.push(json!({
                        "role": "tool",
                        "tool_call_id": b["tool_use_id"],
                        "content": b["content"].as_str().map(str::to_string)
                            .unwrap_or_else(|| b["content"].to_string()),
                    }));
                }
            }
            _ => out.push(m.clone()),
        }
    }
    out
}

fn block_text(blocks: &[Value]) -> String {
    blocks
        .iter()
        .filter(|b| b["type"] == "text")
        .filter_map(|b| b["text"].as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// One OpenAI answer read back as an Anthropic turn.
///
/// `finish_reason` is not trusted to say a tool was called: several models
/// behind OpenRouter return `stop` while putting `tool_calls` in the message.
/// The calls themselves decide.
pub(crate) fn turn_from_openai(response: &Value) -> Value {
    let message = response.pointer("/choices/0/message").cloned().unwrap_or_else(|| json!({}));
    let mut content = Vec::new();
    if let Some(text) = message["content"].as_str().filter(|t| !t.trim().is_empty()) {
        content.push(json!({ "type": "text", "text": text }));
    }
    let calls = message["tool_calls"].as_array().cloned().unwrap_or_default();
    for c in &calls {
        let arguments = c.pointer("/function/arguments").and_then(Value::as_str).unwrap_or("{}");
        content.push(json!({
            "type": "tool_use",
            "id": c["id"],
            "name": c.pointer("/function/name").cloned().unwrap_or_else(|| json!("")),
            // The model writes the arguments by hand, so they can be malformed;
            // an empty object lets the tool answer "missing argument" instead of
            // ending the whole turn.
            "input": serde_json::from_str::<Value>(arguments).unwrap_or_else(|_| json!({})),
        }));
    }
    let stop = if calls.is_empty() { "end_turn" } else { "tool_use" };
    json!({ "content": content, "stop_reason": stop })
}

/// One turn of a conversation with tools, answered in Anthropic's shape — the
/// voice's and the chat's alike. Both read this exactly as they read
/// claude.rs's answer.
pub async fn tool_turn(
    p: &'static Provider,
    model: &str,
    system: &str,
    messages: &[Value],
    tools: &[Value],
    max_tokens: u32,
    timeout: Duration,
) -> Result<Value, String> {
    let key = secrets::get(p.key).ok_or_else(|| tf("{name} API key missing. Add it in Settings.", &[("name", p.name)]))?;
    if model.is_empty() {
        return Err(tf("Pick a {name} model above the chat box.", &[("name", p.name)]));
    }
    let mut body = json!({
        "model": model,
        "messages": messages_for_openai(system, messages),
    });
    // No tools at all rather than an empty list: a provider that validates the
    // field refuses `"tools": []`, and the last round of the chat's loop asks
    // for an answer with no tools on purpose (chat.rs).
    let offered = tools_for_openai(tools);
    if !offered.is_empty() {
        body["tools"] = json!(offered);
    }
    body[p.max_tokens_field] = json!(max_tokens);

    let endpoint = url(p, "chat/completions")?;
    let response = net::client(&endpoint, timeout)?
        .post(endpoint)
        .bearer_auth(&key)
        .json(&body)
        .send()
        .await
        .map_err(|e| tf("Network error: {error}", &[("error", &e.to_string())]))?;
    let status = response.status();
    if !status.is_success() {
        let detail = net::read_capped(response, net::MAX_ERROR_BODY).await.unwrap_or_default();
        return Err(status_error(p, status.as_u16(), &net::error_detail(&detail)));
    }
    let bytes = net::read_capped(response, net::MAX_BODY).await?;
    let json: Value = serde_json::from_slice(&bytes).map_err(|e| tf("Bad API response: {error}", &[("error", &e.to_string())]))?;
    // A 200 can still carry an error: OpenRouter answers that way when the
    // upstream model fails, and an empty turn would look like a silent refusal.
    if let Some(msg) = json.pointer("/error/message").and_then(Value::as_str) {
        return Err(format!("{}: {msg}", p.name));
    }
    Ok(turn_from_openai(&json))
}

/// The provider's chat models. Only ever asked with the user's key, once they
/// picked this provider in the chat.
pub async fn models(p: &Provider, key: &str) -> Result<Vec<ModelInfo>, String> {
    let endpoint = url(p, p.models_path)?;
    let response = net::client(&endpoint, Duration::from_secs(15))?
        .get(endpoint)
        .bearer_auth(key)
        .send()
        .await
        .map_err(|e| tf("Network error: {error}", &[("error", &e.to_string())]))?;
    let status = response.status();
    if !status.is_success() {
        let body = net::read_capped(response, net::MAX_ERROR_BODY).await.unwrap_or_default();
        return Err(status_error(p, status.as_u16(), &net::error_detail(&body)));
    }
    let bytes = net::read_capped(response, net::MAX_BODY).await?;
    let json: Value = serde_json::from_slice(&bytes).map_err(|_| t("Unexpected API response."))?;
    Ok(parse_models(p, &json))
}

fn parse_models(p: &Provider, json: &Value) -> Vec<ModelInfo> {
    let items = json.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
    let mut models: Vec<(ModelInfo, i64, bool)> = items
        .iter()
        .filter(|m| {
            // OpenRouter lists image and audio generators too.
            m.pointer("/architecture/output_modalities")
                .and_then(Value::as_array)
                .is_none_or(|mods| mods.iter().any(|x| x.as_str() == Some("text")))
        })
        .filter_map(|m| {
            let raw = m.get("id")?.as_str()?;
            // Gemini sometimes answers "models/gemini-…".
            let id = raw.strip_prefix("models/").unwrap_or(raw).to_string();
            let lower = id.to_lowercase();
            if id.is_empty() || p.not_chat.iter().any(|x| lower.contains(x)) {
                return None;
            }
            let created = m.get("created").and_then(Value::as_i64).unwrap_or(0);
            let free = p.id == "openrouter" && is_free(m, &id);
            let name = m.get("name").and_then(Value::as_str).unwrap_or(&id);
            let label = if free && !name.to_lowercase().contains("(free)") { format!("{name} (free)") } else { name.to_string() };
            Some((ModelInfo { id, label }, created, free))
        })
        .collect();
    match p.id {
        // Newest first, as on the Mac.
        "openai" => models.sort_by_key(|m| std::cmp::Reverse(m.1)),
        // Free models first, then by name.
        "openrouter" => models.sort_by(|a, b| {
            b.2.cmp(&a.2).then_with(|| a.0.label.to_lowercase().cmp(&b.0.label.to_lowercase()))
        }),
        _ => {}
    }
    models.into_iter().map(|(m, _, _)| m).collect()
}

fn is_free(m: &Value, id: &str) -> bool {
    let zero = |ptr: &str| {
        m.pointer(ptr)
            .and_then(Value::as_str)
            .is_some_and(|v| v.parse::<f64>().ok() == Some(0.0))
    };
    id.ends_with(":free") || (zero("/pricing/prompt") && zero("/pricing/completion"))
}

enum FilePart {
    Image(Value),
    Text(String),
}

/// Extracts all text from a PDF file using lopdf, bounded by MAX_INLINE_TEXT.
/// Returns None if the document cannot be loaded or contains no extractable text.
fn extract_pdf_text(path: &str) -> Option<String> {
    let doc = lopdf::Document::load(path).ok()?;
    let mut numbers: Vec<u32> = doc.get_pages().keys().copied().collect();
    numbers.sort_unstable();
    let mut full = String::new();
    for n in numbers {
        if let Ok(text) = doc.extract_text(&[n]) {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                if !full.is_empty() {
                    full.push('\n');
                }
                full.push_str(trimmed);
            }
        }
        if full.len() as u64 > MAX_INLINE_TEXT {
            // On a character boundary: a cut inside an accented letter would panic.
            let mut cut = MAX_INLINE_TEXT as usize;
            while !full.is_char_boundary(cut) { cut -= 1; }
            full.truncate(cut);
            full.push_str("\n... [truncated]");
            break;
        }
    }
    let trimmed = full.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Images → image_url data URL, text/code/PDF → inline text. Larger files and
/// binary files without extractable text go by name only.
fn file_part(path: &str) -> Option<FilePart> {
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    let len = std::fs::metadata(path).ok()?.len();
    let image = match ext.as_str() {
        "jpg" | "jpeg" => Some("image/jpeg"),
        "png" => Some("image/png"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    };
    if let Some(media) = image {
        if len > MAX_IMAGE {
            return None;
        }
        let bytes = std::fs::read(path).ok()?;
        let url = format!("data:{media};base64,{}", crate::claude::base64_for(&bytes));
        return Some(FilePart::Image(json!({ "type": "image_url", "image_url": { "url": url } })));
    }
    if ext == "pdf" {
        if len > MAX_IMAGE {
            return None;
        }
        return extract_pdf_text(path).map(FilePart::Text);
    }
    if len > MAX_INLINE_TEXT {
        return None;
    }
    std::fs::read_to_string(path).ok().map(FilePart::Text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The voice brain's own tools, as voice/brain.rs writes them.
    fn brain_tools() -> Vec<Value> {
        vec![
            json!({
                "name": "open_app",
                "description": "Open an app by name.",
                "input_schema": { "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] }
            }),
            json!({ "name": "service_info", "description": "Read the user's data.", "input_schema": { "type": "object", "properties": {} } }),
            json!({ "type": "web_search_20250305", "name": "web_search", "max_uses": 3 }),
        ]
    }

    #[test]
    fn tools_cross_over_and_the_providers_own_tool_is_left_behind() {
        let out = tools_for_openai(&brain_tools());
        // web_search runs on Anthropic's side; sending it as a function would
        // have the model call into a tool nobody here can run.
        assert_eq!(out.len(), 2, "the server-side tool must not cross over");
        assert_eq!(out[0]["type"], "function");
        assert_eq!(out[0]["function"]["name"], "open_app");
        // input_schema becomes parameters, unchanged inside.
        assert_eq!(out[0]["function"]["parameters"]["required"][0], "name");
        assert_eq!(out[1]["function"]["parameters"]["type"], "object");
    }

    #[test]
    fn a_tool_without_a_schema_still_gets_an_object_one() {
        let out = tools_for_openai(&[json!({ "name": "ping", "description": "" })]);
        assert_eq!(out[0]["function"]["parameters"], json!({ "type": "object", "properties": {} }));
    }

    #[test]
    fn the_history_becomes_openai_messages_with_one_tool_message_per_result() {
        let history = vec![
            json!({ "role": "user", "content": "ouvre Firefox" }),
            json!({ "role": "assistant", "content": [
                { "type": "text", "text": "j'ouvre ça" },
                { "type": "tool_use", "id": "call_1", "name": "open_app", "input": { "name": "Firefox" } },
                { "type": "tool_use", "id": "call_2", "name": "service_info", "input": {} },
            ]}),
            json!({ "role": "user", "content": [
                { "type": "tool_result", "tool_use_id": "call_1", "content": "ok" },
                { "type": "tool_result", "tool_use_id": "call_2", "content": "{\"pills\":[]}" },
            ]}),
        ];
        let out = messages_for_openai("tu es hi-wings", &history);
        assert_eq!(out[0], json!({ "role": "system", "content": "tu es hi-wings" }));
        assert_eq!(out[1], json!({ "role": "user", "content": "ouvre Firefox" }));
        assert_eq!(out[2]["content"], "j'ouvre ça");
        assert_eq!(out[2]["tool_calls"].as_array().unwrap().len(), 2);
        // The arguments ride as a JSON *string*, which is what trips people up.
        assert_eq!(out[2]["tool_calls"][0]["function"]["arguments"], "{\"name\":\"Firefox\"}");
        // One `tool` message per result, each naming the call it answers.
        assert_eq!(out[3], json!({ "role": "tool", "tool_call_id": "call_1", "content": "ok" }));
        assert_eq!(out[4]["tool_call_id"], "call_2");
        assert_eq!(out.len(), 5);
    }

    #[test]
    fn an_assistant_turn_of_pure_tool_calls_carries_null_content() {
        let history = vec![json!({ "role": "assistant", "content": [
            { "type": "tool_use", "id": "c", "name": "service_info", "input": {} },
        ]})];
        let out = messages_for_openai("s", &history);
        assert!(out[1]["content"].is_null(), "an empty string makes some providers refuse the turn");
    }

    #[test]
    fn an_answer_comes_back_as_an_anthropic_turn() {
        let plain = json!({ "choices": [{ "message": { "content": "il fait beau" }, "finish_reason": "stop" }] });
        let turn = turn_from_openai(&plain);
        assert_eq!(turn["stop_reason"], "end_turn");
        assert_eq!(turn["content"][0], json!({ "type": "text", "text": "il fait beau" }));

        // Several models behind OpenRouter say "stop" and still ask for a tool.
        let acting = json!({ "choices": [{ "finish_reason": "stop", "message": {
            "content": null,
            "tool_calls": [{ "id": "call_9", "type": "function",
                "function": { "name": "open_app", "arguments": "{\"name\":\"Spotify\"}" } }],
        }}]});
        let turn = turn_from_openai(&acting);
        assert_eq!(turn["stop_reason"], "tool_use", "the calls decide, not finish_reason");
        assert_eq!(turn["content"][0]["type"], "tool_use");
        assert_eq!(turn["content"][0]["id"], "call_9");
        assert_eq!(turn["content"][0]["name"], "open_app");
        assert_eq!(turn["content"][0]["input"], json!({ "name": "Spotify" }));
    }

    #[test]
    fn arguments_the_model_mangled_become_an_empty_object() {
        let broken = json!({ "choices": [{ "message": { "tool_calls": [
            { "id": "c", "type": "function", "function": { "name": "open_app", "arguments": "{\"name\":" } },
        ]}}]});
        let turn = turn_from_openai(&broken);
        // The tool answers "missing argument" instead of the turn dying.
        assert_eq!(turn["content"][0]["input"], json!({}));
        assert_eq!(turn["stop_reason"], "tool_use");
    }

    #[test]
    fn a_tool_call_survives_the_round_trip_unchanged() {
        let call = json!({ "type": "tool_use", "id": "call_1", "name": "open_app", "input": { "name": "Firefox" } });
        let sent = messages_for_openai("s", &[json!({ "role": "assistant", "content": [call.clone()] })]);
        let back = turn_from_openai(&json!({ "choices": [{ "message": {
            "content": null,
            "tool_calls": sent[1]["tool_calls"].clone(),
        }}]}));
        assert_eq!(back["content"][0], call);
    }

    fn p(id: &str) -> &'static Provider {
        provider(id).unwrap()
    }

    /// The end-to-end check, one request per provider, against the real API.
    ///
    /// Ignored: it costs a turn on David's own accounts and it needs the
    /// network, so `npm test` never runs it. Run it by hand after touching the
    /// table or the fallback chain (chat.rs, `chain`), which is the only way to
    /// learn that a provider's key has expired or its free quota is spent:
    ///
    ///     cargo test --lib every_configured_provider_answers -- --ignored --nocapture
    ///
    /// A provider with no key is skipped, not failed — the chain skips it too.
    /// No key is ever printed: only the provider's name and what it said.
    #[test]
    #[ignore = "real network calls on the user's own accounts"]
    fn every_configured_provider_answers() {
        let ask = json!({ "role": "user", "content": "Reply with the single word OK." });
        let mut failed: Vec<String> = Vec::new();
        let mut asked = 0;
        for prov in PROVIDERS {
            if !crate::secrets::present(prov.key) {
                println!("{:<18} no key, skipped", prov.name);
                continue;
            }
            asked += 1;
            let out = tauri::async_runtime::block_on(tool_turn(
                prov,
                prov.default_model,
                "You are a test.",
                std::slice::from_ref(&ask),
                &[],
                32,
                Duration::from_secs(60),
            ));
            match out {
                Ok(v) => println!("{:<18} {} -> {}", prov.name, prov.default_model, block_text(v["content"].as_array().unwrap_or(&vec![])).trim()),
                Err(why) => {
                    println!("{:<18} {} -> FAILED: {why}", prov.name, prov.default_model);
                    failed.push(format!("{} ({why})", prov.name));
                }
            }
        }
        assert!(asked > 0, "no provider has a key: nothing was checked end to end");
        assert!(failed.is_empty(), "providers that did not answer: {}", failed.join("; "));
    }

    #[test]
    fn the_table_points_at_each_providers_own_api_and_key() {
        assert_eq!(url(p("openai"), "chat/completions").unwrap().as_str(), "https://api.openai.com/v1/chat/completions");
        assert_eq!(
            url(p("google"), "chat/completions").unwrap().as_str(),
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
        );
        assert_eq!(url(p("openrouter"), "models").unwrap().as_str(), "https://openrouter.ai/api/v1/models");
        for prov in PROVIDERS {
            assert!(crate::secrets::KNOWN_KEYS.contains(&prov.key), "{}", prov.key);
            assert!(prov.base_url.starts_with("https://"));
        }
        assert!(provider("anthropic").is_none());
        assert!(provider("ollama").is_none());
    }

    #[test]
    fn the_request_is_system_then_history_then_the_new_turn() {
        let history = vec![json!({"role":"user","content":"a"}), json!({"role":"assistant","content":"b"})];
        let user = user_message(false, None, "c");
        assert_eq!(user, json!({"role":"user","content":"c"}));
        let body = request_body(p("google"), "gemini-x", "sys", &history, &user);
        assert_eq!(body["model"], "gemini-x");
        assert_eq!(body["max_tokens"], MAX_TOKENS);
        let msgs = body["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 4);
        assert_eq!(msgs[0], json!({"role":"system","content":"sys"}));
        assert_eq!(msgs[3], user);
        assert!(body.get("tools").is_none(), "chat only: no tools");
        // OpenAI's reasoning models refuse the old field name.
        let body = request_body(p("openai"), "gpt-5", "sys", &[], &user);
        assert_eq!(body["max_completion_tokens"], MAX_TOKENS);
        assert!(body.get("max_tokens").is_none());
    }

    #[test]
    fn context_rides_with_the_first_turn_as_text_or_an_image() {
        let dir = std::env::temp_dir().join(format!("hiwings-oai-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let txt = dir.join("notes.txt");
        std::fs::write(&txt, "hello").unwrap();
        let ctx = ChatContext::File { name: "notes.txt".into(), path: txt.to_string_lossy().into() };
        assert_eq!(
            user_message(true, Some(&ctx), "sum up")["content"],
            "File: notes.txt\nFile contents:\nhello\n\nsum up"
        );
        assert_eq!(user_message(false, Some(&ctx), "more")["content"], "more");

        let png = dir.join("pic.png");
        std::fs::write(&png, [0x89, b'P', b'N', b'G']).unwrap();
        let ctx = ChatContext::File { name: "pic.png".into(), path: png.to_string_lossy().into() };
        let msg = user_message(true, Some(&ctx), "what is it?");
        let parts = msg["content"].as_array().unwrap();
        assert_eq!(parts[0]["type"], "image_url");
        assert!(parts[0]["image_url"]["url"].as_str().unwrap().starts_with("data:image/png;base64,"));
        assert_eq!(parts[1], json!({"type":"text","text":"File: pic.png\n\nwhat is it?"}));

        let pdf = dir.join("doc.pdf");
        std::fs::write(&pdf, "%PDF").unwrap();
        let ctx = ChatContext::File { name: "doc.pdf".into(), path: pdf.to_string_lossy().into() };
        assert_eq!(user_message(true, Some(&ctx), "q")["content"], "File: doc.pdf\n\nq");
        let _ = std::fs::remove_dir_all(dir);

        let ctx = ChatContext::Window { app_name: "Code".into(), title: "x".into(), url: None };
        assert_eq!(user_message(true, Some(&ctx), "q")["content"], "Context — App: Code, Window: x\n\nq");
    }

    #[test]
    fn the_reply_text_or_the_error_inside_a_200_is_read() {
        let ok = json!({"choices":[{"message":{"role":"assistant","content":"  Hi!  "}}]});
        assert_eq!(reply_text(p("openai"), &ok).unwrap(), "Hi!");
        let failed = json!({"error":{"message":"upstream down"}});
        assert_eq!(reply_text(p("openrouter"), &failed).unwrap_err(), "OpenRouter: upstream down");
        assert_eq!(reply_text(p("google"), &json!({"choices":[]})).unwrap_err(), "No response text.");
    }

    #[test]
    fn status_errors_say_what_to_do() {
        assert!(status_error(p("openai"), 401, "x").contains("rejected the API key"));
        assert!(status_error(p("openrouter"), 402, "x").contains("credits"));
        assert_eq!(status_error(p("google"), 500, "boom"), "Google AI 500: boom");
    }

    #[test]
    fn model_lists_keep_chat_models_only() {
        let openai = json!({"data":[
            {"id":"gpt-4o","created":100},
            {"id":"text-embedding-3-small","created":300},
            {"id":"gpt-5-mini","created":200},
            {"id":"whisper-1","created":400},
            {"id":"dall-e-3","created":500}
        ]});
        let ids: Vec<_> = parse_models(p("openai"), &openai).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, vec!["gpt-5-mini", "gpt-4o"]);

        let google = json!({"data":[
            {"id":"models/gemini-2.0-flash"},
            {"id":"models/text-embedding-004"},
            {"id":"gemini-2.5-pro"},
            {"id":"models/imagen-3.0"}
        ]});
        let ids: Vec<_> = parse_models(p("google"), &google).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, vec!["gemini-2.0-flash", "gemini-2.5-pro"]);

        let openrouter = json!({"data":[
            {"id":"b/paid","name":"B Paid","pricing":{"prompt":"0.000001","completion":"0.000002"}},
            {"id":"a/free:free","name":"A (free)"},
            {"id":"c/zero","name":"C Zero","pricing":{"prompt":"0","completion":"0"}},
            {"id":"d/image","name":"D Image","architecture":{"output_modalities":["image"]}}
        ]});
        let models = parse_models(p("openrouter"), &openrouter);
        let labels: Vec<_> = models.iter().map(|m| m.label.as_str()).collect();
        assert_eq!(labels, vec!["A (free)", "C Zero (free)", "B Paid"]);
    }

    #[test]
    fn an_unknown_answer_gives_an_empty_list() {
        assert!(parse_models(p("openai"), &json!({"nope":true})).is_empty());
    }
    #[test]
    fn a_pdf_with_text_is_inlined_as_file_contents() {
        use lopdf::content::{Content, Operation};
        use lopdf::{dictionary, Document, Object, Stream};

        let dir = std::env::temp_dir().join(format!("hiwings-pdf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pdf_path = dir.join("exercises.pdf");

        let mut doc = Document::with_version("1.5");
        let pages_id = doc.new_object_id();
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        let resources_id = doc.add_object(dictionary! { "Font" => dictionary! { "F1" => font_id } });
        let content = Content {
            operations: vec![
                Operation::new("BT", vec![]),
                Operation::new("Tf", vec!["F1".into(), 12.into()]),
                Operation::new("Td", vec![50.into(), 700.into()]),
                Operation::new("Tj", vec![Object::string_literal("Solve: 2 + 2 = ?")]),
                Operation::new("ET", vec![]),
            ],
        };
        let content_id = doc.add_object(Stream::new(dictionary! {}, content.encode().unwrap()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages_id, "Contents" => content_id,
        });
        let pages = dictionary! {
            "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1, "Resources" => resources_id,
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        };
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let catalog = dictionary! { "Type" => "Catalog", "Pages" => pages_id };
        let catalog_id = doc.add_object(catalog);
        doc.trailer.set("Root", catalog_id);
        doc.save(&pdf_path).unwrap();

        let ctx = ChatContext::File {
            name: "exercises.pdf".into(),
            path: pdf_path.to_string_lossy().into(),
        };
        let msg = user_message(true, Some(&ctx), "Please answer");
        let content = msg["content"].as_str().unwrap();
        assert!(content.contains("File: exercises.pdf\nFile contents:\n"));
        assert!(content.contains("Solve: 2 + 2 = ?"));
        assert!(content.ends_with("\n\nPlease answer"));

        let _ = std::fs::remove_dir_all(dir);
    }
}
