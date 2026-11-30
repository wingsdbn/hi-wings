// What hi-wings keeps about you from one conversation to the next.
//
// There is no index, no database and no embedding model. The facts are short
// lines the model itself chose to keep, and the whole set is small enough to
// read through on every turn. An answer may end with a line of its own
//
//     [[remember: David's machine has 8 GB of RAM]]
//
// which never reaches the screen: harvest() cuts it out and stores it.
// recall() then puts back the facts that share words with the new question,
// newest first, within a budget, so the model opens every conversation
// already knowing who it is talking to.
//
// Everything lives in memory.json under platform::local_dir(), written whole
// to a temporary sibling then renamed over the old one, so a crash never
// leaves half a file. Nothing in it leaves the machine except the lines sent
// to whichever model answers — which is where they came from.

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// Beyond this the oldest facts are dropped: about 100 KB of JSON at most.
const MAX_FACTS: usize = 400;
/// A fact is one sentence. A model that writes an essay gets it cut.
const MAX_FACT_CHARS: usize = 240;
/// How much of the memory one turn may carry, in characters.
const RECALL_BUDGET: usize = 1600;
/// Two facts per reply: a model that marks everything fills the memory with noise.
const MAX_PER_REPLY: usize = 2;
/// A memory.json larger than this was not written by us: set it aside.
const MAX_FILE_BYTES: u64 = 8 << 20;

/// What a marker begins with. Public so a view that streams an answer as it
/// arrives can stop at one being written (local_chat::progressive_filter)
/// instead of showing it for a second and taking it back.
pub const MARKER_START: &str = "[[remember";
const MARKER: &str = "[[remember:";

/// One thing worth keeping, as the model wrote it.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Fact {
    pub text: String,
    /// Seconds since 1970, when it was first learned.
    pub at: i64,
}

/// How the model is told to write a fact down. Part of every system prompt,
/// so the chat and the voice fill the same memory.
///
/// Measured against llama3.2:3b on 2026-11-30, four questions at a time:
/// - a polite "end your reply with" was ignored turn after turn;
/// - stated as a rule with a worked example, it was obeyed — but the model
///   copied the example's content as if it were a fact, and invented one out
///   of a request for a joke. Both are false facts, which is worse than no
///   memory at all. Hence `grounded()`, and hence an example in the user's
///   own language rather than a tidy English sentence to lift.
/// Keep the firmness and the example: without them a small model never writes
/// the line at all. Remeasure on the 3B before softening any of it.
pub const INSTRUCTIONS: &str = "\n\nMEMORY — this is a rule, not advice. Your reply MUST end with a last line in this exact form whenever the user's own message tells you something about them that still matters next week — their name, their work, their machine, their tools, a preference, a decision they made:\n[[remember: one short sentence]]\nExample — the user says \"je suis sur Windows avec 16 Go\", your reply ends with:\n[[remember: Il est sur Windows avec 16 Go]]\nWrite the line in the user's own language, reusing their own words, and write only what they actually told you in that message — never what you guessed, and never the example above. If their message holds nothing durable about them, write no such line. At most two lines per reply, and never mention them or talk about remembering: they are cut out before the user sees your reply.";

// ── The file ──────────────────────────────────────────────────────────────────

