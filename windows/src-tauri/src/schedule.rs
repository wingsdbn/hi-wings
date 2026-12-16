//! Tâches planifiées : ce que Plume fait sans qu'on le lui demande deux fois.
//!
//! Quatre formes, et **aucune expression cron**. Le scheduler d'OpenJarvis
//! s'appuyait sur `croniter` pour du cron à cinq champs — une dépendance, et un
//! analyseur que cette app devrait porter, avec ses pièges (jour-du-mois *ou*
//! jour-de-semaine, l'heure d'été). Un assistant personnel demande « chaque
//! matin à sept heures et demie », « toutes les deux heures », « lundi à neuf
//! heures » et « une fois, demain à quatorze heures ». Ces quatre-là sont de
//! l'arithmétique entière.
//!
//! L'horloge est en **minutes locales depuis 1970**, pas en instants
//! (`platform::local_minutes`). « Chaque jour à 07:30 » veut dire sept heures
//! et demie là où est l'utilisateur, et le reste quand les montres changent :
//! un planificateur qui garderait des instants déplacerait son matin d'une
//! heure deux fois l'an.
//!
//! Ce qui en est volontairement absent :
//!
//! - **aucun outil.** Une tâche pose une question et Plume en dit la réponse
//!   dans l'île. Elle ne lit ni n'écrit rien, n'envoie rien, n'achète rien.
//! - **aucune tâche par défaut.** Le fichier n'existe pas tant que
//!   l'utilisateur n'en a pas créé une.
//! - **le même garde-fou que le canal île** (`proactive::safe`) : une phrase
//!   portant un chemin, le contenu d'un fichier ou une valeur en forme de clé
//!   est jetée, pas affichée (cahier §7.4).

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

/// Quand une tâche tourne.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum When {
    /// Une seule fois, à cette minute locale.
    Once { at: i64 },
    /// Tous les `minutes`, à partir de la création.
    Every { minutes: u32 },
    /// Chaque jour, `at` minutes après minuit local.
    Daily { at: u32 },
    /// Chaque semaine. Lundi vaut 0.
    Weekly { weekday: u8, at: u32 },
}

impl When {
    /// La prochaine minute locale où la tâche doit tourner, ou `None` quand
    /// elle ne tournera plus jamais.
    ///
    /// `last` est la dernière fois qu'elle a tourné : c'est lui qui distingue
    /// une tâche à ne faire qu'une fois d'une tâche à faire maintenant.
    pub fn next_after(&self, now: i64, last: Option<i64>) -> Option<i64> {
        match *self {
            // Une fois veut dire une fois. Une tâche que l'app a manquée
            // pendant qu'elle était éteinte tourne quand même, en retard,
            // plutôt que d'être perdue : un rappel pour quatorze heures vaut
            // encore à seize, et une app éteinte à quatorze heures est le cas
            // ordinaire sur un portable.
            Self::Once { at } => last.is_none().then_some(at.max(now)),
            // Compté depuis la dernière exécution, pour que l'intervalle ne
            // dérive pas avec le battement ; jamais dans le passé, pour qu'une
            // semaine d'app éteinte ne mette pas une semaine d'exécutions en
            // file.
            Self::Every { minutes } => {
                let step = i64::from(minutes.max(1));
                Some((last.unwrap_or(now) + step).max(now))
            }
            Self::Daily { at } => Some(next_at(now, i64::from(at), None)),
            Self::Weekly { weekday, at } => Some(next_at(now, i64::from(at), Some(i64::from(weekday)))),
        }
    }
}

/// Le prochain jour local dont l'heure est `at` et, si on le demande, dont le
/// jour de semaine correspond — **strictement après** `now`, pour qu'une tâche
/// ne parte jamais deux fois sur le même battement.
fn next_at(now: i64, at: i64, weekday: Option<i64>) -> i64 {
    let mut day = now.div_euclid(1440);
    for _ in 0..8 {
        let moment = day * 1440 + at;
        if moment > now && (weekday.is_none() || weekday == Some(day_of_week(day))) {
            return moment;
        }
        day += 1;
    }
    // Inatteignable : huit jours contiennent tous les jours de la semaine.
    now + 1440
}

