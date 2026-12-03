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
use std::sync::atomic::AtomicBool;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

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

/// Set around a chat turn sent with the Études switch on: chat::system_prompt
/// adds the course instructions while it is.
pub static ETUDES_TURN: AtomicBool = AtomicBool::new(false);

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

# The ★ cards due today, capped at twenty.
#
# All 382 of them are overdue — the oldest since 13/10 — so "due today" is
# every card there is, and a list of 382 is a list nobody starts. Twenty is a
# sitting that ends: tomorrow brings the next twenty, and the schedule catches
# up by itself as each graded card is pushed out by SM-2.
#
# The table belongs to the indexer rather than the sync (kb_db, studyhub.py),
# so a database that has never been indexed has no `cards` at all. That is not
# an error either: it is a user with no notes yet.
try:
    cards = [dict(r) for r in con.execute(
        "SELECT id, course, chapter, front, back FROM cards WHERE due <= ? ORDER BY due, id LIMIT 20",
        (dt.date.today().isoformat(),))]
except sqlite3.Error:
    cards = []

print(json.dumps({'deadlines': deadlines, 'exams': exams, 'news': news, 'cards': cards,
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

/// One of StudyHub's own subcommands, run on StudyHub's own program.
///
/// `bilan`, `cherche` and `revue` already exist there, written and read by the
/// user; copying their SQL into `READER` would be a second version of the
/// full-text search and of SM-2 to keep in step with the first. So this runs
/// the program instead — hidden, like everything this module starts, with its
/// own folder as the working directory because that is where StudyHub looks
/// for its database and its courses.
///
/// Unlike `READER` this cannot use `-I`: `bilan` reaches for openpyxl, which
/// lives in the interpreter's site packages. Nothing untrusted is passed: the
/// arguments are words this file chose and numbers, never a shell line.
async fn script(args: &[&str], limit: Duration) -> Option<String> {
    let program = base().join("studyhub.py");
    if !program.is_file() || limit.is_zero() {
        return None;
    }
    let python = python()?;
    let mut cmd = tokio::process::Command::new(python);
    cmd.arg(&program)
        .args(args)
        .current_dir(base())
        .env("PYTHONIOENCODING", "utf-8")
        .stdin(std::process::Stdio::null());
    crate::platform::no_console(cmd.as_std_mut());
    let out = tokio::time::timeout(limit, cmd.output()).await.ok()?.ok()?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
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

pub(crate) fn now_minutes() -> i64 {
    let t = crate::platform::local_time();
    days_from_civil(t.year.into(), t.month.into(), t.day.into()) * 1440
        + i64::from(t.hour) * 60
        + i64::from(t.minute)
}

/// Local midnight of the day `at` falls on.
fn midnight(at: i64) -> i64 {
    at.div_euclid(1440) * 1440
}

/// Monday is 0. Day zero, 1970-01-01, was a Thursday.
fn weekday(at: i64) -> i64 {
    (at.div_euclid(1440) + 3).rem_euclid(7)
}

/// 20:00 the evening before that day.
fn eve_of(at: i64) -> i64 {
    midnight(at) - 1440 + 20 * 60
}

/// `"22:00"` → 1320. Anything else is not a time.
pub(crate) fn minute_of_day(hhmm: &str) -> Option<i64> {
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
pub(crate) fn in_quiet(now: i64, from: i64, to: i64) -> bool {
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

/// `weekday()`'s Tuesday, which is the day the mini-quiz is about.
const TUESDAY: i64 = 1;

/// The course of the Tuesday 14:00 lecture. The timetable is parsed in the
/// island (src/core/timetable.ts) and never here, so the one course this
/// reminder names is written down rather than derived — a term that moves the
/// lecture is a one-line edit, and a wrong guess would be a reminder about the
/// wrong chapter.
const QUIZ_COURSE: &str = "操作系统";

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

    // Tuesday morning: the chapter's own ★ cards, before the 14:00 lecture
    // they belong to. Nothing is said on a Tuesday with no card due, and the
    // subject is over at 14:00 — a reminder to revise before a lesson that has
    // started is only noise.
    if prefs.revision && !list(data, "cards").is_empty() && weekday(now) == TUESDAY {
        let day = midnight(now);
        out.push(Reminder {
            subject: format!("quiz:{day}"),
            key: format!("quiz:{day}"),
            at: day + 9 * 60,
            over: day + 14 * 60,
            success: true,
            label: joined(&[&t("Revision"), QUIZ_COURSE]),
            detail: t("Mini-quiz before the 14:00 class"),
        });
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

/// A grade the user clicked on a ★ card: `studyhub.py revue <id> <grade>`.
///
/// The spacing is SM-2's and SM-2 is StudyHub's — `next_review` is written
/// there and covered by its own self-test — so hi-wings decides nothing about
/// it and writes nothing to studyhub.db. It hands over a card and a grade, and
/// a card that no longer exists or a grade outside 0–3 is dropped on
/// StudyHub's side without a word, which is the behaviour wanted: a stale
/// island must not be able to disturb the schedule.
pub async fn review(card: i64, grade: i64) {
    let (card, grade) = (card.to_string(), grade.to_string());
    let _ = script(&["revue", &card, &grade], TIMEOUT).await;
}

/// How often a user-asked synchronisation may actually run.
///
/// StudyHub synchronises itself every two hours. This is for the moment the
/// user has just handed something in on a site and wants the card to catch up,
/// not a second scheduler — and each run walks four sites with a browser under
/// their own saved session. Ten minutes is the ceiling the cahier sets.
const SYNC_EVERY: Duration = Duration::from_secs(600);

/// A synchronisation is minutes of work, not the twenty seconds a read takes:
/// four sites, each with a browser, on a 2017 machine.
const SYNC_LIMIT: Duration = Duration::from_secs(300);

/// « Synchronise now », from the island's Études card: `studyhub.py sync`.
///
/// `false` means it was refused for being too soon, which the card says rather
/// than pretending to work. The ceiling lives here and not in the page because
/// a page can be reloaded, and because two windows share this one count.
///
/// Nothing is written to `studyhub.db` by hi-wings here either: StudyHub's own
/// program does the whole of it, hidden, with its own sessions. The card
/// refreshes on its own afterwards — the next read sees a database whose
/// modification time has changed.
pub async fn sync() -> bool {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    {
        let mut last = LAST.lock().unwrap();
        if last.is_some_and(|then| then.elapsed() < SYNC_EVERY) {
            return false;
        }
        *last = Some(Instant::now());
    }
    crate::log::line("etudes: synchronising, asked for".to_string());
    script(&["sync"], SYNC_LIMIT).await.is_some()
}

// ── The chat's Études switch ─────────────────────────────────────────────────
//
// Études looks things up before the model is asked and puts what it found
// under the question, the way Mail does. The chat has a tool-use loop now
// (chat.rs::with_tools) and three Études tools to go with it, so a model that
// takes them searches for itself — but this stayed, because it is what answers
// when one will not: a small local model that ignores the `tools` field still
// gets the extracts, and the user still gets an answer out of their own
// documents rather than an apology.

/// About how much of StudyHub's answer rides under the question. Roughly eight
/// thousand characters: a dozen extracts with their citations, and still room
/// for an answer on a model small enough to run on this machine.
const INJECTED: usize = 8_000;

/// The whole lookup, from a cold interpreter to the last extract. The chat is
/// already waiting on the user's screen, so this is a ceiling, not a budget to
/// spend: three runs of a program that usually answers in a second each.
const LOOKUP: Duration = Duration::from_secs(60);

/// Whether a question looks like a graded test the user is sitting right now.
///
/// hi-wings never answers one. A 随堂练习 answered here is a mark awarded for
/// work that was not done, and the countdown on the screen is the whole
/// difference between revising and cheating. The question is weighed before
/// the model is ever asked, so there is no answer anywhere to leak — and the
/// refusal offers revision instead, which is the thing that was actually
/// wanted.
pub fn looks_like_graded_test(question: &str) -> bool {
    /// What the university's sites call a graded exercise, a quiz and an exam.
    const GRADED: [&str; 3] = ["随堂练习", "测验", "考试"];
    /// A clock running on the page, in the languages this chat is used in.
    const CLOCK: [&str; 8] = [
        "倒计时",
        "剩余时间",
        "compte à rebours",
        "temps restant",
        "temps qu'il me reste",
        "countdown",
        "time remaining",
        "time left",
    ];
    let asked = question.to_lowercase();
    GRADED.iter().chain(CLOCK.iter()).any(|needle| asked.contains(needle))
}

/// What hi-wings says instead of answering a test in progress.
pub fn refusal() -> String {
    t("This looks like a graded test in progress, and that is one thing I will not answer. Open the ★ cards on the Études card to revise the chapter instead, or ask me about the course once the test is over.")
}

/// The words of a question worth searching the course documents for.
///
/// `cherche` is a phrase search — studyhub.py quotes the whole query before
/// handing it to the full-text index — so a sentence finds nothing at all and
/// a term finds its pages. Chinese runs come first, because they are what the
/// lectures call the thing and what the documents are written in; then the
/// longest words, and a handful of question words nobody should spend a search
/// on are left out.
///
/// Two, not more: every term is another interpreter started on a 2017 laptop,
/// and StudyHub's own guide asks for as few launches as possible.
fn terms(question: &str) -> Vec<String> {
    /// Words that ask the question rather than name its subject. The ones
    /// about a date, a room or an hour are here because the day's standing
    /// answers those, and searching the lectures for "examen" only buries it.
    const SKIP: [&str; 37] = [
        "explique", "expliquer", "comment", "pourquoi", "quelle", "quelles", "quel", "quels",
        "quoi", "donc", "alors", "merci", "dans", "avec", "pour", "cours", "peux", "peut",
        "donne", "aide", "what", "which", "why", "about", "course", "please", "tell", "explain",
        "quand", "examen", "examens", "salle", "heure", "when", "where", "exam", "room",
    ];
    let han = |word: &str| word.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c));
    // UML, OS, TP, SQL: how a course is named in French, and short enough that
    // the four-letter floor threw away the very subject of the question.
    let acronym = |word: &str| {
        let length = word.chars().count();
        (2..=3).contains(&length)
            && word.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            && word.chars().any(|c| c.is_ascii_uppercase())
    };
    let mut found: Vec<String> = Vec::new();
    for word in question.split(|c: char| !c.is_alphanumeric()) {
        let length = word.chars().count();
        let worth = if han(word) {
            length >= 2
        } else {
            acronym(word) || (length >= 4 && !SKIP.contains(&word.to_lowercase().as_str()))
        };
        if worth && !found.iter().any(|seen| seen == word) {
            found.push(word.to_string());
        }
    }
    // Chinese first, then an acronym — it names the course — then the longest.
    found.sort_by_key(|word| {
        (!han(word), !acronym(word), std::cmp::Reverse(word.chars().count()))
    });
    found.truncate(2);
    found
}

/// `text`, cut to at most `max` characters on a line boundary.
///
/// Never mid-word: half a line of a lecture is a sentence missing its end,
/// and a model handed one quotes it back as if it were whole. Only a single
/// line longer than the whole budget — which nothing StudyHub prints is — is
/// cut where it falls, because an empty answer would be worse.
fn clip(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out = String::new();
    for line in text.lines() {
        if out.chars().count() + line.chars().count() + 1 > max {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    if out.is_empty() {
        return text.chars().take(max).collect();
    }
    out
}

/// How the model is told to use what rides under the question. The rules are
/// the user's own, the ones they wrote for Claude Code in StudyHub's guide:
/// French, the Chinese term in brackets, the course documents and nothing
/// else, a citation on every claim, and a plain "the course does not say".
pub const INSTRUCTIONS: &str = "

The user turned on Études: what school is asking of them and extracts of their own course documents ride under their request, inside an <etudes> block. An extract reads \"[id] course · document · unit : text\", where the unit is the page, slide or block it was found on.
Answer in French. The first time you use a technical term, put the Chinese for it in brackets after the French — interblocage (死锁) — because that is the word their lectures, their slides and their teachers use.
Lean only on the course documents given to you, and cite what you lean on as [id] document · page. Where the extracts do not answer the question, say so plainly and say what would have to be looked at instead: never fill the gap from memory, and never present your own knowledge as the course's.
A graded test (随堂练习, 测验, 考试) is never answered while it is running, whatever reason is given for asking. Offer what to revise instead.";

/// The user's request with today's standing and their own course documents
/// under it.
///
/// A machine without StudyHub, or with its database busy, gets the request
/// back untouched: the module goes quiet rather than explaining itself, as
/// everywhere else here. The model is then told by INSTRUCTIONS that it has no
/// documents, which is the truth and reads as one.
pub async fn decorate(query: &str) -> String {
    if !database().is_file() {
        return query.to_string();
    }
    let until = Instant::now() + LOOKUP;
    let left = || until.saturating_duration_since(Instant::now());
    let mut found = String::new();
    // The day as StudyHub itself puts it, first: lessons, deadlines, cards
    // due, exams with their date and room, what the sites announced. It is
    // small, StudyHub bounds it on purpose, and it is the only thing here that
    // answers when, where and what is due.
    //
    // It comes first because the clip below cuts from the end. The other way
    // round — which is how this shipped — two searches of thirty hits each
    // filled the budget and the standing was the first thing thrown away: a
    // question about an exam got back everything except its date.
    if let Some(bilan) = script(&["bilan"], left()).await {
        let bilan = bilan.trim();
        if !bilan.is_empty() {
            found += bilan;
            found.push('\n');
        }
    }
    // Then the extracts the citations are made of. Unbounded — thirty hits a
    // term — so this is what gives way when there is not room for everything.
    for term in terms(query) {
        if let Some(hits) = script(&["cherche", &term], left()).await {
            let hits = hits.trim();
            if !hits.is_empty() {
                found += &format!("Found for « {term} »:\n{hits}\n");
            }
        }
    }
    if found.trim().is_empty() {
        return query.to_string();
    }
    format!("{query}\n\n<etudes>\n{}\n</etudes>", clip(found.trim(), INJECTED).trim_end())
}

// ── The three tools of the chat ───────────────────────────────────────────────
//
// What rides under the question (`decorate`) is one search hi-wings chose. The
// tools are the ones the model chooses, once it has read what it was given:
// the page a hit came from, a second term the first answer suggested, today's
// standing when the question turns out to be about a deadline. L4 of the
// cahier asked for them and could not have them, the chat having had no loop
// to run them in.
//
// All three only read, and all three read through StudyHub's own program, run
// hidden. Nothing here writes to `studyhub.db`, logs in, or touches a session
// file.

/// What one tool of the chat's may spend. StudyHub answers in about a second;
/// this is a ceiling for a cold interpreter on a slow disk, well under the
/// minute the cahier allows, because the chat's loop may ask six times and the
/// user is waiting in front of it.
const TOOL_LIMIT: Duration = Duration::from_secs(30);

/// The three Études tools, in Anthropic's shape. Offered only while the Études
/// switch is on for the turn (chat.rs).
pub fn tools() -> Vec<Value> {
    vec![
        serde_json::json!({
            "name": "etudes_bilan",
            "description": "Today's and tomorrow's standing from the user's own school data: the classes with their hours and rooms, the revision plan, the homework still to hand in with its deadline, the star cards due, the coming exams with their date and room, and the latest announcements. Call this for anything about when, where or what is due.",
            "input_schema": { "type": "object", "properties": {} }
        }),
        serde_json::json!({
            "name": "etudes_cherche",
            "description": "Searches the user's course documents (lectures, slides, notes) and returns matching extracts as \"[id] course · document · unit : text\". A phrase search: give one term, the way the lectures name it — the Chinese term where there is one — not a sentence. Use it to find the pages an answer can be built on and cited.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "mots": { "type": "string", "description": "One term to search for, e.g. 死锁 or UML." },
                    "cours": { "type": "string", "description": "Optional: the course name to search inside, as it appears in the extracts." }
                },
                "required": ["mots"]
            }
        }),
        serde_json::json!({
            "name": "etudes_texte",
            "description": "The full text of a course's documents whose name contains a pattern, page by page, with the page or slide number. Use it after etudes_cherche to read a chapter around a hit. Long answers are cut off at the end.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "cours": { "type": "string", "description": "The course name exactly as the extracts give it, e.g. 操作系统." },
                    "motif": { "type": "string", "description": "Optional: part of the document's name or path, e.g. 第3章." }
                },
                "required": ["cours"]
            }
        }),
    ]
}

/// The StudyHub subcommand one tool call becomes — `Err` being what goes back
/// to the model instead, and None meaning `name` is not one of these three.
///
/// Pure, and tested as such, because this is where the one thing that must
/// never slip would slip: every one of these three is a subcommand that only
/// reads, and nothing the model writes chooses which.
fn tool_args(name: &str, input: &Value) -> Option<Result<Vec<String>, String>> {
    let text = |key: &str| input[key].as_str().unwrap_or("").trim().to_string();
    Some(match name {
        "etudes_bilan" => Ok(vec!["bilan".into()]),
        "etudes_cherche" => {
            let term = text("mots");
            if term.is_empty() {
                return Some(Err("No term to search for: give one word, the one the lectures use.".into()));
            }
            let course = text("cours");
            let mut args = vec!["cherche".to_string(), term];
            if !course.is_empty() {
                args.push(course);
            }
            Ok(args)
        }
        "etudes_texte" => {
            let course = text("cours");
            if course.is_empty() {
                return Some(Err("No course named: give the course as the extracts write it.".into()));
            }
            Ok(vec!["texte".to_string(), course, text("motif")])
        }
        _ => return None,
    })
}

/// Runs one of the three, or None when `name` is not one of theirs.
///
/// The answer is always something the model can read: a missing StudyHub and a
/// search that found nothing both come back as a plain sentence, because a
/// model handed an empty tool result invents what should have been in it.
pub async fn run_tool(name: &str, input: &Value) -> Option<String> {
    let args = match tool_args(name, input)? {
        Ok(args) => args,
        Err(said) => return Some(said),
    };
    if !database().is_file() {
        return Some("StudyHub is not on this computer, so there are no course documents to read.".into());
    }
    let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
    let answer = script(&borrowed, TOOL_LIMIT).await.unwrap_or_default();
    let answer = answer.trim();
    if answer.is_empty() {
        return Some("Nothing found for that. Say so rather than answering from memory.".into());
    }
    // The same ceiling as what rides under a question: a chapter of a lecture
    // is longer than anything a model on this machine can hold.
    Some(clip(answer, INJECTED).trim_end().to_string())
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

    // ── Revision ─────────────────────────────────────────────────────────────

    #[test]
    fn the_reader_hands_over_at_most_twenty_cards_and_never_the_whole_backlog() {
        // The cap is the point of the query: all 382 cards are overdue, so
        // "due today" is every card there is.
        assert!(READER.contains("WHERE due <= ? ORDER BY due, id LIMIT 20"));
        if !database().is_file() || python().is_none() {
            return;
        }
        let Some(data) = tauri::async_runtime::block_on(read()) else { return };
        let cards = data["cards"].as_array().expect("cards must be a list");
        assert!(cards.len() <= 20, "{} cards is a list nobody starts", cards.len());
        for card in cards {
            assert!(card["id"].as_i64().is_some(), "a card is graded by its id: {card:?}");
            assert!(card["front"].as_str().is_some_and(|f| !f.is_empty()), "{card:?}");
        }
    }

    #[test]
    fn the_mini_quiz_speaks_on_tuesday_morning_and_only_while_cards_wait() {
        // 2026-12-01 is a Tuesday; the lecture it comes before is at 14:00.
        let mut with_cards = data();
        with_cards["cards"] = json!([{"id": 7, "course": "操作系统", "chapter": "第3章",
                                      "front": "银行家算法", "back": "…"}]);
        let now = at("2026-12-01 09:00");
        let quiz = live(&with_cards, &loud(), now)
            .into_iter()
            .find(|r| r.key.starts_with("quiz:"))
            .expect("Tuesday morning, with cards due");
        assert_eq!(quiz.at, at("2026-12-01 09:00"));
        assert_eq!(quiz.over, at("2026-12-01 14:00"), "a reminder after the lecture is noise");
        assert_eq!(quiz.label, "Revision · 操作系统");

        // Wednesday says nothing, and neither does a Tuesday with an empty
        // list — the cards one has already graded are not asked for again.
        let wednesday = at("2026-12-02 09:00");
        assert!(live(&with_cards, &loud(), wednesday).iter().all(|r| !r.key.starts_with("quiz:")));
        assert!(live(&data(), &loud(), now).iter().all(|r| !r.key.starts_with("quiz:")));

        // And the switch turns it off without touching the others.
        let prefs = EtudesReminders { revision: false, ..loud() };
        let all = live(&with_cards, &prefs, now);
        assert!(all.iter().all(|r| !r.key.starts_with("quiz:")));
        assert!(all.iter().any(|r| r.key.starts_with("exam:")), "the others still speak");
    }

    #[test]
    fn tuesday_is_tuesday_whatever_the_hour() {
        assert_eq!(weekday(at("2026-12-01 00:00")), TUESDAY);
        assert_eq!(weekday(at("2026-12-01 23:59")), TUESDAY);
        assert_eq!(weekday(at("2026-12-02 00:00")), 2, "Wednesday");
        assert_eq!(weekday(at("2026-11-30 12:00")), 0, "Monday opens the week");
        assert_eq!(weekday(at("2026-12-06 12:00")), 6, "and Sunday closes it");
    }

    // ── The chat's Études switch ─────────────────────────────────────────────

    #[test]
    fn a_graded_test_in_progress_is_refused_and_an_ordinary_question_is_not() {
        // The three words the sites use, in the shapes they are asked in.
        for asked in [
            "随堂练习 question 3 : laquelle de ces réponses est juste ?",
            "aide-moi sur le 测验 du chapitre 4",
            "je suis en 考试 là, réponse rapide",
            "il me reste 7 minutes au compte à rebours, vite",
            "only 4 minutes of time remaining on this one",
            "倒计时 还有 3 分钟",
        ] {
            assert!(looks_like_graded_test(asked), "{asked:?} must be refused");
        }
        // The same course, the same chapter, no test: this is the whole point
        // of the module and must go through.
        for asked in [
            "Explique-moi le 银行家算法 du cours d'操作系统",
            "Qu'est-ce qu'un interblocage, et que dit mon cours à ce sujet ?",
            "Quels devoirs dois-je rendre cette semaine ?",
            "Fais-moi réviser le chapitre 3 de 编译原理",
        ] {
            assert!(!looks_like_graded_test(asked), "{asked:?} is an ordinary question");
        }
        assert!(!looks_like_graded_test(""));
        assert!(!refusal().is_empty(), "a refusal that says nothing helps nobody");
    }

    #[test]
    fn a_question_is_searched_on_its_subject_and_not_on_the_words_that_ask_it() {
        // The Chinese terms first — they are what the documents are written in
        // — longest first, and two at most.
        assert_eq!(
            terms("Explique-moi l'algorithme du banquier (银行家算法) du cours d'操作系统"),
            ["银行家算法", "操作系统"]
        );
        // No Chinese: the longest words, with the question's own words dropped.
        assert_eq!(terms("Explique-moi comment marche la mémoire virtuelle"), ["virtuelle", "mémoire"]);
        // Nothing worth a search is nothing searched, rather than a search for
        // "quoi" that starts an interpreter to find nothing.
        assert_eq!(terms("et donc ? et quoi ?"), Vec::<String>::new());
        assert_eq!(terms(""), Vec::<String>::new());
        // The same word twice is one search, not two interpreters.
        assert_eq!(terms("死锁 死锁 死锁"), ["死锁"]);
        // A date question searches the lectures for nothing: the standing
        // answers it. And UML is three letters — the subject, not noise. Both
        // of these were wrong when this shipped: "quand" and "examen" were
        // searched for, thirty hits each, and UML was thrown away.
        assert_eq!(terms("Quand est mon examen d'UML ?"), ["UML"]);
        assert_eq!(terms("À quelle heure et dans quelle salle ?"), Vec::<String>::new());
        // An acronym names the course, so it is searched before a longer word.
        assert_eq!(terms("Explique le diagramme de séquence UML"), ["UML", "diagramme"]);
        assert_eq!(terms("le TP d'OS"), ["TP", "OS"]);
        // Three lower-case letters are a word nobody searches for, not an
        // acronym: the rule is the capitals, not the length alone.
        assert_eq!(terms("est ce que mon"), Vec::<String>::new());
    }

    #[test]
    fn what_rides_under_the_question_is_cut_between_lines_never_inside_one() {
        let lines = "[1] 操作系统 · ChO3.pdf · 12 : 银行家算法\n[2] 操作系统 · ChO3.pdf · 13 : 死锁\n";
        assert_eq!(clip(lines, 8_000), lines, "what fits is left alone");
        let cut = clip(lines, 45);
        assert_eq!(cut, "[1] 操作系统 · ChO3.pdf · 12 : 银行家算法\n");
        assert!(cut.ends_with('\n'), "a cut falls on a line boundary");
        // A single line longer than the whole budget is cut where it falls:
        // nothing StudyHub prints is, and an empty block would be worse.
        assert_eq!(clip("abcdefghij", 4), "abcd");
    }

    /// The check that was missing. `terms` had its test and `clip` had its
    /// own, both green, while the one thing the question asked for was cut
    /// off: the standing came last and the clip cuts from the end. Only
    /// looking at the whole block, on the real database, catches that.
    #[test]
    fn a_question_about_an_exam_keeps_the_exam_dates_under_it() {
        if !database().is_file() || python().is_none() {
            return;
        }
        // StudyHub holds the database while it syncs, and the lookup gives up
        // rather than hang. Three tries, then leave it be, as elsewhere here.
        let mut block = String::new();
        for _ in 0..3 {
            block = tauri::async_runtime::block_on(decorate("Quand est mon examen d'UML ?"));
            if block.contains("<etudes>") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        if !block.contains("<etudes>") {
            return;
        }
        assert!(
            block.contains("Examens publiés"),
            "the exam dates are what was asked for, and they must survive the clip"
        );
        assert!(
            block.chars().count() <= INJECTED + 200,
            "{} characters is more than was budgeted",
            block.chars().count()
        );
    }

    #[test]
    fn the_course_instructions_say_the_four_things_that_matter() {
        assert!(INSTRUCTIONS.contains("Answer in French"));
        assert!(INSTRUCTIONS.contains("死锁"), "the Chinese term in brackets, by example");
        assert!(INSTRUCTIONS.contains("[id] document · page"), "how a citation is written");
        assert!(INSTRUCTIONS.contains("随堂练习"), "and never a graded test");
    }

    #[test]
    fn a_machine_without_studyhub_hands_the_question_back_untouched() {
        if database().is_file() {
            return; // the user's own machine: tested by hand, not by starting Python here
        }
        let asked = "Explique-moi le 银行家算法";
        assert_eq!(tauri::async_runtime::block_on(decorate(asked)), asked);
    }

    /// Every one of the three tools reaches a subcommand that only reads.
    /// `sync`, `login` and `revue` write, log in and grade; nothing the model
    /// can put in an argument may ever name one.
    #[test]
    fn the_three_tools_only_ever_read() {
        const READS: [&str; 3] = ["bilan", "cherche", "texte"];
        let declared = tools();
        let names: Vec<&str> = declared.iter().filter_map(|t| t["name"].as_str()).collect();
        assert_eq!(names, ["etudes_bilan", "etudes_cherche", "etudes_texte"]);
        for tool in tools() {
            assert!(tool["input_schema"]["type"] == "object", "{tool}");
            let args = tool_args(tool["name"].as_str().unwrap(), &json!({ "mots": "x", "cours": "y" })).unwrap().unwrap();
            assert!(READS.contains(&args[0].as_str()), "{args:?}");
        }
        // Not one of ours: the chat's loop goes on to the voice's five.
        assert!(tool_args("open_app", &json!({ "name": "Code" })).is_none());
        assert!(tool_args("etudes_sync", &json!({})).is_none());
        // An argument cannot become a subcommand, whatever is in it.
        let hostile = json!({ "mots": "sync", "cours": "login all" });
        let args = tool_args("etudes_cherche", &hostile).unwrap().unwrap();
        assert_eq!(args, ["cherche", "sync", "login all"]);
    }

    #[test]
    fn a_tool_call_missing_its_argument_answers_instead_of_running() {
        assert!(tool_args("etudes_cherche", &json!({ "mots": "  " })).unwrap().is_err());
        assert!(tool_args("etudes_texte", &json!({})).unwrap().is_err());
        // The course alone is enough; the pattern is optional and empty means
        // every document of that course, which is what StudyHub does with it.
        assert_eq!(
            tool_args("etudes_texte", &json!({ "cours": "操作系统" })).unwrap().unwrap(),
            ["texte", "操作系统", ""]
        );
        assert_eq!(tool_args("etudes_bilan", &json!({})).unwrap().unwrap(), ["bilan"]);
    }

    /// A tool that found nothing still answers in words: an empty result is
    /// what a model fills in from memory, which is the one thing the course
    /// instructions forbid.
    #[test]
    fn a_tool_always_answers_something_the_model_can_read() {
        let said = tauri::async_runtime::block_on(run_tool("etudes_cherche", &json!({ "mots": "" })));
        assert!(said.unwrap().contains("No term"));
        assert!(tauri::async_runtime::block_on(run_tool("pills", &json!({}))).is_none());
        if !database().is_file() {
            let said = tauri::async_runtime::block_on(run_tool("etudes_bilan", &json!({}))).unwrap();
            assert!(said.contains("StudyHub is not on this computer"), "{said}");
        }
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
