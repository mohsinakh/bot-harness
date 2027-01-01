//! Sets up a bot, as a state machine in code: scope, plan, one confirmation, access, scripts, test run, learning, ready.
//!
//! The LLM fills in forms and writes scripts. What comes next, what is allowed and when to give up is decided here.
//! bot.json and setup.json hold everything, so a restart or a Retry goes on where it stopped.

use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::app::Harness;
use crate::check;
use crate::engine::{error_kind, is_cancel, needs_connection, when, Trigger};
use crate::home::{atomic, with_scope, Scope as On};
use crate::llm::{opts, Answer, Shape, CUT_OFF};
use crate::models::{Action, Bot, Kind, Need, NeedKind, Plan, Role, RouterSpec, RunResult, ScriptStep, Status, LLM_ANSWER};
use crate::plan::{all_hosts, clean_examples, gist, is_done, is_retry, is_yes, looks_like_secret, router_spec, unasked_files, unused_settings, values_for_test, without_timing, Doubt, Draft, Lessons, Revision, Scope, Verdict};
use crate::prompts::{without_note, Prompts};
use crate::results;
use crate::rx;
use crate::text::{first, head, plain, upper_first};
use crate::wire::{LlmError, Msg, Target, Think};

/// Per script: for what the checker finds, and again for what goes wrong in a run.
const MAX_FIXES: usize = 3;
const PLAN_TRIES: usize = 3;
/// Below this the decision never acts without the LLM, so one more call pays off.
const FEW_EXAMPLES: usize = 8;
const NETWORK_WAIT: Duration = Duration::from_secs(3);
const SCRIPT_TOKENS: usize = 4000;

pub const FIRST_QUESTION: &str = "What should this bot do? One or two sentences are enough, for example: “Every morning at 8, show me the top stories about AI on Hacker News with one sentence on each.”";
pub const SECRET_PLACEHOLDER: &str = "[removed: this looked like a password or key]";

/// data/bots/<id>/setup.json
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Setup {
    /// The running or failed phase. None: waiting for the user, or done.
    phase: Option<Phase>,
    /// The clarifying question that is open.
    question: String,
    /// The closest possible thing, offered for something impossible.
    offer: String,
    /// What the bot asked and what the user answered.
    talk: Vec<(String, String)>,
    summary: String,
    assumptions: Vec<String>,
    /// The plan change being applied, and the status to return to when that was only a question.
    change: String,
    back: Status,
    test_args: BTreeMap<String, Map<String, Value>>,
    /// File to the fingerprint of the job it was written for.
    written: BTreeMap<String, String>,
    /// "check file.js" and "run file.js" to the repairs used.
    fixes: BTreeMap<String, usize>,
    /// How a finished bot was before the change that is being made. Gone once the changed bot is ready.
    before: Option<Before>,
}

/// Its scripts are in the folder scripts_before.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Before {
    plan: Plan,
    router: Option<RouterSpec>,
    test_args: BTreeMap<String, Map<String, Value>>,
    written: BTreeMap<String, String>,
    talk: Vec<(String, String)>,
}
const SCRIPTS_BEFORE: &str = "scripts_before";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Scope,
    Plan,
    Revise,
    Access,
    Build,
    Verify,
    Train,
}

impl Phase {
    /// "Access" sets its own, and only when something is missing.
    fn status(self) -> Option<Status> {
        Some(match self {
            Phase::Scope | Phase::Plan | Phase::Revise => Status::Scoping,
            Phase::Access => return None,
            Phase::Build => Status::Building,
            Phase::Verify => Status::Verifying,
            Phase::Train => Status::Training,
        })
    }
}

/// Why a phase ended early.
enum Stop {
    /// It cannot go on. (reason, detail, the phase to resume with)
    Failed(String, String, Option<Phase>),
    /// Only the user can fix this: a refused key, a missing folder. (reason, the keys it is about)
    NeedsUser(String, Vec<Need>),
    Llm(LlmError),
}

impl From<LlmError> for Stop {
    fn from(e: LlmError) -> Stop {
        Stop::Llm(e)
    }
}
impl From<String> for Stop {
    fn from(e: String) -> Stop {
        Stop::Failed(e, String::new(), None)
    }
}
impl From<std::io::Error> for Stop {
    fn from(e: std::io::Error) -> Stop {
        Stop::Failed(format!("A file could not be written: {e}"), String::new(), None)
    }
}

type Done<T> = Result<T, Stop>;
/// The next phase, or None when it is the user's turn or the bot is ready.
type Next = Done<Option<Phase>>;
type Sources = Vec<(String, String)>;

impl Harness {
    // ---------- called on the bot's own queue ----------
    pub fn start_setup(&self, bot: &mut Bot) {
        if looks_like_secret(&bot.purpose) {
            bot.purpose.clear();
            self.warn_secret(bot);
        }
        if bot.purpose.trim().is_empty() {
            self.set_status(bot, Status::Scoping, "Waiting for you to say what it should do");
            self.say(bot, Kind::Text, FIRST_QUESTION, json!({}));
        } else {
            self.phases(bot, Phase::Scope, None);
        }
    }

    pub fn setup_message(&self, bot: &mut Bot, text: &str) {
        if looks_like_secret(text) {
            return self.warn_secret(bot);
        }
        if bot.status != Status::Ready && is_cancel(text) && self.undo_change(bot) {
            return self.say(bot, Kind::Text, "Okay, I left the bot as it was.", json!({}));
        }
        match bot.status {
            Status::Failed if is_yes(text) || is_retry(text) => self.retry_setup(bot),
            Status::Scoping => self.scope_answer(bot, text),
            Status::Failed if bot.plan.is_none() => self.scope_answer(bot, text),
            Status::AwaitingConfirm if is_yes(text) => self.confirm_plan(bot, &Map::new(), None),
            Status::AwaitingAccess if is_done(text) => self.recheck_access(bot),
            Status::AwaitingConfirm | Status::AwaitingAccess | Status::Failed => {
                let mut s = self.setup(bot);
                (s.change, s.back) = (text.into(), bot.status);
                self.phases(bot, Phase::Revise, Some(s));
            }
            _ => self.say(bot, Kind::Text, "I am still setting this bot up. I will write here as soon as it is ready.", json!({})),
        }
    }

