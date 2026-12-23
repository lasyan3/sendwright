//! Variables visible from a request, for display: value and origin of each `{{ … }}`.
use crate::{
    http,
    model::{Collection, Kind, Request, Vars},
    pipeline,
    render::Renderer,
};
use std::ops::Range;

/// Beyond this, the displayed value is cut.
const MAX_VALUE: usize = 400;

pub struct Variable {
    /// Content of the tag, for example `_.host`.
    pub label: String,
    /// Rendered value, or why it failed.
    pub value: Result<String, String>,
    /// Environment or folder that defines the variable.
    pub origin: Option<String>,
}

pub struct Scope {
    renderer: Renderer,
    /// From lowest to highest priority, as when sending.
    layers: Vec<(String, Vars)>,
}

/// Positions of the `{{ … }}` and `{% … %}` tags in the text, in bytes.
pub fn tags(text: &str) -> Vec<Range<usize>> {
    let mut out = vec![];
    let mut at = 0;
    while let Some(start) = text[at..].find('{').map(|i| at + i) {
        let close = match text.as_bytes().get(start + 1) {
            Some(b'{') => "}}",
            Some(b'%') => "%}",
            _ => {
                at = start + 1;
                continue;
            }
        };
        // A tag fits on one line; otherwise `{{` is ordinary text.
        let line = text[start..].find('\n').map_or(text.len(), |i| start + i);
        match text[start + 2..line].find(close) {
            Some(i) => {
                at = start + 2 + i + 2;
                out.push(start..at);
            }
            None => at = start + 1,
        }
    }
    out
}

/// First name of the expression: `host` for `_.host.name`, `_['host']` or `host | upper`.
fn first_name(expression: &str) -> &str {
    let e = expression.strip_prefix('_').filter(|r| r.starts_with(['.', '['])).unwrap_or(expression);
    let e = e.trim_start_matches(['.', '[', '\'', '"']);
    let end = if expression.starts_with("_[") {
        e.find(['\'', '"', ']'])
    } else {
        e.find(|c: char| !c.is_alphanumeric() && c != '_')
    };
    &e[..end.unwrap_or(e.len())]
}

impl Scope {
    /// `live`: environment being edited and its content, if valid.
    pub fn new(collection: &Collection, node: Option<usize>, env: usize, live: Option<(usize, Vars)>) -> Self {
        let mut layers = vec![];
        for index in if env == 0 { vec![0] } else { vec![0, env] } {
            let Some(e) = collection.envs.get(index) else { continue };
            let name = if index == 0 { "base environment".into() } else { format!("environment “{}”", e.name) };
            let data = live.as_ref().filter(|(edited, _)| *edited == index).map_or(&e.data, |(_, vars)| vars);
            layers.push((name, data.clone()));
        }
        for i in node.map(|n| collection.ancestors(n)).unwrap_or_default() {
            let folder = &collection.nodes[i];
            if let Kind::Folder { vars } = &folder.kind {
                layers.push((format!("folder “{}”", folder.name), vars.clone()));
            }
        }
        Self { renderer: Renderer::new(layers.iter().map(|(_, vars)| vars)), layers }
    }

    /// URL that would be called, without scripts and authentication.
    pub fn url(&self, request: &Request) -> Result<String, String> {
        pipeline::url(request, &self.renderer).and_then(|url| http::complete_url(&url)).map_err(|e| format!("{e:#}"))
    }

    pub fn resolve(&self, tag: &str) -> Variable {
        let label = tag.get(2..tag.len().saturating_sub(2)).unwrap_or(tag).trim();
        let name = first_name(label);
        let origin = self.layers.iter().rev().find(|(_, vars)| vars.contains_key(name)).map(|(layer, _)| layer.clone());
        let value = self.renderer.text(tag).map_err(|e| format!("{e:#}")).map(|v| match v.char_indices().nth(MAX_VALUE) {
            Some((end, _)) => format!("{}…", &v[..end]),
            None => v,
        });
        Variable { label: label.into(), value, origin }
    }
}
