//! Searches the web. A service whose key the user added goes first. Without a key, three free ones take turns when one of
//! them has had enough: Exa, Parallel and Keenable. All of them were made for programs, so nothing here pretends to be a
//! browser. Only the search words go there, and the address of a page that the app cannot read by itself.

use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::app::Harness;
use crate::home::scope;
use crate::mcp::{answered, message_of};
use crate::models::ScriptResult;
use crate::net::{host_of, Request, Trouble};
use crate::reader::{clean, keys, public_address, Page};
use crate::rx;
use crate::text::{cap, chars, first, plain, squeeze};
use crate::web::{ACCESS, NETWORK};

pub const TAVILY: &str = "TAVILY_API_KEY";
pub const BRAVE: &str = "BRAVE_API_KEY";
/// The address of the user's own SearXNG.
pub const SEARXNG: &str = "SEARXNG_URL";

/// The same search within this time is not sent again.
const FRESH: Duration = Duration::from_secs(20 * 60);
const KEPT: usize = 60;
const MAX_HITS: usize = 20;
/// What one result may say.
const MAX_SAID: usize = 6000;
/// What read_items keeps of one page. An llm step reads many of them.
const ITEM_TOKENS: usize = 900;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Hit {
    pub title: String,
    pub url: String,
    /// ISO text, or "" when nobody says.
    pub published: String,
    /// What the service quotes from the page.
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Engine {
    Tavily,
    Brave,
    Searxng,
    Exa,
    Parallel,
    Keenable,
}

impl Engine {
    pub fn name(self) -> &'static str {
        match self {
            Engine::Tavily => "Tavily",
            Engine::Brave => "Brave",
            Engine::Searxng => "SearXNG",
            Engine::Exa => "Exa",
            Engine::Parallel => "Parallel",
            Engine::Keenable => "Keenable",
        }
    }
    /// The websites that a key of this service may go to.
    pub fn host_of_key(key: &str) -> Option<&'static str> {
        match key {
            TAVILY => Some("api.tavily.com"),
            BRAVE => Some("api.search.brave.com"),
            _ => None,
        }
    }
}

const FREE: [Engine; 3] = [Engine::Exa, Engine::Parallel, Engine::Keenable];

/// Why a service gave nothing, and how long to leave it alone.
struct Off {
    why: String,
    rest: Duration,
}

fn off(why: impl Into<String>, seconds: u64) -> Off {
    Off { why: why.into(), rest: Duration::from_secs(seconds) }
}

pub struct Found {
    pub hits: Vec<Hit>,
    pub by: &'static str,
}

impl Harness {
    fn engines(&self) -> Vec<Engine> {
        let mut out = vec![];
        if self.home.key(TAVILY).is_some() {
            out.push(Engine::Tavily);
        }
        if self.home.key(BRAVE).is_some() {
            out.push(Engine::Brave);
        }
        if self.own_searxng().is_some() {
            out.push(Engine::Searxng);
        }
        out.extend(FREE);
        out
    }

    fn own_searxng(&self) -> Option<String> {
        let url = self.connector("web")?.value(SEARXNG).trim_end_matches('/').to_string();
        crate::net::own_server(&url).then_some(url)
    }

