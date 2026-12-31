//! Keys and what is known about them: which websites each may go to, whether it works, and which bots use it.
//! The values live in private/keys.env and nowhere else. data/connections.json holds the rest, without any value.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::app::Harness;
use crate::catalogue::{CUSTOM, CUSTOM_KEY};
use crate::connectors::Connector;
use crate::decide::{Decider, JEV_KEY, JEV_KEY_PAGE, LAYA_KEY, LAYA_URL};
use crate::models::{Bot, KeyTest, Need, NeedKind, Status, Step};
use crate::net::{clean_host, host_of, host_ok, Request, Trouble};
use crate::phone::{PHONE_KEY, TELEGRAM};
use crate::text::first;
use crate::wire::Why;

/// data/connections.json, one row per key.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Note {
    /// "works", "fails", "untested", or "" when there is no value.
    pub status: String,
    pub said: String,
    pub tested_at: String,
    /// Websites the user allowed for a key that a bot brought along.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
}

/// Everything about one key except its value.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Key {
    pub name: String,
    pub label: String,
    /// "llm", "engine", "phone", "connector", "mcp", "bot".
    pub kind: String,
    /// The provider, connector or server it belongs to.
    pub owner: String,
    pub hosts: Vec<String>,
    pub help: String,
    pub how: String,
    #[serde(skip)]
    pub test: Option<KeyTest>,
}

/// What a test of a key found.
#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Works(String),
    /// The key itself is wrong.
    Wrong(String),
    /// Nobody can say: no network, or no test is known.
    Unknown(String),
}

impl Verdict {
    pub fn text(&self) -> &str {
        match self {
            Verdict::Works(t) | Verdict::Wrong(t) | Verdict::Unknown(t) => t,
        }
    }
    fn word(&self) -> &'static str {
        match self {
            Verdict::Works(_) => "works",
            Verdict::Wrong(_) => "fails",
            Verdict::Unknown(_) => "untested",
        }
    }
}

impl Harness {
    pub fn notes(&self) -> BTreeMap<String, Note> {
        self.home.read_json(&self.home.data().join("connections.json")).unwrap_or_default()
    }

    pub(crate) fn note(&self, name: &str, change: impl FnOnce(&mut Note)) -> Result<(), String> {
        let _one = self.lists.lock().unwrap_or_else(|e| e.into_inner());
        let mut all = self.notes();
        change(all.entry(name.into()).or_default());
        self.home.write_json(&self.home.data().join("connections.json"), &all).map_err(|e| e.to_string())
    }

    /// Whose key is this? The app and its connectors come first, so a bot cannot rename a key to get at it.
    pub fn key_info(&self, name: &str) -> Key {
        let key = |label: &str, kind: &str, owner: &str, hosts: Vec<String>, help: &str, how: &str| Key {
            name: name.into(), label: label.into(), kind: kind.into(), owner: owner.into(), hosts, help: help.into(), how: how.into(), test: None,
        };
        let settings = self.home.settings();
        match name {
            JEV_KEY => return key("Jev", "engine", "jev", vec!["api.typesafe.ai".into()], JEV_KEY_PAGE, "Sign in at Typesafe AI, open Keys, and create one."),
            PHONE_KEY => return key("Telegram", "phone", "telegram", vec![TELEGRAM.into()], "https://t.me/BotFather", "In Telegram, write /newbot to @BotFather, choose a name, and copy the token it gives you."),
            LAYA_KEY => return key("Laya server", "engine", "laya", vec![host_of(&settings.engine.laya_url)], "", "Only when your Laya server was started with a key of its own."),
            CUSTOM_KEY => return key(settings.custom.as_ref().map_or("Your own server", |c| &c.name), "llm", CUSTOM, settings.custom.iter().map(|c| host_of(&c.url)).collect(), "", ""),
            _ => {}
        }
        for c in self.connectors() {
            if let Some(f) = c.manifest.fields.iter().find(|f| f.key == name) {
                return key(&format!("{}: {}", c.manifest.name, f.label), "connector", &c.manifest.id, crate::search::Engine::host_of_key(name).map_or_else(|| c.manifest.hosts.clone(), |h| vec![h.into()]), &f.help, &f.how);
            }
        }
        if let Some(s) = self.mcp_servers().iter().find(|s| s.key_name() == name) {
            return key(&s.name, "mcp", &s.id, vec![host_of(&s.url)], "", "Only when this server takes a fixed key instead of a sign-in.");
        }
        if let Some(p) = self.catalogue().by_key(name) {
            return key(&p.name, "llm", &p.id, vec![host_of(&p.base)], &p.key_page, "Open the page, create a key, and paste it here.");
        }
        let needs: Vec<Need> = self.home.list_bots().iter().filter_map(|b| b.plan.as_ref()).flat_map(|p| p.needs_of(NeedKind::Secret)).filter(|n| n.key == name).cloned().collect();
        let allowed = self.notes().remove(name).map(|n| n.hosts).unwrap_or_default();
        match needs.first() {
            Some(n) => Key { test: n.test.clone(), hosts: if allowed.is_empty() { n.hosts.clone() } else { allowed }, ..key(&n.label, "bot", "", vec![], &n.help, &n.why) },
            None => key(name, "bot", "", allowed, "", ""),
        }
    }

