//! Préférences de l'application, dans un fichier JSON propre à l'utilisateur.
use crate::save::replace_file;
use anyhow::{Context, Result};
use serde_json::{Map, Value, json};
use std::{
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

#[derive(Default)]
pub struct Preferences {
    pub tabs: TabLayout,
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
        Ok(Self { tabs, source })
    }

    pub fn save(&mut self, path: &Path) -> Result<()> {
        let tabs = match self.tabs {
            TabLayout::Vertical => "vertical",
            TabLayout::Horizontal => "horizontal",
        };
        self.source.insert("tabs".into(), json!(tabs));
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
