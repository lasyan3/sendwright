//! Enregistrement dans l'export d'origine : seules les valeurs modifiées changent,
//! les champs inconnus du prototype sont conservés.
use crate::model::{Body, Collection, Env, FormPart, Kind, Node, Pair, Request, Vars, new_id};
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

/// Fichier ouvert et son contenu au dernier chargement ou enregistrement.
#[derive(Clone)]
pub struct Document {
    pub path: PathBuf,
    source: Arc<str>,
}

impl Document {
    pub fn open(path: &Path) -> Result<(Self, Collection)> {
        let source = std::fs::read_to_string(path).with_context(|| format!("lecture de {}", path.display()))?;
        let collection = Collection::parse(&source)?;
        // Un lien symbolique est suivi, pour ne pas le remplacer par un fichier à l'enregistrement.
        let path = std::fs::canonicalize(path)?;
        Ok((Self { path, source: source.into() }, collection))
    }

    /// Crée une collection vide dans un nouveau fichier du dossier `folder`.
    pub fn create(folder: &Path, name: &str) -> Result<(Self, Collection)> {
        std::fs::create_dir_all(folder).with_context(|| format!("création de {}", folder.display()))?;
        let path = folder.join(format!("{}.yaml", new_id("collection")));
        replace_file(&path, &blank(name)?)?;
        Self::open(&path)
    }

    /// Vrai si le fichier a été modifié ou supprimé par un autre programme.
    pub fn changed_on_disk(&self) -> bool {
        std::fs::read(&self.path).map_or(true, |bytes| bytes != self.source.as_bytes())
    }

    pub fn save(&mut self, collection: &mut Collection) -> Result<()> {
        let text = updated(&self.source, collection)?;
        let saved = Collection::parse(&text)?;
        replace_file(&self.path, &text)?;
        self.source = text.into();
        collection.saved_as(&saved);
        Ok(())
    }
}

/// Texte d'une nouvelle collection vide.
fn blank(name: &str) -> Result<String> {
    let now = now()?;
    let meta = |prefix| json!({ "id": new_id(prefix), "created": now, "modified": now });
    Ok(serde_yaml_ng::to_string(&json!({
        "type": "collection.insomnia.rest/5.0",
        "schema_version": "5.1",
        "name": name,
        "meta": meta("wrk"),
        "collection": [],
        "environments": { "name": "Base Environment", "meta": meta("env"), "data": {} },
    }))?)
}

fn now() -> Result<u64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64)
}

/// Écriture à côté puis remplacement : une coupure ne laisse jamais un fichier tronqué.
pub(crate) fn replace_file(path: &Path, text: &str) -> Result<()> {
    let mut temporary = path.to_path_buf().into_os_string();
    temporary.push(format!(".{}.tmp", std::process::id()));
    let written = std::fs::File::create(&temporary)
        .and_then(|mut file| file.write_all(text.as_bytes()).and_then(|_| file.sync_all()))
        .and_then(|_| std::fs::rename(&temporary, path));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(e).with_context(|| format!("écriture de {}", path.display()));
    }
    Ok(())
}

/// Texte de l'export `source`, avec les modifications de `collection`.
pub fn updated(source: &str, collection: &Collection) -> Result<String> {
    let original = Collection::parse(source)?;
    let mut doc: Value = serde_yaml_ng::from_str(source)?;
    let now = now()?;

    if original.name != collection.name {
        doc["name"] = json!(collection.name);
    }
    set_envs(&mut doc, &original, collection, now)?;
    if original.auth != collection.auth {
        set_auth(&mut doc, &collection.auth);
    }
    let mut writer = Writer { original: &original, collection, templates: HashMap::new(), moved: HashMap::new(), now };
    for node in collection.roots.iter().flat_map(|root| collection.subtree(*root)) {
        if let Some(template) = collection.nodes[node].template {
            let mut item = locate(&doc, &original, template).clone();
            remove(&mut item, "children");
            writer.templates.insert(template, item);
        }
        if let (Some(source), true) = (collection.nodes[node].source, collection.nodes[node].moved) {
            writer.moved.insert(source, locate(&doc, &original, source).clone());
        }
    }
    writer.children(&mut doc, "collection", None)?;

    Ok(if source.trim_start().starts_with('{') {
        serde_json::to_string_pretty(&doc)? + "\n"
    } else {
        serde_yaml_ng::to_string(&doc)?
    })
}

