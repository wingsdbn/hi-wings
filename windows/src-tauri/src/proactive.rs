//! Chantier C, le canal « île » : Plume écrit le premier.
//!
//! Un battement regarde ce que l'app sait déjà — un courriel non lu d'un
//! expéditeur marqué, un rendez-vous qui approche, un agent bloqué sur une
//! approbation — demande au modèle si l'un de ces faits mérite de déranger,
//! et, au-dessus d'un seuil et sous un plafond, fait dire **une phrase** à
//! Plume dans l'île.
//!
//! Trois choses sont volontairement absentes :
//!
//! - **aucun autre canal.** L'île, et rien d'autre. Pas de WhatsApp, pas de
//!   notification Windows, pas de courriel : rien ne quitte la machine.
//! - **aucun outil.** Le modèle note et rédige ; il ne lit ni n'écrit rien.
//! - **rien par défaut.** `Proactive::on` est `false` à l'installation.
//!
//! Et une est volontairement présente : `safe()`, une vérification en Rust —
//! pas un modèle — qui refuse toute phrase portant un chemin, le contenu d'un
//! fichier ou une valeur en forme de clé (cahier §7.4).

use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, Manager};

use crate::settings::Proactive;

/// The island window listens for this and shows the sentence as a note.
pub const EVENT: &str = "plume-says";

/// No beat runs faster than this, whatever settings.json says. A beat asks the
/// model; a model asked every minute is a bill, not a helper.
pub const BEAT_FLOOR: u32 = 15;

/// How long an approval must have been waiting before it is worth a word.
const STUCK_AFTER: Duration = Duration::from_secs(10 * 60);

/// A booking closer than this is worth a word; further off, it is not news.
const SOON_MS: i64 = 2 * 60 * 60 * 1000;

/// The longest sentence Plume may say. The island's note view is one wrapping
/// line of 15px text in a card whose height is fixed; past this it is not a
/// sentence, it is a paste, and it would spill out of the card.
const MAX_CHARS: usize = 120;

/// What the island is given. One sentence, already in the user's language.
#[derive(Debug, Clone, Serialize)]
pub struct Said {
    pub text: String,
}

/// One thing Plume could speak about: a stable key, so it is said once ever,
/// and the line the model reads.
#[derive(Debug, Clone, PartialEq)]
struct Fact {
    key: String,
    line: String,
}

/// What has already been said, and how often today. The day is kept so the
/// ceiling is a ceiling per calendar day and a restart cannot reset it.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    /// `YYYY-MM-DD`, local time.
    day: String,
    count: u8,
    keys: BTreeSet<String>,
}

/// When each waiting approval was first seen. An approval answered between
/// two beats leaves this map on the next one.
static SEEN: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

/// The facts of the last beat that reached the model. Asking the same question
/// again gets the same answer, so a beat that reads nothing new is free.
static LAST_ASKED: Mutex<Option<String>> = Mutex::new(None);

/// The beat. Started from `lib.rs` beside the other loops; it runs whether the
/// island is shown or hidden, like every other poll in the app.
pub fn start(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        // Long enough that a cold start, its windows and its first polls are
        // done: the first beat should see real facts, not an empty app.
        tokio::time::sleep(Duration::from_secs(120)).await;
        loop {
            let every = prefs(&app).every_minutes.max(BEAT_FLOOR);
            beat(&app).await;
            tokio::time::sleep(Duration::from_secs(u64::from(every) * 60)).await;
        }
    });
}

fn prefs(app: &AppHandle) -> Proactive {
    app.try_state::<crate::Shared>()
        .and_then(|shared| shared.settings.lock().ok().map(|s| s.proactive.clone()))
        .unwrap_or_default()
}

