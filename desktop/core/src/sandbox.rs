//! Runs one script. A script is JavaScript in an interpreter (QuickJS) that has no files, no network and no processes:
//! the only way out is `host`, one function that asks `web::Reach`. Time and memory are limited.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rquickjs::context::EvalOptions;
use rquickjs::{CatchResultExt, CaughtError, Context, Ctx, Function, Object, Runtime, Value as Js};
use serde_json::{json, Map, Value};

use crate::models::ScriptResult;
use crate::text::{cap, first};
use crate::web::{Fault, Reach, ACCESS, NETWORK};

pub const SCRIPT_SECONDS: u64 = 60;
const MAX_MEMORY: usize = 256 << 20;
const MAX_STACK: usize = 512 << 10;
const MAX_LOG_LINES: usize = 300;
const MAX_RESULT: usize = 5_000_000;
const MAX_STATE: usize = 500_000;

const PRELUDE: &str = include_str!("prelude.js");

/// Calls an MCP tool: (server.tool, arguments, time left).
pub type CallTool = Arc<dyn Fn(&str, &Value, Duration) -> Result<Value, String> + Send + Sync>;

pub struct Job {
    /// For error messages.
    pub file: String,
    pub source: String,
    /// "run" for a bot's script, the name of the action for a connector.
    pub function: String,
    pub args: Map<String, Value>,
    pub data: Map<String, Value>,
    pub settings: Map<String, Value>,
    /// What the bot remembers from earlier runs.
    pub state: Map<String, Value>,
    pub reach: Reach,
    /// The MCP tools this script may use, with whether each one changes something.
    pub tools: Vec<(String, bool)>,
    pub call_tool: CallTool,
}

#[derive(Default)]
struct Notes {
    logs: Vec<String>,
    patch: Map<String, Value>,
    /// The first error that a script must not get over, even when it catches it.
    fatal: Option<String>,
}

pub fn run(job: Job) -> ScriptResult {
    let started = Instant::now();
    let mut result = match inside(job) {
        Ok(r) => r,
        Err(e) => ScriptResult { error: Some(format!("The app could not run the script: {e}")), ..ScriptResult::default() },
    };
    result.ms = (started.elapsed().as_secs_f64() * 1e4).round() / 10.0;
    result
}

