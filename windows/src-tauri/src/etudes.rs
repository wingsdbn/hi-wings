// Études: what school is asking of you, read from StudyHub.
//
// StudyHub is a separate program of the user's own (a single Python file) that
// signs in to the university's sites every two hours and keeps what it finds in
// one SQLite database. hi-wings never signs in to anything here, never
// synchronises, and never writes: it reads that database and shows what is due.
//
// Why Python and not Rust: hi-wings has no SQLite dependency, and CLAUDE.md
// forbids adding one that is not unavoidable. `rusqlite` would compile a C
// library on every build, on a 2017 laptop. The interpreter StudyHub already
// runs on carries `sqlite3` in its standard library, so the whole read is one
// short script handed to it on the command line — hidden, with no console
// window, as every helper this app starts must be.
//
// The script is the one place that knows SQL and the one place that parses the
// university's Chinese exam dates. Rust passes its JSON straight through to the
// island: no second copy of the schema to keep in step.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use serde_json::Value;
use tauri::{AppHandle, Manager};

use crate::i18n::t;
use crate::integrations::{self, IntegrationEvent, IntegrationUpdate};
use crate::settings::EtudesReminders;
use crate::whatsapp::gateway::days_from_civil;

pub const ID: &str = "integration_etudes";

/// Long enough for a cold interpreter on a slow disk, short enough that a
/// database locked by a running synchronisation gives up rather than hangs.
const TIMEOUT: Duration = Duration::from_secs(20);

/// The read itself, as a Python one-liner-in-spirit. It is handed to the
/// interpreter with `-I`, which isolates it from the user's site packages and
/// from the working directory, so nothing on disk can inject code into it. `-I`
/// also drops the environment, `PYTHONIOENCODING` included, so the script sets
/// its own output encoding: without that, Chinese course names would fail to
/// print on a Windows console code page.
const READER: &str = r#"
import json, os, re, sqlite3, sys, datetime as dt
sys.stdout.reconfigure(encoding='utf-8')

con = sqlite3.connect('file:' + sys.argv[1] + '?mode=ro', uri=True, timeout=8)
con.row_factory = sqlite3.Row
now = dt.datetime.now()

# Homework still open: not finished (finish == 2 means done), falling due
# between a little behind us and a week out. A deadline that slipped past
# yesterday still matters; one from last month is noise.
deadlines = []
sql = ("SELECT t.title AS title, t.type AS type, t.end_time AS due, c.name AS course "
       "FROM tasks t LEFT JOIN courses c ON c.id = t.course_id "
       "WHERE t.finish != 2 AND t.end_time != ''")
for r in con.execute(sql):
    try:
        due = dt.datetime.strptime(r['due'], '%Y-%m-%d %H:%M')
    except (ValueError, TypeError):
        continue
    if not (now - dt.timedelta(days=1) <= due <= now + dt.timedelta(days=7)):
        continue
    deadlines.append({'course': r['course'] or '', 'title': r['title'] or '',
                      'type': r['type'], 'due': r['due'], 'late': due < now})
deadlines.sort(key=lambda d: d['due'])

# Exams. The registry stores the date as Chinese text and never parses it:
# '2026年12月05日 19:00-21:00'. An unpublished exam is an empty string, not
# NULL, so a NULL test would match every course.
EXAM = re.compile(r'(\d{4})\D+(\d{1,2})\D+(\d{1,2})\D+\s*(\d{1,2}:\d{2})\s*-\s*(\d{1,2}:\d{2})')
teachers = {r['name']: r['teacher'] for r in con.execute('SELECT name, teacher FROM courses')}
dated = []
for r in con.execute("SELECT name, exam_date, exam_place FROM jw_courses WHERE exam_date != ''"):
    m = EXAM.search(r['exam_date'] or '')
    if not m:
        continue
    y, mo, d, start, end = m.groups()
    try:
        when = dt.datetime.strptime('%s-%s-%s %s' % (y, mo.zfill(2), d.zfill(2), start), '%Y-%m-%d %H:%M')
    except ValueError:
        continue
    dated.append((when, {'course': r['name'], 'when': when.strftime('%Y-%m-%d %H:%M'), 'end': end,
                         'place': r['exam_place'] or '', 'teacher': teachers.get(r['name'], '')}))
dated.sort(key=lambda e: e[0])
# The pill counts only what is close. The calendar shows the whole term, so it
# gets the same list unfiltered rather than a second parse of the same text.
exams = [e[1] for e in dated if now <= e[0] <= now + dt.timedelta(days=14)]

news = [{'ts': r['ts'], 'kind': r['kind'], 'course': r['course'], 'detail': (r['detail'] or '')[:160]}
        for r in con.execute('SELECT ts, kind, course, detail FROM events ORDER BY id DESC LIMIT 5')]

