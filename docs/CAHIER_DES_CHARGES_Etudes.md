# Module « Études » de hi-wings

Rédigé le 02/12/2026. **Corrigé le 02/12/2026** après lecture de la vraie base
et du vrai code : le cahier d'origine se trompait sur plusieurs noms de
colonnes et supposait des choses qui n'existent pas. Les erreurs sont listées
en tête, puis le cahier reprend, corrigé.

But : hi-wings fait seul environ la moitié de ce que David fait aujourd'hui
avec Claude Code pour ses études — suivi, rappels, recherche dans les cours,
révision. Le travail lourd reste dans Claude Code : rendre les devoirs,
rédiger les rapports, piloter les sites.

---

## Errata — ce que le cahier d'origine disait de faux

| Le cahier disait | La réalité, vérifiée |
|---|---|
| `jw_weeks(week, start, end)` | la colonne s'appelle **`n`** : `jw_weeks(n, start, end)` |
| `meta(key, value)` | **`meta(k, v)`** |
| « ajouter au besoin une sous-commande `revue` » | il n'existe **aucune** sous-commande de révision. `test` existe mais c'est un auto-test (`selftest`). La révision n'est servie que par la page web de `serve`, sur `http://127.0.0.1:8765` |
| `exam_date` est analysable | c'est du **texte chinois brut** (`2026年12月05日 19:00-21:00`). StudyHub ne l'analyse jamais : il le stocke, le compare et l'affiche tel quel. L'analyseur est donc à écrire |
| `courses` donne l'enseignant de l'examen | `courses` ne contient que les cours de 小雅. Les examens viennent de `jw_courses`, qui n'a **pas** de colonne enseignant. Le nom ne peut venir que d'un rapprochement par le nom du cours, pas par un identifiant |
| identifiant de pastille : `etudes` | ce sera **`integration_etudes`** : toutes les pastilles de service portent ce préfixe, et les identifiants sont un contrat stable (`CLAUDE.md`) |

### Ce que le cahier ne disait pas, et qui compte

- **hi-wings n'affiche que 4 pastilles à la fois** (`MAX_ACTIVE`, `pills.ts`).
  Pour voir Études, il faudra en désactiver une autre.
- **Aucune dépendance SQLite n'existe dans hi-wings**, et le `CLAUDE.md`
  interdit les dépendances tierces non indispensables. La base est donc lue
  par le Python déjà installé, caché, dont la bibliothèque standard contient
  `sqlite3`. Rien n'est ajouté à `Cargo.toml`.
- **Les 382 cartes de révision sont toutes en retard** (`due <= aujourd'hui`,
  la plus ancienne au 13/10). Une pastille qui annoncerait « 382 cartes »
  serait inutile : L5 devra plafonner.
- **Les horaires vides sont `''`, pas `NULL`.** Un test `IS NOT NULL`
  attraperait les 14 cours. Il faut `!= ''`.
- `labs.json` n'existe nulle part. C'est normal : il est à créer.

---

## 1. Ce qui existe déjà

| Élément | Où | Rôle |
|---|---|---|
| StudyHub | `C:\Users\Administrator\StudyHub\studyhub.py` (1130 lignes, un seul fichier). Python : `…\pythoncore-3.14-64\python.exe`, avec `PYTHONIOENCODING=utf-8` | Synchronise 小雅 (理工智课), 学习通, 教务系统 (jwxt) et 头歌 toutes les 2 h (tâche planifiée « StudyHub sync »). Range les documents des cours et les indexe en plein texte |
| Base | `C:\Users\Administrator\StudyHub\data\studyhub.db` (SQLite, WAL) | Schéma ci-dessous |
| Commandes | `bilan`, `cherche`, `texte`, `sync`, `index`, `test`, `login`, `fiche-docx`, `serve` (défaut) | Répartition manuelle sur `sys.argv`, pas d'argparse |
| Agenda Google | Calendrier principal de David | Tout le semestre. Nécessite le VPN en Chine |
| hi-wings | Ce dépôt | Île à pastilles, chat par le relais local `127.0.0.1:8082`, calendrier qui ne lit aujourd'hui que Cal.com |

### Schéma réel (lecture seule, vérifié)

```sql
tasks(task_id TEXT PRIMARY KEY, course_id TEXT, title TEXT, chap TEXT, type INT,
      start_time TEXT, end_time TEXT, finish INT, finish_time TEXT)
courses(id TEXT PRIMARY KEY, name TEXT, teacher TEXT)
jw_courses(course_no TEXT PRIMARY KEY, name TEXT, credit REAL, schedule TEXT,
           progress REAL, exam_date TEXT, exam_place TEXT)
jw_weeks(n INT PRIMARY KEY, start TEXT, end TEXT)
events(id INTEGER PRIMARY KEY AUTOINCREMENT, ts TEXT, kind TEXT, course TEXT, detail TEXT)
cards(id INTEGER PRIMARY KEY, course TEXT, chapter TEXT, front TEXT, back TEXT,
      src TEXT, due TEXT, ivl REAL DEFAULT 0, ease REAL DEFAULT 2.5,
      reps INT DEFAULT 0, seen TEXT DEFAULT '', UNIQUE(course, chapter, front))
meta(k TEXT PRIMARY KEY, v TEXT)
```

