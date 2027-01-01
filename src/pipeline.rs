//! Steps of a run: pre-request scripts, rendering, HTTP, after-response scripts.
use crate::{
    edit,
    http::{self, Client, Prepared, Response},
    model::{Body, Collection, Kind, Node, Pair, Request, Vars},
    render::Renderer,
    script::{self, Log},
};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

pub struct Test {
    pub name: String,
    pub status: String,
    pub error: Option<String>,
}

#[derive(Default)]
pub struct Outcome {
    pub url: String,
    pub response: Option<Response>,
    pub error: Option<String>,
    pub tests: Vec<Test>,
    pub logs: Vec<Log>,
    /// Variables changed by the scripts, to put back into the collection.
    pub envs: Vec<(usize, Vars)>,
    pub folders: Vec<(usize, Vars)>,
    /// What was sent, to hide its secrets from the history.
    pub sent: Vec<Prepared>,
    /// Names the request gives to its API key, as secret as the usual ones.
    pub key_names: Vec<String>,
}

impl Outcome {
    /// Keeps the variables written by the scripts for the next runs. True if one has changed.
    /// `before`: the collection when sending started. A variable changed since, by hand or by another run, is kept.
    pub fn apply(&mut self, collection: &mut Collection, before: &Collection) -> bool {
        let mut changed = false;
        for (i, vars) in self.envs.drain(..) {
            changed |= merge(&mut collection.envs[i].data, &before.envs[i].data, vars);
        }
        for (i, vars) in self.folders.drain(..) {
            if let (Kind::Folder { vars: current }, Kind::Folder { vars: before }) = (&mut collection.nodes[i].kind, &before.nodes[i].kind) {
                changed |= merge(current, before, vars);
            }
        }
        changed
    }
}

/// Applies to `current` what changed between `before` and `after`.
fn merge(current: &mut Vars, before: &Vars, after: Vars) -> bool {
    let mut changed = false;
    for (name, value) in before {
        if !after.contains_key(name) && current.get(name) == Some(value) {
            current.shift_remove(name);
            changed = true;
        }
    }
    for (name, value) in after {
        let old = before.get(&name);
        if old != Some(&value) && current.get(&name) == old {
            current.insert(name, value);
            changed = true;
        }
    }
    changed
}

struct Run<'a> {
    collection: &'a Collection,
    client: &'a Client,
    node: Node,
    request: Request,
    folders: Vec<(usize, Vars)>,
    base: Vars,
    sub: Option<Vars>,
    env: usize,
    locals: Vars,
    out: Outcome,
}

/// `env`: 0 for the base environment, otherwise the index of the sub-environment.
pub fn run(collection: &Collection, node: usize, env: usize, client: &Client) -> Outcome {
    let Kind::Request(request) = &collection.nodes[node].kind else {
        return Outcome { error: Some("request type not supported".into()), ..Default::default() };
    };
    let folder_vars = |i: usize| match &collection.nodes[i].kind {
        Kind::Folder { vars } => vars.clone(),
        _ => Vars::new(),
    };
    let mut run = Run {
        collection,
        client,
        node: collection.nodes[node].clone(),
        request: (**request).clone(),
        folders: collection.ancestors(node).into_iter().map(|i| (i, folder_vars(i))).collect(),
        base: collection.envs[0].data.clone(),
        sub: (env > 0).then(|| collection.envs[env].data.clone()),
        env,
        locals: Vars::new(),
        out: Outcome::default(),
    };
    if let Err(e) = run.execute() {
        run.out.error = Some(format!("{e:#}"));
    }
    run.out.envs = vec![(0, run.base)];
    run.out.envs.extend(run.sub.map(|vars| (env, vars)));
    run.out.folders = run.folders;
    run.out
}

