# Notch Buddy — intégrations

Règle d'or : **vérifier la doc officielle au moment d'implémenter**. Les formats ci-dessous sont le plan, pas une garantie. Sources à relire :
- Hooks Claude Code : https://code.claude.com/docs/en/hooks
- API Claude (Messages, outil de recherche web, modèles) : https://docs.claude.com/en/api/overview
- API publique n8n : `{URL de l'instance}/api/v1/docs` (playground de l'instance de Louis)

---

## 1. Claude Code (sessions de Louis)

### Architecture
```
claude (terminal, VS Code, app Claude)
  └─ hook "command" ─► nb-hook (petit exécutable Swift, livré avec l'app)
                         └─ socket Unix ─► Notch Buddy.app
                         ◄─ décision (pour PermissionRequest)
```
- `nb-hook` (script shell) et `nb-hook.py` (relais Python) : écrits par l'app (`HookServer.swift`). Version GitHub : au lancement, dans `~/Library/Application Support/NotchBuddy/`. Version App Store : à l'installation des hooks, dans `~/.claude/hiwings/`. Voir `docs/AGENTS.md` pour les autres agents qui utilisent ces scripts.
- Socket : `~/Library/Application Support/NotchBuddy/nb.sock` (version GitHub) ou `~/Library/Containers/com.wingsdbn.hiwings/Data/nb.sock` (version App Store). Dossier en 0700, socket en 0600. Connexions du même utilisateur seulement (vérification `getpeereid`). 1 Mio et 5 s maximum par message, 32 connexions simultanées.
- `nb-hook [--agent <nom>] <Event>` lit le JSON du hook sur stdin, ajoute le contexte du terminal (`TERM_PROGRAM`, `ITERM_SESSION_ID`, `TERM_SESSION_ID`, `__CFBundleIdentifier`, le tty trouvé en remontant les processus parents, `cwd`) et, si `--agent` est fourni, le champ `hiwings_agent`, puis l'envoie à l'app.
- **Si l'app ne répond pas en 300 ms, `nb-hook` sort en code 0 sans rien écrire** : Claude Code continue normalement. Jamais de blocage.
- Champ optionnel `hiwings_agent` : nom en minuscules, chiffres et tirets, 24 caractères au plus. Si absent ou invalide, l'événement va dans la pastille Claude. Voir `docs/AGENTS.md` pour les autres agents.

### Événements à brancher et état du bonhomme
| Hook | Effet dans l'app |
|---|---|
| `SessionStart` | crée la tâche (nom = dossier), état `idle` |
| `UserPromptSubmit` | état `thinking`, ligne du défilé = début du prompt |
| `PreToolUse` | état `working`, ligne = outil + cible (« Edit Invoice.swift », « Bash npm test ») |
| `PostToolUse` / `PostToolUseFailure` | met à jour la ligne ; un échec reste `working` |
| `PermissionRequest` | alerte `approval` (voir plus bas) |
| `Notification` | selon le type : attente d'entrée → `question` si une question est posée, sinon rien ; limite d'usage → `ratelimit` |
| `Stop` | état `finished` → vue `finished` 5,2 s, résumé = dernière phrase utile de la réponse si disponible |
| `StopFailure` (si présent dans la doc) | alerte `error` |
| `SubagentStart` / `SubagentStop` | afficher « + sous-agent » dans le défilé |
| `SessionEnd` | retire la tâche |

Vérifier dans la doc la liste exacte des événements et leurs champs.

### Approuver depuis le notch
- Sur `PermissionRequest`, `nb-hook` **attend** la décision de l'app (défaut 110 s, réglable) puis écrit sur stdout le JSON de décision du hook (d'après la doc actuelle : `hookSpecificOutput` avec `decision.behavior` = `allow` ou `deny`). Timeout du hook dans settings.json : décision + 10 s.
- Pas de réponse avant le délai, ou app fermée → aucune sortie, le terminal affiche sa demande habituelle. Si Louis répond dans le terminal, l'app retire l'alerte au prochain événement de la session.
- Un bug a été signalé où `deny` était ignoré sur `PermissionRequest` (issue GitHub anthropics/claude-code #19298). **Tester allow et deny** ; si deny ne marche pas, basculer la décision sur `PreToolUse` (`permissionDecision`) pour les outils concernés.
- « Toujours autoriser » : si la doc permet de renvoyer une règle de permission persistante, l'utiliser. Sinon l'app garde sa propre liste (projet + outil + motif de commande) et répond `allow` automatiquement ensuite. Liste visible et supprimable dans les réglages.
- Raccourcis Y / N quand la vue `approval` est ouverte.

### Répondre aux questions (`AskUserQuestion`)
- **Claude Code 2.1.85+** : `AskUserQuestion` arrive en `PreToolUse` (avec `matcher: "AskUserQuestion"`), non plus en `PermissionRequest`. Un hook dédié avec `--ask` et un timeout de 130 s est requis dans `settings.json`. Si ce hook manque, l'app affiche la bannière « Hooks outdated — update them to answer Claude's questions from the notch » dans les réglages et propose la mise à jour.
- `PermissionRequest` pour `AskUserQuestion` : l'app répond `{"permissionDecision":"ask"}` immédiatement (no-op) et n'affiche pas de carte.
- `PreToolUse` général pour `AskUserQuestion` : l'app ignore l'événement (pas de mise à jour de l'état `.working`).
- `tool_input.questions` : tableau de 1 à 4 questions, chacune avec `question` (texte), `header` (≤ 12 car.), `options` (2 à 4, chacune `label` + `description`), `multiSelect`.
- L'app parse en un modèle Foundation (`AskQuestion`) ; si le parse échoue, nb-hook.py n'émet rien → Claude Code re-pose la question dans le terminal.
- La vue `question` affiche une question à la fois (compteur 1/N), les options en grille fluide (`ChipFlowLayout`), un champ libre « Other… », et un lien « Reply in terminal » dans l'en-tête (envoie `ask`, aucune sortie).
- Single-select : clic = réponse immédiate (pas de bouton Send). Multi-select : toggles + bouton Send/Next, désactivé tant qu'aucun choix.
- Réponse via socket : `{"decision":"answer","answers":{"<question>":"<label>"}}`. Multi-select : valeur `[String]` (tableau, Claude Code 2.1.136+). Single-select et « Other… » : valeur `String`.
- nb-hook.py `--ask` : si `decision == 'answer'` → émet `hookSpecificOutput` avec `hookEventName: "PreToolUse"`, `permissionDecision: "allow"` et `updatedInput: {questions, answers}` — Claude Code reçoit les réponses et continue.
- Fallback : si l'app ne répond pas (absente, timeout 125 s) ou renvoie `ask`, nb-hook n'émet rien → Claude Code re-pose la question dans le terminal.

### Sauter au terminal
| Contexte capté | Action |
|---|---|
| `TERM_PROGRAM=Apple_Terminal` + tty | AppleScript Terminal : sélectionner l'onglet dont le `tty` correspond, activer |
| `TERM_PROGRAM=iTerm.app` + `ITERM_SESSION_ID` | AppleScript iTerm : sélectionner la session, activer |
| `TERM_PROGRAM=vscode` | ouvrir le dossier `cwd` dans VS Code ou Cursor (selon `__CFBundleIdentifier`) |
| Ghostty, Warp, autre | activer l'app |
| Conductor (`__CFBundleIdentifier=com.conductor.app`, sans `TERM_PROGRAM`) | activer Conductor (pas de lien documenté vers un workspace précis) |
| rien (app Claude) | activer l'app Claude |
Demande l'autorisation Automatisation la première fois (normal).

### Installation des hooks : procédure obligatoire
1. Lire `~/.claude/settings.json` (le créer s'il n'existe pas).
2. Copier en `~/.claude/settings.json.bak-AAAAMMJJ-HHMM`.
3. **Fusionner** : ajouter les hooks Notch Buddy sans toucher aux hooks existants. Chemin de `nb-hook` entre guillemets (il contient un espace).
4. Montrer le diff à Louis, attendre son OK, écrire.
5. Bouton « Désinstaller les hooks » dans les réglages qui retire uniquement les entrées Notch Buddy.

---

## 1bis. Jauge de forfait Claude (statusLine)

**Affichage** : petit pill dans l'en-tête de l'île (vue home uniquement) — plus de pastille dans le catalogue Active pills.  
**Plateforme** : macOS uniquement (build GitHub)  
**Plans** : Pro et Max uniquement (le champ `rate_limits` n'est présent que pour ces plans)

Affiche la consommation du forfait Claude via un pill coloré dans l'en-tête de l'île. Couleur dynamique : vert `#22C55E` < 50 %, orange `#F59E0B` 50–80 %, rouge `#F4505E` ≥ 80 %, gris `#6B7079` sans données. Cliquer sur le pill bascule `showingPlanDetail`, ce qui remplace la carte en cours par `ClaudePlanCardView`. `showingPlanDetail` se remet à false au changement de focusId, de vue ou de mode.

### Données

Claude Code envoie, à chaque réponse et avec un debounce de 300 ms, un JSON à la commande `statusLine` configurée dans `~/.claude/settings.json`. Ce JSON contient :

```json
{
  "session_id": "…",
  "rate_limits": {
    "five_hour": { "used_percentage": 23.5, "resets_at": 1738425600 },
    "seven_day":  { "used_percentage": 67.0, "resets_at": 1738598400 }
  }
}
```

`used_percentage` va de 0 à 100. `resets_at` est un epoch UNIX en secondes. Le champ `rate_limits` peut être absent (plan Free, ou première réponse de la session). Chaque fenêtre peut être absente indépendamment. Les valeurs absurdes (< 0 ou > 100) sont ignorées. Une fenêtre dont `resets_at` est passé s'affiche à 0 % jusqu'à la prochaine mise à jour.

### Relais

nb-hook.py, en mode `--statusline`, lit le JSON de stdin, en extrait `rate_limits` et `session_id`, et envoie `{"hiwings_kind": "statusline", …}` au socket en fire-and-forget (timeout 0,3 s). Si une `statusLine` précédente existait (sauvegardée dans `statusline-previous.json` à côté de nb-hook), elle est appelée via `/bin/sh -c` avec le même stdin et sa sortie est réécrite telle quelle (timeout 10 s, couleurs ANSI comprises).

### Installation et activation

Réglages → Agents → Plan usage → **Install relay**. hi-wings montre le diff de `~/.claude/settings.json` avant d'écrire quoi que ce soit. Si une `statusLine` existait, seul le champ `command` est remplacé ; les autres champs (`padding`, `refreshInterval`, etc.) sont conservés. Une fois le relais installé, activer le toggle **Show in the notch** pour faire apparaître le pill dans l'en-tête. Si le toggle est activé avant l'installation du relais, l'installation est lancée automatiquement ; le toggle s'active après confirmation.

### Désinstallation

Réglages → Agents → Plan usage → **Uninstall relay**. Remet l'objet `statusLine` d'origine à l'identique, ou retire la clé si elle n'existait pas. Si la `statusLine` actuelle n'est plus celle de hi-wings (l'utilisateur l'a changée), elle n'est pas touchée.

---

## 1ter. Diff en direct (live diff)

Sur `PostToolUse` pour `Edit`, `MultiEdit` et `Write` (Claude Code, Cursor), l'app calcule un diff ligne à ligne et l'affiche dans le fil de l'île.

**Données**
- `Edit` : `old_string → new_string`
- `MultiEdit` : liste `edits`, chaque entrée `old_string → new_string`
- `Write` : `content` — tout le contenu est compté en ajout (on ne lit jamais le fichier sur le disque)
- Le diff est calculé localement (Foundation, jamais de lecture sur le disque).
- Limite : 200 Ko de texte combiné ou 4 000 lignes combinées → bilan seul, "Diff too large".
- Mémoire : 50 diffs max par session, les plus anciens sont oubliés ; tout effacé à la fin de la session (`SessionEnd`) ou après une heure sans activité.

**Fil (TickerView)** — les étapes de modification affichent le nom du fichier, `+N` en vert `#22C55E` et `−M` en rouge `#F4505E`, petits et monospacés.

**Carte diff** — un clic sur une étape de modification ouvre la carte diff dans la vue principale :
- En-tête : nom du fichier + bilan + bouton ↗ (ouvre dans VS Code via `code -g fichier:ligne`, sinon `NSWorkspace`)
- Lignes en monospace 10,5 pt, fond vert ou rouge à 12 %, symbole +/− en marge, 3 lignes de contexte
- Défilement vertical ; Échap ou clic sur l'en-tête pour revenir au fil

**Vue Terminé (FinishedView)** — affiche la dernière ligne utile de la session (`finalLine` → dernière étape non-diff → "Session finished"), sur une ligne (`.lineLimit(1).truncationMode(.tail)`). Pas de liste de fichiers.

---

## 1quater. GitHub (pulse)

**Plateforme** : macOS uniquement (build GitHub)

**Token** : token classique avec scope `repo`, ou token fin avec accès en lecture à Pull requests, Commit statuses et Actions. Stocké dans le Trousseau (`github-token`).

### Données récupérées

Deux requêtes GraphQL séparées (POST `https://api.github.com/graphql`, même token, même en-tête) :

**Requête pulse** :
- **Mes PRs ouvertes** (20 dernières par date de mise à jour) : numéro, titre, URL, isDraft, `reviewDecision`, `oid` du dernier commit, état CI du dernier commit (`statusCheckRollup.state`)
- **PRs à reviewer** (recherche `is:pr is:open review-requested:@me`, 20 max) : numéro, titre, URL, auteur
- **CI branche par défaut** (10 derniers dépôts propres, non archivés) : `oid` et état CI du commit HEAD sur `defaultBranchRef`

**Cadence pulse** : 5 min (pas de PRs en attente) ou 60 s (au moins une PR/CI en état `PENDING` ou `EXPECTED`). Première requête 10 s après le lancement.

**Rafraîchissement pulse à l'ouverture** : `GithubPoller.refreshIfStale(maxAge: 60)` appelé quand `integration_github` prend le focus, quand l'île s'étend avec GitHub en focus, et à l'ouverture d'une vue détail (sauf Activity). Si données < 60 s ou requête en vol, ignoré.

**Requête activité** (`contributionCalendar`) :
```graphql
query { viewer { login contributionsCollection { contributionCalendar {
  totalContributions weeks { contributionDays { date contributionCount contributionLevel weekday } }
} } } }
```
- `contributionLevel` : NONE → 0, FIRST_QUARTILE → 1, SECOND_QUARTILE → 2, THIRD_QUARTILE → 3, FOURTH_QUARTILE → 4. Valeur inconnue → 0.

**Cadence activité** : 30 min, première requête 15 s après le lancement.

**Rafraîchissement activité à l'ouverture** : `GithubPoller.refreshActivityIfStale(maxAge: 300)` appelé à l'ouverture de la vue Activity. Si données < 5 min ou requête en vol, ignoré.

Données gardées en mémoire (`AppState.githubActivity`). Remises à nil si token change ou si `integration_github` est désactivé.

### États CI (`CIState`)

| Valeur GitHub         | `CIState`  |
|-----------------------|------------|
| `PENDING`, `EXPECTED` | `.pending` |
| `SUCCESS`             | `.success` |
| `FAILURE`, `ERROR`    | `.failure` |
| `null` ou autre       | `.unknown` |

### Alertes

Premier poll après lancement : toujours silencieux. Polls suivants :

**Même `headSha` (oid) qu'au poll précédent** — règles classiques de transition :
- CI passe de `!failure` → `failure` : `.ciFailed` / `.mainFailed`
- CI passe de `pending` → `success` : `.ciPassed`

**`headSha` différent ou PR/dépôt absent au poll précédent** (nouveau commit ou nouvelle PR, CI déjà terminée avant le poll) :
- CI = `success` → `.ciPassed` (PR uniquement ; pas d'alerte vert pour main)
- CI = `failure` → `.ciFailed` / `.mainFailed`
- CI = `pending` → rien (le poll suivant, même sha, verra la transition)

| Événement             | Badge   | Son        |
|-----------------------|---------|------------|
| CI PR failure / main  | `.error` (rouge) | `error` |
| Nouvelle review demandée | `.finished` (vert) | `question` |
| CI PR success         | `.finished` (vert) | `finish` |

Priorité : failure > review demandée > success. Un seul badge/son par cycle.

---

## 2. n8n (workflows de Louis)

- Réglages : URL de l'instance (probablement `https://n8nlouis.dcsys.tech`, **à confirmer avec Louis**) et clé API n8n (Trousseau). La clé se crée dans n8n : Settings → n8n API.
- Le Mac joint n8n, pas l'inverse : **polling** toutes les 5 s de l'API publique :
  - noms des workflows : `GET /api/v1/workflows` (cache 10 min) ;
  - exécutions récentes : `GET /api/v1/executions` avec filtres de statut et `limit`.
- Mapping :
  - exécution en cours → tâche `working` (si l'API expose les exécutions en cours ; sinon n8n n'apparaît qu'aux erreurs et aux succès, c'est acceptable) ;
  - nouvelle exécution en erreur → alerte `error`, détail = nœud en échec + message (`GET /api/v1/executions/{id}?includeData=true`) ;
  - succès → mini-bonhomme `finished` 3 s en compact, **sans** ouvrir l'island (sinon trop de bruit), sauf réglage contraire.
- Boutons :
  - « Relancer » → endpoint de retry de l'API publique (vérifier sa présence et son chemin dans le playground de l'instance). S'il n'existe pas : ouvrir l'exécution dans n8n.
  - « Ouvrir dans n8n » → ouvrir `{URL}/workflow/{workflowId}/executions/{executionId}` dans le navigateur par défaut.
- Réglage « workflows suivis » : tous par défaut, liste à cocher.

---

## 3. Fichiers déposés

- Glisser-déposer natif sur la panel (types `fileURL`). Copier les fichiers dans `~/Library/Application Support/NotchBuddy/inbox/` (c'est la phase `uploading`).
- Vue `choose` :
  - **Poser une question dessus** → vue `prompt` avec une pastille du fichier. Envoi à l'API Claude (§5) : PDF en bloc `document`, images en bloc `image`, texte et code (≤ 200 Ko) en texte. Autres types : message « Je ne sais pas lire ce format, mais je peux l'envoyer par mail. »
  - **Envoyer par mail** → vue `mail` (§6).
- Nettoyer l'inbox après 7 jours.

---

## 4. Attacher le bonhomme à une fenêtre

1. Au lâcher, trouver la fenêtre sous le point : `CGWindowListCopyWindowInfo(.optionOnScreenOnly)`, première fenêtre de couche 0 qui n'est pas la nôtre et contient le point. Récupérer app, titre, cadre.
2. Afficher le **halo** : une panel transparente, non cliquable, posée sur le cadre de la fenêtre. Bordure conique arc-en-ciel de 3 pt qui tourne en 3 s (`#FF6B5B → #F7B32B → #2DD4A7 → #38BDF8 → #A78BFA → #F472B6`), voile multicolore en mode multiply qui respire (voir `.attach` du prototype), fondu d'entrée 600 ms. Son `attach`, émote Clin d'œil.
3. Contexte envoyé à Claude :
   - capture de la fenêtre avec ScreenCaptureKit (`SCScreenshotManager`), redimensionnée à 1568 px de large max ;
   - si c'est Safari, Chrome, Arc ou Brave : URL et titre de l'onglet actif via AppleScript.
4. Vue `prompt` avec la pastille « Safari, escale.fr » (app + domaine), focus sur le champ.
5. Le halo reste pendant `searching`, disparaît quand le résultat s'affiche ou quand l'island se ferme.

Permissions : Enregistrement de l'écran (capture) et Automatisation (navigateur). Si refusées : on continue sans capture ou sans URL, et on le dit en une ligne dans la vue.

---

## 5. API Claude (recherche)

- `POST https://api.anthropic.com/v1/messages`, en-têtes `x-api-key`, `anthropic-version`, `content-type: application/json` (versions à vérifier dans la doc).
- Modèle par défaut : `claude-sonnet-4-6`, choisi dans Settings → Anthropic API **ou depuis la puce de modèle dans la vue `.prompt`**. La liste est récupérée à l'ouverture des réglages via `GET /v1/models?limit=100` (en-têtes `x-api-key` et `anthropic-version: 2023-06-01`) ; si l'appel échoue ou qu'il n'y a pas de clé, une liste de secours est utilisée (`claude-sonnet-4-6`, `claude-sonnet-5-5`, `claude-opus-5-5`, `claude-haiku-4-5-20251001`). Un champ libre permet d'entrer n'importe quel identifiant. Si le modèle sauvegardé n'est pas dans la liste, le sélecteur reste sur « Custom… ». Dans le chat, si le modèle enregistré n'est pas dans la liste reçue, le premier dont l'identifiant contient « sonnet », sinon le premier de la liste.
- Erreurs de l'API : affiche `error.message` au lieu du JSON brut. Pour un `not_found_error`, affiche « Model not found: \<id\>. Pick another one in Settings. »
- Outil de recherche web côté serveur de l'API : l'identifiant de type à jour est dans la doc (au moment d'écrire, `web_search_20250305`) ; `max_uses` 5.
- Prompt système (français) : répondre court, pour un affichage dans le notch, au format JSON strict :
  ```json
  { "title": "…", "items": [ { "label": "…", "detail": "…", "url": "…" } ], "note": "…" }
  ```
  3 items maximum. Si le JSON est invalide : afficher le texte brut (3 lignes max) dans la vue `result`.
- Contenu du message utilisateur : capture (bloc image) + « URL : … / Titre : … / Demande : … », ou fichier (§3) + demande, ou demande seule (onglet Demander).
- Pendant l'appel : état `searching`, vue `searching`, texte scintillant. Réponse : état `finished`, vue `result`, émote Fier, son `finish`.
- Boutons du résultat : « Ouvrir » (premier lien, seulement s'il est en http ou https ; sinon le bouton est grisé), « Copier » (texte), « Fermer ».
- Erreur réseau ou clé invalide : état `error`, vue `note` avec la raison en une phrase et « Ouvre les réglages pour vérifier la clé ».
- Micro (bouton du champ) : dictée `SFSpeechRecognizer` en `fr-FR`, sur l'appareil si possible. Optionnel (M9). Si la permission est refusée, masquer le bouton.

---

## 5bis. Autres fournisseurs du chat (Google AI, OpenAI)

Clés dans Settings → Chat — other providers (Trousseau : `google-api-key`, `openai-api-key`). La liste des modèles est récupérée à l'ouverture du chat selon le fournisseur :

- **Google AI (Gemini)** : `GET https://generativelanguage.googleapis.com/v1beta/openai/models` (en-tête `Authorization: Bearer <clé>`) — on retire le préfixe `models/`, on filtre les modèles dont l'identifiant contient `embed`, `imagen`, `veo`, `aqa`, `tts`, `audio` ou `live`. Dans le chat, si le modèle enregistré n'est pas dans la liste reçue, le premier dont l'identifiant contient « flash », sinon le premier de la liste. Endpoint du chat : `POST https://generativelanguage.googleapis.com/v1beta/openai/chat/completions`.
- **OpenAI** : `GET https://api.openai.com/v1/models` (en-tête `Authorization: Bearer <clé>`) — triés par champ `created` décroissant, on filtre les modèles dont l'identifiant contient `embed`, `tts`, `whisper`, `dall-e`, `audio`, `realtime`, `moderat`, `codex`, `computer-use`, `transcribe`, `image`, `sora`, `babbage`, `davinci` ou `instruct`. Dans le chat, si le modèle enregistré n'est pas dans la liste reçue, le premier dont l'identifiant contient « mini », sinon le premier de la liste. Endpoint du chat : `POST https://api.openai.com/v1/chat/completions`.

Ce qui est envoyé au fournisseur lors d'un échange : le texte saisi et la conversation en cours. Si une fenêtre est attachée : nom de l'app, titre et URL. Si un fichier est attaché : son nom seulement (le contenu d'un fichier ne part que chez Anthropic).

Voir le catalogue de pastilles dans `docs/SPEC.md` (section « Catalogue de pastilles ») pour les pastilles `ai_google` et `ai_openai`.

---

## 5ter. Modèles locaux (Ollama / LM Studio)

**IDs de pastilles** : `ai_ollama` (jaune `#FACC15`), `ai_lmstudio` (vert citron `#A3E635`)  
**Catégorie** : AI for the chat  
**Plateforme** : macOS uniquement

Connexion à un serveur local compatible OpenAI. Aucune clé d'API requise.

### Connexion

Réglages → Chat → Local models → **Connect**. hi-wings envoie une requête `GET /v1/models` au serveur. Si le serveur répond avec des modèles, l'URL est sauvegardée et le fournisseur apparaît dans le sélecteur de modèle. Les modèles d'embedding (`nomic-embed-text`, `bge-*`, etc.) sont filtrés automatiquement.

### Streaming

Les messages sont diffusés token par token via `POST /v1/chat/completions` avec `"stream": true`. Les blocs de raisonnement (`<think>…</think>`, utilisés par des modèles comme DeepSeek-R1) sont masqués dans la bulle de chat tant que le bloc est ouvert, puis retirés de la réponse finale.

### Pièces jointes

Les fichiers texte sont envoyés en ligne, tronqués à 24 000 caractères. Images et PDF : seul le nom du fichier est envoyé.

### Déconnexion

Réglages → Chat → Local models → **Disconnect**. Efface l'URL sauvegardée et le cache des modèles. Si un fournisseur local était actif dans le chat, le chat revient sur Anthropic.

---

## 5quater. Les outils du chat (la boucle)

Le chat agit. Le modèle demande un outil, hi-wings le lance, lui rend le
résultat et redemande, jusqu'à une réponse en texte. C'est exactement ce que
la voix (« OK Wings ») fait depuis des semaines : la boucle n'a pas été
réécrite, elle a été **branchée** sur le chemin du chat.

**Ce qui est réutilisé.** `voice/brain.rs::tools()` déclare les cinq outils de
hi-wings, `voice/mod.rs::run_tool` les exécute, et `openai_compat.rs` traduit
outils et tours dans les deux sens pour tout fournisseur au format OpenAI
(`local_chat.rs` passe par la même traduction). Le chat ajoute la boucle,
`chat.rs::with_tools`, et rien d'autre.

**Qui répond** est une seule décision, `chat::Backend` : Anthropic
(`claude.rs`), un fournisseur cloud au format OpenAI (`openai_compat.rs`), ou
un serveur de modèles de l'utilisateur (`local_chat.rs`). La voix pose la même
question et obtient la même réponse. Chaque tour revient dans la forme
d'Anthropic, quel que soit celui qui l'a écrit.

**Les outils offerts** (`tools_for_turn`) :

- les cinq de la voix — `pills`, `music`, `service_info`, `open_app`,
  `prepare_email`. Aucun n'écrit, n'exécute ni ne modifie un fichier :
  `prepare_email` **ouvre** l'app de courrier avec le texte dedans et n'envoie
  jamais rien ;
- la recherche web d'Anthropic, pour Claude seulement, comme toujours — elle
  est déclarée **une fois** (deux outils du même nom dans une requête et l'API
  refuse tout le tour), et `tools_for_openai` l'écarte pour les autres, qui ne
  l'ont pas ;
- les trois d'Études (§6ter), **uniquement** quand l'interrupteur est levé.

**Le plafond.** Six tours d'outils, et la septième requête part **sans aucun
outil** : le modèle répond alors avec ce qu'il a au lieu d'en demander un
huitième. Une boucle sans plafond n'est pas lente, elle gèle les 8 Go de cette
machine et l'écran de l'utilisateur. `offers_tools` est une fonction pure et
testée : c'est la chose qui casserait en silence — sans la dernière requête
sans outils, un tour finirait sans réponse dedans.

**Dégradation.** Tous les modèles n'acceptent pas les outils. Si le **premier**
tour échoue — rien n'a encore été lancé, rien n'est encore enregistré — le chat
repart sur le flux de texte de toujours (`claude::send`,
`openai_compat::send`, `local_chat::send`) et écrit une ligne dans le journal.
Après qu'un outil a tourné, une erreur est une erreur : un outil qui a agi ne
doit jamais agir deux fois. Un forfait CLI (Claude Code, Codex) garde son
chemin intact : il lance ses propres outils sous ses propres permissions, et
hi-wings ne lui en donne aucun.

**Qui a droit d'agir.** L'île, parce qu'elle dessine une ligne par appel. La
bulle du bureau (`bubble.rs`) demande en texte seul : elle a la place de
quelques phrases et nulle part pour montrer ce qu'une réponse a touché, et
agir là où aucune ligne ne se voit ne laisse aucun moment pour interrompre —
ce qui est la raison d'être des lignes. Le paramètre `acts` de `chat::send`
porte cette décision, à l'appel, là où l'on sait vers quelle fenêtre part la
réponse.

**Dans la transcription.** Chaque appel arrive à la page deux fois et dans la
même forme (`ToolCall`, `src/core/tools.ts`) : en direct par un événement
`chat-tool` dès qu'il est fini, puis avec le message (`message.tools`), qui est
ce que redessine chaque reconstruction du fil. Une ligne nomme **ce que l'appel
a touché** — le nom de l'app, la requête, le cours — jamais un nombre et jamais
traduit : une ligne réduite à un compte cache ce qui entre dans le contexte du
modèle et ne laisse aucun moment pour interrompre. `ok` n'est posé que sur un
outil à qui l'on a demandé d'agir (sur un outil qui ne fait que lire, une coche
ne dirait rien) ; `seconds` est omis sous la seconde. Un tour arrêté par Échap
garde les lignes des outils qui ont tourné : ils ont bien touché ce qu'ils ont
touché.

**Streaming.** Un serveur de modèles diffuse toujours sa réponse jeton par
jeton pendant la boucle : les fragments d'un appel d'outil sont remontés par
leur index (`merge_calls`) et un appel à moitié écrit n'est jamais lancé.

---

## 6. Mail (app Mail du Mac)

- Vue `mail` : À (obligatoire, validation d'adresse), Objet (prérempli : nom du fichier), Message (optionnel, une ligne).
- Envoi uniquement au clic sur « Envoyer », via AppleScript (`NSAppleScript`) sur Mail :
  ```applescript
  tell application "Mail"
    set m to make new outgoing message with properties {subject:"…", content:"…", visible:false}
    tell m
      make new to recipient at end of to recipients with properties {address:"…"}
      make new attachment with properties {file name:(POSIX file "…")} at after the last paragraph of content
    end tell
    delay 1
    send m
  end tell
  ```
  Le `delay` laisse le temps à la pièce jointe d'être prise en compte (comportement connu de Mail). `Info.plist` : `NSAppleEventsUsageDescription`.
- Succès : vue `note` « Mail envoyé à … », émote Clin d'œil, son `send`. Échec : état `error` avec la raison.

### Pill Mail : recherche et filtres

- Loupe dans l'en-tête de la carte : un champ de recherche. Mots libres (objet ou expéditeur), `de:` / `from:` pour l'expéditeur, `objet:` / `subject:` pour l'objet, guillemets pour une phrase (`MailQuery.parse`).
- Filtres rapides sous l'en-tête : Tous · Non lus · Importants (drapeau de Mail) · Aujourd'hui. Pas de clause `whose` AppleScript (elle parcourt toute la boîte et fige Mail) : hi-wings lit les 300 mails les plus récents de chaque boîte de réception par tranches de 50 (`messages a thru b`, 30 s au plus par lecture) et filtre en Swift (`MailSearch.matches`), 60 résultats au plus, les plus récents d'abord. Un mail ouvert est retrouvé par sa référence directe (`«class mssg» id N`), la recherche dans la boîte ne sert qu'en secours. Au lancement de Mail, hi-wings attend 30 s qu'il ait fini de se synchroniser.
- « Voir plus » au bas de la liste : 12 mails de plus à chaque clic, jusqu'à 60.
- Détail d'un mail : Important / Pas important (drapeau), Indésirable, et dans « … » : Toujours important (VIP), Toujours ignorer cet expéditeur (son adresse devient un mot banni).

### Section Mail de la fenêtre hi-wings (tri automatique)

- Quatre pages, après Flow et Notch : Aperçu, Règles, Mots bannis, VIP. Réglages et journal en JSON dans `Application Support/NotchBuddy/Mail` (`MailTriageStore`).
- Tri automatique, désactivé par défaut. Une fois activé, seuls les mails arrivés après l'activation sont regardés (`autoSortSince`), chacun une seule fois (`seen.json`). Le relevé de Mail tourne alors toutes les 60 s même si la pill est éteinte, seulement quand Mail est ouvert.
- Ordre de décision (`MailTriage.decide`) : VIP (drapeau, jamais déplacé) → mots bannis dans l'expéditeur, l'objet ou le texte, mots entiers (indésirables) → règles dans l'ordre, la première qui correspond gagne. Le texte n'est lu que si un mot banni ou une règle « Texte » en a besoin (4 000 caractères).
- Actions possibles : indésirables (statut indésirable + déplacement dans la boîte Junk/Spam du compte), important (drapeau), marquer comme lu, déplacer dans un dossier. Jamais de suppression.
- Journal : chaque action avec sa raison et un bouton Annuler, qui retrouve le mail par son Message-ID (l'id de Mail change quand un mail est déplacé) et le remet en place.

### Chat : actions sur les mails (bouton Mail du chat)

- Bouton « Mail » à côté du choix du modèle, éteint à chaque lancement. Allumé, chaque message du chat part avec, en dessous, les 40 derniers mails des boîtes de réception, numérotés `[n]` (`MailAgent.decorate`) : comptes et adresses, date, lu ou non, expéditeur, objet. Les 8 plus récents ont leurs pièces jointes et le début du texte ; ceux que la demande nomme (expéditeur ou mot de l'objet) ont 3 000 caractères de texte.
- Le prompt système reçoit `MailAgentPrompt.instructions` : l'IA répond en une phrase puis donne au plus un plan, bloc ` ```hiwings-mail ` en JSON. Actions : `flag` / `junk` / `read` / `move`, `reply` (brouillon ouvert dans Mail, jamais envoyé), `send` (destinataires, objet, texte, pièces jointes d'un mail ou fichiers du Mac), `merge` (un mail par destinataire, chacun avec la page d'un PDF qui contient sa clé, ou la page dans l'ordre), `save_attachments`. Pas de suppression. Marche avec tous les fournisseurs du chat (clé API ou abonnement).
- Le bloc n'est jamais affiché tel quel : la bulle montre une carte (`MailPlanCard`) qui prépare le plan (PDF enregistré depuis Mail, découpé page par page avec PDFKit, chaque page nommée « Plans - Bordeaux.pdf »), liste les mails, en rouge ceux sans page trouvée ou à l'adresse invalide (jamais envoyés).
- Rien ne se passe sans clic : « M'envoyer un test » envoie le premier mail à l'adresse du premier compte, « Lancer (N) » démarre un compte à rebours de 5 s annulable, puis les étapes une par une, 1,2 s entre deux envois. Rapport : faits / échecs. Les envois sont listés dans Aperçu → Envoyés par hi-wings.

---

## 6bis. WhatsApp (expérimental, build GitHub uniquement)

Pas d'API WhatsApp pour un compte perso : hi-wings parle à une **passerelle locale non officielle** que l'utilisateur lance sur son Mac, [GOWA](https://github.com/aldinokemal/go-whatsapp-web-multidevice) (par défaut) ou [OpenWA](https://github.com/rmyndharis/OpenWA). Tout le code est sous `#if !APPSTORE` ; la pill `integration_whatsapp` (#25D366) est `githubOnly`.

- **Fichiers** : `WhatsAppModels.swift` (boîte en mémoire, filtres, garde-fous, requête HTTP), `WhatsAppGateway.swift` (payloads et réponses des deux passerelles, HMAC), `WhatsAppProvider.swift` (`GOWAProvider`, `OpenWAProvider`), `WhatsAppWebhook.swift` (serveur 127.0.0.1), `WhatsAppController.swift`, `WhatsAppViews.swift` (carte, conversation, Réglages), `WhatsAppGOWAProcess.swift` (GOWA lancé par hi-wings). Tests : `scripts/test-whatsapp.sh`.
- **GOWA** : `http://127.0.0.1:3000`, auth basique `user:pass` facultative. hi-wings prend l'appareil connecté, sinon crée `hiwings` (`POST /devices`) ; QR = PNG de `GET /devices/{id}/login`, récupéré sur la passerelle elle-même ; webhook déclaré par `PATCH /devices/{id}/webhook` (événement `message`), signé `X-Hub-Signature-256: sha256=<hex>`. Messages : `GET /chats`, `GET /chat/{jid}/messages` ; envoi `POST /send/message` ; lu `POST /message/{id}/read`. Pas de liste de mentions : `@<mon numéro>` dans le texte.
- **OpenWA** : `http://127.0.0.1:2785/api`, en-tête `X-API-Key`, moteur `ENGINE_TYPE=baileys`. Session prête, sinon `hiwings` créée et démarrée ; QR = data-URL de `GET /sessions/{id}/qr` ; webhook `POST /sessions/{id}/webhooks` (`message.received`, `message.sent`), signé `X-OpenWA-Signature`. Il faut `SSRF_ALLOWED_HOSTS=127.0.0.1` côté OpenWA, sinon il refuse l'adresse locale (hi-wings passe alors au polling).
- **Temps réel** : `NWListener` lié à `127.0.0.1` (port 47823 par défaut), pairs non-loopback refusés, signature HMAC-SHA256 vérifiée sur le corps brut avec un secret aléatoire du Keychain. Sans livraison depuis 5 min : polling toutes les 20 s. Statut toutes les 5 s tant que ce n'est pas lié, toutes les minutes ensuite, toutes les 30 s après une minute de panne. Réveil : on redemande tout.
- **Pill** : une ligne par conversation (initiales, nom, aperçu, non-lus), médias en libellé. Nouveau message : émote `happy`, son `pop` (réglage son global), état `finished` comme Stripe (règles d'ouverture habituelles), seulement le nom de la conversation dans la pill, jamais le texte. Passerelle en panne deux fois de suite : badge rouge, rien de plus.
- **Répondre** : clic → 10 derniers messages + champ (Entrée envoie, Maj+Entrée saut de ligne, Échap ferme ; le brouillon garde l'île ouverte). Réponse seulement dans une conversation déjà là, 4 096 caractères max, 6 par minute. Lu à l'ouverture (option) ou à la réponse, jamais à la réception.
- **Filtres** : groupes muets sauf mention, chats ignorés (clic droit ou Réglages), Concentration via `INFocusStatusCenter` (demande la capability Communication Notifications ; sans elle, le réglage s'affiche indisponible).
- **Vie privée** : rien d'autre que la passerelle locale (pas de photo de profil, elles sont sur les serveurs de WhatsApp), historique en mémoire seulement (20 messages par conversation), vidé à la fermeture ou à la désactivation, aucun contenu dans les logs ni sur disque. URL, identifiants et secret dans le Keychain.
- **Installer WhatsApp (un clic)** : `WhatsAppGOWAInstaller` lit la dernière release de GOWA (`api.github.com/repos/aldinokemal/go-whatsapp-web-multidevice/releases/latest`), prend `whatsapp_<version>_darwin_<arm64|amd64>.zip`, vérifie son SHA-256 avec `checksums-macos.txt` (sinon le `digest` de GitHub ; sans empreinte, rien n'est installé), dézippe avec `/usr/bin/ditto`, range le binaire `darwin-<arch>` sous `~/Library/Application Support/hi-wings/GOWA/gowa` (chmod 755, sans quarantaine), puis active « Lancer GOWA automatiquement » et redémarre l'intégration : le QR suit. Redirections acceptées vers github.com et *.githubusercontent.com seulement. C'est le seul appel réseau hors passerelle, et seulement au clic.
- **Lancer GOWA automatiquement** : processus enfant `rest --host=127.0.0.1 --port=<port de l'URL> --auto-download-media=false`, identifiant passé par `APP_BASIC_AUTH` (pas sur la ligne de commande), sortie vers `/dev/null`, dossier `~/Library/Application Support/hi-wings/GOWA`, arrêté à la fermeture de hi-wings ou quand l'option est coupée, redémarré seulement si son binaire, son adresse ou son mot de passe change (en attendant que l'ancien soit parti), relancé s'il tombe (une fois par minute au plus). Aucune requête ne suit de redirection : rien ne part ailleurs que vers la passerelle.

---

## 6ter. Études (StudyHub, Windows uniquement)

Pastille `integration_etudes`. Elle montre ce que l'école demande : devoirs à
rendre dans les 7 jours, examens des 14 jours, et les 5 dernières nouveautés.

**Source.** StudyHub est un programme à part, propre à l'utilisateur
(`~/StudyHub/studyhub.py`), qui se connecte aux sites de l'université toutes
les 2 heures et range tout dans une base SQLite. hi-wings **lit** cette base,
en lecture seule. Il ne se connecte à rien, ne synchronise rien, n'écrit
jamais.

**Pourquoi Python.** hi-wings n'a aucune dépendance SQLite et le `CLAUDE.md`
interdit d'en ajouter une qui ne soit pas indispensable : `rusqlite`
compilerait une bibliothèque C à chaque construction. L'interpréteur sur
lequel StudyHub tourne déjà porte `sqlite3` dans sa bibliothèque standard, et
toute la lecture tient en un court script passé en argument — caché, sans
fenêtre de console (`src-tauri/src/etudes.rs`).

**Emploi du temps (L2).** Le calendrier de l'île a une deuxième source, à côté
de Cal.com et jamais à sa place : l'emploi du temps de l'université. Le
registre garde tout un semestre dans une seule chaîne
(`[1-4周,6-17周] 星期一 第3-5节 南院-博学东楼-404;…`) — quelles semaines, quel
jour, quelles séances, quelle salle, plusieurs créneaux séparés par `;`. Le
script de lecture rend cette chaîne telle quelle, avec la table des semaines
(`jw_weeks`) et les examens du semestre entier ; l'île les analyse et les date
(`src/core/timetable.ts`), port fidèle de `parse_schedule` de StudyHub,
y compris de ce qu'il refuse : `单周`/`双周` ne sont pas compris, un segment
qui ne correspond pas est ignoré en silence, et une séance hors de 1–13 est
laissée de côté au lieu de planter. Les examens sont datés une seule fois, par
le script, qui est le seul endroit à lire `2026年12月05日 19:00-21:00`.

Les TP réservés (salle, place) ne sont nulle part dans le registre. S'il
existe, `StudyHub/data/labs.json`
(`[{date, start, end, room, seat, course, title}]`) est lu lui aussi ; son
absence est le cas normal et ne dit rien.

Le panneau « Aujourd'hui » montre ce qui reste de la journée, cours compris :
l'heure, le cours et la salle.

**Rappels (L3).** Calculés à partir de ce que le lecteur rend déjà, dans
`src-tauri/src/etudes.rs` :

| Quand | Ce qui est dit |
|---|---|
| Examen : la veille à 20:00, puis 2 h avant le début | cours, heure, salle |
| TP réservé (si `labs.json`) : la veille à 20:00 | salle, place, heure |
| Devoir non fait : à J-2, puis le jour J à 18:00 | cours, titre, échéance |
| `meta.ok_<site>` différent de « 1 » | le site, et un bouton **Se reconnecter** |
| Mardi 09:00, s'il reste des cartes ★ dues | « Mini-quiz » et le cours de 14:00 (L5) |

Un rappel passe par le chemin de notification des autres intégrations — un
événement `integration` portant `success`, `label` et `detail` — donc le son,
la pastille et l'effacement au bout de 60 s sont ceux de toujours. Une session
expirée part en `success: false` : c'est une anomalie, pas une échéance qui
approche.

**Dit une fois.** Ce qui a été dit est noté dans le dossier de hi-wings
(`%APPDATA%\hi-wings\etudes-said.json`), **jamais** dans `studyhub.db` — pas
même dans sa table `notified`, qui appartient à StudyHub. La note est réduite
à chaque tour à ce qui existe encore : un examen passé, un devoir fait, un site
qui remarche emportent leur ligne.

**Machine éteinte.** La décision est « ce moment est passé et son sujet est
encore devant », jamais « c'est ce moment-là maintenant » : un rappel dont
l'heure est tombée pendant que le PC dormait est dit une fois au réveil, sauf
si son sujet est déjà derrière. Quand plusieurs moments d'un même sujet sont
tombés, seul le dernier est dit — au réveil une heure avant l'examen, « dans
2 h » est la nouvelle, pas « demain ».

**Réglages.** Un interrupteur par type — examens, TP, devoirs, sessions
expirées, révision — et des heures de silence
(Réglages → Pastilles actives → Études). Une fenêtre dont la fin précède le
début traverse minuit (22:00 → 07:00, par défaut) ; deux bornes égales ne
font pas de fenêtre. Pendant le silence rien ne part et rien n'est noté, donc
un rappel tombé la nuit est dit au premier tour après la fin du silence.

**Chat : l'interrupteur Études (L4).** Deux choses, et dans cet ordre : la
recherche que hi-wings fait d'avance, et les outils que le modèle choisit
ensuite. La première a lieu **avant** l'appel au modèle, comme pour Mail, et
ce qu'elle trouve passe sous la question : le modèle a de quoi répondre à la
première réponse, même s'il refuse les outils. Les seconds lui permettent
d'aller chercher la page que l'extrait cite, un second terme que la première
réponse suggère, ou le bilan quand la question se révèle être une échéance.

Un tour avec l'interrupteur levé (`chat_send`, paramètre `etudes: bool`) :

1. **Le garde-fou, d'abord.** Si la question ressemble à un test noté en cours
   — 随堂练习, 测验, 考试, ou une mention de compte à rebours / temps restant —
   hi-wings répond un refus et **aucun modèle n'est appelé** : il n'y a donc
   aucune réponse à laisser filtrer. Le refus propose de réviser à la place.
   C'est une fonction pure et testée (`looks_like_graded_test`), dans les deux
   sens : les six formulations qui doivent déclencher, et les questions
   ordinaires sur le même cours qui ne doivent pas.
2. **La recherche.** `etudes::decorate` lance les sous-commandes de StudyHub
   lui-même, cachées, 60 s au maximum pour l'ensemble : `cherche` sur les deux
   termes de la question, puis `bilan`. Les termes sont choisis par une
   fonction pure (`terms`) — les suites chinoises d'abord, parce que c'est le
   mot des cours, puis les mots les plus longs, les mots de question écartés.
   Deux, pas plus : chaque terme est un interpréteur lancé de plus. `cherche`
   est une recherche de **phrase** (studyhub.py met toute la requête entre
   guillemets avant de la donner à l'index plein texte), donc une phrase
   entière ne trouve rien et un terme trouve ses pages.
3. **L'injection.** Les extraits (`[id] cours · document · unité : extrait`)
   puis le bilan, dans un bloc `<etudes>` sous la question, tronqué à environ
   8 000 caractères **sur une frontière de ligne** : une ligne de cours coupée
   en deux serait recitée comme un fait amputé de sa fin.
4. **La consigne.** `ETUDES_TURN` levé, `chat::system_prompt` ajoute les règles
   du mode Études : répondre en français, le terme chinois entre parenthèses
   à sa première apparition, s'appuyer uniquement sur les documents fournis,
   citer `[id] document · page`, dire franchement quand le cours ne dit rien,
   et ne jamais répondre à un test noté. Les deux interrupteurs peuvent être
   levés en même temps : les deux jeux de règles s'ajoutent.
5. **Les trois outils.** `ETUDES_TURN` levé, le chat ajoute à ses outils
   (`chat.rs`, `tools_for_turn`) les trois d'Études — et seulement alors :
   cinq outils sur les documents de cours sont cinq outils en travers d'une
   question ordinaire. La boucle elle-même est décrite au §5quater.

| Outil | Ce qu'il lance | Ce qu'il rend |
|---|---|---|
| `etudes_bilan` | `studyhub.py bilan` | le bilan du jour et de demain : cours, planning de révision, devoirs, cartes ★, examens, nouveautés |
| `etudes_cherche(mots, cours?)` | `studyhub.py cherche <mots> [cours]` | les extraits `[id] cours · document · unité : extrait`, 30 au maximum (studyhub.py) |
| `etudes_texte(cours, motif?)` | `studyhub.py texte <cours> <motif>` | le texte des documents du cours dont le nom contient `motif`, page par page |

Les trois sont **en lecture seule**, lancés cachés
(`crate::platform::no_console`), 30 s chacun au maximum — la minute du cahier
est un plafond, et la boucle peut appeler six fois. Le nom de la
sous-commande est choisi ici, jamais par le modèle : `tool_args` est une
fonction pure et testée dans ce sens précis, parce que `sync`, `login` et
`revue` existent dans le même programme. Une réponse vide n'est jamais rendue
telle quelle — « rien trouvé, dis-le plutôt que de répondre de mémoire » — un
modèle à qui l'on tend un résultat vide inventant ce qui aurait dû s'y
trouver. Tout est tronqué à 8 000 caractères sur une frontière de ligne, par
le `clip` qui sert déjà à l'injection.

Pas de StudyHub, ou base occupée : la question repart telle quelle, sans bloc
et sans erreur affichée, et les trois outils répondent que StudyHub n'est pas
sur cette machine.

**Mode révision (L5).** Les cartes ★ dues aujourd'hui, **plafonnées à 20**, en
dur dans la requête du lecteur. Les 382 cartes sont toutes en retard — la plus
ancienne au 13/10 — donc « dues aujourd'hui » veut dire « toutes » : vingt est
une séance qui se termine, demain en apporte vingt autres, et le calendrier se
rattrape tout seul à mesure que SM-2 repousse chaque carte notée. La table
`cards` appartient à l'indexeur et non à la synchronisation : une base jamais
indexée n'en a pas, ce qui n'est pas une erreur non plus.

Dans l'île, une carte à la fois : la question, un bouton **Voir**, puis
**Facile / Moyen / Difficile**. Une note cliquée lance
`studyhub.py revue <id> <note>` — 3 Facile, 2 Moyen, 1 Difficile — et l'île
passe à la suivante sans attendre la réponse. Les cartes notées dans la séance
sont retenues côté île, parce que le lecteur rend la même liste jusqu'à la
prochaine écriture de StudyHub.

La sous-commande `revue` a été **ajoutée à studyhub.py** (répartition en fin de
fichier) : c'est la seule écriture de tout le module, et elle passe par le
programme de l'utilisateur. `grade` y valide ses entrées — un identifiant
inconnu ou une note hors de 0–3 ressort sans rien faire — ce qui est le
comportement voulu : une île en retard ne doit pas pouvoir déranger le
calendrier. Le calcul de l'intervalle reste `next_review` (studyhub.py), écrit
là et couvert par son auto-test. hi-wings **n'écrit jamais** dans
`studyhub.db`.

**Se reconnecter.** Le bouton lance `studyhub.py login all` avec
l'interpréteur déjà trouvé. C'est **la seule** commande du module qui ouvre
volontairement une fenêtre : StudyHub ouvre Edge et l'utilisateur s'y connecte
lui-même. hi-wings ne saisit, ne lit ni ne garde aucun mot de passe.

**Repos.** La pastille regarde toutes les 15 minutes, mais ne lance
l'interpréteur que si la date de modification de la base ou de son journal
d'écriture a bougé. Une synchronisation toutes les 2 heures contre un regard
tous les quarts d'heure : la plupart des tours ne coûtent rien. Aucune
minuterie n'a été ajoutée pour les rappels : c'est la lecture qu'un tour
tranquille saute, pas la réflexion — la dernière réponse du lecteur est gardée
en mémoire et les rappels sont pesés à chaque tour, parce qu'une échéance
arrive avec le temps qui passe et non avec une écriture.

**Silence.** Pas de StudyHub, pas d'interpréteur, base occupée par une
synchronisation : la carte garde ce qu'elle avait et l'île ne dit rien. Aucun
de ces cas n'est une faute de l'utilisateur.

**Jamais.** Les cookies de `StudyHub/data/session/` ne sont ni lus, ni copiés,
ni affichés. Aucun mot de passe n'est demandé. Aucun devoir n'est rendu, aucun
test noté n'est rempli.

## 7. Permissions macOS demandées (récapitulatif pour Louis)

| Permission | Pourquoi | Quand |
|---|---|---|
| Automatisation → Mail | envoyer les mails | premier envoi |
| Automatisation → Terminal / iTerm / navigateur | sauter au bon onglet, lire l'URL | première utilisation |
| Automatisation → Musique *(GitHub only)* | contrôler la lecture Apple Music | première commande depuis le notch |
| Automatisation → Spotify *(GitHub only)* | lire la position, le shuffle, le volume ; piloter la lecture | activation de la pill Spotify, ou première ouverture de sa carte |
| Enregistrement de l'écran | capturer la fenêtre attrapée | première attache |
| Micro + Reconnaissance vocale (optionnel) | dictée | premier clic sur le micro |
| État de Concentration *(GitHub only)* | WhatsApp reste discret pendant une Concentration | activation de WhatsApp, si « Rester discret pendant une Concentration » est coché |

Aucune permission Accessibilité nécessaire.

---

## 8. Codex — filtre « revue automatique » (relais GitHub uniquement)

Le hook hi-wings s'exécute **avant** le routage natif des approbations Codex : pour un tour dont le reviewer d'approbations est automatique (`auto_review`/`strict_auto_review` dans le `turn_context` du rollout), Codex traite la demande lui-même et une carte dans le notch n'aurait aucun sens. Le relais `nb-hook.py` (version GitHub seulement) appelle donc `codex_uses_automatic_review(payload)` **avant toute connexion au socket** pour les `PermissionRequest` de l'agent `codex` et sort immédiatement (stdout vide, code 0) quand la revue automatique est prouvée. Le filtre n'émet jamais de décision et ne touche aucune politique d'approbation côté app.

Règles appliquées :
- seul `payload.transcript_path` est lu, uniquement sous `$CODEX_HOME/sessions` ou `$CODEX_HOME/archived_sessions` (chemin résolu + appartenance vérifiées, fichier régulier ouvert avec `O_NOFOLLOW`/`O_NONBLOCK`) ; lectures bornées : 1 Mio d'en-tête + 8 Mio de queue au maximum, enregistrements JSON complets seulement ;
- `session_meta` doit être le tout premier enregistrement complet du rollout : un premier enregistrement mauvais ou malformé, ou un `session_meta` apparaissant plus tard, est rejeté ;
- identité de session exacte : le `session_id` du hook doit correspondre à `meta.id` ou `meta.session_id` — jamais d'identité déduite d'un nom de dossier ;
- `tool_name` manquant, vide ou non-chaîne → inconnu → relais conservé ;
- suppression seulement si le `turn_id` exact correspond et que ce tour porte exactement un reviewer connu, sans contexte contradictoire ou inconnu ;
- outils `mcp__*` : toujours relayés (un serveur MCP peut imposer son reviewer appel par appel) ;
- session Guardian interne de Codex prouvée (`thread_source == guardian_review` et `source == {'subagent': {'other': 'guardian'}}`, `session_id` hérité correspondant) : supprimée sans contexte de tour ;
- tout cas inconnu, malformé, illisible ou manquant → comportement historique (relais vers le notch).

Limites :
- build GitHub uniquement ; l'intégration App Store de Codex n'existe pas, le relais App Store est inchangé ;
- `turn_context` du tour au-delà des 8 Mio de queue : non analysé → la carte s'affiche (échec fermé) ;
- pas de réglage : le filtre est purement heuristique et échoue toujours dans le sens « montrer la carte ».


Tests : `tests/test_codex_auto_review.py` (classifieur pur + intégration sous-processus du vrai relais extrait, socket Unix temporaire isolé — jamais le socket de production), lancés par `scripts/test-codex-auto-review.sh` dans la CI.

### Codex native approval acceptance

Validated on macOS with Codex CLI `0.162.0-alpha.17.2` in an isolated
`CODEX_HOME`, using the generated relay and a separate Unix socket whose
listener always returned `ask`:

- `approvals_reviewer = "user"`, `on-request`, read-only sandbox: the relay
  received one `PermissionRequest`; Codex displayed its native confirmation.
  A one-time approval ran a harmless `printf` marker successfully.
- `approvals_reviewer = "auto_review"` with the same approval policy/sandbox:
  the native Guardian review completed the marker command and the listener
  count stayed at one. The persisted turn context recorded `auto_review`.

These are native CLI checks; they do not claim Desktop question-card coverage.
The production profile, hook trust and hi-wings installation were unchanged.
