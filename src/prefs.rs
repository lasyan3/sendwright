//! Préférences de l'application, dans un fichier JSON propre à l'utilisateur.
use crate::{save::replace_file, tree::Sort};
use anyhow::{Context, Result};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

/// Emplacement des requêtes ouvertes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum TabLayout {
    /// À droite de la fenêtre.
    #[default]
    Vertical,
    /// Au-dessus de la requête.
    Horizontal,
}

/// Emplacement de la réponse.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ResponseLayout {
    /// Sous la requête : plus de largeur pour les longues lignes.
    #[default]
    Below,
    /// À droite de la requête.
    Beside,
}

#[derive(Default)]
pub struct Preferences {
    pub tabs: TabLayout,
    pub response: ResponseLayout,
    /// Environnement affiché en tableau plutôt qu'en JSON.
    pub env_table: bool,
    /// Contenu lu, pour conserver les champs inconnus de cette version.
    source: Map<String, Value>,
}

impl Preferences {
    /// Un fichier absent donne les valeurs par défaut.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            text => text.with_context(|| format!("lecture de {}", path.display()))?,
        };
        let source: Map<String, Value> =
            serde_json::from_str(&text).with_context(|| format!("contenu de {}", path.display()))?;
        let tabs = match source.get("tabs").and_then(Value::as_str) {
            Some("horizontal") => TabLayout::Horizontal,
            _ => TabLayout::Vertical,
        };
        let response = match source.get("response").and_then(Value::as_str) {
            Some("beside") => ResponseLayout::Beside,
            _ => ResponseLayout::Below,
        };
        let env_table = source.get("environment").and_then(Value::as_str) == Some("table");
        Ok(Self { tabs, response, env_table, source })
    }

    /// Ordre d'affichage d'une collection, désignée par le chemin de son fichier.
    pub fn sort(&self, collection: &str) -> Sort {
        let saved = self.collection(collection)["sort"].as_str();
        Sort::ALL.iter().find(|(_, id, _)| Some(*id) == saved).map_or(Sort::Manual, |(sort, ..)| *sort)
    }

    pub fn set_sort(&mut self, collection: &str, sort: Sort) {
        let id = Sort::ALL.iter().find(|(s, ..)| *s == sort).map(|(_, id, _)| *id);
        self.collection_mut(collection)["sort"] = json!(id);
    }

    /// Date du dernier envoi de chaque requête d'une collection.
    pub fn used(&self, collection: &str) -> HashMap<String, u64> {
        let used = self.collection(collection)["used"].as_object();
        used.into_iter().flatten().filter_map(|(id, at)| Some((id.clone(), at.as_u64()?))).collect()
    }

    pub fn set_used(&mut self, collection: &str, request: &str, at: u64) {
        let used = &mut self.collection_mut(collection)["used"];
        if !used.is_object() {
            *used = json!({});
        }
        used[request] = json!(at);
    }

    fn collection(&self, path: &str) -> &Value {
        self.source.get("collections").map_or(&Value::Null, |all| &all[path])
    }

    fn collection_mut(&mut self, path: &str) -> &mut Value {
        let all = self.source.entry("collections").or_insert_with(|| json!({}));
        if !all.is_object() {
            *all = json!({});
        }
        if !all[path].is_object() {
            all[path] = json!({});
        }
        &mut all[path]
    }

    pub fn save(&mut self, path: &Path) -> Result<()> {
        let tabs = match self.tabs {
            TabLayout::Vertical => "vertical",
            TabLayout::Horizontal => "horizontal",
        };
        self.source.insert("tabs".into(), json!(tabs));
        let response = match self.response {
            ResponseLayout::Below => "below",
            ResponseLayout::Beside => "beside",
        };
        self.source.insert("response".into(), json!(response));
        self.source.insert("environment".into(), json!(if self.env_table { "table" } else { "json" }));
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder).with_context(|| format!("création de {}", folder.display()))?;
        }
        replace_file(path, &(serde_json::to_string_pretty(&self.source)? + "\n"))
    }
}

/// `%APPDATA%\insomnia-lite\preferences.json` sous Windows, `~/.config/insomnia-lite/preferences.json` ailleurs.
pub fn default_path() -> Option<PathBuf> {
    let folder = |name| env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        folder("APPDATA")
    } else {
        folder("XDG_CONFIG_HOME").or_else(|| Some(folder("HOME")?.join(".config")))
    };
    Some(base?.join("insomnia-lite").join("preferences.json"))
}
