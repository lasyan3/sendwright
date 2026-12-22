//! Envoi HTTP. Le client garde les connexions et les cookies de la session.
use anyhow::{Context, Result, anyhow, bail};
use percent_encoding::{AsciiSet, CONTROLS, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use ureq::{
    Agent,
    http::{HeaderName, HeaderValue, Method, Request, StatusCode},
    tls::{RootCerts, TlsConfig},
};

const MAX_BODY: u64 = 200 * 1024 * 1024;
/// Caractères interdits dans une URL ; les séquences `%XX` existantes sont conservées.
const UNSAFE: &AsciiSet = &CONTROLS.add(b' ').add(b'"').add(b'<').add(b'>').add(b'`').add(b'{').add(b'}').add(b'|').add(b'\\').add(b'^');
const COMPONENT: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');

pub fn encode(s: &str) -> String {
    utf8_percent_encode(s, COMPONENT).to_string()
}

pub fn form<'a>(pairs: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    pairs.into_iter().map(|(k, v)| format!("{}={}", encode(k), encode(v))).collect::<Vec<_>>().join("&")
}

pub fn append_query(url: &str, query: &str) -> String {
    if query.is_empty() {
        return url.to_owned();
    }
    let (url, fragment) = url.split_once('#').map_or((url, None), |(u, f)| (u, Some(f)));
    let glue = if !url.contains('?') { "?" } else if url.ends_with(['?', '&']) { "" } else { "&" };
    format!("{url}{glue}{query}{}", fragment.map(|f| format!("#{f}")).unwrap_or_default())
}

/// Ajoute `http://` au besoin, encode les caractères interdits et retire le fragment.
pub fn complete_url(url: &str) -> Result<String> {
    let mut url = url.trim().to_owned();
    if url.is_empty() {
        bail!("l'URL est vide");
    }
    if !url.contains("://") {
        url.insert_str(0, "http://");
    }
    let url = utf8_percent_encode(&url, UNSAFE).to_string();
    Ok(url.split('#').next().unwrap_or_default().to_owned())
}

/// Requête entièrement rendue, prête à partir.
#[derive(Clone, Debug, Default)]
pub struct Prepared {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub no_redirect: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Response {
    pub status: u16,
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub elapsed: Duration,
}

impl Response {
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }

    pub fn to_script(&self) -> Value {
        let headers: Vec<_> = self.headers.iter().map(|(k, v)| json!({ "key": k, "value": v })).collect();
        json!({
            "code": self.status, "status": self.reason, "headers": headers, "body": self.text(),
            "time": self.elapsed.as_millis() as u64, "size": self.body.len(),
        })
    }
}

impl Prepared {
    pub fn has_header(&self, name: &str) -> bool {
        self.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
    }

    pub fn header(&mut self, name: &str, value: impl Into<String>) {
        if !self.has_header(name) {
            self.headers.push((name.into(), value.into()));
        }
    }

