//! The shared data contracts.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::home::now;

/// The router label that means "no script, let the LLM answer".
pub const LLM_ANSWER: &str = "llm_answer";
/// Small decision models get worse past about 15 to 20 options.
pub const MAX_OPTIONS: usize = 15;

fn yes() -> bool {
    true
}
fn is_default<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

// ---------- what a bot needs from the user ----------
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NeedKind {
    Secret,
    Setting,
    Folder,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    #[default]
    Read,
    /// Changes something outside the bot's own folder.
    Write,
}

/// One harmless request that shows whether a key works. `{key}` stands for the value.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeyTest {
    pub url: String,
    #[serde(skip_serializing_if = "is_default")]
    pub headers: BTreeMap<String, String>,
}

/// One thing the user must grant or choose before the bot is built.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Need {
    /// UPPER_CASE for a secret, snake_case for the others.
    pub key: String,
    pub kind: NeedKind,
    pub label: String,
    #[serde(default)]
    pub why: String,
    #[serde(default = "yes")]
    pub required: bool,
    /// Folders only.
    #[serde(default, skip_serializing_if = "is_default")]
    pub access: Effect,
    /// The chosen or proposed value. Always null for a secret.
    #[serde(default)]
    pub value: Value,
    /// Secrets only: the websites this key may be sent to.
    #[serde(default, skip_serializing_if = "is_default")]
    pub hosts: Vec<String>,
    /// Secrets only: the page where the key is made.
    #[serde(default, skip_serializing_if = "is_default")]
    pub help: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test: Option<KeyTest>,
}

/// Exactly one of every_minutes and daily_at (local time).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub action: String,
    #[serde(default)]
    pub every_minutes: Option<u32>,
    #[serde(default)]
    pub daily_at: Option<String>,
    /// With daily_at: only on these days, such as ["mon"]. Empty is every day.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_days: Vec<String>,
    #[serde(default)]
    pub args: Map<String, Value>,
    #[serde(default = "yes")]
    pub enabled: bool,
}

pub const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

impl Schedule {
    pub fn runs_on(&self, day: chrono::Weekday) -> bool {
        self.on_days.is_empty() || self.on_days.iter().any(|d| d == DAYS[day.num_days_from_monday() as usize])
    }
    /// The longest time between two runs of a job with daily_at, in days.
    pub fn longest_gap(&self) -> usize {
        let on: Vec<usize> = (0..7).filter(|i| self.on_days.is_empty() || self.on_days.iter().any(|d| d == DAYS[*i])).collect();
        (0..on.len()).map(|i| if i + 1 < on.len() { on[i + 1] - on[i] } else { on[0] + 7 - on[i] }).max().unwrap_or(1)
    }

    pub fn problem(&self) -> Option<String> {
        if let Some(d) = self.on_days.iter().find(|d| !DAYS.contains(&d.as_str())) {
            return Some(format!("{d:?} is not a day like mon"));
        }
        if !self.on_days.is_empty() && self.daily_at.is_none() {
            return Some("on_days needs daily_at".into());
        }
        match (&self.every_minutes, &self.daily_at) {
            (Some(n), None) if (1..=10080).contains(n) => None,
            (Some(_), None) => Some("every_minutes must be between 1 and 10080".into()),
            (None, Some(t)) if crate::rx!(r"^([01]\d|2[0-3]):[0-5]\d$").is_match(t) => None,
            (None, Some(t)) => Some(format!("{t:?} is not a time like 08:00")),
            _ => Some("set exactly one of every_minutes or daily_at".into()),
        }
    }
}

// ---------- what a bot can do ----------
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArgType {
    #[default]
    String,
    Integer,
    Number,
    Boolean,
    Date,
}

impl ArgType {
    pub fn word(self) -> &'static str {
        match self {
            ArgType::String => "string",
            ArgType::Integer => "integer",
            ArgType::Number => "number",
            ArgType::Boolean => "boolean",
            ArgType::Date => "date",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArgSpec {
    pub name: String,
    #[serde(default, rename = "type")]
    pub kind: ArgType,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub default: Value,
    #[serde(default, rename = "enum", skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScriptStep {
    /// A file in the bot's scripts/ folder.
    pub file: String,
    /// Exactly what run(ctx, args, data) must do and return.
    pub purpose: String,
    #[serde(default)]
    pub effect: Effect,
    /// Receive only the items the previous llm step flagged ok.
    #[serde(default)]
    pub only_ok: bool,
}

/// A ready action of a connector. The LLM writes no code for it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UseStep {
    /// "connector.action"
    pub action: String,
    /// Fixed values, "$name" for an argument of the bot's action, "$settings.key" for a setting.
    #[serde(default)]
    pub with: Map<String, Value>,
    #[serde(default)]
    pub effect: Effect,
    #[serde(default)]
    pub only_ok: bool,
}

/// Hard-coded batching: as many data.items as fit go into one request. Every item comes back with
/// item.llm = {ok, reason, ...output_fields}.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LlmStep {
    pub instructions: String,
    pub output_fields: BTreeMapOrdered,
}

