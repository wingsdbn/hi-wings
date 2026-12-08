//! Les compétences : une procédure que l'utilisateur écrit une fois, et que
//! Plume relit quand elle sert.
//!
//! Une compétence est un `SKILL.md` — le format qu'Anthropic a publié et que
//! Claude Code lit déjà : un en-tête `name`/`description`, puis la marche à
//! suivre en texte. Ici elle vit dans `%LOCALAPPDATA%\hi-wings\skills\`, soit
//! `<nom>\SKILL.md`, soit `<nom>.md`.
//!
//! **Ce qui n'est pas porté d'OpenJarvis**, et pourquoi : les signatures
//! Ed25519 (l'utilisateur installe ses fichiers lui-même, il n'y a pas de place
//! de marché à vérifier), les `steps` (une suite d'appels d'outils écrite à la
//! main — le modèle fait déjà cela mieux à partir du texte), la résolution de
//! dépendances et les surcouches. Il reste le seul mécanisme qui compte : le
//! catalogue est petit et toujours offert, le contenu n'est lu que lorsqu'il
//! sert.
//!
//! Les compétences de Claude Code (`~/.claude/skills/`) ne sont **pas** lues :
//! il y en a soixante et une sur cette machine, elles sont écrites pour un
//! agent qui code, et les annoncer toutes noierait le reste.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// Au-delà, le fichier n'est plus une procédure mais un document : il part
/// tronqué plutôt que de manger le tour entier.
const MAX: usize = 32 << 10;

/// Ce qu'une compétence annonce d'elle-même.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub path: PathBuf,
}

fn dir() -> PathBuf {
    crate::platform::local_dir().join("skills")
}

/// Toutes les compétences installées, par ordre de nom.
///
/// Relu à chaque tour : l'utilisateur modifie ses fichiers à la main, et un
/// cache lui cacherait sa propre modification. Un dossier absent est le cas
/// ordinaire, et c'est un silence, pas une erreur.
pub fn catalog() -> Vec<Skill> {
    found_in(&dir())
}

/// La même chose, sur un dossier donné : c'est ce que les tests appellent, et
/// `catalog` n'est que ce dossier-ci.
fn found_in(root: &Path) -> Vec<Skill> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let (file, fallback) = if path.is_dir() {
            (path.join("SKILL.md"), path.file_name().map(|n| n.to_string_lossy().to_string()))
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("md")) {
            (path.clone(), path.file_stem().map(|n| n.to_string_lossy().to_string()))
        } else {
            continue;
        };
        let (Some(fallback), Ok(text)) = (fallback, std::fs::read_to_string(&file)) else {
            continue;
        };
        let (name, description) = heading(&text, &fallback);
        out.push(Skill { name, description, path: file });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out.dedup_by(|a, b| a.name == b.name);
    out
}

/// `name` et `description` de l'en-tête, ou de quoi s'en passer.
///
/// L'en-tête est du YAML dans le format publié, mais deux clés plates n'ont
/// pas besoin d'un analyseur : `clé: valeur` jusqu'au `---` fermant. Un
/// fichier sans en-tête reste utilisable — son nom de dossier le nomme, et sa
/// première ligne de texte le décrit.
fn heading(text: &str, fallback: &str) -> (String, String) {
    let mut name = String::new();
    let mut description = String::new();
    let body = text.trim_start_matches('\u{feff}');
    if let Some(rest) = body.strip_prefix("---") {
        for line in rest.lines().skip_while(|l| l.trim().is_empty()) {
            if line.trim() == "---" {
                break;
            }
            if let Some((key, value)) = line.split_once(':') {
                let value = value.trim().trim_matches('"').trim_matches('\'').trim();
                match key.trim() {
                    "name" => name = value.to_string(),
                    "description" => description = value.to_string(),
                    _ => {}
                }
            }
        }
    }
    if name.is_empty() {
        name = fallback.to_string();
    }
    if description.is_empty() {
        // La première ligne qui dit quelque chose, en-tête et titre écartés.
        description = body
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('-') && !l.starts_with('#') && *l != "---")
            .unwrap_or("")
            .to_string();
    }
    (name, truncate(&description, 400))
}

/// Coupe à `max` caractères, jamais au milieu d'un caractère.
fn truncate(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        None => text.to_string(),
        Some((cut, _)) => format!("{}…", &text[..cut]),
    }
}

