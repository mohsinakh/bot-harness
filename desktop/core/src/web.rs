//! What a script can reach: https on the approved hosts, feeds, and text files in the approved folders. Every check is
//! made here, outside the script. A script never holds a key: it gets a stand-in, which is swapped for the real value
//! when the request leaves, and only on the way to that key's own websites.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use url::Url;

use crate::models::Effect;
use crate::net::{clean_host, host_ok, show, Net, Request, Response, Trouble};
use crate::text::{cap, chars, html_to_text};

/// Who can fix it: the user, time, or the script's author.
pub const ACCESS: &str = "Access needed: ";
pub const NETWORK: &str = "Network problem: ";

const MAX_BYTES: usize = 5_000_000;
const REQUEST_SECONDS: u64 = 30;
const MAX_URLS: usize = 500;
const PARALLEL: usize = 16;
const RETRY: &[u16] = &[429, 500, 502, 503, 504];
const MAX_READ: u64 = 1_000_000;
const MAX_LIST: usize = 1000;

#[derive(Clone, Debug, PartialEq)]
pub enum Fault {
    /// Trying again later may work. The script may catch it and go on.
    Network(String),
    /// Everything else ends the run, even when the script catches it.
    Fatal(String),
}

impl Fault {
    pub fn text(&self) -> &str {
        match self {
            Fault::Network(t) | Fault::Fatal(t) => t,
        }
    }
    fn network(text: String) -> Fault {
        Fault::Network(format!("{NETWORK}{text}"))
    }
    fn access(text: String) -> Fault {
        Fault::Fatal(format!("{ACCESS}{text}"))
    }
}

type Done<T> = Result<T, Fault>;

fn wrong<T>(text: impl Into<String>) -> Done<T> {
    Err(Fault::Fatal(text.into()))
}

#[derive(Clone, Debug)]
pub struct Secret {
    pub name: String,
    pub value: Option<String>,
    /// The only websites it may be sent to.
    pub hosts: Vec<String>,
    /// What the script sees instead.
    pub mark: String,
}

#[derive(Clone, Debug)]
pub struct Folder {
    pub path: String,
    pub access: Effect,
}

/// What one run may touch.
pub struct Reach {
    pub net: Arc<dyn Net>,
    pub hosts: Vec<String>,
    pub secrets: Vec<Secret>,
    pub folders: BTreeMap<String, Folder>,
    /// The app's own folder, closed even inside an approved one.
    pub closed: PathBuf,
    pub effect: Effect,
    pub dry_run: bool,
    pub deadline: Instant,
    pub sleep: Box<dyn Fn(Duration) + Send + Sync>,
}

type Log<'a> = &'a mut dyn FnMut(String);

impl Reach {
    fn left(&self) -> Duration {
        self.deadline.saturating_duration_since(Instant::now())
    }

    /// Every write asks here first. False in a test run.
    pub fn may_write(&self, what: &str, log: Log) -> Done<bool> {
        if self.effect != Effect::Write {
            let verb = what.split(' ').next().unwrap_or("");
            return wrong(format!("This step is declared effect=\"read\", so it must not {verb}. Return the data; a later step with effect=\"write\" does the writing."));
        }
        if self.dry_run {
            log(format!("[test run] would {what}"));
        }
        Ok(!self.dry_run)
    }

    /// The stand-in for a key.
    pub fn secret(&self, name: &str) -> Done<String> {
        match self.secrets.iter().find(|s| s.name == name) {
            None => {
                let names: Vec<&str> = self.secrets.iter().map(|s| s.name.as_str()).collect();
                wrong(format!("The key {name:?} is not approved for this bot. Approved: {}.", or_none(&names.join(", "))))
            }
            Some(Secret { value: None, .. }) => Err(Fault::access(format!("{name} is not set. Paste it under Connections."))),
            Some(s) if s.value.as_deref() == Some("") => Ok(String::new()), // one that is not required
            Some(s) => Ok(s.mark.clone()),
        }
    }