Autres tables présentes, non utilisées ici : `resources`, `notified`,
`cx_items`, `cx_lists`, `jw_notices`, `docs`, et la table plein texte `pages`.

- Dates au format `YYYY-MM-DD HH:MM`. `finish = 2` signifie fait.
- `type` : 1 Vidéo, 2 Devoir, 3 Exercice, 4 Examen, 5 Questionnaire, 6 Discussion.
- `meta` contient `ok_xiaoya`, `ok_chaoxing`, `ok_jwxt`, `ok_educoder`
  (« 1 » si la session est valide), `last_sync`, `jw_term`, les `warned_*`.

### Horaires des séances (`PERIODS`, studyhub.py:40)

```
 1 08:00-08:45    2 08:50-09:35    3 09:55-10:40    4 10:45-11:30
 5 11:35-12:20    6 14:00-14:45    7 14:50-15:35    8 15:40-16:25
 9 16:45-17:30   10 17:35-18:20   11 19:00-19:45   12 19:50-20:35
13 20:40-21:25
```

`WEEKDAY` : 一=0, 二=1, 三=2, 四=3, 五=4, 六=5, 日=6, 天=6.

### L'analyseur d'horaires existant (`parse_schedule`, studyhub.py:876)

Il découpe sur `;`, applique le motif
`\s*\[([^\]]+)\]\s*星期(.)\s*第(\d+)-?(\d+)?节\s*(.*)`
et rend `(semaines, jour, première séance, dernière séance, lieu)`.

Comportements à reproduire **exactement** :

- `单周` / `双周` (semaines paires ou impaires) ne sont **pas** gérés. Aucune
  donnée réelle n'en contient.
- Un segment qui ne correspond pas est ignoré en silence ; un horaire vide
  rend une liste vide.
- `第3节` sans second nombre donne première = dernière = 3.
- Le lieu peut contenir plusieurs tirets : `南湖南-南湖副田径场-飞镖室`.
- Une séance hors de 1–13 lève une erreur côté Python ; côté Rust il faudra
  l'ignorer plutôt que planter.

---

## 2. Partage du travail

| Usage réel avec Claude Code | Repris par hi-wings |
|---|---|
| « Quels devoirs dois-je rendre ? » | Oui — L1 |
| Emploi du temps, salles d'examen | Oui — L2 |
| Rappels : examen J-1, TP la veille, devoir à J-2 | Oui — L3 |
| Alerte « session expirée, reconnecte-toi » | Oui — L3 |
| « Explique-moi telle notion », page citée | Oui — L4 |
| Révision : cartes ★, mini-quiz | Oui — L5 |
| Corriger un 随堂练习 après l'heure limite | Partiel — L4 |
| Rendre les devoirs, rédiger les rapports, piloter les sites | **Non** : reste dans Claude Code |

---

## 3. Lots

### L1 — Pastille « Études »

- Lecture seule de `studyhub.db` (`file:…?mode=ro`), avec un délai d'attente
  si la base est verrouillée par une synchronisation.
- La lecture passe par le Python installé, lancé **caché**
  (`CREATE_NO_WINDOW`), qui rend du JSON sur sa sortie standard. Aucune
  dépendance n'est ajoutée à Rust.
- La pastille compte : devoirs non faits dont l'échéance tombe dans les
  7 jours, plus les examens des 14 jours.
- La carte détaillée montre :
  - les échéances triées, avec le cours, le titre et un compte à rebours ;
  - les prochains examens, avec la date, la salle, et l'enseignant quand le
    nom du cours se retrouve dans `courses` ;
  - les 5 dernières nouveautés (`events`).
- Rafraîchissement toutes les 15 minutes, et le travail est sauté quand la
  date de modification de la base n'a pas bougé. Aucune synchronisation des
  sites ne part de hi-wings.
- Si StudyHub, Python ou la base manquent, la pastille se tait : pas d'erreur
  dans l'île.

**Critère d'acceptation**, vérifié sur les vraies données du 02/12/2026 : la
carte doit montrer les 2 作业 de 编译原理 (échéance 06/12 23:59) et l'examen
UML du 05/12 à 19:00, salle 南院-博学主楼-107.

### L2 — Emploi du temps dans le calendrier existant

- Deuxième source du calendrier, à côté de Cal.com, sans la remplacer.
- Analyser `jw_courses.schedule` comme `parse_schedule`, et dater chaque
  créneau avec `jw_weeks` et `PERIODS`.
- Ajouter les examens. **L'analyse de `exam_date` est à écrire** :
  `2026年12月05日 19:00-21:00` → date, début, fin.
- Les TP réservés (salle, place) n'existent pas dans la base. Prévoir un
  fichier facultatif `StudyHub/data/labs.json`, au format
  `[{date, start, end, room, seat, course, title}]`, que Claude Code remplira.
