//! MCP : les connecteurs que d'autres ont déjà écrits.
//!
//! OpenJarvis portait un dossier `connectors` de 41 fichiers, et son nom ment :
//! ce sont des sources documentaires pour sa recherche approfondie, pas de quoi
//! brancher un service. Le vrai connecteur universel est **MCP** — un protocole,
//! donc un écrit de trois cents lignes ici au lieu d'un connecteur par service à
//! maintenir pour toujours.
//!
//! hi-wings était déjà un **serveur** MCP : `hiwings-hook mcp` est le serveur de
//! permission que Claude Code interroge (claude_code.rs). Ceci est l'autre côté,
//! le **client**, qui n'existait pas.
//!
//! Le transport est **stdio** et rien d'autre : un serveur MCP est un programme
//! lancé sur cette machine, à qui on parle en JSON-RPC ligne par ligne sur son
//! entrée et sa sortie. C'est la forme que prennent presque tous les serveurs
//! publiés, et elle n'ajoute aucune dépendance — `tokio` a déjà `process`.
//!
//! La configuration est `%LOCALAPPDATA%\hi-wings\mcp.json`, **au format que
//! Claude Code et Claude Desktop emploient déjà**, pour qu'une configuration que
//! l'utilisateur a déjà se colle telle quelle :
//!
//! ```json
//! { "mcpServers": {
//!     "memory": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-memory"] }
//! } }
//! ```
//!
//! Ce qui tient lieu de garde-fou :
//!
//! - **le fichier.** Un serveur MCP est un programme quelconque avec les droits
//!   de l'utilisateur. Rien ne tourne tant qu'il ne l'a pas écrit lui-même dans
//!   ce fichier ; pas d'installation automatique, pas de registre, pas de
//!   découverte sur le réseau.
//! - **la rangée dans l'île.** Chaque appel d'outil dessine sa rangée dans la
//!   conversation, celui d'un serveur MCP comme les autres : ce qui part dans le
//!   contexte du modèle se voit pendant que ça se fait (`src/core/tools.ts`).
//! - **un délai sur tout.** Un serveur qui ne répond pas ne tient pas le tour :
//!   il rend une erreur que le modèle lit, et la conversation continue.
//!
//! Le nom d'un outil est `mcp__<serveur>__<outil>`, comme dans Claude Code : il
//! dit d'où vient l'outil, et il suffit à savoir à qui renvoyer l'appel.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};

/// La version du protocole qu'on annonce. Un serveur plus récent répond avec la
/// sienne ; on ne s'en sert pas, on ne négocie rien de plus que les outils.
const PROTOCOL: &str = "2025-03-26";

/// Au-delà, le serveur est considéré muet. Large au démarrage, parce que `npx`
/// va parfois chercher le paquet. Jamais l'infini : c'est le tour de
/// l'utilisateur qui attend au bout.
const HANDSHAKE: Duration = Duration::from_secs(30);
const CALL: Duration = Duration::from_secs(60);

/// Une ligne de JSON-RPC plus longue que cela n'est pas une réponse, c'est un
/// serveur qui déraille — et la mémoire de cette machine est de 8 Go.
const MAX_LINE: u64 = 4 << 20;

/// Le plafond de mémoire que **tous** les serveurs MCP se partagent. Un Go sur
/// les huit de cette machine : large pour des serveurs qui parlent JSON-RPC, et
/// un vrai plafond quand l'un d'eux s'emballe.
#[cfg(windows)]
const CEILING: usize = 1 << 30;

/// Le plafond, créé une fois. `None` quand Windows n'en donne pas : les
/// serveurs tournent alors sans, et le journal le dit — mieux vaut un
/// connecteur sans plafond que pas de connecteur.
#[cfg(windows)]
fn jail() -> Option<&'static crate::platform::Jail> {
    static JAIL: OnceLock<Option<crate::platform::Jail>> = OnceLock::new();
    JAIL.get_or_init(|| {
        let made = crate::platform::Jail::new(CEILING);
        if made.is_none() {
            crate::log::line("mcp: no job object, so its servers run with no ceiling".to_string());
        }
        made
    })
    .as_ref()
}

#[derive(Debug, Clone, Deserialize)]
struct Config {
    #[serde(default, rename = "mcpServers")]
    servers: HashMap<String, Entry>,
}

#[derive(Debug, Clone, Deserialize)]
struct Entry {
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: HashMap<String, String>,
    /// `"disabled": true` laisse un serveur dans le fichier sans le lancer —
    /// ce que fait la configuration de Claude Code, et la nôtre la lit.
    #[serde(default)]
    disabled: bool,
}