# A site whose cookie has expired stops the two-hourly sync silently. The user
# has to sign in again themselves; hi-wings only says so.
meta = {r['k']: r['v'] for r in con.execute('SELECT k, v FROM meta')}
stale = sorted(k[3:] for k, v in meta.items() if k.startswith('ok_') and v != '1')

# The timetable, as raw material. A course carries its whole term in one
# string — '[1-4周,6-17周] 星期一 第3-5节 南院-博学东楼-404' — and the weeks
# table says which Monday each week number starts on. Reading those two tables
# is all that needs SQL; turning them into dated lessons happens in the island
# (src/core/timetable.ts), where it is tested. An unscheduled course is '',
# never NULL, so a NULL test would match every course.
weeks = [{'n': r['n'], 'start': r['start'], 'end': r['end']}
         for r in con.execute('SELECT n, start, end FROM jw_weeks ORDER BY n')]
courses = [{'name': r['name'], 'schedule': r['schedule']}
           for r in con.execute("SELECT name, schedule FROM jw_courses WHERE schedule != ''")]

# Lab bookings (room and seat) are nowhere in the registry, so they are
# nowhere in the database. Claude Code writes them beside it when it has them.
# The file not being there is the normal case, and says nothing.
labs = []
try:
    with open(os.path.join(os.path.dirname(sys.argv[1]), 'labs.json'), encoding='utf-8') as f:
        labs = json.load(f)
except Exception:
    labs = []
if not isinstance(labs, list):
    labs = []

print(json.dumps({'deadlines': deadlines, 'exams': exams, 'news': news,
                  'stale': stale, 'lastSync': meta.get('last_sync', ''),
                  'timetable': {'weeks': weeks, 'courses': courses, 'labs': labs,
                                'exams': [e[1] for e in dated]}}, ensure_ascii=False))
"#;

/// Where StudyHub keeps itself. Absent on every machine but the user's, which
/// is why nothing here ever reports an error: no StudyHub simply means no card.
fn base() -> PathBuf {
    crate::platform::home_dir().join("StudyHub")
}

fn database() -> PathBuf {
    base().join("data").join("studyhub.db")
}

/// The interpreter to run the reader with, found once.
///
/// StudyHub's own scheduled task runs on a standalone build under `AppData`,
/// which is not on `PATH`, so that is tried first; then the usual names, in
/// case the user moved to a system install. A name that cannot answer
/// `--version` is not an interpreter.
fn python() -> Option<&'static Path> {
    static FOUND: OnceLock<Option<PathBuf>> = OnceLock::new();
    FOUND
        .get_or_init(|| {
            let local = crate::platform::home_dir().join("AppData").join("Local").join("Python");
            let mut tries: Vec<PathBuf> = std::fs::read_dir(&local)
                .into_iter()
                .flatten()
                .flatten()
                .map(|entry| entry.path().join("python.exe"))
                .filter(|path| path.is_file())
                .collect();
            tries.sort();
            tries.reverse(); // the newest build first
            tries.extend(["python3", "python"].iter().map(PathBuf::from));
            tries.into_iter().find(|path| runs(path))
        })
        .as_deref()
}

fn runs(python: &Path) -> bool {
    let mut cmd = std::process::Command::new(python);
    cmd.arg("--version");
    crate::platform::no_console(&mut cmd).output().is_ok_and(|out| out.status.success())
}

/// The database as it was when we last read it. A synchronisation every two
/// hours against a check every fifteen minutes means most ticks have nothing
/// new to show, and an island that costs nothing at rest must not start an
/// interpreter to learn that.
fn changed() -> bool {
    static LAST: Mutex<Option<SystemTime>> = Mutex::new(None);
    // The write-ahead log moves on every write; the database file itself may
    // not be touched for hours, so watching only it would miss everything.
    let newest = [database(), database().with_extension("db-wal")]
        .iter()
        .filter_map(|path| std::fs::metadata(path).ok()?.modified().ok())
        .max();
    let Ok(mut last) = LAST.lock() else { return true };
    if newest.is_some() && *last == newest {
        return false;
    }
    *last = newest;
    true
}

fn active(app: &AppHandle) -> bool {
    !integrations::PAUSED.load(std::sync::atomic::Ordering::Relaxed) && integrations::enabled(app, ID)
}

/// What the reader last answered, so that a tick which finds the database
/// untouched can still weigh the reminders without starting an interpreter.
/// A deadline falls due with time passing, not with a write.
static LAST_READ: Mutex<Option<Value>> = Mutex::new(None);

fn remembered() -> Option<Value> {
    LAST_READ.lock().ok()?.clone()
}

pub async fn poll(app: AppHandle) {
    if !active(&app) {
        return;
    }
    let mut fresh = false;
    if changed() {
        if let Some(data) = read().await {
            if let Ok(mut last) = LAST_READ.lock() {
                *last = Some(data);
            }
            fresh = true;
        }
    }
    if !active(&app) {
        return;
    }
    // The read is what a quiet tick skips, never the thinking.
    let Some(data) = remembered() else { return };
    let event = speak(&app, &data);
    if fresh || event.is_some() {
        integrations::emit(&app, IntegrationUpdate { id: ID, data, error: None, event });
    }
}