/// Lundi vaut 0. Le jour zéro, 1970-01-01, était un jeudi.
fn day_of_week(day: i64) -> i64 {
    (day + 3).rem_euclid(7)
}

/// Une tâche, telle qu'elle est gardée sur le disque.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    /// Ce qu'on demande à Plume, dans les mots de l'utilisateur.
    pub ask: String,
    pub when: When,
    /// La prochaine minute locale ; `None` quand il n'y en a plus.
    pub next: Option<i64>,
    pub last: Option<i64>,
    pub on: bool,
    /// Comment la dernière exécution s'est terminée : `ok`, `dropped` ou
    /// `no answer`. `#[serde(default)]` pour qu'un `tasks.json` écrit avant ce
    /// champ se relise sans rien perdre.
    ///
    /// Avant ça, une tâche ne portait que `next` et `last` : on savait quand
    /// elle était partie, jamais si elle avait abouti. Un récapitulatif ne peut
    /// pas raconter ce que personne n'a noté.
    #[serde(default)]
    pub last_status: Option<String>,
}

impl Task {
    /// Une tâche neuve, dont la prochaine échéance est déjà calculée.
    pub fn new(id: String, ask: String, when: When, now: i64) -> Self {
        Task { id, ask, when, next: when.next_after(now, None), last: None, on: true, last_status: None }
    }
}

/// Les tâches échues à `now` : allumées, avec une échéance passée. Séparé du
/// battement pour qu'un test lui donne une horloge.
fn due(tasks: &[Task], now: i64) -> Vec<usize> {
    tasks
        .iter()
        .enumerate()
        .filter(|(_, task)| task.on && task.next.is_some_and(|next| next <= now))
        .map(|(at, _)| at)
        .collect()
}

fn file() -> PathBuf {
    crate::platform::local_dir().join("tasks.json")
}

pub fn load() -> Vec<Task> {
    std::fs::read_to_string(file())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// Écrit par un fichier temporaire puis renommé : une coupure au mauvais moment
/// laisse l'ancienne liste, jamais un JSON à moitié écrit.
fn save(tasks: &[Task]) {
    if let Err(err) = crate::platform::write_json_atomic(&file(), &tasks) {
        crate::log::line(format!("schedule: tasks.json was not written: {err}"));
    }
}

fn runs_file() -> PathBuf {
    crate::platform::local_dir().join("runs.jsonl")
}

/// Une ligne par exécution, ajoutée à la fin.
///
/// Pas une base de données et pas un JSON d'un seul tenant : en ajout pur, une
/// coupure au mauvais moment coûte la dernière ligne et rien d'autre, et une
/// ligne illisible ne coûte qu'elle-même. C'est ce qui manquait pour répondre à
/// « qu'est-ce qui a tourné hier, et est-ce que ça a marché ».
fn record(id: &str, ask: &str, status: &str, detail: &str) {
    use std::io::Write;
    let path = runs_file();
    let Some(dir) = path.parent() else { return };
    if crate::platform::ensure_private_dir(dir).is_err() {
        return;
    }
    // Une génération, comme le journal : au-delà d'un quart de méga le fichier
    // devient `.1` et un neuf commence.
    if std::fs::metadata(&path).map(|m| m.len() > 256_000).unwrap_or(false) {
        let _ = std::fs::rename(&path, path.with_extension("jsonl.1"));
    }
    let t = crate::platform::local_time();
    let line = serde_json::json!({
        "at": format!("{:04}-{:02}-{:02} {:02}:{:02}", t.year, t.month, t.day, t.hour, t.minute),
        "id": id,
        "ask": ask,
        "status": status,
        "detail": detail,
    });
    let written = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .and_then(|mut f| writeln!(f, "{line}"));
    if let Err(err) = written {
        crate::log::line(format!("schedule: runs.jsonl was not written: {err}"));
    }
}

/// Ajoute une tâche et renvoie la liste telle qu'elle est gardée.
pub fn add(ask: String, when: When) -> Vec<Task> {
    let now = crate::platform::local_minutes();
    let mut tasks = load();
    // Deux tâches créées dans la même minute ne doivent pas porter le même
    // identifiant : il sert à les supprimer une par une.
    let mut id = format!("t{now}");
    let mut nth = 1;
    while tasks.iter().any(|task| task.id == id) {
        nth += 1;
        id = format!("t{now}-{nth}");
    }
    tasks.push(Task::new(id, ask, when, now));
    save(&tasks);
    tasks
}

/// Enlève une tâche. Rien ne se passe si l'identifiant est inconnu.
pub fn remove(id: &str) -> Vec<Task> {
    let mut tasks = load();
    tasks.retain(|task| task.id != id);
    save(&tasks);
    tasks
}

/// Allume ou éteint une tâche sans la perdre.
pub fn set_on(id: &str, on: bool) -> Vec<Task> {
    let mut tasks = load();
    if let Some(task) = tasks.iter_mut().find(|task| task.id == id) {
        task.on = on;
        // Rallumée, elle repart de maintenant : son échéance d'il y a trois
        // jours ne doit pas la faire partir dans la seconde.
        if on {
            task.next = task.when.next_after(crate::platform::local_minutes(), task.last);
        }
    }
    save(&tasks);
    tasks
}

/// Ce qu'on demande au modèle. Même forme que le canal île : une phrase, dans
/// la langue de l'utilisateur, que `proactive::safe` peut vérifier.
const SYSTEM: &str = "\
You are Plume, a small companion living at the top of someone's screen. \
They asked you, earlier, to do this for them on a schedule; now is the moment.

Answer with one short sentence of at most 120 characters, addressed to them, \
in their own language. No preamble, no greeting, no sign-off: the sentence is \
the whole answer and it is read on one line.

Never include a file path, the contents of a file, an address, or anything \
shaped like a key or a token. Never mention money, never propose a purchase \
or a transfer. If you cannot do what was asked, say so in that one sentence.";

/// Le battement : une minute, parce qu'une tâche à 07:30 doit partir à 07:30
/// et pas à 07:44. Il ne coûte rien quand rien n'est échu — la liste est un
/// fichier, et elle est vide tant que l'utilisateur n'a rien planifié.
pub fn start(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            beat(&app).await;
        }
    });
}