    /// The best pages for these words. `days`: only pages that are not known to be older. An empty list is an answer, too.
    pub fn web_search(&self, query: &str, days: Option<u64>, most: usize, limit: Duration) -> Result<Found, String> {
        let query = first(&squeeze(query), 400).to_string();
        if query.is_empty() {
            return Err("there are no search words".into());
        }
        let memory = format!("{}\n{days:?}\n{}", query.to_lowercase(), most.min(MAX_HITS));
        if let Some(found) = self.searches.lock().unwrap().iter().find(|(at, k, ..)| *k == memory && at.elapsed() < FRESH).map(|(_, _, hits, by)| Found { hits: hits.clone(), by }) {
            return Ok(found);
        }
        let until = Instant::now() + limit;
        let mut why: Vec<String> = vec![];
        let mut nothing: Option<Found> = None;
        for engine in self.engines() {
            let left = until.saturating_duration_since(Instant::now());
            if left < Duration::from_secs(2) {
                why.push("there was no time left".into());
                break;
            }
            if self.resting.lock().unwrap().get(&engine).is_some_and(|t| *t > Instant::now()) {
                why.push(format!("{} is resting after a refusal", engine.name()));
                continue;
            }
            let started = Instant::now();
            let result = self.ask_engine(engine, &query, days, most.clamp(1, MAX_HITS), left.min(Duration::from_secs(15)), None);
            self.home.log("web.search", json!({"by": engine.name(), "query": query, "days": days, "ok": result.is_ok(), "found": result.as_ref().map_or(0, Vec::len),
                "ms": started.elapsed().as_millis() as u64, "error": result.as_ref().err().map(|o| &o.why)}));
            match result {
                Ok(hits) => {
                    let hits = tidy(hits, days, most, chrono::Utc::now());
                    if hits.is_empty() { // another one may know more
                        nothing.get_or_insert(Found { hits, by: engine.name() });
                        continue;
                    }
                    let mut kept = self.searches.lock().unwrap();
                    kept.retain(|(at, ..)| at.elapsed() < FRESH);
                    if kept.len() >= KEPT {
                        kept.remove(0);
                    }
                    kept.push((Instant::now(), memory, hits.clone(), engine.name()));
                    return Ok(Found { hits, by: engine.name() });
                }
                Err(o) => {
                    if !o.rest.is_zero() {
                        self.resting.lock().unwrap().insert(engine, Instant::now() + o.rest);
                    }
                    why.push(o.why);
                }
            }
        }
        nothing.ok_or_else(|| format!("{NETWORK}no search service answered ({}). A free Tavily or Brave key under Connections, Web makes this more reliable", why.join("; ")))
    }

    fn ask_engine(&self, engine: Engine, query: &str, days: Option<u64>, most: usize, limit: Duration, try_key: Option<&str>) -> Result<Vec<Hit>, Off> {
        let key = |name: &str| try_key.map(String::from).or_else(|| self.home.key(name)).unwrap_or_default();
        let since = days.map(|d| (chrono::Utc::now() - chrono::Duration::days(d.min(3650) as i64)).format("%Y-%m-%d").to_string());
        let goal = match &since {
            Some(day) => format!("Find pages about: {query}. Only what was published since {day}."),
            None => format!("Find pages about: {query}"),
        };
        match engine {
            Engine::Tavily => {
                let mut body = json!({"query": query, "max_results": most, "search_depth": "basic"});
                if let Some(day) = &since {
                    body["start_date"] = json!(day);
                }
                let v = self.engine_json(engine, Request::post("https://api.tavily.com/search", &body).header("authorization", &format!("Bearer {}", key(TAVILY))), limit)?;
                Ok(hits(&v["results"], ["title", "url", "published_date", "content"]))
            }
            Engine::Brave => {
                let mut u = url::Url::parse("https://api.search.brave.com/res/v1/web/search").expect("a right address");
                u.query_pairs_mut().append_pair("q", query).append_pair("count", &most.to_string());
                if let Some(day) = &since {
                    u.query_pairs_mut().append_pair("freshness", &format!("{day}to{}", chrono::Utc::now().format("%Y-%m-%d")));
                }
                let v = self.engine_json(engine, Request::get(u.as_str()).header("x-subscription-token", &key(BRAVE)).header("accept", "application/json"), limit)?;
                Ok(hits(&v["web"]["results"], ["title", "url", "page_age", "description"]))
            }
            Engine::Searxng => {
                let base = self.own_searxng().ok_or_else(|| off("SearXNG has no address", 0))?;
                let mut u = url::Url::parse(&format!("{base}/search")).map_err(|_| off("the address of SearXNG is not right", 600))?;
                u.query_pairs_mut().append_pair("q", query).append_pair("format", "json");
                if let Some(d) = days {
                    u.query_pairs_mut().append_pair("time_range", match d { 0..=1 => "day", 2..=7 => "week", 8..=31 => "month", _ => "year" });
                }
                let v = self.engine_json(engine, Request::get(u.as_str()), limit)?;
                Ok(hits(&v["results"], ["title", "url", "publishedDate", "content"]))
            }
            Engine::Exa => {
                let text = self.engine_tool(engine, "https://mcp.exa.ai/mcp", "web_search_exa", json!({"query": query, "objective": goal, "numResults": most}), limit)?;
                Ok(exa_hits(&text))
            }
            Engine::Parallel => {
                let text = self.engine_tool(engine, "https://search.parallel.ai/mcp", "web_search", json!({"objective": goal, "search_queries": [query], "session_id": self.search_session}), limit)?;
                let v: Value = serde_json::from_str(&text).unwrap_or_default();
                Ok(hits(&v["results"], ["title", "url", "publish_date", "excerpts"]))
            }
            Engine::Keenable => {
                let mut body = json!({"query": query, "max_results": most});
                if let Some(day) = &since {
                    body["published_after"] = json!(day);
                }
                let v = self.engine_json(engine, Request::post("https://api.keenable.ai/v1/search/public", &body).header("x-keenable-title", "bot-harness"), limit)?;
                Ok(hits(&v["results"], ["title", "url", "published_at", "snippet"]))
            }
        }
    }