    // ---------- changing a finished bot ----------
    /// Plans what the user wants to be different. Until they confirm the new plan, the bot works as before.
    pub fn change_bot(&self, bot: &mut Bot, change: &str) {
        let Some(plan) = bot.plan.clone().filter(|_| bot.status == Status::Ready) else { return };
        let mut s = self.setup(bot);
        if let Err(e) = self.copy_scripts(bot, "scripts", SCRIPTS_BEFORE) {
            return self.say(bot, Kind::Error, &format!("I could not start that change: {e}"), json!({}));
        }
        s.before = Some(Before { plan, router: bot.router.clone(), test_args: s.test_args.clone(), written: s.written.clone(), talk: s.talk.clone() });
        s.fixes.clear();
        (s.change, s.back) = (change.into(), Status::Ready);
        self.phases(bot, Phase::Revise, Some(s));
    }

    /// Everything as it was before the change. False when there is none.
    pub fn undo_change(&self, bot: &mut Bot) -> bool {
        let mut s = self.setup(bot);
        if !self.put_back(bot, &mut s) {
            return false;
        }
        self.keep_setup(bot, &s);
        true
    }

    fn put_back(&self, bot: &mut Bot, s: &mut Setup) -> bool {
        let Some(old) = s.before.clone() else { return false };
        if self.copy_scripts(bot, SCRIPTS_BEFORE, "scripts").is_err() {
            return false;
        }
        (bot.plan, bot.router) = (Some(old.plan), old.router);
        (s.test_args, s.written, s.talk) = (old.test_args, old.written, old.talk);
        (s.phase, s.before) = (None, None);
        s.fixes.clear();
        self.home.log("setup.undo", json!({}));
        if let Some(Err(e)) = bot.router.clone().filter(|r| self.router_is_old(&bot.id, r)).map(|r| self.train_router(&bot.id, r)) { // the file with what it learned may be the new one
            self.home.log("error", json!({"where": "setup.undo", "error": e}));
        }
        self.set_status(bot, Status::Ready, "");
        true
    }

    fn copy_scripts(&self, bot: &Bot, from: &str, to: &str) -> std::io::Result<()> {
        let dir = self.home.bot_dir(&bot.id).map_err(std::io::Error::other)?;
        let (from, to) = (dir.join(from), dir.join(to));
        std::fs::create_dir_all(&from)?;
        if to.exists() {
            std::fs::remove_dir_all(&to)?;
        }
        std::fs::create_dir_all(&to)?;
        for file in std::fs::read_dir(&from)?.flatten().filter(|f| f.path().is_file()) {
            std::fs::copy(file.path(), to.join(file.file_name()))?;
        }
        Ok(())
    }

    /// For the schedules: a bot whose change is only planned so far goes on with its old plan. Its scripts are untouched then.
    pub fn as_it_works(&self, mut bot: Bot) -> Bot {
        if matches!(bot.status, Status::Scoping | Status::AwaitingConfirm | Status::AwaitingAccess) {
            if let Some(old) = self.setup(&bot).before {
                (bot.plan, bot.router, bot.status) = (Some(old.plan), old.router, Status::Ready);
            }
        }
        bot
    }

    pub fn confirm_plan(&self, bot: &mut Bot, values: &Map<String, Value>, schedules: Option<&Value>) {
        let Some(mut plan) = bot.plan.clone().filter(|_| bot.status == Status::AwaitingConfirm) else {
            return self.say(bot, Kind::Text, "There is no plan waiting for a confirmation right now.", json!({}));
        };
        let problems = self.apply_values(&mut plan, values, schedules);
        bot.plan = Some(plan);
        let _ = self.home.save_bot(bot);
        self.home.log("setup.confirm", json!({"ok": problems.is_empty(), "problems": problems}));
        if problems.is_empty() {
            self.phases(bot, Phase::Access, None);
        } else {
            self.say(bot, Kind::Error, &format!("Before I can start:\n- {}", problems.join("\n- ")), json!({}));
            self.post_plan(bot);
        }
    }

    pub fn recheck_access(&self, bot: &mut Bot) {
        if bot.status == Status::AwaitingAccess {
            self.phases(bot, Phase::Access, None);
        }
    }

    pub fn retry_setup(&self, bot: &mut Bot) {
        if matches!(bot.status, Status::Ready | Status::AwaitingConfirm | Status::AwaitingAccess) {
            return self.say(bot, Kind::Text, "There is nothing to retry right now.", json!({}));
        }
        let mut s = self.setup(bot);
        s.fixes.clear();
        let phase = s.phase.unwrap_or(if bot.plan.is_some() { Phase::Access } else { Phase::Scope });
        self.home.log("setup.retry", json!({"phase": phase}));
        if phase == Phase::Scope && bot.purpose.trim().is_empty() {
            self.start_setup(bot);
        } else {
            self.phases(bot, phase, Some(s));
        }
    }

    /// Also for a bot that is ready. The text itself was never stored.
    pub fn warn_secret(&self, bot: &Bot) {
        self.home.log("setup.secret_in_chat", json!({}));
        self.say(bot, Kind::Text, "That looks like a password or key, so I did not use it, store it or send it to the LLM. Keys go into a masked field: I show one here when I need a key, and they are all \
            under Connections. Because this one was typed into a chat, it is safer to replace it with a new one first. If it was no secret, please say it again in other words.", json!({"connect": true}));
    }