/// Searches the web, reads pages, follows links and uses reading tools until the task is answered. See agent.rs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResearchStep {
    /// What to find out, with "$name" and "$settings.key" as in a use step.
    pub task: String,
}

/// Field name to description, in the order the plan gave.
pub type BTreeMapOrdered = serde_json::Map<String, Value>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Step {
    Script(ScriptStep),
    Use(UseStep),
    Llm(LlmStep),
    Research(ResearchStep),
}

impl Step {
    pub fn writes(&self) -> bool {
        matches!(self, Step::Script(ScriptStep { effect: Effect::Write, .. }) | Step::Use(UseStep { effect: Effect::Write, .. }))
    }
    pub fn is_research(&self) -> bool {
        matches!(self, Step::Research(_))
    }
    pub fn is_llm(&self) -> bool {
        matches!(self, Step::Llm(_))
    }
    pub fn only_ok(&self) -> bool {
        match self {
            Step::Script(s) => s.only_ok,
            Step::Use(s) => s.only_ok,
            Step::Llm(_) | Step::Research(_) => false,
        }
    }
    /// The file or connector action, as the user sees it.
    pub fn name(&self) -> Option<&str> {
        match self {
            Step::Script(s) => Some(&s.file),
            Step::Use(s) => Some(&s.action),
            Step::Llm(_) | Step::Research(_) => None,
        }
    }
    pub fn word(&self) -> &'static str {
        match self {
            Step::Script(_) => "script",
            Step::Use(_) => "use",
            Step::Llm(_) => "llm",
            Step::Research(_) => "research",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub name: String,
    /// What the user wants when this action is right. The decision model reads it.
    pub description: String,
    #[serde(default)]
    pub args: Vec<ArgSpec>,
    pub steps: Vec<Step>,
}

impl Action {
    pub fn writes(&self) -> bool {
        self.steps.iter().any(Step::writes)
    }
    pub fn scripts(&self) -> impl Iterator<Item = &ScriptStep> {
        self.steps.iter().filter_map(|s| if let Step::Script(s) = s { Some(s) } else { None })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub summary: String,
    #[serde(default)]
    pub needs: Vec<Need>,
    /// Host names a script may call, such as api.github.com.
    #[serde(default)]
    pub hosts: Vec<String>,
    /// MCP tools a script may call, as "server.tool".
    #[serde(default, skip_serializing_if = "is_default")]
    pub tools: Vec<String>,
    pub actions: Vec<Action>,
    #[serde(default)]
    pub schedules: Vec<Schedule>,
    #[serde(default)]
    pub assumptions: Vec<String>,
}

impl Plan {
    pub fn action(&self, name: &str) -> Option<&Action> {
        self.actions.iter().find(|a| a.name == name)
    }
    /// One step per file, in the order of the actions.
    pub fn scripts(&self) -> Vec<&ScriptStep> {
        let mut out: Vec<&ScriptStep> = Vec::new();
        for s in self.actions.iter().flat_map(Action::scripts) {
            if !out.iter().any(|o| o.file == s.file) {
                out.push(s);
            }
        }
        out
    }
    pub fn script(&self, file: &str) -> Option<&ScriptStep> {
        self.actions.iter().flat_map(Action::scripts).find(|s| s.file == file)
    }
    pub fn users_of(&self, file: &str) -> Vec<&Action> {
        self.actions.iter().filter(|a| a.scripts().any(|s| s.file == file)).collect()
    }
    pub fn needs_of(&self, kind: NeedKind) -> impl Iterator<Item = &Need> {
        self.needs.iter().filter(move |n| n.kind == kind)
    }
    pub fn settings(&self) -> Map<String, Value> {
        self.needs_of(NeedKind::Setting).map(|n| (n.key.clone(), n.value.clone())).collect()
    }

