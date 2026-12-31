//! Everything the interface can ask for: one function, a name and JSON in, JSON out. The desktop shell and the test
//! server both use it. An error is a sentence for the user.

use std::path::PathBuf;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};

use crate::app::Harness;
use crate::args;
use crate::builder::SECRET_PLACEHOLDER;
use crate::catalogue::{CUSTOM, CUSTOM_KEY, LMSTUDIO, OLLAMA};
use crate::certainty::Certainty;
use crate::connections::Verdict;
use crate::decide::{Decider, JEV_KEY, LAYA_KEY, LAYA_URL};
use crate::engine::{short_name, Trigger};
use crate::home::{new_id, with_scope, Scope};
use crate::llm::describe;
use crate::models::{Bot, Kind, Plan, Role, Schedule, Status};
use crate::net::own_server;
use crate::phone::{Phone, PHONE_KEY};
use crate::plan::{looks_like_secret, schedule_problems};
use crate::scheduler::Scheduler;
use crate::settings::{CustomServer, EngineKind, ModelChoice};
use crate::text::{head, plain};
use crate::wire::Style;
use crate::workers::Workers;

const TOO_LONG: usize = 20_000;

/// Kept with a message from the phone, so its answer goes there and the window can say where it came from.
fn from_where(input: &Value) -> Value {
    match (&input["from"], input["topic"].as_i64()) {
        (Value::String(f), Some(topic)) if f == "phone" => json!({"from": f, "topic": topic}),
        (Value::String(f), None) if f == "phone" => json!({"from": f}),
        _ => json!({}),
    }
}

#[derive(Clone)]
pub struct App(Arc<Parts>);

struct Parts {
    h: Harness,
    workers: Workers,
    scheduler: Scheduler,
    phone: Phone,
}

type Out = Result<Value, String>;

impl App {
    pub fn new(h: Harness) -> App {
        let workers = Workers::default();
        App(Arc::new(Parts { scheduler: Scheduler::new(h.clone(), workers.clone()), phone: Phone::new(&h.home), workers, h }))
    }
    pub fn harness(&self) -> &Harness {
        &self.0.h
    }
    pub fn scheduler(&self) -> &Scheduler {
        &self.0.scheduler
    }
    pub fn busy(&self) -> bool {
        self.0.workers.any_busy()
    }
    pub(crate) fn at_work(&self, bot_id: &str) -> bool {
        self.0.workers.busy(bot_id)
    }
    pub(crate) fn phone(&self) -> &Phone {
        &self.0.phone
    }

    /// After the window is there: repairs what a restart cut off, then starts the schedules.
    pub fn start(&self) {
        self.recover();
        self.0.h.recover_mcp();
        self.0.scheduler.start();
        self.phone_start();
        let h = self.harness().clone();
        std::thread::spawn(move || h.check_decider());
        self.learn_again();
    }

    /// A set-up or an answer that a restart cut off is shown as such, instead of hanging forever.
    pub fn recover(&self) {
        let h = self.harness();
        for mut bot in h.home.list_bots() {
            let rows = h.home.messages(&bot.id, 0);
            let last = rows.last();
            let unanswered = last.is_none_or(|m| m.role == Role::User || m.kind == Kind::Progress);
            if bot.status == Status::Scoping && unanswered && h.undo_change(&mut bot) {
                let _ = h.home.add_message(&bot.id, Role::System, Kind::Error, "The app was closed before I could plan that change, so I work as before. Please ask for it again.", json!({}));
            } else if bot.status.at_work() || bot.status == Status::Scoping && unanswered {
                self.fail(&mut bot, "The app was closed during set-up. Press Retry to continue.");
            } else if last.is_some_and(|m| m.role == Role::User) {
                let _ = h.home.add_message(&bot.id, Role::System, Kind::Error, "The app was closed before I could answer that. Please send it again.", json!({}));
            }
        }
    }

    fn fail(&self, bot: &mut Bot, why: &str) {
        let h = self.harness();
        h.set_status(bot, Status::Failed, why);
        let _ = h.home.add_message(&bot.id, Role::System, Kind::Error, why, json!({}));
    }