    // ---------- running the phases ----------
    fn phases(&self, bot: &mut Bot, from: Phase, s: Option<Setup>) {
        let mut s = s.unwrap_or_else(|| self.setup(bot));
        let mut phase = Some(from);
        let (h, id) = (self.clone(), bot.id.clone());
        let on_wait = move |seconds: f64, kind: &str| { // called by the LLM client before it pauses
            let why = if kind == "rate_limit" { "limit per minute" } else { "service to answer again" };
            let _ = h.home.add_message(&id, Role::Bot, Kind::Progress, &format!("Waiting about {seconds:.0} seconds for the LLM's {why}"), json!({"phase": "wait"}));
        };
        let end = with_scope(On { bot_id: Some(bot.id.clone()), on_wait: Some(Rc::new(on_wait)), ..On::default() }, || {
            while let Some(p) = phase {
                s.phase = Some(p);
                self.keep_setup(bot, &s);
                if let Some(status) = p.status() {
                    self.set_status(bot, status, "");
                }
                self.home.log("setup.phase", json!({"phase": p}));
                if self.stopped(&bot.id) {
                    return Err(Stop::Failed("You stopped this. Press Retry to go on from here.".into(), String::new(), None));
                }
                phase = match p {
                    Phase::Scope => self.scope_phase(bot, &mut s),
                    Phase::Plan => self.plan_phase(bot, &mut s),
                    Phase::Revise => self.revise_phase(bot, &mut s),
                    Phase::Access => self.access_phase(bot),
                    Phase::Build => self.build_phase(bot, &mut s),
                    Phase::Verify => self.verify_phase(bot, &mut s),
                    Phase::Train => self.train_phase(bot, &mut s),
                }?;
            }
            Ok(())
        });
        match end {
            Ok(()) => s.phase = None,
            Err(Stop::NeedsUser(why, needs)) => {
                s.phase = None;
                self.home.log("setup.needs_user", json!({"reason": why}));
                self.set_status(bot, Status::AwaitingAccess, first(&why, 200));
                let rows: Vec<Value> = needs.iter().map(|n| self.need_row(n, "wrong")).collect();
                self.say(bot, if rows.is_empty() { Kind::Text } else { Kind::Access }, &format!("{why}\n\nFix that, then say “done” and I will go on."), json!({"needs": rows}));
            }
            // Nothing but a plan was asked for, so the bot simply goes on as before.
            Err(Stop::Llm(LlmError { message: why, .. }) | Stop::Failed(why, ..)) if s.phase == Some(Phase::Revise) && s.back == Status::Ready && self.put_back(bot, &mut s) =>
                self.say(bot, Kind::Error, &format!("I could not plan that change, so I work as before. {why}"), json!({})),
            Err(Stop::Llm(e)) => self.setup_failed(bot, &s, &e.message, "", needs_connection(&e.why)),
            Err(Stop::Failed(why, detail, resume)) => {
                s.phase = resume.or(s.phase);
                self.setup_failed(bot, &s, &why, &detail, false);
            }
        }
        self.keep_setup(bot, &s);
    }

    fn setup_failed(&self, bot: &mut Bot, s: &Setup, reason: &str, detail: &str, connect: bool) {
        self.set_status(bot, Status::Failed, reason);
        self.home.log("setup.failed", json!({"phase": s.phase, "reason": reason, "detail": detail}));
        let skip = detail.chars().count().saturating_sub(4000);
        let reason = if s.before.is_some() { format!("{reason}\n\nSay “cancel” to go back to how the bot was before.") } else { reason.into() };
        self.say(bot, Kind::Error, &reason, json!({"phase": s.phase, "detail": detail.chars().skip(skip).collect::<String>(), "connect": connect}));
    }

    pub fn set_status(&self, bot: &mut Bot, status: Status, detail: &str) {
        (bot.status, bot.status_detail) = (status, detail.into());
        if let Err(e) = self.home.save_bot(bot) {
            self.home.log("error", json!({"where": "save_bot", "bot_id": bot.id, "error": e}));
        }
    }

    fn setup(&self, bot: &Bot) -> Setup {
        self.home.bot_dir(&bot.id).ok().and_then(|d| self.home.read_json(&d.join("setup.json"))).unwrap_or_default()
    }
    fn keep_setup(&self, bot: &Bot, s: &Setup) {
        if let Ok(dir) = self.home.bot_dir(&bot.id) {
            let _ = self.home.write_json(&dir.join("setup.json"), s);
        }
    }

    fn say(&self, bot: &Bot, kind: Kind, text: &str, data: Value) {
        if let Err(e) = self.home.add_message(&bot.id, Role::Bot, kind, text, data) {
            self.home.log("error", json!({"where": "add_message", "bot_id": bot.id, "error": e}));
        }
    }
    fn progress(&self, bot: &Bot, phase: &str, text: &str, data: Value) {
        let mut data = data;
        data["phase"] = phase.into();
        self.say(bot, Kind::Progress, text, data);
    }

    // ---------- 1. scope ----------
    fn request(&self, bot: &Bot, s: &Setup) -> String {
        let mut lines = vec![bot.purpose.clone()];
        lines.extend(s.talk.iter().map(|(q, a)| if q.is_empty() { format!("User: {a}") } else { format!("Bot: {q}\nUser: {a}") }));
        lines.join("\n")
    }

    fn scope_answer(&self, bot: &mut Bot, text: &str) {
        let mut s = self.setup(bot);
        if !s.offer.is_empty() && is_yes(text) {
            bot.purpose = std::mem::take(&mut s.offer);
            s.talk.clear();
        } else if bot.purpose.trim().is_empty() {
            bot.purpose = text.into();
            if bot.name == "New bot" {
                bot.name = crate::engine::short_name(text);
            }
        } else {
            let asked = if !s.question.is_empty() { s.question.clone() } else if s.offer.is_empty() { String::new() } else { format!("I cannot do that. The closest thing: {}", s.offer) };
            s.talk.push((asked, text.into()));
        }
        s.question.clear();
        s.offer.clear();
        let _ = self.home.save_bot(bot);
        self.phases(bot, Phase::Scope, Some(s));
    }

    fn scope_phase(&self, bot: &mut Bot, s: &mut Setup) -> Next {
        self.progress(bot, "scope", "Reading what this bot should do", json!({}));
        let r: Scope = self.json(&Prompts { h: self }.scope(&self.request(bot, s), bot.asked_question), opts("setup.scope").max(1000))?;
        (s.summary, s.assumptions) = (r.summary.clone(), r.assumptions);
        if bot.name == crate::engine::short_name(&bot.purpose) && !r.name.trim().is_empty() && !looks_like_secret(&r.name) { // the user gave none
            bot.name = head(&r.name, 40);
        }
        let waiting = "Waiting for your answer";
        if r.verdict == "unsupported" {
            s.offer = r.closest.trim().into();
            self.set_status(bot, Status::Scoping, waiting);
            let more = if s.offer.is_empty() { "Tell me what you want instead.".into() } else { format!("The closest thing I can do: {}\n\nShall I build that? Say yes, or tell me what you want instead.", s.offer) };
            self.say(bot, Kind::Text, &format!("{}\n\n{more}", r.summary), json!({}));
            return Ok(None);
        }
        if r.verdict == "question" && !r.question.trim().is_empty() && !bot.asked_question {
            (bot.asked_question, s.question) = (true, r.question.trim().into());
            self.set_status(bot, Status::Scoping, waiting);
            self.say(bot, Kind::Text, &s.question, json!({}));
            return Ok(None);
        }
        Ok(Some(Phase::Plan))
    }

