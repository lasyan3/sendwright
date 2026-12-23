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

/// Requête ouverte, retrouvée au prochain démarrage.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenedRequest {
    /// Chemin du fichier de sa collection.
    pub collection: String,
    pub request: String,
    /// C'est celle qui est affichée.
    pub shown: bool,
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

    /// Ordre d'affichage de tout l'espace de travail.
    pub fn sort(&self) -> Sort {
        let find = |saved: &Value| Sort::ALL.iter().find(|(_, id, _)| saved == id).map(|(sort, ..)| *sort);
        match self.source.get("sort") {
            Some(saved) => find(saved),
            // Fichier d'une version où chaque collection avait son tri : reprend le premier choisi.
            None => self.workspace().iter().find_map(|path| find(&self.collection(path)["sort"])),
        }
        .unwrap_or_default()
    }

    pub fn set_sort(&mut self, sort: Sort) {
        let id = Sort::ALL.iter().find(|(s, ..)| *s == sort).map(|(_, id, _)| *id);
        self.source.insert("sort".into(), json!(id));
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

    /// Fichiers des collections de l'espace de travail, dans l'ordre d'affichage.
    pub fn workspace(&self) -> Vec<String> {
        match self.source.get("workspace").and_then(Value::as_array) {
            Some(paths) => paths.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect(),
            // Fichier d'une version à une seule collection : reprend celles qui y ont servi.
            None => {
                let known = self.source.get("collections").and_then(Value::as_object);
                known.into_iter().flatten().map(|(path, _)| path.clone()).filter(|p| Path::new(p).exists()).collect()
            }
        }
    }

    pub fn set_workspace(&mut self, paths: &[String]) {
        self.source.insert("workspace".into(), json!(paths));
    }

    /// Requêtes ouvertes, dans l'ordre des onglets.
    pub fn opened(&self) -> Vec<OpenedRequest> {
        let saved = self.source.get("opened").and_then(Value::as_array);
        let text = |v: &Value| v.as_str().map(str::to_owned);
        saved
            .into_iter()
            .flatten()
            .filter_map(|o| {
                Some(OpenedRequest { collection: text(&o["collection"])?, request: text(&o["request"])?, shown: o["shown"] == true })
            })
            .collect()
    }

    pub fn set_opened(&mut self, opened: &[OpenedRequest]) {
        let opened: Vec<Value> = opened
            .iter()
            .map(|o| {
                let mut saved = json!({ "collection": o.collection, "request": o.request });
                if o.shown {
                    saved["shown"] = json!(true);
                }
                saved
            })
            .collect();
        self.source.insert("opened".into(), json!(opened));
    }

    /// Identifiant du sous-environnement actif d'une collection ; vide pour l'environnement de base.
    pub fn active_env(&self, collection: &str) -> &str {
        self.collection(collection)["environment"].as_str().unwrap_or_default()
    }

    pub fn set_active_env(&mut self, collection: &str, id: &str) {
        self.collection_mut(collection)["environment"] = json!(id);
    }

    /// La collection est repliée dans l'arbre.
    pub fn collapsed(&self, collection: &str) -> bool {
        self.collection(collection)["collapsed"] == true
    }

    pub fn set_collapsed(&mut self, collection: &str, collapsed: bool) {
        self.collection_mut(collection)["collapsed"] = json!(collapsed);
    }

    /// Oublie les réglages d'une collection supprimée.
    pub fn forget(&mut self, collection: &str) {
        if let Some(all) = self.source.get_mut("collections").and_then(Value::as_object_mut) {
            all.shift_remove(collection);
        }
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

pub fn default_path() -> Option<PathBuf> {
    Some(folder()?.join("preferences.json"))
}

/// Données de l'application : `%APPDATA%\sendwright` sous Windows, `~/.config/sendwright` ailleurs.
pub fn folder() -> Option<PathBuf> {
    let folder = |name| env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        folder("APPDATA")
    } else {
        folder("XDG_CONFIG_HOME").or_else(|| Some(folder("HOME")?.join(".config")))
    };
    Some(folder_in(&base?))
}

/// Le dossier de l'ancien nom reste utilisé s'il existe : les préférences et l'historique dépendent du chemin des collections.
pub fn folder_in(base: &Path) -> PathBuf {
    let (current, former) = (base.join("sendwright"), base.join("insomnia-lite"));
    if !current.exists() && former.is_dir() { former } else { current }
}