fn inside(job: Job) -> rquickjs::Result<ScriptResult> {
    let runtime = Runtime::new()?;
    runtime.set_memory_limit(MAX_MEMORY);
    runtime.set_max_stack_size(MAX_STACK);
    let deadline = job.reach.deadline;
    runtime.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));
    let context = Context::full(&runtime)?;
    let notes = Rc::new(RefCell::new(Notes::default()));
    let job = Rc::new(job);

    let out = context.with(|ctx| -> rquickjs::Result<Result<Map<String, Value>, (String, Option<String>)>> {
        let (n, j) = (notes.clone(), job.clone());
        let host = Function::new(ctx.clone(), move |op: String, args: String| -> String {
            let args: Value = serde_json::from_str(&args).unwrap_or_default();
            match answer(&j, &n, &op, args.as_array().map_or(&[], Vec::as_slice)) {
                Ok(v) => json!({"ok": v}).to_string(),
                Err(e) => {
                    if let Fault::Fatal(text) = &e {
                        n.borrow_mut().fatal.get_or_insert(text.clone());
                    }
                    json!({"error": e.text(), "network": matches!(e, Fault::Network(_))}).to_string()
                }
            }
        })?;
        let work = || -> rquickjs::Result<Js> {
            let options = |file: &str, strict: bool| {
                let mut o = EvalOptions::default();
                (o.global, o.strict, o.filename) = (true, strict, Some(file.into()));
                o
            };
            let start: Function = ctx.eval_with_options(PRELUDE, options("prelude.js", true))?;
            let _: Js = ctx.eval_with_options(job.source.as_str(), options(&job.file, true))?;
            // Functions of a script are globals; those of a connector are named by its actions.
            let input = json!({"args": job.args, "data": job.data, "settings": job.settings, "dry_run": job.reach.dry_run, "function": job.function}).to_string();
            let found: Js = start.call((host, input))?;
            match found.into_promise() {
                Some(p) => p.finish::<Js>(),
                None => Err(rquickjs::Error::Unknown),
            }
        };
        Ok(match work().catch(&ctx) {
            Ok(v) => match v.as_string().map(|s| s.to_string()).transpose()? {
                Some(text) => clean(&text, &notes).map_err(|e| (e, None)),
                None => Err(("run returned nothing; it must return an object such as {items: [...]}".into(), None)),
            },
            Err(e) => Err(explain(&ctx, e, &job.file, &job.source)),
        })
    })?;

    let late = Instant::now() > deadline;
    drop(context);
    let notes = std::mem::take(&mut *notes.borrow_mut());
    let logs: Vec<String> = notes.logs.iter().map(|l| job.reach.name_keys(l)).collect();
    let show = |t: String| job.reach.name_keys(&t);
    let fail = |error: String, trace: Option<String>| ScriptResult { error: Some(show(error)), trace: trace.map(show), logs: logs.clone(), ..ScriptResult::default() };
    Ok(match (out, notes.fatal) {
        (Err((e, trace)), fatal) => {
            if late {
                let more = if job.source.contains("ctx.http.get(") { " To fetch more than one address use ctx.http.getMany(urls)." } else { "" };
                fail(format!("The script ran longer than {SCRIPT_SECONDS} seconds and was stopped. Do less per run.{more}"), None)
            } else {
                // The script may have thrown its own error on top: still say who can fix it.
                match fatal.filter(|f| !e.contains(f.as_str())) {
                    Some(f) => fail(f, trace),
                    None => fail(e, trace),
                }
            }
        }
        (Ok(_), Some(fatal)) => fail(fatal, None),
        (Ok(data), None) => {
            let text = Value::Object(data).to_string();
            if text.len() > MAX_RESULT {
                fail(format!("The result is {:.1} MB, the limit is {} MB. Return fewer items or shorter text.", text.len() as f64 / 1e6, MAX_RESULT / 1_000_000), None)
            } else {
                let data = serde_json::from_str(&show(text)).unwrap_or_default();
                ScriptResult { ok: true, data, logs, state_patch: notes.patch, ..ScriptResult::default() }
            }
        }
    })
}

fn log(notes: &RefCell<Notes>, line: String) {
    let mut n = notes.borrow_mut();
    if n.logs.len() < MAX_LOG_LINES {
        n.logs.push(cap(&line, 500));
    }
}

/// Everything a script can ask for.
fn answer(job: &Job, notes: &RefCell<Notes>, op: &str, args: &[Value]) -> Result<Value, Fault> {
    let arg = |n: usize| args.get(n).unwrap_or(&Value::Null);
    let text = |n: usize| crate::text::plain(arg(n));
    let mut say = |line: String| log(notes, line);
    let reach = &job.reach;
    if Instant::now() > reach.deadline {
        return Err(Fault::Fatal("The time for this script is over.".into()));
    }
    match op {
        "get" => reach.http("GET", &text(0), arg(1), &mut say),
        "send" => reach.http(&text(0), &text(1), arg(2), &mut say),
        "getMany" => reach.http_many(arg(0), arg(1), &mut say),
        "feed" => reach.feed(&text(0), arg(1).as_u64().unwrap_or(30) as usize, &mut say),
        "plain" => Ok(crate::text::html_to_text(&text(0)).into()),
        "list" => reach.list(&text(0), &text(1), &mut say),
        "read" => reach.read(&text(0), &text(1)),
        "write" => reach.write(&text(0), &text(1), arg(2), arg(3)["overwrite"] == true, &mut say),
        "secret" => reach.secret(&text(0)).map(Value::from),
        "log" => {
            say(text(0));
            Ok(Value::Null)
        }
        "recall" => {
            let n = notes.borrow();
            Ok(n.patch.get(&text(0)).or_else(|| job.state.get(&text(0))).cloned().unwrap_or_default())
        }
        "remember" => {
            let key = text(0);
            if !arg(0).is_string() || key.starts_with('_') {
                return Err(Fault::Fatal("ctx.state.set needs a text key that does not start with \"_\".".into()));
            }
            if arg(1).to_string().len() > MAX_STATE {
                return Err(Fault::Fatal(format!("ctx.state.set({key:?}, ...) is too large. Keep only the last entries, such as ids.slice(-1000).")));
            }
            notes.borrow_mut().patch.insert(key, arg(1).clone());
            Ok(Value::Null)
        }
        "tool" => {
            let name = text(0);
            let Some((_, writes)) = job.tools.iter().find(|(t, _)| *t == name) else {
                let names: Vec<&str> = job.tools.iter().map(|(t, _)| t.as_str()).collect();
                return Err(Fault::Fatal(format!("The tool {name:?} is not approved for this bot. Approved: {}.", if names.is_empty() { "none".into() } else { names.join(", ") })));
            };
            if *writes && !reach.may_write(&format!("call {name} with {}", first(&arg(1).to_string(), 300)), &mut say)? {
                return Ok(json!({"text": "", "data": null, "dry_run": true}));
            }
            let started = Instant::now();
            let result = (job.call_tool)(&name, arg(1), reach.deadline.saturating_duration_since(started)).map_err(|e| {
                if e.starts_with(NETWORK) { Fault::Network(e) } else { Fault::Fatal(e) }
            });
            say(format!("{name} -> {}, {} ms", if result.is_ok() { "ok" } else { "failed" }, started.elapsed().as_millis()));
            result
        }
        _ => Err(Fault::Fatal(format!("There is no {op}."))),
    }
}