async fn beat(app: &AppHandle) {
    let now = crate::platform::local_minutes();
    let mut tasks = load();
    let ripe = due(&tasks, now);
    if ripe.is_empty() {
        return;
    }
    let settings = crate::settings::load();
    for at in ripe {
        let ask = tasks[at].ask.clone();
        let said = crate::chat::complete(&settings, SYSTEM, &ask).await;
        // L'échéance avance quoi qu'il arrive. Une tâche dont le modèle n'a pas
        // répondu réessaie à son heure suivante, pas à chaque battement : une
        // boucle d'une minute contre un fournisseur en panne, c'est une facture.
        tasks[at].last = Some(now);
        tasks[at].next = tasks[at].when.next_after(now, Some(now));
        let (status, detail) = match said {
            Ok(text) => {
                let text = text.trim().to_string();
                if crate::proactive::safe(&text) {
                    crate::log::line(format!("schedule: {} spoke", tasks[at].id));
                    let _ = app.emit_to(
                        crate::island::WINDOW_LABEL,
                        crate::proactive::EVENT,
                        crate::proactive::Said { text },
                    );
                    // La phrase elle-même ne va pas dans le journal : elle est
                    // passée par le modèle, et `runs.jsonl` doit rester lisible
                    // par-dessus l'épaule sans montrer ce que Plume a dit.
                    ("ok", String::new())
                } else {
                    crate::log::line(format!(
                        "schedule: {} answered with a path, a file or a key, so it was dropped",
                        tasks[at].id
                    ));
                    ("dropped", "a path, a file or something shaped like a key".to_string())
                }
            }
            Err(why) => {
                crate::log::line(format!("schedule: {} got no answer: {why}", tasks[at].id));
                ("no answer", why)
            }
        };
        tasks[at].last_status = Some(status.to_string());
        record(&tasks[at].id, &tasks[at].ask, status, &detail);
    }
    save(&tasks);
}

// ── Les outils : c'est Plume qui plante une tâche, pas un écran de réglages ──