impl Run<'_> {
    fn execute(&mut self) -> Result<()> {
        if self.script(false)? {
            bail!("request cancelled by the script (skipRequest)");
        }
        let prepared = self.prepare()?;
        self.out.url = prepared.url.clone();
        self.out.sent.push(prepared.remembered());
        self.out.response = Some(self.client.send(&prepared)?);
        // The response stays visible even if the after-response script fails.
        self.script(true)?;
        Ok(())
    }

    /// Runs the scripts of the collection, the folders, then the request. Returns `skipRequest`.
    fn script(&mut self, after: bool) -> Result<bool> {
        let nodes = self.folders.iter().map(|(i, _)| &self.collection.nodes[*i].scripts);
        let all = std::iter::once(&self.collection.scripts).chain(nodes).chain([&self.node.scripts]);
        let Some(source) = script::join(all.map(|s| if after { s.after.as_str() } else { s.pre.as_str() })) else {
            return Ok(false);
        };
        let state = self.state(after);
        let result = script::run(&source, &state, self.client);
        self.out.logs.extend(result.logs);
        if let Some(state) = &result.state {
            self.absorb(state, after);
        }
        let label = if after { "after-response script" } else { "pre-request script" };
        match (result.error, result.state) {
            (Some(e), _) => Err(anyhow!("{label}: {e}")),
            (None, state) => Ok(state.is_some_and(|s| s["skip"] == true)),
        }
    }

    fn state(&self, after: bool) -> Value {
        let r = &self.request;
        let list = |pairs: &[Pair]| -> Vec<Value> {
            pairs.iter().map(|p| json!({ "key": p.name, "value": p.value, "disabled": p.disabled })).collect()
        };
        let body = match &r.body {
            Body::Text(t) => json!({ "mode": "raw", "raw": t }),
            Body::Form(f) => json!({ "mode": "urlencoded", "urlencoded": list(f) }),
            Body::Multipart(_) => json!({ "mode": "formdata" }),
            Body::File(_) => json!({ "mode": "file" }),
            Body::None => json!({}),
        };
        let folders: Vec<_> = self
            .folders
            .iter()
            .map(|(i, vars)| {
                let node = &self.collection.nodes[*i];
                json!({ "id": node.id, "name": node.name, "environment": vars })
            })
            .collect();
        let mut location = vec![self.collection.name.as_str()];
        location.extend(self.folders.iter().map(|(i, _)| self.collection.nodes[*i].name.as_str()));
        location.push(&self.node.name);
        json!({
            "base": { "name": self.collection.envs[0].name, "data": self.base },
            "environment": self.sub.as_ref().map(|d| json!({ "name": self.collection.envs[self.env].name, "data": d })),
            "folders": folders, "locals": self.locals, "location": location,
            "request": {
                "id": self.node.id, "name": self.node.name, "method": r.method, "url": r.url,
                "params": list(&r.params), "headers": list(&self.node.headers), "auth": self.node.auth, "body": body,
            },
            "response": self.out.response.as_ref().filter(|_| after).map(Response::to_script),
        })
    }

    fn absorb(&mut self, s: &Value, after: bool) {
        let vars = |v: &Value| v.as_object().cloned().unwrap_or_default();
        self.base = vars(&s["base"]);
        if self.sub.is_some() {
            self.sub = Some(vars(&s["environment"]));
        }
        for ((_, old), new) in self.folders.iter_mut().zip(s["folders"].as_array().into_iter().flatten()) {
            *old = vars(new);
        }
        self.locals = vars(&s["locals"]);
        self.out.tests.extend(s["results"].as_array().into_iter().flatten().map(|t| Test {
            name: t["name"].as_str().unwrap_or_default().into(),
            status: t["status"].as_str().unwrap_or_default().into(),
            error: t["error"].as_str().map(str::to_owned),
        }));
        if after {
            return;
        }
        let r = &s["request"];
        let list = |v: &Value| -> Vec<Pair> {
            v.as_array()
                .into_iter()
                .flatten()
                .map(|i| Pair {
                    name: i["key"].as_str().unwrap_or_default().into(),
                    value: i["value"].as_str().unwrap_or_default().into(),
                    disabled: i["disabled"] == true,
                })
                .collect()
        };
        self.request.method = r["method"].as_str().unwrap_or("GET").into();
        self.request.url = r["url"].as_str().unwrap_or_default().into();
        self.request.params = list(&r["params"]);
        self.node.headers = list(&r["headers"]);
        self.node.auth = r["auth"].clone();
        match r["body"]["mode"].as_str() {
            Some("raw") => self.request.body = Body::Text(r["body"]["raw"].as_str().unwrap_or_default().into()),
            Some("urlencoded") => self.request.body = Body::Form(list(&r["body"]["urlencoded"])),
            _ => {}
        }
    }

    fn prepare(&mut self) -> Result<Prepared> {
        let layers = std::iter::once(&self.base)
            .chain(&self.sub)
            .chain(self.folders.iter().map(|(_, v)| v))
            .chain([&self.locals]);
        let vars = Renderer::new(layers);
        let r = &self.request;
        let pairs = |list: &[Pair]| rendered(list, &vars);
        let mut out = Prepared {
            method: r.method.clone(),
            url: url(r, &vars)?,
            no_redirect: r.follow_redirects == Some(false),
            ..Default::default()
        };

        // Headers: collection, folders, then request. The same key is replaced by the closest level.
        let inherited = self.folders.iter().map(|(i, _)| &self.collection.nodes[*i].headers);
        for level in std::iter::once(&self.collection.headers).chain(inherited).chain([&self.node.headers]) {
            let level = pairs(level).context("headers")?;
            out.headers.retain(|(k, _)| !level.iter().any(|(n, _)| n.eq_ignore_ascii_case(k)));
            out.headers.extend(level);
        }

        let body_vars = |s: &str| if r.render_body { vars.text(s) } else { Ok(s.to_owned()) };
        let mut mime = edit::content_type(r.body_mime.as_deref()).map(str::to_owned);
        out.body = match &r.body {
            Body::None => None,
            Body::Text(t) if t.is_empty() => None,
            Body::Text(t) => Some(body_vars(t).context("body")?.into_bytes()),
            Body::Form(f) => {
                let f = pairs(f).context("body")?;
                Some(http::form(f.iter().map(|(k, v)| (k.as_str(), v.as_str()))).into_bytes())
            }
            Body::File(path) if path.is_empty() => bail!("body: no file chosen"),
            Body::File(path) => {
                let path = vars.text(path)?;
                Some(std::fs::read(&path).with_context(|| format!("reading {path}"))?)
            }
            Body::Multipart(parts) => {
                let mut seed = [0u8; 16];
                getrandom::fill(&mut seed).map_err(|e| anyhow!("{e}"))?;
                let boundary = format!("sendwright-{:032x}", u128::from_ne_bytes(seed));
                let mut bytes = vec![];
                for part in parts.iter().filter(|p| !p.disabled) {
                    let name = vars.text(&part.name)?.replace('"', "%22");
                    let mut head = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"");
                    let content = match &part.file {
                        Some(path) => {
                            let path = vars.text(path)?;
                            let file = std::path::Path::new(&path).file_name().unwrap_or_default().to_string_lossy();
                            head += &format!("; filename=\"{file}\"\r\nContent-Type: application/octet-stream");
                            std::fs::read(&path).with_context(|| format!("reading {path}"))?
                        }
                        None => vars.text(&part.value)?.into_bytes(),
                    };
                    bytes.extend_from_slice(head.as_bytes());
                    bytes.extend_from_slice(b"\r\n\r\n");
                    bytes.extend(content);
                    bytes.extend_from_slice(b"\r\n");
                }
                bytes.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
                out.headers.retain(|(k, _)| !k.eq_ignore_ascii_case("content-type"));
                mime = Some(format!("multipart/form-data; boundary={boundary}"));
                Some(bytes)
            }
        };
        if let (Some(mime), Some(_)) = (mime, &out.body) {
            out.header("Content-Type", mime);
        }

        // Authentication: the request, else the closest folder, else the collection.
        let folders = self.folders.iter().rev().map(|(i, _)| &self.collection.nodes[*i].auth);
        let auth = std::iter::once(&self.node.auth)
            .chain(folders)
            .chain([&self.collection.auth])
            .find(|a| is_active(a));
        if let Some(auth) = auth {
            let auth = vars.value(auth).context("authentication")?;
            if auth["type"] == "apikey" {
                self.out.key_names.extend(auth["key"].as_str().map(str::to_owned));
            }
            out.authenticate(&auth)?;
        }
        Ok(out)
    }
}