    // ---------- 2. plan ----------
    /// Asks, completes, checks. Problems go back to the LLM.
    fn ask_for_plan<T: Shape>(&self, purpose: &'static str, make: impl Fn(&Prompts, &[String], Option<&Value>) -> Vec<Msg>, draft_of: impl Fn(&mut T) -> Option<&mut Draft>,
        full: impl Fn(&Draft, &T) -> Value, said: &str, before: Option<&Plan>) -> Done<T> {
        let (mut problems, mut last): (Vec<String>, Option<Value>) = (vec![], None);
        for attempt in 0..PLAN_TRIES {
            let p = Prompts { h: self };
            let mut answer: T = self.json(&make(&p, &problems, last.as_ref()), opts(purpose).think(Think::Medium))?;
            let Some(draft) = draft_of(&mut answer) else { return Ok(answer) };
            for n in &mut draft.plan.needs { // a value the user already chose is not lost because the LLM left it out
                if let Some(old) = before.and_then(|b| b.needs.iter().find(|o| o.key == n.key && o.kind == n.kind)).filter(|_| n.value.is_null()) {
                    n.value = old.value.clone();
                }
            }
            crate::plan::drop_kept_settings(&mut draft.plan);
            self.complete_plan(draft, said, p.llm_note(), before.is_none());
            problems = self.plan_problems(&draft.plan);
            if attempt == 0 {
                problems.extend(unasked_files(&draft.plan, said));
            }
            self.home.log("setup.plan_check", json!({"ok": problems.is_empty(), "problems": problems}));
            if problems.is_empty() {
                return Ok(answer);
            }
            let draft = draft.clone();
            last = Some(full(&draft, &answer));
        }
        Err(Stop::Failed(format!("I could not make a plan that holds together. The last problem: {}.", problems[0]), problems.join("\n"), None))
    }

    fn take_plan(&self, bot: &mut Bot, s: &mut Setup, draft: Draft) {
        bot.plan = Some(draft.plan);
        bot.router = None;
        s.test_args = draft.test_args;
        self.keep_setup(bot, s);
        self.post_plan(bot);
    }

    /// The card with the steps, the access and the timing. The one confirmation.
    fn post_plan(&self, bot: &mut Bot) {
        let Some(plan) = bot.plan.clone() else { return };
        self.set_status(bot, Status::AwaitingConfirm, "Waiting for you to confirm the plan");
        let keys: Vec<Value> = plan.needs_of(NeedKind::Secret).map(|n| self.need_row(n, "")).collect();
        let change = self.setup(bot).before.is_some();
        let more = if change { " Until then the bot works as before. Say “cancel” to leave it like that." } else { "" };
        self.say(bot, Kind::Plan, &format!("{}\n\nThis is the plan. Change what you like on the card and confirm it, or just tell me what to change.{more}", plan.summary),
            json!({"plan": plan, "keys": keys, "hosts": all_hosts(self, &plan), "change": change}));
    }

    fn plan_phase(&self, bot: &mut Bot, s: &mut Setup) -> Next {
        self.progress(bot, "plan", "Working out the steps, the access it needs and the timing", json!({}));
        let request = self.request(bot, s);
        let draft: Draft = self.ask_for_plan("setup.plan", |p, problems, last| p.plan(&request, &s.summary, &s.assumptions, problems, last), |d| Some(d), |d, _| d.json(), &request, None)?;
        self.take_plan(bot, s, draft);
        Ok(None)
    }

    fn revise_phase(&self, bot: &mut Bot, s: &mut Setup) -> Next {
        self.progress(bot, "plan", "Looking at your message", json!({}));
        let Some(plan) = bot.plan.clone() else { return Ok(Some(Phase::Scope)) };
        let mut current = Draft { plan: plan.clone(), test_args: s.test_args.clone() };
        current.plan.assumptions = without_note(&plan.assumptions);
        let (request, current) = (self.request(bot, s), current.json());
        let answer = self.ask_for_plan::<Revision>("setup.revise_plan", |p, problems, last| p.revise_plan(&request, &current, &s.change, problems, last), |r| r.plan.as_mut(),
            |d, r| json!({"reply": r.reply, "plan": d.json()}), &format!("{request}\n{}", s.change), Some(&plan));
        let r = match answer {
            Ok(r) => r,
            // The confirmed or shown plan is still good.
            Err(Stop::Failed(why, ..)) => Revision { reply: format!("I could not make that change, so the plan stays as it was. {why}"), plan: None },
            Err(e) => return Err(e),
        };
        self.say(bot, Kind::Text, &r.reply, json!({}));
        match r.plan {
            Some(draft) => {
                s.talk.push((String::new(), s.change.clone()));
                self.take_plan(bot, s, draft);
            }
            None if s.back == Status::Ready => {
                self.put_back(bot, s);
            }
            None if s.back == Status::AwaitingAccess => self.set_status(bot, Status::AwaitingAccess, "Waiting for you to add the missing access"),
            None => self.set_status(bot, Status::AwaitingConfirm, "Waiting for you to confirm the plan"),
        }
        Ok(None)
    }

    // ---------- 3. access ----------
    /// One key on a card: why it is needed, where it goes, how to get it. Never its value.
    fn need_row(&self, n: &Need, state: &str) -> Value {
        let mut row = self.key_row(&n.key);
        for (k, v) in [("label", &n.label), ("how", &n.why), ("help", &n.help)] {
            if row[k].as_str().unwrap_or("").is_empty() || row["kind"] == "bot" {
                row[k] = json!(v);
            }
        }
        if row["hosts"].as_array().is_none_or(Vec::is_empty) {
            row["hosts"] = json!(n.hosts);
        }
        row["state"] = state.into();
        row["new_hosts"] = json!(self.new_hosts(n));
        row
    }

    fn access_phase(&self, bot: &mut Bot) -> Next {
        let Some(plan) = bot.plan.clone() else { return Ok(Some(Phase::Scope)) };
        let open = self.open_needs(&plan);
        if open.is_empty() {
            if plan.needs_of(NeedKind::Secret).next().is_some() {
                self.progress(bot, "access", "The keys are in place", json!({"ok": true}));
            }
            return Ok(Some(Phase::Build));
        }
        let rows: Vec<Value> = open.iter().map(|(n, state)| self.need_row(n, state)).collect();
        let names: Vec<&str> = open.iter().map(|(n, _)| n.label.as_str()).collect();
        self.set_status(bot, Status::AwaitingAccess, &format!("Waiting for {}", names.join(", ")));
        let text = if open.iter().all(|(_, s)| *s == "hosts") { "This bot wants to use a key you already saved, for a website it was not used for before. Please have a look." } else {
            "Now I need something only you can add. Paste it into the field below, not into the chat. I test it right away and then go on by myself." };
        self.say(bot, Kind::Access, text, json!({"needs": rows}));
        Ok(None)
    }