fn path() -> PathBuf {
    crate::platform::local_dir().join("memory.json")
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Every fact, oldest first. A file that cannot be read is no memory, not an
/// error: hi-wings answers without it rather than refusing to answer.
pub fn load() -> Vec<Fact> {
    read_facts(&path())
}

fn read_facts(path: &Path) -> Vec<Fact> {
    let usable = std::fs::metadata(path).map(|m| m.len() <= MAX_FILE_BYTES).unwrap_or(false);
    if !usable {
        return Vec::new();
    }
    match std::fs::read(path).ok().and_then(|b| serde_json::from_slice::<Vec<Fact>>(&b).ok()) {
        Some(facts) => facts,
        // Keep what could not be read, never write over it unseen.
        None => {
            let aside = path.with_extension(format!("json.unusable-{}", now()));
            let _ = std::fs::rename(path, aside);
            Vec::new()
        }
    }
}

/// Whole file to a temporary sibling, flushed, then renamed over the old one.
fn write_facts(path: &Path, facts: &[Fact]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        crate::platform::ensure_private_dir(dir)?;
    }
    let json = serde_json::to_vec(facts).map_err(|e| std::io::Error::new(ErrorKind::InvalidData, e))?;
    let temp = path.with_extension(format!("json.hiwings-{}", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options
        .open(&temp)
        .and_then(|mut file| {
            file.write_all(&json)?;
            file.sync_all()
        })
        .and_then(|()| std::fs::rename(&temp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

// ── Writing ───────────────────────────────────────────────────────────────────

/// Adds `text` unless the memory already holds it. Nothing is written for a
/// fact that is empty, or that only repeats one already there.
pub fn remember(text: &str) {
    let path = path();
    let mut facts = read_facts(&path);
    if add(&mut facts, text, now()) {
        let _ = write_facts(&path, &facts);
    }
}

/// True when `facts` changed. Pure, so the rules are testable without a disk.
fn add(facts: &mut Vec<Fact>, text: &str, at: i64) -> bool {
    let text = clip(text.trim());
    if text.is_empty() {
        return false;
    }
    if facts.iter().any(|f| f.text.eq_ignore_ascii_case(&text)) {
        return false;
    }
    facts.push(Fact { text, at });
    // The newest are the ones worth keeping: the oldest go first.
    if facts.len() > MAX_FACTS {
        let cut = facts.len() - MAX_FACTS;
        facts.drain(..cut);
    }
    true
}

/// At most `MAX_FACT_CHARS`, never cutting a character in half.
fn clip(text: &str) -> String {
    match text.char_indices().nth(MAX_FACT_CHARS) {
        None => text.to_string(),
        Some((at, _)) => text[..at].trim_end().to_string(),
    }
}

/// Takes every `[[remember: …]]` out of `answer` and keeps the ones that
/// `question` backs up. Returns what the user should see: the markers are cut
/// wherever they are, so one left mid-sentence by a small model never reaches
/// the screen, whether or not the fact in it was kept.
pub fn harvest(question: &str, answer: &str) -> String {
    let (clean, found) = split_markers(answer);
    for fact in found.iter().filter(|f| grounded(question, f)).take(MAX_PER_REPLY) {
        remember(fact);
    }
    clean
}

/// True when the fact has a word in common with what the user just said.
///
/// The model proposes; this decides. Measured on llama3.2:3b: left to itself
/// a small model copies the example out of its own instructions as though it
/// were a fact, and invents one ("David travaille en Chine") out of a request
/// for a joke. A false memory is worse than none — it is repeated back as
/// certain, turn after turn, and the user has to find it in a settings panel
/// to be rid of it. So a fact that shares nothing with the message that was
/// supposed to produce it is dropped. This is why INSTRUCTIONS asks for the
/// user's own language and their own words: a fact translated away from what
/// they wrote has nothing left to match on.
fn grounded(question: &str, fact: &str) -> bool {
    let asked = words(question);
    words(fact).iter().any(|w| asked.contains(w))
}

/// The answer without its markers, and what they said. Pure: harvest() is
/// this plus the writing.
fn split_markers(answer: &str) -> (String, Vec<String>) {
    let mut clean = String::with_capacity(answer.len());
    let mut found = Vec::new();
    let mut rest = answer;
    while let Some(start) = rest.find(MARKER) {
        clean.push_str(&rest[..start]);
        let body = &rest[start + MARKER.len()..];
        // A model that forgets the closing brackets ends the fact at its line.
        let (fact, after) = match body.find("]]") {
            Some(end) => (&body[..end], &body[end + 2..]),
            None => match body.find('\n') {
                Some(end) => (&body[..end], &body[end..]),
                None => (body, ""),
            },
        };
        let fact = fact.trim().trim_end_matches(']').trim();
        if !fact.is_empty() {
            found.push(fact.to_string());
        }
        rest = after;
    }
    clean.push_str(rest);
    (clean.trim().to_string(), found)
}

// ── Reading ───────────────────────────────────────────────────────────────────

/// What the model is told it knows, for this question. Empty while the memory
/// is: a first conversation carries nothing.
pub fn recall(question: &str) -> String {
    block(&load(), question)
}

/// The facts worth carrying, most useful first, within `RECALL_BUDGET`.
/// Pure, so the choice is testable without a disk.
fn block(facts: &[Fact], question: &str) -> String {
    let chosen = choose(facts, question);
    if chosen.is_empty() {
        return String::new();
    }
    let mut out = String::from(
        "\n\nWhat you already know about the user, from earlier conversations. Use it where it helps; do not recite it back or mention having it:",
    );
    for fact in chosen {
        out.push_str("\n- ");
        out.push_str(&fact.text);
    }
    out
}

/// Ordered by how many of the question's words a fact shares, then by how
/// recent it is — so a question with nothing in common still gets the newest.
///
/// ponytail: a linear scan and word overlap. At four hundred short lines that
/// costs nothing; embeddings would earn their place only well past that.
fn choose<'a>(facts: &'a [Fact], question: &str) -> Vec<&'a Fact> {
    let asked = words(question);
    let mut ranked: Vec<(usize, i64, &Fact)> = facts
        .iter()
        .map(|f| (words(&f.text).iter().filter(|w| asked.contains(*w)).count(), f.at, f))
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    let mut out = Vec::new();
    let mut used = 0;
    for (_, _, fact) in ranked {
        let cost = fact.text.chars().count() + 3;
        if used + cost > RECALL_BUDGET {
            break;
        }
        used += cost;
        out.push(fact);
    }
    out
}

/// The words worth matching on: four letters or more, lowercased. Short ones
/// ("the", "and", "pour") match everything and tell us nothing.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 4)
        .map(|w| w.to_lowercase())
        .collect()
}

// ── Settings → Chat → What hi-wings remembers ─────────────────────────────────

#[tauri::command]
pub fn memory_list() -> Vec<Fact> {
    let mut facts = load();
    // Newest first: that is the order the panel shows them in.
    facts.reverse();
    facts
}

/// Forgets one fact, named by its text — the panel has nothing else to name
/// it by, and two facts never share one.
#[tauri::command]
pub fn memory_forget(text: String) -> Result<(), String> {
    let path = path();
    let mut facts = read_facts(&path);
    let before = facts.len();
    facts.retain(|f| f.text != text);
    if facts.len() == before {
        return Ok(());
    }
    write_facts(&path, &facts).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn memory_clear() -> Result<(), String> {
    match std::fs::remove_file(path()) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fact(text: &str, at: i64) -> Fact {
        Fact { text: text.to_string(), at }
    }

    #[test]
    fn a_marker_is_kept_and_never_shown() {
        let (clean, found) = split_markers("Voilà la réponse.\n\n[[remember: David works on hi-wings]]");
        assert_eq!(clean, "Voilà la réponse.");
        assert_eq!(found, vec!["David works on hi-wings"]);
    }

    #[test]
    fn several_markers_anywhere_in_the_answer_are_all_cut_out() {
        let (clean, found) = split_markers("A [[remember: one]] B [[remember: two]] C");
        assert_eq!(clean, "A  B  C");
        assert_eq!(found, vec!["one", "two"]);
    }

    #[test]
    fn a_marker_left_unclosed_ends_at_its_line() {
        let (clean, found) = split_markers("Done.\n[[remember: the machine has 8 GB\nand more text");
        assert_eq!(clean, "Done.\n\nand more text");
        assert_eq!(found, vec!["the machine has 8 GB"]);
        // A single closing bracket, and nothing after it at all.
        let (clean, found) = split_markers("Done.\n[[remember: he prefers French]");
        assert_eq!(clean, "Done.");
        assert_eq!(found, vec!["he prefers French"]);
    }

    #[test]
    fn an_empty_marker_leaves_nothing_behind() {
        let (clean, found) = split_markers("Text.[[remember: ]]");
        assert_eq!(clean, "Text.");
        assert!(found.is_empty());
        assert_eq!(split_markers("Nothing to keep."), ("Nothing to keep.".to_string(), vec![]));
    }

    #[test]
    fn a_fact_the_user_never_said_is_dropped() {
        let asked = "Je suis David, je code hi-wings en Rust et en TypeScript.";
        // What the model actually wrote on 2026-11-30, copied out of its own
        // instructions rather than taken from the message.
        assert!(!grounded(asked, "The user works on Windows with 16 GB of RAM"));
        // And what it invented when asked for a joke.
        assert!(!grounded("Raconte-moi une blague courte.", "David travaille en Chine"));
        // What it got right is kept: the words are the user's own.
        assert!(grounded(asked, "Il code hi-wings en Rust et en TypeScript"));
        assert!(grounded("Je travaille surtout le soir.", "Il travaille surtout le soir"));
    }

    #[test]
    fn only_a_grounded_marker_reaches_the_memory_and_both_leave_the_screen() {
        let (clean, found) = split_markers("Bonjour.\n[[remember: Il code en Rust]]\n[[remember: David vit en Chine]]");
        assert_eq!(clean, "Bonjour.");
        let kept: Vec<&String> = found.iter().filter(|f| grounded("Je code en Rust", f)).collect();
        assert_eq!(kept, vec!["Il code en Rust"], "the invented one is dropped, the screen is clean either way");
    }

    #[test]
    fn the_same_fact_is_never_kept_twice() {
        let mut facts = Vec::new();
        assert!(add(&mut facts, "He answers in French", 10));
        assert!(!add(&mut facts, "he answers in french", 20));
        assert!(!add(&mut facts, "  He answers in French  ", 30));
        assert!(!add(&mut facts, "   ", 40));
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].at, 10, "the first time it was learned is the one kept");
    }

    #[test]
    fn a_fact_is_clipped_and_never_cut_mid_character() {
        let mut facts = Vec::new();
        let long = "é".repeat(MAX_FACT_CHARS + 50);
        assert!(add(&mut facts, &long, 1));
        assert_eq!(facts[0].text.chars().count(), MAX_FACT_CHARS);
        assert!(facts[0].text.chars().all(|c| c == 'é'));
    }

    #[test]
    fn past_the_cap_the_oldest_go_first() {
        let mut facts = Vec::new();
        for i in 0..MAX_FACTS + 10 {
            assert!(add(&mut facts, &format!("fact {i}"), i as i64));
        }
        assert_eq!(facts.len(), MAX_FACTS);
        assert_eq!(facts[0].text, "fact 10");
        assert_eq!(facts[MAX_FACTS - 1].text, format!("fact {}", MAX_FACTS + 9));
    }

    #[test]
    fn the_facts_sharing_the_questions_words_come_first() {
        let facts = vec![
            fact("He lives in Brussels", 1),
            fact("His machine has 8 GB of memory", 2),
            fact("He answers in French", 3),
        ];
        let chosen: Vec<&str> = choose(&facts, "how much memory does my machine have?")
            .iter()
            .map(|f| f.text.as_str())
            .collect();
        assert_eq!(chosen[0], "His machine has 8 GB of memory");
    }

    #[test]
    fn a_question_with_nothing_in_common_still_gets_the_newest_first() {
        let facts = vec![fact("old one", 1), fact("newer one", 2), fact("newest one", 3)];
        let chosen: Vec<&str> = choose(&facts, "salut").iter().map(|f| f.text.as_str()).collect();
        assert_eq!(chosen, vec!["newest one", "newer one", "old one"]);
    }

    #[test]
    fn the_budget_is_never_passed() {
        let facts: Vec<Fact> = (0..200).map(|i| fact(&format!("fact number {i} about something"), i)).collect();
        let chosen = choose(&facts, "something");
        let total: usize = chosen.iter().map(|f| f.text.chars().count() + 3).sum();
        assert!(total <= RECALL_BUDGET, "{total}");
        assert!(!chosen.is_empty());
        assert!(chosen.len() < facts.len());
    }

    #[test]
    fn an_empty_memory_adds_nothing_to_the_prompt() {
        assert_eq!(block(&[], "anything"), "");
        let block = block(&[fact("He answers in French", 1)], "anything");
        assert!(block.contains("- He answers in French"));
        assert!(block.starts_with("\n\nWhat you already know about the user"));
    }

    #[test]
    fn a_file_that_cannot_be_read_is_kept_aside_and_the_memory_is_empty() {
        let dir = std::env::temp_dir().join(format!("hiwings-memory-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("memory.json");

        assert!(read_facts(&path).is_empty(), "a memory that was never written is empty");

        let facts = vec![fact("He answers in French", 7)];
        write_facts(&path, &facts).unwrap();
        let read = read_facts(&path);
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].text, "He answers in French");
        assert_eq!(read[0].at, 7);

        std::fs::write(&path, b"{ not json").unwrap();
        assert!(read_facts(&path).is_empty());
        assert!(!path.exists(), "the unusable file was renamed aside, not left in place");
        let aside: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains("unusable"))
            .collect();
        assert_eq!(aside.len(), 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