fn file() -> PathBuf {
    crate::platform::local_dir().join("mcp.json")
}

/// La configuration, ou rien. Un fichier absent est le cas ordinaire : il veut
/// dire que l'utilisateur n'a branché aucun serveur, et c'est un silence, pas
/// une erreur.
fn config() -> Config {
    let Ok(text) = std::fs::read_to_string(file()) else {
        return Config { servers: HashMap::new() };
    };
    match serde_json::from_str(&text) {
        Ok(parsed) => parsed,
        Err(why) => {
            crate::log::line(format!("mcp: {} cannot be read: {why}", file().display()));
            Config { servers: HashMap::new() }
        }
    }
}

/// Un serveur qui tourne : son processus, et le tuyau dans les deux sens.
struct Link {
    name: String,
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Link {
    /// Démarre le programme et fait la poignée de main. `None` si le programme
    /// n'existe pas, ne parle pas le protocole ou ne répond pas à temps.
    async fn open(name: &str, entry: &Entry) -> Option<Self> {
        let mut command = Command::new(&entry.command);
        command
            .args(&entry.args)
            .envs(&entry.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // La sortie d'erreur part au néant exprès : un serveur MCP y écrit
            // ses journaux, parfois sans fin, et personne ne les lit ici. Une
            // conduite que personne ne vide finit par bloquer le serveur.
            .stderr(Stdio::null());
        // Jamais de console qui clignote : `npx` en ouvrirait une, et le cahier
        // l'interdit (§ « ne jamais lancer de fenêtre console »).
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(why) => {
                crate::log::line(format!("mcp: {name} will not start ({}): {why}", entry.command));
                return None;
            }
        };
        // Sous le plafond avant d'échanger un mot : la mémoire du processus et
        // de tout ce qu'il lancera est bornée, et le noyau tue l'arbre quand
        // hi-wings s'en va — y compris quand il plante, qui est précisément le
        // moment où `Drop` ne passe pas et où un `npx` resterait orphelin.
        #[cfg(windows)]
        if let (Some(jail), Some(pid)) = (jail(), child.id()) {
            if !jail.hold(pid) {
                crate::log::line(format!("mcp: {name} could not be put under the ceiling"));
            }
        }
        let stdin = child.stdin.take()?;
        let stdout = BufReader::new(child.stdout.take()?);
        let mut link = Link { name: name.to_string(), child, stdin, stdout, next_id: 1 };
        let hello = json!({
            "protocolVersion": PROTOCOL,
            "capabilities": {},
            "clientInfo": { "name": "hi-wings", "version": env!("CARGO_PKG_VERSION") },
        });
        if let Err(why) = link.ask("initialize", hello, HANDSHAKE).await {
            crate::log::line(format!("mcp: {name} will not shake hands: {why}"));
            return None;
        }
        // Exigée par la spécification, et sans réponse : plusieurs serveurs
        // refusent tout le reste tant qu'elle n'est pas passée.
        link.notify("notifications/initialized").await;
        Some(link)
    }

    /// Une requête, sa réponse. Les notifications qui arrivent entre les deux
    /// sont sautées : un serveur en envoie quand il veut, et seul l'`id` demandé
    /// termine l'attente.
    async fn ask(&mut self, method: &str, params: Value, patience: Duration) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let line = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let out = format!("{line}\n");
        let name = self.name.clone();
        let exchange = async {
            self.stdin.write_all(out.as_bytes()).await.map_err(|e| e.to_string())?;
            self.stdin.flush().await.map_err(|e| e.to_string())?;
            loop {
                let mut got = String::new();
                let read = (&mut self.stdout)
                    .take(MAX_LINE)
                    .read_line(&mut got)
                    .await
                    .map_err(|e| e.to_string())?;
                if read == 0 {
                    return Err(format!("{name} closed the connection"));
                }
                let Ok(message) = serde_json::from_str::<Value>(got.trim()) else { continue };
                if message["id"].as_u64() != Some(id) {
                    continue; // une notification, ou la réponse d'un autre appel
                }
                if let Some(why) = message["error"]["message"].as_str() {
                    return Err(why.to_string());
                }
                return Ok(message["result"].clone());
            }
        };
        match tokio::time::timeout(patience, exchange).await {
            Ok(out) => out,
            Err(_) => Err(format!("{} did not answer in time", self.name)),
        }
    }

