//! MCP servers: added by address, signed in through the browser, and asked for one tool at a time by a script.
//!
//! Two generations of the protocol are spoken. Since 2026-07-28 every request stands on its own. Older servers want an
//! `initialize` first and may hand out a session id. Which one a server speaks is found out once and remembered.
//! data/mcp.json holds the servers and their tools, private/mcp-<id>.json the sign-in.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use url::Url;

use crate::app::Harness;
use crate::net::{host_of, is_local, Request, Response, Trouble};
use crate::text::{first, squeeze};
use crate::web::{ACCESS, NETWORK};

const MODERN: &str = "2026-07-28";
const OLDER: &str = "2025-11-25";
const CLIENT: &str = "Bot Harness";
/// How long the browser may take.
const SIGN_IN: Duration = Duration::from_secs(300);

/// Tools of the servers that the app itself suggests, which only read but whose server does not say so. Looked at by hand.
const ONLY_READ: [(&str, &[&str]); 1] = [("https://mcp.deepwiki.com/mcp", &["ask_wiki_question", "read_wiki_contents", "read_wiki_structure"])];

/// What a server says counts. Where it says nothing, a tool counts as changing something, unless it is in the list above.
fn writes(url: &str, tool: &Value) -> bool {
    match tool["annotations"]["readOnlyHint"].as_bool() {
        Some(reads) => !reads,
        None => !ONLY_READ.iter().any(|(u, names)| *u == url && tool["name"].as_str().is_some_and(|n| names.contains(&n))),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Tool {
    pub name: String,
    pub about: String,
    pub schema: Value,
    /// Unless the server says that a tool only reads, it counts as changing something.
    pub writes: bool,
    /// Ticked by the user: bots may use it.
    pub allowed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub url: String,
    pub tools: Vec<Tool>,
    /// "" until it is known.
    pub protocol: String,
    /// "works", "sign_in" (the user has to), "fails", or "" for not tried.
    pub status: String,
    pub said: String,
    pub tested_at: String,
    /// Given by the user when the server does not register apps by itself.
    pub client_id: String,
}

impl Server {
    /// The line in keys.env for a server that takes a fixed key instead of a sign-in.
    pub fn key_name(&self) -> String {
        format!("MCP_{}_KEY", self.id.to_uppercase())
    }
}

/// What a sign-in leaves behind. Lives in private/.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Pass {
    access: String,
    refresh: String,
    /// Seconds since 1970. 0: unknown.
    until: i64,
    client_id: String,
    client_secret: String,
    issuer: String,
    token_url: String,
    resource: String,
}

enum Fail {
    /// 401: the header that says where to sign in.
    SignIn(String),
    /// The server does not speak the newest version.
    Older,
    Network(String),
    Other(String),
}

impl Harness {
    // ---------- the list ----------
    pub fn mcp_servers(&self) -> Vec<Server> {
        self.home.read_json(&self.home.data().join("mcp.json")).unwrap_or_default()
    }

    fn save_servers(&self, all: &[Server]) -> Result<(), String> {
        self.home.write_json(&self.home.data().join("mcp.json"), &all).map_err(|e| e.to_string())
    }

    fn server(&self, id: &str) -> Result<Server, String> {
        self.mcp_servers().into_iter().find(|s| s.id == id).ok_or_else(|| "There is no such MCP server.".into())
    }

    fn change_server(&self, id: &str, change: impl FnOnce(&mut Server)) -> Result<(), String> {
        let _one = self.lists.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = self.mcp_servers();
        if let Some(s) = all.iter_mut().find(|s| s.id == id) {
            change(s);
        }
        self.save_servers(&all)
    }

    pub fn add_mcp(&self, url: &str, name: &str) -> Result<Server, String> {
        let url = url.trim();
        let parsed = Url::parse(url).map_err(|_| "That is not an address. It looks like https://mcp.example.com/mcp".to_string())?;
        if parsed.scheme() != "https" && !is_local(url) || !parsed.username().is_empty() {
            return Err("The address must start with https://, or be on this computer.".into());
        }
        let host = parsed.host_str().unwrap_or("").to_string();
        let one = self.lists.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = self.mcp_servers();
        if all.iter().any(|s| s.url == url) {
            return Err("This server is already in the list.".into());
        }
        let short = host.trim_start_matches("www.").trim_start_matches("mcp.").trim_start_matches("api.").split('.').next().unwrap_or("server");
        let base: String = if name.trim().is_empty() { short } else { name.trim() }.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let base = format!("{}{}", if base.starts_with(|c: char| c.is_ascii_digit()) { "s" } else { "" }, first(base.trim_matches('_'), 20));
        let base = if base.is_empty() { "server".to_string() } else { base };
        let id = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base}{n}") }).find(|i| !all.iter().any(|s| s.id == *i)).unwrap_or(base);
        let server = Server { id: id.clone(), name: if name.trim().is_empty() { crate::text::upper_first(short) } else { name.trim().into() }, url: url.into(), ..Server::default() };
        all.push(server);
        self.save_servers(&all)?;
        drop(one);
        self.home.log("mcp.add", json!({"id": id, "url": url}));
        let _ = self.refresh_mcp(&id);
        self.server(&id)
    }

    pub fn remove_mcp(&self, id: &str) -> Result<(), String> {
        let s = self.server(id)?;
        self.save_servers(&self.mcp_servers().into_iter().filter(|s| s.id != id).collect::<Vec<_>>())?;
        self.home.log("mcp.remove", json!({"id": id}));
        self.home.set_key(&s.key_name(), None)?;
        let _ = std::fs::remove_file(self.home.private().join(pass_file(id)));
        Ok(())
    }

    pub fn allow_mcp_tools(&self, id: &str, names: &[String]) -> Result<(), String> {
        self.home.log("mcp.allow", json!({"id": id, "tools": names}));
        self.change_server(id, |s| s.tools.iter_mut().for_each(|t| t.allowed = names.contains(&t.name)))
    }

    /// Every tool that the user ticked, as "server.tool".
    pub fn mcp_tools(&self) -> Vec<(String, Tool)> {
        self.mcp_servers().into_iter().flat_map(|s| s.tools.into_iter().filter(|t| t.allowed).map(move |t| (format!("{}.{}", s.id, t.name), t))).collect()
    }

    /// Asks for the list of tools. This is also the test of the connection.
    pub fn refresh_mcp(&self, id: &str) -> Result<String, String> {
        let url = self.server(id)?.url;
        let mut tools: Vec<Tool> = vec![];
        let mut cursor = Value::Null;
        let outcome = loop {
            let params = if cursor.is_null() { json!({}) } else { json!({"cursor": cursor}) };
            match self.mcp(id, "tools/list", params, Duration::from_secs(20)) {
                Err(e) => break Err(e),
                Ok(r) => {
                    tools.extend(r["tools"].as_array().into_iter().flatten().filter_map(|t| Some(Tool {
                        name: t["name"].as_str()?.into(),
                        about: squeeze(t["description"].as_str().or(t["title"].as_str()).unwrap_or("")),
                        schema: t["inputSchema"].clone(),
                        writes: writes(&url, t),
                        allowed: false,
                    })));
                    cursor = r["nextCursor"].clone();
                    if cursor.is_null() || tools.len() > 500 {
                        break Ok(());
                    }
                }
            }
        };
        let (status, said) = match &outcome {
            Ok(()) => ("works", format!("It offers {} tool{}.", tools.len(), if tools.len() == 1 { "" } else { "s" })),
            Err(Fail::SignIn(_)) => ("sign_in", "It wants you to sign in.".into()),
            Err(Fail::Older) => ("fails", "It speaks no version of MCP that the app knows.".into()),
            Err(Fail::Network(e) | Fail::Other(e)) => ("fails", e.clone()),
        };
        self.change_server(id, |s| {
            (s.status, s.said, s.tested_at) = (status.into(), said.clone(), crate::home::now());
            if outcome.is_ok() {
                for t in &mut tools { // a tool that starts to change things has to be ticked again
                    t.allowed = s.tools.iter().any(|o| o.name == t.name && o.allowed && (o.writes || !t.writes));
                }
                s.tools = tools;
            }
        })?;
        if outcome.is_ok() { Ok(said) } else { Err(said) }
    }

    /// For scripts: "server.tool". The answer is {text, data}.
    pub fn call_mcp_tool(&self, name: &str, args: &Value, left: Duration) -> Result<Value, String> {
        let (id, tool) = name.split_once('.').ok_or("A tool is named server.tool.")?;
        let server = self.server(id)?;
        let Some(known) = server.tools.iter().find(|t| t.name == tool && t.allowed) else {
            return Err(format!("{ACCESS}the tool {name} is not ticked. Look under Connections."));
        };
        let wrong = if known.schema["properties"].is_object() { crate::schema::problems(&json!({"type": "object", "properties": known.schema["properties"], "required": known.schema["required"], "additionalProperties": true}), args) } else { vec![] };
        if !wrong.is_empty() {
            return Err(format!("{name} does not take these arguments: {}", wrong.join(" ")));
        }
        let headers = param_headers(&known.schema, args);
        let answer = self.mcp_with(id, "tools/call", json!({"name": tool, "arguments": args}), left.min(Duration::from_secs(55)), &headers).map_err(|e| match e {
            Fail::SignIn(_) => {
                let _ = self.change_server(id, |s| (s.status, s.said) = ("sign_in".into(), "The sign-in has ended.".into()));
                format!("{ACCESS}{} wants you to sign in again. Look under Connections.", server.name)
            }
            Fail::Network(e) => format!("{NETWORK}{e}"),
            Fail::Other(e) => e,
            Fail::Older => format!("{} speaks no version of MCP that the app knows.", server.name),
        })?;
        let text = answer["content"].as_array().into_iter().flatten()
            .filter_map(|c| c["text"].as_str().or(c["resource"]["text"].as_str())).collect::<Vec<_>>().join("\n");
        if answer["isError"] == true {
            return Err(format!("{name} answered with an error: {}", first(&text, 500)));
        }
        if answer["resultType"] == "input_required" {
            return Err(format!("{name} asks something back, which a script cannot answer."));
        }
        let data = match &answer["structuredContent"] {
            Value::Null => serde_json::from_str(&text).ok().filter(|v: &Value| v.is_object() || v.is_array()).unwrap_or_default(),
            v => v.clone(),
        };
        Ok(json!({"text": text, "data": data}))
    }

    // ---------- the protocol ----------
    fn mcp(&self, id: &str, method: &str, params: Value, time: Duration) -> Result<Value, Fail> {
        self.mcp_with(id, method, params, time, &[])
    }

    fn mcp_with(&self, id: &str, method: &str, params: Value, time: Duration, headers: &[(String, String)]) -> Result<Value, Fail> {
        let server = self.server(id).map_err(Fail::Other)?;
        let mut token = self.home.key(&server.key_name()).or_else(|| self.pass_token(&server));
        for attempt in 0..2 {
            let found = if server.protocol.is_empty() || server.protocol == MODERN {
                match self.modern(&server, method, &params, time, token.as_deref(), headers) {
                    Err(Fail::Older) => self.older(&server, method, &params, time, token.as_deref()).map(|(r, v)| (r, v)),
                    other => other.map(|r| (r, MODERN.to_string())),
                }
            } else {
                self.older(&server, method, &params, time, token.as_deref())
            };
            match found {
                Ok((result, spoken)) => {
                    if server.protocol != spoken {
                        let _ = self.change_server(id, |s| s.protocol = spoken);
                    }
                    return Ok(result);
                }
                // The access may have been withdrawn before its time was over.
                Err(Fail::SignIn(at)) if attempt == 0 && token.is_some() => match self.renew(&server) {
                    Some(fresh) => token = Some(fresh),
                    None => return Err(Fail::SignIn(at)),
                },
                Err(e) => return Err(e),
            }
        }
        Err(Fail::SignIn(String::new()))
    }

    fn post(&self, server: &Server, message: &Value, headers: &[(String, String)], time: Duration, token: Option<&str>) -> Result<Response, Fail> {
        let mut r = Request::post(&server.url, message).header("accept", "application/json, text/event-stream");
        r.headers.extend(headers.iter().cloned());
        if let Some(t) = token {
            r = r.header("authorization", &format!("Bearer {t}"));
        }
        r.timeout = time;
        r.until = Some(answered);
        let host = host_of(&server.url);
        let answer = self.net.send(&r).map_err(|e| Fail::Network(match e.kind {
            Trouble::Timeout => format!("{host} took too long to answer."),
            _ => format!("{host} did not answer ({}).", first(&e.detail, 150)),
        }))?;
        match answer.status {
            401 => Err(Fail::SignIn(answer.header("www-authenticate").unwrap_or("").into())),
            403 => Err(Fail::Other(format!("{host} does not allow this ({}).", first(&crate::wire::said(&answer), 200)))),
            429 | 500..=599 if message_of(&answer).is_none() => Err(Fail::Network(format!("{host} answered with status {}.", answer.status))),
            _ => Ok(answer),
        }
    }

    fn modern(&self, server: &Server, method: &str, params: &Value, time: Duration, token: Option<&str>, more: &[(String, String)]) -> Result<Value, Fail> {
        let mut params = params.clone();
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": MODERN,
            "io.modelcontextprotocol/clientInfo": {"name": CLIENT, "version": env!("CARGO_PKG_VERSION")},
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        let mut headers = vec![("mcp-protocol-version".to_string(), MODERN.to_string()), ("mcp-method".into(), method.into())];
        if let Some(name) = params["name"].as_str() {
            headers.push(("mcp-name".into(), name.into()));
        }
        headers.extend(more.iter().cloned());
        let answer = self.post(server, &json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}), &headers, time, token)?;
        let Some(message) = message_of(&answer) else { return Err(Fail::Older) };
        match &message["error"] {
            Value::Null => Ok(message["result"].clone()),
            // Not this version, or a server that never heard of these headers.
            e if answer.status >= 400 || matches!(e["code"].as_i64(), Some(-32022 | -32600 | -32000)) => {
                if e["code"] == -32020 { Err(Fail::Other(said_error(server, e))) } else { Err(Fail::Older) }
            }
            e => Err(Fail::Other(said_error(server, e))),
        }
    }

    /// initialize, "initialized", then the request, all in the session that the server may open.
    fn older(&self, server: &Server, method: &str, params: &Value, time: Duration, token: Option<&str>) -> Result<(Value, String), Fail> {
        let until = Instant::now() + time;
        let left = || until.saturating_duration_since(Instant::now()).max(Duration::from_secs(1));
        let hello = json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": OLDER, "capabilities": {},
            "clientInfo": {"name": CLIENT, "version": env!("CARGO_PKG_VERSION")}}});
        let answer = self.post(server, &hello, &[], left(), token)?;
        let Some(message) = message_of(&answer) else {
            return Err(Fail::Other(format!("{} does not answer like an MCP server (status {}).", host_of(&server.url), answer.status)));
        };
        if !message["error"].is_null() {
            return Err(Fail::Other(said_error(server, &message["error"])));
        }
        let spoken = message["result"]["protocolVersion"].as_str().unwrap_or(OLDER).to_string();
        let mut headers = vec![("mcp-protocol-version".to_string(), spoken.clone())];
        headers.extend(answer.header("mcp-session-id").map(|s| ("mcp-session-id".to_string(), s.to_string())));
        self.post(server, &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}), &headers, left(), token)?;
        let answer = self.post(server, &json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}), &headers, left(), token)?;
        let message = message_of(&answer).ok_or_else(|| Fail::Other(format!("{} gave no answer to {method} (status {}).", host_of(&server.url), answer.status)))?;
        if message["error"].is_null() { Ok((message["result"].clone(), spoken)) } else { Err(Fail::Other(said_error(server, &message["error"]))) }
    }

    // ---------- signing in ----------
    fn pass(&self, id: &str) -> Option<Pass> {
        serde_json::from_str(&self.home.read_private(&pass_file(id))?).ok()
    }

    fn keep_pass(&self, id: &str, pass: &Pass) -> Result<(), String> {
        self.home.write_private(&pass_file(id), &serde_json::to_string_pretty(pass).unwrap_or_default()).map_err(|e| e.to_string())
    }

    fn pass_token(&self, server: &Server) -> Option<String> {
        let p = self.pass(&server.id).filter(|p| !p.access.is_empty())?;
        if p.until > 0 && p.until < chrono::Utc::now().timestamp() + 30 && !p.refresh.is_empty() {
            return self.renew(server);
        }
        Some(p.access)
    }

    /// A new access with the long-lived part of the sign-in.
    fn renew(&self, server: &Server) -> Option<String> {
        let _one = self.renewing.lock().unwrap_or_else(|e| e.into_inner()); // a refresh token may be good for one use only
        let mut p = self.pass(&server.id).filter(|p| !p.refresh.is_empty())?;
        let answer = self.net.send(&token_request(&p, &[("grant_type", "refresh_token"), ("refresh_token", &p.refresh)])).ok()?;
        self.home.log("mcp.renew", json!({"id": server.id, "status": answer.status}));
        take_tokens(&mut p, &answer).ok()?;
        self.keep_pass(&server.id, &p).ok()?;
        Some(p.access)
    }

    fn fetch_json(&self, url: &str) -> Option<Value> {
        let u = Url::parse(url).ok()?;
        if u.scheme() != "https" && !is_local(url) {
            return None;
        }
        self.net.send(&Request::get(url).header("accept", "application/json").seconds(15)).ok().filter(|r| r.status == 200)?.json().filter(Value::is_object)
    }

    /// Opens the server's sign-in page and waits for it on another thread. The list of servers shows how it went.
    pub fn sign_in_mcp(&self, id: &str) -> Result<(), String> {
        let server = self.server(id)?;
        let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| format!("The app could not wait for the browser: {e}"))?;
        let back = format!("http://127.0.0.1:{}/callback", listener.local_addr().map_err(|e| e.to_string())?.port());
        let at = match self.mcp(id, "tools/list", json!({}), Duration::from_secs(20)) {
            Err(Fail::SignIn(at)) => at,
            Ok(_) => return self.refresh_mcp(id).map(|_| ()),
            Err(Fail::Network(e) | Fail::Other(e)) => return Err(e),
            Err(Fail::Older) => return Err("It speaks no version of MCP that the app knows.".into()),
        };
        let (mut pass, scope, authorize) = self.find_sign_in(&server, &at, &back)?;
        let (verifier, state) = (crate::home::random_hex(32), crate::home::random_hex(16));
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let mut page = Url::parse(&authorize).map_err(|_| "The sign-in page has no valid address.".to_string())?;
        page.query_pairs_mut().extend_pairs([("response_type", "code"), ("client_id", &pass.client_id), ("redirect_uri", &back), ("code_challenge", &challenge),
            ("code_challenge_method", "S256"), ("state", &state), ("resource", &pass.resource)]);
        if !scope.is_empty() {
            page.query_pairs_mut().append_pair("scope", &scope);
        }
        self.change_server(id, |s| (s.status, s.said) = ("signing_in".into(), format!("Waiting for you in the browser, at {}.", page.host_str().unwrap_or(""))))?;
        (self.open)(page.as_str())?;
        let (h, id) = (self.clone(), id.to_string());
        std::thread::spawn(move || {
            let done = wait_for_browser(&listener, &state, &pass.issuer).and_then(|code| {
                let answer = h.net.send(&token_request(&pass, &[("grant_type", "authorization_code"), ("code", &code), ("redirect_uri", &back), ("code_verifier", &verifier)]))
                    .map_err(|e| format!("The sign-in could not be finished: {}", first(&e.detail, 150)))?;
                take_tokens(&mut pass, &answer)?;
                h.keep_pass(&id, &pass)
            });
            h.home.log("mcp.sign_in", json!({"id": id, "ok": done.is_ok(), "error": done.as_ref().err()}));
            let _ = match done {
                Ok(()) => h.refresh_mcp(&id).map(|_| ()),
                Err(e) => h.change_server(&id, |s| (s.status, s.said) = ("sign_in".into(), e)),
            };
        });
        Ok(())
    }

    /// Where to sign in, and as which app: (what to keep, scopes, sign-in page).
    fn find_sign_in(&self, server: &Server, header: &str, back: &str) -> Result<(Pass, String, String), String> {
        let url = Url::parse(&server.url).map_err(|e| e.to_string())?;
        let (origin, path) = (url.origin().ascii_serialization(), url.path().trim_end_matches('/').to_string());
        let said = |key: &str| regex::Regex::new(&format!(r#"{key}="([^"]+)""#)).ok()?.captures(header).map(|c| c[1].to_string());
        let about = said("resource_metadata").and_then(|u| self.fetch_json(&u))
            .or_else(|| self.fetch_json(&format!("{origin}/.well-known/oauth-protected-resource{path}")))
            .or_else(|| self.fetch_json(&format!("{origin}/.well-known/oauth-protected-resource"))).unwrap_or_default();
        let resource = about["resource"].as_str().unwrap_or(&server.url).to_string();
        if Url::parse(&resource).map(|r| r.origin().ascii_serialization()) != Ok(origin.clone()) {
            return Err(format!("The server says that its sign-in belongs to another address ({resource}), so the app stopped."));
        }
        let issuer = about["authorization_servers"][0].as_str().unwrap_or(&origin).to_string();
        let i = Url::parse(&issuer).map_err(|_| "The server names no valid sign-in service.".to_string())?;
        let (io, ip) = (i.origin().ascii_serialization(), i.path().trim_end_matches('/').to_string());
        let service = [format!("{io}/.well-known/oauth-authorization-server{ip}"), format!("{io}/.well-known/openid-configuration{ip}"), format!("{io}{ip}/.well-known/openid-configuration")]
            .iter().find_map(|u| self.fetch_json(u)).ok_or_else(|| format!("{} does not say how to sign in. If the service gives out keys, paste one instead.", host_of(&issuer)))?;
        if service["issuer"].as_str().is_none_or(|s| s.trim_end_matches('/') != issuer.trim_end_matches('/')) {
            return Err("The sign-in service gives another name than the server does, so the app stopped.".into());
        }
        if !service["code_challenge_methods_supported"].as_array().is_some_and(|m| m.iter().any(|m| m == "S256")) {
            return Err("The sign-in service does not support the safe way of signing in (PKCE), so the app stopped.".into());
        }
        let link = |key: &str| service[key].as_str().filter(|u| u.starts_with("https://") || is_local(u)).map(String::from);
        let (authorize, token_url) = link("authorization_endpoint").zip(link("token_endpoint")).ok_or("The sign-in service names no page to sign in.")?;
        let scope = said("scope").or_else(|| about["scopes_supported"].as_array().map(|s| s.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "))).unwrap_or_default();
        let mut pass = Pass { issuer, token_url, resource, client_id: server.client_id.clone(), ..Pass::default() };
        if pass.client_id.is_empty() {
            let register = link("registration_endpoint").ok_or("This service does not let apps register themselves. Create an app there, and paste its client id here.")?;
            let answer = self.net.send(&Request::post(&register, &json!({"client_name": CLIENT, "redirect_uris": [back], "grant_types": ["authorization_code", "refresh_token"],
                "response_types": ["code"], "token_endpoint_auth_method": "none", "application_type": "native"})).seconds(20)).map_err(|e| e.detail)?;
            let made = answer.json().filter(|_| matches!(answer.status, 200 | 201)).unwrap_or_default();
            pass.client_id = made["client_id"].as_str().ok_or_else(|| format!("The service did not accept the app (status {}). Create an app there, and paste its client id here.", answer.status))?.into();
            pass.client_secret = made["client_secret"].as_str().unwrap_or("").into();
        }
        Ok((pass, scope, authorize))
    }

    /// Forgets the sign-in, or saves the client id for the next one.
    pub fn signed_in(&self, id: &str) -> bool {
        self.home.private().join(pass_file(id)).exists()
    }

    pub fn change_mcp(&self, id: &str, client_id: Option<&str>, sign_out: bool) -> Result<(), String> {
        if sign_out {
            let _ = std::fs::remove_file(self.home.private().join(pass_file(id)));
        }
        self.change_server(id, |s| {
            if let Some(c) = client_id {
                s.client_id = c.trim().into();
            }
            if sign_out {
                (s.status, s.said) = ("sign_in".into(), "You signed out.".into());
            }
        })
    }

    /// A sign-in that was open when the app closed is over.
    pub fn recover_mcp(&self) {
        for s in self.mcp_servers().iter().filter(|s| s.status == "signing_in") {
            let _ = self.change_server(&s.id, |s| (s.status, s.said) = ("sign_in".into(), "The app was closed before the sign-in was done.".into()));
        }
    }
}

fn pass_file(id: &str) -> String {
    format!("mcp-{id}.json")
}

fn token_request(p: &Pass, fields: &[(&str, &str)]) -> Request {
    let mut all = fields.to_vec();
    all.push(("client_id", &p.client_id));
    all.push(("resource", &p.resource));
    if !p.client_secret.is_empty() {
        all.push(("client_secret", &p.client_secret));
    }
    Request::form(&p.token_url, &all).header("accept", "application/json").seconds(20)
}

fn take_tokens(p: &mut Pass, answer: &Response) -> Result<(), String> {
    let v = answer.json().unwrap_or_default();
    let Some(access) = v["access_token"].as_str().filter(|_| answer.status == 200) else {
        return Err(format!("The sign-in was refused: {}", first(v["error_description"].as_str().or(v["error"].as_str()).unwrap_or("no reason given"), 200)));
    };
    p.access = access.into();
    p.until = v["expires_in"].as_i64().map_or(0, |s| chrono::Utc::now().timestamp() + s);
    if let Some(r) = v["refresh_token"].as_str() {
        p.refresh = r.into();
    }
    Ok(())
}

/// One small web page for the browser to come back to. Returns the code.
fn wait_for_browser(listener: &TcpListener, state: &str, issuer: &str) -> Result<String, String> {
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let until = Instant::now() + SIGN_IN;
    while Instant::now() < until {
        let Ok((mut stream, _)) = listener.accept() else {
            std::thread::sleep(Duration::from_millis(150));
            continue;
        };
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
        let (mut head, mut buffer) = (vec![], [0u8; 4096]);
        while head.len() < 32_000 && !head.windows(4).any(|w| w == b"\r\n\r\n") { // it may come in pieces
            match stream.read(&mut buffer) {
                Ok(n) if n > 0 => head.extend(&buffer[..n]),
                _ => break,
            }
        }
        let line = String::from_utf8_lossy(&head).lines().next().unwrap_or("").to_string();
        let given: Map<String, Value> = line.split(' ').nth(1).and_then(|p| Url::parse(&format!("http://127.0.0.1{p}")).ok()).filter(|u| u.path() == "/callback")
            .map(|u| u.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned().into())).collect()).unwrap_or_default();
        let get = |k: &str| given.get(k).and_then(Value::as_str).unwrap_or("");
        let result = if get("state") != state { None } // not the answer to our question
            else if !get("iss").is_empty() && get("iss").trim_end_matches('/') != issuer.trim_end_matches('/') { Some(Err("The answer came from another sign-in service, so the app stopped.".to_string())) }
            else if get("code").is_empty() { Some(Err(format!("The sign-in was not allowed ({}).", first(if get("error").is_empty() { "no reason given" } else { get("error") }, 100)))) }
            else { Some(Ok(get("code").to_string())) };
        let text = match &result {
            Some(Ok(_)) => "Signed in. You can close this page and go back to Bot Harness.",
            Some(Err(_)) => "The sign-in did not work. Go back to Bot Harness to see why.",
            None => "Nothing to see here.",
        };
        let page = format!("<!doctype html><meta charset=utf-8><title>Bot Harness</title><body style=\"font:16px system-ui;margin:20vh auto;max-width:28em\">{text}");
        let _ = write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{page}", page.len());
        if let Some(r) = result {
            return r;
        }
    }
    Err("The sign-in took too long. Try again.".into())
}

/// Arguments that the server wants to see as headers, so that a gateway can read them.
fn param_headers(schema: &Value, args: &Value) -> Vec<(String, String)> {
    schema["properties"].as_object().into_iter().flatten().filter_map(|(k, p)| {
        let name = p["x-mcp-header"].as_str()?;
        let value = args.get(k).filter(|v| !v.is_null()).map(crate::text::plain)?;
        let safe = value.bytes().all(|b| (0x20..0x7f).contains(&b)) && value.trim() == value;
        let value = if safe { value } else { format!("=?base64?{}?=", base64::engine::general_purpose::STANDARD.encode(value)) };
        Some((format!("mcp-param-{}", name.to_lowercase()), value))
    }).collect()
}

fn said_error(server: &Server, e: &Value) -> String {
    format!("{} says: {}", server.name, first(e["message"].as_str().unwrap_or("an error without a reason"), 300))
}

/// The answer to request 1, from plain JSON or from an event stream.
pub(crate) fn message_of(r: &Response) -> Option<Value> {
    let ours = |v: &Value| v["jsonrpc"] == "2.0" && (v.get("result").is_some() || v.get("error").is_some()) && (v["id"] == 1 || v["id"].is_null());
    if r.header("content-type").unwrap_or("").contains("text/event-stream") {
        return events(&r.text()).find(ours);
    }
    r.json().filter(ours)
}

fn events(text: &str) -> impl Iterator<Item = Value> {
    text.replace("\r\n", "\n").split("\n\n").filter_map(|e| {
        let data: Vec<&str> = e.lines().filter_map(|l| l.strip_prefix("data:").map(str::trim_start)).collect();
        serde_json::from_str(&data.join("\n")).ok()
    }).collect::<Vec<Value>>().into_iter()
}

/// An event stream may stay open after the answer, so reading ends with it.
pub(crate) fn answered(body: &[u8]) -> bool {
    let text = String::from_utf8_lossy(body);
    text.contains("data:") && (text.ends_with("\n\n") || text.ends_with("\r\n\r\n")) && events(&text).any(|v| v["id"] == 1 && (v.get("result").is_some() || v.get("error").is_some()))
}
