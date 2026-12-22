//! Modifications d'une requête proposées par l'interface : import de l'URL, type de corps, authentification.
use crate::{
    model::{Body, Collection, FormPart, Kind, Node, Pair, Request},
    pipeline::is_active,
    vars::tags,
};
use anyhow::{Context, Result};
use serde_json::{Map, Value, json};

/// Sépare la partie `?a=1&b=2` de l'URL. Les `?`, `&`, `=` et `#` des balises `{{ … }}` sont ignorés.
/// `decode` : l'envoi encodera les paramètres, ils sont donc décodés ici.
pub fn split_query(url: &str, decode: bool) -> Option<(String, Vec<Pair>)> {
    let end = find(url, '#').unwrap_or(url.len());
    let start = find(&url[..end], '?')?;
    let mut query = &url[start + 1..end];
    let mut pairs = vec![];
    while !query.is_empty() {
        let (part, rest) = find(query, '&').map_or((query, ""), |i| (&query[..i], &query[i + 1..]));
        query = rest;
        if part.is_empty() {
            continue;
        }
        let (name, value) = find(part, '=').map_or((part, ""), |i| (&part[..i], &part[i + 1..]));
        let text = |s: &str| if decode { decoded(s) } else { s.to_owned() };
        pairs.push(Pair { name: text(name), value: text(value), disabled: false });
    }
    Some((format!("{}{}", &url[..start], &url[end..]), pairs))
}

/// Position d'un caractère situé hors des balises.
fn find(text: &str, wanted: char) -> Option<usize> {
    let tags = tags(text);
    text.char_indices().find(|(i, c)| *c == wanted && !tags.iter().any(|t| t.contains(i))).map(|(i, _)| i)
}

/// Décode `%XX` et `+` hors des balises ; un texte mal encodé est gardé tel quel.
fn decoded(text: &str) -> String {
    let plain = |s: &str| {
        let spaced = s.replace('+', " ");
        percent_encoding::percent_decode_str(&spaced).decode_utf8().map_or_else(|_| s.to_owned(), |d| d.into_owned())
    };
    let (mut out, mut at) = (String::new(), 0);
    for tag in tags(text) {
        out += &plain(&text[at..tag.start]);
        out += &text[tag.clone()];
        at = tag.end;
    }
    out + &plain(&text[at..])
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BodyType {
    Multipart,
    Form,
    GraphQl,
    Json,
    Xml,
    Yaml,
    Edn,
    Plain,
    OtherText,
    File,
    None,
}

/// Même classement qu'Insomnia.
pub const BODY_TYPES: [(&str, &[BodyType]); 3] = [
    ("Structuré", &[BodyType::Multipart, BodyType::Form, BodyType::GraphQl]),
    ("Texte", &[BodyType::Json, BodyType::Xml, BodyType::Yaml, BodyType::Edn, BodyType::Plain, BodyType::OtherText]),
    ("Autre", &[BodyType::File, BodyType::None]),
];

impl BodyType {
    pub fn label(self) -> &'static str {
        match self {
            Self::Multipart => "Formulaire multipart",
            Self::Form => "Formulaire URL encodé",
            Self::GraphQl => "GraphQL",
            Self::Json => "JSON",
            Self::Xml => "XML",
            Self::Yaml => "YAML",
            Self::Edn => "EDN",
            Self::Plain => "Texte brut",
            Self::OtherText => "Autre texte",
            Self::File => "Fichier",
            Self::None => "Aucun corps",
        }
    }

    fn mime(self) -> Option<&'static str> {
        Some(match self {
            Self::Multipart => "multipart/form-data",
            Self::Form => "application/x-www-form-urlencoded",
            Self::GraphQl => "application/graphql",
            Self::Json => "application/json",
            Self::Xml => "application/xml",
            Self::Yaml => "text/yaml",
            Self::Edn => "application/edn",
            Self::Plain => "text/plain",
            Self::File => "application/octet-stream",
            Self::OtherText | Self::None => return None,
        })
    }

    pub fn of(request: &Request) -> Self {
        match (&request.body, request.body_mime.as_deref()) {
            (Body::Form(_), _) => Self::Form,
            (Body::Multipart(_), _) => Self::Multipart,
            (Body::File(_), _) => Self::File,
            (Body::None, None) => Self::None,
            (_, mime) => [Self::GraphQl, Self::Json, Self::Xml, Self::Yaml, Self::Edn, Self::Plain]
                .into_iter()
                .find(|t| t.mime() == mime)
                .unwrap_or(Self::OtherText),
        }
    }
}