    /// The bots that stop without this key.
    pub fn bots_with_key(&self, name: &str) -> Vec<Bot> {
        let info = self.key_info(name);
        let connector = format!("{}.", info.owner);
        self.home.list_bots().into_iter().filter(|b| b.plan.as_ref().is_some_and(|p| {
            p.needs_of(NeedKind::Secret).any(|n| n.key == name)
                || info.kind == "connector" && p.actions.iter().flat_map(|a| &a.steps).any(|s| matches!(s, Step::Use(u) if u.action.starts_with(&connector)))
                || info.kind == "mcp" && p.tools.iter().any(|t| t.starts_with(&connector))
        })).collect()
    }

    /// One row for the interface.
    pub fn key_row(&self, name: &str) -> Value {
        let (info, note, set) = (self.key_info(name), self.notes().remove(name).unwrap_or_default(), self.home.key(name).is_some());
        let mut row = json!(info);
        row["set"] = set.into();
        row["status"] = if !set { "not_set" } else if note.status.is_empty() { "untested" } else { &note.status }.into();
        row["said"] = if set { note.said } else { String::new() }.into();
        row["tested_at"] = if set { note.tested_at } else { String::new() }.into();
        row["bots"] = self.bots_with_key(name).iter().map(|b| json!({"id": b.id, "name": b.name})).collect::<Vec<_>>().into();
        row
    }

    /// Does this value work? Sends one free request. Never logs the value.
    pub fn try_key(&self, name: &str, value: &str) -> Verdict {
        let info = self.key_info(name);
        let settings = self.home.settings();
        let verdict = match (info.kind.as_str(), info.owner.as_str()) {
            ("llm", id) => self.try_llm_key(id, value),
            ("engine", "jev") => match self.test_decider(&Decider::Jev { key: value.into(), model: settings.engine.jev_model }) {
                Ok(t) => Verdict::Works(t),
                Err(t) if t.contains("did not accept") => Verdict::Wrong(t),
                Err(t) => Verdict::Unknown(t),
            },
            ("engine", _) => {
                let url = if settings.engine.laya_url.is_empty() { LAYA_URL.into() } else { settings.engine.laya_url };
                match self.test_decider(&Decider::Laya { url, key: Some(value.into()) }) {
                    Ok(t) => Verdict::Works(t),
                    Err(t) => Verdict::Unknown(t),
                }
            }
            ("connector", id) => match self.test_connector(id, Some((name, value))) {
                Ok(t) => Verdict::Works(t),
                Err(t) if t.contains("status 401") || t.contains("status 403") => Verdict::Wrong(format!("{} did not accept the key.", info.hosts.first().map_or("The website", String::as_str))),
                Err(t) => Verdict::Unknown(t),
            },
            ("phone", _) => self.try_telegram(value),
            _ => self.try_by_address(&info, value),
        };
        self.home.log("key.test", json!({"key": name, "result": verdict.word(), "said": verdict.text()}));
        verdict
    }

    fn try_telegram(&self, token: &str) -> Verdict {
        if !crate::rx!(r"^\d+:[A-Za-z0-9_-]{20,}$").is_match(token) { // it becomes part of an address
            return Verdict::Wrong("That does not look like a token from @BotFather, such as 123456789:AAE…".into());
        }
        match self.net.send(&Request::get(format!("https://{TELEGRAM}/bot{token}/getMe")).seconds(15)) {
            Ok(r) if r.status == 200 => Verdict::Works(format!("Telegram accepts the token of @{}.", r.json().unwrap_or_default()["result"]["username"].as_str().unwrap_or("your bot"))),
            Ok(r) if matches!(r.status, 401 | 404) => Verdict::Wrong("Telegram did not accept the token.".into()),
            _ => Verdict::Unknown("Telegram did not answer, so the token is not tested.".into()),
        }
    }