/// « 07:30 » → 450, minutes après minuit. Refuse tout ce qui n'est pas une
/// heure du jour : le modèle écrit ce champ, et une tâche à 99:99 ne doit pas
/// devenir une tâche à une heure quelconque.
fn clock(text: &str) -> Option<u32> {
    let (hh, mm) = text.trim().split_once(':')?;
    let (hh, mm): (u32, u32) = (hh.trim().parse().ok()?, mm.trim().parse().ok()?);
    (hh < 24 && mm < 60).then_some(hh * 60 + mm)
}

/// « 2026-12-09 14:00 » → la minute locale. Même sévérité : une date que
/// personne ne peut lire est un refus, pas une approximation.
fn moment(text: &str) -> Option<i64> {
    let (date, time) = text.trim().split_once(|c: char| c == ' ' || c == 'T')?;
    let mut parts = date.split('-');
    let y: i64 = parts.next()?.trim().parse().ok()?;
    let m: i64 = parts.next()?.trim().parse().ok()?;
    let d: i64 = parts.next()?.trim().parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(crate::platform::days_from_civil(y, m, d) * 1440 + i64::from(clock(time)?))
}

/// La forme demandée, ou la raison du refus — qui part au modèle, pour qu'il
/// redemande à l'utilisateur au lieu de planter la tâche à côté.
fn when_from(input: &serde_json::Value) -> Result<When, String> {
    let text = |key: &str| input[key].as_str().unwrap_or("").trim().to_string();
    match input["kind"].as_str().unwrap_or("").trim() {
        "once" => moment(&text("at"))
            .map(|at| When::Once { at })
            .ok_or_else(|| "`at` must be a date and a time, like 2026-12-09 14:00.".to_string()),
        "every" => match input["minutes"].as_u64() {
            Some(minutes) if (1..=10_080).contains(&minutes) => {
                Ok(When::Every { minutes: minutes as u32 })
            }
            _ => Err("`minutes` must be a whole number of minutes, from 1 to 10080 (a week).".into()),
        },
        "daily" => clock(&text("at"))
            .map(|at| When::Daily { at })
            .ok_or_else(|| "`at` must be a time of day, like 07:30.".to_string()),
        "weekly" => {
            let at = clock(&text("at")).ok_or("`at` must be a time of day, like 09:00.")?;
            match input["weekday"].as_u64() {
                Some(day) if day < 7 => Ok(When::Weekly { weekday: day as u8, at }),
                _ => Err("`weekday` must be 0 for Monday through 6 for Sunday.".into()),
            }
        }
        other => Err(format!("`kind` must be once, every, daily or weekly, not {other:?}.")),
    }
}

/// Comment une tâche se lit pour le modèle — et donc, de proche en proche, pour
/// l'utilisateur à qui il la répète.
fn describe(task: &Task) -> String {
    let hhmm = |at: u32| format!("{:02}:{:02}", at / 60, at % 60);
    let when = match task.when {
        When::Once { at } => format!("once at {}", hhmm((at.rem_euclid(1440)) as u32)),
        When::Every { minutes } => format!("every {minutes} min"),
        When::Daily { at } => format!("every day at {}", hhmm(at)),
        When::Weekly { weekday, at } => {
            const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
            format!("every {} at {}", DAYS[usize::from(weekday).min(6)], hhmm(at))
        }
    };
    let state = if task.on { "" } else { ", off" };
    format!("[{}] {} — {}{}", task.id, task.ask, when, state)
}