pub fn parts(pairs: &[Pair]) -> Vec<FormPart> {
    pairs.iter().map(|p| FormPart { name: p.name.clone(), value: p.value.clone(), file: None, disabled: p.disabled }).collect()
}

pub fn pairs(parts: &[FormPart]) -> Vec<Pair> {
    parts.iter().map(|p| Pair { name: p.name.clone(), value: p.value.clone(), disabled: p.disabled }).collect()
}

fn is_empty(body: &Body) -> bool {
    match body {
        Body::None => true,
        Body::Text(text) => text.trim().is_empty() || graphql_parts(text).is_some_and(|(q, v)| q.is_empty() && v.is_empty()),
        Body::Form(pairs) => pairs.is_empty(),
        Body::Multipart(parts) => parts.is_empty(),
        Body::File(path) => path.is_empty(),
    }
}

/// Corps converti, ou `None` si son contenu n'a pas d'équivalent dans le nouveau type.
fn converted(body: &Body, to: BodyType) -> Option<Body> {
    match (body, to) {
        (Body::Form(_), BodyType::Form) | (Body::Multipart(_), BodyType::Multipart) | (Body::File(_), BodyType::File) => Some(body.clone()),
        (Body::Form(f), BodyType::Multipart) => Some(Body::Multipart(parts(f))),
        (Body::Multipart(p), BodyType::Form) if p.iter().all(|p| p.file.is_none()) => Some(Body::Form(pairs(p))),
        (Body::Text(t), BodyType::GraphQl) if graphql_parts(t).is_some() => Some(body.clone()),
        (
            Body::Text(_),
            BodyType::Json | BodyType::Xml | BodyType::Yaml | BodyType::Edn | BodyType::Plain | BodyType::OtherText,
        ) if !is_empty(body) => Some(body.clone()),
        _ => is_empty(body).then(|| blank(to)),
    }
}

fn blank(kind: BodyType) -> Body {
    match kind {
        BodyType::Multipart => Body::Multipart(vec![]),
        BodyType::Form => Body::Form(vec![]),
        BodyType::File => Body::File(String::new()),
        BodyType::None => Body::None,
        BodyType::GraphQl => Body::Text(r#"{"query":""}"#.into()),
        _ => Body::Text(String::new()),
    }
}

/// Vrai si le changement de type effacerait le contenu du corps.
pub fn body_type_erases(request: &Request, to: BodyType) -> bool {
    converted(&request.body, to).is_none()
}

/// Change le type du corps et, comme Insomnia, l'en-tête `Content-Type` de la requête.
pub fn set_body_type(node: &mut Node, to: BodyType) {
    let Kind::Request(request) = &mut node.kind else { return };
    request.body = converted(&request.body, to).unwrap_or_else(|| blank(to));
    request.body_mime = to.mime().map(str::to_owned);
    let is_type = |p: &Pair| p.name.eq_ignore_ascii_case("content-type");
    match content_type(request.body_mime.as_deref()) {
        Some(mime) => match node.headers.iter_mut().find(|p| is_type(p)) {
            Some(header) => header.value = mime.into(),
            None => node.headers.push(Pair { name: "Content-Type".into(), value: mime.into(), disabled: false }),
        },
        None if to == BodyType::None => node.headers.retain(|p| !is_type(p)),
        None => {}
    }
}

/// En-tête correspondant au type du corps : GraphQL est transporté en JSON.
pub fn content_type(mime: Option<&str>) -> Option<&str> {
    mime.map(|m| if m == "application/graphql" { "application/json" } else { m })
}

/// Requête et variables d'un corps GraphQL, ou `None` si ce n'en est pas un.
pub fn graphql_parts(text: &str) -> Option<(String, String)> {
    let doc: Map<String, Value> = serde_json::from_str(text).ok()?;
    let query = doc.get("query")?.as_str()?.to_owned();
    let variables = match doc.get("variables") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(v) => serde_json::to_string_pretty(v).ok()?,
    };
    Some((query, variables))
}

