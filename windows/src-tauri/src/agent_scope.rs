// What Plume is allowed to look at on this computer.
//
// hi-wings already runs Claude Code for a chat turn (cli_relay.rs), on a short
// leash: two tools and an empty folder of its own. This file decides whether a
// folder the user picked may be added to that leash, and nothing else — it
// grants no tool, opens no file, and runs nothing.
//
// The rule it exists for: a folder is refused unless the user can lose nothing
// by it being read. A whole drive, the profile itself, or a folder holding
// credentials is never a project, and an assistant that reads one can leak
// everything in a single sentence.
//
// Reading is not writing, and this file is only about reading. Nothing here
// grants Edit, Write or Bash; those are a later, separate decision, with an
// approval in front of them.

use std::path::{Component, Path, PathBuf};

/// Folder names that never belong to a project, wherever they appear in the
/// path: credentials, keys, browser profiles and this app's own secrets.
const NEVER_ANYWHERE: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".docker",
    ".kube",
    ".fcc",
    ".claude",
    ".config",
    "appdata",
    "widemaze-secrets",
    "credentials",
    "secrets",
];

/// The system's own folders — refused only **at the top of a drive**, the
/// only place the name means anything.
///
/// Matching these anywhere would be wrong, and the tests caught it: this
/// project's own source lives in `hi-wings\windows\`, so a blanket rule on
/// "windows" would have made it impossible to let Plume look at hi-wings
/// itself. `C:\Windows` belongs to the system; `…\hi-wings\windows` is a
/// project.
const NEVER_AT_ROOT: &[&str] =
    &["windows", "program files", "program files (x86)", "programdata", "system volume information"];

/// Why a folder was refused, in the language the user reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Not a folder, or not there any more.
    Missing,
    /// A whole drive, or the root of the filesystem.
    WholeDrive,
    /// The home folder itself, rather than something inside it.
    WholeHome,
    /// It holds, or sits inside, something that is nobody's project.
    Private,
}

impl Refusal {
    /// The sentence shown in Settings. English here, translated by `t()` in
    /// the page — the way every other message in hi-wings is written.
    pub fn message(self) -> &'static str {
        // `n_` marks the sentence for translation without translating it here
        // — the same way shortcuts.rs names its actions. Without it the
        // i18n test cannot see these strings at all, and the hand-written
        // table would look like it carried something nobody uses.
        use crate::i18n::n_;
        match self {
            Refusal::Missing => n_("There is no folder there."),
            Refusal::WholeDrive => n_("A whole drive is too much. Pick a project folder inside it."),
            Refusal::WholeHome => n_("Your home folder is too much. Pick a project folder inside it."),
            Refusal::Private => n_("That folder holds private things. Pick a project folder."),
        }
    }
}

/// The folder as hi-wings will use it, or why it was refused.
///
/// `canonicalize` is what makes the checks mean anything: a path with `..` in
/// it, or a link pointing somewhere else entirely, is resolved to where it
/// really goes before any rule is applied.
pub fn check(raw: &str) -> Result<PathBuf, Refusal> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(Refusal::Missing);
    }
    let path = std::fs::canonicalize(raw).map_err(|_| Refusal::Missing)?;
    if !path.is_dir() {
        return Err(Refusal::Missing);
    }
    if is_whole_drive(&path) {
        return Err(Refusal::WholeDrive);
    }
    if same_folder(&path, &crate::platform::home_dir()) {
        return Err(Refusal::WholeHome);
    }
    if is_private(&path) {
        return Err(Refusal::Private);
    }
    Ok(plain(path))
}

/// Windows' `canonicalize` hands back a verbatim path (`\?\C:\...`). It is
/// correct and almost nothing reads it well: it shows up in the log, it goes
/// to Claude Code as a folder to work in, and it is the first thing the user
/// sees. The plain form is the same place.
fn plain(path: PathBuf) -> PathBuf {
    let shown = path.to_string_lossy();
    match shown.strip_prefix(r"\\?\") {
        // `\\?\UNC\server\share` is a network path whose plain form is
        // `\\server\share`, not what is left after the prefix: leave it.
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => path,
    }
}

/// The folder hi-wings may look at this turn, when the user picked one that
/// still holds up. A folder that was moved, renamed or unplugged since is
/// simply not used: the turn goes on without it rather than failing.
pub fn allowed() -> Option<PathBuf> {
    let raw = crate::settings::load().agent_dir?;
    match check(&raw) {
        Ok(path) => Some(path),
        Err(why) => {
            crate::log::line(format!("agent: {raw} is not used — {}", why.message()));
            None
        }
    }
}