    // ---------- web ----------
    fn check(&self, u: &Url) -> Done<()> {
        if u.scheme() != "https" || u.port().is_some() {
            return wrong(format!("{:?}: only https:// addresses on the normal port are allowed.", show(u.as_str())));
        }
        if !u.username().is_empty() || u.password().is_some() {
            return wrong("Put no user name or password into an address. Use the option auth: [user, password].");
        }
        let host = u.host_str().unwrap_or("");
        if !host_ok(host, &self.hosts) {
            return wrong(format!("The host {host:?} is not approved for this bot. Approved hosts: {}.", or_none(&self.hosts.join(", "))));
        }
        Ok(())
    }

    /// Puts the real keys in. A key on its way to a website that it does not belong to stops the run.
    fn unmask(&self, text: &str, host: &str) -> Done<String> {
        let mut out = text.to_string();
        for s in &self.secrets {
            if out.contains(&s.mark) {
                if !host_ok(host, &s.hosts) {
                    return wrong(format!("The key {} may only go to {}, not to {host}.", s.name, or_none(&s.hosts.join(", "))));
                }
                out = out.replace(&s.mark, s.value.as_deref().unwrap_or(""));
            }
        }
        Ok(out)
    }

    /// Takes the real keys out again, for a website that repeats what it was sent.
    pub fn mask(&self, text: &str) -> String {
        self.secrets.iter().filter_map(|s| Some((s.value.as_deref().filter(|v| v.len() >= 6)?, &s.mark)))
            .fold(text.to_string(), |t, (value, mark)| if t.contains(value) { t.replace(value, mark) } else { t })
    }

    /// For people: names instead of stand-ins.
    pub fn name_keys(&self, text: &str) -> String {
        self.secrets.iter().fold(text.to_string(), |t, s| if t.contains(&s.mark) { t.replace(&s.mark, &format!("[{}]", s.name)) } else { t })
    }

    fn address(&self, url: &str, params: &Value) -> Done<Url> {
        let mut u = Url::parse(url.trim()).map_err(|e| Fault::Fatal(format!("{:?} is not a valid address: {e}", show(url))))?;
        let given: Vec<(String, String)> = match params {
            Value::Object(m) => m.iter().filter(|(_, v)| !v.is_null()).flat_map(|(k, v)| match v {
                Value::Array(list) => list.iter().map(|v| (k.clone(), crate::text::plain(v))).collect(),
                v => vec![(k.clone(), crate::text::plain(v))],
            }).collect(),
            _ => vec![],
        };
        if !given.is_empty() {
            u.query_pairs_mut().extend_pairs(given);
        }
        Ok(u)
    }

    /// options: {params, headers, json, body, auth: [user, password]}
    pub fn http(&self, method: &str, url: &str, options: &Value, log: Log) -> Done<Value> {
        let u = self.address(url, &options["params"])?;
        self.check(&u)?;
        if method != "GET" {
            let body = if options["json"].is_null() { crate::text::plain(&options["body"]) } else { options["json"].to_string() };
            if !self.may_write(&format!("{method} {} to {}", cap(&body, 300), show(u.as_str())), log)? {
                return Ok(json!({"url": show(u.as_str()), "status": 200, "headers": {"content-type": "application/json"}, "text": "{}"}));
            }
        }
        let started = Instant::now();
        let r = self.fetch(method, u, options, Duration::from_secs(REQUEST_SECONDS))?;
        log(format!("{method} {} -> {}, {} bytes, {} ms", show(&r.0), r.1.status, r.1.body.len(), started.elapsed().as_millis()));
        Ok(self.view(r))
    }