/// One beat: the gates, the facts, the judgement, the sentence.
async fn beat(app: &AppHandle) {
    let prefs = prefs(app);
    if !prefs.on || crate::integrations::PAUSED.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    if let Some((from, to)) = quiet_hours(&prefs) {
        if crate::etudes::in_quiet(crate::etudes::now_minutes(), from, to) {
            return;
        }
    }
    let mut record = load();
    roll(&mut record, today());
    if record.count >= prefs.cap {
        return;
    }
    let facts: Vec<Fact> = gather(app)
        .into_iter()
        .filter(|fact| !record.keys.contains(&fact.key))
        .collect();
    if facts.is_empty() {
        return;
    }
    if !crate::claude::ready() {
        crate::log::line("proactive: nothing can judge the facts, so Plume stays quiet".to_string());
        return;
    }
    // The same facts, word for word, as the last beat that was judged: the
    // answer would be the same answer, so it is not worth a second call. A
    // booking's line counts down, so it is judged again as it draws near; a
    // mail that sat unread and unremarkable does not come back every hour.
    let asked = facts.iter().map(|f| f.line.as_str()).collect::<Vec<_>>().join("\n");
    {
        let mut held = LAST_ASKED.lock().unwrap_or_else(|e| e.into_inner());
        if held.as_deref() == Some(asked.as_str()) {
            return;
        }
        *held = Some(asked);
    }
    let Some((score, sentence)) = judge(&facts).await else { return };
    if score < prefs.threshold {
        crate::log::line(format!("proactive: {score}/10, below {}, so nothing is said", prefs.threshold));
        return;
    }
    if !safe(&sentence) {
        crate::log::line("proactive: the sentence carried a path, a file or a key, so it was dropped".to_string());
        return;
    }
    // Spoken: these facts never come back, whatever a later beat reads.
    for fact in &facts {
        record.keys.insert(fact.key.clone());
    }
    record.count += 1;
    save(&record);
    crate::log::line(format!("proactive: {score}/10, Plume speaks ({} of {} today)", record.count, prefs.cap));
    let _ = app.emit_to(crate::island::WINDOW_LABEL, EVENT, Said { text: sentence });
}

/// What the app already knows. Nothing is fetched here: every source is a
/// reading another poll has already made.
fn gather(app: &AppHandle) -> Vec<Fact> {
    let mut facts = Vec::new();
    for line in crate::mail::unread_from_marked() {
        facts.push(Fact { key: format!("mail:{line}"), line: format!("Unread mail from a marked sender — {line}") });
    }
    facts.extend(bookings(crate::calcom::remembered().as_ref(), now_ms()));
    facts.extend(stuck(app));
    facts
}

/// The bookings starting within the next two hours. Split out from `gather`
/// so a test can hand it a reading and a clock.
fn bookings(data: Option<&Value>, now: i64) -> Vec<Fact> {
    let Some(list) = data.and_then(|d| d["bookings"].as_array()) else { return Vec::new() };
    list.iter()
        .filter(|booking| booking["status"].as_str() != Some("cancelled"))
        .filter_map(|booking| {
            let id = booking["id"].as_i64()?;
            let start = booking["start"].as_str()?;
            let at = millis_of(start)?;
            let away = at - now;
            (0..=SOON_MS).contains(&away).then(|| {
                let title = booking["title"].as_str().unwrap_or("a booking");
                let minutes = away / 60_000;
                Fact { key: format!("booking:{id}"), line: format!("A booking in {minutes} minutes — {title}") }
            })
        })
        .collect()
}

/// The approvals that have been waiting longer than `STUCK_AFTER`. Only the
/// count is spoken of: what the agent asked for stays in the island.
fn stuck(app: &AppHandle) -> Vec<Fact> {
    let Some(pending) = app.try_state::<crate::pipe::Pending>() else { return Vec::new() };
    let waiting = pending.waiting();
    let now = Instant::now();
    let mut held = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = held.get_or_insert_with(HashMap::new);
    seen.retain(|id, _| waiting.contains(id));
    let mut old = Vec::new();
    for id in waiting {
        let first = *seen.entry(id.clone()).or_insert(now);
        if now.duration_since(first) >= STUCK_AFTER {
            old.push(id);
        }
    }
    if old.is_empty() {
        return Vec::new();
    }
    old.sort();
    vec![Fact {
        key: format!("approval:{}", old.join(",")),
        line: format!("{} agent request(s) have been waiting for your approval for over ten minutes", old.len()),
    }]
}

/// The judgement. The model scores the facts and writes the one sentence
/// Plume would say. It is given no tools and no files — only these lines.
async fn judge(facts: &[Fact]) -> Option<(u8, String)> {
    let lines: Vec<&str> = facts.iter().map(|f| f.line.as_str()).collect();
    let model = crate::claude::DEFAULT_MODEL;
    let answer = crate::claude::complete(model, SYSTEM, &lines.join("\n"), 256, Duration::from_secs(45))
        .await
        .map_err(|why| crate::log::line(format!("proactive: no judgement: {why}")))
        .ok()?;
    read_answer(&answer)
}