/// What a run may do inside that folder when it may only look: finding files,
/// searching their contents, and opening one.
pub const LOOK: &[&str] = &["Read", "Glob", "Grep"];

/// And when it may work: the same, plus changing a file **inside that folder**.
///
/// `Edit` and `Write` are not `Bash`. They cannot reach outside the folder the
/// run was given — the CLI confines the file tools to its working directories
/// — and what they do is a file, which the user can read afterwards and git can
/// show. A command can do anything, anywhere, once, and that is why it is a
/// third rung with an approval in front of it rather than a fourth name here.
pub const WORK: &[&str] = &["Read", "Glob", "Grep", "Edit", "Write"];

/// The rung the user picked, read from `agent_mode` in the settings.
///
/// Anything that is not a rung this version knows is `Look`. A settings file
/// from a newer version, an older one, or a hand edit therefore grants the
/// least, never the most: the default of a field that grants something has to
/// fall on the careful side.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Find, search, read. The default.
    Look,
    /// And change a file in the folder.
    Work,
    /// And anything else, one card at a time in the island.
    All,
}

impl Mode {
    pub fn of(setting: &str) -> Self {
        match setting.trim() {
            "work" => Self::Work,
            "all" => Self::All,
            _ => Self::Look,
        }
    }

    /// The tools this rung grants. Only ever called with a folder in hand:
    /// without one there is nothing to look at and the turn keeps the web
    /// tools it has always had (cli_relay.rs).
    pub fn tools(self) -> &'static [&'static str] {
        match self {
            Self::Look => LOOK,
            Self::Work => WORK,
            // Every tool exists, and the card is the boundary instead of a
            // list. Sending no `--tools` is what makes that possible: a tool
            // named there is *granted*, which is why `Bash` in the list never
            // reached the island at all.
            Self::All => &[],
        }
    }

    /// The permission rules for `--allowedTools`, which is a different thing
    /// from the list of tools: this is what *confines* the run.
    ///
    /// Measured on the installed CLI rather than assumed, and the measurement
    /// changed the design: `--allowedTools Write` with the folder passed as
    /// `--add-dir` let a run overwrite a file **above** that folder. Only the
    /// rule with a path in it refused the same attempt while still allowing a
    /// write inside. So reading keeps the bare names, and writing carries the
    /// folder in the rule.
    pub fn rules(self, dir: &Path) -> Vec<String> {
        let inside = format!("{}/**", rule_path(dir));
        // "Do anything" grants what "Work" grants without a card; everything
        // past that is a question for the island, not a rule.
        let granted: &[&str] = match self {
            Self::Look => LOOK,
            Self::Work | Self::All => WORK,
        };
        granted
            .iter()
            .map(|tool| match *tool {
                // The two that change a file are the two tied to the folder.
                // Read, Glob and Grep are bounded by `--add-dir`, and what
                // they could leak is the folder the user chose anyway.
                "Edit" | "Write" => format!("{tool}({inside})"),
                plain => plain.to_string(),
            })
            .collect()
    }

    /// What goes in the island's log while the run is on, so the folder and
    /// what may happen in it are never a guess.
    pub fn verb(self) -> &'static str {
        match self {
            Self::Look => "looking",
            Self::Work => "working",
            Self::All => "free to act",
        }
    }

    /// The rung as the settings write it, so the island can word the line it
    /// shows while a turn is on without knowing anything about permissions.
    pub fn rung(self) -> &'static str {
        match self {
            Self::Look => "look",
            Self::Work => "work",
            Self::All => "all",
        }
    }

    /// Whether a call this rung does not grant outright goes to the island
    /// instead of being refused. Only true for the rung that has somebody to
    /// ask: with nobody there, a question is just a slower refusal.
    pub fn asks(self) -> bool {
        matches!(self, Self::All)
    }
}

/// The rung in force for this turn. The folder is a separate question
/// (`allowed`): without one there is nothing for a rung to apply to.
pub fn mode() -> Mode {
    Mode::of(&crate::settings::load().agent_mode)
}

/// A folder as a permission rule writes it: a Windows path with forward
/// slashes, `C:/Users/...`.
///
/// Measured, not guessed. A rule holding a backslash path matches nothing,
/// and neither does the `/c/Users/...` form a shell would hand over -- and a
/// rule that matches nothing is not a loose rule, it is a run that cannot
/// write at all, which looks exactly like a bug in the feature.
fn rule_path(dir: &Path) -> String {
    dir.display().to_string().replace('\\', "/")
}

