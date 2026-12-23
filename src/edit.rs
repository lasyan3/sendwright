//! Request changes offered by the interface: URL import, body type, authentication.
use crate::{
    model::{Body, Collection, FormPart, Kind, Node, Pair, Request},
    pipeline::is_active,
    vars::tags,
};
use anyhow::{Context, Result};
use serde_json::{Map, Value, json};

/// Splits off the `?a=1&b=2` part of the URL. `?`, `&`, `=` and `#` inside `{{ … }}` tags are ignored.
/// `decode`: sending will encode the parameters, so they are decoded here.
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

/// Position of a character outside the tags.
fn find(text: &str, wanted: char) -> Option<usize> {
    let tags = tags(text);
    text.char_indices().find(|(i, c)| *c == wanted && !tags.iter().any(|t| t.contains(i))).map(|(i, _)| i)
}

/// Decodes `%XX` and `+` outside the tags; badly encoded text is kept as is.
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

/// Same grouping as Insomnia.
pub const BODY_TYPES: [(&str, &[BodyType]); 3] = [
    ("Structured", &[BodyType::Multipart, BodyType::Form, BodyType::GraphQl]),
    ("Text", &[BodyType::Json, BodyType::Xml, BodyType::Yaml, BodyType::Edn, BodyType::Plain, BodyType::OtherText]),
    ("Other", &[BodyType::File, BodyType::None]),
];

impl BodyType {
    pub fn label(self) -> &'static str {
        match self {
            Self::Multipart => "Multipart form",
            Self::Form => "URL-encoded form",
            Self::GraphQl => "GraphQL",
            Self::Json => "JSON",
            Self::Xml => "XML",
            Self::Yaml => "YAML",
            Self::Edn => "EDN",
            Self::Plain => "Plain text",
            Self::OtherText => "Other text",
            Self::File => "File",
            Self::None => "No body",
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

/// Converted body, or `None` if its content has no equivalent in the new type.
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

/// True if changing the type would erase the body content.
pub fn body_type_erases(request: &Request, to: BodyType) -> bool {
    converted(&request.body, to).is_none()
}

/// Changes the body type and, like Insomnia, the `Content-Type` header of the request.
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

/// Header matching the body type: GraphQL is carried as JSON.
pub fn content_type(mime: Option<&str>) -> Option<&str> {
    mime.map(|m| if m == "application/graphql" { "application/json" } else { m })
}

/// Query and variables of a GraphQL body, or `None` if it is not one.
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

/// GraphQL body `text` with a new query and new variables; other fields are kept.
pub fn graphql_body(text: &str, query: &str, variables: &str) -> Result<String> {
    let mut doc: Map<String, Value> = serde_json::from_str(text).unwrap_or_default();
    doc.insert("query".into(), json!(query));
    if variables.trim().is_empty() {
        doc.shift_remove("variables");
    } else {
        let variables = serde_json::from_str::<Map<String, Value>>(variables).context("a JSON object is expected")?;
        doc.insert("variables".into(), Value::Object(variables));
    }
    Ok(serde_json::to_string(&doc)?)
}

pub struct AuthType {
    pub id: &'static str,
    pub label: &'static str,
    /// Text fields: key in the file and label.
    pub fields: &'static [(&'static str, &'static str)],
}

/// Types supported when sending.
pub const AUTH_TYPES: [AuthType; 3] = [
    AuthType { id: "apikey", label: "API key", fields: &[("key", "Key"), ("value", "Value")] },
    AuthType { id: "basic", label: "Basic", fields: &[("username", "Username"), ("password", "Password")] },
    AuthType { id: "bearer", label: "Bearer", fields: &[("token", "Token"), ("prefix", "Prefix")] },
];

/// Where an API key goes: value in the file and label.
pub const KEY_PLACES: [(&str, &str); 3] = [("header", "Header"), ("queryParams", "URL parameter"), ("cookie", "Cookie")];

/// Authentication type; empty if inherited from the parent.
pub fn auth_type(auth: &Value) -> &str {
    auth["type"].as_str().unwrap_or_default()
}

pub fn auth_label(id: &str) -> String {
    match id {
        "" => "Inherited from parent".into(),
        "none" => "None".into(),
        _ => AUTH_TYPES.iter().find(|t| t.id == id).map_or_else(|| format!("{id} (not supported)"), |t| t.label.into()),
    }
}

/// Empty authentication of the wanted type; `""` to inherit.
pub fn new_auth(id: &str) -> Value {
    match id {
        "" => Value::Null,
        "none" => json!({ "type": "none" }),
        "basic" => json!({ "type": "basic", "useISO88591": false, "disabled": false, "username": "", "password": "" }),
        "bearer" => json!({ "type": "bearer", "disabled": false, "token": "", "prefix": "" }),
        _ => json!({ "type": id, "disabled": false, "key": "", "value": "", "addTo": "header" }),
    }
}

/// True if the authentication holds information that was typed in.
pub fn auth_is_filled(auth: &Value) -> bool {
    match AUTH_TYPES.iter().find(|t| t.id == auth_type(auth)) {
        Some(known) => known.fields.iter().any(|(key, _)| auth[*key].as_str().is_some_and(|v| !v.is_empty())),
        None => !matches!(auth_type(auth), "" | "none"),
    }
}

/// Parent the request inherits its authentication from: name and type.
pub fn inherited_auth(collection: &Collection, node: usize) -> Option<(&str, &str)> {
    let folders = collection.ancestors(node).into_iter().rev().map(|i| (collection.nodes[i].name.as_str(), &collection.nodes[i].auth));
    let (name, auth) = folders.chain([(collection.name.as_str(), &collection.auth)]).find(|(_, auth)| is_active(auth))?;
    Some((name, auth_type(auth)))
}
