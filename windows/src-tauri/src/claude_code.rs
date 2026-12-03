// The Claude Code relay: with no Anthropic API key saved, the chat, Flow's
// clean-up and the notes of a call are answered by the user's own Claude Code
// (`claude -p`), signed in with their own account. hi-wings reads no credential
// and makes no network call of its own: Claude Code answers exactly as it does
// in a terminal.
//
// Each run is kept apart from the user's sessions: no settings file is loaded
// (so no hooks: hi-wings's own would show the relay's runs as sessions), no MCP
// server, no skill, nothing saved to resume, and it runs in an empty folder of
// hi-wings's, so no CLAUDE.md is picked up. It may only use the tools it is
// given: web search for the chat, and reading the one dropped file.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::Value;
use tokio::io::AsyncWriteExt;

use crate::chat::{self, ChatContext, ModelInfo};
use crate::i18n::{t, tf};
use crate::{platform, settings};

/// The models offered in the picker without a key. Claude Code takes these ids
/// as they are, and so does the API once a key is added.
const MODELS: [(&str, &str); 3] = [
    ("claude-opus-5", "Claude Opus 5"),
    ("claude-sonnet-5", "Claude Sonnet 5"),
    ("claude-haiku-4-5", "Claude Haiku 4.5"),
];

/// What one run of `claude -p` is asked.
/// The permission server `hiwings-hook mcp` registers, and its one tool:
/// together they make the name `--permission-prompt-tool` is given.
pub const GATE_SERVER: &str = "hiwings";
pub const GATE_TOOL: &str = "approve";

pub struct Request<'a> {
    pub model: &'a str,
    pub system: &'a str,
    pub prompt: &'a str,
    /// Built-in tools the run may use; none at all when empty. Bare names:
    /// this is the set that exists, not what is permitted.
    pub tools: &'a [&'a str],
    /// The permission rules, when they are not simply "whatever `tools`
    /// names". A rule may carry a path — `Write(C:/repos/x/**)` — and that is
    /// the only thing that confines a writing run to one folder.
    ///
    /// Measured on the installed CLI, 2 December 2026, because the design
    /// depended on it: `--allowedTools Write` together with `--add-dir` does
    /// **not** keep a write inside the folder. The run overwrote a file one
    /// level above it and said so. With `Write(<dir>/**)` the same attempt is
    /// refused and a write inside still goes through. The path has to be a
    /// Windows path with forward slashes (`C:/Users/…`): a backslash path does
    /// not match, and neither does a `/c/Users/…` one.
    ///
    /// Empty means the rules are the names in `tools`, which is what every run
    /// that only reads wants.
    pub allow: &'a [String],
    /// A folder the run may read from, besides its own.
    /// The permission server to put every call these rules do not grant to,
    /// as the config file naming it (`hiwings-hook mcp`, in the hook crate).
    ///
    /// With one, the turn sends no `--tools` at all: the island is the
    /// boundary rather than a list, which is only safe because there is
    /// somebody there to answer. Without one the turn is sealed instead, and
    /// anything that would ask is refused.
    pub gate: Option<&'a Path>,
    pub read_dir: Option<&'a Path>,
    /// Where the run starts. None puts it in hi-wings's own empty relay
    /// folder, which is right for a question about nothing in particular —
    /// but a run given a folder to look at has to *stand* in it, or
    /// "the current directory" is that empty folder and it answers that there
    /// are no files. Found the hard way: the folder was granted, the tools
    /// were granted, and Plume still said it saw nothing.
    pub work_dir: Option<&'a Path>,
    pub timeout: Duration,
}

/// The Claude Code CLI, when it is installed — the ablest one found, not
/// simply the first on PATH.
///
/// Measured on this machine, 3 December 2026, because a folder turn was
/// refusing every write: 2.1.92 sat in `~/.local/bin` ahead of 2.1.319 under
/// npm, and it does not understand a permission rule carrying a path. With
/// `Write(<dir>/**)` it refuses a write **inside** the folder just as it
/// refuses one outside — so *Travailler* could not change a single file. The
/// newer CLI, same folder, same rule, corrected the file. One `--help` tells
/// them apart, so the run goes to the one that can do the work.
pub fn exe() -> Option<PathBuf> {
    static CHOSEN: OnceLock<Option<PathBuf>> = OnceLock::new();
    CHOSEN
        .get_or_init(|| {
            let found: Vec<PathBuf> = platform::cli_candidates("claude").into_iter().map(behind_shim).collect();
            let first = found.first().cloned();
            let able = found.into_iter().find(|path| help_of(path).contains(RULES_WITH_PATHS));
            match (able, first) {
                (Some(able), Some(first)) if able != first => {
                    crate::log::line(format!(
                        "agent: {} understands folder rules, {} does not, so the abler one answers",
                        able.display(),
                        first.display()
                    ));
                    Some(able)
                }
                (Some(able), _) => Some(able),
                (None, first) => first,
            }
        })
        .clone()
}