    // ---------- 4. scripts ----------
    fn build_phase(&self, bot: &mut Bot, s: &mut Setup) -> Next {
        let Some(plan) = bot.plan.clone() else { return Ok(Some(Phase::Scope)) };
        let folder = self.home.scripts_dir(&bot.id)?;
        let steps: Vec<ScriptStep> = plan.scripts().into_iter().cloned().collect();
        for old in std::fs::read_dir(&folder)?.flatten() { // left over from an earlier plan
            let name = old.file_name().to_string_lossy().into_owned();
            if name.ends_with(".js") && !steps.iter().any(|x| x.file == name) {
                std::fs::remove_file(old.path())?;
                s.written.remove(&name);
            }
        }
        for step in &steps {
            let job = fingerprint(&plan, &step.file);
            if s.written.get(&step.file) == Some(&job) && self.source(bot, &step.file).is_ok_and(|x| check::check(&x, &step.file, step.effect, &plan).is_empty()) {
                continue;
            }
            s.written.remove(&step.file);
            self.progress(bot, "script", &format!("Writing {}", step.file), json!({"file": step.file}));
            let sources = self.sources(bot, s);
            let reply = self.chat_with(opts("setup.write_script").think(Think::Medium).max(SCRIPT_TOKENS), |t| Prompts { h: self }.write_script(t, &plan, step, &sources))?;
            self.keep_clean(bot, s, step, code_of(&reply))?;
            s.written.insert(step.file.clone(), job);
            self.keep_setup(bot, s);
        }
        let text = match steps.len() {
            0 => "This bot needs no scripts of its own: ready actions do the work".into(),
            1 => "1 script passed the safety check".into(),
            n => format!("{n} scripts passed the safety check"),
        };
        self.progress(bot, "check", &text, json!({"ok": true}));
        Ok(Some(Phase::Verify))
    }

    fn source(&self, bot: &Bot, file: &str) -> Result<String, String> {
        std::fs::read_to_string(self.home.scripts_dir(&bot.id)?.join(file)).map_err(|e| format!("{file} could not be read: {e}"))
    }
    fn keep_source(&self, bot: &Bot, file: &str, source: &str) -> Done<()> {
        Ok(atomic(&self.home.scripts_dir(&bot.id)?.join(file), source, false)?)
    }
    fn sources(&self, bot: &Bot, s: &Setup) -> Sources {
        bot.plan.iter().flat_map(|p| p.scripts()).filter(|x| s.written.contains_key(&x.file)).filter_map(|x| Some((x.file.clone(), self.source(bot, &x.file).ok()?))).collect()
    }

    /// Saves a script once the checker has nothing against it. Nothing is ever run before that.
    fn keep_clean(&self, bot: &Bot, s: &mut Setup, step: &ScriptStep, source: String) -> Done<()> {
        let Some(plan) = &bot.plan else { return Ok(()) };
        let mut source = source;
        loop {
            source = check::tidy(&source);
            let mut problems = if source.trim().is_empty() { vec!["The answer was cut off or held no complete JavaScript file. Write a shorter file.".to_string()] } else { check::check(&source, &step.file, step.effect, plan) };
            let users: Vec<&str> = plan.users_of(&step.file).iter().map(|a| a.name.as_str()).collect();
            if users.len() > 1 && rx!(r"ctx\.state\.set\b").is_match(&source) {
                problems.push(format!("{} both use this file, so it must not use ctx.state: one would hide things from the other. Remove ctx.state", users.join(" and ")));
            }
            self.home.log("setup.script_check", json!({"file": step.file, "ok": problems.is_empty(), "problems": problems}));
            if problems.is_empty() {
                return self.keep_source(bot, &step.file, &source);
            }
            let fixed = self.fix(bot, s, "check", step, &source, &problems.join("\n"), "", None)?;
            if !fixed.is_empty() {
                source = fixed;
            }
        }
    }

    /// `found_by` is "check" or "run". Each has its own budget, so slips of form do not use up the repairs that real
    /// failures need.
    #[allow(clippy::too_many_arguments)]
    fn fix(&self, bot: &Bot, s: &mut Setup, found_by: &str, step: &ScriptStep, source: &str, problem: &str, trace: &str, sample: Option<&Value>) -> Done<String> {
        let Some(plan) = &bot.plan else { return Ok(String::new()) };
        let count = format!("{found_by} {}", step.file);
        let used = s.fixes.get(&count).copied().unwrap_or(0);
        let headline = problem.trim().lines().next().unwrap_or("unknown").to_string();
        if used >= MAX_FIXES {
            s.written.remove(&step.file); // Retry writes it from scratch instead of patching on
            let notes = self.notes();
            let doubtful: Vec<Need> = plan.needs_of(NeedKind::Secret).filter(|n| source.contains(&n.key) && notes.get(&n.key).is_none_or(|x| x.status != "works")).cloned().collect();
            if !doubtful.is_empty() && rx!(r"status 40[13]\b").is_match(problem) {
                return Err(Stop::NeedsUser(format!("The website refuses the key in {}: {}", step.file, head(&headline, 300)), doubtful));
            }
            return Err(Stop::Failed(format!("I could not get {} to work after {MAX_FIXES} repairs. The last problem: {}", step.file, head(&headline, 300)), format!("{problem}\n\n{trace}").trim().into(), Some(Phase::Build)));
        }
        s.fixes.insert(count, used + 1);
        self.keep_setup(bot, s);
        self.progress(bot, "script", &format!("Repairing {} ({} of {MAX_FIXES}): {}", step.file, used + 1, head(&headline, 200)), json!({"file": step.file, "ok": false}));
        let sources = self.sources(bot, s);
        let make = |t: &Target| Prompts { h: self }.fix_script(t, plan, step, &sources, source, problem, trace, sample);
        Ok(code_of(&self.chat_with(opts("setup.fix_script").think(Think::Medium).max(SCRIPT_TOKENS), make)?))
    }

    fn repair(&self, bot: &Bot, s: &mut Setup, file: &str, problem: &str, trace: &str, sample: Option<&Value>) -> Done<()> {
        let Some(step) = bot.plan.as_ref().and_then(|p| p.script(file)).cloned() else { return Ok(()) };
        let source = self.source(bot, file)?;
        let fixed = self.fix(bot, s, "run", &step, &source, problem, trace, sample)?;
        self.keep_clean(bot, s, &step, if fixed.is_empty() { source } else { fixed })
    }