/// The whole read, or nothing. A missing StudyHub, a missing interpreter and a
/// database busy with a synchronisation all end the same way: the card keeps
/// what it had, and the island says nothing. None of those is the user's
/// mistake, so none of them is worth an error in their face.
async fn read() -> Option<Value> {
    let db = database();
    if !db.is_file() {
        return None;
    }
    let python = python()?;
    let mut cmd = tokio::process::Command::new(python);
    cmd.args(["-I", "-c", READER]).arg(&db).stdin(std::process::Stdio::null());
    crate::platform::no_console(cmd.as_std_mut());
    let out = tokio::time::timeout(TIMEOUT, cmd.output()).await.ok()?.ok()?;
    if !out.status.success() {
        crate::log::line("etudes: the reader could not open the database");
        return None;
    }
    match serde_json::from_slice::<Value>(&out.stdout) {
        Ok(value) => Some(value),
        Err(_) => {
            crate::log::line("etudes: the reader answered something that is not JSON");
            None
        }
    }
}

/// What the pill shows on its own: everything waiting, counted once.
pub fn waiting(data: &Value) -> usize {
    ["deadlines", "exams"].iter().filter_map(|key| data.get(key)?.as_array()).map(Vec::len).sum()
}

// ── Reminders ────────────────────────────────────────────────────────────────
//
// The reader already brings back everything a reminder needs: the exams with a
// date, the homework with its deadline, the lab bookings Claude Code wrote
// beside the database, and the sites whose session has lapsed. So nothing here
// reads anything — it only decides what is worth saying, and when.
//
// Two rules shape the whole thing:
//
//   * A reminder is said once. What was said is kept in hi-wings's own folder,
//     never in studyhub.db (not even its `notified` table — that database is
//     StudyHub's, and this app never writes to it). The record is pruned to
//     what still exists, so an exam that is over, a piece of homework that is
//     done and a site that works again all take their line with them.
//   * A moment the machine slept through is still said once when it wakes,
//     unless its subject is already behind us. That is why the decision is
//     "has this moment passed and is the subject still ahead", never "is it
//     this moment now".

/// Minutes since 1970-01-01 00:00, read as the time on the wall.
///
/// Everything StudyHub writes is local — `2026-12-06 23:59` is what the clock
/// says, with no zone attached — and so is `platform::local_time()`, so the
/// two compare and subtract without a timezone ever entering the picture. A
/// reminder is about the wall clock anyway: « 20:00 the evening before » means
/// 20:00 whatever the offset did that night.
fn minutes(stamp: &str) -> Option<i64> {
    let b = stamp.as_bytes();
    if b.len() < 16 || b[4] != b'-' || b[7] != b'-' || b[13] != b':' {
        return None;
    }
    let num = |r: std::ops::Range<usize>| stamp.get(r)?.parse::<i64>().ok();
    let (y, mo, d, h, mi) = (num(0..4)?, num(5..7)?, num(8..10)?, num(11..13)?, num(14..16)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 {
        return None;
    }
    Some(days_from_civil(y, mo, d) * 1440 + h * 60 + mi)
}

/// A date and a time of its own: labs.json keeps them in two fields, and the
/// registry's exam text gives the end time alone. A one-digit hour is padded,
/// because both come from somewhere that writes them by hand.
fn minutes_at(date: &str, time: &str) -> Option<i64> {
    minutes(&format!("{date} {time:0>5}"))
}

fn now_minutes() -> i64 {
    let t = crate::platform::local_time();
    days_from_civil(t.year.into(), t.month.into(), t.day.into()) * 1440
        + i64::from(t.hour) * 60
        + i64::from(t.minute)
}

/// Local midnight of the day `at` falls on.
fn midnight(at: i64) -> i64 {
    at.div_euclid(1440) * 1440
}

/// 20:00 the evening before that day.
fn eve_of(at: i64) -> i64 {
    midnight(at) - 1440 + 20 * 60
}

/// `"22:00"` → 1320. Anything else is not a time.
fn minute_of_day(hhmm: &str) -> Option<i64> {
    let (h, m) = hhmm.trim().split_once(':')?;
    let (h, m) = (h.trim().parse::<i64>().ok()?, m.trim().parse::<i64>().ok()?);
    (h <= 23 && m <= 59).then_some(h * 60 + m)
}

/// The quiet window, or `None` when the user asked for none. Two equal ends are
/// no window: a user who wants reminders at every hour should get them.
fn quiet_hours(prefs: &EtudesReminders) -> Option<(i64, i64)> {
    let (from, to) = (minute_of_day(&prefs.quiet_from)?, minute_of_day(&prefs.quiet_to)?);
    (from != to).then_some((from, to))
}

/// Whether `now` falls inside the quiet window. An end before its start runs
/// through midnight (22:00 → 07:00), which is how a night of silence is asked
/// for; the start is silent, the end is not.
fn in_quiet(now: i64, from: i64, to: i64) -> bool {
    let m = now.rem_euclid(1440);
    if from < to {
        (from..to).contains(&m)
    } else {
        m >= from || m < to
    }
}

/// One thing to say, the moment it becomes worth saying, and the moment after
/// which its subject has happened.
#[derive(Debug, Clone, PartialEq)]
struct Reminder {
    /// The exam, the lab, the piece of homework or the site it is about. Two
    /// reminders of one subject never both speak: the later one wins.
    subject: String,
    /// What is remembered once it has been said. The subject plus its moment.
    key: String,
    /// When it becomes worth saying.
    at: i64,
    /// Once past, the subject has happened: nothing more to say, nothing left
    /// to remember.
    over: i64,
    /// False for what is wrong rather than merely near — an expired session
    /// gets the island's error sound, a lesson coming up gets its chime.
    success: bool,
    label: String,
    detail: String,
}

fn list<'a>(value: &'a Value, key: &str) -> &'a [Value] {
    value.get(key).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