    async fn notify(&mut self, method: &str) {
        let line = format!("{}\n", json!({ "jsonrpc": "2.0", "method": method }));
        let _ = self.stdin.write_all(line.as_bytes()).await;
        let _ = self.stdin.flush().await;
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        // Le processus ne survit pas à son lien : un serveur orphelin reste
        // dans la liste des tâches et garde sa mémoire.
        let _ = self.child.start_kill();
    }
}

/// Les serveurs vivants, par nom.
///
/// ponytail: un verrou par serveur, tenu pendant tout l'échange — les appels
/// d'outils sont déjà séquentiels dans la boucle du chat. À revoir seulement si
/// deux tours parlent au même serveur en même temps.
type Live = HashMap<String, tokio::sync::Mutex<Link>>;

fn live() -> &'static tokio::sync::RwLock<Live> {
    static LIVE: OnceLock<tokio::sync::RwLock<Live>> = OnceLock::new();
    LIVE.get_or_init(|| tokio::sync::RwLock::new(HashMap::new()))
}

/// Les outils annoncés, déjà dans la forme qu'un tour attend. Rempli par
/// `start`, lu sans attendre par `tools()` : `tools_for_turn` n'est pas
/// asynchrone, et un tour ne doit pas attendre qu'un serveur se réveille.
fn declared() -> &'static Mutex<Vec<Value>> {
    static DECLARED: OnceLock<Mutex<Vec<Value>>> = OnceLock::new();
    DECLARED.get_or_init(|| Mutex::new(Vec::new()))
}

/// Ce que les serveurs branchés savent faire. Vide tant que rien n'a répondu —
/// et vide pour toujours quand il n'y a pas de `mcp.json`, qui est le cas
/// ordinaire.
pub fn tools() -> Vec<Value> {
    declared().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// `mcp__memory__create_entities` → `("memory", "create_entities")`.
///
/// Le nom porte son serveur, comme dans Claude Code : il n'y a pas de table à
/// tenir à jour, et deux serveurs qui nomment un outil pareil ne se marchent
/// pas dessus.
fn split(name: &str) -> Option<(&str, &str)> {
    name.strip_prefix("mcp__")?.split_once("__")
}

/// Le nom d'un serveur ne peut pas porter le séparateur, sinon `split` le
/// coupe au mauvais endroit et l'appel part chez personne.
fn usable(name: &str) -> bool {
    !name.is_empty() && !name.contains("__")
}

/// Ce qu'un serveur a annoncé, dans la forme qu'un tour attend.
fn declarations(server: &str, listed: &Value) -> Vec<Value> {
    listed["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|tool| {
            let their_name = tool["name"].as_str()?;
            Some(json!({
                "name": format!("mcp__{server}__{their_name}"),
                "description": tool["description"].as_str().unwrap_or(their_name),
                // Un serveur qui n'annonce pas de schéma prend un objet vide
                // plutôt que rien : un outil sans `input_schema` est refusé par
                // l'API, et il emporterait tout le tour avec lui.
                "input_schema": tool
                    .get("inputSchema")
                    .filter(|schema| schema.is_object())
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
            }))
        })
        .collect()
}

/// Démarre chaque serveur configuré et retient ce qu'il sait faire.
///
/// Au lancement de l'app, une fois. Un serveur qui ne démarre pas est noté et
/// sauté : les autres marchent. Rien n'est réessayé — un serveur cassé qu'on
/// relance en boucle, c'est un processus par minute.
pub fn start() {
    tauri::async_runtime::spawn(async move { connect(config()).await });
}

/// Le travail de `start`, séparé pour qu'un test lui donne une configuration
/// sans écrire dans le dossier de l'utilisateur.
async fn connect(config: Config) {
    {
        if config.servers.is_empty() {
            return;
        }
        let mut found = Vec::new();
        let mut open = live().write().await;
        for (name, entry) in &config.servers {
            if entry.disabled {
                continue;
            }
            if !usable(name) {
                crate::log::line(format!("mcp: {name:?} is not a usable server name (no `__`)"));
                continue;
            }
            let Some(mut link) = Link::open(name, entry).await else { continue };
            match link.ask("tools/list", json!({}), HANDSHAKE).await {
                Ok(listed) => {
                    let theirs = declarations(name, &listed);
                    crate::log::line(format!("mcp: {name} offers {} tool(s)", theirs.len()));
                    found.extend(theirs);
                    open.insert(name.clone(), tokio::sync::Mutex::new(link));
                }
                Err(why) => crate::log::line(format!("mcp: {name} lists no tools: {why}")),
            }
        }
        drop(open);
        *declared().lock().unwrap_or_else(|e| e.into_inner()) = found;
    }
}