    fn engine_json(&self, engine: Engine, mut r: Request, limit: Duration) -> Result<Value, Off> {
        r.timeout = limit;
        let name = engine.name();
        let answer = self.net.send(&r).map_err(|e| off(if e.kind == Trouble::Timeout { format!("{name} took too long") } else { format!("{name} did not answer") }, 60))?;
        let rest = answer.retry_after().map(|s| s.clamp(5.0, 6.0 * 3600.0) as u64);
        match answer.status {
            200..=299 => answer.json().ok_or_else(|| off(format!("{name} answered with something that is no JSON"), 300)),
            401 | 403 => Err(off(format!("{name} refused (status {})", answer.status), 1800)),
            402 | 429 | 432 | 433 => Err(off(format!("{name} has reached its limit"), rest.unwrap_or(900))),
            s => Err(off(format!("{name} answered with status {s}"), rest.unwrap_or(120))),
        }
    }

    /// One call to a service that speaks MCP and needs neither a sign-in nor a session.
    fn engine_tool(&self, engine: Engine, url: &str, tool: &str, args: Value, limit: Duration) -> Result<String, Off> {
        let name = engine.name();
        let mut r = Request::post(url, &json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}})).header("accept", "application/json, text/event-stream");
        r.timeout = limit;
        r.until = Some(answered);
        let answer = self.net.send(&r).map_err(|e| off(if e.kind == Trouble::Timeout { format!("{name} took too long") } else { format!("{name} did not answer") }, 60))?;
        let rest = answer.retry_after().map(|s| s.clamp(5.0, 6.0 * 3600.0) as u64);
        if matches!(answer.status, 402 | 429) {
            return Err(off(format!("{name} has reached its free limit"), rest.unwrap_or(1800)));
        }
        let Some(m) = message_of(&answer).filter(|_| answer.status < 400) else {
            return Err(off(format!("{name} answered with status {}", answer.status), rest.unwrap_or(if matches!(answer.status, 401 | 403) { 1800 } else { 120 })));
        };
        let text = m["result"]["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect::<Vec<_>>().join("\n");
        if !m["error"].is_null() || m["result"]["isError"] == true {
            let said = first(m["error"]["message"].as_str().unwrap_or(&text), 160).to_string();
            let spent = rx!(r"(?i)\b(?:limit|quota|429|too many)\b").is_match(&said);
            return Err(off(format!("{name} says: {said}"), if spent { 1800 } else { 120 }));
        }
        Ok(text)
    }

    /// For a PDF, or a page that needs its scripts to run: one of the free services opens it.
    pub(crate) fn read_elsewhere(&self, url: &str, limit: Duration) -> Option<Page> {
        let until = Instant::now() + limit;
        for engine in FREE {
            let left = until.saturating_duration_since(Instant::now());
            if left < Duration::from_secs(2) || self.resting.lock().unwrap().get(&engine).is_some_and(|t| *t > Instant::now()) {
                continue;
            }
            let left = left.min(Duration::from_secs(20));
            let started = Instant::now();
            let result = match engine {
                Engine::Exa => self.engine_tool(engine, "https://mcp.exa.ai/mcp", "web_fetch_exa", json!({"urls": [url], "maxCharacters": 60_000}), left).map(|t| exa_page(&t)),
                Engine::Parallel => self.engine_tool(engine, "https://search.parallel.ai/mcp", "web_fetch", json!({"urls": [url], "full_content": true, "session_id": self.search_session}), left).map(|t| {
                    let r = &serde_json::from_str::<Value>(&t).unwrap_or_default()["results"][0];
                    (plain(&r["title"]), plain(&r["publish_date"]), r["full_content"].as_str().map(String::from).unwrap_or_else(|| joined(&r["excerpts"])))
                }),
                _ => self.engine_json(engine, Request::post("https://api.keenable.ai/v1/fetch/public", &json!({"urls": [url]})).header("x-keenable-title", "bot-harness"), left)
                    .map(|v| { let r = &v["results"][0]; (plain(&r["title"]), plain(&r["published_at"]), plain(&r["content"])) }),
            };
            self.home.log("web.elsewhere", json!({"by": engine.name(), "url": crate::net::show(url), "ok": result.is_ok(), "ms": started.elapsed().as_millis() as u64, "error": result.as_ref().err().map(|o| &o.why)}));
            match result {
                Ok((title, published, text)) => {
                    let text = clean(&text);
                    if chars(&text) >= 200 {
                        return Some(Page { url: url.into(), title: squeeze(&title), published: day(&published), text: cap(&text, 200_000), links: vec![], by: engine.name().into() });
                    }
                }
                Err(o) => {
                    if !o.rest.is_zero() {
                        self.resting.lock().unwrap().insert(engine, Instant::now() + o.rest);
                    }
                }
            }
        }
        None
    }

    /// Does this key work? One search. None: the connector has no such key.
    pub(crate) fn try_search_key(&self, key: &str, value: &str) -> Result<String, String> {
        let engine = match key {
            TAVILY => Engine::Tavily,
            BRAVE => Engine::Brave,
            _ => return Err("There is no such key.".into()),
        };
        match self.ask_engine(engine, "weather in Paris", None, 3, Duration::from_secs(15), Some(value)) {
            Ok(h) => {
                self.resting.lock().unwrap().remove(&engine);
                Ok(format!("{} answered with {} results.", engine.name(), h.len()))
            }
            Err(o) if o.why.contains("refused") => Err(format!("{} answered with status 401", engine.name())),
            Err(o) => Err(format!("{}.", o.why)),
        }
    }

    // ---------- the actions of the connector "web" ----------
    pub(crate) fn web_action(&self, name: &str, args: &Map<String, Value>, data: &Map<String, Value>, limit: Duration) -> ScriptResult {
        let started = Instant::now();
        let text = |k: &str| args.get(k).map(plain).unwrap_or_default();
        let number = |k: &str| args.get(k).and_then(Value::as_u64);
        let mut logs: Vec<String> = vec![];
        let result = match name {
            "search" => self.web_search(&text("query"), number("days"), number("limit").unwrap_or(8) as usize, limit).map(|f| {
                logs.push(format!("{} found {} pages", f.by, f.hits.len()));
                items(f.hits.iter().map(|h| json!({"id": h.url, "title": h.title, "link": h.url, "source": host_of(&h.url).trim_start_matches("www."), "published": h.published, "text": h.text})).collect())
            }),
            "read" => self.read_page(&text("url"), limit).map(|p| {
                logs.push(format!("read {}, {} characters", crate::net::show(&p.url), chars(&p.text)));
                items(vec![page_item(&p, &text("find"))])
            }),
            "read_items" => Ok(self.read_items(data, &text("find"), number("limit").unwrap_or(10) as usize, limit, &mut logs)),
            "feed" => self.read_feed(&text("url"), number("limit").unwrap_or(15) as usize, limit),
            other => Err(format!("There is no action web.{other}")),
        };
        let ms = (started.elapsed().as_secs_f64() * 1e4).round() / 10.0;
        match result {
            Ok(data) => ScriptResult { ok: true, data, logs, ms, ..ScriptResult::default() },
            Err(e) => ScriptResult { error: Some(if e.starts_with(NETWORK) || e.starts_with(ACCESS) { e } else { format!("{e}.") }), logs, ms, ..ScriptResult::default() },
        }
    }

    /// Opens the link of every item and puts the text of the page next to it. A link that cannot be read, such as one that
    /// leads through a news portal, is replaced by the page that a search for the title finds.
    fn read_items(&self, data: &Map<String, Value>, find: &str, most: usize, limit: Duration, logs: &mut Vec<String>) -> Map<String, Value> {
        let rows: Vec<Value> = data.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
        let most = most.clamp(1, 30);
        let until = Instant::now() + limit.saturating_sub(Duration::from_secs(4));
        let next = std::sync::atomic::AtomicUsize::new(0);
        let out = std::sync::Mutex::new(rows.clone());
        let ids = scope();
        let (bot_id, run_id) = (ids.bot_id, ids.run_id);
        std::thread::scope(|s| {
            for _ in 0..6.min(rows.len()) {
                s.spawn(|| crate::home::with_scope(crate::home::Scope { bot_id: bot_id.clone(), run_id: run_id.clone(), ..Default::default() }, || loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some(row) = rows.get(i).filter(|_| i < most) else { return };
                    let page = self.page_of_item(row, until);
                    let mut out = out.lock().unwrap();
                    match page {
                        Ok(p) => {
                            let wanted = if find.is_empty() { plain(&row["title"]) } else { find.to_string() };
                            out[i]["text"] = crate::reader::passages(&p.text, &wanted, ITEM_TOKENS).into();
                            out[i]["read"] = true.into();
                            if out[i]["link"].as_str() != Some(p.url.as_str()) {
                                out[i]["link"] = p.url.clone().into(); // the page itself, not the way there
                            }
                            if out[i]["published"].as_str().is_none_or(str::is_empty) && !p.published.is_empty() {
                                out[i]["published"] = p.published.into();
                            }
                        }
                        Err(e) => {
                            out[i]["read"] = false.into();
                            out[i]["not_read"] = first(&e, 200).into();
                        }
                    }
                }));
            }
        });
        let out = out.into_inner().unwrap();
        logs.push(format!("read {} of {} pages", out.iter().filter(|i| i["read"] == true).count(), rows.len()));
        logs.extend(out.iter().filter_map(|i| i["not_read"].as_str()).take(5).map(String::from));
        let mut all = data.clone();
        all.insert("items".into(), out.into());
        all
    }

    fn page_of_item(&self, row: &Value, until: Instant) -> Result<Page, String> {
        let left = || until.saturating_duration_since(Instant::now());
        let link = ["link", "url", "html_url"].iter().filter_map(|k| row[k].as_str()).find(|l| l.starts_with("http")).unwrap_or("");
        let title = plain(&row["title"]);
        let portal = host_of(link) == "news.google.com"; // these links lead on only in a browser
        let mut why = "it has no link".to_string();
        if !link.is_empty() && !portal {
            if left() < Duration::from_secs(1) {
                return Err("there was no time left to read it".into());
            }
            match self.read_page(link, left().min(Duration::from_secs(15))) {
                Ok(p) => return Ok(p),
                Err(e) => why = e,
            }
        }
        if chars(&title) < 12 || left() < Duration::from_secs(3) {
            return Err(why);
        }
        let source = plain(&row["source"]);
        let found = self.web_search(format!("{title} {source}").trim(), None, 5, left())?;
        let best = same_story(&title, &found.hits).ok_or(if portal { "no page with this story was found".to_string() } else { why.clone() })?;
        match self.read_page(&best.url, left().clamp(Duration::from_secs(1), Duration::from_secs(12))) {
            Ok(p) => Ok(p),
            Err(_) if chars(&best.text) >= 300 => Ok(Page { url: best.url.clone(), title: best.title.clone(), published: best.published.clone(), text: best.text.clone(), links: vec![], by: found.by.into() }),
            Err(e) => Err(if portal { e } else { why }),
        }
    }

    /// Entries of a feed. The address of a website is enough: most of them name their feed.
    fn read_feed(&self, url: &str, most: usize, limit: Duration) -> Result<Map<String, Value>, String> {
        let until = Instant::now() + limit;
        let u = public_address(url)?;
        let get = |u: &url::Url| -> Result<crate::net::Response, String> {
            let mut r = Request::get(u.as_str()).header("accept", "application/rss+xml, application/atom+xml, application/xml, text/xml, text/html;q=0.8, */*;q=0.5");
            (r.public, r.timeout) = (true, until.saturating_duration_since(Instant::now()).clamp(Duration::from_secs(1), Duration::from_secs(20)));
            self.follow_public(u.clone(), r).map(|(_, r)| r)
        };
        let read = |r: &crate::net::Response, at: &str| parse_entries(&crate::web::decode(r), at, most);
        let first_answer = get(&u)?;
        if let Some(found) = read(&first_answer, u.as_str()) {
            return Ok(found);
        }
        let page = crate::web::decode(&first_answer);
        let doc = dom_smoothie::dom_query::Document::from(page.as_str());
        let mut tries: Vec<url::Url> = doc.select("link[rel=alternate]").iter().filter(|l| l.attr("type").is_some_and(|t| t.contains("rss") || t.contains("atom"))).filter_map(|l| u.join(&l.attr("href")?).ok()).take(2).collect();
        tries.extend(["/feed", "/rss.xml", "/feed.xml", "/atom.xml", "/index.xml"].iter().filter_map(|p| u.join(p).ok()));
        for t in tries {
            let Ok(t) = public_address(t.as_str()) else { continue };
            if until.saturating_duration_since(Instant::now()) < Duration::from_secs(1) {
                break;
            }
            if let Some(found) = get(&t).ok().filter(|r| r.status < 400).and_then(|r| read(&r, t.as_str())) {
                return Ok(found);
            }
        }
        Err(format!("{} has no feed that could be found", u.host_str().unwrap_or("")))
    }
}