    fn try_llm_key(&self, provider: &str, value: &str) -> Verdict {
        let Some(p) = self.catalogue().provider(provider, self.home.settings().custom.as_ref()) else { return Verdict::Unknown("The app does not know this provider.".into()) };
        if provider == "openrouter" { // its list of models is open to everybody
            let r = self.net.send(&Request::get("https://openrouter.ai/api/v1/key").header("authorization", &format!("Bearer {value}")).seconds(15));
            return match r {
                Ok(r) if r.status == 200 => Verdict::Works("OpenRouter accepts the key.".into()),
                Ok(r) if matches!(r.status, 401 | 403) => Verdict::Wrong("OpenRouter did not accept the key.".into()),
                _ => Verdict::Unknown("OpenRouter did not answer, so the key is not tested.".into()),
            };
        }
        match self.list_models(&p, Some(value)) {
            Ok(rows) => Verdict::Works(format!("{} accepts the key and offers {} models.", p.name, rows.len())),
            Err(e) if matches!(e.why, Why::Auth) => Verdict::Wrong(format!("{} did not accept the key.", p.name)),
            Err(e) if matches!(e.why, Why::Network | Why::Timeout | Why::Server | Why::RateLimit) => Verdict::Unknown(format!("{} The key is not tested.", e.message)),
            Err(e) => Verdict::Unknown(format!("{} has no list of models to test with. The first message will show whether the key works. ({})", p.name, first(&e.message, 120))),
        }
    }

    /// The harmless request that the plan of a bot names. `{key}` stands for the value.
    fn try_by_address(&self, info: &Key, value: &str) -> Verdict {
        let Some(test) = info.test.as_ref().filter(|t| t.url.starts_with("https://")) else {
            return Verdict::Unknown("Saved. No free test is known for this key, so the first run will show whether it works.".into());
        };
        let host = host_of(&test.url);
        if !host_ok(&host, &info.hosts) {
            return Verdict::Unknown(format!("Its test would go to {host}, where this key does not belong. It was not sent."));
        }
        let fill = |t: &str| t.replace("{key}", value);
        let mut r = Request::get(fill(&test.url)).seconds(15);
        r.headers = test.headers.iter().map(|(k, v)| (k.to_lowercase(), fill(v))).collect();
        match self.net.send(&r) {
            Ok(r) if (200..300).contains(&r.status) => Verdict::Works(format!("{host} accepts the key.")),
            Ok(r) if matches!(r.status, 401 | 403) => Verdict::Wrong(format!("{host} did not accept the key.")),
            Ok(r) => Verdict::Unknown(format!("{host} answered with status {}, so nobody can say yet whether the key works.", r.status)),
            Err(e) if e.kind == Trouble::Timeout => Verdict::Unknown(format!("{host} took too long to answer. The key is not tested.")),
            Err(_) => Verdict::Unknown(format!("{host} did not answer. The key is not tested.")),
        }
    }

    /// Tests first: a wrong key is not kept, and never replaces one that works.
    pub fn save_key(&self, name: &str, value: &str) -> Result<Verdict, String> {
        let value = value.trim().trim_matches(['"', '\'']).trim();
        if !crate::rx!(r"^[A-Z][A-Z0-9_]{1,79}$").is_match(name) {
            return Err("That is not the name of a key.".into());
        }
        if value.is_empty() {
            return Err("The field is empty. Paste the key first.".into());
        }
        if value.contains(['\n', '\r', '\0']) || value.len() > 8000 {
            return Err("That is more than one line. Paste only the key.".into());
        }
        let info = self.key_info(name);
        let verdict = self.try_key(name, value);
        if let Verdict::Wrong(why) = &verdict {
            return Err(format!("{why} Nothing was saved. Copy the whole key and try again."));
        }
        self.home.set_key(name, Some(value))?;
        self.note(name, |n| {
            (n.status, n.said, n.tested_at) = (verdict.word().into(), verdict.text().into(), crate::home::now());
            if info.kind == "bot" {
                n.hosts = info.hosts.clone();
            }
        })?;
        self.home.log("key.save", json!({"key": name}));
        self.after_key(&info);
        Ok(verdict)
    }

    /// A first LLM key also chooses a model. An MCP key asks for the tools.
    fn after_key(&self, info: &Key) {
        if info.kind == "llm" && self.home.settings().model.is_none() {
            let _ = self.choose_first_model(&info.owner);
        }
        if info.kind == "mcp" {
            let _ = self.refresh_mcp(&info.owner);
        }
    }

    pub fn test_key(&self, name: &str) -> Result<Verdict, String> {
        let value = self.home.key(name).ok_or("This key is not set.")?;
        let verdict = self.try_key(name, &value);
        self.note(name, |n| (n.status, n.said, n.tested_at) = (verdict.word().into(), verdict.text().into(), crate::home::now()))?;
        Ok(verdict)
    }

    pub fn remove_key(&self, name: &str) -> Result<(), String> {
        self.home.set_key(name, None)?;
        self.note(name, |n| *n = Note::default())?;
        self.home.log("key.remove", json!({"key": name}));
        Ok(())
    }