/// Fait tourner un outil MCP, ou `None` quand le nom est celui de quelqu'un
/// d'autre.
///
/// L'erreur est rendue **au modèle**, pas levée : un serveur muet est un fait
/// que le tour peut dire à l'utilisateur, et il ne doit pas lui coûter sa
/// réponse.
pub async fn run_tool(name: &str, input: &Value) -> Option<String> {
    let (server, tool) = split(name)?;
    let open = live().read().await;
    let Some(held) = open.get(server) else {
        return Some(format!("The MCP server {server:?} is not running."));
    };
    let asked = json!({ "name": tool, "arguments": input.clone() });
    let out = held.lock().await.ask("tools/call", asked, CALL).await;
    Some(match out {
        Ok(result) => said(&result),
        Err(why) => format!("{server} could not run {tool}: {why}"),
    })
}

/// Ce qu'un `tools/call` a répondu, en texte. Le protocole rend une liste de
/// blocs ; seul le texte sert ici, et une image ou un son est **nommé** plutôt
/// que jeté en silence — le modèle doit pouvoir dire qu'il n'a pas pu le lire.
fn said(result: &Value) -> String {
    let mut out = Vec::new();
    for block in result["content"].as_array().into_iter().flatten() {
        match block["type"].as_str() {
            Some("text") => out.push(block["text"].as_str().unwrap_or_default().to_string()),
            Some(other) => out.push(format!("[{other}, which cannot be read here]")),
            None => {}
        }
    }
    let text = out.join("\n").trim().to_string();
    if text.is_empty() {
        // Un outil qui agit sans rien dire a réussi : sans cette ligne le modèle
        // le rappelle pour voir.
        return "Done, with nothing to report.".into();
    }
    if result["isError"].as_bool() == Some(true) {
        return format!("The tool reported an error: {text}");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_name_says_which_server_it_came_from() {
        assert_eq!(split("mcp__memory__create_entities"), Some(("memory", "create_entities")));
        // Un outil à nous n'appartient à aucun serveur MCP.
        assert_eq!(split("etudes_bilan"), None);
        assert_eq!(split("plan_task"), None);
        assert_eq!(split("mcp__memory"), None);
    }

    #[test]
    fn a_server_whose_name_would_break_the_routing_is_refused() {
        assert!(usable("memory"));
        assert!(usable("my-server.2"));
        // `split` couperait au mauvais endroit : l'appel partirait chez
        // personne, et il vaut mieux le dire au démarrage.
        assert!(!usable("my__server"));
        assert!(!usable(""));
    }

    #[test]
    fn the_config_is_the_one_claude_code_already_uses() {
        let text = r#"{
            "mcpServers": {
                "memory": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-memory"] },
                "shut": { "command": "node", "args": ["x.js"], "env": { "K": "v" }, "disabled": true }
            }
        }"#;
        let config: Config = serde_json::from_str(text).unwrap();
        assert_eq!(config.servers.len(), 2);
        let memory = &config.servers["memory"];
        assert_eq!(memory.command, "npx");
        assert_eq!(memory.args, ["-y", "@modelcontextprotocol/server-memory"]);
        assert!(memory.env.is_empty());
        assert!(!memory.disabled);
        assert!(config.servers["shut"].disabled);
        assert_eq!(config.servers["shut"].env["K"], "v");
    }

    #[test]
    fn a_config_with_nothing_in_it_is_a_silence_not_an_error() {
        let empty: Config = serde_json::from_str("{}").unwrap();
        assert!(empty.servers.is_empty());
        let other: Config = serde_json::from_str(r#"{"otherKey": 1}"#).unwrap();
        assert!(other.servers.is_empty());
    }

    #[test]
    fn a_declared_tool_always_has_a_name_and_a_schema() {
        let listed = json!({ "tools": [
            { "name": "search", "description": "Finds things", "inputSchema": { "type": "object", "properties": { "q": { "type": "string" } } } },
            { "name": "bare" },
            { "name": "wrong_schema", "inputSchema": "not an object" },
            { "description": "no name at all" }
        ]});
        let tools = declarations("memory", &listed);
        // Celui sans nom est sauté : il n'y a rien à quoi renvoyer l'appel.
        assert_eq!(tools.len(), 3);
        assert_eq!(tools[0]["name"], "mcp__memory__search");
        assert_eq!(tools[0]["input_schema"]["properties"]["q"]["type"], "string");
        // Sans schéma, ou avec un schéma qui n'est pas un objet, l'API refuse
        // l'outil et le tour entier tombe avec lui : un objet vide le sauve.
        assert_eq!(tools[1]["name"], "mcp__memory__bare");
        assert_eq!(tools[1]["input_schema"], json!({ "type": "object", "properties": {} }));
        assert_eq!(tools[2]["input_schema"], json!({ "type": "object", "properties": {} }));
        // Sans description, le nom en tient lieu plutôt qu'un vide.
        assert_eq!(tools[1]["description"], "bare");
    }

    /// Le client contre un vrai serveur : un processus, la poignée de main, la
    /// liste, un appel qui marche, un appel qui échoue.
    ///
    /// Ignoré parce qu'il lance un programme et dépend d'un Python sur cette
    /// machine, ce que `npm test` ne doit pas supposer. À lancer à la main
    /// après avoir touché au protocole :
    ///
    /// ```text
    /// cargo test --lib the_client_talks_to_a_real_server -- --ignored --nocapture
    /// ```
    ///
    /// `HIWINGS_MCP_STUB` donne le chemin du serveur d'essai (scratchpad).
    #[test]
    #[ignore = "spawns a real MCP server process"]
    fn the_client_talks_to_a_real_server() {
        let Ok(stub) = std::env::var("HIWINGS_MCP_STUB") else {
            panic!("set HIWINGS_MCP_STUB to the stub server's path");
        };
        let python = std::env::var("HIWINGS_MCP_PYTHON").unwrap_or_else(|_| "python".into());
        let mut servers = HashMap::new();
        servers.insert(
            "stub".to_string(),
            Entry { command: python, args: vec!["-I".into(), stub], env: HashMap::new(), disabled: false },
        );
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        runtime.block_on(async {
            connect(Config { servers }).await;
            let offered = tools();
            println!("offered: {}", serde_json::to_string_pretty(&offered).unwrap());
            assert_eq!(offered.len(), 2, "the stub offers two tools");
            assert_eq!(offered[0]["name"], "mcp__stub__echo");
            // Celui qui n'annonce pas de schéma en reçoit un : sans cela l'API
            // refuse l'outil et le tour entier tombe avec lui.
            let bare = offered.iter().find(|t| t["name"] == "mcp__stub__bare").expect("bare is offered");
            assert_eq!(bare["input_schema"], json!({ "type": "object", "properties": {} }));

            // Un appel qui marche, malgré la notification que le serveur glisse
            // avant chaque réponse.
            let said = run_tool("mcp__stub__echo", &json!({ "say": "bonjour" })).await;
            assert_eq!(said.as_deref(), Some("echo: bonjour"));

            // Un outil qui échoue le dit au modèle, il ne lève rien.
            let said = run_tool("mcp__stub__bare", &json!({})).await.unwrap();
            assert!(said.starts_with("The tool reported an error:"), "{said}");

            // Un serveur qui n'existe pas est un fait, pas une panne.
            let said = run_tool("mcp__nobody__x", &json!({})).await.unwrap();
            assert!(said.contains("not running"), "{said}");

            // Et un nom qui n'est pas le nôtre reste à son propriétaire.
            assert!(run_tool("plan_task", &json!({})).await.is_none());
            println!("the client talks to a real server: every check passed");
        });
    }

    #[test]
    fn what_a_call_answered_reads_as_text_whatever_came_back() {
        assert_eq!(said(&json!({ "content": [{ "type": "text", "text": "42" }] })), "42");
        assert_eq!(
            said(&json!({ "content": [{"type":"text","text":"a"}, {"type":"text","text":"b"}] })),
            "a\nb"
        );
        // Ce qui ne se lit pas est nommé, jamais jeté en silence.
        assert_eq!(
            said(&json!({ "content": [{ "type": "image", "data": "…" }] })),
            "[image, which cannot be read here]"
        );
        // Agir sans rien dire est une réussite : sans cela le modèle rappelle.
        assert_eq!(said(&json!({ "content": [] })), "Done, with nothing to report.");
        assert_eq!(said(&json!({})), "Done, with nothing to report.");
        assert!(
            said(&json!({ "content": [{"type":"text","text":"nope"}], "isError": true }))
                .starts_with("The tool reported an error:")
        );
    }
}