fn set_envs(doc: &mut Value, original: &Collection, collection: &Collection, now: u64) -> Result<()> {
    let same = |(i, new): (usize, &Env)| {
        let old = original.envs.get(i);
        new.source == Some(i) && old.is_some_and(|old| old.name == new.name && old.data == new.data)
    };
    if original.envs.len() == collection.envs.len() && collection.envs.iter().enumerate().all(same) {
        return Ok(());
    }
    if !doc["environments"].is_object() {
        doc["environments"] = json!({ "name": "Base Environment" });
    }
    let base = &mut doc["environments"];
    if original.envs[0].data != collection.envs[0].data {
        set_vars(base, "data", &collection.envs[0].data)?;
        touch(base, now);
    }
    let old = base["subEnvironments"].as_array().cloned().unwrap_or_default();
    let mut list = vec![];
    for env in &collection.envs[1..] {
        let (mut item, before) = match env.source.or(env.template) {
            Some(i) => (old[i - 1].clone(), original.envs[i].clone()),
            None => (json!({ "name": "", "meta": { "isPrivate": false }, "data": {} }), Env::default()),
        };
        if env.source.is_none() {
            set_sort_key(&mut item, now as f64);
            item["meta"]["id"] = json!(env.id);
            item["meta"]["created"] = json!(now);
        }
        if before.name != env.name {
            item["name"] = json!(env.name);
        }
        if before.data != env.data {
            set_vars(&mut item, "data", &env.data)?;
        }
        if env.source.is_none() || before.name != env.name || before.data != env.data {
            touch(&mut item, now);
        }
        list.push(item);
    }
    if !(old.is_empty() && list.is_empty()) {
        base["subEnvironments"] = Value::Array(list);
    }
    Ok(())
}

/// Écrit l'arborescence en reprenant les éléments du fichier d'origine.
struct Writer<'a> {
    original: &'a Collection,
    collection: &'a Collection,
    /// Éléments d'origine des requêtes copiées.
    templates: HashMap<usize, Value>,
    /// Éléments d'origine, contenu compris, des nœuds qui ont changé de dossier.
    moved: HashMap<usize, Value>,
    now: u64,
}

impl Writer<'_> {
    fn children(&self, item: &mut Value, key: &str, parent: Option<usize>) -> Result<()> {
        let mut old = match item.get_mut(key).map(Value::take) {
            Some(Value::Array(items)) => items,
            _ if self.collection.children(parent).is_empty() => return Ok(()),
            _ => vec![],
        };
        let mut list = vec![];
        for index in self.collection.file_order(parent) {
            let node = &self.collection.nodes[index];
            let mut child = match node.source {
                Some(source) => {
                    let before = &self.original.nodes[source];
                    let mut child = match self.moved.get(&source) {
                        Some(item) => {
                            let mut item = item.clone();
                            set_sort_key(&mut item, node.sort_key);
                            item
                        }
                        None => old[before.position].take(),
                    };
                    self.update(&mut child, before, node)?;
                    child
                }
                None => self.create(node)?,
            };
            self.children(&mut child, "children", Some(index))?;
            list.push(child);
        }
        item[key] = Value::Array(list);
        Ok(())
    }

    fn create(&self, node: &Node) -> Result<Value> {
        let (mut item, before) = match node.template {
            Some(template) => (self.templates[&template].clone(), self.original.nodes[template].clone()),
            None => {
                let (item, kind) = match &node.kind {
                    Kind::Folder { .. } => (json!({ "name": "", "children": [] }), Kind::Folder { vars: Vars::new() }),
                    _ => (json!({ "url": "", "name": "", "method": "" }), Kind::Request(Default::default())),
                };
                let blank = Node { name: String::new(), headers: vec![], auth: Value::Null, scripts: Default::default(), kind, ..node.clone() };
                (item, blank)
            }
        };
        set_sort_key(&mut item, node.sort_key);
        item["meta"]["id"] = json!(node.id);
        item["meta"]["created"] = json!(self.now);
        self.update(&mut item, &before, node)?;
        touch(&mut item, self.now);
        Ok(item)
    }

    /// Reporte dans `item` les différences entre `old`, son contenu, et `new`.
    fn update(&self, item: &mut Value, old: &Node, new: &Node) -> Result<()> {
        let content = |n: &Node| (n.name.clone(), n.headers.clone(), n.auth.clone(), n.scripts.clone(), n.kind.clone());
        if content(old) == content(new) {
            return Ok(());
        }
        if old.name != new.name {
            item["name"] = json!(new.name);
        }
        if old.headers != new.headers {
            set_pairs(item, "headers", &new.headers);
        }
        if old.auth != new.auth {
            set_auth(item, &new.auth);
        }
        set_script(item, "preRequest", &old.scripts.pre, &new.scripts.pre);
        set_script(item, "afterResponse", &old.scripts.after, &new.scripts.after);
        match (&old.kind, &new.kind) {
            (Kind::Folder { vars: a }, Kind::Folder { vars: b }) if a != b => set_vars(item, "environment", b)?,
            (Kind::Request(a), Kind::Request(b)) => {
                if a.method != b.method {
                    item["method"] = json!(b.method);
                }
                if a.url != b.url {
                    item["url"] = json!(b.url);
                }
                if a.params != b.params {
                    set_pairs(item, "parameters", &b.params);
                }
                if a.body != b.body || a.body_mime != b.body_mime {
                    set_body(item, a, b);
                }
            }
            _ => {}
        }
        touch(item, self.now);
        Ok(())
    }
}