/// The flag whose presence marks a CLI new enough to take a permission rule
/// with a path in it, which is the whole of the folder's confinement.
const RULES_WITH_PATHS: &str = "--permission-prompt-tool";

/// The program an npm `.cmd` shim calls, when it names one that is there.
///
/// A shim is a batch file, and Rust refuses to pass a batch file an argument
/// holding a newline — "batch file arguments are invalid", which is every
/// single turn, because `--system-prompt` is a paragraph. The shim is nine
/// lines and the last one runs `"%dp0%\...\claude.exe" %*`, so the executable
/// it points at is taken and run directly: no batch, no quoting, no Node.
/// Anything unexpected leaves the path as it was.
fn behind_shim(path: PathBuf) -> PathBuf {
    let batch = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    if !batch {
        return path;
    }
    let (Ok(text), Some(dir)) = (std::fs::read_to_string(&path), path.parent()) else {
        return path;
    };
    let here = dir.display().to_string();
    for line in text.lines() {
        for quoted in line.split('"').skip(1).step_by(2) {
            if !quoted.to_ascii_lowercase().ends_with(".exe") {
                continue;
            }
            let real = PathBuf::from(quoted.replace("%dp0%\\", &format!("{here}\\")).replace("%dp0%", &here));
            if real.is_file() {
                return real;
            }
        }
    }
    path
}

/// What one CLI's `--help` prints, or nothing if it cannot be asked.
fn help_of(exe: &Path) -> String {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--help");
    platform::no_console(&mut cmd);
    cmd.output().map(|out| String::from_utf8_lossy(&out.stdout).into_owned()).unwrap_or_default()
}

pub fn available() -> bool {
    exe().is_some()
}

/// Whether the installed CLI knows a flag, read once from its own `--help`.
///
/// Two installs can sit side by side — an older `~/.local/bin/claude.exe` and
/// a newer npm one — and `exe()` takes whichever comes first, so "the CLI has
/// this flag" is not something to assume. Measured on 3 December 2026: 2.1.92
/// lists only `--permission-mode`, and passing it `--permission-prompts` made
/// every single turn fail with `unknown option '--permission-prompts'`.
/// A flag that is not there is simply not sent.
pub fn supports(flag: &str) -> bool {
    static HELP: OnceLock<String> = OnceLock::new();
    HELP.get_or_init(|| exe().as_deref().map(help_of).unwrap_or_default()).contains(flag)
}

/// The models offered in the picker when Claude Code answers.
pub fn models() -> Vec<ModelInfo> {
    MODELS.iter().map(|(id, label)| ModelInfo { id: (*id).into(), label: (*label).into() }).collect()
}

/// Runs `claude -p` once and returns the text of its answer, or why there is none.
pub async fn ask(request: &Request<'_>) -> Result<String, String> {
    let exe = exe().ok_or_else(|| t("Claude Code is not installed."))?;
    let workdir = match request.work_dir {
        Some(dir) => dir.to_path_buf(),
        None => settings::local_dir().join("relay"),
    };
    std::fs::create_dir_all(&workdir).map_err(|e| e.to_string())?;

    let mut cmd = tokio::process::Command::new(&exe);
    cmd.args(args(request, supports("--permission-prompts")))
        .current_dir(&workdir)
        .env_remove("CLAUDECODE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // An npm install is a `#!/usr/bin/env node` script: its own folder first on
    // PATH so it finds its Node, as codex_plan.rs does for Codex.
    if let Some(dir) = exe.parent() {
        let mut dirs = vec![dir.to_path_buf()];
        if let Some(path) = std::env::var_os("PATH") {
            dirs.extend(std::env::split_paths(&path));
        }
        if let Ok(joined) = std::env::join_paths(dirs) {
            cmd.env("PATH", joined);
        }
    }
    platform::no_console(cmd.as_std_mut());

    let mut child = cmd.spawn().map_err(|e| tf("Could not start Claude Code: {error}", &[("error", &e.to_string())]))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(request.prompt.as_bytes()).await.map_err(|e| e.to_string())?;
    }
    let output = tokio::time::timeout(request.timeout, child.wait_with_output())
        .await
        .map_err(|_| t("Claude Code took too long to answer."))?
        .map_err(|e| e.to_string())?;
    parse(&output.stdout).map_err(|err| {
        let stderr = String::from_utf8_lossy(&output.stderr);
        match stderr.trim() {
            "" => err,
            detail => format!("{err} ({})", detail.lines().last().unwrap_or(detail)),
        }
    })
}