    /// Jev or Laya came, went or changed: every bot that is ready learns again, one after the other in its own queue.
    fn learn_again(&self) {
        for bot in self.harness().home.list_bots().into_iter().filter(|b| b.status == Status::Ready) {
            if bot.router.as_ref().is_some_and(|r| self.harness().router_is_old(&bot.id, r)) {
                self.enqueue(&bot.id, Some(Status::Ready), |h, bot| h.learn_again(bot));
            }
        }
    }

    /// Runs `work` in the bot's queue. The status is checked again there, so a double click does nothing.
    fn enqueue(&self, bot_id: &str, status: Option<Status>, work: impl FnOnce(&Harness, &mut Bot) + Send + 'static) {
        let (me, id) = (self.clone(), bot_id.to_string());
        self.0.workers.submit(bot_id, Box::new(move || {
            let h = me.harness();
            h.stop(&id, false);
            let Ok(mut bot) = h.home.load_bot(&id) else { return };
            if status.is_some_and(|s| s != bot.status) {
                return;
            }
            let end = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| with_scope(Scope { bot_id: Some(id.clone()), ..Scope::default() }, || work(h, &mut bot))));
            if let Err(e) = end {
                let said = e.downcast_ref::<String>().cloned().or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string())).unwrap_or_default();
                h.home.log("error", json!({"where": "worker", "bot_id": id, "error": said}));
                h.doing.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                let why = "Something went wrong inside the app. The log has the details.";
                let Ok(mut bot) = h.home.load_bot(&id) else { return };
                if bot.status == Status::Ready {
                    let _ = h.home.add_message(&id, Role::System, Kind::Error, why, json!({}));
                } else {
                    me.fail(&mut bot, &format!("{why} Press Retry to continue."));
                }
            }
        }));
    }

    // ---------- views ----------
    fn load(&self, id: &str, status: Option<Status>) -> Result<Bot, String> {
        let bot = Some(id).filter(|_| !self.0.workers.closed(id)).and_then(|id| self.harness().home.load_bot(id).ok()).ok_or("There is no such bot.")?;
        match status {
            Some(s) if s != bot.status => Err(format!("Not possible now: the bot is {}.", bot.status.words())),
            _ => Ok(bot),
        }
    }

    fn detail(&self, bot: &Bot) -> String {
        self.harness().doing(&bot.id).unwrap_or_else(|| bot.status_detail.clone())
    }

    fn view(&self, bot: &Bot) -> Value {
        let mut v = json!(bot);
        v["status_words"] = bot.status.words().into();
        v["status_detail"] = self.detail(bot).into();
        v["busy"] = self.0.workers.busy(&bot.id).into();
        (v["seq"], v["last_at"]) = { let (seq, at) = self.harness().home.last_message(&bot.id); (seq.into(), at.into()) };
        v["next_runs"] = json!(self.0.scheduler.next(bot));
        if let Some(r) = v["router"].as_object_mut() { // hundreds of examples; the interface needs only the numbers
            r.shift_remove("examples");
        }
        v
    }

    fn status(&self) -> Value {
        let h = self.harness();
        let settings = h.home.settings();
        let model = match h.target() {
            Ok(t) => {
                let mut v = describe(&t);
                v["key"] = t.provider.key_name.as_deref().filter(|_| !t.provider.local && t.provider.id != CUSTOM).map(|k| h.home.key(k).is_some().into()).unwrap_or(Value::Bool(true));
                v
            }
            Err(_) => Value::Null,
        };
        json!({"model": model, "decisions": self.decisions(), "welcomed": settings.welcomed, "version": env!("CARGO_PKG_VERSION"), "folder": h.home.dir()})
    }

    fn decisions(&self) -> Value {
        let h = self.harness();
        let e = h.home.settings().engine;
        let using = match h.decider() {
            Some(Decider::Jev { model, .. }) => json!({"id": "jev", "name": "Jev", "about": model}),
            Some(Decider::Laya { url, .. }) => json!({"id": "laya", "name": "Laya", "about": url}),
            Some(Decider::Own { folder }) => json!({"id": "laya", "name": "Laya", "about": "inside the app", "tuned": Certainty::read(&folder).is_some()}),
            None => json!({"id": "llm", "name": "LLM", "about": "Clear messages are decided by the built-in classifier, the rest by the LLM."}),
        };
        json!({"trouble": *h.decider_trouble.lock().unwrap(), "kind": e.kind, "laya_folder": e.laya_folder, "laya_url": e.laya_url, "jev_model": e.jev_model, "using": using, "jev_key": h.key_row(JEV_KEY), "laya_key": h.key_row(LAYA_KEY), "usual_laya_url": LAYA_URL})
    }

    // ---------- the one door ----------
    pub fn call(&self, command: &str, input: Value) -> Out {
        let result = self.run(command, input);
        if let Err(e) = &result {
            self.harness().home.log("api.refused", json!({"command": command, "error": e}));
        }
        result
    }

    fn run(&self, command: &str, input: Value) -> Out {
        fn read<T: DeserializeOwned>(input: Value) -> Result<T, String> {
            serde_json::from_value(input).map_err(|e| format!("The app sent something it should not: {e}"))
        }
        let h = self.harness();
        let text = |k: &str| input[k].as_str().unwrap_or("").trim().to_string();
        let ok = || Ok(json!({"ok": true}));
        match command {
            "status" => Ok(self.status()),
            "welcomed" => {
                let mut s = h.home.settings();
                s.welcomed = true;
                h.home.save_settings(&s)?;
                ok()
            }

            // ----- bots -----
            "bots" => Ok(h.home.list_bots().iter().filter(|b| !self.0.workers.closed(&b.id)).map(|b| self.view(b)).collect::<Vec<_>>().into()),
            "bot" => Ok(self.view(&self.load(&text("id"), None)?)),
            "create" => self.create(&text("purpose"), &text("name"), from_where(&input)),
            "rename" => {
                let mut bot = self.load(&text("id"), None)?;
                let name = head(&text("name"), 60);
                if name.is_empty() || looks_like_secret(&name) {
                    return Err("Please write a short name.".into());
                }
                if self.0.workers.busy(&bot.id) {
                    return Err("The bot is busy. Try again in a moment.".into());
                }
                bot.name = name;
                h.home.save_bot(&mut bot)?;
                Ok(self.view(&bot))
            }
            "delete" => {
                let bot = self.load(&text("id"), None)?;
                h.stop(&bot.id, true);
                let (h2, id) = (h.clone(), bot.id.clone());
                self.0.workers.close(&bot.id, Box::new(move || { // after the running job, which still writes there
                    h2.routers.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                    if let Err(e) = h2.home.trash_bot(&id) {
                        h2.home.log("error", json!({"where": "trash_bot", "bot_id": id, "error": e}));
                    }
                }));
                ok()
            }
            "messages" => {
                let id = text("id");
                let busy = self.0.workers.busy(&id); // read first: busy=false then means the last reply is already in the list
                let bot = self.load(&id, None)?;
                Ok(json!({"messages": h.home.messages(&id, input["after"].as_u64().unwrap_or(0)), "busy": busy, "status": bot.status, "status_words": bot.status.words(), "status_detail": self.detail(&bot)}))
            }
            "send" => self.send(&text("id"), &text("text"), from_where(&input)),
            "stop" => {
                let bot = self.load(&text("id"), None)?;
                if self.0.workers.busy(&bot.id) {
                    h.stop(&bot.id, true);
                }
                ok()
            }
            "confirm" => {
                let bot = self.load(&text("id"), Some(Status::AwaitingConfirm))?;
                let values: Map<String, Value> = read(input.get("values").cloned().unwrap_or(json!({})))?;
                let schedules = input.get("schedules").filter(|s| s.is_array()).cloned();
                self.enqueue(&bot.id, Some(Status::AwaitingConfirm), move |h, b| h.confirm_plan(b, &values, schedules.as_ref()));
                ok()
            }
            "recheck" => {
                let bot = self.load(&text("id"), Some(Status::AwaitingAccess))?;
                self.enqueue(&bot.id, Some(Status::AwaitingAccess), |h, b| h.recheck_access(b));
                ok()
            }
            "retry" => {
                let bot = self.load(&text("id"), Some(Status::Failed))?;
                self.enqueue(&bot.id, Some(Status::Failed), |h, b| h.retry_setup(b));
                ok()
            }
            "run" => {
                let bot = self.load(&text("id"), Some(Status::Ready))?;
                let (name, given): (String, Map<String, Value>) = (text("action"), read(input.get("args").cloned().unwrap_or(json!({})))?);
                let action = bot.action(&name).ok_or(format!("This bot has no action called {name}."))?;
                let (_, missing) = args::complete(&action.args, &given, h.today()).map_err(|e| format!("{e}."))?;
                if !missing.is_empty() {
                    return Err(format!("Please fill in: {}.", missing.iter().map(|m| m.description.as_str()).collect::<Vec<_>>().join(", ")));
                }
                self.enqueue(&bot.id, Some(Status::Ready), move |h, b| h.run_and_tell(b, &name, &given, Trigger::Button, |r| Some(h.in_words(r))));
                ok()
            }
            "bot_web" => {
                let mut bot = self.load(&text("id"), None)?;
                if self.0.workers.busy(&bot.id) {
                    return Err("The bot is busy. Try again in a moment.".into());
                }
                bot.no_web = input["on"] != true;
                h.home.save_bot(&mut bot)?;
                Ok(self.view(&bot))
            }
            "schedules" => {
                let mut bot = self.load(&text("id"), Some(Status::Ready))?;
                if self.0.workers.busy(&bot.id) {
                    return Err("The bot is busy. Try again in a moment.".into());
                }
                let rows: Vec<Schedule> = read(input["schedules"].clone())?;
                let plan: &mut Plan = bot.plan.as_mut().ok_or("This bot has no plan yet.")?;
                if let Some(p) = schedule_problems(plan, &rows, h.today()).first() {
                    return Err(crate::text::upper_first(p) + ".");
                }
                plan.schedules = rows;
                h.home.save_bot(&mut bot)?;
                Ok(self.view(&bot))
            }
            "scripts" => {
                let bot = self.load(&text("id"), None)?;
                let mut files: Vec<(String, String)> = std::fs::read_dir(h.home.scripts_dir(&bot.id)?).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "js"))
                    .filter_map(|p| Some((p.file_name()?.to_string_lossy().into_owned(), std::fs::read_to_string(&p).ok()?))).collect();
                files.sort();
                Ok(files.into_iter().map(|(name, source)| json!({"name": name, "source": source})).collect::<Vec<_>>().into())
            }
            "logs" => {
                let some = |k: &str| Some(text(k)).filter(|t| !t.is_empty());
                Ok(h.home.events(some("id").as_deref(), some("run_id").as_deref(), some("kind").as_deref(), input["limit"].as_u64().unwrap_or(200).clamp(1, 1000) as usize).into())
            }

            // ----- connections -----
            "connections" => Ok(h.connection_list()),
            "key_save" => {
                let (name, value) = (text("name"), plain(&input["value"]));
                let verdict = h.save_key(&name, &value)?;
                self.after_access(&name);
                Ok(json!({"works": matches!(verdict, Verdict::Works(_)), "said": verdict.text(), "key": h.key_row(&name)}))
            }
            "key_test" => {
                let verdict = h.test_key(&text("name"))?;
                Ok(json!({"works": matches!(verdict, Verdict::Works(_)), "said": verdict.text(), "key": h.key_row(&text("name"))}))
            }
            "key_remove" => {
                h.remove_key(&text("name"))?;
                if text("name") == PHONE_KEY {
                    self.phone_key_changed();
                }
                self.learn_again();
                Ok(json!({"key": h.key_row(&text("name"))}))
            }
            "key_allow" => {
                let hosts: Vec<String> = read(input["hosts"].clone())?;
                h.allow_hosts(&text("name"), &hosts)?;
                self.after_access(&text("name"));
                ok()
            }
            "connector_on" => {
                h.turn_connector(&text("id"), input["on"] == true)?;
                Ok(h.connection_list())
            }
            "connector_value" => {
                h.set_connector_value(&text("id"), &text("name"), &text("value"))?;
                Ok(h.connection_list())
            }
            "connector_test" => h.test_connector(&text("id"), None).map(|said| json!({"said": said})),
            "connector_add" => {
                let c = h.add_connector(&PathBuf::from(text("folder")))?;
                Ok(h.connector_row(&c))
            }
            "connector_remove" => {
                h.remove_connector(&text("id"))?;
                Ok(h.connection_list())
            }
            "mcp_add" => {
                let s = h.add_mcp(&text("url"), &text("name"))?;
                let said = h.refresh_mcp(&s.id).unwrap_or_else(|e| e);
                if input["tick"] == true { // from the app's own list: the user asked for it to be used, so its reading tools are on
                    let reads: Vec<String> = h.mcp_servers().iter().filter(|x| x.id == s.id).flat_map(|x| &x.tools).filter(|t| !t.writes).map(|t| t.name.clone()).collect();
                    h.allow_mcp_tools(&s.id, &reads)?;
                }
                Ok(json!({"id": s.id, "said": said}))
            }
            "mcp_remove" => h.remove_mcp(&text("id")).and_then(|()| ok()),
            "mcp_tools" => h.allow_mcp_tools(&text("id"), &read::<Vec<String>>(input["names"].clone())?).and_then(|()| ok()),
            "mcp_refresh" => h.refresh_mcp(&text("id")).map(|said| json!({"said": said})),
            "mcp_sign_in" => h.sign_in_mcp(&text("id")).and_then(|()| ok()),
            "mcp_change" => h.change_mcp(&text("id"), input["client_id"].as_str(), input["sign_out"] == true).and_then(|()| ok()),

            // ----- the model -----
            "providers" => Ok(self.providers()),
            "models" => self.models(&text("provider")),
            "model_set" => {
                let choice: ModelChoice = read(json!({"provider": text("provider"), "model": text("model"), "context": input["context"].as_u64(), "per_minute": input["per_minute"].as_u64()}))?;
                if choice.model.is_empty() {
                    return Err("Please choose a model.".into());
                }
                h.target_of(&choice).map_err(|e| e.message)?;
                let mut s = h.home.settings();
                s.model = Some(choice.clone());
                h.home.save_settings(&s)?;
                h.ask_window(&choice);
                h.home.log("model.set", json!({"provider": choice.provider, "model": choice.model}));
                self.go_on_with_model();
                Ok(self.status())
            }
            "custom_set" => {
                let url = text("url").trim_end_matches('/').to_string();
                if !own_server(&url) {
                    return Err("The address must start with https://, or be on this computer or your own network, such as http://127.0.0.1:8080/v1.".into());
                }
                let style: Style = read(input.get("style").cloned().unwrap_or(json!("open_ai")))?;
                let mut s = h.home.settings();
                if s.custom.as_ref().is_some_and(|c| c.url != url) {
                    h.remove_key(CUSTOM_KEY)?; // a key never follows to another address
                }
                s.custom = Some(CustomServer { name: Some(text("name")).filter(|n| !n.is_empty()).unwrap_or("Your own server".into()), url, style });
                h.home.save_settings(&s)?;
                self.models(CUSTOM)
            }
            "catalogue_refresh" => {
                let found = crate::catalogue::Catalogue::refresh(&h.home, h.net.as_ref())?;
                h.reload_catalogue();
                Ok(json!({"providers": found.count().0, "models": found.count().1}))
            }

            // ----- who decides -----
            "decisions" => Ok(self.decisions()),
            "decisions_set" => {
                let mut s = h.home.settings();
                if let Some(kind) = input.get("kind") {
                    s.engine.kind = read(kind.clone())?;
                }
                if input["laya_folder"].is_string() {
                    let folder = text("laya_folder").trim().to_string();
                    if !folder.is_empty() {
                        h.test_decider(&Decider::Own { folder: folder.clone().into() })?;
                    }
                    s.engine.laya_folder = folder;
                }
                if input["laya_url"].is_string() {
                    let url = text("laya_url").trim_end_matches('/').to_string();
                    if !url.is_empty() {
                        if !own_server(&url) {
                            return Err("The address must be on this computer or your own network, such as http://127.0.0.1:8000, or start with https://.".into());
                        }
                        let key = h.home.key(LAYA_KEY).filter(|_| url == s.engine.laya_url);
                        h.test_decider(&Decider::Laya { url: url.clone(), key })?;
                    }
                    s.engine.laya_url = url;
                }
                h.home.save_settings(&s)?;
                h.decider_trouble.lock().unwrap().clear();
                self.learn_again();
                Ok(self.decisions())
            }
            // Is the one in use there? If it came back, bots that learned without it learn again.
            "decisions_check" => {
                h.check_decider();
                if h.decider_trouble.lock().unwrap().is_empty() {
                    self.learn_again();
                }
                Ok(self.decisions())
            }
            // Is Laya on this computer: its weights in a usual folder, or a server at its usual address?
            "laya_find" => {
                let mut s = h.home.settings();
                let own = h.usual_laya_folders().into_iter().find_map(|f| Some((h.test_decider(&Decider::Own { folder: f.clone() }).ok()?, f)));
                let said = if let Some((said, folder)) = own {
                    s.engine.laya_folder = folder.display().to_string();
                    said
                } else {
                    let said = h.test_decider(&Decider::Laya { url: LAYA_URL.into(), key: h.home.key(LAYA_KEY) })?;
                    s.engine.laya_url = LAYA_URL.into();
                    said
                };
                if s.engine.kind == EngineKind::Llm {
                    s.engine.kind = EngineKind::Auto;
                }
                h.home.save_settings(&s)?;
                self.learn_again();
                Ok(json!({"said": said, "decisions": self.decisions()}))
            }

            // ----- the phone -----
            "phone" => Ok(self.phone_state()),
            "phone_on" => {
                self.phone_switch(input["on"] == true);
                Ok(self.phone_state())
            }
            "phone_link" => self.phone_link(),
            "phone_accept" => {
                self.phone_accept(&text("id"), input["yes"] == true)?;
                Ok(self.phone_state())
            }
            "phone_forget" => {
                self.phone_forget();
                Ok(self.phone_state())
            }

            "doctor" => Ok(json!(h.doctor())),
            "open" => {
                let url = text("url");
                if !url.starts_with("https://") {
                    return Err("Only https pages are opened.".into());
                }
                (h.open)(&url)?;
                ok()
            }
            other => Err(format!("The app does not know {other:?}.")),
        }
    }

    // ---------- bots ----------
    fn create(&self, purpose: &str, name: &str, from: Value) -> Out {
        let h = self.harness();
        if purpose.len() > TOO_LONG {
            return Err("That is too long. A few sentences are enough.".into());
        }
        let leaked = looks_like_secret(purpose) || looks_like_secret(name);
        let (purpose, name) = if leaked { ("", "") } else { (purpose, name) };
        let name = if name.is_empty() { short_name(purpose) } else { head(name, 60) };
        let mut bot = Bot::new(new_id("bot"), name, purpose.into());
        h.home.save_bot(&mut bot)?;
        if leaked || !purpose.is_empty() {
            h.home.add_message(&bot.id, Role::User, Kind::Text, if leaked { SECRET_PLACEHOLDER } else { purpose }, from)?;
        }
        self.enqueue(&bot.id, None, move |h, b| {
            if leaked {
                h.warn_secret(b);
            }
            h.start_setup(b);
        });
        Ok(self.view(&bot))
    }

    fn send(&self, id: &str, text: &str, from: Value) -> Out {
        let h = self.harness();
        self.load(id, None)?;
        if text.is_empty() {
            return Err("The message is empty.".into());
        }
        if text.len() > TOO_LONG {
            return Err("That message is too long.".into());
        }
        let leaked = looks_like_secret(text);
        let stored = h.home.add_message(id, Role::User, Kind::Text, if leaked { SECRET_PLACEHOLDER } else { text }, from)?;
        let (message, text) = (stored.clone(), text.to_string());
        self.enqueue(id, None, move |h, bot| match bot.status {
            Status::Ready if leaked => h.warn_secret(bot),
            Status::Ready => if let Some(change) = h.on_message(bot, &message, &text) {
                h.change_bot(bot, &change);
            },
            _ => h.setup_message(bot, &text),
        });
        Ok(json!({"message": stored}))
    }

    /// A key was saved or allowed: the bots that waited for it go on by themselves.
    fn after_access(&self, name: &str) {
        let h = self.harness();
        for id in h.bots_waiting_for(name) {
            let ready = h.home.load_bot(&id).ok().and_then(|b| b.plan).is_some_and(|p| h.open_needs(&p).is_empty());
            if ready {
                self.enqueue(&id, Some(Status::AwaitingAccess), |h, b| h.recheck_access(b));
            }
        }
        let info = h.key_info(name);
        match info.kind.as_str() {
            "llm" => self.go_on_with_model(),
            "engine" => self.learn_again(),
            "phone" => self.phone_key_changed(),
            _ => {}
        }
    }

    /// Set-ups that stopped because no model answered go on once there is one.
    fn go_on_with_model(&self) {
        let h = self.harness();
        if h.target().is_err() {
            return;
        }
        for bot in h.home.list_bots().into_iter().filter(|b| b.status == Status::Failed) {
            if h.home.messages(&bot.id, 0).last().is_some_and(|m| m.kind == Kind::Error && m.data.get("connect") == Some(&json!(true))) {
                self.enqueue(&bot.id, Some(Status::Failed), |h, b| h.retry_setup(b));
            }
        }
    }

    // ---------- models ----------
    fn providers(&self) -> Value {
        let h = self.harness();
        let settings = h.home.settings();
        let catalogue = h.catalogue();
        let mut all: Vec<_> = [OLLAMA, LMSTUDIO].iter().filter_map(|id| catalogue.provider(id, None)).chain(catalogue.providers()).collect();
        all.extend(catalogue.provider(CUSTOM, settings.custom.as_ref()));
        let mut seen = std::collections::HashSet::new();
        let rows: Vec<Value> = all.iter().filter(|p| seen.insert(p.id.clone())).map(|p| json!({
            "id": p.id, "name": p.name, "local": p.local, "known": crate::catalogue::Catalogue::is_known(&p.id), "key_name": p.key_name, "key_page": p.key_page, "address": p.base,
            "set": p.id == CUSTOM || p.key_name.as_deref().is_none_or(|k| h.home.key(k).is_some()), "models": catalogue.models(&p.id).map_or(0, |m| m.len()),
        })).collect();
        json!({"providers": rows, "chosen": settings.model, "custom": settings.custom, "refreshed": catalogue.refreshed})
    }

    /// The models of one provider: what it offers to this key, or what the catalogue knows, newest first.
    fn models(&self, provider: &str) -> Out {
        let h = self.harness();
        let catalogue = h.catalogue();
        let p = catalogue.provider(provider, h.home.settings().custom.as_ref()).ok_or("The app does not know this provider.")?;
        let key = p.key_name.as_deref().and_then(|k| h.home.key(k));
        let (offered, said) = if p.local || p.id == CUSTOM || key.is_some() {
            match h.list_models(&p, key.as_deref()) {
                Ok(rows) => (rows, String::new()),
                Err(e) => (vec![], e.message),
            }
        } else {
            (vec![], String::new())
        };
        let live = !offered.is_empty();
        let mut rows: Vec<(String, crate::catalogue::ModelInfo)> = if live { offered } else if p.local { vec![] } else { catalogue.models(&p.id).into_iter().flatten().map(|(id, m)| (id.clone(), m.clone())).collect() };
        for (id, info) in &mut rows {
            if let Some(known) = catalogue.model(&p.id, id) {
                info.name = known.name.or(info.name.take());
                info.context = info.context.or(known.context);
                info.released = known.released;
                info.price_in = known.price_in.or(info.price_in);
                info.price_out = known.price_out.or(info.price_out);
            }
        }
        rows.sort_by(|a, b| b.1.released.cmp(&a.1.released).then(a.0.cmp(&b.0)));
        let first = h.suggest_model(&p.id, &rows);
        let models: Vec<Value> = rows.iter().map(|(id, m)| {
            let window = h.target_of(&ModelChoice { provider: p.id.clone(), model: id.clone(), ..ModelChoice::default() }).ok().map(|t| t.window.context);
            json!({"id": id, "name": m.name, "context": window, "price_in": m.price_in, "price_out": m.price_out, "released": m.released})
        }).collect();
        Ok(json!({"provider": p.id, "live": live, "said": said, "first": first, "models": models}))
    }
}
