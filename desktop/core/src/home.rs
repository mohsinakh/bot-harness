//! Everything on disk, in one folder: `private/` holds keys and sign-ins and nothing else does, `data/` holds the rest.
//!
//! data/bots/<id>/{bot.json, messages.jsonl, state.json, setup.json, schedule.json, router.json, memory.json, scripts/}
//! data/logs/YYYY-MM-DD.jsonl is the log of everything, one JSON line per event.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use regex::Regex;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Map, Value};

use crate::models::{Bot, Kind, Message, Role};

/// A regex that is compiled once.
#[macro_export]
macro_rules! rx {
    ($pattern:expr) => {{
        static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        RE.get_or_init(|| regex::Regex::new($pattern).expect("a valid pattern"))
    }};
}

pub fn now() -> String {
    chrono::Utc::now().format("%Y-%m-%dT%H:%M:%S%.3f+00:00").to_string()
}

pub fn random_hex(bytes: usize) -> String {
    let mut buffer = vec![0u8; bytes];
    getrandom::fill(&mut buffer).expect("the system gives random numbers");
    buffer.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn new_id(prefix: &str) -> String {
    format!("{prefix}_{}", random_hex(5))
}

// ---------- what the current thread is working on ----------
#[derive(Clone, Default)]
pub struct Scope {
    pub bot_id: Option<String>,
    pub run_id: Option<String>,
    /// The LLM calls behind one chat message are collected here.
    pub usage: Option<Rc<RefCell<Vec<Value>>>>,
    /// Told before the LLM client pauses, so the user sees why nothing happens: (seconds, kind of error).
    pub on_wait: Option<Rc<dyn Fn(f64, &str)>>,
}

thread_local! { static SCOPE: RefCell<Scope> = RefCell::new(Scope::default()); }

pub fn scope() -> Scope {
    SCOPE.with(|s| s.borrow().clone())
}

/// Runs `work` with these fields set on top of the current ones. Every log() inside carries the ids.
pub fn with_scope<T>(change: Scope, work: impl FnOnce() -> T) -> T {
    struct Back(Scope);
    impl Drop for Back {
        fn drop(&mut self) {
            SCOPE.with(|s| *s.borrow_mut() = std::mem::take(&mut self.0));
        }
    }
    let old = scope();
    let new = Scope {
        bot_id: change.bot_id.or_else(|| old.bot_id.clone()),
        run_id: change.run_id.or_else(|| old.run_id.clone()),
        usage: change.usage.or_else(|| old.usage.clone()),
        on_wait: change.on_wait.or_else(|| old.on_wait.clone()),
    };
    SCOPE.with(|s| *s.borrow_mut() = new);
    let _back = Back(old);
    work()
}

// ---------- the folder ----------
#[derive(Clone)]
pub struct Home {
    dir: Arc<PathBuf>,
    lock: Arc<Mutex<()>>,
    chats: Arc<Mutex<HashMap<String, Chat>>>,
}

/// What was read of a chat so far. Its file only ever grows, and the window looks at it every few seconds.
#[derive(Clone, Default)]
struct Chat {
    bytes: u64,
    changed: Option<std::time::SystemTime>,
    lines: u64,
    rows: Arc<Vec<Message>>,
}

impl Home {
    pub fn at(dir: impl Into<PathBuf>) -> Home {
        Home { dir: Arc::new(dir.into()), lock: Arc::default(), chats: Arc::default() }
    }

    /// BOT_HARNESS_HOME, or the place the system keeps for app data.
    pub fn usual() -> Home {
        let dir = std::env::var_os("BOT_HARNESS_HOME").map(PathBuf::from).unwrap_or_else(|| {
            dirs::data_dir().or_else(dirs::home_dir).unwrap_or_else(|| PathBuf::from(".")).join("Bot Harness")
        });
        Home::at(dir)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }
    pub fn private(&self) -> PathBuf {
        self.dir.join("private")
    }
    pub fn keys_file(&self) -> PathBuf {
        self.private().join("keys.env")
    }
    pub fn data(&self) -> PathBuf {
        self.dir.join("data")
    }

    fn guard(&self) -> MutexGuard<'_, ()> {
        self.lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    // ---------- keys: values never leave this module except to the caller that needs them ----------
    fn key_rows(&self) -> BTreeMap<String, String> {
        parse_keys(&fs::read_to_string(self.keys_file()).unwrap_or_default())
    }

    /// Read again every time, so a key pasted while the harness runs works at once.
    pub fn key(&self, name: &str) -> Option<String> {
        self.key_rows().remove(name).filter(|v| !v.is_empty())
    }

    pub fn key_names(&self) -> Vec<String> {
        self.key_rows().into_iter().filter(|(_, v)| !v.is_empty()).map(|(k, _)| k).collect()
    }

    /// Writes one key, or takes it out with None. The other lines stay exactly as they are.
    pub fn set_key(&self, name: &str, value: Option<&str>) -> Result<(), String> {
        if !rx!(r"^[A-Z][A-Z0-9_]*$").is_match(name) {
            return Err(format!("{name} is not a name a key can have. Use capital letters, digits and _."));
        }
        let value = value.map(str::trim);
        if value.is_some_and(|v| v.is_empty() || v.chars().any(|c| c.is_control())) {
            return Err("The value is empty or holds a line break. Paste it again.".into());
        }
        let _guard = self.guard();
        let old = fs::read_to_string(self.keys_file()).unwrap_or_default();
        let line = value.map(|v| {
            // A value that itself starts and ends with a quote would lose them when it is read back.
            let quoted = v.len() >= 2 && (v.starts_with('"') && v.ends_with('"') || v.starts_with('\'') && v.ends_with('\''));
            if quoted { format!("{name}=\"{v}\"") } else { format!("{name}={v}") }
        });
        let mut out: Vec<String> = Vec::new();
        let mut placed = false;
        for row in old.trim_start_matches('\u{feff}').lines() {
            let same = !row.trim_start().starts_with('#') && key_line().captures(row).is_some_and(|c| &c[1] == name);
            if !same {
                out.push(row.to_string());
            } else if let (Some(new), false) = (&line, placed) {
                out.push(new.clone());
                placed = true;
            }
        }
        if let (Some(new), false) = (line, placed) {
            out.push(new);
        }
        self.write_private("keys.env", &(out.join("\n") + "\n")).map_err(|e| format!("The key could not be saved: {e}"))
    }

    /// Only the owner may read what lands in private/.
    pub fn write_private(&self, name: &str, text: &str) -> io::Result<()> {
        let folder = self.private();
        fs::create_dir_all(&folder)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&folder, fs::Permissions::from_mode(0o700))?;
        }
        atomic(&folder.join(name), text, true)
    }

    pub fn read_private(&self, name: &str) -> Option<String> {
        fs::read_to_string(self.private().join(name)).ok()
    }

    /// Every known secret value, replaced by its name. The log, the chat and all LLM prompts go through this.
    pub fn redact(&self, text: &str) -> String {
        let mut out = text.to_string();
        let mut secrets: Vec<(String, String)> = self.key_rows().into_iter().collect();
        secrets.extend(self.sign_in_secrets());
        for (name, value) in secrets {
            if value.chars().count() < 6 || name.contains("ADDRESS") {
                continue;
            }
            let compact = value.replace(' ', "");
            let escaped = serde_json::to_string(&value).unwrap_or_default().trim_matches('"').to_string();
            for form in [&value, &compact, &escaped] {
                if form.chars().count() >= 6 && out.contains(form.as_str()) {
                    out = out.replace(form.as_str(), &format!("[{name}]"));
                }
            }
        }
        out
    }

    /// The tokens of MCP sign-ins, which live in private/mcp.json.
    fn sign_in_secrets(&self) -> Vec<(String, String)> {
        fn walk(v: &Value, out: &mut Vec<(String, String)>) {
            match v {
                Value::Object(m) => {
                    for (k, v) in m {
                        match v {
                            Value::String(s) if k.contains("token") && !k.contains("endpoint") && !k.contains("type") || k.contains("secret") => {
                                out.push(("sign-in".into(), s.clone()))
                            }
                            _ => walk(v, out),
                        }
                    }
                }
                Value::Array(rows) => rows.iter().for_each(|v| walk(v, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        if let Some(v) = self.read_private("mcp.json").and_then(|t| serde_json::from_str::<Value>(&t).ok()) {
            walk(&v, &mut out);
        }
        out
    }

    // ---------- small JSON files in data/ ----------
    pub fn read_json<T: DeserializeOwned>(&self, path: &Path) -> Option<T> {
        serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
    }
    pub fn write_json<T: Serialize>(&self, path: &Path, value: &T) -> io::Result<()> {
        atomic(path, &(serde_json::to_string_pretty(value).map_err(io::Error::other)? + "\n"), false)
    }

    // ---------- bots ----------
    pub fn bot_dir(&self, id: &str) -> Result<PathBuf, String> {
        if rx!(r"^bot_[a-f0-9]{10}$").is_match(id) { Ok(self.data().join("bots").join(id)) } else { Err("There is no such bot.".into()) }
    }
    pub fn scripts_dir(&self, id: &str) -> Result<PathBuf, String> {
        let dir = self.bot_dir(id)?.join("scripts");
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(dir)
    }

    pub fn save_bot(&self, bot: &mut Bot) -> Result<(), String> {
        let path = self.bot_dir(&bot.id)?.join("bot.json");
        let _guard = self.guard();
        bot.updated_at = now();
        self.write_json(&path, bot).map_err(|e| format!("The bot could not be saved: {e}"))
    }

    pub fn load_bot(&self, id: &str) -> Result<Bot, String> {
        let text = fs::read_to_string(self.bot_dir(id)?.join("bot.json")).map_err(|_| "There is no such bot.".to_string())?;
        serde_json::from_str(&text).map_err(|e| format!("bot.json of {id} cannot be read: {e}"))
    }

    pub fn list_bots(&self) -> Vec<Bot> {
        let mut out: Vec<Bot> = Vec::new();
        for entry in fs::read_dir(self.data().join("bots")).into_iter().flatten().flatten() {
            let id = entry.file_name().to_string_lossy().into_owned();
            match self.load_bot(&id) {
                Ok(bot) => out.push(bot),
                Err(e) if e.starts_with("bot.json") => self.log("error", json!({"where": "list_bots", "error": e})),
                Err(_) => {}
            }
        }
        out.sort_by(|a, b| a.created_at.cmp(&b.created_at));
        out
    }

    /// Move, never delete, so a mistake can be undone.
    pub fn trash_bot(&self, id: &str) -> Result<PathBuf, String> {
        let from = self.bot_dir(id)?;
        let to = self.data().join("trash").join(format!("{id}-{}", now().replace([':', '+'], "")));
        let _guard = self.guard();
        fs::create_dir_all(to.parent().expect("a parent")).map_err(|e| e.to_string())?;
        fs::rename(from, &to).map_err(|e| e.to_string())?;
        Ok(to)
    }

    pub fn add_message(&self, id: &str, role: Role, kind: Kind, text: &str, data: Value) -> Result<Message, String> {
        let path = self.bot_dir(id)?.join("messages.jsonl");
        let _guard = self.guard();
        let seq = self.chat(id).lines + 1;
        let data = match data {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        let line = self.redact(&serde_json::to_string(&Message { seq, ts: now(), role, kind, text: text.into(), data }).map_err(|e| e.to_string())?);
        append(&path, &line).map_err(|e| format!("The message could not be saved: {e}"))?;
        serde_json::from_str(&line).map_err(|e| e.to_string())
    }

    pub fn messages(&self, id: &str, after: u64) -> Vec<Message> {
        let rows = self.chat(id).rows;
        rows[rows.partition_point(|m| m.seq <= after)..].to_vec()
    }

    /// The chat as it is on disk. Only what was added since the last look is read.
    fn chat(&self, id: &str) -> Chat {
        let Ok(path) = self.bot_dir(id).map(|d| d.join("messages.jsonl")) else { return Chat::default() };
        let mut chats = self.chats.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(mut file) = fs::File::open(&path) else {
            chats.remove(id);
            return Chat::default();
        };
        let (size, changed) = file.metadata().map(|m| (m.len(), m.modified().ok())).unwrap_or_default();
        let chat = chats.entry(id.into()).or_default();
        if size == chat.bytes && changed == chat.changed {
            return chat.clone();
        }
        if size <= chat.bytes { // not by this app: somebody wrote it anew
            *chat = Chat::default();
        }
        let mut new = vec![];
        if file.seek(io::SeekFrom::Start(chat.bytes)).and_then(|_| file.read_to_end(&mut new)).is_err() {
            return chat.clone();
        }
        new.truncate(new.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1)); // a line that is being written comes with the next look
        let rows = Arc::make_mut(&mut chat.rows);
        for line in String::from_utf8_lossy(&new).lines() {
            chat.lines += 1;
            rows.extend(serde_json::from_str::<Message>(line).ok());
        }
        chat.bytes += new.len() as u64;
        chat.changed = changed;
        chat.clone()
    }

    /// How many bytes each bot's chat has on disk. Cheap enough to be asked every second.
    pub fn chat_sizes(&self) -> BTreeMap<String, u64> {
        fs::read_dir(self.data().join("bots")).into_iter().flatten().flatten()
            .filter_map(|e| Some((e.file_name().to_string_lossy().into_owned(), fs::metadata(e.path().join("messages.jsonl")).ok()?.len()))).collect()
    }

    /// Number and time of the newest message, for the list of bots.
    pub fn last_message(&self, id: &str) -> (u64, String) {
        let chat = self.chat(id);
        (chat.lines, chat.rows.last().map(|m| m.ts.clone()).unwrap_or_default())
    }

    /// What scripts remember between runs (cursors, ids they have handled).
    pub fn state(&self, id: &str) -> Map<String, Value> {
        self.bot_dir(id).ok().and_then(|d| self.read_json(&d.join("state.json"))).unwrap_or_default()
    }

    /// Called once per successful run, so a crash never skips an item. A null value removes the key.
    pub fn commit_state(&self, id: &str, patch: &Map<String, Value>) -> Result<(), String> {
        if patch.is_empty() {
            return Ok(());
        }
        let mut state = self.state(id);
        for (k, v) in patch {
            if v.is_null() { state.shift_remove(k) } else { state.insert(k.clone(), v.clone()) };
        }
        let path = self.bot_dir(id)?.join("state.json");
        let _guard = self.guard();
        self.write_json(&path, &state).map_err(|e| format!("What the bot remembers could not be saved: {e}"))
    }

    // ---------- the log ----------
    /// Kinds are dotted: llm.call, route.decide, router.train, script.run, run.start, run.step, run.end, setup.<phase>,
    /// schedule.tick, key.test, mcp.call, error.
    pub fn log(&self, kind: &str, data: Value) {
        let mut data = match data {
            Value::Object(m) => m,
            other => Map::from_iter([("value".to_string(), other)]),
        };
        let ids = scope();
        let bot_id = data.shift_remove("bot_id").or(ids.bot_id.map(Value::from)).unwrap_or_default();
        let run_id = data.shift_remove("run_id").or(ids.run_id.map(Value::from)).unwrap_or_default();
        let event = json!({"id": random_hex(6), "ts": now(), "kind": kind, "bot_id": bot_id, "run_id": run_id, "data": data});
        let line = self.redact(&event.to_string());
        let path = self.data().join("logs").join(format!("{}.jsonl", chrono::Local::now().format("%Y-%m-%d")));
        let _guard = self.guard();
        let _ = append(&path, &line); // a full disk must not stop the work itself
    }

    /// Newest first. kind matches a prefix, so "llm" finds llm.call.
    pub fn events(&self, bot_id: Option<&str>, run_id: Option<&str>, kind: Option<&str>, limit: usize) -> Vec<Value> {
        let mut files: Vec<PathBuf> = fs::read_dir(self.data().join("logs")).into_iter().flatten().flatten().map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|x| x == "jsonl")).collect();
        files.sort();
        let mut out = Vec::new();
        for path in files.iter().rev() {
            for line in fs::read_to_string(path).unwrap_or_default().lines().rev() {
                // Every LLM request is in there in full, so a line is only taken apart when it can be one that is wanted.
                if [bot_id, run_id, kind].iter().flatten().any(|wanted| !line.contains(*wanted)) {
                    continue;
                }
                let Ok(e) = serde_json::from_str::<Value>(line) else { continue };
                let differs = |field: &str, wanted: Option<&str>| wanted.is_some_and(|w| e[field].as_str() != Some(w));
                if differs("bot_id", bot_id) || differs("run_id", run_id) || kind.is_some_and(|k| !e["kind"].as_str().unwrap_or("").starts_with(k)) {
                    continue;
                }
                out.push(e);
                if out.len() >= limit {
                    return out;
                }
            }
        }
        out
    }
}

fn key_line() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^\s*(?:export\s+)?([A-Z][A-Z0-9_]*)\s*=\s*(.*?)\s*$").expect("a valid pattern"))
}

/// NAME=value lines, with or without quotes and `export`. Also reads a file the user imports.
pub fn parse_keys(text: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        if let Some(m) = key_line().captures(line) {
            let mut v = &m[2];
            if v.len() >= 2 && (v.starts_with('"') && v.ends_with('"') || v.starts_with('\'') && v.ends_with('\'')) {
                v = &v[1..v.len() - 1];
            }
            out.insert(m[1].to_string(), v.to_string());
        }
    }
    out
}

fn append(path: &Path, line: &str) -> io::Result<()> {
    fs::create_dir_all(path.parent().expect("a parent"))?;
    let mut f = fs::OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(format!("{line}\n").as_bytes())
}

/// The file is either the old one or the new one, never half of it.
pub fn atomic(path: &Path, text: &str, private: bool) -> io::Result<()> {
    let folder = path.parent().expect("a parent");
    fs::create_dir_all(folder)?;
    let tmp = folder.join(format!(".tmp{}", random_hex(6)));
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let _ = private;
    let done = options.open(&tmp).and_then(|mut f| f.write_all(text.as_bytes())).and_then(|_| fs::rename(&tmp, path));
    if done.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    done
}
