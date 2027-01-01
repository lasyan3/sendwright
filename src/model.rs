//! Reads Insomnia v5 exports (`collection.insomnia.rest/5.0`).
use anyhow::{Context, Result, bail};
use serde_json::{Map, Value};

pub type Vars = Map<String, Value>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pair {
    pub name: String,
    pub value: String,
    pub disabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scripts {
    pub pre: String,
    pub after: String,
}

/// A script of a collection, with the level it belongs to.
#[derive(Debug, PartialEq)]
pub struct Script<'a> {
    /// “Collection”, “Folder A / B” or “Request A / name”.
    pub place: String,
    pub after: bool,
    pub source: &'a str,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FormPart {
    pub name: String,
    pub value: String,
    pub file: Option<String>,
    pub disabled: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Body {
    #[default]
    None,
    Text(String),
    Form(Vec<Pair>),
    Multipart(Vec<FormPart>),
    File(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub params: Vec<Pair>,
    pub path_params: Vec<Pair>,
    pub body_mime: Option<String>,
    pub body: Body,
    pub render_body: bool,
    pub encode_url: bool,
    /// `None`: follows the global setting (redirects followed).
    pub follow_redirects: Option<bool>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Folder { vars: Vars },
    Request(Box<Request>),
    /// gRPC, WebSocket, Socket.IO, MCP: shown but cannot be sent.
    Unsupported,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: String,
    pub name: String,
    pub parent: Option<usize>,
    /// Rank in the file's list, before display sorting.
    pub position: usize,
    pub sort_key: f64,
    /// Index of the node in the file at the last load or save; `None` if it is not there yet.
    pub source: Option<usize>,
    /// For a copy not saved yet: `source` of the original.
    pub template: Option<usize>,
    /// For a request coming from another collection and not saved yet: its item in that file.
    pub imported: Option<Value>,
    /// Has moved in the tree since the last save.
    pub moved: bool,
    pub children: Vec<usize>,
    pub headers: Vec<Pair>,
    pub auth: Value,
    pub scripts: Scripts,
    pub kind: Kind,
}

#[derive(Clone, Debug, Default)]
pub struct Env {
    /// Empty if the file gives none.
    pub id: String,
    /// Index in the file at the last load or save; `None` if it is not there yet.
    pub source: Option<usize>,
    /// For a copy not saved yet: `source` of the original.
    pub template: Option<usize>,
    pub name: String,
    pub data: Vars,
}

#[derive(Clone, Debug, Default)]
pub struct Collection {
    pub name: String,
    pub headers: Vec<Pair>,
    pub auth: Value,
    pub scripts: Scripts,
    pub nodes: Vec<Node>,
    pub roots: Vec<usize>,
    /// Index 0: base environment. The following ones: sub-environments.
    pub envs: Vec<Env>,
}

/// Random identifier, in the form used by Insomnia.
pub(crate) fn new_id(prefix: &str) -> String {
    let mut seed = [0u8; 16];
    getrandom::fill(&mut seed).expect("system random generator");
    format!("{prefix}_{:032x}", u128::from_ne_bytes(seed))
}

fn text(v: &Value, key: &str) -> String {
    match &v[key] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn flag(v: &Value, key: &str, default: bool) -> bool {
    v[key].as_bool().unwrap_or(default)
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map(Vec::as_slice).unwrap_or(&[])
}

fn pairs(v: &Value, key: &str) -> Vec<Pair> {
    list(v, key)
        .iter()
        .map(|p| Pair { name: text(p, "name"), value: text(p, "value"), disabled: flag(p, "disabled", false) })
        .collect()
}

fn sort_key(v: &Value) -> f64 {
    v["meta"]["sortKey"].as_f64().unwrap_or(0.0)
}

fn scripts(v: &Value) -> Scripts {
    Scripts { pre: text(&v["scripts"], "preRequest"), after: text(&v["scripts"], "afterResponse") }
}

fn env(v: &Value) -> Env {
    Env {
        id: text(&v["meta"], "id"),
        name: text(v, "name"),
        data: v["data"].as_object().cloned().unwrap_or_default(),
        ..Default::default()
    }
}

fn body(v: &Value) -> (Option<String>, Body) {
    let b = &v["body"];
    let mime = b["mimeType"].as_str().filter(|m| !m.is_empty()).map(str::to_owned);
    let body = match mime.as_deref() {
        Some("application/x-www-form-urlencoded") if b["params"].is_array() => Body::Form(pairs(b, "params")),
        Some("multipart/form-data") => Body::Multipart(
            list(b, "params")
                .iter()
                .map(|p| FormPart {
                    name: text(p, "name"),
                    value: text(p, "value"),
                    file: (p["type"] == "file").then(|| text(p, "fileName")),
                    disabled: flag(p, "disabled", false),
                })
                .collect(),
        ),
        // File not chosen yet.
        Some("application/octet-stream") if b["fileName"].is_string() => Body::File(text(b, "fileName")),
        _ if b["fileName"].as_str().is_some_and(|f| !f.is_empty()) => Body::File(text(b, "fileName")),
        _ => match b["text"].as_str() {
            Some(t) => Body::Text(t.to_owned()),
            None => Body::None,
        },
    };
    (mime, body)
}

impl Collection {
    pub fn parse(source: &str) -> Result<Self> {
        let doc: Value = serde_yaml_ng::from_str(source).context("invalid YAML/JSON file")?;
        match doc["type"].as_str() {
            Some(t) if t.starts_with("collection.insomnia.rest/5") => {}
            Some(t) => bail!("type “{t}” is not supported: export a collection in the Insomnia v5 format"),
            None => bail!("this file is not an Insomnia v5 export"),
        }
        let base = &doc["environments"];
        let mut envs = vec![env(base)];
        envs.extend(list(base, "subEnvironments").iter().map(env));
        for (i, env) in envs.iter_mut().enumerate() {
            env.source = Some(i);
        }
        let mut c = Collection {
            name: text(&doc, "name"),
            headers: pairs(&doc, "headers"),
            auth: doc["authentication"].clone(),
            scripts: scripts(&doc),
            envs,
            ..Default::default()
        };
        c.roots = c.add_children(list(&doc, "collection"), None);
        Ok(c)
    }

    fn add_children(&mut self, items: &[Value], parent: Option<usize>) -> Vec<usize> {
        let mut items: Vec<(usize, &Value)> = items.iter().enumerate().collect();
        items.sort_by(|(_, a), (_, b)| sort_key(a).total_cmp(&sort_key(b)));
        items.into_iter().map(|(position, item)| self.add(item, position, parent)).collect()
    }

    fn add(&mut self, v: &Value, position: usize, parent: Option<usize>) -> usize {
        let index = self.nodes.len();
        let id = v["meta"]["id"].as_str().map(str::to_owned).unwrap_or_else(|| format!("node_{index}"));
        let kind = if v["children"].is_array() || id.starts_with("fld_") {
            Kind::Folder { vars: v["environment"].as_object().cloned().unwrap_or_default() }
        } else if let Some(method) = v["method"].as_str() {
            let (body_mime, body) = body(v);
            let s = &v["settings"];
            Kind::Request(Box::new(Request {
                method: method.to_owned(),
                url: text(v, "url"),
                params: pairs(v, "parameters"),
                path_params: pairs(v, "pathParameters"),
                body_mime,
                body,
                render_body: flag(s, "renderRequestBody", true),
                encode_url: flag(s, "encodeUrl", true),
                follow_redirects: match s["followRedirects"].as_str() {
                    Some("on") => Some(true),
                    Some("off") => Some(false),
                    _ => None,
                },
            }))
        } else {
            Kind::Unsupported
        };
        self.nodes.push(Node {
            id,
            name: text(v, "name"),
            parent,
            position,
            sort_key: sort_key(v),
            source: Some(index),
            template: None,
            imported: None,
            moved: false,
            children: vec![],
            headers: pairs(v, "headers"),
            auth: v["authentication"].clone(),
            scripts: scripts(v),
            kind,
        });
        let children = self.add_children(list(v, "children"), Some(index));
        self.nodes[index].children = children;
        index
    }

    /// Reads a single item of a file.
    pub(crate) fn node_of(item: &Value) -> Node {
        let mut c = Collection::default();
        c.add(item, 0, None);
        c.nodes.swap_remove(0)
    }

    /// Displayed name of an environment.
    pub fn env_label(&self, index: usize) -> String {
        match self.envs.get(index).map_or("", |e| e.name.trim()) {
            _ if index == 0 => "Base environment".into(),
            "" => format!("Environment {index}"),
            name => name.into(),
        }
    }

    /// Adds an empty sub-environment at the end of the list.
    pub fn add_env(&mut self, name: &str) -> usize {
        self.envs.push(Env { id: new_id("env"), name: name.into(), ..Default::default() });
        self.envs.len() - 1
    }

    /// Copies an environment right after the original. A copy of the base environment becomes a sub-environment.
    pub fn duplicate_env(&mut self, index: usize) -> usize {
        let original = &self.envs[index];
        let name = if index == 0 { "Base (copy)".into() } else { format!("{} (copy)", original.name) };
        let template = if index == 0 { None } else { original.source.or(original.template) };
        let copy = Env { id: new_id("env"), name, source: None, template, data: original.data.clone() };
        self.envs.insert(index + 1, copy);
        index + 1
    }

    /// Every script that sending a request of this collection can run: its own, then the tree in file order.
    pub fn all_scripts(&self) -> Vec<Script<'_>> {
        fn add<'a>(out: &mut Vec<Script<'a>>, place: &str, scripts: &'a Scripts) {
            for (after, source) in [(false, &scripts.pre), (true, &scripts.after)] {
                if !source.trim().is_empty() {
                    out.push(Script { place: place.to_owned(), after, source });
                }
            }
        }
        let mut out = vec![];
        add(&mut out, "Collection", &self.scripts);
        let mut stack: Vec<usize> = self.roots.iter().rev().copied().collect();
        while let Some(i) = stack.pop() {
            let node = &self.nodes[i];
            let level = match node.kind {
                Kind::Folder { .. } => "Folder",
                Kind::Request(_) => "Request",
                // Cannot be sent: its scripts never run.
                Kind::Unsupported => continue,
            };
            let path: Vec<&str> =
                self.ancestors(i).into_iter().chain([i]).map(|n| self.nodes[n].name.as_str()).collect();
            add(&mut out, &format!("{level} {}", path.join(" / ")), &node.scripts);
            stack.extend(node.children.iter().rev().copied());
        }
        out
    }

    /// Parent folders, from the root to the request.
    pub fn ancestors(&self, node: usize) -> Vec<usize> {
        let mut out = vec![];
        let mut current = self.nodes[node].parent;
        while let Some(i) = current {
            out.push(i);
            current = self.nodes[i].parent;
        }
        out.reverse();
        out
    }
}