- Dans l'île : « Aujourd'hui », le prochain cours avec l'heure et la salle.
- Tests sur les vrais horaires, dont les deux cas à créneaux multiples :
  `网络、群体与市场` et `初级武术` (trois créneaux).

### L3 — Rappels et alertes

| Déclencheur | Notification |
|---|---|
| Examen à J-1 à 20:00, puis 2 h avant | « Examen UML demain 19:00, 南院-博学主楼-107 » |
| TP la veille à 20:00 (si `labs.json`) | Salle, place, heure |
| Devoir non fait à J-2 et le jour J à 18:00 | Cours, titre, échéance |
| `meta.ok_<site>` différent de « 1 » | « Session 学习通 expirée », avec un bouton **Se reconnecter** |

Le bouton lance `studyhub.py login all`. C'est **la seule** commande qui ouvre
volontairement une fenêtre : Edge, où David se connecte lui-même.

Réglages : marche/arrêt par type, et heures de silence.

### L4 — Outils du chat

- Vérifier d'abord si le chat gère l'utilisation d'outils à travers le relais
  `127.0.0.1:8082`. Sinon, faire une « recherche augmentée » : lancer
  `cherche` avant l'appel au modèle et injecter les extraits dans la consigne.
- Outils, tous en lecture seule, Python caché, 60 s au maximum :
  `etudes_bilan`, `etudes_cherche(mots, cours?)`,
  `etudes_texte(cours, motif)` tronqué à environ 8 000 caractères.
- Consigne du mode Études : répondre en français, traduire les termes chinois
  entre parenthèses, s'appuyer uniquement sur les documents du cours, citer
  `[id] document · page`, et dire quand le cours ne dit rien.
- **Garde-fou** : si le message ressemble à un test en cours (随堂练习, 测验,
  考试, compte à rebours), refuser les réponses et proposer des pistes de
  révision. La correction n'arrive qu'une fois l'heure limite passée, et
  seulement si David la donne ou si elle est vérifiable.

### L5 — Mode révision

- Cartes ★ dues aujourd'hui, **plafonnées** (les 382 sont toutes en retard),
  présentées une par une dans l'île : question, « Voir », puis
  Facile / Moyen / Difficile.
- La mise à jour SM-2 passe **uniquement** par `studyhub.py`. Comme aucune
  sous-commande de révision n'existe, il faut en ajouter une —
  `revue <id> <note>` — dans le style de la répartition existante, en
  réutilisant `next_review`, déjà écrit et déjà couvert par `selftest`.
- Le mardi matin : « Mini-quiz du chapitre d'操作系统 avant le cours de 14:00 ».

---

## 4. Contraintes techniques

- Respecter le `CLAUDE.md`. L'île ne consomme aucune CPU au repos.
- Python toujours caché. Une fenêtre de console qui s'ouvre bloque le PC
  (8 Go, processeur de 2017).
- Chaque texte d'interface passe par `t()` et s'ajoute à la main dans
  `src/i18n/extra.json`, traduit dans les 14 langues, sinon `npm test` échoue.
  `strings.json` est généré et ne se modifie jamais à la main.
- Une nouvelle version demande sa section dans `CHANGELOG.md` et une entrée
  dans `windows/src/whats-new/whats-new.json`, dans toutes les langues.
- Les identifiants de pastille sont un contrat stable.
- Ne jamais écrire dans `studyhub.db`. Toute écriture passe par `studyhub.py`.
- Si StudyHub ou sa base est absent, le module se désactive proprement.

## 5. Interdits (non négociables)

- Ne jamais lire, copier ni afficher `StudyHub/data/session/*` (cookies) ou un
  jeton. Ne jamais demander ni saisir de mot de passe.
- Soumission d'un devoir uniquement sur ordre explicite de David, donné pour
  CE devoir-là : clic sur un bouton « Soumettre », ou phrase claire dans le
  chat. Avant d'envoyer, hi-wings affiche un récapitulatif — cours, titre,
  fichier ou réponse, échéance. Jamais tout seul, jamais en lot sans
  confirmation, et uniquement avec la session déjà enregistrée par StudyHub.
  Après l'envoi, recharger la page et vérifier que le statut affiche « rendu ».
- Les tests et examens notés (测验, 考试, 随堂练习) ne sont **jamais** remplis
  ni soumis. Ne jamais valider de 任务点 ni « regarder » une vidéo à la place
  de David.
- Ne jamais donner les réponses d'un test noté pendant qu'il se déroule.
- Ne jamais synchroniser en boucle : la tâche planifiée toutes les 2 h suffit.
  Un bouton « Synchroniser maintenant » est permis, une fois par 10 minutes.
- Dans tout texte qu'un enseignant pourrait lire, ne jamais mentionner l'IA.

## 6. Livrables

- Le code des lots L1 à L5 avec leurs tests ; `npm test` au vert.
- Une section « Études » dans `docs/INTEGRATIONS.md`.
- Une ligne dans `CHANGELOG.md`.
- Une démonstration après chaque lot.