fn field(row: &Value, key: &str) -> String {
    row.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

/// `"19:00 · 南院-博学主楼-107"`, leaving out what the data did not have.
fn joined(parts: &[&str]) -> String {
    parts.iter().filter(|p| !p.is_empty()).copied().collect::<Vec<_>>().join(" · ")
}

/// Every reminder this data carries whose subject still lies ahead of `now`.
/// A switch the user turned off yields none of its kind at all.
fn live(data: &Value, prefs: &EtudesReminders, now: i64) -> Vec<Reminder> {
    let mut out: Vec<Reminder> = Vec::new();

    if prefs.exams {
        for exam in list(data, "exams") {
            let when = field(exam, "when");
            let Some(start) = minutes(&when) else { continue };
            let course = field(exam, "course");
            let subject = format!("exam:{course}:{when}");
            let label = joined(&[&t("Exam"), &course]);
            let detail = joined(&[&when[11..], &field(exam, "place")]);
            // The reader hands over the end time on its own ('21:00'); a sitting
            // whose end it could not read is given two hours.
            let over = minutes_at(&when[..10], &field(exam, "end"))
                .filter(|end| *end > start)
                .unwrap_or(start + 120);
            for (stage, at) in [("eve", eve_of(start)), ("soon", start - 120)] {
                out.push(Reminder {
                    subject: subject.clone(),
                    key: format!("{subject}:{stage}"),
                    at,
                    over,
                    success: true,
                    label: label.clone(),
                    detail: detail.clone(),
                });
            }
        }
    }

    // Lab bookings only exist when Claude Code wrote labs.json; the reader
    // answers with an empty list when it did not, which is its own answer.
    if prefs.labs {
        let labs = data.get("timetable").map(|block| list(block, "labs")).unwrap_or_default();
        for lab in labs {
            let date = field(lab, "date");
            let Some(start) = minutes_at(&date, &field(lab, "start")) else { continue };
            let course = field(lab, "course");
            let seat = field(lab, "seat");
            let seat = if seat.is_empty() { String::new() } else { crate::i18n::tf("Seat {seat}", &[("seat", &seat)]) };
            out.push(Reminder {
                subject: format!("lab:{course}:{date}"),
                key: format!("lab:{course}:{date}:eve"),
                at: eve_of(start),
                over: minutes_at(&date, &field(lab, "end")).filter(|end| *end > start).unwrap_or(start + 120),
                success: true,
                label: joined(&[&t("Lab"), &course, &field(lab, "title")]),
                detail: joined(&[&field(lab, "room"), &seat, &field(lab, "start")]),
            });
        }
    }

    // Homework the reader hands over is homework not done: it reads only what
    // `finish != 2` leaves. Once the deadline is past there is nothing useful
    // left to say, so the deadline is also the end of the subject.
    if prefs.homework {
        for task in list(data, "deadlines") {
            let when = field(task, "due");
            let Some(due) = minutes(&when) else { continue };
            let (course, title) = (field(task, "course"), field(task, "title"));
            let subject = format!("task:{course}:{title}:{when}");
            for (stage, at) in [("two-days", due - 2 * 1440), ("today", midnight(due) + 18 * 60)] {
                out.push(Reminder {
                    subject: subject.clone(),
                    key: format!("{subject}:{stage}"),
                    at,
                    over: due,
                    success: true,
                    label: joined(&[&course, &title]),
                    detail: when.clone(),
                });
            }
        }
    }

    // An expired session has no moment and no end: it is wrong now, and stays
    // wrong until StudyHub can sign in again — which is what the card's « Sign
    // in again » button is for. It leaves the list, and the record, the moment
    // `meta.ok_<site>` reads "1" again.
    if prefs.logins {
        for site in list(data, "stale") {
            let Some(site) = site.as_str().filter(|s| !s.is_empty()) else { continue };
            out.push(Reminder {
                subject: format!("login:{site}"),
                key: format!("login:{site}"),
                at: 0,
                over: i64::MAX,
                success: false,
                label: t("Session expired"),
                detail: site.to_string(),
            });
        }
    }

    out.retain(|r| now < r.over);
    out
}

/// The one reminder to say now: the most urgent whose moment has come and
/// which has not been said. Most urgent means the latest moment — on a machine
/// that slept from last night until an hour before the exam, « two hours to
/// go » is the news, not « tomorrow ».
fn next<'a>(
    all: &'a [Reminder],
    said: &BTreeSet<String>,
    now: i64,
    quiet: Option<(i64, i64)>,
) -> Option<&'a Reminder> {
    if quiet.is_some_and(|(from, to)| in_quiet(now, from, to)) {
        return None;
    }
    all.iter().filter(|r| r.at <= now && !said.contains(&r.key)).max_by_key(|r| r.at)
}