pub fn tools() -> Vec<serde_json::Value> {
    vec![
        serde_json::json!({
            "name": "plan_task",
            "description": "Plans something for later: the user is asked nothing again, Plume says one sentence in the island when the moment comes. Use it whenever they ask to be reminded, or for something to happen every day, every so often, or on one weekday. Give the schedule as a shape, never as a sentence.",
            "input_schema": {
                "type": "object",
                "properties": {
                    "ask": { "type": "string", "description": "What to do when the moment comes, in the user's own words, e.g. « fais-moi le bilan du matin »." },
                    "kind": { "type": "string", "enum": ["once", "every", "daily", "weekly"], "description": "once = one date and time; every = an interval; daily = the same time each day; weekly = one weekday." },
                    "at": { "type": "string", "description": "For daily and weekly, a time of day as HH:MM (07:30). For once, a date and a time as YYYY-MM-DD HH:MM." },
                    "minutes": { "type": "integer", "description": "For every: how many minutes between runs, 1 to 10080." },
                    "weekday": { "type": "integer", "description": "For weekly: 0 is Monday, 6 is Sunday." }
                },
                "required": ["ask", "kind"]
            }
        }),
        serde_json::json!({
            "name": "planned_tasks",
            "description": "Everything already planned, with the id each one is removed by. Call it before planning something that might already be planned, and whenever the user asks what is planned.",
            "input_schema": { "type": "object", "properties": {} }
        }),
        serde_json::json!({
            "name": "unplan_task",
            "description": "Removes a planned task by its id, from planned_tasks. Use it when the user no longer wants something that was planned.",
            "input_schema": {
                "type": "object",
                "properties": { "id": { "type": "string", "description": "The id in square brackets in planned_tasks." } },
                "required": ["id"]
            }
        }),
    ]
}

