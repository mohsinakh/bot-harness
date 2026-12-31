//! Connectors: a folder with connector.json (what it is, which websites and keys it needs, what it can do) and
//! connector.js (one function per action). The code runs in the same sandbox as a bot's scripts, so it reaches only the
//! websites in its manifest. Some come with the app, the user can add more. One of them, "web", is written in Rust.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::app::Harness;
use crate::check::check_file;
use crate::models::{ArgSpec, Effect, ScriptResult};
use crate::sandbox::{self, Job};
use crate::text::{head, plain};
use crate::web::{host_problem, Reach, Secret};

macro_rules! shipped {
    ($($id:literal),*) => { &[$((include_str!(concat!("../../connectors/", $id, "/connector.json")), include_str!(concat!("../../connectors/", $id, "/connector.js")))),*] };
}
const SHIPPED: &[(&str, &str)] = shipped!("hackernews", "news", "weather", "wikipedia", "exchange", "github", "papers", "stackexchange", "crypto");
/// Its actions are part of the app (search.rs), because they open any public page. No connector from outside can do that.
const WEB: &str = include_str!("../../connectors/web/connector.json");
pub const WEB_ID: &str = "web";
/// Stands for every public website.
pub const ANYWHERE: &str = "*";

fn is_shipped(id: &str) -> bool {
    id == WEB_ID || SHIPPED.iter().any(|s| shipped_id(s.0) == id)
}

/// Something the user fills in, with a link to where it is found.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Field {
    /// UPPER_CASE, starting with the id of the connector.
    pub key: String,
    pub label: String,
    /// Two or three short lines: how to get it.
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub help: String,
    #[serde(default = "yes")]
    pub secret: bool,
    #[serde(default = "yes")]
    pub required: bool,
}

fn yes() -> bool {
    true
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionSpec {
    pub name: String,
    pub about: String,
    #[serde(default)]
    pub effect: Effect,
    #[serde(default)]
    pub args: Vec<ArgSpec>,
    /// The fields of each item it returns.
    #[serde(default)]
    pub gives: String,
}

/// One harmless action that shows whether the connection works.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Trial {
    pub action: String,
    #[serde(default)]
    pub with: Map<String, Value>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub about: String,
    pub hosts: Vec<String>,
    #[serde(default)]
    pub fields: Vec<Field>,
    /// For services with a sign-in page. Not supported yet, so such a connector cannot be turned on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sign_in: Option<Value>,
    pub test: Trial,
    pub actions: Vec<ActionSpec>,
    #[serde(default)]
    pub examples: Vec<String>,
}