    // ---------- 5. test run ----------
    /// Runs every action that has no result yet. Writes are only simulated.
    fn test_all(&self, bot: &Bot, s: &mut Setup, done: &mut BTreeMap<String, RunResult>) -> Done<()> {
        let Some(plan) = &bot.plan else { return Ok(()) };
        let mut waited = false;
        let mut doubted: Sources = vec![]; // the normal source, while a version that hides no error is tried
        let mut checked: HashSet<String> = HashSet::new();
        while let Some(a) = plan.actions.iter().find(|a| !done.contains_key(&a.name)) {
            if self.stopped(&bot.id) {
                return Err(Stop::Failed("You stopped this. Press Retry to go on from here.".into(), String::new(), None));
            }
            self.progress(bot, "verify", &format!("Testing {}", a.name), json!({}));
            let r = self.run_action(bot, &a.name, &values_for_test(a, s.test_args.get(&a.name).unwrap_or(&Map::new()), self.today()), Trigger::Verify);
            if r.ok {
                // Nothing there, or an error that was swallowed? One more run tells.
                let suspect = empty_files(&r).into_iter().filter(|f| !checked.contains(f)).find_map(|f| {
                    let source = self.source(bot, &f).ok()?;
                    Some((f, check::without_hiding(&source)?, source))
                });
                if let Some((file, open, source)) = suspect {
                    checked.insert(file.clone());
                    self.keep_source(bot, &file, &open)?;
                    doubted.push((file, source));
                    continue;
                }
                for (file, source) in doubted.drain(..) {
                    self.keep_source(bot, &file, &source)?;
                }
                done.insert(a.name.clone(), r);
                continue;
            }
            let (file, error) = (plain(r.data.get("file").unwrap_or(&Value::Null)), r.error.clone().unwrap_or_else(|| "no reason given".into()));
            doubted.retain(|(f, _)| *f != file); // it did hide an error, so the open version stays and is repaired
            if r.data.contains_key("llm_error") {
                return Err(Stop::Failed(format!("The LLM step of {} failed: {error}", a.name), String::new(), None));
            }
            match error_kind(&error) {
                "access" => return Err(Stop::NeedsUser(format!("{file} could not get in. {error}"), vec![])),
                "network" if waited => return Err(Stop::Failed(format!("{file} could not reach the network. {error}"), String::new(), None)),
                "network" => {
                    waited = true;
                    (self.sleep)(NETWORK_WAIT);
                    continue;
                }
                _ => {}
            }
            if plan.script(&file).is_none() { // a ready action or the plan itself: no script to repair
                let own = plan.needs_of(NeedKind::Secret).filter(|n| self.connector_action(&file).is_some_and(|(c, _)| c.manifest.fields.iter().any(|f| f.key == n.key))).cloned().collect::<Vec<_>>();
                if !own.is_empty() && rx!(r"status 40[13]\b").is_match(&error) {
                    return Err(Stop::NeedsUser(format!("{file} was refused. {error}"), own));
                }
                return Err(Stop::Failed(format!("The test of {} could not run: {error}", a.name), String::new(), None));
            }
            let logs: Vec<String> = r.data.get("steps").and_then(Value::as_array).and_then(|x| x.last()).and_then(|x| x["logs"].as_array()).into_iter().flatten().map(plain).collect();
            let trace = [vec![plain(r.data.get("trace").unwrap_or(&Value::Null))], logs[logs.len().saturating_sub(10)..].to_vec()].concat().join("\n"); // the logs name every web request
            let sample = r.data.get("input").map(|i| results::cut(i, 300, 3));
            self.repair(bot, s, &file, &error, trace.trim(), sample.as_ref())?;
            for other in plan.users_of(&file) { // what used the old file must run again
                done.remove(&other.name);
            }
        }
        Ok(())
    }

    fn verify_phase(&self, bot: &mut Bot, s: &mut Setup) -> Next {
        let Some(plan) = bot.plan.clone() else { return Ok(Some(Phase::Scope)) };
        let mut done = BTreeMap::new();
        self.trial.lock().unwrap().remove(&bot.id);
        self.test_all(bot, s, &mut done)?;
        let mut doubts = self.judge(bot, s, &done)?;
        let fixable: Vec<Doubt> = doubts.iter().filter(|d| plan.script(&d.file).is_some() && s.fixes.get(&format!("run {}", d.file)).copied().unwrap_or(0) < MAX_FIXES).take(2).cloned().collect();
        if !fixable.is_empty() {
            let (working, mut again) = (self.sources(bot, s), done.clone());
            let mut second = || -> Done<Vec<Doubt>> {
                for d in &fixable {
                    self.repair(bot, s, &d.file, &d.problem, "", output_of(&done, &d.file).as_ref())?;
                    for a in plan.users_of(&d.file) {
                        again.remove(&a.name);
                    }
                }
                self.test_all(bot, s, &mut again)?;
                self.judge(bot, s, &again)
            };
            match second() {
                Ok(d) => (done, doubts) = (again, d),
                Err(Stop::Failed(..)) if !self.stopped(&bot.id) => for (file, source) in working { // the judge can be wrong: go back to the scripts that ran
                    self.keep_source(bot, &file, &source)?;
                    s.written.insert(file.clone(), fingerprint(&plan, &file));
                },
                Err(e) => return Err(e),
            }
        }
        let mut text = format!("I ran everything once as a test:\n{}", plan.actions.iter().filter_map(|a| Some(tested_line(a, done.get(&a.name)?))).collect::<Vec<_>>().join("\n"));
        for n in unused_settings(&plan, &self.sources(bot, s)) {
            text += &format!("\n- The setting “{}” is not used by any step, so changing it has no effect.", n.label);
        }
        if !doubts.is_empty() {
            text += "\n\nPlease check this yourself. I am not sure it is what you want:";
            doubts.iter().for_each(|d| text += &format!("\n- {}", d.problem));
        }
        self.trial.lock().unwrap().remove(&bot.id);
        self.home.log("setup.verified", json!({"actions": done.keys().collect::<Vec<_>>(), "doubts": doubts.iter().map(|d| &d.problem).collect::<Vec<_>>()}));
        self.say(bot, Kind::Text, &text, json!({}));
        Ok(Some(Phase::Train))
    }