/// A path with nothing above it but the drive: `C:\`, `D:\`, `/`.
fn is_whole_drive(path: &Path) -> bool {
    path.components().all(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
}

/// The same place, whatever the spelling. Windows paths differ in case and in
/// their `\\?\` prefix after `canonicalize`.
fn same_folder(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// It is, or sits under, a folder nobody keeps a project in.
fn is_private(path: &Path) -> bool {
    let named: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(name) => Some(name.to_string_lossy().to_lowercase()),
            _ => None,
        })
        .collect();
    if named.iter().any(|n| NEVER_ANYWHERE.contains(&n.as_str())) {
        return true;
    }
    // The system's own folders, and only where they sit: first on the drive.
    named.first().is_some_and(|first| NEVER_AT_ROOT.contains(&first.as_str()))
}

/// What Settings shows under the folder field: empty when it is fine, the
/// reason when it is not. The page asks on every keystroke, so a folder that
/// cannot be used says why before it is ever saved.
#[tauri::command]
pub fn agent_dir_check(path: String) -> String {
    if path.trim().is_empty() {
        return String::new();
    }
    match check(&path) {
        Ok(_) => String::new(),
        Err(why) => crate::i18n::t(why.message()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deliberately **not** `std::env::temp_dir()`: on Windows that sits in
    /// `AppData`, which this file refuses on purpose — the rule caught its own
    /// test folder the first time it ran. A test folder has to live where a
    /// project would, so it goes beside the crate.
    fn temp(name: &str) -> PathBuf {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join(format!("scope-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_project_folder_is_allowed() {
        let dir = temp("project");
        let checked = check(dir.to_str().unwrap()).expect("a plain folder is fine");
        assert!(checked.is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_whole_drive_is_never_allowed() {
        assert!(is_whole_drive(Path::new(if cfg!(windows) { r"C:\" } else { "/" })));
        assert!(!is_whole_drive(Path::new(if cfg!(windows) { r"C:\repos" } else { "/repos" })));
        // Whatever the drive resolves to, `check` must not return it.
        for raw in [r"C:\", r"D:\", "/"] {
            assert!(check(raw).is_err(), "{raw} must never be allowed");
        }
    }

    #[test]
    fn the_home_folder_itself_is_refused_but_a_project_inside_it_is_not() {
        let home = crate::platform::home_dir();
        if home.is_dir() {
            assert_eq!(check(home.to_str().unwrap()), Err(Refusal::WholeHome));
        }
        let dir = temp("inside");
        assert!(check(dir.to_str().unwrap()).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Found by running the tests: Windows puts the temporary folder inside
    /// `AppData`, so every scratch folder there is refused — which is right.
    /// No project lives in `AppData`; browser profiles and token stores do.
    #[test]
    fn the_windows_temporary_folder_is_refused_because_it_is_inside_appdata() {
        let scratch = std::env::temp_dir();
        if scratch.components().any(|c| c.as_os_str().to_string_lossy().eq_ignore_ascii_case("AppData")) {
            assert_eq!(check(scratch.to_str().unwrap()), Err(Refusal::Private));
        }
    }

    #[test]
    fn a_folder_holding_credentials_is_refused_wherever_it_sits() {
        for raw in [
            r"C:\Users\Someone\.ssh",
            r"C:\Users\Someone\AppData\Local\hi-wings",
            r"C:\widemaze-secrets",
            r"C:\Users\Someone\.claude\projects",
            r"D:\backup\secrets\2026",
            "/home/someone/.aws/cli",
        ] {
            assert!(is_private(Path::new(raw)), "{raw} must be refused");
        }
        for raw in [r"D:\repos\mon-projet", r"C:\src\hi-wings", "/home/someone/code/app"] {
            assert!(!is_private(Path::new(raw)), "{raw} is a project and must pass");
        }
        // The system's folders are refused at the top of a drive...
        for raw in [r"C:\Windows\System32", r"C:\Program Files\app", r"D:\ProgramData"] {
            assert!(is_private(Path::new(raw)), "{raw} belongs to the system and must be refused");
        }
        // ...and only there. This project's own source sits in a folder named
        // `windows`, and the user must be able to point Plume at it.
        for raw in [
            r"C:\Users\Administrator\hi-wings\windows",
            r"C:\Users\Administrator\hi-wings\windows\src-tauri",
            r"D:\repos\app\program files",
        ] {
            assert!(!is_private(Path::new(raw)), "{raw} is a project and must pass");
        }
    }

    /// A path that climbs out with `..`, or a link pointing elsewhere, is
    /// resolved before the rules are applied — otherwise every rule above
    /// could be walked around.
    #[test]
    fn a_path_that_climbs_out_is_judged_on_where_it_really_goes() {
        let dir = temp("climb");
        let sneaky = dir.join("..").join(dir.file_name().unwrap());
        assert_eq!(
            check(sneaky.to_str().unwrap()).unwrap(),
            check(dir.to_str().unwrap()).unwrap(),
            "the same folder, however it is spelled"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nothing_at_all_is_refused_rather_than_guessed() {
        assert_eq!(check(""), Err(Refusal::Missing));
        assert_eq!(check("   "), Err(Refusal::Missing));
        assert_eq!(check(r"C:\this\does\not\exist\anywhere"), Err(Refusal::Missing));
        let dir = temp("afile");
        let file = dir.join("note.txt");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(check(file.to_str().unwrap()), Err(Refusal::Missing), "a file is not a folder");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Looking is reading. Nothing in this mode writes a file or runs a
    /// command — that is a later decision, with an approval in front of it.
    #[test]
    fn looking_never_writes_and_never_runs() {
        assert_eq!(LOOK, ["Read", "Glob", "Grep"]);
        for forbidden in ["Write", "Edit", "Bash", "Task", "NotebookEdit"] {
            assert!(!LOOK.contains(&forbidden), "{forbidden} is not looking");
        }
    }

    #[test]
    fn every_refusal_says_something_the_user_can_act_on() {
        for why in [Refusal::Missing, Refusal::WholeDrive, Refusal::WholeHome, Refusal::Private] {
            let said = why.message();
            assert!(!said.is_empty());
            assert!(said.ends_with('.'), "{said:?}");
        }
    }

    #[test]
    fn the_top_rung_names_no_tool_and_puts_the_rest_to_the_user() {
        assert_eq!(Mode::of("all"), Mode::All);
        // Nothing in `--tools`: a name there runs without a card, which is
        // exactly how `Bash` in the list never reached the island.
        assert!(Mode::All.tools().is_empty());
        // Only this rung has somebody to ask.
        assert!(Mode::All.asks());
        assert!(!Mode::Work.asks() && !Mode::Look.asks());
        // What runs unasked is what the rung below grants, folder and all.
        let dir = Path::new(r"C:\repos\x");
        assert_eq!(Mode::All.rules(dir), Mode::Work.rules(dir));
        assert!(Mode::All.rules(dir).contains(&"Write(C:/repos/x/**)".to_string()));
    }

    #[test]
    fn an_unknown_rung_grants_the_least_and_never_the_most() {
        // The one rule for a field that grants something: a settings file
        // from another version, or edited by hand, lands on the careful end.
        for setting in ["", " ", "look", "Work", "WORK", "everything", "bash", "tout-faire", "1"] {
            assert_eq!(Mode::of(setting), Mode::Look, "{setting:?} granted more than looking");
        }
        assert_eq!(Mode::of("work"), Mode::Work);
        assert_eq!(Mode::of(" work "), Mode::Work, "a stray space is not a different rung");
    }

    #[test]
    fn only_the_two_tools_that_change_a_file_carry_the_folder() {
        let dir = Path::new(r"C:\Users\dav\repos\x");

        // Looking: the bare names, and nothing to confine. `--add-dir` does
        // that, and what a read could leak is the folder the user chose.
        assert_eq!(Mode::Look.rules(dir), vec!["Read", "Glob", "Grep"]);

        // Working: Edit and Write carry the folder, because that rule is the
        // only thing that keeps them in it. Measured against the installed
        // CLI: without the path, a run wrote one level above the folder.
        assert_eq!(Mode::Work.rules(dir), vec![
            "Read".to_string(),
            "Glob".to_string(),
            "Grep".to_string(),
            "Edit(C:/Users/dav/repos/x/**)".to_string(),
            "Write(C:/Users/dav/repos/x/**)".to_string(),
        ]);

        // Forward slashes, always: a rule holding a backslash path matches no
        // file at all, which reads as the feature being broken rather than as
        // a permission being tight.
        assert!(!Mode::Work.rules(dir).iter().any(|rule| rule.contains('\\')));
    }

    #[test]
    fn working_is_looking_plus_the_two_that_write_and_never_a_command() {
        assert_eq!(LOOK, &["Read", "Glob", "Grep"]);
        for tool in LOOK {
            assert!(WORK.contains(tool), "{tool} was lost on the way to working");
        }
        assert!(WORK.contains(&"Edit") && WORK.contains(&"Write"));
        // A command is a third rung with an approval in front of it, never a
        // name added here. Nothing in this file may grant one.
        for rung in [Mode::Look, Mode::Work] {
            assert!(!rung.tools().contains(&"Bash"), "{rung:?} granted a command");
            assert!(!rung.tools().contains(&"Task"), "{rung:?} granted a sub-agent");
        }
    }
}
