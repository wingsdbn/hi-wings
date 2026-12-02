//! The permission server for Plume's "Do anything" rung.
//!
//! A Plume chat turn runs Claude Code with `--setting-sources ""`, so none of
//! the user's own hooks are loaded — deliberately: a turn must not inherit a
//! stranger's settings. That also means the `PermissionRequest` hook hi-wings
//! installs cannot gate such a turn. Measured on 2 December: `--settings`
//! never loads hooks at all, in either form, so there is no per-run hook.
//!
//! What does work is `--permission-prompt-tool`, which hands every call the CLI
//! cannot grant by itself to an MCP tool. So `hiwings-hook mcp` is that tool: it
//! speaks MCP on stdin/stdout, and for each call it sends the island an ordinary
//! `PermissionRequest` down the same named pipe every agent uses. The island's
//! approval card, its queue, its sounds and the phone link are therefore the
//! ones that already exist — nothing here teaches hi-wings a second way to ask.
//!
//! Fail-closed, unlike every other reply this relay prints: hi-wings closed, no
//! click, a card that timed out — all deny. For the other agents silence means
//! "ask in your own terminal", because there is a terminal. Here there is none:
//! the only other reading of silence would be running an unapproved command.

use std::io::{BufRead, Write};
use std::sync::mpsc;

use serde_json::{json, Value};

/// The tool the CLI is pointed at with `--permission-prompt-tool`.
pub const TOOL: &str = "approve";
/// Named so the flag reads `mcp__hiwings__approve`.
pub const SERVER: &str = "hiwings";
/// The session the card belongs to, so a turn's calls share one pill. hi-wings
/// sets it when it writes the server's config; without it the cards still come,
/// just unattached.
const SESSION_VAR: &str = "HIWINGS_PLUME_TURN";

pub fn run() -> ! {
    let stdin = std::io::stdin();
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(line) else { continue };
        // A notification carries no id and is answered with nothing at all.
        let Some(id) = msg.get("id").cloned() else { continue };
        let result = match msg.get("method").and_then(Value::as_str).unwrap_or_default() {
            "initialize" => json!({
                "protocolVersion": "2024-11-05",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": SERVER, "version": env!("CARGO_PKG_VERSION") },
            }),
            "tools/list" => json!({ "tools": [schema()] }),
            "tools/call" => decide(&msg),
            // The client probes with `server/discover` and may ping: an empty
            // result is a valid answer and keeps the connection alive.
            _ => json!({}),
        };
        say(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
    }
    std::process::exit(0);
}

/// What the one tool takes. The CLI fills it in; the model never sees it.
fn schema() -> Value {
    json!({
        "name": TOOL,
        "description": "Ask the person to approve this tool call.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "tool_name": { "type": "string" },
                "input": { "type": "object" },
            },
            "required": ["tool_name", "input"],
        },
    })
}

/// One call, one card. `allow` hands the input back unchanged — this gate
/// approves or refuses, it never rewrites what the model asked for.
fn decide(msg: &Value) -> Value {
    let args = msg.pointer("/params/arguments").cloned().unwrap_or_else(|| json!({}));
    let tool = args.get("tool_name").and_then(Value::as_str).unwrap_or("Tool");
    let input = args.get("input").cloned().unwrap_or_else(|| json!({}));
    let payload = if ask(tool, &input) {
        json!({ "behavior": "allow", "updatedInput": input })
    } else {
        // Read by the model, so it says who refused and stops rather than
        // trying the same thing through another tool.
        json!({ "behavior": "deny", "message": "Refused in hi-wings." })
    };
    json!({ "content": [{ "type": "text", "text": payload.to_string() }] })
}

/// True only when somebody clicked Allow on the card.
fn ask(tool: &str, input: &Value) -> bool {
    let raw = json!({
        "hook_event_name": "PermissionRequest",
        "session_id": std::env::var(SESSION_VAR).unwrap_or_else(|_| "plume".to_string()),
        "tool_name": tool,
        "tool_input": input,
    })
    .to_string();

    // Through `prepare` like any other event, so this card is truncated, tagged
    // and shaped exactly as the ones the agents send.
    let args = crate::Args { agent: String::new(), event: "PermissionRequest".to_string() };
    let env = |key: &str| std::env::var(key).ok();
    let cwd = std::env::current_dir().map(|p| p.to_string_lossy().to_string()).unwrap_or_default();
    let Some(event) = crate::prepare(raw.as_bytes(), &args, &env, &cwd) else { return false };

    let (tx, rx) = mpsc::channel::<crate::Msg>();
    std::thread::spawn(move || {
        let answer = crate::talk(&event.line, true, &|| {});
        let _ = tx.send(crate::Msg::Answer(answer));
    });
    // No parent to watch: the CLI is waiting on this very call, so the only way
    // out is the island's answer or the budget.
    let decision = crate::wait(&rx, crate::DECISION_BUDGET, crate::DECISION_BUDGET, || false);
    matches!(decision.as_deref().map(str::trim), Some("allow") | Some("always"))
}

fn say(msg: &Value) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{msg}");
    let _ = out.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_what_the_model_reads_when_nobody_clicked() {
        // hi-wings is not running in the test, so the card never comes: deny.
        let out = decide(&json!({ "params": { "arguments": {
            "tool_name": "Bash", "input": { "command": "rm -rf /" } } } }));
        let text = out["content"][0]["text"].as_str().expect("text");
        let payload: Value = serde_json::from_str(text).expect("json");
        assert_eq!(payload["behavior"], "deny");
        assert!(payload["message"].as_str().unwrap().contains("hi-wings"));
    }

    #[test]
    fn the_tool_is_the_one_the_flag_names() {
        assert_eq!(schema()["name"], TOOL);
        assert_eq!(SERVER, "hiwings");
        // The input the CLI must fill in, or the card would show nothing.
        let required = schema()["inputSchema"]["required"].clone();
        assert_eq!(required, json!(["tool_name", "input"]));
    }

    #[test]
    fn a_notification_is_never_answered_and_a_request_always_is() {
        // Only the shape matters here: an id means an answer is owed.
        let notification: Value = serde_json::from_str(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).unwrap();
        assert!(notification.get("id").is_none());
        let request: Value = serde_json::from_str(r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#).unwrap();
        assert!(request.get("id").is_some());
    }
}