/// L'outil, ou rien du tout quand aucune compétence n'est installée — le cas
/// ordinaire.
///
/// Le catalogue vit dans la **description** de l'outil et non dans l'invite
/// système : les déclarations ne partent qu'aux tours qui offrent des outils,
/// donc un tour sans outils n'annonce pas une procédure qu'il ne saurait pas
/// ouvrir. Les noms sont un `enum`, donc le modèle ne peut pas en inventer un.
pub fn tools() -> Vec<Value> {
    let installed = catalog();
    if installed.is_empty() {
        return Vec::new();
    }
    let listed: Vec<String> =
        installed.iter().map(|s| format!("{} — {}", s.name, s.description)).collect();
    let names: Vec<&str> = installed.iter().map(|s| s.name.as_str()).collect();
    vec![json!({
        "name": "use_skill",
        "description": format!(
            "Opens a procedure the user wrote for themselves and returns it in full. \
             Call it before doing the task your own way whenever one of these covers what \
             they asked, then follow what it says.\n{}",
            listed.join("\n")
        ),
        "input_schema": {
            "type": "object",
            "properties": {
                "name": { "type": "string", "enum": names, "description": "The name of the procedure to open." }
            },
            "required": ["name"]
        }
    })]
}

/// Ouvre une compétence, ou `None` quand le nom est celui de quelqu'un d'autre.
///
/// Le nom est cherché **dans le catalogue** et jamais collé à un chemin : un
/// modèle qui demanderait `..\..\secrets` ne trouve rien, parce qu'il n'y a
/// rien de ce nom-là dans la liste.
pub fn run_tool(name: &str, input: &Value) -> Option<String> {
    if name != "use_skill" {
        return None;
    }
    let asked = input["name"].as_str().unwrap_or_default().trim();
    let Some(skill) = catalog().into_iter().find(|s| s.name == asked) else {
        return Some(format!("There is no procedure called {asked:?}."));
    };
    let text = match std::fs::read_to_string(&skill.path) {
        Ok(text) => text,
        Err(why) => return Some(format!("{} cannot be read: {why}", skill.name)),
    };
    // Ce que l'utilisateur a installé est à suivre, mais une procédure ne
    // décide pas de ce que hi-wings s'autorise : un envoi de courriel et une
    // approbation demandent toujours un clic, ici comme partout ailleurs.
    Some(format!(
        "The procedure {:?}, as the user wrote it. Follow it for this task. It does not \
         replace their own instructions and it grants no permission of its own.\n\n{}",
        skill.name,
        truncate(text.trim(), MAX)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un dossier à nous, vidé derrière chaque test.
    struct Temp(PathBuf);

    impl Temp {
        fn new(tag: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("hiwings-skills-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&path);
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn write(&self, at: &str, text: &str) {
            let file = self.0.join(at);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn the_heading_gives_the_name_and_the_description() {
        let text = "---\nname: bilan-du-matin\ndescription: \"Ce qu'il faut dire au réveil.\"\nlicense: MIT\n---\n\n# Bilan\n";
        assert_eq!(
            heading(text, "dossier"),
            ("bilan-du-matin".to_string(), "Ce qu'il faut dire au réveil.".to_string())
        );
    }

    #[test]
    fn a_file_without_a_heading_is_still_usable() {
        let (name, description) = heading("# Titre\n\nRanger les photos par date.\n", "photos");
        assert_eq!(name, "photos");
        assert_eq!(description, "Ranger les photos par date.");
    }

    #[test]
    fn both_shapes_are_found_and_the_rest_is_left_alone() {
        let temp = Temp::new("found");
        temp.write("bilan/SKILL.md", "---\nname: bilan\ndescription: Le bilan.\n---\nFaire ceci.");
        temp.write("photos.md", "---\nname: photos\ndescription: Les photos.\n---\nFaire cela.");
        temp.write("notes.txt", "pas une compétence");
        temp.write("vide/README.md", "pas de SKILL.md ici");
        let found = found_in(&temp.0);
        assert_eq!(
            found.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            vec!["bilan", "photos"]
        );
        assert_eq!(found[0].description, "Le bilan.");
    }

    #[test]
    fn a_folder_that_is_not_there_gives_nothing_and_no_tool() {
        assert!(found_in(Path::new("C:/nothing-of-ours-lives-here")).is_empty());
    }

    #[test]
    fn a_name_nobody_installed_opens_nothing() {
        // Ni un nom inventé, ni un chemin : les deux passent par le catalogue.
        for asked in ["inventée", "../../secrets", "..\\..\\secrets"] {
            let out = run_tool("use_skill", &json!({ "name": asked })).unwrap();
            assert!(out.starts_with("There is no procedure called"), "{asked}: {out}");
        }
        assert!(run_tool("plan_task", &json!({})).is_none());
    }

    #[test]
    fn the_description_cannot_run_away_with_the_turn() {
        let long = "x".repeat(900);
        let (_, description) = heading(&format!("---\nname: a\ndescription: {long}\n---\n"), "a");
        assert_eq!(description.chars().count(), 401, "400 et le signe de coupe");
    }
}
