//! Variables visibles depuis une requête, pour l'affichage : valeur et provenance de chaque `{{ … }}`.
use crate::{
    http,
    model::{Collection, Kind, Request, Vars},
    pipeline,
    render::Renderer,
};
use std::ops::Range;

/// Au-delà, la valeur affichée est coupée.
const MAX_VALUE: usize = 400;

pub struct Variable {
    /// Contenu de la balise, par exemple `_.host`.
    pub label: String,
    /// Valeur rendue, ou raison de l'échec.
    pub value: Result<String, String>,
    /// Environnement ou dossier qui définit la variable.
    pub origin: Option<String>,
}

pub struct Scope {
    renderer: Renderer,
    /// De la priorité la plus faible à la plus forte, comme à l'envoi.
    layers: Vec<(String, Vars)>,
}

/// Positions des balises `{{ … }}` et `{% … %}` du texte, en octets.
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
        // Une balise tient sur une ligne ; sinon `{{` est du texte ordinaire.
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

/// Premier nom de l'expression : `host` pour `_.host.name`, `_['host']` ou `host | upper`.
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
    /// `live` : environnement en cours de modification et son contenu, s'il est valide.
    pub fn new(collection: &Collection, node: Option<usize>, env: usize, live: Option<(usize, Vars)>) -> Self {
        let mut layers = vec![];
        for index in if env == 0 { vec![0] } else { vec![0, env] } {
            let Some(e) = collection.envs.get(index) else { continue };
            let name = if index == 0 { "environnement de base".into() } else { format!("environnement « {} »", e.name) };
            let data = live.as_ref().filter(|(edited, _)| *edited == index).map_or(&e.data, |(_, vars)| vars);
            layers.push((name, data.clone()));
        }
        for i in node.map(|n| collection.ancestors(n)).unwrap_or_default() {
            let folder = &collection.nodes[i];
            if let Kind::Folder { vars } = &folder.kind {
                layers.push((format!("dossier « {} »", folder.name), vars.clone()));
            }
        }
        Self { renderer: Renderer::new(layers.iter().map(|(_, vars)| vars)), layers }
    }

    /// URL qui serait appelée, hors scripts et authentification.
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
