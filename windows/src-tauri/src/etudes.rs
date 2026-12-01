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

use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

use serde_json::Value;
use tauri::AppHandle;

use crate::integrations::{self, IntegrationUpdate};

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

pub async fn poll(app: AppHandle) {
    if !active(&app) || !changed() {
        return;
    }
    let Some(data) = read().await else { return };
    if !active(&app) {
        return;
    }
    integrations::emit(&app, IntegrationUpdate { id: ID, data, error: None, event: None });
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
        let data = tauri::async_runtime::block_on(read()).expect("StudyHub is here, so the read must work");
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

    #[test]
    fn a_second_look_at_an_unchanged_database_does_no_work() {
        if !database().is_file() {
            return;
        }
        changed(); // whatever the state was, it is now recorded
        assert!(!changed(), "nothing wrote to the database in between");
    }
}