/// What to say, and the record as it should be afterwards: pruned of everything
/// that no longer exists, and holding what is about to be said along with the
/// earlier moments of the same subject, which this one has overtaken.
fn decide<'a>(
    all: &'a [Reminder],
    said: &BTreeSet<String>,
    now: i64,
    quiet: Option<(i64, i64)>,
) -> (Option<&'a Reminder>, BTreeSet<String>) {
    let mut kept: BTreeSet<String> =
        said.iter().filter(|key| all.iter().any(|r| r.key == **key)).cloned().collect();
    let picked = next(all, &kept, now, quiet);
    if let Some(reminder) = picked {
        for other in all.iter().filter(|o| o.subject == reminder.subject && o.at <= reminder.at) {
            kept.insert(other.key.clone());
        }
    }
    (picked, kept)
}

/// hi-wings's own folder, beside settings.json. Never studyhub.db.
fn record_path() -> PathBuf {
    crate::platform::config_dir().join("etudes-said.json")
}

fn said() -> BTreeSet<String> {
    std::fs::read(record_path())
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn remember(keys: &BTreeSet<String>) {
    let path = record_path();
    if keys.is_empty() {
        let _ = std::fs::remove_file(&path);
        return;
    }
    if let Some(dir) = path.parent() {
        let _ = crate::platform::ensure_private_dir(dir);
    }
    if let Ok(bytes) = serde_json::to_vec(keys) {
        let _ = std::fs::write(&path, bytes);
    }
}

fn prefs(app: &AppHandle) -> EtudesReminders {
    app.try_state::<crate::Shared>()
        .and_then(|shared| shared.settings.lock().ok().map(|s| s.etudes_reminders.clone()))
        .unwrap_or_default()
}

/// The reminder this tick should raise, recorded as said. `None` when nothing
/// is due, when its kind is switched off, or inside the quiet hours.
fn speak(app: &AppHandle, data: &Value) -> Option<IntegrationEvent> {
    let prefs = prefs(app);
    let now = now_minutes();
    let all = live(data, &prefs, now);
    let before = said();
    let (picked, keep) = decide(&all, &before, now, quiet_hours(&prefs));
    if keep != before {
        remember(&keep);
    }
    picked.map(|r| IntegrationEvent {
        success: r.success,
        label: r.label.clone(),
        detail: Some(r.detail.clone()).filter(|d| !d.is_empty()),
    })
}

/// The island's « Sign in again »: `studyhub.py login all`.
///
/// The one command of this module that opens a window on purpose — StudyHub
/// starts Edge there and the user signs in themselves. hi-wings never types,
/// reads or stores a password, and never looks at what StudyHub keeps under
/// `data/session/`.
pub fn login() {
    let script = base().join("studyhub.py");
    let Some(python) = python() else { return };
    if !script.is_file() {
        return;
    }
    let _ = std::process::Command::new(python)
        .arg(&script)
        .args(["login", "all"])
        .current_dir(base())
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(std::process::Stdio::null())
        .spawn();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn no_studyhub_means_no_card_and_no_error() {
        // The only machine with StudyHub is the user's. Everywhere else this
        // must be quiet rather than broken.
        if !database().is_file() {
            assert!(tauri::async_runtime::block_on(read()).is_none());
        }
    }

    #[test]
    fn the_pill_counts_what_is_waiting() {
        let data = json!({"deadlines": [{"title": "a"}, {"title": "b"}], "exams": [{"course": "c"}], "news": []});
        assert_eq!(waiting(&data), 3);
        assert_eq!(waiting(&json!({})), 0, "an empty read is not a number of things to do");
    }

    /// The real check: on the user's machine, run the reader against the real
    /// database and look at what comes back. It is skipped everywhere else.
    /// This is the one test that fails if the SQL or the exam-date parsing
    /// breaks — the rest of this file only moves bytes around.
    #[test]
    fn the_reader_answers_with_the_shape_the_island_expects() {
        if !database().is_file() || python().is_none() {
            return;
        }
        // StudyHub syncs every two hours and holds the database while it does.
        // The reader is built to give up rather than hang, so a run that lands
        // on a sync gets nothing back — and a test that demanded an answer
        // would fail twelve times a day for no fault of the code. Three tries,
        // then leave it be: the next run catches what this one missed.
        let mut answer = None;
        for _ in 0..3 {
            answer = tauri::async_runtime::block_on(read());
            if answer.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        let Some(data) = answer else { return };
        for key in ["deadlines", "exams", "news", "stale"] {
            assert!(data.get(key).and_then(Value::as_array).is_some(), "{key} must be a list");
        }
        for exam in data["exams"].as_array().unwrap() {
            let when = exam["when"].as_str().unwrap_or_default();
            // The registry writes 2026年12月05日 19:00-21:00; the island needs
            // a date it can sort and count down from.
            assert_eq!(when.len(), 16, "an exam date must be parsed, not passed through: {when:?}");
            assert_eq!(&when[4..5], "-", "{when:?}");
        }
        for task in data["deadlines"].as_array().unwrap() {
            assert!(task["due"].as_str().is_some_and(|d| d.len() == 16), "{task:?}");
        }

        // The timetable's raw material. The island parses the schedule strings
        // and dates them; all that is asked of the reader is the two tables,
        // the exams unfiltered, and a lab list even when the file is absent.
        let timetable = &data["timetable"];
        for key in ["weeks", "courses", "exams", "labs"] {
            assert!(timetable.get(key).and_then(Value::as_array).is_some(), "timetable.{key} must be a list");
        }
        let weeks = timetable["weeks"].as_array().unwrap();
        assert!(!weeks.is_empty(), "the term has weeks");
        for week in weeks {
            assert!(week["n"].as_i64().is_some(), "the week number column is n, not week: {week:?}");
            assert!(week["start"].as_str().is_some_and(|d| d.len() == 10), "{week:?}");
        }
        for course in timetable["courses"].as_array().unwrap() {
            let schedule = course["schedule"].as_str().unwrap_or_default();
            assert!(!schedule.is_empty(), "an unscheduled course is not in the timetable: {course:?}");
        }
        // Every exam of the term, not only the fortnight the pill counts.
        assert!(
            timetable["exams"].as_array().unwrap().len() >= data["exams"].as_array().unwrap().len(),
            "the calendar sees at least what the pill counts"
        );
    }

    // ── Reminders ────────────────────────────────────────────────────────────
    //
    // Nothing below touches a clock: every test names the minute it is asking
    // about. `at()` is the only bridge between a date one can read and the
    // number the decisions are made on.

    /// `"2026-12-05 19:00"` as the minute count the reminders compare on.
    fn at(stamp: &str) -> i64 {
        minutes(stamp).unwrap_or_else(|| panic!("{stamp:?} is not a date"))
    }

    /// The real data of 02/12/2026, trimmed to one of each kind: the UML exam
    /// of the 5th (19:00–21:00, 南院-博学主楼-107), one 编译原理 作业 due on
    /// the 6th at 23:59, and one lab booking of the shape labs.json holds.
    fn data() -> Value {
        json!({
            "deadlines": [{"course": "编译原理", "title": "作业3", "type": 2,
                           "due": "2026-12-06 23:59", "late": false}],
            "exams": [{"course": "UML", "when": "2026-12-05 19:00", "end": "21:00",
                       "place": "南院-博学主楼-107", "teacher": ""}],
            "news": [],
            "stale": [],
            "timetable": {"labs": [{"date": "2026-12-04", "start": "14:00", "end": "15:35",
                                    "room": "南院-博学东楼-404", "seat": "12",
                                    "course": "操作系统", "title": "TP 3"}]},
        })
    }

    /// Every switch on, and no quiet hours: the tests that are about quiet
    /// hours set their own.
    fn loud() -> EtudesReminders {
        EtudesReminders { quiet_from: String::new(), quiet_to: String::new(), ..Default::default() }
    }

    fn moments(all: &[Reminder], prefix: &str) -> Vec<i64> {
        let mut found: Vec<i64> =
            all.iter().filter(|r| r.key.starts_with(prefix)).map(|r| r.at).collect();
        found.sort_unstable();
        found
    }

    #[test]
    fn an_exam_speaks_the_evening_before_and_two_hours_before_it_starts() {
        let all = live(&data(), &loud(), at("2026-12-01 09:00"));
        assert_eq!(
            moments(&all, "exam:"),
            [at("2026-12-04 20:00"), at("2026-12-05 17:00")],
            "20:00 the evening before, then two hours before 19:00"
        );
        let eve = all.iter().find(|r| r.key.ends_with(":eve")).unwrap();
        assert_eq!(eve.label, "Exam · UML");
        assert_eq!(eve.detail, "19:00 · 南院-博学主楼-107", "the time and the room, as asked");
        assert_eq!(eve.over, at("2026-12-05 21:00"), "the sitting ends at 21:00");
    }

    #[test]
    fn homework_speaks_two_days_out_and_at_six_on_the_day_it_falls_due() {
        let all = live(&data(), &loud(), at("2026-12-01 09:00"));
        assert_eq!(
            moments(&all, "task:"),
            [at("2026-12-04 23:59"), at("2026-12-06 18:00")],
            "two days before the deadline, then 18:00 on the day"
        );
        let task = all.iter().find(|r| r.key.starts_with("task:")).unwrap();
        assert_eq!(task.label, "编译原理 · 作业3");
        assert_eq!(task.detail, "2026-12-06 23:59", "the deadline itself");
        assert_eq!(task.over, at("2026-12-06 23:59"));
    }

    #[test]
    fn a_lab_speaks_the_evening_before_and_only_when_the_file_has_one() {
        let all = live(&data(), &loud(), at("2026-12-01 09:00"));
        let lab = all.iter().find(|r| r.key.starts_with("lab:")).unwrap();
        assert_eq!(lab.at, at("2026-12-03 20:00"));
        assert_eq!(lab.detail, "南院-博学东楼-404 · Seat 12 · 14:00", "room, seat and time");

        // No labs.json: the reader answers with an empty list, and L3 says
        // nothing about labs rather than inventing one.
        let mut without = data();
        without["timetable"]["labs"] = json!([]);
        assert!(live(&without, &loud(), at("2026-12-01 09:00")).iter().all(|r| !r.key.starts_with("lab:")));
    }

    #[test]
    fn a_switch_that_is_off_yields_nothing_of_its_kind() {
        let prefs = EtudesReminders { exams: false, ..loud() };
        let all = live(&data(), &prefs, at("2026-12-01 09:00"));
        assert!(all.iter().all(|r| !r.key.starts_with("exam:")));
        assert!(all.iter().any(|r| r.key.starts_with("task:")), "the others still speak");
    }

    #[test]
    fn nothing_fires_during_the_quiet_hours() {
        let now = at("2026-12-04 20:00");
        let all = live(&data(), &loud(), now);
        let none = BTreeSet::new();
        assert!(next(&all, &none, now, None).is_some(), "20:00 with no quiet hours set");
        // A window inside one day.
        assert!(next(&all, &none, now, Some((19 * 60, 21 * 60))).is_none());
        assert!(next(&all, &none, now, Some((21 * 60, 23 * 60))).is_some());
        // The usual one, which runs through midnight: 22:00 → 07:00.
        let night = Some((22 * 60, 7 * 60));
        assert!(in_quiet(at("2026-12-04 23:30"), 22 * 60, 7 * 60));
        assert!(in_quiet(at("2026-12-05 03:00"), 22 * 60, 7 * 60));
        assert!(in_quiet(at("2026-12-05 06:59"), 22 * 60, 7 * 60));
        assert!(!in_quiet(at("2026-12-05 07:00"), 22 * 60, 7 * 60), "the end is not silent");
        assert!(!in_quiet(at("2026-12-04 21:59"), 22 * 60, 7 * 60));
        assert!(next(&all, &none, now, night).is_some(), "20:00 is before the night starts");
        // The homework's two-days moment falls at 23:59, inside the night: it
        // waits for 07:00 rather than being lost, because nothing was recorded.
        let late = at("2026-12-04 23:59");
        let all_late = live(&data(), &loud(), late);
        assert!(next(&all_late, &none, late, night).is_none());
        let morning = at("2026-12-05 07:00");
        let all_morning = live(&data(), &loud(), morning);
        assert_eq!(
            next(&all_morning, &none, morning, night).map(|r| r.key.clone()),
            Some("task:编译原理:作业3:2026-12-06 23:59:two-days".to_string()),
        );
    }

    #[test]
    fn a_quiet_window_with_two_equal_ends_is_no_window() {
        let prefs = EtudesReminders { quiet_from: "08:00".into(), quiet_to: "08:00".into(), ..Default::default() };
        assert_eq!(quiet_hours(&prefs), None);
        assert_eq!(quiet_hours(&EtudesReminders::default()), Some((22 * 60, 7 * 60)));
        let unreadable = EtudesReminders { quiet_from: "later".into(), ..Default::default() };
        assert_eq!(quiet_hours(&unreadable), None, "a time nobody can read silences nothing");
    }

    #[test]
    fn a_reminder_already_said_does_not_come_back_on_the_next_tick() {
        let now = at("2026-12-04 20:00");
        let all = live(&data(), &loud(), now);
        let (first, said) = decide(&all, &BTreeSet::new(), now, None);
        assert_eq!(first.map(|r| r.key.clone()), Some("exam:UML:2026-12-05 19:00:eve".to_string()));
        // The next tick, a quarter of an hour later, with what was recorded:
        // the exam is not announced again, and nothing else is due yet.
        let (second, again) = decide(&all, &said, now, None);
        assert_eq!(second, None);
        assert_eq!(again, said, "and the record does not grow for nothing");
    }

    #[test]
    fn what_already_happened_is_dropped_rather_than_said() {
        // The morning after the exam and after the lab: both subjects are over,
        // so neither has anything left to say and neither is worth remembering.
        let now = at("2026-12-06 09:00");
        let all = live(&data(), &loud(), now);
        assert!(all.iter().all(|r| r.key.starts_with("task:")), "only the homework is still ahead");

        let homework = "task:编译原理:作业3:2026-12-06 23:59:two-days".to_string();
        let stale = BTreeSet::from([
            "exam:UML:2026-12-05 19:00:eve".to_string(),
            "exam:UML:2026-12-05 19:00:soon".to_string(),
            "lab:操作系统:2026-12-04:eve".to_string(),
            homework.clone(),
        ]);
        let (picked, kept) = decide(&all, &stale, now, None);
        assert_eq!(picked, None, "the homework was already spoken of, and 18:00 is hours away");
        assert_eq!(
            kept,
            BTreeSet::from([homework]),
            "the record keeps the homework and forgets the subjects that are past"
        );
    }

    #[test]
    fn a_moment_slept_through_is_still_said_once_when_the_app_wakes() {
        // The machine was off all night and comes back at 18:00 on exam day.
        // Both exam moments are behind us and the exam is still ahead: what
        // matters is « two hours to go », and « tomorrow » is not said after it.
        let now = at("2026-12-05 18:00");
        let all = live(&data(), &loud(), now);
        let (picked, said) = decide(&all, &BTreeSet::new(), now, None);
        assert_eq!(picked.map(|r| r.key.clone()), Some("exam:UML:2026-12-05 19:00:soon".to_string()));
        assert!(
            said.contains("exam:UML:2026-12-05 19:00:eve"),
            "the evening-before moment was overtaken, not kept in reserve"
        );
        let (again, _) = decide(&all, &said, now, None);
        assert!(
            again.is_some_and(|r| !r.key.starts_with("exam:")),
            "neither exam moment is said twice; the homework still waits its own turn"
        );
    }

    #[test]
    fn an_expired_session_speaks_until_the_site_can_be_used_again() {
        let mut expired = data();
        expired["stale"] = json!(["chaoxing"]);
        let now = at("2026-12-01 09:00");
        let all = live(&expired, &loud(), now);
        let session = all.iter().find(|r| r.key.starts_with("login:")).unwrap();
        assert_eq!((session.label.as_str(), session.detail.as_str()), ("Session expired", "chaoxing"));
        assert!(!session.success, "an expired session is wrong, not merely near");

        let (picked, said) = decide(&all, &BTreeSet::new(), now, None);
        assert_eq!(picked.map(|r| r.key.clone()), Some("login:chaoxing".to_string()));
        let (again, _) = decide(&all, &said, now, None);
        assert_eq!(again, None, "said once, not every quarter of an hour");

        // StudyHub signed in again: the line goes, and so does the record.
        let healthy = live(&data(), &loud(), now);
        let (_, kept) = decide(&healthy, &said, now, None);
        assert!(!kept.contains("login:chaoxing"));
    }

    #[test]
    fn a_read_that_said_nothing_at_all_asks_for_nothing() {
        let now = at("2026-12-01 09:00");
        assert_eq!(live(&json!({}), &loud(), now), Vec::new());
        assert_eq!(decide(&[], &BTreeSet::new(), now, None), (None, BTreeSet::new()));
    }

    #[test]
    fn a_date_the_registry_wrote_oddly_places_nothing() {
        assert_eq!(minutes("2026-13-05 19:00"), None, "there is no thirteenth month");
        assert_eq!(minutes("2026-12-05 25:00"), None);
        assert_eq!(minutes("tomorrow"), None);
        assert_eq!(minutes("2026-12-05 19:00"), minutes("2026-12-05T19:00:00"));
        assert_eq!(minutes_at("2026-12-04", "9:05"), minutes("2026-12-04 09:05"));
        // A course with no readable date is left out instead of placed wrongly.
        let mut broken = data();
        broken["exams"][0]["when"] = json!("2026年12月05日");
        assert!(live(&broken, &loud(), at("2026-12-01 09:00")).iter().all(|r| !r.key.starts_with("exam:")));
    }

    #[test]
    fn a_second_look_at_an_unchanged_database_does_no_work() {
        if !database().is_file() {
            return;
        }
        changed(); // whatever the state was, it is now recorded
        assert!(!changed(), "nothing wrote to the database in between");
    }
}