    /// Several addresses at the same time. One that fails gives status 0 and the reason.
    pub fn http_many(&self, urls: &Value, options: &Value, log: Log) -> Done<Value> {
        let Some(urls) = urls.as_array() else { return wrong("ctx.http.getMany needs a list of addresses. For one address use ctx.http.get(url).") };
        if urls.len() > MAX_URLS {
            return wrong(format!("ctx.http.getMany takes at most {MAX_URLS} addresses, not {}. Take the first ones: urls.slice(0, {MAX_URLS}).", urls.len()));
        }
        if urls.is_empty() {
            return Ok(json!([]));
        }
        let started = Instant::now();
        let until = Duration::from_secs(40).min(self.left().saturating_sub(Duration::from_secs(5)));
        let next = std::sync::atomic::AtomicUsize::new(0);
        let answers = std::sync::Mutex::new(vec![Value::Null; urls.len()]);
        let fatal = std::sync::Mutex::new(None);
        std::thread::scope(|s| {
            for _ in 0..PARALLEL.min(urls.len()) {
                s.spawn(|| loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(url) = urls.get(i) else { return };
                    let left = until.saturating_sub(started.elapsed());
                    let name = crate::text::plain(url);
                    let answer = self.address(&name, &options["params"]).and_then(|u| {
                        self.check(&u)?;
                        if left < Duration::from_secs(1) {
                            return Err(Fault::network(format!("{} was not fetched: there was not enough time for all {} addresses", show(&name), urls.len())));
                        }
                        self.fetch("GET", u, options, left.min(Duration::from_secs(REQUEST_SECONDS)))
                    });
                    answers.lock().unwrap()[i] = match answer {
                        Ok(r) => self.view(r),
                        Err(e) => {
                            if matches!(e, Fault::Fatal(_)) {
                                fatal.lock().unwrap().get_or_insert(e.clone());
                            }
                            json!({"url": show(&name), "status": 0, "headers": {}, "text": "", "failure": e.text()})
                        }
                    };
                });
            }
        });
        if let Some(e) = fatal.into_inner().unwrap() {
            return Err(e);
        }
        let answers = answers.into_inner().unwrap();
        let failed: Vec<&Value> = answers.iter().filter(|a| !matches!(a["status"].as_u64(), Some(1..=399))).collect();
        log(format!("GET {} addresses, the first {} -> {} ok, {} failed, {} ms", urls.len(), show(&crate::text::plain(&urls[0])), urls.len() - failed.len(), failed.len(), started.elapsed().as_millis()));
        for a in failed.iter().take(5) {
            log(format!("failed: {}: {}", a["url"].as_str().unwrap_or(""), a["failure"].as_str().map_or_else(|| format!("status {}", a["status"]), String::from)));
        }
        if failed.len() == urls.len() {
            let a = failed[0];
            return Err(a["failure"].as_str().map_or_else(|| Fault::network(format!("{} answered with status {}", a["url"].as_str().unwrap_or(""), a["status"])), |f| Fault::Network(f.into())));
        }
        Ok(answers.into())
    }

    fn view(&self, (url, r): (String, Response)) -> Value {
        let headers: Map<String, Value> = r.headers.iter().filter(|(k, _)| k != "set-cookie").map(|(k, v)| (k.clone(), self.mask(v).into())).collect();
        json!({"url": show(&url), "status": r.status, "headers": headers, "text": self.mask(&decode(&r))})
    }

    /// Redirects are followed one by one, each checked against the approved hosts. Failures that can pass are retried.
    fn fetch(&self, method: &str, u: Url, options: &Value, limit: Duration) -> Done<(String, Response)> {
        let deadline = Instant::now() + limit.min(self.left());
        let mut attempt = 0;
        loop {
            let result = self.follow(method, u.clone(), options, deadline);
            let (again, mut wait) = match &result {
                Ok((_, r)) => (r.status == 429 || method == "GET" && RETRY.contains(&r.status), r.retry_after()),
                // A POST may have arrived before the connection broke. Only one that was never sent is safe to repeat.
                Err((Fault::Network(_), sent)) => (method == "GET" || !sent, None),
                Err(_) => (false, None),
            };
            let pause = Duration::from_secs_f64(wait.take().unwrap_or(f64::from(1u32 << attempt)).min(3600.0));
            if !again || attempt == 2 || Instant::now() + pause + Duration::from_secs(5) > deadline {
                return result.map_err(|(f, _)| f);
            }
            (self.sleep)(pause);
            attempt += 1;
        }
    }

    fn follow(&self, method: &str, mut u: Url, options: &Value, deadline: Instant) -> Result<(String, Response), (Fault, bool)> {
        let no = |f: Fault| (f, false);
        let mut headers: Vec<(String, String)> = options["headers"].as_object().into_iter().flatten().filter(|(_, v)| !v.is_null())
            .map(|(k, v)| (k.to_lowercase(), crate::text::plain(v))).collect();
        let body = if !options["json"].is_null() {
            headers.retain(|(k, _)| k != "content-type");
            headers.push(("content-type".into(), "application/json".into()));
            Some(options["json"].to_string())
        } else {
            options["body"].as_str().map(String::from)
        };
        let host = u.host_str().unwrap_or("").to_string();
        if let Some([user, password]) = options["auth"].as_array().map(Vec::as_slice) {
            let plain = |v| self.unmask(&crate::text::plain(v), &host).map_err(no);
            use base64::Engine as _;
            let pair = base64::engine::general_purpose::STANDARD.encode(format!("{}:{}", plain(user)?, plain(password)?));
            headers.push(("authorization".into(), format!("Basic {pair}")));
        }
        for (_, v) in &mut headers {
            *v = self.unmask(v, &host).map_err(no)?;
        }
        let mut body = body.map(|b| self.unmask(&b, &host)).transpose().map_err(no)?;
        let mut method = method.to_string();
        for _ in 0..6 {
            let here = u.host_str().unwrap_or("").to_string();
            let time = deadline.saturating_duration_since(Instant::now()).clamp(Duration::from_secs(1), Duration::from_secs(REQUEST_SECONDS));
            let request = Request {
                method: method.clone(), url: self.unmask(u.as_str(), &here).map_err(no)?, headers: headers.clone(),
                body: body.clone().map(String::into_bytes), timeout: time, limit: MAX_BYTES, until: None, public: false,
            };
            let r = self.net.send(&request).map_err(|e| match e.kind {
                Trouble::TooBig => no(Fault::Fatal(format!("{} is larger than {} MB.", show(u.as_str()), MAX_BYTES / 1_000_000))),
                kind => (Fault::network(format!("{here} did not answer ({})", cap(&self.mask(&e.detail), 200))), kind != Trouble::Connect),
            })?;
            let to = r.header("location").filter(|_| matches!(r.status, 301 | 302 | 303 | 307 | 308)).and_then(|l| u.join(l).ok());
            let Some(to) = to else { return Ok((u.to_string(), r)) };
            self.check(&to).map_err(no)?;
            if to.host_str() != u.host_str() {
                headers.retain(|(k, _)| matches!(k.as_str(), "accept" | "content-type" | "user-agent")); // keys stay with the host they were for
            }
            if r.status == 303 || matches!(r.status, 301 | 302) && method == "POST" {
                method = "GET".into();
                body = None;
            }
            u = to;
        }
        Err(no(Fault::Fatal(format!("{} redirects too many times.", show(u.as_str())))))
    }

    pub fn feed(&self, url: &str, limit: usize, log: Log) -> Done<Value> {
        let accept = json!({"headers": {"accept": "application/rss+xml, application/atom+xml, application/xml, text/xml, */*"}});
        let r = self.http("GET", url, &accept, log)?;
        if !matches!(r["status"].as_u64(), Some(1..=399)) {
            return Err(Fault::network(format!("the feed {} answered with status {}", r["url"].as_str().unwrap_or(""), r["status"])));
        }
        let mut items = parse_feed(r["text"].as_str().unwrap_or(""), r["url"].as_str().unwrap_or("")).map_err(Fault::Fatal)?;
        items.truncate(limit);
        Ok(items.into())
    }

    // ---------- files ----------
    /// Real paths, so neither ".." nor a link leads out of the approved folder.
    fn resolve(&self, folder: &str, path: &str) -> Done<(PathBuf, PathBuf)> {
        let Some(chosen) = self.folders.get(folder) else {
            let names: Vec<&str> = self.folders.keys().map(String::as_str).collect();
            return wrong(format!("No folder {folder:?} is approved. Approved folder keys: {}.", or_none(&names.join(", "))));
        };
        let gone = || Fault::access(format!("the folder {folder:?} ({}) does not exist or may not be opened.", if chosen.path.is_empty() { "not chosen yet" } else { &chosen.path }));
        let root = std::fs::canonicalize(&chosen.path).map_err(|_| gone())?;
        let mut full = root.clone();
        for part in Path::new(path).components() {
            match part {
                std::path::Component::Normal(p) => full.push(p),
                std::path::Component::CurDir => {}
                _ => return wrong(format!("{path:?} is outside the approved folder {folder:?}. Give a path relative to that folder.")),
            }
        }
        // The deepest part that exists decides where a link really leads.
        let mut there = full.as_path();
        while !there.exists() && std::fs::symlink_metadata(there).is_err() {
            there = there.parent().unwrap_or(&root);
        }
        let real = std::fs::canonicalize(there).map_err(|_| Fault::Fatal(format!("{path:?} is a link that leads nowhere.")))?;
        if !real.starts_with(&root) {
            return wrong(format!("{path:?} is outside the approved folder {folder:?}. Give a path relative to that folder."));
        }
        if std::fs::canonicalize(&self.closed).is_ok_and(|c| real.starts_with(c)) {
            return wrong(format!("{path:?} belongs to the app itself and is off limits."));
        }
        Ok((root, full))
    }

    pub fn list(&self, folder: &str, path: &str, log: Log) -> Done<Value> {
        let (root, full) = self.resolve(folder, path)?;
        let mut out: Vec<Value> = Vec::new();
        for e in std::fs::read_dir(&full).map_err(|e| trouble(&e, path))?.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let Ok(info) = e.metadata() else { continue };
            if name.starts_with('.') || info.is_symlink() || std::fs::canonicalize(&self.closed).is_ok_and(|c| e.path().starts_with(c)) {
                continue;
            }
            let relative = e.path().strip_prefix(&root).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
            let changed = info.modified().map(|t| chrono::DateTime::<chrono::Local>::from(t).to_rfc3339_opts(chrono::SecondsFormat::Secs, false)).unwrap_or_default();
            out.push(json!({"id": relative, "path": relative, "name": name, "is_folder": info.is_dir(), "size": info.len(), "modified": changed}));
        }
        out.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
        if out.len() > MAX_LIST {
            log(format!("files.list: {} entries, returned the {MAX_LIST} changed last", out.len()));
            out.sort_by(|a, b| b["modified"].as_str().cmp(&a["modified"].as_str()));
            out.truncate(MAX_LIST);
        }
        Ok(out.into())
    }

    pub fn read(&self, folder: &str, path: &str) -> Done<Value> {
        let (_, full) = self.resolve(folder, path)?;
        if std::fs::metadata(&full).map_err(|e| trouble(&e, path))?.len() > MAX_READ {
            return wrong(format!("{path:?} is larger than {} MB.", MAX_READ / 1_000_000));
        }
        let raw = std::fs::read(&full).map_err(|e| trouble(&e, path))?;
        if raw.contains(&0) {
            return wrong(format!("{path:?} is not a text file. ctx.files.read reads text only."));
        }
        Ok(String::from_utf8_lossy(&raw).trim_start_matches('\u{feff}').into())
    }

    pub fn write(&self, folder: &str, path: &str, text: &Value, overwrite: bool, log: Log) -> Done<Value> {
        let (root, full) = self.resolve(folder, path)?;
        if self.folders[folder].access != Effect::Write {
            return wrong(format!("The folder {folder:?} was approved for reading only."));
        }
        if full == root || full.is_dir() {
            return wrong(format!("{path:?} is a folder. Give a file name such as \"report.txt\"."));
        }
        let Some(text) = text.as_str() else { return wrong("ctx.files.write needs text. Use JSON.stringify(value) for data.") };
        if full.exists() && !overwrite {
            return wrong(format!("{path:?} already exists. Pass {{overwrite: true}} only if replacing it is what the user wants."));
        }
        let would = format!("write {} characters to {folder}/{path}", chars(text));
        if !self.may_write(&would, log)? {
            return Ok(json!({"id": path, "path": path, "dry_run": true, "would": would}));
        }
        full.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| crate::home::atomic(&full, &self.name_keys(text), false)).map_err(|e| trouble(&e, path))?;
        log(format!("wrote {folder}/{path}"));
        Ok(json!({"id": path, "path": path, "dry_run": false}))
    }
}

