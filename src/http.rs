//! HTTP sending. The client keeps the connections and cookies of the session.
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
/// Time for a request, redirects and reading of the response included.
const TIMEOUT: Duration = Duration::from_secs(30);
/// Characters not allowed in a URL; existing `%XX` sequences are kept.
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

/// Scheme, host and port a URL sends to.
pub fn origin(url: &str) -> String {
    let url = complete_url(url).unwrap_or_default();
    let Some((scheme, rest)) = url.split_once("://") else { return url };
    let authority = &rest[..rest.find(['/', '?']).unwrap_or(rest.len())];
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    format!("{scheme}://{host}").to_ascii_lowercase()
}

/// Adds `http://` if needed, encodes forbidden characters and removes the fragment.
pub fn complete_url(url: &str) -> Result<String> {
    let mut url = url.trim().to_owned();
    if url.is_empty() {
        bail!("the URL is empty");
    }
    if !url.contains("://") {
        url.insert_str(0, "http://");
    }
    let url = utf8_percent_encode(&url, UNSAFE).to_string();
    Ok(url.split('#').next().unwrap_or_default().to_owned())
}

/// Fully rendered request, ready to go.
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

/// Beyond this, a sent body is not kept to look for secrets: it is a file rather than credentials.
const MAX_REMEMBERED: usize = 1024 * 1024;

impl Prepared {
    /// Copy kept after sending, to hide its secrets from the history.
    pub fn remembered(&self) -> Self {
        let body = self.body.as_ref().filter(|b| b.len() <= MAX_REMEMBERED).cloned();
        Self { method: self.method.clone(), url: self.url.clone(), headers: self.headers.clone(), body, no_redirect: self.no_redirect }
    }

    pub fn has_header(&self, name: &str) -> bool {
        self.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case(name))
    }

    pub fn header(&mut self, name: &str, value: impl Into<String>) {
        if !self.has_header(name) {
            self.headers.push((name.into(), value.into()));
        }
    }

    /// Basic, Bearer and API key. Other types are refused rather than ignored.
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
            "apikey" if field("key").trim().is_empty() => bail!("authentication: the API key name is empty"),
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
                other => bail!("API key in “{other}” is not supported"),
            },
            other => bail!("“{other}” authentication is not supported by this prototype"),
        }
        Ok(())
    }

    /// Request made by `insomnia.sendRequest`.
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
            Some(other) => bail!("sendRequest: “{other}” body is not supported"),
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
        // Certificates from the Windows store, to accept internal company authorities.
        let tls = TlsConfig::builder().root_certs(RootCerts::PlatformVerifier).build();
        let agent = Agent::config_builder()
            .http_status_as_error(false)
            .allow_non_standard_methods(true)
            .max_redirects_will_error(false)
            .timeout_global(Some(TIMEOUT))
            .user_agent(concat!("sendwright/", env!("CARGO_PKG_VERSION")))
            .tls_config(tls)
            .build()
            .new_agent();
        Self { agent }
    }
}

impl Client {
    pub fn send(&self, p: &Prepared) -> Result<Response> {
        self.send_within(p, TIMEOUT)
    }

    /// Like `send`, giving up after `timeout` if it is shorter than the usual one.
    pub fn send_within(&self, p: &Prepared, timeout: Duration) -> Result<Response> {
        let url = complete_url(&p.url)?;
        let method = Method::from_bytes(p.method.as_bytes()).map_err(|_| anyhow!("invalid method: {}", p.method))?;
        let mut request = Request::builder().method(method).uri(&url);
        for (name, value) in &p.headers {
            let key = HeaderName::from_bytes(name.trim().as_bytes()).map_err(|_| anyhow!("invalid header: {name}"))?;
            let value = HeaderValue::from_bytes(value.as_bytes()).map_err(|_| anyhow!("invalid value for {name}"))?;
            request = request.header(key, value);
        }
        let start = Instant::now();
        let timeout = timeout.min(TIMEOUT);
        let sent = match &p.body {
            Some(body) => self.run(request.body(&body[..]).with_context(|| format!("invalid URL: {url}"))?, p, timeout),
            None => self.run(request.body(()).with_context(|| format!("invalid URL: {url}"))?, p, timeout),
        };
        let mut response = sent.map_err(|e| anyhow!("sending failed: {e}"))?;
        let body = response.body_mut().with_config().limit(MAX_BODY).read_to_vec().context("reading the response")?;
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
        timeout: Duration,
    ) -> Result<ureq::http::Response<ureq::Body>, ureq::Error> {
        let config = self.agent.configure_request(request).timeout_global(Some(timeout));
        let config = if p.no_redirect { config.max_redirects(0) } else { config };
        self.agent.run(config.build())
    }
}
