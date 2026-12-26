//! The health check: tests every connection, the decision engine, the model and the files, and says how to fix what fails.

use serde::Serialize;
use serde_json::json;

use crate::app::Harness;
use crate::connections::Verdict;
use crate::models::Status;
use crate::settings::EngineKind;
use crate::wire::user;

#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub what: String,
    /// "ok", "note" (works, but look at it) or "bad".
    pub state: &'static str,
    pub said: String,
    /// What the user can do. Empty when nothing is wrong.
    pub fix: String,
    /// Which page helps: "model", "decisions", "keys", "connectors", "mcp", "phone", or a bot's id.
    pub page: String,
}

fn row(what: &str, state: &'static str, said: impl Into<String>, fix: &str, page: &str) -> Finding {
    Finding { what: what.into(), state, said: said.into(), fix: fix.into(), page: page.into() }
}

type Check = Box<dyn FnOnce(&Harness) -> Vec<Finding> + Send>;

impl Harness {
    /// Runs all checks at the same time. Costs at most one very short LLM call.
    pub fn doctor(&self) -> Vec<Finding> {
        let mut checks: Vec<Check> = vec![Box::new(model), Box::new(decisions), Box::new(files)];
        for name in self.home.key_names() {
            checks.push(Box::new(move |h| key(h, &name)));
        }
        for c in self.connectors().into_iter().filter(|c| c.usable()) {
            checks.push(Box::new(move |h| {
                let name = format!("Connector {}", c.manifest.name);
                vec![match h.test_connector(&c.manifest.id, None) {
                    Ok(said) => row(&name, "ok", said, "", "connectors"),
                    Err(e) => row(&name, "bad", e, "Check the internet connection and its keys, or turn the connector off.", "connectors"),
                }]
            }));
        }
        for s in self.mcp_servers() {
            checks.push(Box::new(move |h| {
                let name = format!("MCP server {}", s.name);
                vec![match h.refresh_mcp(&s.id) {
                    Ok(said) if s.tools.iter().any(|t| t.allowed) => row(&name, "ok", said, "", "mcp"),
                    Ok(said) => row(&name, "note", said, "Tick the tools that your bots may use.", "mcp"),
                    Err(e) => row(&name, "bad", e, "Sign in again, or check the address of the server.", "mcp"),
                }]
            }));
        }
        checks.push(Box::new(bots));
        let running: Vec<_> = checks.into_iter().map(|c| {
            let h = self.clone();
            std::thread::Builder::new().stack_size(8 << 20).spawn(move || c(&h))
        }).collect();
        let found: Vec<Finding> = running.into_iter().filter_map(|t| t.ok()?.join().ok()).flatten().collect();
        self.home.log("doctor", json!({"bad": found.iter().filter(|f| f.state == "bad").map(|f| &f.what).collect::<Vec<_>>(), "checks": found.len()}));
        found
    }
}

fn model(h: &Harness) -> Vec<Finding> {
    let t = match h.target() {
        Ok(t) => t,
        Err(e) => return vec![row("Model", "bad", e.message, "Choose a provider and paste its key.", "model")],
    };
    let size = |n: Option<usize>| n.map_or("unknown size".into(), |n| if n >= 1_000_000 { format!("{:.1}M tokens", n as f64 / 1e6) } else { format!("{}K tokens", n / 1000) });
    match h.chat(&[user("Reply with the word ok.")], crate::llm::opts("doctor").max(16)) {
        Ok(_) if t.window.source == "guess" => vec![row("Model", "note", format!("{} at {} answers. Its window is not known, so the app is careful and uses {}.", t.model, t.provider.name, size(Some(t.window.context))),
            "If you know the size of its window, set it next to the model.", "model")],
        Ok(_) => vec![row("Model", "ok", format!("{} at {} answers. Window: {}.", t.model, t.provider.name, size(Some(t.window.context))), "", "model")],
        Err(e) => vec![row("Model", "bad", e.message, "Test its key, or choose another model.", "model")],
    }
}

