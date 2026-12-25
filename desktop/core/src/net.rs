//! The one door to the network. LLMs, decision models, key tests, scripts and MCP servers all go through `Net`.

use std::io::Read;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Request {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
    /// Larger answers are an error.
    pub limit: usize,
    /// Stop reading as soon as this is true. For event streams that stay open after the answer.
    pub until: Option<fn(&[u8]) -> bool>,
}

impl Request {
    pub fn get(url: impl Into<String>) -> Request {
        Request { method: "GET".into(), url: url.into(), headers: vec![], body: None, timeout: Duration::from_secs(20), limit: 5_000_000, until: None }
    }
    pub fn post(url: impl Into<String>, body: &serde_json::Value) -> Request {
        let mut r = Request { method: "POST".into(), body: Some(body.to_string().into_bytes()), ..Request::get(url) };
        r.headers.push(("content-type".into(), "application/json".into()));
        r
    }
    pub fn form(url: impl Into<String>, fields: &[(&str, &str)]) -> Request {
        let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(fields).finish();
        let mut r = Request { method: "POST".into(), body: Some(body.into_bytes()), ..Request::get(url) };
        r.headers.push(("content-type".into(), "application/x-www-form-urlencoded".into()));
        r
    }
    pub fn header(mut self, name: &str, value: &str) -> Request {
        self.headers.push((name.into(), value.into()));
        self
    }
    pub fn header_value(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
    pub fn seconds(mut self, seconds: u64) -> Request {
        self.timeout = Duration::from_secs(seconds);
        self
    }
    pub fn json(&self) -> serde_json::Value {
        self.body.as_deref().and_then(|b| serde_json::from_slice(b).ok()).unwrap_or_default()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Response {
    pub status: u16,
    /// Names in lower case.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }
    /// Seconds the server asks to wait.
    pub fn retry_after(&self) -> Option<f64> {
        let value = self.header("retry-after")?.trim();
        value.parse::<f64>().ok().filter(|n| n.is_finite() && *n >= 0.0).or_else(|| {
            let at = chrono::DateTime::parse_from_rfc2822(value).ok()?;
            Some((at.to_utc() - chrono::Utc::now()).num_seconds().max(0) as f64)
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Trouble {
    /// Nothing was sent, so even a POST may be tried again.
    Connect,
    Timeout,
    TooBig,
    Other,
}

#[derive(Clone, Debug)]
pub struct Failure {
    pub kind: Trouble,
    pub detail: String,
}

pub trait Net: Send + Sync {
    /// One request, one answer, no redirects followed. Any status is an answer, not a failure.
    fn send(&self, request: &Request) -> Result<Response, Failure>;
}

pub struct Internet(ureq::Agent);

impl Default for Internet {
    fn default() -> Self {
        let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
        Internet(ureq::Agent::config_builder().http_status_as_error(false).max_redirects(0).max_redirects_will_error(false).tls_config(tls)
            .timeout_connect(Some(Duration::from_secs(10))).build().into())
    }
}

/// What this app calls itself. No personal details.
pub const USER_AGENT: &str = concat!("Mozilla/5.0 (compatible; bot-harness/", env!("CARGO_PKG_VERSION"), ")");

fn failure(e: ureq::Error) -> Failure {
    use ureq::Error::*;
    let kind = match &e {
        Timeout(ureq::Timeout::Connect | ureq::Timeout::Resolve) | HostNotFound | ConnectionFailed | Tls(_) | Rustls(_) => Trouble::Connect,
        Timeout(_) => Trouble::Timeout,
        Io(io) if io.kind() == std::io::ErrorKind::ConnectionRefused => Trouble::Connect,
        Io(io) if io.kind() == std::io::ErrorKind::TimedOut => Trouble::Timeout,
        BodyExceedsLimit(_) => Trouble::TooBig,
        _ => Trouble::Other,
    };
    Failure { kind, detail: e.to_string() }
}

impl Net for Internet {
    fn send(&self, r: &Request) -> Result<Response, Failure> {
        let mut request = ureq::http::Request::builder().method(r.method.as_str()).uri(&r.url);
        if !r.headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("user-agent")) {
            request = request.header("user-agent", USER_AGENT);
        }
        for (k, v) in &r.headers {
            request = request.header(k, v);
        }
        // The library's own error could quote a header, and a header can hold a key.
        let bad = |_| Failure { kind: Trouble::Other, detail: "the address or a header holds characters that are not allowed".into() };
        let mut answer = match &r.body {
            Some(body) => {
                let request = request.body(body.as_slice()).map_err(bad)?;
                self.0.run(self.0.configure_request(request).timeout_global(Some(r.timeout)).build())
            }
            None => {
                let request = request.body(()).map_err(bad)?;
                self.0.run(self.0.configure_request(request).timeout_global(Some(r.timeout)).build())
            }
        }.map_err(failure)?;
        let headers = answer.headers().iter().map(|(k, v)| (k.as_str().to_lowercase(), String::from_utf8_lossy(v.as_bytes()).into_owned())).collect();
        let status = answer.status().as_u16();
        let mut body = Vec::new();
        let mut reader = answer.body_mut().with_config().limit(r.limit as u64 + 1).reader();
        let mut piece = [0u8; 16 * 1024];
        loop {
            let n = reader.read(&mut piece).map_err(|e| match e.get_ref().and_then(|x| x.downcast_ref::<ureq::Error>()) {
                Some(ureq::Error::Timeout(_)) => Failure { kind: Trouble::Timeout, detail: "the answer took too long".into() },
                Some(ureq::Error::BodyExceedsLimit(_)) => too_big(r.limit),
                _ => Failure { kind: if e.kind() == std::io::ErrorKind::TimedOut { Trouble::Timeout } else { Trouble::Other }, detail: e.to_string() },
            })?;
            body.extend_from_slice(&piece[..n]);
            if body.len() > r.limit {
                return Err(too_big(r.limit));
            }
            if n == 0 || r.until.is_some_and(|done| done(&body)) {
                return Ok(Response { status, headers, body });
            }
        }
    }
}

fn too_big(limit: usize) -> Failure {
    Failure { kind: Trouble::TooBig, detail: format!("the answer is larger than {} MB", limit / 1_000_000) }
}

/// A web address for logs and messages, without the query, which may hold a key.
pub fn show(url: &str) -> String {
    crate::text::cap(url.split(['?', '#']).next().unwrap_or(""), 200)
}

pub fn host_of(url: &str) -> String {
    url::Url::parse(url).ok().and_then(|u| u.host_str().map(str::to_lowercase)).unwrap_or_default()
}

/// "https://API.github.com/x" as "api.github.com".
pub fn clean_host(host: &str) -> String {
    let host = host.trim().to_lowercase();
    let host = host.split("://").last().unwrap_or("").split('/').next().unwrap_or("");
    host.split(':').next().unwrap_or("").trim_end_matches('.').to_string()
}

/// Exact host names only. www.x and x count as the same site, because one usually redirects to the other.
pub fn host_ok(host: &str, approved: &[String]) -> bool {
    let bare = |h: &str| clean_host(h).trim_start_matches("www.").to_string();
    let host = bare(host);
    !host.is_empty() && approved.iter().any(|h| match h.strip_prefix("*.") {
        Some(rest) => host == rest || host.ends_with(&format!(".{rest}")),
        None => bare(h) == host,
    })
}

/// Addresses the user may give for a server of their own: https anywhere, plain http only on this computer or in the
/// own network.
pub fn own_server(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else { return false };
    let near = is_local(url) || match u.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_private(),
        Some(url::Host::Domain(d)) => d.ends_with(".local"),
        _ => false,
    };
    u.scheme() == "https" || u.scheme() == "http" && near
}

/// Is this address on this computer?
pub fn is_local(url: &str) -> bool {
    matches!(host_of(url).as_str(), "localhost" | "127.0.0.1" | "[::1]" | "::1")
}