const SYSTEM: &str = "\
You are Plume, a small companion living at the top of someone's screen. \
You are deciding whether to interrupt them, which you may do at most a few times a day.

You are given facts the app has already read. Score how much interrupting is worth it, \
from 0 (it can wait, they will see it themselves) to 10 (they would be upset to miss this). \
Lean low: an assistant that speaks too often is turned off.

Answer in exactly two lines and nothing else:
line 1: the score, a whole number from 0 to 10, alone
line 2: one short sentence of at most 120 characters, addressed to them, in their own language, naming the fact

The sentence must never contain a file path, the contents of a file, an address, \
or anything shaped like a key or a token. Say what happened, not where it is stored. \
Never mention money, never propose a purchase or a transfer.";

/// `12\nTon cours commence dans une heure.` → the score, capped at 10, and the
/// sentence. `None` when the answer is not shaped as asked.
fn read_answer(answer: &str) -> Option<(u8, String)> {
    let mut lines = answer.trim().lines();
    let score: u8 = lines.next()?.trim().parse().ok()?;
    let sentence = lines.collect::<Vec<_>>().join(" ").trim().to_string();
    (!sentence.is_empty()).then_some((score.min(10), sentence))
}

/// A check in Rust, not a model (cahier §7.4): nothing Plume says may carry a
/// path, the contents of a file, or a value shaped like a key.
pub fn safe(text: &str) -> bool {
    if text.chars().count() > MAX_CHARS || text.lines().count() > 2 {
        return false;
    }
    // A backslash is a Windows path and nothing a sentence needs; `://` is a
    // URL; `C:/` is the same path with the other slash.
    if text.contains('\\') || text.contains("://") {
        return false;
    }
    if text.as_bytes().windows(3).any(|w| w[0].is_ascii_alphabetic() && w[1] == b':' && w[2] == b'/') {
        return false;
    }
    // A long run with no space, carrying both letters and digits: a key, a
    // token, a hash. No word of any language looks like that.
    !text.split_whitespace().any(|word| {
        word.chars().count() >= 24
            && word.chars().any(|c| c.is_ascii_alphabetic())
            && word.chars().any(|c| c.is_ascii_digit())
    })
}

fn quiet_hours(prefs: &Proactive) -> Option<(i64, i64)> {
    let (from, to) = (crate::etudes::minute_of_day(&prefs.quiet_from)?, crate::etudes::minute_of_day(&prefs.quiet_to)?);
    (from != to).then_some((from, to))
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or_default()
}

/// `2026-12-03T14:30:00.000Z` → milliseconds. Cal.com sends UTC ISO-8601, and
/// `chrono` is not a dependency of this app, so the fields are read by hand.
fn millis_of(iso: &str) -> Option<i64> {
    let (date, rest) = iso.split_once('T')?;
    let mut parts = date.split('-');
    let (y, m, d): (i64, i64, i64) =
        (parts.next()?.parse().ok()?, parts.next()?.parse().ok()?, parts.next()?.parse().ok()?);
    let time = rest.split(['Z', '+', '.']).next()?;
    let mut clock = time.split(':');
    let (hh, mm): (i64, i64) = (clock.next()?.parse().ok()?, clock.next()?.parse().ok()?);
    let ss: i64 = clock.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    Some((days_from_civil(y, m, d) * 86_400 + hh * 3600 + mm * 60 + ss) * 1000)
}

/// Howard Hinnant's days-from-civil: the number of days from 1970-01-01.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Today, local, as `YYYY-MM-DD`. The ceiling is a ceiling per calendar day
/// where David is, not per UTC day.
fn today() -> String {
    let t = crate::platform::local_time();
    format!("{:04}-{:02}-{:02}", t.year, t.month, t.day)
}

fn record_path() -> PathBuf {
    crate::platform::config_dir().join("proactive-said.json")
}

fn load() -> Record {
    std::fs::read(record_path()).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default()
}

fn save(record: &Record) {
    let path = record_path();
    if let Some(dir) = path.parent() {
        let _ = crate::platform::ensure_private_dir(dir);
    }
    if let Ok(bytes) = serde_json::to_vec(record) {
        let _ = std::fs::write(&path, bytes);
    }
}

