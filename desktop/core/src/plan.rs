//! What the LLM fills in while a bot is set up, and everything about a plan that code can settle or check by itself.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use chrono::NaiveDate;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::app::Harness;
use crate::args;
use crate::engine::references;
use crate::llm::Shape;
use crate::models::{Action, ArgSpec, ArgType, Effect, Need, NeedKind, Plan, RouteExample, RouterSpec, Schedule, Step, LLM_ANSWER};
use crate::net::{clean_host, host_of, host_ok};
use crate::rx;
use crate::text::{head, plain, squeeze, upper_first};
use crate::web::{folder_problem, host_problem};

pub const NAME: &str = r"^[a-z][a-z0-9_]*$";
/// Below this an option gets a few fixed examples on top, so that it can be chosen at all.
const MIN_EXAMPLES: usize = 4;

// ---------- what the LLM fills in ----------
#[derive(Clone, Debug, Deserialize)]
pub struct Scope {
    pub verdict: String,
    pub summary: String,
    /// For the list of bots. Used only when the user gave none.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub question: String,
    #[serde(default)]
    pub closest: String,
    #[serde(default)]
    pub assumptions: Vec<String>,
}

impl Shape for Scope {
    fn schema() -> Value {
        json!({"type": "object", "required": ["verdict", "summary"], "properties": {
            "verdict": {"enum": ["clear", "question", "unsupported"]},
            "name": {"type": "string"},
            "summary": {"type": "string", "minLength": 1, "description": "one or two plain sentences to the user"},
            "question": {"type": "string", "description": "only for verdict question"},
            "closest": {"type": "string", "description": "only for verdict unsupported"},
            "assumptions": {"type": "array", "items": {"type": "string"}}}})
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(try_from = "Value")]
pub struct Draft {
    pub plan: Plan,
    /// Action name to argument values for the test run.
    pub test_args: BTreeMap<String, Map<String, Value>>,
}

impl TryFrom<Value> for Draft {
    type Error = String;
    fn try_from(mut v: Value) -> Result<Draft, String> {
        let test_args = v.as_object_mut().and_then(|m| m.shift_remove("test_args")).filter(|t| !t.is_null()).map(serde_json::from_value).transpose().map_err(|e| format!("test_args: {e}"))?.unwrap_or_default();
        Ok(Draft { plan: serde_json::from_value(v).map_err(|e| e.to_string())?, test_args })
    }
}

impl Draft {
    pub fn json(&self) -> Value {
        let mut v = json!(self.plan);
        v["test_args"] = json!(self.test_args);
        v
    }
}

/// Harmless slips are corrected here instead of costing another call.
fn tidy(v: Value) -> Value {
    let Value::Object(m) = v else { return v };
    let mut d: Map<String, Value> = m.into_iter().filter(|(_, v)| !v.is_null()).collect();
    let clean = |v: &mut Value| if let Some(list) = v.as_array_mut() {
        *v = list.iter().map(|h| host_text(&plain(h))).collect::<Vec<_>>().into();
    };
    d.get_mut("hosts").map(clean);
    for need in d.get_mut("needs").and_then(Value::as_array_mut).into_iter().flatten().filter_map(Value::as_object_mut) {
        need.retain(|k, v| k == "value" || !v.is_null());
        need.get_mut("hosts").map(clean);
        if need.get("kind") == Some(&json!("secret")) {
            need.insert("value".into(), Value::Null);
        } else {
            need.retain(|k, _| !matches!(k.as_str(), "hosts" | "help" | "test"));
        }
        if need.get("access").is_some_and(|a| a == "") {
            need.shift_remove("access");
        }
    }
    for step in d.get_mut("actions").and_then(Value::as_array_mut).into_iter().flatten().filter_map(|a| a["steps"].as_array_mut()).flatten().filter_map(Value::as_object_mut) {
        if !step.contains_key("kind") {
            let kind = if step.contains_key("file") { "script" } else if step.contains_key("action") { "use" } else if step.contains_key("task") { "research" } else { "llm" };
            step.insert("kind".into(), kind.into());
        }
        let known: &[&str] = match step["kind"].as_str() {
            Some("script") => &["kind", "file", "purpose", "effect", "only_ok"],
            Some("use") => &["kind", "action", "with", "effect", "only_ok"],
            Some("research") => &["kind", "task"],
            _ => &["kind", "instructions", "output_fields"],
        };
        step.retain(|k, v| known.contains(&k.as_str()) && !v.is_null());
        if let Some(f) = step.get("file").and_then(Value::as_str) {
            let name = f.trim_end_matches(".js").trim_end_matches(".py");
            step.insert("file".into(), format!("{name}.js").into());
        }
    }
    d.into()
}

fn host_text(h: &str) -> String {
    let h = h.trim().to_lowercase();
    h.trim_start_matches("https://").trim_start_matches("http://").split('/').next().unwrap_or("").to_string()
}

fn plan_schema() -> (Value, Value) {
    let text = |about: &str| json!({"type": "string", "description": about});
    let texts = json!({"type": "array", "items": {"type": "string"}});
    let effect = json!({"enum": ["read", "write"]});
    let defs = json!({
        "Test": {"type": "object", "required": ["url"], "properties": {"url": text("https, {key} where the key goes"), "headers": {"type": "object", "additionalProperties": {"type": "string"}}}},
        "Need": {"type": "object", "required": ["key", "kind", "label"], "properties": {
            "key": text("UPPER_CASE for a secret, else snake_case"), "kind": {"enum": ["secret", "setting", "folder"]}, "label": {"type": "string"}, "why": {"type": "string"},
            "required": {"type": "boolean"}, "access": effect, "value": {"description": "null for a secret"},
            "hosts": texts, "help": {"type": "string"}, "test": {"anyOf": [{"$ref": "#/$defs/Test"}, {"type": "null"}]}}},
        "Arg": {"type": "object", "required": ["name", "description"], "properties": {
            "name": {"type": "string", "pattern": NAME}, "type": {"enum": ["string", "integer", "number", "boolean", "date"]}, "description": {"type": "string"},
            "required": {"type": "boolean"}, "default": {}, "enum": texts}},
        "UseStep": {"type": "object", "required": ["kind", "action"], "properties": {"kind": {"const": "use"}, "action": text("connector.action"),
            "with": {"type": "object", "additionalProperties": {}}, "effect": effect, "only_ok": {"type": "boolean"}}},
        "ScriptStep": {"type": "object", "required": ["kind", "file", "purpose", "effect"], "properties": {"kind": {"const": "script"}, "file": {"type": "string", "pattern": r"^[a-z][a-z0-9_]*\.js$"},
            "purpose": text("exactly what the file must do and return"), "effect": effect, "only_ok": {"type": "boolean"}}},
        "LlmStep": {"type": "object", "required": ["kind", "instructions", "output_fields"], "properties": {"kind": {"const": "llm"}, "instructions": {"type": "string", "minLength": 1},
            "output_fields": {"type": "object", "additionalProperties": {"type": "string"}, "description": "field name to what it holds"}}},
        "ResearchStep": {"type": "object", "required": ["kind", "task"], "properties": {"kind": {"const": "research"}, "task": text("what to find out and report")}},
        "Action": {"type": "object", "required": ["name", "description", "steps"], "properties": {"name": {"type": "string", "pattern": NAME}, "description": {"type": "string", "minLength": 1},
            "args": {"type": "array", "items": {"$ref": "#/$defs/Arg"}},
            "steps": {"type": "array", "minItems": 1, "items": {"anyOf": [{"$ref": "#/$defs/UseStep"}, {"$ref": "#/$defs/ScriptStep"}, {"$ref": "#/$defs/LlmStep"}, {"$ref": "#/$defs/ResearchStep"}]}}}},
        "Schedule": {"type": "object", "required": ["action"], "properties": {"action": {"type": "string"}, "every_minutes": {"type": "integer"}, "daily_at": text("HH:MM"),
            "on_days": {"type": "array", "items": {"enum": crate::models::DAYS}, "description": "with daily_at, only on these days"},
            "args": {"type": "object", "additionalProperties": {}}, "enabled": {"type": "boolean"}}},
    });
    let list = |of: &str| json!({"type": "array", "items": {"$ref": format!("#/$defs/{of}")}});
    let plan = json!({"type": "object", "required": ["summary", "actions"], "properties": {
        "summary": {"type": "string", "minLength": 1}, "needs": list("Need"), "hosts": texts, "tools": texts, "actions": list("Action"), "schedules": list("Schedule"), "assumptions": texts,
        "test_args": {"type": "object", "additionalProperties": {"type": "object", "additionalProperties": {}}, "description": "action name to argument values for the test run"}}});
    (defs, plan)
}

impl Shape for Draft {
    fn schema() -> Value {
        let (defs, mut plan) = plan_schema();
        plan["$defs"] = defs;
        plan
    }
    fn tidy(value: Value) -> Value {
        tidy(value)
    }
    fn problem(&self) -> Option<String> {
        self.plan.problem()
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Revision {
    pub reply: String,
    #[serde(default)]
    pub plan: Option<Draft>,
}

impl Shape for Revision {
    fn schema() -> Value {
        let (mut defs, plan) = plan_schema();
        defs["Plan"] = plan;
        json!({"$defs": defs, "type": "object", "required": ["reply"], "properties": {
            "reply": {"type": "string", "minLength": 1, "description": "one to three sentences to the user"},
            "plan": {"anyOf": [{"$ref": "#/$defs/Plan"}, {"type": "null"}], "description": "the complete changed plan, or null if nothing changes"}}})
    }
    fn tidy(mut value: Value) -> Value {
        if value["plan"].is_object() {
            value["plan"] = tidy(value["plan"].take());
        }
        value
    }
    fn problem(&self) -> Option<String> {
        self.plan.as_ref()?.plan.problem()
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct Doubt {
    #[serde(default)]
    pub file: String,
    pub problem: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Verdict {
    pub ok: bool,
    #[serde(default)]
    pub problems: Vec<Doubt>,
}

impl Shape for Verdict {
    fn schema() -> Value {
        json!({"type": "object", "required": ["ok", "problems"], "properties": {"ok": {"type": "boolean"}, "problems": {"type": "array", "items": {
            "type": "object", "required": ["file", "problem"], "properties": {"file": {"type": "string", "description": "the script that has to change"}, "problem": {"type": "string"}}}}}})
    }
}

/// Groups make the LLM write every form of message. For the training they are one list per option.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct Lessons {
    #[serde(default)]
    pub instructions: String,
    #[serde(default)]
    pub descriptions: BTreeMap<String, String>,
    #[serde(default)]
    pub examples: BTreeMap<String, Vec<String>>,
}

impl Shape for Lessons {
    fn schema() -> Value {
        let texts = json!({"type": "array", "items": {"type": "string"}});
        json!({"type": "object", "required": ["descriptions", "examples"], "properties": {
            "instructions": {"type": "string"},
            "descriptions": {"type": "object", "additionalProperties": {"type": "string"}, "description": "option name to description"},
            "examples": {"type": "object", "description": "option name to group name to example messages", "additionalProperties": {"anyOf": [{"type": "object", "additionalProperties": texts}, texts]}}}})
    }
    /// serde reads what is left after this: one flat list per option. (schema::problems sees the groups.)
    fn tidy(value: Value) -> Value {
        value
    }
}

impl Lessons {
    /// The second round holds only examples.
    pub fn more_schema() -> Value {
        let mut schema = Lessons::schema();
        schema["required"] = json!(["examples"]);
        if let Some(p) = schema["properties"].as_object_mut() {
            p.retain(|k, _| k == "examples");
        }
        schema
    }
    pub fn read(mut v: Value) -> Lessons {
        for rows in v["examples"].as_object_mut().into_iter().flat_map(|m| m.values_mut()) {
            if let Some(groups) = rows.as_object() {
                *rows = groups.values().filter_map(Value::as_array).flatten().cloned().collect::<Vec<_>>().into();
            }
        }
        serde_json::from_value(v).unwrap_or_default()
    }
}

// ---------- reading the user's words without an LLM ----------
const WEAK_YES: &str = "it that do please thanks thank you hai kar looks k";
const YES: &str = "yes y yep yeah yup ok okay sure go ahead confirm confirmed good great fine perfect lgtm works build start proceed haan haa han ji theek thik karo si oui ja 👍 ✅";
const DONE: &str = "done added pasted saved finished ready i have i've them the keys key filled ho gaya hogaya";
const RETRY: &str = "retry try again once more";

fn said_only(text: &str, words: &[&str]) -> bool {
    let low = text.to_lowercase();
    let said: Vec<&str> = rx!(r"[^\W_]+(?:'\w+)?|👍|✅").find_iter(&low).map(|m| m.as_str()).collect();
    !text.contains('?') && (1..=6).contains(&said.len()) && said.iter().all(|s| words.iter().any(|w| w.split(' ').any(|w| w == *s)))
}

/// A clear yes and nothing else. Anything more is a change request.
pub fn is_yes(text: &str) -> bool {
    let low = text.to_lowercase();
    let said: BTreeSet<&str> = rx!(r"[^\W_]+|👍|✅").find_iter(&low).map(|m| m.as_str()).collect();
    said_only(text, &[YES, WEAK_YES]) && (said.iter().any(|s| !WEAK_YES.split(' ').any(|w| w == *s)) || said.contains("do") && (said.contains("it") || said.contains("kar")))
}
pub fn is_done(text: &str) -> bool {
    said_only(text, &[DONE, YES, WEAK_YES])
}
pub fn is_retry(text: &str) -> bool {
    said_only(text, &[RETRY])
}

/// A password or key pasted into the chat. A wrong alarm is cheap, a leaked key is not.
pub fn looks_like_secret(text: &str) -> bool {
    let known = rx!(r"\b(?:sk|pk|rk|ghp|gho|ghs|github_pat|glpat|xox[abeprs]|hf|ntn|gsk)[-_][A-Za-z0-9_\-]{16,}|\bAKIA[A-Z0-9]{16}|\bAIza[\w\-]{30,}|\beyJ[\w\-]{10,}\.[\w\-]{10,}|-----BEGIN [A-Z ]*PRIVATE KEY");
    if known.is_match(text) {
        return true;
    }
    // "password: hunter22" or "my password is hunter22x"
    for m in rx!(r"(?i)(?:password|passwd|passcode|api[ _-]?key|token|secret)\w*\s*(?:([=:])\s*|\bis\s+)").captures_iter(text) {
        let after: String = text[m.get(0).map_or(0, |m| m.end())..].chars().take_while(|c| !c.is_whitespace()).collect();
        let long = after.chars().count() >= 6;
        if long && (m.get(1).is_some() || after.chars().any(|c| c.is_ascii_digit()) && after.chars().any(|c| c.is_ascii_alphabetic())) {
            return true;
        }
    }
    let named = rx!(r"(?i)\b(?:password|passcode|pass|key|token|secret)\b").is_match(text);
    let words: Vec<&str> = text.split_whitespace().collect();
    // Google shows an app password as four groups of four letters.
    let app = rx!(r"(?:^|[^a-z])([a-z]{4}) ([a-z]{4}) ([a-z]{4}) ([a-z]{4})(?:[^a-z]|$)").captures(text);
    if app.is_some_and(|m| named || (1..5).any(|i| !m[i].contains(['a', 'e', 'i', 'o', 'u', 'y']))) {
        return true;
    }
    if words.len() == 1 && words[0].len() == 16 && words[0].bytes().all(|b| b.is_ascii_lowercase()) {
        return true;
    }
    words.iter().filter(|w| !(w.contains("://") || w.contains('@') || w.starts_with(['/', '~'])) && (named || words.len() == 1)).any(|w| {
        rx!(r"[A-Za-z0-9]{20,}").find_iter(w).any(|r| r.as_str().bytes().filter(u8::is_ascii_digit).count() >= 3 && r.as_str().bytes().filter(u8::is_ascii_alphabetic).count() >= 4)
    })
}

/// The absolute path of a folder that a bot may use, or why not.
pub fn check_folder(text: &str, app: &std::path::Path) -> Result<String, String> {
    let home = dirs::home_dir().unwrap_or_default();
    let path = match text.trim().strip_prefix('~') {
        Some(rest) => home.join(rest.trim_start_matches(['/', '\\'])),
        None => text.trim().into(),
    };
    if !path.is_absolute() {
        return Err(format!("“{text}” is not a full path. Write it like ~/Documents/notes"));
    }
    if let Some(why) = folder_problem(&path.to_string_lossy(), app) {
        return Err(why);
    }
    let real = std::fs::canonicalize(&path).map_err(|_| format!("The system does not let the app open {}", path.display()))?;
    let home = std::fs::canonicalize(home).unwrap_or_default();
    if let Some(top) = real.strip_prefix(&home).ok().and_then(|p| p.components().next()).map(|c| c.as_os_str().to_string_lossy().into_owned()) {
        if top.starts_with('.') || matches!(top.as_str(), "Library" | "AppData" | "snap") {
            return Err(format!("~/{top} holds private settings and keys, so a bot may not use it."));
        }
    }
    let shown = real.to_string_lossy();
    Ok(shown.strip_prefix(r"\\?\").unwrap_or(&shown).to_string()) // Windows' long form of a path
}

// ---------- settling what needs no judgement ----------
/// The decision model compares a message with this text, and nobody types "at 08:00" when asking for the news.
pub fn without_timing(description: &str) -> String {
    let cut = timing().replace_all(description, " ");
    let text = rx!(r"\s+([,.])").replace_all(&squeeze(&cut), "$1").trim_start_matches([' ', ',', '.']).to_string();
    if text.trim_matches([' ', ',', '.']).is_empty() { description.into() } else { upper_first(&text) }
}

fn timing() -> &'static regex::Regex {
    rx!(r"(?i)\b(?:every|each)\s+(?:\d+\s+)?(?:day|morning|noon|afternoon|evening|night|week|hour|minute)s?\b(?:\s+at\s+\d{1,2}(?::\d\d)?\s*(?:am|pm)?\b)?|\b(?:daily\s+)?at\s+\d{1,2}(?::\d\d|\s*(?:am|pm))(?:\s*(?:am|pm))?\b|\bdaily\b|\bautomatically\b|\bon a schedule\b")
}

/// A topic the user never mentioned is a guess. Without it the bot asks, and a schedule keeps the value.
fn ask_instead_of_guessing(d: &mut Draft, said: &str) {
    let said = said.to_lowercase();
    for a in &mut d.plan.actions {
        let mut texts: Vec<&mut ArgSpec> = a.args.iter_mut().filter(|x| x.kind == ArgType::String && x.options.is_none()).collect();
        let [x] = texts.as_mut_slice() else { continue };
        let guess = plain(&x.default).trim().to_string();
        if x.default.is_null() || guess.is_empty() || matches!(guess.to_lowercase().as_str(), "all" | "any" | "*") || said.contains(&guess.to_lowercase()) {
            continue;
        }
        (x.default, x.required) = (Value::Null, true);
        d.test_args.entry(a.name.clone()).or_default().entry(x.name.clone()).or_insert_with(|| guess.clone().into());
        for s in d.plan.schedules.iter_mut().filter(|s| s.action == a.name) {
            s.args.entry(x.name.clone()).or_insert_with(|| guess.clone().into());
        }
    }
}

/// Worth one more try, but no reason to give up: the user may have asked in words this list does not know.
pub fn unasked_files(plan: &Plan, said: &str) -> Option<String> {
    let folders: Vec<&str> = plan.needs_of(NeedKind::Folder).filter(|n| n.access == Effect::Write).map(|n| n.key.as_str()).collect();
    let words = rx!(r"(?i)\b(?:files?|folders?|director(?:y|ies)|sav(?:e|es|ed|ing)|store|export|write down|notes?|log|downloads?|documents?|desktop|txt|csv|md|markdown|datei(?:en)?|ordner|archivos?|carpeta|fichiers?|dossier)\b|~/|/Users/|[A-Z]:\\");
    (!folders.is_empty() && !words.is_match(said)).then(|| format!("the plan writes files into {}, but the REQUEST does not seem to ask for a file. Results always appear in the chat. \
        Remove the folder and the step that writes files, unless the user really wants a file", folders.join(", ")))
}

/// An address the user sees and confirms on the card is an approved host. Scripts can only use https.
fn approve_setting_hosts(plan: &mut Plan) {
    let mut more: Vec<String> = vec![];
    for n in plan.needs.iter_mut().filter(|n| n.kind == NeedKind::Setting) {
        if let Value::String(s) = &n.value {
            n.value = rx!(r"^\s*http://").replace(s, "https://").into_owned().into();
        }
        let values: Vec<&Value> = match &n.value {
            Value::Array(rows) => rows.iter().collect(),
            v => vec![v],
        };
        more.extend(values.iter().filter_map(|v| v.as_str()).filter(|v| v.trim().starts_with("https://")).map(|v| host_of(v.trim())).filter(|h| host_problem(h).is_none()));
    }
    for h in more {
        if !plan.hosts.contains(&h) {
            plan.hosts.push(h);
        }
    }
}

impl Harness {
    /// Settles in code what needs no judgement. `said`: everything the user wrote about this bot. `new`: not a change of a plan
    /// that the user has already seen.
    pub fn complete_plan(&self, d: &mut Draft, said: &str, note: Option<String>, new: bool) {
        ask_instead_of_guessing(d, said);
        // A folder is named by its key. Plans like to call it a setting, and then no script that follows them works.
        let folders: Vec<String> = d.plan.needs_of(NeedKind::Folder).map(|n| n.key.clone()).collect();
        // Keeping a list in ctx.state changes nothing outside the bot. Called a write step all the same, the script would be sent back until it writes to something made up.
        let nowhere = d.plan.hosts.is_empty() && d.plan.tools.is_empty() && !d.plan.needs_of(NeedKind::Folder).any(|n| n.access == Effect::Write);
        for step in d.plan.actions.iter_mut().flat_map(|a| &mut a.steps) {
            if let Step::Script(s) = step {
                if nowhere && !["ctx.files", "ctx.http", "ctx.mcp"].iter().any(|w| s.purpose.contains(w)) {
                    s.effect = Effect::Read;
                }
                for key in &folders {
                    for wrong in [format!("ctx.settings.{key}"), format!("$settings.{key}"), format!("settings.{key}")] {
                        s.purpose = s.purpose.replace(&wrong, key);
                    }
                }
            }
        }
        let connectors = self.connectors();
        let mut wanted: Vec<Need> = vec![];
        for a in &mut d.plan.actions {
            a.description = without_timing(&a.description);
            let mut judged = false;
            for s in &mut a.steps {
                match s { // nothing the LLM rejected may ever be written
                    Step::Llm(_) => judged = true,
                    Step::Research(_) => {}
                    Step::Script(s) => s.only_ok = judged && (s.only_ok || s.effect == Effect::Write),
                    Step::Use(s) => {
                        let c = s.action.split_once('.').and_then(|(id, name)| Some((connectors.iter().find(|c| c.manifest.id == id && c.usable())?, name)));
                        if let Some((c, action)) = c.and_then(|(c, name)| Some((c, c.manifest.action(name)?))) {
                            s.effect = action.effect; // the connector knows, the plan cannot say otherwise
                            wanted.extend(c.manifest.fields.iter().filter(|f| f.secret && (f.required || action.effect == Effect::Write)).map(|f| Need {
                                key: f.key.clone(), kind: NeedKind::Secret, label: format!("{}: {}", c.manifest.name, f.label), why: f.how.clone(), required: true, access: Effect::Read,
                                value: Value::Null, hosts: c.manifest.hosts.clone(), help: f.help.clone(), test: None,
                            }));
                        }
                        s.only_ok = judged && (s.only_ok || s.effect == Effect::Write);
                    }
                }
            }
        }
        let plan = &mut d.plan;
        for s in plan.schedules.iter_mut() {
            s.on_days = crate::models::DAYS.iter().filter(|d| s.on_days.iter().any(|x| x.to_lowercase().starts_with(*d))).map(|d| d.to_string()).collect();
            if s.on_days.len() == 7 || s.daily_at.as_deref().is_none_or(str::is_empty) {
                s.on_days.clear();
            }
        }
        // A daily look at the last two days shows everything twice. The plan may still name another period itself.
        for s in plan.schedules.iter().filter(|_| new) {
            let daily = s.daily_at.as_deref().is_some_and(|t| !t.is_empty());
            for step in plan.actions.iter_mut().filter(|a| daily && a.name == s.action).flat_map(|a| &mut a.steps) {
                if let Step::Use(u) = step {
                    let looks_back = u.action.split_once('.').and_then(|(id, name)| connectors.iter().find(|c| c.manifest.id == id)?.manifest.action(name)).is_some_and(|a| a.args.iter().any(|x| x.name == "days"));
                    if looks_back && !u.with.contains_key("days") {
                        u.with.insert("days".into(), s.longest_gap().into());
                    }
                }
            }
        }
        let purposes: String = plan.scripts().iter().map(|s| s.purpose.as_str()).collect::<Vec<_>>().join("\n");
        // A connector brings its own keys. The plan keeps one only when a script of the bot uses it as well.
        plan.needs.retain(|n| n.kind != NeedKind::Secret || !connectors.iter().any(|c| c.manifest.fields.iter().any(|f| f.key == n.key)) || purposes.contains(&n.key));
        for w in wanted {
            if !plan.needs.iter().any(|n| n.key == w.key) {
                plan.needs.push(w);
            }
        }
        for n in &mut plan.needs {
            if n.kind == NeedKind::Folder && !n.value.is_null() {
                n.value = check_folder(&plain(&n.value), self.home.dir()).map(Value::from).unwrap_or_default(); // then the user picks one on the card
            }
            if n.kind == NeedKind::Secret && n.hosts.is_empty() && plan.hosts.len() == 1 {
                n.hosts = plan.hosts.clone();
            }
            if !n.help.starts_with("https://") {
                n.help.clear();
            }
            if n.test.as_ref().is_some_and(|t| !t.url.starts_with("https://") || !host_ok(&host_of(&t.url), &n.hosts) || !(t.url.clone() + &t.headers.values().cloned().collect::<String>()).contains("{key}")) {
                n.test = None;
            }
        }
        approve_setting_hosts(plan);
        let uses_llm = plan.actions.iter().flat_map(|a| &a.steps).any(|s| s.is_llm() || s.is_research());
        let private = plan.needs.iter().any(|n| matches!(n.kind, NeedKind::Secret | NeedKind::Folder));
        plan.assumptions = crate::prompts::without_note(&plan.assumptions);
        plan.assumptions.extend(note.filter(|_| uses_llm || private));
    }

    /// What the schema cannot see. Plain words, because they go back to the LLM.
    pub fn plan_problems(&self, plan: &Plan) -> Vec<String> {
        let mut out: Vec<String> = plan.hosts.iter().filter_map(|h| host_problem(h)).collect();
        let folders: Vec<&Need> = plan.needs_of(NeedKind::Folder).collect();
        let tools = self.mcp_tools();
        for t in &plan.tools {
            if !tools.iter().any(|(n, _)| n == t) {
                out.push(format!("the tool {t} is not there. Use only the MCP tools in the list, or none"));
            }
        }
        let mut first: BTreeMap<&str, &crate::models::ScriptStep> = BTreeMap::new();
        for a in &plan.actions {
            for (i, step) in a.steps.iter().enumerate() {
                match step {
                    Step::Script(s) => {
                        if first.entry(&s.file).or_insert(s).purpose.trim() != s.purpose.trim() {
                            out.push(format!("{} is used with two different purposes. Use the same purpose, or two file names", s.file));
                        }
                        let tool_writes = tools.iter().find(|(n, t)| t.writes && s.purpose.contains(n.as_str())).map(|(n, _)| n.clone());
                        let writes = rx!(r"files\.write|http\.(?:post|put|patch|delete)").find(&s.purpose).map(|m| m.as_str().to_string()).or(tool_writes);
                        if let (Some(w), Effect::Read) = (writes, s.effect) {
                            out.push(format!("{} in {} uses {w}, so its effect must be \"write\"", s.file, a.name));
                        }
                        if s.purpose.contains("ctx.files") && folders.is_empty() {
                            out.push(format!("{} uses ctx.files, but needs has no folder", s.file));
                        } else if s.purpose.contains("files.write") && !folders.iter().any(|n| n.access == Effect::Write) {
                            out.push(format!("{} writes files, but no folder in needs has \"access\": \"write\"", s.file));
                        }
                        if rx!(r"ctx\.(http|rss)").is_match(&s.purpose) && plan.hosts.is_empty() {
                            out.push(format!("{} calls a web address, but hosts is empty", s.file));
                        }
                        if s.purpose.contains("ctx.mcp") && plan.tools.is_empty() {
                            out.push(format!("{} calls an MCP tool, but tools is empty", s.file));
                        }
                    }
                    Step::Use(s) => {
                        let Some((_, action)) = self.connector_action(&s.action) else {
                            out.push(format!("there is no ready action {}. Use one from the list, or plan a script", s.action));
                            continue;
                        };
                        if action.effect == Effect::Write && i == 0 {
                            out.push(format!("{} writes something for each incoming item, so it cannot be the first step", s.action));
                        }
                        for k in s.with.keys().filter(|k| !action.args.iter().any(|x| x.name == **k)) {
                            out.push(format!("{} takes no {k}. It takes: {}", s.action, action.args.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", ")));
                        }
                        for x in action.args.iter().filter(|x| x.required && !s.with.contains_key(&x.name)) {
                            out.push(format!("{} needs {} in with", s.action, x.name));
                        }
                        for r in references(&s.with) {
                            let known = match r.strip_prefix("settings.") {
                                Some(k) => plan.needs_of(NeedKind::Setting).any(|n| n.key == k),
                                None => a.args.iter().any(|x| x.name == r),
                            };
                            if !known {
                                out.push(format!("${r} in {} names nothing: it must be an arg of {} or a setting, written $settings.key", s.action, a.name));
                            }
                        }
                    }
                    // "{date}: {name}" is a pattern to fill, which needs no LLM.
                    Step::Llm(l) if regex::Regex::new(r"\{[a-z][a-z0-9_.]*\}").expect("a pattern").is_match(&l.instructions) => out.push(format!(
                        "The llm step of {} fills a pattern with fields. If that is all it does, drop the step: results are shown in the chat by themselves, and a script joins texts for a file. If it really judges or writes something, say what, without {{}}", a.name)),
                    Step::Llm(_) => {}
                    Step::Research(r) => {
                        if !self.connector(crate::connectors::WEB_ID).is_some_and(|c| c.usable()) {
                            out.push("a research step needs the connector web, which is switched off. Use ready actions or scripts".into());
                        }
                        let with = serde_json::Map::from_iter([("task".to_string(), r.task.clone().into())]);
                        for x in references(&with).iter().filter(|x| match x.strip_prefix("settings.") {
                            Some(k) => !plan.needs_of(NeedKind::Setting).any(|n| n.key == k),
                            None => !a.args.iter().any(|arg| arg.name == **x),
                        }) {
                            out.push(format!("${x} in the research step of {} names nothing: it must be an arg of the action or a setting, written $settings.key", a.name));
                        }
                    }
                }
            }
            for x in a.args.iter().filter(|x| !x.default.is_null()) {
                if let Err(e) = args::coerce(x, &x.default, self.today()) {
                    out.push(format!("action {}, default of {e}", a.name));
                }
            }
        }
        for (file, s) in &first {
            let users: Vec<&str> = plan.users_of(file).iter().map(|a| a.name.as_str()).collect();
            let remembers = rx!(r"(?i)ctx\.state|\bremember|already (?:seen|handled)|since the last run").find_iter(&s.purpose).any(|m| !rx!(r"(?i)^remembers? nothing").is_match(&s.purpose[m.start()..]));
            if users.len() > 1 && remembers {
                out.push(format!("{file} remembers what it has handled, but {} both use it, so one would hide things from the other. Give each its own file, and let an action that only shows things remember nothing", users.join(" and ")));
            }
        }
        let mut seen = HashSet::new();
        for n in &plan.needs {
            if !seen.insert(&n.key) {
                out.push(format!("needs lists {} twice", n.key));
            }
            let secret = n.kind == NeedKind::Secret;
            if !if secret { rx!(r"^[A-Z][A-Z0-9_]*$") } else { rx!(r"^[a-z][a-z0-9_]*$") }.is_match(&n.key) {
                out.push(format!("needs key {:?} must be {}", n.key, if secret { "UPPER_CASE" } else { "snake_case" }));
            }
            if n.kind == NeedKind::Setting && rx!(r"(?i)password|passcode|secret|token|api_?key").is_match(&n.key) {
                out.push(format!("{} is a secret: use \"kind\": \"secret\" and an UPPER_CASE key", n.key));
            }
            if secret && n.hosts.is_empty() {
                out.push(format!("{} needs hosts: the websites it is sent to", n.key));
            }
            out.extend(n.hosts.iter().filter(|_| secret).filter_map(|h| host_problem(h.trim_start_matches("*."))));
            let info = self.key_info(&n.key);
            if secret && info.kind != "bot" && n.hosts.iter().any(|h| !host_ok(h, &info.hosts)) {
                out.push(format!("{} is the key of {} and may only go to {}. Choose another name for the key of this website", n.key, info.label, info.hosts.join(", ")));
            }
        }
        out.extend(schedule_problems(plan, &plan.schedules, self.today()));
        out
    }

    /// Puts the user's edits into the plan. Valid ones are kept even when others are wrong.
    pub fn apply_values(&self, plan: &mut Plan, values: &Map<String, Value>, schedules: Option<&Value>) -> Vec<String> {
        let mut problems = vec![];
        for n in plan.needs.iter_mut().filter(|n| n.kind != NeedKind::Secret) {
            let value = values.get(&n.key).unwrap_or(&n.value).clone();
            if value.as_str().is_some_and(looks_like_secret) {
                problems.push(format!("{}: this looks like a password or key. Those belong under Connections, not on the card", n.label));
            } else if crate::text::is_empty(&value) {
                if n.required {
                    problems.push(format!("{}: {}", n.label, if n.kind == NeedKind::Folder { "please choose a folder" } else { "a value is needed" }));
                } else {
                    n.value = Value::Null;
                }
            } else if n.kind == NeedKind::Folder {
                match check_folder(&plain(&value), self.home.dir()) {
                    Ok(path) => n.value = path.into(),
                    Err(why) => problems.push(format!("{}: {why}", n.label)),
                }
            } else {
                match typed(&n.value, &value, self.today()) {
                    Ok(v) => n.value = v,
                    Err(e) => problems.push(format!("{}: {e}", n.label)),
                }
            }
        }
        if let Some(rows) = schedules {
            match serde_json::from_value::<Vec<Schedule>>(rows.clone()) {
                Err(e) => problems.push(format!("Schedule: {e}")),
                Ok(new) => {
                    let wrong = schedule_problems(plan, &new, self.today());
                    if wrong.is_empty() {
                        plan.schedules = new;
                    }
                    problems.extend(wrong);
                }
            }
        }
        approve_setting_hosts(plan);
        problems
    }
}

pub fn schedule_problems(plan: &Plan, schedules: &[Schedule], today: NaiveDate) -> Vec<String> {
    schedules.iter().filter_map(|s| {
        let Some(a) = plan.action(&s.action) else { return Some(format!("the schedule names an unknown action {}", s.action)) };
        if let Some(p) = s.problem() {
            return Some(format!("the schedule for {}: {p}", s.action));
        }
        match args::complete(&a.args, &s.args, today) {
            Err(e) => Some(format!("the schedule for {}: {e}", s.action)),
            Ok((_, m)) if !m.is_empty() => Some(format!("the schedule for {} must set args for: {}", s.action, m.iter().map(|x| x.name.as_str()).collect::<Vec<_>>().join(", "))),
            _ => None,
        }
    }).collect()
}

/// The user's value in the type of the proposed one.
fn typed(old: &Value, value: &Value, today: NaiveDate) -> Result<Value, String> {
    let kind = match old {
        Value::Array(_) => {
            let rows: Vec<String> = match value {
                Value::Array(rows) => rows.iter().map(plain).collect(),
                v => plain(v).split(['\n', ',']).map(String::from).collect(),
            };
            return Ok(rows.iter().map(|r| r.trim()).filter(|r| !r.is_empty()).collect::<Vec<_>>().into());
        }
        Value::Bool(_) => ArgType::Boolean,
        Value::Number(n) if n.is_f64() => ArgType::Number,
        Value::Number(_) => ArgType::Integer,
        _ => ArgType::String,
    };
    args::coerce(&ArgSpec { name: "value".into(), kind, ..ArgSpec::default() }, value, today).map_err(|e| e.trim_start_matches("value ").to_string())
}

/// A list that the bot keeps in ctx.state is sometimes planned as a setting as well. The card would then ask the user to fill it in.
pub fn drop_kept_settings(plan: &mut Plan) {
    let said: String = plan.scripts().iter().map(|s| s.purpose.as_str()).collect::<Vec<_>>().join("\n");
    plan.needs.retain(|n| {
        let named = |place: &str| regex::Regex::new(&format!(r#"\b{place}\W+(?:(?:get|set|key)\W+)?{}\b"#, regex::escape(&n.key))).is_ok_and(|r| r.is_match(&said));
        n.kind != NeedKind::Setting || !named("state") || named("settings")
    });
}

/// Settings on the card that change nothing, because no script reads them and no other step mentions them.
pub fn unused_settings<'p>(plan: &'p Plan, sources: &[(String, String)]) -> Vec<&'p Need> {
    let mut used: String = sources.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>().join("\n");
    for s in plan.actions.iter().flat_map(|a| &a.steps) {
        match s {
            Step::Llm(l) => used += &format!("\n{}", l.instructions),
            Step::Use(u) => used += &format!("\n{}", json!(u.with)),
            Step::Research(r) => used += &format!("\n{}", r.task),
            Step::Script(_) => {}
        }
    }
    let words: HashSet<&str> = rx!(r"\w+").find_iter(&used).map(|m| m.as_str()).collect();
    plan.needs_of(NeedKind::Setting).filter(|n| !words.contains(n.key.as_str())).collect()
}

/// Real values for a test run: the plan's, else the default, else something harmless of the right type.
pub fn values_for_test(action: &Action, proposed: &Map<String, Value>, today: NaiveDate) -> Map<String, Value> {
    action.args.iter().filter_map(|x| {
        let spare = x.options.as_ref().and_then(|o| o.first()).map(|o| json!(o)).unwrap_or(match x.kind {
            ArgType::Date => json!("today"),
            ArgType::Integer | ArgType::Number => json!(1),
            ArgType::Boolean => json!(false),
            ArgType::String => json!("test"),
        });
        [proposed.get(&x.name).cloned().unwrap_or_default(), x.default.clone(), if x.required { spare } else { Value::Null }].iter().filter(|v| !v.is_null())
            .find_map(|v| args::coerce(x, v, today).ok()).map(|v| (x.name.clone(), v))
    }).collect()
}

// ---------- what the decision learns from ----------
const SPARE_ANSWERS: &[&str] = &["hi", "hello", "thanks!", "ok", "what can you do?", "how does this work?", "good morning", "who made you"];
const FILLER: &str = "a an the me my i you we it is are was s any some all please pls plz can could would show give tell get fetch find want what whats to of on in for from about with and there new now today hey";

/// The words that carry the meaning, to see whether two messages ask for the same thing.
pub fn gist(text: &str) -> BTreeSet<String> {
    let low = text.to_lowercase().replace('\'', "").replace('ß', "ss");
    rx!(r"\w+").find_iter(&low).map(|m| m.as_str().to_string()).filter(|w| !FILLER.split(' ').any(|f| f == w)).collect()
}

/// The LLM's examples without those that would mislead the decision, and the ones left out.
pub fn clean_examples(plan: &Plan, draft: &Lessons) -> (Vec<(String, Vec<String>)>, Vec<String>) {
    let args: Vec<&str> = plan.actions.iter().flat_map(|a| &a.args).map(|x| x.name.as_str()).collect();
    let coded = args.iter().copied().chain(plan.actions.iter().map(|a| a.name.as_str())).filter(|n| n.contains('_')).map(|n| format!(r"\b{}\b", regex::escape(n)));
    let patterns: Vec<String> = [r"[a-z_]\s*=\s*\S".to_string(), "[{}]".into()].into_iter().chain(coded).chain(args.iter().map(|n| format!(r"\b{}:", regex::escape(n)))).collect();
    let syntax = regex::RegexBuilder::new(&patterns.join("|")).case_insensitive(true).build().expect("escaped names");
    let (mut kept, mut dropped): (Vec<(String, Vec<String>)>, Vec<String>) = (vec![], vec![]);
    let (mut seen, mut asked): (HashSet<String>, Vec<BTreeSet<String>>) = (HashSet::new(), vec![]);
    for label in plan.actions.iter().map(|a| a.name.as_str()).chain([LLM_ANSWER]) { // the actions first: a message in both is theirs
        let timed = plan.schedules.iter().any(|s| s.action == label);
        let mut rows = vec![];
        for text in draft.examples.get(label).into_iter().flatten() {
            let (text, gist) = (head(&squeeze(text), 300), gist(text));
            if text.is_empty() || !seen.insert(text.to_lowercase()) {
                continue;
            }
            let wrong = if label == LLM_ANSWER { // "whats the latest news" next to "latest ai news"
                let same = if gist.len() < 2 { asked.contains(&gist) } else { asked.iter().any(|a| gist.is_subset(a)) };
                !gist.is_empty() && same
            } else { // the user asks for it now; "send it at 8am" would teach the wrong thing
                timed && (timing().is_match(&text) || rx!(r"(?i)\bschedul").is_match(&text))
            };
            if wrong || syntax.is_match(&text) {
                dropped.push(format!("{label}: {text}"));
                continue;
            }
            rows.push(text);
            if label != LLM_ANSWER {
                asked.push(gist);
            }
        }
        kept.push((label.into(), rows));
    }
    (kept, dropped)
}

/// What the decision learns from, with a few fixed examples where too few good ones are left.
pub fn router_spec(plan: &Plan, draft: &Lessons) -> RouterSpec {
    let said = |name: &str| draft.descriptions.get(name).filter(|d| !d.is_empty());
    let mut options: Map<String, Value> = plan.actions.iter().map(|a| (a.name.clone(), without_timing(said(&a.name).unwrap_or(&a.description)).into())).collect();
    options.insert(LLM_ANSWER.into(), said(LLM_ANSWER).cloned().unwrap_or_else(|| "Anything else: greetings, general questions, and questions about earlier answers.".into()).into());
    let mut texts = clean_examples(plan, draft).0;
    let mut seen: HashSet<String> = texts.iter().flat_map(|(_, rows)| rows).map(|t| t.to_lowercase()).collect();
    for (label, rows) in &mut texts {
        let spoken = label.replace('_', " ");
        let spare: Vec<String> = if label == LLM_ANSWER { SPARE_ANSWERS.iter().map(|s| s.to_string()).collect() } else { vec![spoken.clone(), format!("please {spoken}"), format!("can you {spoken}"), format!("{spoken} now")] };
        for s in spare {
            if rows.len() < MIN_EXAMPLES && seen.insert(s.to_lowercase()) {
                rows.push(s);
            }
        }
    }
    RouterSpec {
        instructions: if draft.instructions.is_empty() { "Which action should handle this user message?".into() } else { draft.instructions.clone() },
        options,
        examples: texts.into_iter().flat_map(|(label, rows)| rows.into_iter().map(move |text| RouteExample { text, label: label.clone() })).collect(),
        report: Map::new(),
    }
}

/// The clean host names a plan talks to, with those of its connectors, for the card.
pub fn all_hosts(h: &Harness, plan: &Plan) -> Vec<String> {
    let mut out: Vec<String> = plan.hosts.iter().map(|h| clean_host(h)).collect();
    for s in plan.actions.iter().flat_map(|a| &a.steps) {
        if let Step::Use(u) = s {
            out.extend(h.connector_action(&u.action).into_iter().flat_map(|(c, _)| c.manifest.hosts));
        }
        if s.is_research() {
            out.push(crate::connectors::ANYWHERE.into());
        }
    }
    for t in &plan.tools {
        out.extend(h.mcp_servers().iter().filter(|s| t.starts_with(&format!("{}.", s.id))).map(|s| host_of(&s.url)));
    }
    let mut seen = HashSet::new();
    out.retain(|h| seen.insert(h.clone()));
    out
}