    fn judge(&self, bot: &Bot, s: &Setup, done: &BTreeMap<String, RunResult>) -> Done<Vec<Doubt>> {
        let Some(plan) = &bot.plan else { return Ok(vec![]) };
        let shown: Vec<Value> = plan.actions.iter().filter_map(|a| Some(json!({"action": a.name, "steps": done.get(&a.name)?.data.get("steps")}))).collect();
        let request = self.request(bot, s);
        let v: Verdict = self.json_with(opts("setup.verify").max(1000), |t| Prompts { h: self }.verify(t, &request, plan, &json!(shown)))?;
        Ok(if v.ok { vec![] } else { v.problems })
    }

    // ---------- 6. learning ----------
    fn train_phase(&self, bot: &mut Bot, s: &mut Setup) -> Next {
        let Some(plan) = bot.plan.clone() else { return Ok(Some(Phase::Scope)) };
        self.progress(bot, "train", "Learning which message needs which action", json!({}));
        if bot.router.is_none() {
            // The same actions as before the change need no new examples.
            let what = |p: &Plan| -> Vec<Value> { p.actions.iter().map(|a| json!([a.name, a.description, a.args])).collect() };
            let known = s.before.as_ref().filter(|b| what(&b.plan) == what(&plan)).and_then(|b| b.router.clone());
            let spec = match known { Some(r) => r, None => router_spec(&plan, &self.lessons(bot, &plan)?) };
            bot.router = Some(self.sift(&plan, spec));
            let _ = self.home.save_bot(bot); // a crash in the training does not cost this call again
        }
        let spec = self.train_router(&bot.id, bot.router.clone().unwrap_or_default())?;
        self.home.log("setup.ready", json!({"report": spec.report}));
        let line = router_line(&spec.report);
        bot.router = Some(spec);
        self.say(bot, Kind::Text, &line, json!({}));
        if s.before.take().is_some() {
            let _ = self.home.bot_dir(&bot.id).map(|d| std::fs::remove_dir_all(d.join(SCRIPTS_BEFORE)));
        }
        self.set_status(bot, Status::Ready, "");
        self.say(bot, Kind::Text, &ready_text(bot, &plan), json!({"ready": true}));
        Ok(None)
    }

    /// The LLM that wrote the examples sometimes puts a plain request for an action under llm_answer, and then every such
    /// message needs the LLM for good. So those that share words with an action's examples get one second look, all at
    /// once. In doubt an example stays. Without an answer all stay.
    fn sift(&self, plan: &Plan, mut spec: RouterSpec) -> RouterSpec {
        const MOST: usize = 40;
        let words: HashSet<String> = spec.examples.iter().filter(|e| e.label != LLM_ANSWER).flat_map(|e| gist(&e.text)).collect();
        let close: Vec<String> = spec.examples.iter().filter(|e| e.label == LLM_ANSWER && gist(&e.text).iter().any(|w| words.contains(w))).map(|e| e.text.clone()).take(MOST).collect();
        if close.is_empty() {
            return spec;
        }
        let shape = json!({"type": "object", "properties": {"requests": {"type": "array", "items": {"type": "integer"}}}, "required": ["requests"]});
        let wrong: HashSet<&String> = match self.json_value(&Prompts { h: self }.sift(plan, &close), &shape, opts("setup.sift").max(500)) {
            Ok(v) => v["requests"].as_array().into_iter().flatten().filter_map(|n| close.get((n.as_u64()? as usize).checked_sub(1)?)).collect(),
            Err(e) => {
                self.home.log("error", json!({"where": "setup.sift", "error": e.message}));
                return spec;
            }
        };
        let left = spec.examples.iter().filter(|e| e.label == LLM_ANSWER).count() - wrong.len();
        self.home.log("setup.sift", json!({"looked_at": close.len(), "wrong": wrong}));
        if left >= FEW_EXAMPLES {
            spec.examples.retain(|e| e.label != LLM_ANSWER || !wrong.contains(&e.text));
        }
        spec
    }

    fn lessons(&self, bot: &Bot, plan: &Plan) -> Answer<Lessons> {
        let mut said: Vec<String> = self.home.messages(&bot.id, 0).into_iter().filter(|m| m.role == Role::User).map(|m| m.text).collect();
        if said.is_empty() {
            said.push(bot.purpose.clone());
        }
        let per_action = (160 / plan.actions.len().max(1)).clamp(12, 24);
        let actions: Vec<Action> = plan.actions.iter().map(|a| Action { description: without_timing(&a.description), ..a.clone() }).collect();
        let labels: Vec<String> = plan.actions.iter().map(|a| a.name.clone()).chain([LLM_ANSWER.to_string()]).collect();
        let (mut draft, mut few) = (Lessons::default(), vec![]);
        for _ in 0..2 {
            let prompt = Prompts { h: self }.router(&said[said.len().saturating_sub(20)..], &actions, per_action, &few);
            let more = match self.json_value(&prompt, &Lessons::schema(), opts("setup.router").max(500 + 20 * (per_action * labels.len() + 45))) {
                Ok(more) => Lessons::read(more),
                // The bot is built and tested by now. With few examples the LLM picks the action more often, and that is better than no bot.
                Err(e) if matches!(e.why, crate::wire::Why::BadReply | crate::wire::Why::BadFormat | crate::wire::Why::TooLong) => {
                    self.home.log("error", json!({"where": "setup.router", "error": format!("{e:?}")}));
                    break;
                }
                Err(e) => return Err(e.into()),
            };
            if draft.instructions.is_empty() {
                draft.instructions = more.instructions;
            }
            for (k, v) in more.descriptions {
                draft.descriptions.entry(k).or_insert(v);
            }
            for (k, v) in more.examples {
                draft.examples.entry(k).or_default().extend(v);
            }
            let (kept, dropped) = clean_examples(plan, &draft);
            self.home.log("setup.examples", json!({"kept": kept.iter().map(|(l, r)| json!([l, r.len()])).collect::<Vec<_>>(), "dropped": dropped}));
            few = kept.into_iter().filter(|(_, rows)| rows.len() < FEW_EXAMPLES).map(|(l, _)| l).collect();
            if few.is_empty() {
                break;
            }
        }
        self.more_lessons(plan, &said, &actions, &mut draft);
        Ok(draft)
    }