/// Corps GraphQL `text` avec une nouvelle requête et de nouvelles variables ; les autres champs sont gardés.
pub fn graphql_body(text: &str, query: &str, variables: &str) -> Result<String> {
    let mut doc: Map<String, Value> = serde_json::from_str(text).unwrap_or_default();
    doc.insert("query".into(), json!(query));
    if variables.trim().is_empty() {
        doc.shift_remove("variables");
    } else {
        let variables = serde_json::from_str::<Map<String, Value>>(variables).context("un objet JSON est attendu")?;
        doc.insert("variables".into(), Value::Object(variables));
    }
    Ok(serde_json::to_string(&doc)?)
}

pub struct AuthType {
    pub id: &'static str,
    pub label: &'static str,
    /// Champs de texte : clé dans le fichier et intitulé.
    pub fields: &'static [(&'static str, &'static str)],
}

/// Types que l'envoi prend en charge.
pub const AUTH_TYPES: [AuthType; 3] = [
    AuthType { id: "apikey", label: "Clé d'API", fields: &[("key", "Clé"), ("value", "Valeur")] },
    AuthType { id: "basic", label: "Basic", fields: &[("username", "Utilisateur"), ("password", "Mot de passe")] },
    AuthType { id: "bearer", label: "Bearer", fields: &[("token", "Jeton"), ("prefix", "Préfixe")] },
];

/// Emplacements d'une clé d'API : valeur dans le fichier et intitulé.
pub const KEY_PLACES: [(&str, &str); 3] = [("header", "En-tête"), ("queryParams", "Paramètre d'URL"), ("cookie", "Cookie")];

/// Type d'authentification ; vide si elle est héritée du parent.
pub fn auth_type(auth: &Value) -> &str {
    auth["type"].as_str().unwrap_or_default()
}

pub fn auth_label(id: &str) -> String {
    match id {
        "" => "Héritée du parent".into(),
        "none" => "Aucune".into(),
        _ => AUTH_TYPES.iter().find(|t| t.id == id).map_or_else(|| format!("{id} (non pris en charge)"), |t| t.label.into()),
    }
}

/// Authentification vide du type voulu ; `""` pour l'héritage.
pub fn new_auth(id: &str) -> Value {
    match id {
        "" => Value::Null,
        "none" => json!({ "type": "none" }),
        "basic" => json!({ "type": "basic", "useISO88591": false, "disabled": false, "username": "", "password": "" }),
        "bearer" => json!({ "type": "bearer", "disabled": false, "token": "", "prefix": "" }),
        _ => json!({ "type": id, "disabled": false, "key": "", "value": "", "addTo": "header" }),
    }
}

/// Vrai si l'authentification contient des informations saisies.
pub fn auth_is_filled(auth: &Value) -> bool {
    match AUTH_TYPES.iter().find(|t| t.id == auth_type(auth)) {
        Some(known) => known.fields.iter().any(|(key, _)| auth[*key].as_str().is_some_and(|v| !v.is_empty())),
        None => !matches!(auth_type(auth), "" | "none"),
    }
}

/// Parent dont la requête hérite l'authentification : son nom et son type.
pub fn inherited_auth(collection: &Collection, node: usize) -> Option<(&str, &str)> {
    let folders = collection.ancestors(node).into_iter().rev().map(|i| (collection.nodes[i].name.as_str(), &collection.nodes[i].auth));
    let (name, auth) = folders.chain([(collection.name.as_str(), &collection.auth)]).find(|(_, auth)| is_active(auth))?;
    Some((name, auth_type(auth)))
}