fn parse_entries(text: &str, at: &str, most: usize) -> Option<Map<String, Value>> {
    let start = text.trim_start().get(..300).unwrap_or(text.trim_start()).to_lowercase();
    if start.contains("<html") || !(start.contains("<rss") || start.contains("<feed") || start.contains("<rdf") || start.starts_with("<?xml")) {
        return None;
    }
    let mut found = crate::web::parse_feed(text, at).ok().filter(|f| !f.is_empty())?;
    found.truncate(most);
    Some(items(found))
}

fn items(rows: Vec<Value>) -> Map<String, Value> {
    let count = rows.len();
    Map::from_iter([("items".to_string(), Value::from(rows)), ("count".to_string(), count.into())])
}

fn page_item(p: &Page, find: &str) -> Value {
    let text = if find.is_empty() { cap(&p.text, 12_000) } else { crate::reader::passages(&p.text, find, 3000) };
    let links: Vec<Value> = if find.is_empty() { (1..=p.links.len().min(40)).collect() } else { crate::reader::fitting_links(p, find, 15) }.into_iter().map(|n: usize| json!({"text": p.links[n - 1].0, "link": p.links[n - 1].1})).collect();
    json!({"id": p.url, "title": p.title, "link": p.url, "published": p.published, "text": text, "links": links})
}