impl Manifest {
    pub fn action(&self, name: &str) -> Option<&ActionSpec> {
        self.actions.iter().find(|a| a.name == name)
    }
    /// What the user agrees to. An update that wants more than this asks again.
    fn wants(&self) -> Wants {
        Wants {
            hosts: self.hosts.clone(),
            keys: self.fields.iter().map(|f| f.key.clone()).collect(),
            writes: self.actions.iter().filter(|a| a.effect == Effect::Write).map(|a| a.name.clone()).collect(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Wants {
    hosts: Vec<String>,
    keys: Vec<String>,
    writes: Vec<String>,
}

/// data/connectors.json, one row per connector that the user touched.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Row {
    on: bool,
    agreed: Option<Wants>,
    /// The fields that are no secrets.
    values: Map<String, Value>,
}

#[derive(Clone, Debug)]
pub struct Connector {
    pub manifest: Manifest,
    pub source: String,
    pub shipped: bool,
    pub on: bool,
    /// What an update wants on top of what the user agreed to. It stays off until they agree.
    pub news: Vec<String>,
    values: Map<String, Value>,
}

impl Connector {
    pub fn usable(&self) -> bool {
        self.on && self.news.is_empty()
    }
    pub fn value(&self, key: &str) -> &str {
        self.values.get(key).and_then(Value::as_str).unwrap_or("")
    }
}

/// Reads and checks both files. The errors are for the author of the connector.
pub fn read(manifest: &str, source: &str) -> Result<Manifest, String> {
    let m: Manifest = serde_json::from_str(manifest).map_err(|e| format!("connector.json is not right: {e}"))?;
    let mut out: Vec<String> = vec![];
    if !crate::rx!(r"^[a-z][a-z0-9_]{1,30}$").is_match(&m.id) {
        out.push(format!("id {:?} must be short snake_case", m.id));
    }
    if m.sign_in.is_some() {
        out.push("it needs a sign-in page, which this version of the app does not have for connectors".into());
    }
    out.extend(m.hosts.iter().filter_map(|h| host_problem(h.trim_start_matches("*."))));
    let prefix = format!("{}_", m.id.to_uppercase());
    for f in &m.fields {
        if !crate::rx!(r"^[A-Z][A-Z0-9_]*$").is_match(&f.key) || !f.key.starts_with(&prefix) {
            out.push(format!("the field {} must be UPPER_CASE and start with {prefix}", f.key)); // so it cannot ask for the key of something else
        }
        if !f.help.is_empty() && !f.help.starts_with("https://") {
            out.push(format!("the help link of {} must start with https://", f.key));
        }
    }
    for a in &m.actions {
        if !crate::rx!(r"^[a-z][a-z0-9_]*$").is_match(&a.name) {
            out.push(format!("the action {:?} must be snake_case", a.name));
        }
    }
    if m.actions.is_empty() || m.hosts.is_empty() {
        out.push("it needs at least one action and one website".into());
    }
    if m.action(&m.test.action).is_none_or(|a| a.effect == Effect::Write) {
        out.push("test must name an action that only reads".into());
    }
    let names: Vec<&str> = m.actions.iter().map(|a| a.name.as_str()).collect();
    out.extend(check_file(source, "connector.js", &names, None));
    if out.is_empty() { Ok(m) } else { Err(format!("This connector cannot be used:\n- {}", out.join("\n- "))) }
}

impl Harness {
    fn connector_rows(&self) -> BTreeMap<String, Row> {
        self.home.read_json(&self.home.data().join("connectors.json")).unwrap_or_default()
    }

    fn change_connector(&self, id: &str, change: impl FnOnce(&mut Row)) -> Result<(), String> {
        let mut rows = self.connector_rows();
        change(rows.entry(id.into()).or_insert_with(|| Row { on: is_shipped(id), ..Row::default() }));
        self.home.write_json(&self.home.data().join("connectors.json"), &rows).map_err(|e| e.to_string())
    }

    /// Those that came with the app first, then the user's own by name.
    pub fn connectors(&self) -> Vec<Connector> {
        let rows = self.connector_rows();
        let mut out: Vec<Connector> = vec![];
        let mut add = |manifest: Manifest, source: String, shipped: bool| {
            let row = rows.get(&manifest.id).cloned().unwrap_or(Row { on: shipped, ..Row::default() });
            let (wants, agreed) = (manifest.wants(), row.agreed.unwrap_or_default());
            let more = |now: &[String], then: &[String], words: &str| -> Vec<String> {
                now.iter().filter(|x| !then.contains(x)).map(|x| format!("{words} {x}")).collect()
            };
            let news = if shipped || !row.on { vec![] } else {
                [more(&wants.hosts, &agreed.hosts, "reach the website"), more(&wants.keys, &agreed.keys, "use the key"), more(&wants.writes, &agreed.writes, "change things with")].concat()
            };
            out.push(Connector { manifest, source, shipped, on: row.on, news, values: row.values });
        };
        static READ: std::sync::OnceLock<Vec<Manifest>> = std::sync::OnceLock::new();
        let manifests = READ.get_or_init(|| SHIPPED.iter().map(|(m, s)| read(m, s).expect("the shipped connectors are right")).collect());
        static OWN: std::sync::OnceLock<Manifest> = std::sync::OnceLock::new();
        add(OWN.get_or_init(|| serde_json::from_str(WEB).expect("the connector web is right")).clone(), String::new(), true);
        for (manifest, (_, source)) in manifests.iter().zip(SHIPPED) {
            add(manifest.clone(), source.to_string(), true);
        }
        let mut own: Vec<(Manifest, String)> = std::fs::read_dir(self.home.data().join("connectors")).into_iter().flatten().flatten()
            .filter_map(|e| read_folder(&e.path()).ok()).collect();
        own.sort_by(|a, b| a.0.name.cmp(&b.0.name));
        own.into_iter().for_each(|(m, s)| add(m, s, false));
        out
    }

    pub fn connector(&self, id: &str) -> Option<Connector> {
        self.connectors().into_iter().find(|c| c.manifest.id == id)
    }

    /// Copies a connector into the app, turned off. An update keeps what the user agreed to and asks about the rest.
    pub fn add_connector(&self, folder: &Path) -> Result<Connector, String> {
        let (m, source) = read_folder(folder)?;
        if is_shipped(&m.id) {
            return Err(format!("The app already comes with a connector called {}.", m.id));
        }
        let taken = |f: &&Field| self.catalogue().by_key(&f.key).is_some() || self.connectors().iter().any(|c| c.manifest.id != m.id && c.manifest.fields.iter().any(|g| g.key == f.key))
            || matches!(f.key.as_str(), crate::decide::JEV_KEY | crate::decide::LAYA_KEY);
        if let Some(f) = m.fields.iter().find(taken) {
            return Err(format!("This connector asks for {}, which is the key of something else. It was not added.", f.key));
        }
        let to = self.home.data().join("connectors").join(&m.id);
        std::fs::create_dir_all(&to).map_err(|e| e.to_string())?;
        for (name, text) in [("connector.json", serde_json::to_string_pretty(&m).unwrap_or_default()), ("connector.js", source)] {
            crate::home::atomic(&to.join(name), &text, false).map_err(|e| e.to_string())?;
        }
        self.home.log("connector.add", json!({"id": m.id, "version": m.version}));
        self.connector(&m.id).ok_or_else(|| "The connector could not be read back.".into())
    }

    /// Turning it on is the user's agreement to everything it wants now.
    pub fn turn_connector(&self, id: &str, on: bool) -> Result<(), String> {
        let c = self.connector(id).ok_or("There is no such connector.")?;
        self.home.log("connector.turn", json!({"id": id, "on": on, "wants": c.manifest.wants()}));
        self.change_connector(id, |r| {
            r.on = on;
            if on {
                r.agreed = Some(c.manifest.wants());
            }
        })
    }

    pub fn set_connector_value(&self, id: &str, key: &str, value: &str) -> Result<(), String> {
        let c = self.connector(id).ok_or("There is no such connector.")?;
        if !c.manifest.fields.iter().any(|f| f.key == key && !f.secret) {
            return Err(format!("{key} is not a setting of {}.", c.manifest.name));
        }
        self.change_connector(id, |r| {
            r.values.insert(key.into(), value.trim().into());
        })
    }

    /// Only the user's own. Its folder goes to the app's trash, so nothing is lost by a wrong click.
    pub fn remove_connector(&self, id: &str) -> Result<(), String> {
        let c = self.connector(id).filter(|c| !c.shipped).ok_or("Connectors that come with the app can only be turned off.")?;
        let trash = self.home.data().join("trash");
        std::fs::create_dir_all(&trash).map_err(|e| e.to_string())?;
        std::fs::rename(self.home.data().join("connectors").join(&c.manifest.id), trash.join(format!("connector-{id}-{}", crate::home::random_hex(3)))).map_err(|e| e.to_string())?;
        let mut rows = self.connector_rows();
        rows.remove(id);
        self.home.write_json(&self.home.data().join("connectors.json"), &rows).map_err(|e| e.to_string())
    }

    /// "connector.action", only when the connector is on.
    pub fn connector_action(&self, name: &str) -> Option<(Connector, ActionSpec)> {
        let (id, action) = name.split_once('.')?;
        let c = self.connector(id).filter(Connector::usable)?;
        let a = c.manifest.action(action)?.clone();
        Some((c, a))
    }

    /// Runs one action. Arguments are checked against the manifest first.
    #[allow(clippy::too_many_arguments)]
    pub fn use_action(&self, name: &str, given: &Map<String, Value>, data: &Map<String, Value>, state: Map<String, Value>, dry_run: bool, until: Duration) -> ScriptResult {
        let fail = |error: String| ScriptResult { error: Some(error), ..ScriptResult::default() };
        let Some((c, a)) = self.connector_action(name) else {
            return fail(format!("{}the connector action {name} is not there or turned off. Look under Connections.", crate::web::ACCESS));
        };
        let args = match crate::args::complete(&a.args, given, self.today()) {
            Err(e) => return fail(format!("{name}: {e}.")),
            Ok((_, missing)) if !missing.is_empty() => return fail(format!("{name} needs: {}.", missing.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", "))),
            Ok((args, _)) => args,
        };
        if c.manifest.id == WEB_ID {
            return self.web_action(&a.name, &args, data, until);
        }
        sandbox::run(Job {
            file: format!("{}.js", c.manifest.id),
            function: a.name.clone(),
            args,
            data: data.clone(),
            settings: c.values.clone(),
            state,
            reach: self.connector_reach(&c, a.effect, dry_run, until, None),
            tools: vec![],
            call_tool: Arc::new(|_, _, _| Err("Connectors cannot use MCP tools.".into())),
            source: c.source,
        })
    }

    /// `try_key`: a value that is not saved yet.
    fn connector_reach(&self, c: &Connector, effect: Effect, dry_run: bool, until: Duration, try_key: Option<(&str, &str)>) -> Reach {
        let secrets = c.manifest.fields.iter().filter(|f| f.secret).map(|f| Secret {
            name: f.key.clone(),
            value: try_key.filter(|(k, _)| *k == f.key).map(|(_, v)| v.to_string()).or_else(|| self.home.key(&f.key)).or((!f.required).then(String::new)),
            hosts: c.manifest.hosts.clone(),
            mark: new_mark(),
        }).collect();
        Reach { net: self.net.clone(), hosts: c.manifest.hosts.clone(), secrets, folders: BTreeMap::new(), closed: self.home.dir().into(), effect, dry_run,
            deadline: Instant::now() + until, sleep: self.sleeper() }
    }

    /// The harmless action of the manifest, really run. Ok says what it found.
    pub fn test_connector(&self, id: &str, try_key: Option<(&str, &str)>) -> Result<String, String> {
        let c = self.connector(id).ok_or("There is no such connector.")?;
        let trial = c.manifest.test.clone();
        let a = c.manifest.action(&trial.action).ok_or("Its test names an action that is not there.")?.clone();
        let args = crate::args::complete(&a.args, &trial.with, self.today())?.0;
        if id == WEB_ID {
            return match try_key {
                Some((key, value)) => self.try_search_key(key, value),
                None => {
                    self.resting.lock().unwrap().clear();
                    self.web_search(&plain(&args["query"]), None, 3, Duration::from_secs(40)).map(|f| format!("{} answered with {} pages.", f.by, f.hits.len()))
                }
            };
        }
        let reach = self.connector_reach(&c, Effect::Read, false, Duration::from_secs(20), try_key);
        let r = sandbox::run(Job { file: format!("{id}.js"), function: a.name, args, data: Map::new(), settings: c.values.clone(), state: Map::new(), reach, tools: vec![],
            call_tool: Arc::new(|_, _, _| Err("not here".into())), source: c.source.clone() });
        match r.error {
            Some(e) => Err(e),
            None => Ok(format!("{} answered{}.", c.manifest.name, r.data.get("items").and_then(Value::as_array).map(|i| if i.len() == 1 { " with 1 entry".into() } else { format!(" with {} entries", i.len()) }).unwrap_or_default())),
        }
    }
}

/// Only letters and digits, so it survives every encoding on its way through a script.
pub fn new_mark() -> String {
    format!("KEY{}", crate::home::random_hex(12))
}

fn shipped_id(manifest: &str) -> String {
    serde_json::from_str::<Value>(manifest).map(|m| plain(&m["id"])).unwrap_or_default()
}

fn read_folder(folder: &Path) -> Result<(Manifest, String), String> {
    let file = |name: &str| std::fs::read_to_string(folder.join(name)).map_err(|_| format!("There is no {name} in {}.", folder.display()));
    let source = file("connector.js")?;
    Ok((read(&file("connector.json")?, &source)?, source))
}

/// One line per action, for the LLM that plans a bot.
pub fn listing(all: &[Connector]) -> String {
    all.iter().filter(|c| c.usable()).flat_map(|c| c.manifest.actions.iter().map(move |a| {
        let args: Vec<String> = a.args.iter().map(|x| {
            let options = x.options.as_ref().map(|o| format!(" ({})", o.join("|"))).unwrap_or_default();
            let default = if x.default.is_null() { String::new() } else { format!(" = {}", plain(&x.default)) };
            format!("{}{}: {}{options}{default}, {}", x.name, if x.required { "" } else { "?" }, x.kind.word(), head(&x.description, 120))
        }).collect();
        format!("- {}.{} [{}] {} args {{{}}} -> items with {}", c.manifest.id, a.name, if a.effect == Effect::Write { "write" } else { "read" }, a.about, args.join("; "), a.gives)
    })).collect::<Vec<_>>().join("\n")
}