fn args(request: &Request<'_>, seal: bool) -> Vec<OsString> {
    let mut out: Vec<OsString> = [
        "-p",
        "--output-format",
        "json",
        "--model",
        request.model,
        "--system-prompt",
        request.system,
    ]
    .iter()
    .map(OsString::from)
    .collect();
    // `--tools` is a grant, not an inventory: a tool named there runs without
    // ever asking. That is why a gated turn sends none — with `Bash` in the
    // list no permission is ever requested and the card never comes.
    if !request.tools.is_empty() {
        out.push("--tools".into());
        out.push(request.tools.join(",").into());
    }
    let rules: String = if request.allow.is_empty() {
        request.tools.join(",")
    } else {
        request.allow.join(",")
    };
    if !rules.is_empty() {
        out.push("--allowedTools".into());
        out.push(rules.into());
    }
    if let Some(dir) = request.read_dir {
        out.push("--add-dir".into());
        out.push(dir.as_os_str().to_owned());
    }
    for flag in ["--setting-sources", "", "--strict-mcp-config", "--no-session-persistence", "--disable-slash-commands"] {
        out.push(flag.into());
    }
    match request.gate {
        // Everything the rules above do not grant becomes a card in the
        // island. `manual` is what makes the CLI ask at all; the choices are
        // acceptEdits, auto, bypassPermissions, manual, dontAsk and plan, and
        // a word that is not one of them passes in silence.
        Some(config) => {
            out.push("--mcp-config".into());
            out.push(config.as_os_str().to_owned());
            out.push("--permission-prompt-tool".into());
            out.push(format!("mcp__{GATE_SERVER}__{GATE_TOOL}").into());
            out.push("--permission-mode".into());
            out.push("manual".into());
        }
        // Nobody is there to answer a permission prompt: this run has no
        // console and no host. `none` makes anything that would ask be
        // refused instead, which is why a rule with a path is a real
        // boundary -- without it the prompt would be the boundary, and there
        // is nobody to answer it.
        //
        // An older CLI has no such flag, and sending it one fails the whole
        // turn. Measured on 2.1.92: a call outside the rules is refused there
        // anyway ("blocked pending your permission", and the file stayed
        // unwritten), so the boundary holds without the seal.
        None if seal => {
            out.push("--permission-prompts".into());
            out.push("none".into());
        }
        None => {}
    }
    out
}

/// The answer's text from `claude -p --output-format json`.
fn parse(stdout: &[u8]) -> Result<String, String> {
    let json: Value = serde_json::from_slice(stdout).map_err(|_| t("Claude Code gave no answer."))?;
    let result = json.get("result").and_then(Value::as_str).unwrap_or("").trim();
    if json.get("is_error").and_then(Value::as_bool).unwrap_or(false) {
        let why = if result.is_empty() { t("Claude Code could not answer.") } else { result.to_string() };
        return Err(why);
    }
    if result.is_empty() {
        return Err(t("No response text."));
    }
    Ok(result.to_string())
}