    /// One more request, for the messages that people type and the first round misses. Measured with the original Laya: right
    /// on 71.7 instead of 65.4% of 448 messages to eight new bots, and on 75.6 instead of 71.4% of 1,347 messages that real
    /// people wrote. A bot also works without it, so a failure here does not stop the setup.
    fn more_lessons(&self, plan: &Plan, said: &[String], actions: &[Action], draft: &mut Lessons) {
        const SHOWN: usize = 12;
        const PER_OPTION: usize = 12;
        let so_far: Vec<(String, Vec<String>)> = clean_examples(plan, draft).0.into_iter().map(|(l, rows)| (l, rows.into_iter().take(SHOWN).collect())).collect();
        let prompt = Prompts { h: self }.router_more(&said[said.len().saturating_sub(20)..], actions, &so_far);
        match self.json_value(&prompt, &Lessons::more_schema(), opts("setup.router_more").max(500 + 20 * PER_OPTION * (actions.len() + 1))) {
            Ok(more) => {
                let more = Lessons::read(more).examples;
                self.home.log("setup.more_examples", json!(more.iter().map(|(l, rows)| (l.clone(), json!(rows.len()))).collect::<Map<_, _>>()));
                for (k, v) in more {
                    draft.examples.entry(k).or_default().extend(v);
                }
            }
            Err(e) => self.home.log("error", json!({"where": "setup.router_more", "error": format!("{e:?}")})),
        }
    }
}

/// Changes when the job of a file changes, not when only a setting's value does.
fn fingerprint(plan: &Plan, file: &str) -> String {
    let access: Vec<Value> = plan.needs.iter().map(|n| json!([n.key, n.kind, n.access])).collect();
    let text = json!([plan.users_of(file), access, plan.hosts, plan.tools]).to_string();
    Sha256::digest(text).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// The last code block of a reply, or "" when it was cut off or holds no script.
pub fn code_of(reply: &str) -> String {
    if reply.contains(CUT_OFF) {
        return String::new();
    }
    let code = rx!(r"(?s)```(?:javascript|js|typescript|ts)?[ \t]*\n(.*?)```").captures_iter(reply).last().map_or(reply.to_string(), |m| m[1].to_string());
    if rx!(r"\bfunction\s+run\s*\(|\brun\s*=").is_match(&code) { format!("{}\n", code.trim()) } else { String::new() }
}

/// Scripts that had something to work on, or start the action, and still returned an empty list.
fn empty_files(r: &RunResult) -> Vec<String> {
    let steps = r.data.get("steps").and_then(Value::as_array);
    steps.into_iter().flatten().enumerate().filter(|(i, x)| x["kind"] == "script" && x["has_items"] != false && x["items_out"] == 0 && (*i == 0 || x["items_in"] != 0)).map(|(_, x)| plain(&x["file"])).collect()
}

/// What the file returned in the test, so its repair sees real data.
fn output_of(done: &BTreeMap<String, RunResult>, file: &str) -> Option<Value> {
    done.values().filter_map(|r| r.data.get("steps")?.as_array()).flatten().find(|x| x["file"] == file).map(|x| json!({"your_output": x["sample"]}))
}

// ---------- chat text ----------
/// What the test run really did, in one line.
pub fn tested_line(action: &Action, r: &RunResult) -> String {
    let none = vec![];
    let steps = r.data.get("steps").and_then(Value::as_array).unwrap_or(&none);
    let found = steps.first().and_then(|s| s["items_out"].as_u64());
    if found == Some(0) && steps[0]["has_items"] != false {
        let rest = if action.steps.len() > 1 { ", so the steps after that had nothing to work on and are not tested yet." } else { "." };
        return format!("- **{}**: works, but found nothing just now{rest}", action.name);
    }
    let found = found.filter(|n| *n > 0).map(|n| format!(" and found {n} item{}", if n == 1 { "" } else { "s" })).unwrap_or_default();
    let mut line = format!("- **{}**: really ran{found}.", action.name);
    let would: Vec<String> = steps.iter().filter_map(|s| s["logs"].as_array()).flatten().filter_map(Value::as_str).filter_map(|x| x.strip_prefix("[test run]")).map(|x| x.trim().trim_end_matches('.').into()).collect();
    if let Some(w) = would.first() {
        line += &format!(" Only simulated: {w}{}.", if would.len() > 1 { format!(" (and {} more)", would.len() - 1) } else { String::new() });
    }
    for (done, step) in steps.iter().zip(&action.steps) {
        if step.only_ok() && done["items_in"] == 0 {
            line += &format!(" The LLM marked no item as ok, so {} had nothing to do and is not tested yet.", step.name().unwrap_or("the next step"));
        }
    }
    line
}

/// How the bot will decide, with the numbers from its own examples.
fn router_line(report: &Map<String, Value>) -> String {
    let engine = report.get("engine").and_then(Value::as_str).unwrap_or("");
    let who = match engine.split(' ').next() {
        Some("jev") => "Jev",
        Some("laya") => "Laya",
        _ => "the built-in classifier",
    };
    let percent = |k: &str| report.get(k).and_then(Value::as_f64).map(|v| format!("{:.0}%", v * 100.0));
    let mut line = match percent("accuracy") {
        None => "There were too few example messages to measure how well the bot picks the right action.".into(),
        Some(p) => {
            let alone = percent("alone").map(|a| format!(" It is sure enough to decide alone in {a} of them; the LLM decides the rest.")).unwrap_or_default();
            format!("On {} example messages, {who} picked the right action {p} of the time.{alone} Real messages are less tidy, so expect a bit less.", report.get("examples").map(plain).unwrap_or_default())
        }
    };
    if engine.is_empty() {
        line += " With a Jev key or Laya, more messages are decided without the LLM: see Connections.";
    }
    for w in report.get("warnings").and_then(Value::as_array).into_iter().flatten() {
        line += &format!("\n- Note: {}", plain(w));
    }
    line
}

/// "The user wants the new bugs" as "The new bugs".
pub fn in_short(description: &str) -> String {
    upper_first(rx!(r"(?i)^the user (?:wants|asks)(?: to)?\s+").replace(description.trim(), "").trim_end_matches('.'))
}

fn ready_text(bot: &Bot, plan: &Plan) -> String {
    let mut lines = vec![format!("**{} is ready.** You can ask for:", bot.name)];
    lines.extend(plan.actions.iter().map(|a| format!("- {}", in_short(&a.description))));
    let running: Vec<String> = plan.schedules.iter().filter(|s| s.enabled).filter_map(|s| Some(format!("- {}: {}", in_short(&plan.action(&s.action)?.description), when(s)))).collect();
    if running.is_empty() {
        lines.extend([String::new(), "It runs only when you ask. No schedule is on.".into()]);
    } else {
        lines.extend([String::new(), "It also runs by itself:".into()]);
        lines.extend(running);
    }
    lines.join("\n")
}