fn decisions(h: &Harness) -> Vec<Finding> {
    let what = "Decisions";
    match h.decider() {
        Some(d) => vec![match h.test_decider(&d) {
            Ok(said) => row(what, "ok", said, "", "decisions"),
            Err(e) => row(what, "bad", e, if d.reads_layers() { "Choose the folder with Laya's weights again. Until then the LLM decides what is not clear." } else if d.name() == "Laya" { "Start it with laya-serve, or clear its address. Until then the LLM decides what is not clear." } else { "Test the Jev key. Until then the LLM decides what is not clear." }, "decisions"),
        }],
        None if h.home.settings().engine.kind == EngineKind::Llm => vec![row(what, "ok", "The built-in classifier decides clear messages, the LLM the rest.", "", "decisions")],
        None => vec![row(what, "note", "Neither Jev nor Laya is connected: the built-in classifier decides clear messages, the LLM the rest.", "With a Jev key or Laya, fewer messages need the LLM.", "decisions")],
    }
}

fn key(h: &Harness, name: &str) -> Vec<Finding> {
    let info = h.key_info(name);
    if info.kind == "connector" || info.kind == "mcp" {
        return vec![]; // tested with its connector or server
    }
    let phone = info.kind == "phone";
    if phone && !crate::phone::is_on(&h.home) {
        return vec![]; // while it is off, nothing goes to Telegram
    }
    let page = if phone { "phone" } else { "keys" };
    let what = format!("Key {}", if info.label.is_empty() { name } else { &info.label });
    vec![match h.test_key(name) {
        Ok(Verdict::Works(said)) => row(&what, "ok", said, "", page),
        Ok(Verdict::Unknown(said)) => row(&what, "note", said, "", page),
        Ok(Verdict::Wrong(said)) => row(&what, "bad", said, "Replace the key.", page),
        Err(e) => row(&what, "bad", e, "Paste the key again.", page),
    }]
}

fn files(h: &Harness) -> Vec<Finding> {
    let mut out = vec![];
    let private = h.home.private();
    let probe = h.home.data().join(".probe");
    let writable = std::fs::create_dir_all(h.home.data()).and_then(|()| std::fs::write(&probe, "ok")).and_then(|()| std::fs::remove_file(&probe));
    out.push(match writable {
        Ok(()) => row("Data folder", "ok", format!("{} can be written.", h.home.dir().display()), "", ""),
        Err(e) => row("Data folder", "bad", format!("{} cannot be written: {e}", h.home.dir().display()), "Free some disk space, or allow the app to use this folder.", ""),
    });
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &std::path::Path| std::fs::metadata(p).map(|m| m.permissions().mode() & 0o077).unwrap_or(0);
        let mut open: Vec<std::path::PathBuf> = std::fs::read_dir(&private).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| mode(p) != 0).collect();
        if private.exists() && mode(&private) != 0 {
            open.push(private.clone());
        }
        for p in &open { // only the owner may read keys; setting that right harms nothing
            let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(if p.is_dir() { 0o700 } else { 0o600 }));
        }
        let still = open.iter().filter(|p| mode(p) != 0).count();
        out.push(if still > 0 { row("Keys on disk", "bad", format!("Other users of this computer can read {still} files in {}.", private.display()), "Give only yourself access to that folder.", "") }
            else if open.is_empty() { row("Keys on disk", "ok", "Only you can read the folder with the keys.", "", "") }
            else { row("Keys on disk", "note", format!("{} files with keys were readable for other users of this computer. That is repaired now.", open.len()), "", "") });
    }
    #[cfg(not(unix))]
    out.push(row("Keys on disk", "ok", format!("The keys are in your own user folder: {}", private.display()), "", ""));
    out
}

fn bots(h: &Harness) -> Vec<Finding> {
    h.home.list_bots().iter().filter(|b| matches!(b.status, Status::Failed | Status::AwaitingAccess)).map(|b| row(&format!("Bot {}", b.name), if b.status == Status::Failed { "bad" } else { "note" },
        if b.status_detail.is_empty() { b.status.words().to_string() } else { b.status_detail.clone() }, "Open the bot: it says what it needs.", &b.id)).collect()
}
