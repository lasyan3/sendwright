//! Application preferences, in a per-user JSON file.
use crate::{history::Retention, save::replace_file, tree::Sort};
use anyhow::{Context, Result};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    env, fs,
    io::ErrorKind,
    path::{Path, PathBuf},
    time::Duration,
};

/// Where open requests are shown.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum TabLayout {
    /// On the right of the window.
    #[default]
    Vertical,
    /// Above the request.
    Horizontal,
}

/// Where the response is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum ResponseLayout {
    /// Below the request: more width for long lines.
    #[default]
    Below,
    /// To the right of the request.
    Beside,
}

/// Open request, restored at the next start.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenedRequest {
    /// Path of its collection's file.
    pub collection: String,
    pub request: String,
    /// This is the shown one.
    pub shown: bool,
}

pub struct Preferences {
    pub tabs: TabLayout,
    pub response: ResponseLayout,
    /// Environment shown as a table rather than as JSON.
    pub env_table: bool,
    /// Runs are written to the history.
    pub history: bool,
    /// Runs kept for each request.
    pub history_runs: usize,
    /// Runs older than this many days are deleted; 0: no limit.
    pub history_days: u64,
    /// Headers, parameters and fields hidden from the history besides the usual ones.
    pub masked: Vec<String>,
    /// Scripts of the collections are run.
    pub scripts: bool,
    /// Content read, to keep the fields unknown to this version.
    source: Map<String, Value>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            tabs: TabLayout::default(),
            response: ResponseLayout::default(),
            env_table: false,
            history: true,
            history_runs: Retention::default().runs,
            history_days: 0,
            masked: vec![],
            scripts: true,
            source: Map::new(),
        }
    }
}

impl Preferences {
    /// What to use when the file is unreadable: nothing the user may have turned off.
    pub fn unreadable() -> Self {
        Self { history: false, scripts: false, ..Self::default() }
    }

    pub fn retention(&self) -> Retention {
        let max_age = (self.history_days > 0).then(|| Duration::from_secs(self.history_days.saturating_mul(86_400)));
        Retention { runs: self.history_runs, max_age }
    }

    /// A missing file gives the default values.
    pub fn load(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            text => text.with_context(|| format!("reading {}", path.display()))?,
        };
        let source: Map<String, Value> =
            serde_json::from_str(&text).with_context(|| format!("content of {}", path.display()))?;
        let tabs = match source.get("tabs").and_then(Value::as_str) {
            Some("horizontal") => TabLayout::Horizontal,
            _ => TabLayout::Vertical,
        };
        let response = match source.get("response").and_then(Value::as_str) {
            Some("beside") => ResponseLayout::Beside,
            _ => ResponseLayout::Below,
        };
        let env_table = source.get("environment").and_then(Value::as_str) == Some("table");
        // Anything but `true` turns it off: a mistake in the file must not store more than intended.
        let history = source.get("history").is_none_or(|v| v == true);
        let scripts = source.get("scripts").is_none_or(|v| v == true);
        let number = |key| source.get(key).and_then(Value::as_u64);
        let history_runs = number("historyRuns").map_or(Retention::default().runs, |n| n.max(1) as usize);
        let history_days = number("historyDays").unwrap_or(0);
        let masked = source.get("masked").and_then(Value::as_array).into_iter().flatten();
        let masked = masked.filter_map(|v| v.as_str().map(str::to_owned)).collect();
        Ok(Self { tabs, response, env_table, history, history_runs, history_days, masked, scripts, source })
    }

    /// Display order of the whole workspace.
    pub fn sort(&self) -> Sort {
        let find = |saved: &Value| Sort::ALL.iter().find(|(_, id, _)| saved == id).map(|(sort, ..)| *sort);
        match self.source.get("sort") {
            Some(saved) => find(saved),
            // File from a version where each collection had its own sort: uses the first one chosen.
            None => self.workspace().iter().find_map(|path| find(&self.collection(path)["sort"])),
        }
        .unwrap_or_default()
    }

    pub fn set_sort(&mut self, sort: Sort) {
        let id = Sort::ALL.iter().find(|(s, ..)| *s == sort).map(|(_, id, _)| *id);
        self.source.insert("sort".into(), json!(id));
    }

    /// Time each request of a collection was last sent.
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

    /// Collection files of the workspace, in display order.
    pub fn workspace(&self) -> Vec<String> {
        match self.source.get("workspace").and_then(Value::as_array) {
            Some(paths) => paths.iter().filter_map(|p| p.as_str().map(str::to_owned)).collect(),
            // File from a single-collection version: uses the ones it was used with.
            None => {
                let known = self.source.get("collections").and_then(Value::as_object);
                known.into_iter().flatten().map(|(path, _)| path.clone()).filter(|p| Path::new(p).exists()).collect()
            }
        }
    }

    pub fn set_workspace(&mut self, paths: &[String]) {
        self.source.insert("workspace".into(), json!(paths));
    }

    /// Open requests, in tab order.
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

    /// Identifier of the active sub-environment of a collection; empty for the base environment.
    pub fn active_env(&self, collection: &str) -> &str {
        self.collection(collection)["environment"].as_str().unwrap_or_default()
    }

    pub fn set_active_env(&mut self, collection: &str, id: &str) {
        self.collection_mut(collection)["environment"] = json!(id);
    }

    /// The collection is collapsed in the tree.
    pub fn collapsed(&self, collection: &str) -> bool {
        self.collection(collection)["collapsed"] == true
    }

    pub fn set_collapsed(&mut self, collection: &str, collapsed: bool) {
        self.collection_mut(collection)["collapsed"] = json!(collapsed);
    }

    /// The user accepted that requests of this collection send this file to this origin.
    pub fn file_allowed(&self, collection: &str, file: &str, origin: &str) -> bool {
        let files = self.collection(collection)["files"].as_array();
        files.is_some_and(|files| files.contains(&json!({ "file": file, "to": origin })))
    }

    pub fn allow_file(&mut self, collection: &str, file: &str, origin: &str) {
        if self.file_allowed(collection, file, origin) {
            return;
        }
        let files = &mut self.collection_mut(collection)["files"];
        if !files.is_array() {
            *files = json!([]);
        }
        if let Some(files) = files.as_array_mut() {
            files.push(json!({ "file": file, "to": origin }));
        }
    }

    /// Forgets the settings of a deleted collection.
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
        self.source.insert("history".into(), json!(self.history));
        self.source.insert("historyRuns".into(), json!(self.history_runs));
        self.source.insert("historyDays".into(), json!(self.history_days));
        self.source.insert("masked".into(), json!(self.masked));
        self.source.insert("scripts".into(), json!(self.scripts));
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
        }
        replace_file(path, &(serde_json::to_string_pretty(&self.source)? + "\n"))
    }
}

pub fn default_path() -> Option<PathBuf> {
    Some(folder()?.join("preferences.json"))
}

/// Application data: `%APPDATA%\sendwright` on Windows, `~/.config/sendwright` elsewhere.
pub fn folder() -> Option<PathBuf> {
    let folder = |name| env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let base = if cfg!(windows) {
        folder("APPDATA")
    } else {
        folder("XDG_CONFIG_HOME").or_else(|| Some(folder("HOME")?.join(".config")))
    };
    Some(folder_in(&base?))
}

/// The folder of the former name stays in use if it exists: preferences and history depend on the collection paths.
pub fn folder_in(base: &Path) -> PathBuf {
    let (current, former) = (base.join("sendwright"), base.join("insomnia-lite"));
    if !current.exists() && former.is_dir() { former } else { current }
}