/// Élément du document correspondant à un nœud. Les nœuds sont triés, le document garde son ordre.
fn locate<'a>(doc: &'a Value, collection: &Collection, index: usize) -> &'a Value {
    let mut chain = collection.ancestors(index);
    chain.push(index);
    let mut item = doc;
    for (depth, node) in chain.into_iter().enumerate() {
        let list = if depth == 0 { "collection" } else { "children" };
        item = &item[list][collection.nodes[node].position];
    }
    item
}

fn set_sort_key(item: &mut Value, key: f64) {
    if !item["meta"].is_object() {
        item["meta"] = json!({});
    }
    item["meta"]["sortKey"] = if key.fract() == 0.0 { json!(key as i64) } else { json!(key) };
}

/// Sans ce champ, l'authentification est héritée du parent.
fn set_auth(item: &mut Value, auth: &Value) {
    match auth {
        Value::Null => remove(item, "authentication"),
        auth => item["authentication"] = auth.clone(),
    }
}

fn remove(item: &mut Value, key: &str) {
    if let Some(fields) = item.as_object_mut() {
        fields.shift_remove(key);
    }
}

fn set_body(item: &mut Value, old: &Request, new: &Request) {
    if new.body == Body::None && new.body_mime.is_none() {
        return remove(item, "body");
    }
    if !item["body"].is_object() {
        item["body"] = json!({});
    }
    let body = &mut item["body"];
    if old.body_mime != new.body_mime {
        match &new.body_mime {
            Some(mime) => body["mimeType"] = json!(mime),
            None => remove(body, "mimeType"),
        }
    }
    // Un formulaire garde ses champs annexes en passant d'un type à l'autre.
    let used = match &new.body {
        Body::Text(_) => "text",
        Body::Form(_) | Body::Multipart(_) => "params",
        Body::File(_) => "fileName",
        Body::None => "",
    };
    if std::mem::discriminant(&old.body) != std::mem::discriminant(&new.body) {
        for key in ["text", "params", "fileName"].into_iter().filter(|k| *k != used) {
            remove(body, key);
        }
    }
    match &new.body {
        Body::Text(text) => body["text"] = json!(text),
        Body::Form(pairs) => set_pairs(body, "params", pairs),
        Body::Multipart(parts) => set_parts(body, parts),
        Body::File(path) => body["fileName"] = json!(path),
        Body::None => {}
    }
}

fn touch(item: &mut Value, now: u64) {
    if item["meta"].is_object() {
        item["meta"]["modified"] = json!(now);
    }
}

fn set_vars(item: &mut Value, key: &str, vars: &Vars) -> Result<()> {
    if item["kvPairData"].as_array().is_some_and(|pairs| !pairs.is_empty()) {
        bail!("« {} » utilise un format de variables que ce prototype ne sait pas enregistrer", item["name"].as_str().unwrap_or(key));
    }
    item[key] = Value::Object(vars.clone());
    Ok(())
}

fn set_script(item: &mut Value, key: &str, old: &str, new: &str) {
    if old != new {
        if !item["scripts"].is_object() {
            item["scripts"] = json!({});
        }
        item["scripts"][key] = json!(new);
    }
}

/// Réécrit une liste en gardant les champs annexes (description, identifiant) des entrées de même nom.
fn set_pairs(item: &mut Value, key: &str, pairs: &[Pair]) {
    let mut old: Vec<Value> = item[key].as_array().cloned().unwrap_or_default();
    item[key] = pairs.iter().map(|p| entry(&mut old, &p.name, &p.value, p.disabled)).collect();
}

fn set_parts(item: &mut Value, parts: &[FormPart]) {
    let mut old: Vec<Value> = item["params"].as_array().cloned().unwrap_or_default();
    let list = parts.iter().map(|p| {
        let mut entry = entry(&mut old, &p.name, &p.value, p.disabled);
        match &p.file {
            Some(path) => {
                entry["type"] = json!("file");
                entry["fileName"] = json!(path);
            }
            None if entry["type"] == "file" => entry["type"] = json!("text"),
            None => {}
        }
        entry
    });
    item["params"] = list.collect();
}

/// Entrée d'une liste, reprise de l'ancienne entrée de même nom s'il y en a une.
fn entry(old: &mut Vec<Value>, name: &str, value: &str, disabled: bool) -> Value {
    let found = old.iter().position(|o| o["name"] == json!(name));
    let mut entry = found.map_or_else(|| Value::Object(Map::new()), |i| old.remove(i));
    entry["name"] = json!(name);
    entry["value"] = json!(value);
    if disabled || !entry["disabled"].is_null() {
        entry["disabled"] = json!(disabled);
    }
    entry
}