fn trouble(e: &std::io::Error, path: &str) -> Fault {
    match e.kind() {
        std::io::ErrorKind::NotFound => Fault::Fatal(format!("There is no file or folder {path:?}. Use the path values from ctx.files.list.")),
        std::io::ErrorKind::PermissionDenied => Fault::access(format!("the system did not allow access to {path:?}. On a Mac, allow it in System Settings > Privacy & Security > Files and Folders.")),
        _ => Fault::Fatal(format!("{path:?} could not be opened: {e}")),
    }
}

/// None: a bot may be given this folder. Otherwise a sentence for the user.
pub fn folder_problem(path: &str, app: &Path) -> Option<String> {
    let p = Path::new(path);
    let Some(real) = std::fs::canonicalize(p).ok().filter(|r| p.is_absolute() && r.is_dir()) else {
        return Some(format!("The folder {} does not exist. Give the full path of an existing folder.", if path.is_empty() { "(empty)" } else { path }));
    };
    let home = dirs::home_dir().and_then(|h| std::fs::canonicalize(h).ok());
    if home.is_some_and(|h| h.starts_with(&real)) || real.parent().is_none() || real.starts_with("/System") {
        return Some(format!("{path} is too broad: it holds your whole home folder or the system. Choose a folder inside your home folder."));
    }
    if std::fs::canonicalize(app).is_ok_and(|a| real.starts_with(&a)) {
        return Some(format!("{path} belongs to this app itself. Choose another folder."));
    }
    None
}