/// One chat turn as a single prompt: the earlier plain turns, the context the
/// first question carries, then the question.
pub fn chat_prompt(history: &[Value], first: bool, context: Option<&ChatContext>, query: &str) -> String {
    let mut out = String::new();
    if !history.is_empty() {
        out.push_str("The conversation so far:\n<conversation>\n");
        for turn in history {
            let role = turn.get("role").and_then(Value::as_str).unwrap_or("user");
            let text = turn.get("content").and_then(Value::as_str).unwrap_or("");
            out.push_str(&format!("<{role}>\n{text}\n</{role}>\n"));
        }
        out.push_str("</conversation>\n\nThe user's new message:\n");
    }
    match context.filter(|_| first) {
        Some(ChatContext::File { name, path }) => {
            out.push_str(&format!("File: {name} (read it at {path})\n\n"));
        }
        Some(ChatContext::Window { app_name, title, url }) => {
            out.push_str(&chat::window_line(app_name, title, url.as_deref()));
            out.push_str("\n\n");
        }
        None => {}
    }
    out.push_str(query);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn strings(args: &[OsString]) -> Vec<String> {
        args.iter().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn a_run_loads_no_settings_and_only_the_tools_it_is_given() {
        let request = Request {
            model: "claude-x",
            system: "sys",
            prompt: "hi",
            tools: &[],
            allow: &[],
            gate: None,
            read_dir: None,
            work_dir: None,
            timeout: Duration::from_secs(1),
        };
        let a = strings(&args(&request, true));
        assert_eq!(&a[..7], ["-p", "--output-format", "json", "--model", "claude-x", "--system-prompt", "sys"]);
        // No names, so no `--tools` at all: an empty list would have been a
        // grant of nothing, which is not the same as asking for nothing.
        assert!(!a.contains(&"--tools".to_string()));
        assert!(!a.contains(&"--allowedTools".to_string()));
        assert!(!a.contains(&"--add-dir".to_string()));
        let sources = a.iter().position(|x| x == "--setting-sources").unwrap();
        assert_eq!(a[sources + 1], "");
        for flag in ["--strict-mcp-config", "--no-session-persistence", "--disable-slash-commands"] {
            assert!(a.contains(&flag.to_string()), "{flag}");
        }

        let inbox = PathBuf::from("/tmp/inbox");
        let request = Request { tools: &["WebSearch", "Read"], read_dir: Some(&inbox), ..request };
        let a = strings(&args(&request, true));
        let named = a.iter().position(|x| x == "--tools").unwrap();
        assert_eq!(a[named + 1], "WebSearch,Read");
        let allowed = a.iter().position(|x| x == "--allowedTools").unwrap();
        assert_eq!(a[allowed + 1], "WebSearch,Read");
        let dir = a.iter().position(|x| x == "--add-dir").unwrap();
        assert_eq!(a[dir + 1], "/tmp/inbox");
        // Nobody can answer a prompt, so anything that would ask is refused.
        let prompts = a.iter().position(|x| x == "--permission-prompts").unwrap();
        assert_eq!(a[prompts + 1], "none");
    }

    #[test]
    fn a_rule_with_a_path_is_what_goes_to_allowed_tools_when_there_is_one() {
        // The names and the rules are two different things, and conflating
        // them is what let a writing run out of its folder: `--tools` says
        // what exists, `--allowedTools` says what is permitted, and only the
        // second can carry a path. Measured against the installed CLI.
        let rules = ["Read".to_string(), "Write(C:/repos/x/**)".to_string()];
        let request = Request {
            model: "claude-x",
            system: "sys",
            prompt: "hi",
            tools: &["Read", "Write"],
            allow: &rules,
            gate: None,
            read_dir: None,
            work_dir: None,
            timeout: Duration::from_secs(1),
        };
        let a = strings(&args(&request, true));
        let named = a.iter().position(|x| x == "--tools").unwrap();
        assert_eq!(a[named + 1], "Read,Write", "--tools takes bare names");
        let allowed = a.iter().position(|x| x == "--allowedTools").unwrap();
        assert_eq!(a[allowed + 1], "Read,Write(C:/repos/x/**)");
    }

    #[test]
    fn a_gated_run_names_no_tool_and_sends_every_other_call_to_the_island() {
        // Measured, and it overturned the obvious design: a tool named in
        // `--tools` runs without ever asking, so a gated turn names none.
        // What may run unasked is the rules, and everything else becomes a
        // card. `manual` is what makes the CLI ask at all.
        let rules = ["Read".to_string(), "Write(C:/repos/x/**)".to_string()];
        let config = PathBuf::from("/tmp/plume-gate.json");
        let request = Request {
            model: "claude-x",
            system: "sys",
            prompt: "hi",
            tools: &[],
            allow: &rules,
            gate: Some(&config),
            read_dir: None,
            work_dir: None,
            timeout: Duration::from_secs(1),
        };
        let a = strings(&args(&request, true));
        assert!(!a.contains(&"--tools".to_string()), "a name there would skip the card");
        let allowed = a.iter().position(|x| x == "--allowedTools").unwrap();
        assert_eq!(a[allowed + 1], "Read,Write(C:/repos/x/**)");
        let cfg = a.iter().position(|x| x == "--mcp-config").unwrap();
        assert_eq!(a[cfg + 1], "/tmp/plume-gate.json");
        let gate = a.iter().position(|x| x == "--permission-prompt-tool").unwrap();
        assert_eq!(a[gate + 1], "mcp__hiwings__approve");
        let mode = a.iter().position(|x| x == "--permission-mode").unwrap();
        assert_eq!(a[mode + 1], "manual");
        // The sealed run's refusal would make the card pointless: there is
        // somebody to ask now.
        assert!(!a.contains(&"--permission-prompts".to_string()));
    }

    #[test]
    fn an_npm_shim_hands_over_the_program_it_calls() {
        // Rust will not pass a batch file an argument holding a newline, and
        // `--system-prompt` is a paragraph: every turn died with "batch file
        // arguments are invalid" the moment the npm install was chosen.
        let dir = std::env::temp_dir().join(format!("hiwings-shim-{}", std::process::id()));
        let real = dir.join("bin").join("claude.exe");
        std::fs::create_dir_all(real.parent().unwrap()).unwrap();
        std::fs::write(&real, b"not really a program").unwrap();
        let shim = dir.join("claude.cmd");
        std::fs::write(&shim, "@ECHO off\r\nSET dp0=%~dp0\r\n\"%dp0%\\bin\\claude.exe\"   %*\r\n").unwrap();
        assert_eq!(behind_shim(shim.clone()), real);

        // A shim naming something that is not there is left alone: a path
        // that does not exist would fail later and say nothing useful.
        std::fs::write(&shim, "@ECHO off\r\n\"%dp0%\\bin\\gone.exe\" %*\r\n").unwrap();
        assert_eq!(behind_shim(shim.clone()), shim);
        // And a real program is never second-guessed.
        assert_eq!(behind_shim(real.clone()), real);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_cli_without_the_seal_flag_is_not_sent_it() {
        // One unknown flag fails the whole turn, and David had two installs:
        // 2.1.92 first on PATH, 2.1.319 in npm. Every chat turn answered
        // "unknown option '--permission-prompts'" until the flag was asked
        // for instead of assumed.
        let request = Request {
            model: "claude-x",
            system: "sys",
            prompt: "hi",
            tools: &["Read"],
            allow: &[],
            gate: None,
            read_dir: None,
            work_dir: None,
            timeout: Duration::from_secs(1),
        };
        let a = strings(&args(&request, false));
        assert!(!a.contains(&"--permission-prompts".to_string()));
        // What does the confining is the rule, and that is still there.
        let allowed = a.iter().position(|x| x == "--allowedTools").unwrap();
        assert_eq!(a[allowed + 1], "Read");
    }

    #[test]
    fn the_answer_or_the_error_comes_from_the_result_field() {
        assert_eq!(parse(br#"{"type":"result","is_error":false,"result":" Hi "}"#).unwrap(), "Hi");
        assert_eq!(parse(br#"{"is_error":true,"result":"Not logged in"}"#).unwrap_err(), "Not logged in");
        assert_eq!(parse(br#"{"is_error":true}"#).unwrap_err(), "Claude Code could not answer.");
        assert_eq!(parse(br#"{"is_error":false,"result":"  "}"#).unwrap_err(), "No response text.");
        assert_eq!(parse(b"[claude-code:unrecognized_model]").unwrap_err(), "Claude Code gave no answer.");
    }

    #[test]
    fn the_prompt_carries_the_history_then_the_context_then_the_question() {
        assert_eq!(chat_prompt(&[], true, None, "q"), "q");
        let history = vec![json!({"role":"user","content":"a"}), json!({"role":"assistant","content":"b"})];
        let p = chat_prompt(&history, false, None, "c");
        assert_eq!(
            p,
            "The conversation so far:\n<conversation>\n<user>\na\n</user>\n<assistant>\nb\n</assistant>\n</conversation>\n\nThe user's new message:\nc"
        );
        let file = ChatContext::File { name: "a.pdf".into(), path: "/inbox/a.pdf".into() };
        assert_eq!(chat_prompt(&[], true, Some(&file), "why?"), "File: a.pdf (read it at /inbox/a.pdf)\n\nwhy?");
        assert!(chat_prompt(&history, false, Some(&file), "why?").ends_with("message:\nwhy?"));
        let win = ChatContext::Window { app_name: "Code".into(), title: "main.rs".into(), url: None };
        assert_eq!(chat_prompt(&[], true, Some(&win), "q"), "Context — App: Code, Window: main.rs\n\nq");
    }

    #[test]
    fn the_picker_offers_the_same_models_as_the_settings() {
        let ids: Vec<String> = models().into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["claude-opus-5", "claude-sonnet-5", "claude-haiku-4-5"]);
    }
}