/// A new day empties the ceiling and the keys: yesterday's mail is not news,
/// and a fact that comes back tomorrow may be worth a word again.
fn roll(record: &mut Record, today: String) {
    if record.day != today {
        record.day = today;
        record.count = 0;
        record.keys.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_sentence_carrying_a_path_a_file_or_a_key_is_refused() {
        assert!(safe("Ton cours de maths commence dans une heure."));
        assert!(safe("Deux demandes attendent ton accord depuis dix minutes."));
        // A Windows path, the one the agent folder is full of.
        assert!(!safe("J'ai lu C:\\Users\\Administrator\\notes.txt pour toi."));
        // The same path with the other slash.
        assert!(!safe("Regarde C:/Users/Administrator/notes.txt."));
        // A URL.
        assert!(!safe("C'est sur https://example.com/secret."));
        // Something shaped like a key.
        assert!(!safe("La clé est sk4ant9api3key7value2abcdefgh."));
        // A file's contents, not a sentence.
        assert!(!safe(&"a ".repeat(100)));
        assert!(!safe("Une ligne.\nUne autre.\nUne troisième."));
    }

    #[test]
    fn the_judgement_is_read_as_a_score_and_one_sentence() {
        assert_eq!(
            read_answer("8\nTon cours commence dans une heure."),
            Some((8, "Ton cours commence dans une heure.".to_string()))
        );
        // Over ten is held at ten, never trusted as written.
        assert_eq!(read_answer("99\nQuelque chose."), Some((10, "Quelque chose.".to_string())));
        // Not shaped as asked: nothing is said at all.
        assert_eq!(read_answer("Je pense que oui."), None);
        assert_eq!(read_answer("7"), None);
        assert_eq!(read_answer(""), None);
    }

    #[test]
    fn only_a_booking_within_two_hours_is_a_fact() {
        let now = millis_of("2026-12-03T10:00:00.000Z").unwrap();
        let data = json!({ "bookings": [
            { "id": 1, "title": "Cours de maths", "start": "2026-12-03T11:00:00.000Z", "status": "accepted" },
            { "id": 2, "title": "Trop loin",      "start": "2026-12-03T15:00:00.000Z", "status": "accepted" },
            { "id": 3, "title": "Déjà passé",     "start": "2026-12-03T09:00:00.000Z", "status": "accepted" },
            { "id": 4, "title": "Annulé",         "start": "2026-12-03T10:30:00.000Z", "status": "cancelled" },
        ]});
        let facts = bookings(Some(&data), now);
        assert_eq!(facts.len(), 1);
        assert_eq!(facts[0].key, "booking:1");
        assert!(facts[0].line.contains("Cours de maths"), "{}", facts[0].line);
        assert!(facts[0].line.contains("60 minutes"), "{}", facts[0].line);
        // No reading at all is no fact, not a panic.
        assert!(bookings(None, now).is_empty());
    }

    #[test]
    fn a_new_day_empties_the_ceiling_and_the_keys() {
        let mut record = Record { day: "2026-12-02".into(), count: 3, keys: BTreeSet::from(["mail:x".to_string()]) };
        roll(&mut record, "2026-12-02".into());
        assert_eq!(record.count, 3, "the same day keeps its ceiling");
        roll(&mut record, "2026-12-03".into());
        assert_eq!((record.count, record.keys.len()), (0, 0));
    }

    #[test]
    fn an_iso_moment_is_read_without_a_date_library() {
        assert_eq!(millis_of("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(millis_of("1970-01-02T00:00:00Z"), Some(86_400_000));
        // A leap day, and a fractional second, both as Cal.com writes them.
        assert_eq!(millis_of("2024-02-29T12:00:00.000Z"), Some(1_709_208_000_000));
        // Two hours apart, whatever the calendar in between.
        let (a, b) = (millis_of("2026-12-31T23:00:00Z").unwrap(), millis_of("2027-01-01T01:00:00Z").unwrap());
        assert_eq!(b - a, 2 * 60 * 60 * 1000);
        // Not a moment at all: nothing, never a wrong one.
        assert_eq!(millis_of("demain"), None);
        assert_eq!(millis_of("2026-12-03"), None);
    }

    #[test]
    fn the_beat_never_runs_faster_than_the_floor() {
        let quick = Proactive { every_minutes: 1, ..Default::default() };
        assert_eq!(quick.every_minutes.max(BEAT_FLOOR), BEAT_FLOOR);
        assert!(!Proactive::default().on, "nothing by default (cahier §8.2)");
    }
}