    /// Basic, Bearer et clé d'API. Les autres types sont refusés plutôt qu'ignorés.
    pub fn authenticate(&mut self, auth: &Value) -> Result<()> {
        use base64::{Engine, engine::general_purpose::STANDARD};
        let field = |k: &str| auth[k].as_str().unwrap_or_default().to_owned();
        if auth["disabled"] == true {
            return Ok(());
        }
        match auth["type"].as_str().unwrap_or("none") {
            "none" | "" => {}
            "basic" => {
                let token = STANDARD.encode(format!("{}:{}", field("username"), field("password")));
                self.header("Authorization", format!("Basic {token}"));
            }
            "bearer" => {
                let prefix = field("prefix");
                let prefix = if prefix.is_empty() { "Bearer" } else { prefix.trim() };
                self.header("Authorization", format!("{prefix} {}", field("token")));
            }
            "apikey" if field("key").trim().is_empty() => bail!("authentification : le nom de la clé d'API est vide"),
            "apikey" => match auth["addTo"].as_str().unwrap_or("header") {
                "header" => self.header(&field("key"), field("value")),
                "queryParams" => self.url = append_query(&self.url, &form([(&*field("key"), &*field("value"))])),
                "cookie" => {
                    let cookie = format!("{}={}", field("key"), field("value"));
                    match self.headers.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case("cookie")) {
                        Some((_, value)) => *value += &format!("; {cookie}"),
                        None => self.header("Cookie", cookie),
                    }
                }
                other => bail!("clé d'API dans « {other} » non prise en charge"),
            },
            other => bail!("authentification « {other} » non prise en charge par ce prototype"),
        }
        Ok(())
    }

    /// Requête issue de `insomnia.sendRequest`.
    pub fn from_script(r: &Value) -> Result<Self> {
        let list = |v: &Value| -> Vec<(String, String)> {
            v.as_array().into_iter().flatten().filter(|i| i["disabled"] != true)
                .map(|i| (i["key"].as_str().unwrap_or_default().into(), i["value"].as_str().unwrap_or_default().into()))
                .collect()
        };
        let mut out = Prepared {
            method: r["method"].as_str().unwrap_or("GET").into(),
            url: r["url"].as_str().unwrap_or_default().into(),
            headers: list(&r["headers"]),
            ..Default::default()
        };
        let params = list(&r["params"]);
        out.url = append_query(&out.url, &form(params.iter().map(|(k, v)| (k.as_str(), v.as_str()))));
        match r["body"]["mode"].as_str() {
            Some("raw") => out.body = r["body"]["raw"].as_str().map(|s| s.as_bytes().to_vec()),
            Some("urlencoded") => {
                let fields = list(&r["body"]["urlencoded"]);
                out.body = Some(form(fields.iter().map(|(k, v)| (k.as_str(), v.as_str()))).into_bytes());
                out.header("Content-Type", "application/x-www-form-urlencoded");
            }
            Some(other) => bail!("sendRequest : corps « {other} » non pris en charge"),
            None => {}
        }
        out.authenticate(&r["auth"])?;
        Ok(out)
    }
}

#[derive(Clone)]
pub struct Client {
    agent: Agent,
}

impl Default for Client {
    fn default() -> Self {
        // Certificats du magasin Windows, pour accepter les autorités internes de l'entreprise.
        let tls = TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build();
        let agent = Agent::config_builder()
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .max_redirects_will_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .user_agent(concat!("insomnia-lite/", env!("CARGO_PKG_VERSION")))
            .tls_config(tls)
            .build()
            .new_agent();
        Self { agent }
    }
}

impl Client {
    pub fn send(&self, p: &Prepared) -> Result<Response> {
        let url = complete_url(&p.url)?;
        let method = Method::from_bytes(p.method.as_bytes()).map_err(|_| anyhow!("méthode invalide : {}", p.method))?;
        let mut request = Request::builder().method(method).uri(&url);
        for (name, value) in &p.headers {
            let key = HeaderName::from_bytes(name.trim().as_bytes()).map_err(|_| anyhow!("en-tête invalide : {name}"))?;
            let value = HeaderValue::from_bytes(value.as_bytes()).map_err(|_| anyhow!("valeur invalide pour {name}"))?;
            request = request.header(key, value);
        }
        let start = Instant::now();
        let sent = match &p.body {
            Some(body) => self.run(request.body(&body[..]).with_context(|| format!("URL invalide : {url}"))?, p),
            None => self.run(request.body(()).with_context(|| format!("URL invalide : {url}"))?, p),
        };
        let mut response = sent.map_err(|e| anyhow!("échec de l'envoi : {e}"))?;
        let body = response.body_mut().with_config().limit(MAX_BODY).read_to_vec().context("lecture de la réponse")?;
        let status = response.status();
        Ok(Response {
            status: status.as_u16(),
            reason: StatusCode::canonical_reason(&status).unwrap_or_default().into(),
            headers: response
                .headers()
                .iter()
                .map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
                .collect(),
            body,
            elapsed: start.elapsed(),
        })
    }

    fn run(
        &self,
        request: Request<impl ureq::AsSendBody>,
        p: &Prepared,
    ) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
        let config = self.agent.configure_request(request);
        let config = if p.no_redirect { config.max_redirects(0) } else { config };
        self.agent.run(config.build())
    }
}
