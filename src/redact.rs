//! Hides secrets from what the history writes to disk.
use crate::http;
use base64::{Engine, engine::general_purpose::STANDARD};
use percent_encoding::percent_decode_str;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Written in place of a secret.
pub const MASK: &str = "[masked]";
/// A shorter value is only hidden where it is named: replacing it everywhere would wreck the text.
const SHORTEST: usize = 6;
/// Names are compared without case nor punctuation.
const HEADERS: [&str; 13] = [
    "authorization", "proxyauthorization", "cookie", "setcookie", "apikey", "xapikey", "xauthtoken", "xcsrftoken",
    "xxsrftoken", "xamzsecuritytoken", "privatetoken", "xgitlabtoken", "ocpapimsubscriptionkey",
];
/// Fields of a response body, and parameters of a URL.
const FIELDS: [&str; 10] = [
    "apikey", "token", "accesstoken", "refreshtoken", "idtoken", "authtoken", "secret", "clientsecret", "password", "sessiontoken",
];
/// Parameters of a URL only: too common as fields of a body.
const PARAMETERS: [&str; 9] =
    ["key", "xapikey", "passwd", "pwd", "signature", "sig", "xamzsignature", "xamzsecuritytoken", "xamzcredential"];

fn normal(name: &str) -> String {
    name.chars().filter(char::is_ascii_alphanumeric).map(|c| c.to_ascii_lowercase()).collect()
}

fn decode(value: &str) -> String {
    percent_decode_str(&value.replace('+', " ")).decode_utf8_lossy().into_owned()
}

/// Names of the headers and parameters to hide, and the values found under them.
pub struct Redactor {
    names: Vec<String>,
    secrets: HashSet<String>,
}

