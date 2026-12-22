//! Enregistrement dans l'export d'origine : seules les valeurs modifiées changent,
//! les champs inconnus du prototype sont conservés.
use crate::model::{Body, Collection, FormPart, Kind, Pair, Request, Vars};
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use std::{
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

    /// Vrai si le fichier a été modifié ou supprimé par un autre programme.
    pub fn changed_on_disk(&self) -> bool {
        std::fs::read(&self.path).map_or(true, |bytes| bytes != self.source.as_bytes())
    }

    pub fn save(&mut self, collection: &Collection) -> Result<()> {
        let text = updated(&self.source, collection)?;
        replace_file(&self.path, &text)?;
        self.source = text.into();
        Ok(())
    }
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
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;

    for (i, (old, new)) in original.envs.iter().zip(&collection.envs).enumerate() {
        if old.data != new.data {
            if !doc["environments"].is_object() {
                doc["environments"] = json!({ "name": "Base Environment" });
            }
            let env = match i {
                0 => &mut doc["environments"],
                _ => &mut doc["environments"]["subEnvironments"][i - 1],
            };
            set_vars(env, "data", &new.data)?;
            touch(env, now);
        }
    }

    for (index, (old, new)) in original.nodes.iter().zip(&collection.nodes).enumerate() {
        if old == new {
            continue;
        }
        let item = locate(&mut doc, &original, index);
        if old.headers != new.headers {
            set_pairs(item, "headers", &new.headers);
        }
        if old.auth != new.auth {
            // Sans ce champ, la requête hérite de son parent.
            match &new.auth {
                Value::Null => remove(item, "authentication"),
                auth => item["authentication"] = auth.clone(),
            }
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
        touch(item, now);
    }

    Ok(if source.trim_start().starts_with('{') {
        serde_json::to_string_pretty(&doc)? + "\n"
    } else {
        serde_yaml_ng::to_string(&doc)?
    })
}

/// Élément du document correspondant à un nœud. Les nœuds sont triés, le document garde son ordre.
fn locate<'a>(doc: &'a mut Value, collection: &Collection, index: usize) -> &'a mut Value {
    let mut chain = collection.ancestors(index);
    chain.push(index);
    let mut item = doc;
    for (depth, node) in chain.into_iter().enumerate() {
        let list = if depth == 0 { "collection" } else { "children" };
        item = &mut item[list][collection.nodes[node].position];
    }
    item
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