/// The hit whose title says the same as this one, by the share of its words.
fn same_story<'h>(title: &str, hits: &'h [Hit]) -> Option<&'h Hit> {
    let wanted = keys(title);
    let share = |text: &str| {
        let has = keys(text);
        wanted.iter().filter(|w| has.contains(w)).count() as f64 / wanted.len().max(1) as f64
    };
    let best = |all: Vec<(f64, &'h Hit)>, least: f64| all.into_iter().filter(|(s, _)| *s >= least).max_by(|a, b| a.0.total_cmp(&b.0)).map(|(_, h)| h);
    // Its title, or else its first words. A page that lists many stories quotes the words as well, but its address is short.
    best(hits.iter().map(|h| (share(&h.title), h)).collect(), 0.6)
        .or_else(|| best(hits.iter().filter(|h| url::Url::parse(&h.url).is_ok_and(|u| u.path().len() > 24)).map(|h| (share(first(&h.text, 600)), h)).collect(), 0.8))
}

fn joined(v: &Value) -> String {
    match v {
        Value::Array(rows) => rows.iter().map(plain).collect::<Vec<_>>().join("\n"),
        v => plain(v),
    }
}

fn hits(rows: &Value, [title, url, published, text]: [&str; 4]) -> Vec<Hit> {
    rows.as_array().into_iter().flatten().map(|r| Hit { title: plain(&r[title]), url: plain(&r[url]), published: plain(&r[published]), text: joined(&r[text]) }).collect()
}