/// The promise to the next step: an object whose items are objects with unique text ids.
fn clean(text: &str, notes: &RefCell<Notes>) -> Result<Map<String, Value>, String> {
    let Ok(Value::Object(mut data)) = serde_json::from_str::<Value>(text) else {
        return Err(format!("run returned {}; it must return an object such as {{items: [...]}}", first(text, 60)));
    };
    if let Some(items) = data.get_mut("items") {
        let Some(items) = items.as_array_mut() else { return Err("items must be a list of objects".into()) };
        let mut seen = std::collections::HashSet::new();
        for (n, item) in items.iter_mut().enumerate() {
            let id = Some(&item["id"]).filter(|v| v.is_string() || v.is_number()).map(crate::text::plain).unwrap_or_default();
            if !item.is_object() || id.is_empty() {
                return Err(format!("items[{n}] must be an object with an id that stays the same on every run"));
            }
            let (mut unique, mut k) = (id.clone(), 2);
            while !seen.insert(unique.clone()) {
                unique = format!("{id}#{k}");
                k += 1;
            }
            if unique != id {
                log(notes, format!("two items share the id {id:?}; one became {unique:?}"));
            }
            item["id"] = unique.into();
        }
    }
    Ok(data)
}

/// The error with its line, and the way there.
fn explain<'js>(ctx: &Ctx<'js>, e: CaughtError<'js>, file: &str, source: &str) -> (String, Option<String>) {
    let (what, stack) = match &e {
        CaughtError::Exception(x) => {
            let name = x.as_object().get::<_, String>("name").unwrap_or_default();
            let message = x.message().unwrap_or_default();
            let ours = name == "HostError" || message.starts_with(ACCESS) || message.starts_with(NETWORK);
            (if ours || name.is_empty() { message } else { format!("{name}: {message}") }, x.stack().unwrap_or_default())
        }
        CaughtError::Value(v) => {
            let text = ctx.json_stringify(v.clone()).ok().flatten().and_then(|s| s.to_string().ok()).unwrap_or_default();
            (format!("The script threw {}", first(&text, 300)), String::new())
        }
        CaughtError::Error(e) => (e.to_string(), String::new()),
    };
    let _ = ctx.globals().get::<_, Object>("Object");
    // "    at run (news.js:12:5)"
    let lines: Vec<(usize, String)> = crate::rx!(r"at (?:(\S+) \()?([^\s():]+):(\d+)").captures_iter(&stack)
        .filter(|c| &c[2] == file).filter_map(|c| Some((c[3].parse().ok()?, c.get(1).map_or("", |m| m.as_str()).to_string()))).collect();
    let quote = |n: usize| source.lines().nth(n.saturating_sub(1)).unwrap_or("").trim();
    let place = lines.first().map(|(n, _)| format!(" ({file} line {n}: {})", first(quote(*n), 160))).unwrap_or_default();
    let trace: Vec<String> = lines.iter().take(8).map(|(n, f)| format!("{file} line {n}, in {f}:\n    {}", quote(*n))).collect();
    (first(&what, 1500).to_string() + &place, (!trace.is_empty()).then(|| trace.join("\n")))
}