/// Runs one of the three, or `None` when the name is somebody else's.
///
/// Reading a file and writing a file: no model is asked here, so this is not
/// async and does not belong on a blocking thread.
pub fn run_tool(name: &str, input: &serde_json::Value) -> Option<String> {
    match name {
        "plan_task" => {
            let ask = input["ask"].as_str().unwrap_or("").trim().to_string();
            if ask.is_empty() {
                return Some("`ask` is empty: a task with nothing to ask would wake Plume for nothing.".into());
            }
            Some(match when_from(input) {
                Err(why) => format!("Nothing was planned. {why}"),
                Ok(when) => {
                    let tasks = add(ask, when);
                    match tasks.last() {
                        Some(task) => format!("Planned. {}", describe(task)),
                        None => "Nothing was planned.".into(),
                    }
                }
            })
        }
        "planned_tasks" => {
            let tasks = load();
            Some(if tasks.is_empty() {
                "Nothing is planned.".into()
            } else {
                tasks.iter().map(describe).collect::<Vec<_>>().join("\n")
            })
        }
        "unplan_task" => {
            let id = input["id"].as_str().unwrap_or("").trim().to_string();
            let before = load().len();
            let tasks = remove(&id);
            Some(if tasks.len() == before {
                format!("No task has the id {id:?}; nothing was removed.")
            } else {
                format!("Removed. {} task(s) left.", tasks.len())
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1970-01-01 était un jeudi, donc le jour 4 est un lundi.
    const MONDAY: i64 = 4;

    #[test]
    fn a_daily_task_keeps_its_hour_and_never_fires_twice_on_one_minute() {
        let seven_thirty = When::Daily { at: 7 * 60 + 30 };
        let midnight = MONDAY * 1440;
        // Avant l'heure : aujourd'hui.
        assert_eq!(seven_thirty.next_after(midnight + 7 * 60, None), Some(midnight + 450));
        // À l'heure pile : demain, pas une seconde fois aujourd'hui.
        assert_eq!(seven_thirty.next_after(midnight + 450, Some(midnight + 450)), Some(midnight + 450 + 1440));
        // Après l'heure : demain.
        assert_eq!(seven_thirty.next_after(midnight + 600, None), Some(midnight + 450 + 1440));
    }

    #[test]
    fn a_weekly_task_lands_on_its_own_day() {
        let monday_nine = When::Weekly { weekday: 0, at: 9 * 60 };
        // Mardi matin : lundi prochain, six jours plus loin.
        let tuesday = (MONDAY + 1) * 1440;
        let next = monday_nine.next_after(tuesday + 8 * 60, None).unwrap();
        assert_eq!(next, (MONDAY + 7) * 1440 + 540);
        assert_eq!(day_of_week(next.div_euclid(1440)), 0);
    }

    #[test]
    fn once_means_once() {
        let at = MONDAY * 1440 + 600;
        let task = When::Once { at };
        assert_eq!(task.next_after(at - 60, None), Some(at));
        // Manquée pendant que l'app était éteinte : elle tourne en retard,
        // elle n'est pas perdue.
        assert_eq!(task.next_after(at + 10_000, None), Some(at + 10_000));
        // Une fois faite, plus jamais.
        assert_eq!(task.next_after(at, Some(at)), None);
    }

    #[test]
    fn an_interval_does_not_drift_and_does_not_queue_up_a_week_of_runs() {
        let two_hours = When::Every { minutes: 120 };
        let now = MONDAY * 1440;
        // Neuve : elle ne part pas à l'instant où on la crée.
        assert_eq!(two_hours.next_after(now, None), Some(now + 120));
        // Comptée depuis la dernière, pas depuis le battement : pas de dérive.
        assert_eq!(two_hours.next_after(now + 121, Some(now + 120)), Some(now + 240));
        // L'app est restée éteinte trois jours : une seule exécution, tout de
        // suite, et non trente-six en file.
        assert_eq!(two_hours.next_after(now + 4320, Some(now)), Some(now + 4320));
        // Zéro ne devient pas une boucle serrée.
        assert_eq!(When::Every { minutes: 0 }.next_after(now, Some(now)), Some(now + 1));
    }

    #[test]
    fn only_a_task_that_is_on_and_overdue_runs() {
        let now = MONDAY * 1440 + 600;
        let task = |id: &str, next: Option<i64>, on: bool| Task {
            id: id.into(),
            ask: "bilan".into(),
            when: When::Daily { at: 600 },
            next,
            last: None,
            on,
            last_status: None,
        };
        let tasks = vec![
            task("overdue", Some(now - 1), true),
            task("off", Some(now - 1), false),
            task("later", Some(now + 1), true),
            task("done", None, true),
            task("exactly-now", Some(now), true),
        ];
        assert_eq!(due(&tasks, now), vec![0, 4]);
    }

    #[test]
    fn a_task_turned_back_on_does_not_fire_for_a_deadline_three_days_old() {
        // `set_on` recalcule depuis maintenant ; c'est la même arithmétique.
        let now = MONDAY * 1440 + 600;
        let when = When::Daily { at: 450 };
        let stale = now - 3 * 1440;
        assert!(when.next_after(now, Some(stale)).unwrap() > now);
    }

    #[test]
    fn a_time_of_day_is_read_strictly_or_refused() {
        assert_eq!(clock("07:30"), Some(450));
        assert_eq!(clock(" 9:05 "), Some(545));
        assert_eq!(clock("00:00"), Some(0));
        assert_eq!(clock("23:59"), Some(1439));
        // The model writes this field: an hour that does not exist must be a
        // refusal, never a task at some other hour.
        assert_eq!(clock("24:00"), None);
        assert_eq!(clock("07:60"), None);
        assert_eq!(clock("07"), None);
        assert_eq!(clock("demain matin"), None);
        assert_eq!(clock("-1:30"), None);
    }

    #[test]
    fn a_date_and_time_is_read_strictly_or_refused() {
        // 1970-01-05 is the Monday; 10:00 is 600 minutes in.
        assert_eq!(moment("1970-01-05 10:00"), Some(MONDAY * 1440 + 600));
        assert_eq!(moment("1970-01-05T10:00"), Some(MONDAY * 1440 + 600));
        assert_eq!(moment("1970-01-05 10:00"), moment(" 1970-01-05 10:00 "));
        assert_eq!(moment("2026-12-09 14:00"), Some(20796 * 1440 + 840));
        assert_eq!(moment("1970-01-05"), None);
        assert_eq!(moment("1970-13-05 10:00"), None);
        assert_eq!(moment("1970-01-32 10:00"), None);
        assert_eq!(moment("1970-01-05-06 10:00"), None);
        assert_eq!(moment("demain 14:00"), None);
    }

    #[test]
    fn a_shape_the_model_got_wrong_is_refused_and_says_why() {
        use serde_json::json;
        assert_eq!(when_from(&json!({"kind": "daily", "at": "07:30"})), Ok(When::Daily { at: 450 }));
        assert_eq!(when_from(&json!({"kind": "every", "minutes": 120})), Ok(When::Every { minutes: 120 }));
        assert_eq!(
            when_from(&json!({"kind": "weekly", "weekday": 0, "at": "09:00"})),
            Ok(When::Weekly { weekday: 0, at: 540 })
        );
        // Every refusal names the field, so the model asks the user instead of
        // planting the task at some hour of its own choosing.
        for wrong in [
            json!({"kind": "daily", "at": "demain"}),
            json!({"kind": "daily"}),
            json!({"kind": "every", "minutes": 0}),
            json!({"kind": "every", "minutes": 20_000}),
            json!({"kind": "every"}),
            json!({"kind": "weekly", "weekday": 7, "at": "09:00"}),
            json!({"kind": "once", "at": "07:30"}),
            json!({"kind": "cron", "at": "* * * * *"}),
            json!({}),
        ] {
            let why = when_from(&wrong).expect_err(&format!("accepted {wrong}"));
            assert!(why.contains('`'), "the refusal names no field: {why}");
        }
    }

    #[test]
    fn the_three_tools_answer_only_to_their_own_names() {
        assert!(run_tool("etudes_bilan", &serde_json::json!({})).is_none());
        assert!(run_tool("pills", &serde_json::json!({})).is_none());
        // A refusal is an answer the model can read, and nothing is written.
        let said = run_tool("plan_task", &serde_json::json!({ "ask": "  ", "kind": "daily", "at": "07:30" }));
        assert_eq!(said.as_deref().map(|s| s.contains("`ask` is empty")), Some(true));
        let said = run_tool("plan_task", &serde_json::json!({ "ask": "bilan", "kind": "daily", "at": "nope" }));
        assert_eq!(said.as_deref().map(|s| s.starts_with("Nothing was planned.")), Some(true));
    }

    #[test]
    fn a_task_reads_back_the_way_the_user_asked_for_it() {
        let now = MONDAY * 1440;
        let task = Task::new("t1".into(), "bilan du matin".into(), When::Daily { at: 450 }, now);
        assert_eq!(describe(&task), "[t1] bilan du matin — every day at 07:30");
        let mut weekly = Task::new("t2".into(), "revue".into(), When::Weekly { weekday: 6, at: 540 }, now);
        assert_eq!(describe(&weekly), "[t2] revue — every Sunday at 09:00");
        weekly.on = false;
        assert!(describe(&weekly).ends_with(", off"));
        let every = Task::new("t3".into(), "synchro".into(), When::Every { minutes: 120 }, now);
        assert_eq!(describe(&every), "[t3] synchro — every 120 min");
    }

    #[test]
    fn a_task_survives_a_round_trip_through_the_file_format() {
        let tasks = vec![
            Task::new("t1".into(), "bilan du matin".into(), When::Daily { at: 450 }, MONDAY * 1440),
            Task::new("t2".into(), "rappel".into(), When::Once { at: MONDAY * 1440 + 840 }, MONDAY * 1440),
            Task::new("t3".into(), "synchro".into(), When::Every { minutes: 120 }, MONDAY * 1440),
            Task::new("t4".into(), "revue".into(), When::Weekly { weekday: 0, at: 540 }, MONDAY * 1440),
        ];
        let text = serde_json::to_string(&tasks).unwrap();
        // Le nom de la forme est un contrat : il est écrit dans tasks.json et
        // le relire autrement perdrait les tâches de l'utilisateur.
        assert!(text.contains(r#""kind":"daily","at":450"#), "{text}");
        assert!(text.contains(r#""kind":"weekly","weekday":0"#), "{text}");
        assert_eq!(serde_json::from_str::<Vec<Task>>(&text).unwrap(), tasks);
    }

    #[test]
    fn a_tasks_file_written_before_the_outcome_was_recorded_still_reads() {
        // Exactement ce qu'une version précédente écrivait : pas de
        // `lastStatus`. Il ne doit pas coûter à l'utilisateur ses tâches.
        let old = r#"[{"id":"t1","ask":"bilan","when":{"kind":"daily","at":450},
                       "next":6210,"last":null,"on":true}]"#;
        let tasks: Vec<Task> = serde_json::from_str(old).expect("un tasks.json d'hier doit se relire");
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].last_status, None, "le défaut n'est pas None");
        assert_eq!(tasks[0].ask, "bilan");
    }
}