/// "2026-12-12T22:29:09.000Z", "2026-12-07" or "Fri, 12 Dec 2026 10:00:00 GMT" as "2026-12-12". Anything else says nothing.
fn day(text: &str) -> String {
    let text = text.trim();
    if let Some(m) = rx!(r"^\d{4}-\d{2}-\d{2}").find(text) {
        return m.as_str().into();
    }
    chrono::DateTime::parse_from_rfc2822(text).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default()
}

/// Right addresses only, each once, not older than wanted, without what a search service adds around the text.
fn tidy(all: Vec<Hit>, days: Option<u64>, most: usize, now: chrono::DateTime<chrono::Utc>) -> Vec<Hit> {
    let since = days.map(|d| (now - chrono::Duration::days(d.min(3650) as i64 + 1)).format("%Y-%m-%d").to_string());
    let mut seen = std::collections::HashSet::new();
    all.into_iter().filter_map(|h| {
        let url = public_address(&h.url).ok()?.to_string();
        let published = day(&h.published);
        let old = since.as_ref().is_some_and(|s| !published.is_empty() && published < *s);
        let same = !seen.insert(url.trim_end_matches('/').to_string());
        let title = squeeze(&crate::text::html_to_text(&h.title));
        (!old && !same).then(|| Hit { title: if title.is_empty() { host_of(&url) } else { cap(&title, 200) }, url, published, text: cap(&clean(&h.text), MAX_SAID) })
    }).take(most).collect()
}