fn or_none(text: &str) -> &str {
    if text.is_empty() { "none" } else { text }
}

/// Text in the character set the server names. Unknown ones are read as UTF-8, Latin-1 is common enough to be handled.
pub(crate) fn decode(r: &Response) -> String {
    let kind = r.header("content-type").unwrap_or("").to_lowercase();
    if kind.contains("iso-8859-1") || kind.contains("windows-1252") {
        if std::str::from_utf8(&r.body).is_err() {
            return r.body.iter().map(|b| *b as char).collect();
        }
    }
    r.text()
}

// ---------- RSS and Atom ----------
pub fn parse_feed(xml: &str, url: &str) -> Result<Vec<Value>, String> {
    use quick_xml::events::Event;
    let bad = |e: String| format!("{url} is not an RSS or Atom feed ({e}). Use the address of the feed, not of the web page.");
    if xml.contains("<!ENTITY") {
        return Err(format!("{url} defines XML entities, which feeds do not need. It was not read."));
    }
    let mut reader = quick_xml::Reader::from_str(xml.trim());
    reader.config_mut().check_end_names = false;
    let mut items: Vec<Value> = Vec::new();
    let mut texts: Option<BTreeMap<String, String>> = None; // the open item
    let (mut link, mut field, mut depth, mut seen) = (String::new(), None::<String>, 0usize, false);
    let local = |name: &[u8]| String::from_utf8_lossy(name.rsplit(|b| *b == b':').next().unwrap_or(name)).into_owned();
    loop {
        let event = reader.read_event().map_err(|e| bad(e.to_string()))?;
        let (start, empty) = match &event {
            Event::Start(s) => (Some(s), false),
            Event::Empty(s) => (Some(s), true),
            _ => (None, false),
        };
        if let Some(s) = start {
            seen = true;
            let name = local(s.name().as_ref());
            if texts.is_none() {
                if matches!(name.as_str(), "item" | "entry") && !empty {
                    (texts, link, depth) = (Some(BTreeMap::new()), String::new(), 0);
                }
                continue;
            }
            if depth == 0 {
                let attribute = |k: &str| s.attributes().flatten().find(|a| a.key.as_ref() == k.as_bytes()).map(|a| crate::text::unescape(&String::from_utf8_lossy(&a.value)));
                if name == "link" && link.is_empty() && attribute("rel").is_none_or(|r| r == "alternate") {
                    link = attribute("href").unwrap_or_default().trim().to_string();
                }
                let known = texts.as_ref().is_some_and(|t| t.contains_key(&name));
                field = (!known && !empty).then_some(name);
            }
            depth += usize::from(!empty);
            continue;
        }
        let mut add = |text: String| {
            if let (Some(t), Some(f)) = (texts.as_mut(), field.as_ref()) {
                t.entry(f.clone()).or_default().push_str(&text);
            }
        };
        match event {
            Event::Text(t) => add(String::from_utf8_lossy(&t).into_owned()),
            Event::CData(t) => add(String::from_utf8_lossy(&t).into_owned()),
            Event::GeneralRef(r) => add(crate::text::unescape(&format!("&{};", String::from_utf8_lossy(&r)))),
            Event::End(_) if texts.is_some() => {
                if depth == 0 {
                    let t = texts.take().unwrap_or_default();
                    let item = feed_item(&t, &link);
                    if item["id"] != "" && !items.iter().any(|i| i["id"] == item["id"]) {
                        items.push(item);
                    }
                } else {
                    depth -= 1;
                    if depth == 0 {
                        field = None;
                    }
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if !seen { Err(bad("there is no XML in it".into())) } else { Ok(items) }
}

fn feed_item(t: &BTreeMap<String, String>, link: &str) -> Value {
    let get = |names: &[&str]| names.iter().filter_map(|n| t.get(*n)).map(|v| v.trim()).find(|v| !v.is_empty()).unwrap_or("").to_string();
    let link = if link.is_empty() { get(&["link"]) } else { link.to_string() };
    let title = html_to_text(&get(&["title"]));
    let id = [get(&["guid"]), get(&["id"]), link.clone(), title.clone()].into_iter().find(|v| !v.is_empty()).unwrap_or_default();
    json!({"id": id, "title": title, "link": link, "published": iso(&get(&["pubDate", "published", "updated", "date"])),
        "summary": cap(&html_to_text(&get(&["description", "summary", "encoded", "content"])), 1000)})
}

fn iso(when: &str) -> String {
    let at = chrono::DateTime::parse_from_rfc3339(when).or_else(|_| chrono::DateTime::parse_from_rfc2822(when)).ok()
        .map(|d| d.with_timezone(&chrono::Local))
        .or_else(|| chrono::NaiveDateTime::parse_from_str(when, "%Y-%m-%dT%H:%M:%S").ok().map(|d| d.and_utc().with_timezone(&chrono::Local)))
        .or_else(|| when.get(..10).and_then(|d| d.parse::<chrono::NaiveDate>().ok()).filter(|_| when.len() == 10).and_then(|d| d.and_hms_opt(0, 0, 0)).map(|d| d.and_utc().with_timezone(&chrono::Local)));
    at.map(|d| d.to_rfc3339_opts(chrono::SecondsFormat::Secs, false)).unwrap_or_default()
}

/// Host names that are never approved: this computer and the local network.
pub fn host_problem(host: &str) -> Option<String> {
    let name = clean_host(host);
    if name.parse::<std::net::IpAddr>().is_ok() || host.contains("::") {
        return Some(format!("{host} is an IP address; use the public host name of the service"));
    }
    if name == "localhost" || ["local", "localhost", "internal", "lan", "home", "arpa"].iter().any(|e| name.ends_with(&format!(".{e}"))) {
        return Some(format!("{host} is on the local network, which scripts cannot reach"));
    }
    if !crate::rx!(r"^(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+[a-z][a-z0-9-]*[a-z0-9]$").is_match(&name) {
        return Some(format!("{host:?} is not a host name such as api.github.com"));
    }
    None
}