    // ---------- what a bot may do with a key ----------
    /// The websites where the user lets this key go.
    pub fn key_hosts(&self, name: &str) -> Vec<String> {
        self.key_info(name).hosts
    }

    /// Websites that a bot wants to send a saved key to, and that the user has not allowed for it.
    pub fn new_hosts(&self, need: &Need) -> Vec<String> {
        if self.home.key(&need.key).is_none() {
            return vec![];
        }
        let known = self.key_hosts(&need.key);
        need.hosts.iter().map(|h| clean_host(h)).filter(|h| !host_ok(h, &known)).collect()
    }

    /// Only for a key that a bot brought along: those of the app and its connectors stay where they belong.
    pub fn allow_hosts(&self, name: &str, hosts: &[String]) -> Result<(), String> {
        let info = self.key_info(name);
        if info.kind != "bot" {
            return Err(format!("{name} belongs to {} and may only go to {}.", info.label, info.hosts.join(", ")));
        }
        self.home.log("key.allow", json!({"key": name, "hosts": hosts}));
        self.note(name, |n| {
            let mut all = info.hosts.clone();
            all.extend(hosts.iter().filter(|h| !info.hosts.contains(h)).cloned());
            n.hosts = all;
        })
    }

    /// What still stands between a plan and its keys: (need, why), where why is "missing", "wrong" or "hosts".
    pub fn open_needs(&self, plan: &crate::models::Plan) -> Vec<(Need, &'static str)> {
        let notes = self.notes();
        plan.needs_of(NeedKind::Secret).filter_map(|n| {
            if self.home.key(&n.key).is_none() {
                return n.required.then(|| (n.clone(), "missing"));
            }
            if !self.new_hosts(n).is_empty() {
                return Some((n.clone(), "hosts"));
            }
            (notes.get(&n.key).is_some_and(|x| x.status == "fails")).then(|| (n.clone(), "wrong"))
        }).collect()
    }

    /// Bots that wait for this key and can go on now.
    pub fn bots_waiting_for(&self, name: &str) -> Vec<String> {
        self.home.list_bots().into_iter().filter(|b| b.status == Status::AwaitingAccess && b.plan.as_ref().is_some_and(|p| p.needs_of(NeedKind::Secret).any(|n| n.key == name)))
            .map(|b| b.id).collect()
    }

    /// Everything on the Connections page.
    pub fn connection_list(&self) -> Value {
        let settings = self.home.settings();
        let mut names: Vec<String> = vec![];
        let mut add = |n: String| if !names.contains(&n) { names.push(n) };
        if let Some(k) = settings.model.as_ref().and_then(|m| self.catalogue().provider(&m.provider, settings.custom.as_ref())).and_then(|p| p.key_name) {
            add(k);
        }
        add(JEV_KEY.into());
        self.home.key_names().into_iter().for_each(&mut add);
        for b in self.home.list_bots() {
            b.plan.iter().flat_map(|p| p.needs_of(NeedKind::Secret)).for_each(|n| add(n.key.clone()));
        }
        let keys: Vec<Value> = names.iter().map(|n| self.key_row(n)).collect();
        let connectors: Vec<Value> = self.connectors().iter().map(|c| self.connector_row(c)).collect();
        let servers: Vec<Value> = self.mcp_servers().iter().map(|s| {
            let mut v = json!(s);
            v["key"] = self.key_row(&s.key_name());
            v["signed_in"] = self.signed_in(&s.id).into();
            v
        }).collect();
        json!({"keys": keys, "connectors": connectors, "mcp": servers, "keys_file": self.home.keys_file()})
    }

    pub fn connector_row(&self, c: &Connector) -> Value {
        let m = &c.manifest;
        let prefix = format!("{}.", m.id);
        let bots: Vec<Value> = self.home.list_bots().iter().filter(|b| b.plan.as_ref().is_some_and(|p| p.actions.iter().flat_map(|a| &a.steps).any(|s| matches!(s, Step::Use(u) if u.action.starts_with(&prefix)))))
            .map(|b| json!({"id": b.id, "name": b.name})).collect();
        let fields: Vec<Value> = m.fields.iter().map(|f| if f.secret {
            let mut row = self.key_row(&f.key);
            row["required"] = f.required.into();
            row
        } else {
            json!({"name": f.key, "label": f.label, "how": f.how, "help": f.help, "secret": false, "value": c.value(&f.key)})
        }).collect();
        let missing = m.fields.iter().any(|f| f.required && if f.secret { self.home.key(&f.key).is_none() } else { c.value(&f.key) == "" });
        json!({"id": m.id, "name": m.name, "about": m.about, "version": m.version, "hosts": m.hosts, "actions": m.actions, "examples": m.examples, "shipped": c.shipped,
            "on": c.on, "news": c.news, "fields": fields, "missing": missing, "bots": bots})
    }
}