fn exa_hits(text: &str) -> Vec<Hit> {
    rx!(r"(?:^|\n\n---\n\n)Title: ").split(text).filter(|b| b.contains("\nURL: ")).map(|b| {
        let (title, rest) = b.split_once('\n').unwrap_or((b, ""));
        let line = |k: &str| rest.lines().take(5).find_map(|l| l.strip_prefix(k)).unwrap_or("").trim().to_string();
        let said = rest.split_once("Highlights:\n").or_else(|| rest.split_once("Text: ")).map_or("", |x| x.1);
        Hit { title: title.trim().into(), url: line("URL: "), published: line("Published: "), text: said.into() }
    }).collect()
}

/// "# Title\nURL: …\nPublished: …\nAuthor: …\n\ntext"
fn exa_page(text: &str) -> (String, String, String) {
    let head: Vec<&str> = text.lines().take(6).collect();
    let line = |k: &str| head.iter().find_map(|l| l.strip_prefix(k)).unwrap_or("").to_string();
    let body = text.lines().skip_while(|l| l.starts_with("# ") || l.starts_with("URL: ") || l.starts_with("Published: ") || l.starts_with("Author: ")).collect::<Vec<_>>().join("\n");
    (head.first().map_or("", |l| l.trim_start_matches("# ")).into(), line("Published: "), body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_answer_of_exa_is_read() {
        let text = "Title: One\nURL: https://a.example.com/1\nPublished: 2026-12-12T22:29:09.000Z\nAuthor: N/A\nHighlights:\n# One\n\n---\n\nsecond part\n\n---\n\nTitle: Two\nURL: https://b.example.com/2\nPublished: N/A\nAuthor: N/A\nHighlights:\nmore";
        let found = tidy(exa_hits(text), None, 10, chrono::Utc::now());
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].title.as_str(), found[0].url.as_str(), found[0].published.as_str()), ("One", "https://a.example.com/1", "2026-12-12"));
        assert!(found[0].text.contains("second part"));
        assert_eq!((found[1].published.as_str(), found[1].text.as_str()), ("", "more"));
        assert!(exa_hits("No results found.").is_empty());
    }

    #[test]
    fn old_double_and_wrong_results_are_left_out() {
        let hit = |url: &str, published: &str| Hit { title: "t".into(), url: url.into(), published: published.into(), text: "x".into() };
        let now = chrono::DateTime::parse_from_rfc3339("2026-12-31T12:00:00Z").unwrap().to_utc();
        let found = tidy(vec![hit("https://a.com/1", "2026-12-30"), hit("https://a.com/1/", ""), hit("https://a.com/2", "2026-11-30"), hit("https://a.com/3", ""), hit("https://192.168.1.1/", "")], Some(2), 10, now);
        assert_eq!(found.iter().map(|h| h.url.as_str()).collect::<Vec<_>>(), ["https://a.com/1", "https://a.com/3"]);
    }

    #[test]
    fn the_same_story_is_found_by_its_words() {
        let hit = |title: &str| Hit { title: title.into(), ..Hit::default() };
        let hits = [hit("Ten recipes for winter"), hit("Ace Robotics launches three robots at its Bengaluru lab")];
        assert_eq!(same_story("Ace Robotics launches three new robots in Bengaluru", &hits), Some(&hits[1]));
        assert_eq!(same_story("Bank cuts its rates again", &hits), None);
    }
}