impl Redactor {
    /// `names`: headers, parameters and fields to hide besides the usual ones.
    pub fn new<'a>(names: impl IntoIterator<Item = &'a String>) -> Self {
        let names = names.into_iter().map(|n| normal(n)).filter(|n| !n.is_empty()).collect();
        Self { names, secrets: HashSet::new() }
    }

    fn hidden(&self, name: &str, usual: &[&[&str]]) -> bool {
        let name = normal(name);
        self.names.contains(&name) || usual.iter().any(|list| list.contains(&name.as_str()))
    }

    fn remember(&mut self, value: &str) {
        let value = value.trim().trim_matches('"');
        if value.len() < SHORTEST {
            return;
        }
        // The same secret can be shown encoded in a URL or escaped in JSON.
        let escaped = Value::from(value).to_string();
        for form in [value, &decode(value), &http::encode(value), &escaped[1..escaped.len() - 1]] {
            if form.len() >= SHORTEST {
                self.secrets.insert(form.to_owned());
            }
        }
    }

    /// Learns the secrets of a request that was sent.
    pub fn request(&mut self, sent: &http::Prepared) {
        for (name, value) in &sent.headers {
            self.learn_header(name, value);
        }
        self.learn_url(&sent.url);
        if let Some(body) = &sent.body {
            self.learn_body(&sent.headers, body);
        }
    }

    /// Learns the secrets of a response.
    pub fn response(&mut self, headers: &[(String, String)], body: &[u8]) {
        for (name, value) in headers {
            self.learn_header(name, value);
            if matches!(normal(name).as_str(), "location" | "contentlocation") {
                self.learn_url(value);
            }
        }
        self.learn_body(headers, body);
    }

    fn learn_body(&mut self, headers: &[(String, String)], body: &[u8]) {
        let form = headers.iter().any(|(k, v)| {
            k.eq_ignore_ascii_case("content-type") && v.contains("x-www-form-urlencoded")
        });
        if let Ok(json) = serde_json::from_slice::<Value>(body) {
            self.learn_fields(&json);
        } else if form {
            self.learn_parameters(&String::from_utf8_lossy(body));
        }
    }

    fn learn_header(&mut self, name: &str, value: &str) {
        if !self.hidden(name, &[&HEADERS]) {
            return;
        }
        match normal(name).as_str() {
            "cookie" => value.split(';').filter_map(|p| p.split_once('=')).for_each(|(_, v)| self.remember(v)),
            "setcookie" => {
                let pair = value.split(';').next().unwrap_or_default();
                self.remember(pair.split_once('=').map_or(pair, |(_, v)| v));
            }
            "authorization" | "proxyauthorization" => {
                let (scheme, token) = value.split_once(' ').unwrap_or(("", value));
                self.remember(value);
                self.remember(token);
                let basic = scheme.eq_ignore_ascii_case("basic").then(|| STANDARD.decode(token.trim()).ok()).flatten();
                if let Some((_, password)) = basic.and_then(|b| String::from_utf8(b).ok()).as_deref().and_then(|p| p.split_once(':')) {
                    self.remember(password);
                }
            }
            _ => self.remember(value),
        }
    }

    fn learn_url(&mut self, url: &str) {
        if let Some((start, end)) = user_info(url) {
            let user = &url[start..end];
            self.remember(user.split_once(':').map_or(user, |(_, password)| password));
        }
        for part in url.split(['?', '#']).skip(1) {
            self.learn_parameters(part);
        }
    }

    fn learn_parameters(&mut self, query: &str) {
        for (name, value) in query.split('&').filter_map(|p| p.split_once('=')) {
            if self.hidden(&decode(name), &[&FIELDS, &PARAMETERS]) {
                self.remember(value);
            }
        }
    }

    fn learn_fields(&mut self, value: &Value) {
        match value {
            Value::Object(fields) => {
                for (name, value) in fields {
                    match value.as_str() {
                        Some(text) if self.hidden(name, &[&FIELDS]) => self.remember(text),
                        _ => self.learn_fields(value),
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|v| self.learn_fields(v)),
            _ => {}
        }
    }

    /// Value of a header as written.
    pub fn header(&self, name: &str, value: &str) -> String {
        if !self.hidden(name, &[&HEADERS]) {
            return match normal(name).as_str() {
                "location" | "contentlocation" => self.url(value),
                _ => self.text(value),
            };
        }
        // Cookie names and attributes help to debug, and are not secret.
        let pair = |pair: &str| pair.split_once('=').map_or(MASK.to_owned(), |(name, _)| format!("{name}={MASK}"));
        match normal(name).as_str() {
            "cookie" => value.split(';').map(pair).collect::<Vec<_>>().join(";"),
            "setcookie" => match value.split_once(';') {
                Some((first, attributes)) => format!("{};{}", pair(first), self.text(attributes)),
                None => pair(value),
            },
            "authorization" | "proxyauthorization" => {
                value.split_once(' ').map_or(MASK.to_owned(), |(scheme, _)| format!("{scheme} {MASK}"))
            }
            _ => MASK.to_owned(),
        }
    }

    /// URL with its password and secret parameters hidden.
    pub fn url(&self, url: &str) -> String {
        let mut url = url.to_owned();
        if let Some((start, end)) = user_info(&url) {
            url.replace_range(start..end, MASK);
        }
        let Some(start) = url.find(['?', '#']) else { return self.text(&url) };
        let mut out = url[..start].to_owned();
        for part in url[start..].split_inclusive(['?', '#', '&']) {
            let (pair, end) = part.strip_suffix(['?', '#', '&']).map_or((part, ""), |p| (p, &part[p.len()..]));
            match pair.split_once('=') {
                Some((name, _)) if self.hidden(&decode(name), &[&FIELDS, &PARAMETERS]) => {
                    out += name;
                    out += "=";
                    out += MASK;
                }
                _ => out += pair,
            }
            out += end;
        }
        self.text(&out)
    }

    /// Any text with the known secrets hidden.
    pub fn text(&self, text: &str) -> String {
        // Whole UTF-8 strings are replaced by ASCII: the result stays valid.
        String::from_utf8_lossy(&self.bytes(text.as_bytes(), usize::MAX)).into_owned()
    }

    /// Like `text`, keeping the first `limit` bytes.
    pub fn bytes(&self, body: &[u8], limit: usize) -> Vec<u8> {
        // A single pass: a response can hold thousands of tokens, which often start alike. At each position, only the
        // lengths of the secrets with these first bytes are tried.
        let secrets: HashSet<&[u8]> = self.secrets.iter().map(String::as_bytes).collect();
        let mut starts: HashMap<&[u8], HashSet<usize>> = HashMap::new();
        for secret in &secrets {
            starts.entry(&secret[..SHORTEST]).or_default().insert(secret.len());
        }
        // Beyond the limit, what is needed to recognize a secret cut by it.
        let longest = self.secrets.iter().map(String::len).max().unwrap_or(0);
        let body = &body[..body.len().min(limit.saturating_add(longest))];
        let mut out = Vec::with_capacity(body.len().min(limit));
        let (mut i, mut hidden_to, mut masking) = (0, 0, false);
        while i < body.len() && out.len() < limit {
            let lengths = body.get(i..i + SHORTEST).and_then(|start| starts.get(start));
            let found = lengths.into_iter().flatten().filter(|n| body.get(i..i + **n).is_some_and(|s| secrets.contains(s)));
            let found = found.max().copied();
            // Secrets that overlap or follow each other make a single mask.
            if let Some(length) = found {
                hidden_to = hidden_to.max(i + length);
            }
            if i < hidden_to {
                if !masking {
                    out.extend_from_slice(MASK.as_bytes());
                }
                masking = true;
            } else {
                out.push(body[i]);
                masking = false;
            }
            i += 1;
        }
        out.truncate(limit);
        out
    }
}

/// Position of the `user:password` part of a URL.
fn user_info(url: &str) -> Option<(usize, usize)> {
    let start = url.find("://").map_or(0, |i| i + 3);
    let authority = &url[start..];
    let authority = &authority[..authority.find(['/', '?', '#']).unwrap_or(authority.len())];
    authority.rfind('@').map(|at| (start, start + at))
}