    /// The first thing that does not hold together, in words an LLM or a person can act on.
    pub fn problem(&self) -> Option<String> {
        if self.actions.is_empty() || self.actions.len() >= MAX_OPTIONS {
            return Some(format!("a plan has 1 to {} actions", MAX_OPTIONS - 1));
        }
        let mut effects: HashMap<&str, Effect> = HashMap::new();
        for (i, a) in self.actions.iter().enumerate() {
            if a.name == LLM_ANSWER {
                return Some("llm_answer is reserved".into());
            }
            if self.actions[..i].iter().any(|b| b.name == a.name) {
                return Some("action names must be unique".into());
            }
            match a.steps.first() {
                None => return Some(format!("action {:?} has no steps", a.name)),
                Some(Step::Llm(_)) => return Some(format!("action {:?} must start with a script, use or research step", a.name)),
                _ => {}
            }
            for s in a.scripts() {
                if *effects.entry(&s.file).or_insert(s.effect) != s.effect {
                    return Some(format!("{} is used with two different effects", s.file));
                }
            }
        }
        for n in &self.needs {
            if n.kind == NeedKind::Secret && !n.value.is_null() {
                return Some("a secret's value must never be stored in the bot".into());
            }
        }
        for s in &self.schedules {
            if self.action(&s.action).is_none() {
                return Some(format!("schedule names an unknown action {:?}", s.action));
            }
            if let Some(p) = s.problem() {
                return Some(format!("the schedule for {}: {p}", s.action));
            }
        }
        None
    }
}

// ---------- deciding which option a message needs ----------
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RouteExample {
    pub text: String,
    pub label: String,
}

/// The question, one description per option, and examples to learn from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RouterSpec {
    pub instructions: String,
    /// Option name to description.
    pub options: Map<String, Value>,
    #[serde(default)]
    pub examples: Vec<RouteExample>,
    /// Filled in by the training.
    #[serde(default)]
    pub report: Map<String, Value>,
}

impl RouterSpec {
    pub fn labels(&self) -> Vec<String> {
        self.options.keys().cloned().collect()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RouteDecision {
    pub label: String,
    pub confidence: f64,
    /// False: not sure enough, so the LLM is asked to pick.
    pub sure: bool,
    /// What decided: "jev", "laya", "letters", or "none" when nothing is trained.
    pub source: String,
    #[serde(default)]
    pub probabilities: Map<String, Value>,
    #[serde(default)]
    pub ms: f64,
}

// ---------- running ----------
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ScriptResult {
    pub ok: bool,
    #[serde(default)]
    pub data: Map<String, Value>,
    /// Short and readable. The stack is in `trace`.
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub trace: Option<String>,
    #[serde(default)]
    pub logs: Vec<String>,
    /// Changes to ctx.state. They are saved only when the whole run succeeds.
    #[serde(default)]
    pub state_patch: Map<String, Value>,
    #[serde(default)]
    pub ms: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunResult {
    pub run_id: String,
    pub bot_id: String,
    pub action: String,
    pub ok: bool,
    pub dry_run: bool,
    pub data: Map<String, Value>,
    pub error: Option<String>,
    pub ms: f64,
}

// ---------- the bot ----------
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    #[default]
    Scoping,
    AwaitingConfirm,
    AwaitingAccess,
    Building,
    Verifying,
    Training,
    Ready,
    Failed,
}

impl Status {
    pub fn words(self) -> &'static str {
        match self {
            Status::Scoping => "still being described",
            Status::AwaitingConfirm => "waiting for you to confirm its plan",
            Status::AwaitingAccess => "waiting for a key or folder",
            Status::Building => "being built",
            Status::Verifying => "being tested",
            Status::Training => "learning your messages",
            Status::Ready => "ready",
            Status::Failed => "stopped by a problem",
        }
    }
    pub fn at_work(self) -> bool {
        matches!(self, Status::Building | Status::Verifying | Status::Training)
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Bot {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub purpose: String,
    #[serde(default)]
    pub status: Status,
    #[serde(default)]
    pub status_detail: String,
    /// The builder may ask one clarifying question, then it must propose.
    #[serde(default)]
    pub asked_question: bool,
    #[serde(default)]
    pub plan: Option<Plan>,
    #[serde(default)]
    pub router: Option<RouterSpec>,
    /// The user does not want this bot to look things up on the web while it answers.
    #[serde(default, skip_serializing_if = "is_default")]
    pub no_web: bool,
    pub created_at: String,
    #[serde(default)]
    pub updated_at: String,
}

impl Bot {
    pub fn new(id: String, name: String, purpose: String) -> Bot {
        Bot { id, name, purpose, created_at: now(), ..Bot::default() }
    }
    pub fn action(&self, name: &str) -> Option<&Action> {
        self.plan.as_ref()?.action(name)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    User,
    Bot,
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    Plan,
    /// Asks for keys, with a masked field in the chat.
    Access,
    Progress,
    Run,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Message {
    pub seq: u64,
    pub ts: String,
    pub role: Role,
    pub kind: Kind,
    pub text: String,
    #[serde(default)]
    pub data: Map<String, Value>,
}