/// True if the authentication applies; otherwise the parent's one is used.
pub fn is_active(auth: &Value) -> bool {
    auth["type"].as_str().is_some_and(|t| !t.is_empty()) && auth["disabled"] != true
}

/// Active, named entries with their variables replaced.
fn rendered(list: &[Pair], vars: &Renderer) -> Result<Vec<(String, String)>> {
    list.iter()
        .filter(|p| !p.disabled && !p.name.trim().is_empty())
        .map(|p| Ok((vars.text(&p.name)?, vars.text(&p.value)?)))
        .collect()
}

/// URL of the request with its parameters.
pub(crate) fn url(r: &Request, vars: &Renderer) -> Result<String> {
    let mut url = vars.text(&r.url).context("URL")?;
    for (name, value) in rendered(&r.path_params, vars).context("path parameters")? {
        url = replace_path_param(&url, &name, &http::encode(&value));
    }
    let params = rendered(&r.params, vars).context("parameters")?;
    let query = if r.encode_url {
        http::form(params.iter().map(|(k, v)| (k.as_str(), v.as_str())))
    } else {
        params.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&")
    };
    Ok(http::append_query(&url, &query))
}

/// Replaces the `:name` segment of the path.
fn replace_path_param(url: &str, name: &str, value: &str) -> String {
    let (path, rest) = url.find(['?', '#']).map_or((url, ""), |i| url.split_at(i));
    let marker = format!(":{name}");
    let path: Vec<&str> = path.split('/').map(|s| if s == marker { value } else { s }).collect();
    path.join("/") + rest
}
