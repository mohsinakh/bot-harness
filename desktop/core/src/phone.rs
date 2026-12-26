//! Chat with the bots from Telegram. Off until the user turns it on, and while it is off nothing goes to Telegram.
//!
//! The app asks Telegram for new messages, so nothing on this computer is opened to the internet. One Telegram account may
//! write: the one that opened the link of the app, or that the user recognised in the app. Messages go in and out through the same door as the window: the command
//! `send`, and the chat on disk. Only answers to messages from the phone and scheduled runs go out. A chat that is held in
//! the window stays on this computer.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, TimeDelta};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::api::App;
use crate::engine::when;
use crate::home::{random_hex, Home};
use crate::models::{Bot, Kind, Message, NeedKind, Plan, Role, Status};
use crate::net::Request;
use crate::plan::looks_like_secret;
use crate::text::first;

/// Not the usual name of such a key: a bot that sends Telegram messages by itself has one of its own.
pub const PHONE_KEY: &str = "HARNESS_TELEGRAM_TOKEN";
pub const TELEGRAM: &str = "api.telegram.org";
/// How long Telegram holds a question open when there is nothing new.
const HOLD: u64 = 25;
/// Telegram takes 4096 characters per message. The rest of a longer answer stays in the app.
const PIECE: usize = 3800;
const PIECES: usize = 4;
const LINK_MINUTES: i64 = 10;
const HELP: &str = "Write to your bots here, in your own words.\n/bots shows them and picks one\n/new and a sentence makes one\n/stop ends what a bot is doing";

/// data/phone.json. No secrets: the token is with the other keys, and the code of the link is not written down.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    on: bool,
    /// Which Telegram bot the rest belongs to. It is the part of the token before the colon, which is no secret.
    bot: String,
    bot_name: String,
    /// The one account that may write. Everybody else is ignored.
    owner: Option<i64>,
    owner_name: String,
    /// The next update to ask for. None: what was written until now is skipped.
    offset: Option<i64>,
    /// Who gets a message outside of a topic.
    current: Option<String>,
    chats: BTreeMap<String, Chat>,
}

/// How far one bot's chat was sent to the phone.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Chat {
    sent: u64,
    /// The bot's own topic in the Telegram chat.
    topic: Option<i64>,
    /// The last question came from the phone, so the answer goes there.
    asked: bool,
    /// It has no answer yet.
    open: bool,
    /// Where it was asked, so the answer stands there: None is the bot's own topic, 0 is outside of the topics.
    place: Option<i64>,
}

struct Code {
    text: String,
    until: DateTime<Local>,
}

/// Somebody wrote while no phone was connected. The user says in the app whether that was them.
#[derive(Clone, Debug, Serialize)]
struct Asker {
    id: String,
    name: String,
    at: DateTime<Local>,
    #[serde(skip)]
    refused: bool,
}
const ASKERS: usize = 3;

pub struct Phone {
    saved: Mutex<Saved>,
    /// Counts the starts. A thread that belongs to an older one ends without doing anything.
    turn: AtomicU64,
    code: Mutex<Option<Code>>,
    askers: Mutex<Vec<Asker>>,
    trouble: Mutex<String>,
    /// This Telegram chat has no topics, so the name of the bot stands above each message.
    flat: AtomicBool,
    skipping: Mutex<()>,
    /// How long each chat on disk was when it was last looked through.
    seen: Mutex<BTreeMap<String, u64>>,
    /// When "typing…" was last shown for a bot.
    typed: Mutex<BTreeMap<String, Instant>>,
}

/// Telegram said no, or did not answer (status 0).
#[derive(Debug)]
struct Refused {
    status: u64,
    said: String,
    wait: Option<u64>,
}

impl Refused {
    fn no_topic(&self) -> bool {
        self.status == 400 && crate::rx!(r"(?i)thread|topic").is_match(&self.said)
    }
    fn words(&self) -> String {
        match self.status {
            0 => "Telegram cannot be reached right now. The app keeps trying.".into(),
            401 | 404 => "Telegram does not accept the token any more. Paste a new one.".into(),
            403 => "Telegram does not let the bot write to you. Open its chat on your phone and press Start or Unblock.".into(),
            409 => "Another program uses the same Telegram bot. Make one in Telegram that only this app uses.".into(),
            429 => "Telegram asks the app to wait a little.".into(),
            n => format!("Telegram answered with an error ({n}: {}).", first(&self.said, 160)),
        }
    }
}

fn path(home: &Home) -> std::path::PathBuf {
    home.data().join("phone.json")
}

/// For parts that must not contact Telegram while the user has it turned off.
pub fn is_on(home: &Home) -> bool {
    home.read_json::<Saved>(&path(home)).unwrap_or_default().on
}

impl Phone {
    pub fn new(home: &Home) -> Phone {
        Phone { saved: Mutex::new(home.read_json(&path(home)).unwrap_or_default()), turn: AtomicU64::new(0), code: Mutex::default(), askers: Mutex::default(), trouble: Mutex::default(), flat: AtomicBool::new(false), skipping: Mutex::default(), seen: Mutex::default(), typed: Mutex::default() }
    }
    fn saved(&self) -> Saved {
        self.saved.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    fn trouble(&self, text: String) {
        *self.trouble.lock().unwrap_or_else(|e| e.into_inner()) = text;
    }
    fn is(&self, turn: u64) -> bool {
        self.turn.load(Ordering::SeqCst) == turn
    }
}

impl App {
    fn home(&self) -> &Home {
        &self.harness().home
    }

    fn change<T>(&self, work: impl FnOnce(&mut Saved) -> T) -> T {
        let mut s = self.phone().saved.lock().unwrap_or_else(|e| e.into_inner());
        let out = work(&mut s);
        if let Err(e) = self.home().write_json(&path(self.home()), &*s) {
            self.home().log("error", json!({"where": "phone", "error": e.to_string()}));
        }
        out
    }

    /// One call to Telegram. The token is part of the address, so no error text leaves here without a look for it.
    fn telegram(&self, method: &str, body: Value, seconds: u64) -> Result<Value, Refused> {
        let h = self.harness();
        let token = h.home.key(PHONE_KEY).ok_or(Refused { status: 401, said: "no token".into(), wait: None })?;
        let r = h.net.send(&Request::post(format!("https://{TELEGRAM}/bot{token}/{method}"), &body).seconds(seconds)).map_err(|e| Refused { status: 0, said: h.home.redact(&e.detail), wait: None })?;
        let v = r.json().unwrap_or_default();
        if v["ok"] == true {
            return Ok(v["result"].clone());
        }
        Err(Refused { status: r.status.into(), said: h.home.redact(v["description"].as_str().unwrap_or("no reason given")), wait: v["parameters"]["retry_after"].as_u64() })
    }

    // ---------- what the page Connections does ----------
    pub(crate) fn phone_state(&self) -> Value {
        let (p, s) = (self.phone(), self.phone().saved());
        let askers: Vec<Asker> = p.askers.lock().unwrap_or_else(|e| e.into_inner()).iter().filter(|a| s.owner.is_none() && !a.refused).cloned().collect();
        json!({"askers": askers, "on": s.on, "key": self.harness().key_row(PHONE_KEY), "bot": s.bot_name, "owner": s.owner.map(|_| s.owner_name), "trouble": *p.trouble.lock().unwrap_or_else(|e| e.into_inner())})
    }

    pub(crate) fn phone_switch(&self, on: bool) {
        if self.phone().saved().on != on {
            self.home().log("phone.switch", json!({"on": on}));
            self.change(|s| s.on = on);
            self.phone_afresh();
        }
        self.phone_start();
    }

    /// From here on only what is new: no old chat goes to the phone, and no message that was written in the meantime is
    /// carried out.
    fn phone_afresh(&self) {
        let now: Vec<(String, u64)> = self.home().list_bots().iter().map(|b| (b.id.clone(), self.home().last_message(&b.id).0)).collect();
        self.change(|s| {
            s.offset = None;
            let mut old = std::mem::take(&mut s.chats);
            s.chats = now.into_iter().map(|(id, sent)| { let topic = old.remove(&id).and_then(|c| c.topic); (id, Chat { sent, topic, ..Chat::default() }) }).collect();
        });
    }

    /// The token was saved or removed. Another bot starts without an account; a new token of the same bot changes nothing.
    pub(crate) fn phone_key_changed(&self) {
        let bot = self.home().key(PHONE_KEY).and_then(|t| Some(t.split_once(':')?.0.to_string())).unwrap_or_default();
        if bot != self.phone().saved().bot {
            self.change(|s| *s = Saved { on: s.on, bot, ..Saved::default() });
            self.phone_afresh();
        }
        self.phone_start();
    }

    /// The link for the phone, and the same as a QR code. It works once and for ten minutes.
    pub(crate) fn phone_link(&self) -> Result<Value, String> {
        if !self.phone().saved().on {
            return Err("Turn Telegram on first.".into());
        }
        self.phone_from_now().map_err(|e| e.words())?; // before the link is there, or its use could be skipped with the rest
        let known = self.phone().saved().bot_name;
        let name = if known.is_empty() { self.phone_introduce().map_err(|e| e.words())? } else { known };
        let text = random_hex(5);
        *self.phone().code.lock().unwrap_or_else(|e| e.into_inner()) = Some(Code { text: text.clone(), until: (self.harness().clock)() + TimeDelta::minutes(LINK_MINUTES) });
        let link = format!("https://t.me/{name}?start={text}");
        let qr = qrcodegen::QrCode::encode_text(&link, qrcodegen::QrCodeEcc::Medium).map_err(|e| e.to_string())?;
        let rows: Vec<String> = (0..qr.size()).map(|y| (0..qr.size()).map(|x| if qr.get_module(x, y) { '1' } else { '0' }).collect()).collect();
        Ok(json!({"link": link, "bot": name, "code": text, "qr": rows, "minutes": LINK_MINUTES}))
    }

    /// Asks for the name of the Telegram bot, and tells Telegram what it can do.
    fn phone_introduce(&self) -> Result<String, Refused> {
        let me = self.telegram("getMe", json!({}), 15)?;
        let name = me["username"].as_str().unwrap_or("").to_string();
        // Topics keep the bots apart. Older or limited accounts refuse them, and it works without.
        let _ = self.telegram("setMySettings", json!({"has_topics_enabled": true, "allows_users_to_create_topics": false, "can_join_groups": false}), 15);
        let _ = self.telegram("setMyCommands", json!({"commands": [{"command": "bots", "description": "Show your bots and pick one"}, {"command": "new", "description": "Make a bot: /new and what it should do"}, {"command": "stop", "description": "Stop what the bot is doing"}]}), 15);
        self.phone().flat.store(false, Ordering::Relaxed);
        self.change(|s| s.bot_name = name.clone());
        Ok(name)
    }

    /// The user said in the app that this is their phone, or that it is not.
    pub(crate) fn phone_accept(&self, id: &str, yes: bool) -> Result<(), String> {
        let asker = {
            let mut all = self.phone().askers.lock().unwrap_or_else(|e| e.into_inner());
            let a = all.iter_mut().find(|a| a.id == id).ok_or("That phone has not written yet. Write to the bot in Telegram again.")?;
            a.refused = !yes;
            a.clone()
        };
        if yes && self.phone().saved().owner.is_none() {
            self.phone_connect(asker.id.parse().map_err(|_| "That is no Telegram account.")?, asker.name);
        }
        Ok(())
    }

    pub(crate) fn phone_forget(&self) {
        let _ = self.phone_send(None, "This chat is no longer connected to your bots.", None);
        self.home().log("phone.forget", json!({}));
        self.change(|s| (s.owner, s.owner_name) = (None, String::new()));
    }

    // ---------- the two threads ----------
    /// Ends the threads that run, and starts new ones when it is on and has a token.
    pub(crate) fn phone_start(&self) {
        let p = self.phone();
        let turn = p.turn.fetch_add(1, Ordering::SeqCst) + 1;
        p.trouble(String::new());
        p.seen.lock().unwrap_or_else(|e| e.into_inner()).clear();
        if !p.saved().on || self.home().key(PHONE_KEY).is_none() {
            return;
        }
        type Work = fn(&App, u64) -> Result<bool, Refused>;
        for (name, pause, work) in [("phone-in", 1000, App::phone_receive as Work), ("phone-out", 700, App::phone_deliver as Work)] {
            let me = self.clone();
            let _ = std::thread::Builder::new().name(name.into()).stack_size(8 << 20).spawn(move || {
                let mut wait = 5;
                while me.phone().is(turn) {
                    let pause = match work(&me, turn) {
                        Ok(more) => {
                            wait = 5;
                            if more { Duration::ZERO } else { Duration::from_millis(pause) }
                        }
                        Err(_) if !me.phone().is(turn) => return, // Telegram ends an open question when a new one comes
                        Err(e) => {
                            me.phone().trouble(e.words());
                            me.home().log("phone.trouble", json!({"where": name, "status": e.status, "said": e.said}));
                            let pause = e.wait.unwrap_or(wait).min(600);
                            wait = (wait * 2).min(60);
                            Duration::from_secs(pause)
                        }
                    };
                    let until = Instant::now() + pause;
                    while me.phone().is(turn) && Instant::now() < until {
                        std::thread::sleep(Duration::from_millis(100).min(pause));
                    }
                }
            });
        }
    }

    // ---------- from the phone ----------
    /// The next update to ask for. After it was turned on, that is the first one from now on.
    fn phone_from_now(&self) -> Result<i64, Refused> {
        let _one = self.phone().skipping.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(offset) = self.phone().saved().offset {
            return Ok(offset);
        }
        let last = self.telegram("getUpdates", json!({"offset": -1, "timeout": 0}), 20)?;
        let next = last.as_array().and_then(|l| l.last()).and_then(|u| u["update_id"].as_i64()).map_or(0, |n| n + 1);
        self.phone_introduce()?;
        self.change(|s| s.offset = Some(next));
        Ok(next)
    }

    /// Asks once and does what was written. True: ask again at once.
    fn phone_receive(&self, turn: u64) -> Result<bool, Refused> {
        let offset = self.phone_from_now()?;
        let asked = Instant::now();
        let updates = self.telegram("getUpdates", json!({"offset": offset, "timeout": HOLD, "allowed_updates": ["message", "callback_query"]}), HOLD + 10)?;
        let updates = updates.as_array().cloned().unwrap_or_default();
        for u in &updates {
            if !self.phone().is(turn) {
                return Ok(false); // turned off while the question was open
            }
            // First, so a message that breaks something is not carried out again and again.
            self.change(|s| s.offset = Some(u["update_id"].as_i64().unwrap_or(0) + 1));
            self.phone_handle(u);
        }
        if self.phone().is(turn) {
            self.phone().trouble(String::new());
        }
        Ok(!updates.is_empty() || asked.elapsed() > Duration::from_secs(1))
    }

    fn phone_handle(&self, u: &Value) {
        let press = &u["callback_query"];
        let (from, message) = if press.is_object() { (&press["from"], &press["message"]) } else { (&u["message"]["from"], &u["message"]) };
        let (Some(id), true) = (from["id"].as_i64(), message["chat"]["type"] == "private") else { return };
        let text = message["text"].as_str().unwrap_or("").trim();
        if self.phone().saved().owner != Some(id) {
            return if !press.is_object() && !text.is_empty() { self.phone_stranger(id, from, text) };
        }
        let topic = message["message_thread_id"].as_i64();
        let said = if press.is_object() {
            let _ = self.telegram("answerCallbackQuery", json!({"callback_query_id": press["id"]}), 15);
            self.phone_press(press["data"].as_str().unwrap_or(""))
        } else if text.is_empty() {
            // Telegram also reports things nobody wrote, such as a new topic. Those get no answer.
            ["photo", "voice", "audio", "video", "video_note", "document", "sticker", "location"].iter().any(|k| !message[*k].is_null()).then(|| "I can only read text.".to_string())
        } else {
            self.phone_text(topic, text, message)
        };
        if let Some(said) = said {
            self.phone_answer(topic, &said, None);
        }
    }

    /// Where the message stood, or beside the topics when Telegram does not take that.
    fn phone_answer(&self, topic: Option<i64>, text: &str, buttons: Option<Value>) {
        let sent = match self.phone_send(topic, text, buttons.clone()) {
            Err(e) if topic.is_some() && e.no_topic() => self.phone_send(None, text, buttons),
            other => other,
        };
        if let Err(e) = sent {
            self.home().log("phone.trouble", json!({"where": "answer", "status": e.status, "said": e.said}));
            self.phone().trouble(e.words());
        }
    }

    /// The right code connects. Without one, and while no phone is connected, the app asks the user whether this is their
    /// phone. After that nobody else gets an answer.
    fn phone_stranger(&self, id: i64, from: &Value, text: &str) {
        let now = (self.harness().clock)();
        let fits = {
            let mut code = self.phone().code.lock().unwrap_or_else(|e| e.into_inner());
            let fits = code.as_ref().is_some_and(|c| text.strip_prefix("/start ").is_some_and(|t| t.trim() == c.text) && now < c.until);
            if fits {
                *code = None;
            }
            fits
        };
        self.home().log("phone.stranger", json!({"connected": fits}));
        let part = |k: &str| from[k].as_str().unwrap_or("").to_string();
        let name = [part("first_name"), Some(part("username")).filter(|n| !n.is_empty()).map(|n| format!("(@{n})")).unwrap_or_default()].join(" ").trim().to_string();
        if fits {
            return self.phone_connect(id, name);
        }
        if self.phone().saved().owner.is_some() {
            return;
        }
        {
            let mut all = self.phone().askers.lock().unwrap_or_else(|e| e.into_inner());
            let key = id.to_string();
            if let Some(a) = all.iter_mut().find(|a| a.id == key) {
                a.at = now;
                return;
            }
            if all.len() >= ASKERS { // room for the newest: whoever was refused goes first
                let old = all.iter().position(|a| a.refused).unwrap_or(0);
                all.remove(old);
            }
            all.push(Asker { id: key, name, at: now, refused: false });
        }
        let _ = self.telegram("sendMessage", json!({"chat_id": id, "text": "Almost done. On your computer, open Bot Harness, then Connections, Phone, and confirm that this is your phone."}), 20);
    }

    fn phone_connect(&self, id: i64, name: String) {
        *self.phone().code.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.phone().askers.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.change(|s| {
            if s.owner != Some(id) {
                s.chats.values_mut().for_each(|c| c.topic = None); // topics belong to one account
            }
            (s.owner, s.owner_name, s.current) = (Some(id), name, None);
        });
        let offset = self.phone().saved().offset;
        self.phone_afresh();
        self.change(|s| s.offset = offset);
        self.phone_answer(None, &format!("Connected. {HELP}"), None);
        self.phone().seen.lock().unwrap_or_else(|e| e.into_inner()).clear(); // so every bot introduces itself
    }

    /// A button under a message.
    fn phone_press(&self, data: &str) -> Option<String> {
        if let Some(id) = data.strip_prefix("use:") {
            let bot = self.home().load_bot(id).ok()?;
            self.change(|s| s.current = Some(bot.id.clone()));
            return Some(format!("Messages now go to {}.", bot.name));
        }
        let (id, seq) = data.strip_prefix("yes:")?.split_once(':')?;
        let newest = self.home().messages(id, 0).iter().rev().find(|m| m.kind == Kind::Plan).map(|m| m.seq.to_string());
        if newest.as_deref() != Some(seq) {
            return Some("That plan has changed since. Please look at the newest one.".into());
        }
        self.change(|s| { let c = s.chats.entry(id.into()).or_default(); (c.asked, c.open) = (true, true); });
        self.call("confirm", json!({"id": id})).err()
    }

    fn phone_text(&self, topic: Option<i64>, text: &str, message: &Value) -> Option<String> {
        let bots = self.home().list_bots();
        if looks_like_secret(text) { // the app does not keep it, so it should not stay in the Telegram chat either
            let _ = self.telegram("deleteMessage", json!({"chat_id": message["chat"]["id"], "message_id": message["message_id"]}), 15);
        }
        let s = self.phone().saved();
        let known = |id: &String| bots.iter().any(|b| &b.id == id);
        let here = topic.and_then(|t| s.chats.iter().find(|(_, c)| c.topic == Some(t)).map(|(id, _)| id.clone())).or(s.current).filter(known).or_else(|| bots.first().filter(|_| bots.len() == 1).map(|b| b.id.clone()));
        let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let pick = |title: &str| {
            let rows: Vec<Value> = bots.iter().take(50).map(|b| json!([{"text": format!("{}{}", first(&b.name, 40), if b.status == Status::Ready { String::new() } else { format!(" ({})", b.status.words()) }), "callback_data": format!("use:{}", b.id)}])).collect();
            self.phone_answer(topic, title, Some(json!({"inline_keyboard": rows})));
            None
        };
        match word {
            "/bots" if !bots.is_empty() => pick("Who should get your next messages?"),
            "/new" if !rest.trim().is_empty() => match self.call("create", json!({"purpose": rest, "from": "phone"})) {
                Ok(b) => { self.change(|s| s.current = b["id"].as_str().map(String::from)); None }
                Err(e) => Some(e),
            },
            "/new" => Some("Write what the bot should do in the same message, such as: /new show me the weather in Berlin every morning at 7".into()),
            "/stop" => match here { Some(id) => self.call("stop", json!({"id": id})).err(), None => Some("Nothing is running.".into()) },
            _ if word.starts_with('/') && word != "/bots" => Some(HELP.into()),
            _ => match here {
                Some(id) => self.call("send", json!({"id": id, "text": text, "from": "phone", "topic": topic.unwrap_or(0)})).err(),
                None if bots.is_empty() => Some("There is no bot yet. Write /new and what it should do.".into()),
                None => pick("Which bot is this for? Pick one, then write your message again."),
            },
        }
    }

    // ---------- to the phone ----------
    /// Sends what the bots wrote since the last time.
    fn phone_deliver(&self, turn: u64) -> Result<bool, Refused> {
        if self.phone().saved().owner.is_none() {
            return Ok(false);
        }
        for (id, size) in self.home().chat_sizes() {
            if self.phone().seen.lock().unwrap_or_else(|e| e.into_inner()).get(&id) == Some(&size) {
                continue;
            }
            let Ok(bot) = self.home().load_bot(&id) else { continue };
            let mut chat = self.phone().saved().chats.get(&id).cloned().unwrap_or_default();
            if bot.status == Status::Ready && chat.topic.is_none() && self.phone_topic(&bot)?.is_some() {
                chat.topic = self.phone_topic(&bot)?;
                self.phone_answer(chat.topic, &format!("**{}**\nWrite here to ask this bot. What it does at its set times comes here too.", bot.name), None);
            }
            for m in self.home().messages(&id, chat.sent) {
                if !self.phone().is(turn) {
                    return Ok(false);
                }
                let from = m.data.get("from") == Some(&json!("phone"));
                if m.role == Role::User {
                    (chat.asked, chat.open) = (from, true);
                    if from {
                        chat.place = m.data.get("topic").and_then(Value::as_i64);
                    }
                } else if m.kind != Kind::Progress {
                    // An answer says where its question came from. The set-up does not, so there the last message counts.
                    let trigger = m.data.get("trigger").and_then(Value::as_str);
                    if match trigger { Some("message") => from, Some(other) => other == "schedule", None => chat.asked } {
                        self.phone_forward(&bot, &m, chat.place.filter(|_| trigger != Some("schedule")))?; // without an answer from Telegram the same message is tried again later
                    }
                    chat.open = false;
                }
                chat.sent = m.seq;
                self.change(|s| { let c = s.chats.entry(id.clone()).or_default(); (c.sent, c.asked, c.open, c.place) = (chat.sent, chat.asked, chat.open, chat.place); });
            }
            self.phone().seen.lock().unwrap_or_else(|e| e.into_inner()).insert(id.clone(), size);
        }
        self.phone_typing();
        Ok(false)
    }

    fn phone_forward(&self, bot: &Bot, m: &Message, place: Option<i64>) -> Result<(), Refused> {
        let (text, buttons) = words(m, bot);
        let named = format!("**{}**\n{text}", bot.name);
        let own = self.phone_topic(bot)?;
        let topic = match place { None => own, Some(0) => None, other => other };
        let mut sent = self.phone_send(topic, if topic.is_some() { &text } else { &named }, buttons.clone());
        // The topic was deleted on the phone: once more in a new one, and if that fails too, beside the topics.
        if topic.is_some() && sent.as_ref().is_err_and(Refused::no_topic) {
            self.change(|s| s.chats.entry(bot.id.clone()).or_default().topic = None);
            if let Some(new) = self.phone_topic(bot)? {
                sent = self.phone_send(Some(new), &text, buttons.clone());
            }
            if sent.as_ref().is_err_and(Refused::no_topic) {
                self.phone().flat.store(true, Ordering::Relaxed);
                self.change(|s| s.chats.entry(bot.id.clone()).or_default().topic = None);
                sent = self.phone_send(None, &named, buttons);
            }
        }
        sent.or_else(|e| if e.status == 400 { // this message will never pass, and must not hold up the others
            self.home().log("phone.skipped", json!({"bot_id": bot.id, "seq": m.seq, "said": e.said}));
            self.phone_answer(None, &format!("**{}** has written something that Telegram does not take. It is in the app on your computer.", bot.name), None);
            Ok(())
        } else {
            Err(e)
        })
    }

    /// The bot's own topic, or None where the chat has no topics.
    fn phone_topic(&self, bot: &Bot) -> Result<Option<i64>, Refused> {
        let s = self.phone().saved();
        if let Some(t) = s.chats.get(&bot.id).and_then(|c| c.topic) {
            return Ok(Some(t));
        }
        if self.phone().flat.load(Ordering::Relaxed) {
            return Ok(None);
        }
        match self.telegram("createForumTopic", json!({"chat_id": s.owner, "name": first(&bot.name, 120)}), 15) {
            Ok(v) => {
                let topic = v["message_thread_id"].as_i64();
                self.change(|s| s.chats.entry(bot.id.clone()).or_default().topic = topic);
                Ok(topic)
            }
            Err(e) if e.status == 400 || e.status == 403 => {
                self.phone().flat.store(true, Ordering::Relaxed);
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }

    fn phone_send(&self, topic: Option<i64>, text: &str, buttons: Option<Value>) -> Result<(), Refused> {
        let Some(owner) = self.phone().saved().owner else { return Ok(()) };
        let mut parts = pieces(text, PIECE);
        if parts.len() > PIECES {
            parts.truncate(PIECES);
            parts.push("The rest is in the app on your computer.".into());
        }
        let last = parts.len().saturating_sub(1);
        for (i, part) in parts.iter().enumerate() {
            let mut body = json!({"chat_id": owner, "text": html(part), "parse_mode": "HTML", "link_preview_options": {"is_disabled": true}});
            if let Some(t) = topic {
                body["message_thread_id"] = t.into();
            }
            if let Some(b) = buttons.as_ref().filter(|_| i == last) {
                body["reply_markup"] = b.clone();
            }
            match self.telegram("sendMessage", body.clone(), 20) {
                Err(e) if e.status == 400 && e.said.contains("parse") => { // plain text always passes
                    body["text"] = part.as_str().into();
                    if let Some(b) = body.as_object_mut() { b.shift_remove("parse_mode"); }
                    self.telegram("sendMessage", body, 20)?;
                }
                other => { other?; }
            }
        }
        Ok(())
    }

    /// "typing…" on the phone while a bot works on an answer for it.
    fn phone_typing(&self) {
        let s = self.phone().saved();
        for (id, c) in s.chats.iter().filter(|(id, c)| c.asked && c.open && self.at_work(id)) {
            let mut at = self.phone().typed.lock().unwrap_or_else(|e| e.into_inner());
            if at.get(id).is_none_or(|t: &Instant| t.elapsed() > Duration::from_secs(4)) {
                at.insert(id.clone(), Instant::now());
                drop(at);
                let mut body = json!({"chat_id": s.owner, "action": "typing"});
                if let Some(t) = c.place.or(c.topic).filter(|t| *t != 0) {
                    body["message_thread_id"] = t.into();
                }
                let _ = self.telegram("sendChatAction", body, 10);
            }
        }
    }
}

// ---------- words ----------
fn words(m: &Message, bot: &Bot) -> (String, Option<Value>) {
    match m.kind {
        Kind::Plan => {
            let plan = m.data.get("plan").and_then(|p| serde_json::from_value::<Plan>(p.clone()).ok()).unwrap_or_default();
            let hosts: Vec<&str> = m.data.get("hosts").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).collect();
            let button = json!({"inline_keyboard": [[{"text": "Confirm", "callback_data": format!("yes:{}:{}", bot.id, m.seq)}]]});
            let more = if m.data.get("change") == Some(&json!(true)) { "\nUntil you confirm, the bot works as before. Write “cancel” to leave it like that." } else { "" };
            (plan_words(&plan, &hosts) + more, (bot.status == Status::AwaitingConfirm).then_some(button))
        }
        Kind::Access => {
            let names: Vec<&str> = m.data.get("needs").and_then(Value::as_array).into_iter().flatten().filter_map(|n| n["label"].as_str()).collect();
            (format!("I need something that only you can add: {}. Please do that in the app on your computer, never here. Then I go on by myself.", names.join(", ")), None)
        }
        _ => (m.text.replace("Press Retry", "Write “retry”"), None),
    }
}

/// The card with the plan, as text: everything that the user agrees to.
fn plan_words(plan: &Plan, hosts: &[&str]) -> String {
    let mut out = vec![plan.summary.clone(), String::new(), "**What it does**".into()];
    out.extend(plan.actions.iter().map(|a| format!("- {}{}", a.description, if a.writes() { " (changes something)" } else { "" })));
    let mut access: Vec<String> = plan.needs.iter().filter_map(|n| match n.kind {
        NeedKind::Secret => Some(format!("- a key: {}", n.label)),
        NeedKind::Folder => Some(format!("- a folder, to {}: {}", if n.access == crate::models::Effect::Write { "read and change" } else { "read" }, n.value.as_str().filter(|v| !v.is_empty()).unwrap_or("not chosen yet, please choose it in the app"))),
        _ => Some(format!("- {}: {}", n.label, crate::text::plain(&n.value))),
    }).collect();
    if !hosts.is_empty() {
        access.push(format!("- websites: {}", hosts.join(", ")));
    }
    for (title, rows) in [("**What it uses**", access), ("**When it runs by itself**", plan.schedules.iter().filter(|s| s.enabled).map(|s| format!("- {}, {}", s.action.replace('_', " "), when(s))).collect()),
        ("**What I assumed**", plan.assumptions.iter().map(|a| format!("- {a}")).collect())] {
        if !rows.is_empty() {
            out.extend([String::new(), title.into()]);
            out.extend(rows);
        }
    }
    out.extend([String::new(), "Press Confirm, or write what to change.".into()]);
    out.join("\n")
}

/// Pieces that Telegram takes, cut between lines where possible. Telegram counts like UTF-16 does.
fn pieces(text: &str, most: usize) -> Vec<String> {
    let size = |t: &str| t.encode_utf16().count();
    let (mut out, mut now, mut code) = (Vec::new(), String::new(), false);
    for line in text.trim().split('\n') {
        let mut line = line.to_string();
        loop {
            if size(&now) + size(&line) < most {
                now += &line;
                now.push('\n');
                break;
            }
            if now.trim().is_empty() || now.trim() == "```" { // one line that is longer than a message
                let mut n = 0;
                let cut = line.char_indices().find(|(_, c)| { n += c.len_utf16(); n + 8 > most }).map_or(line.len(), |(i, _)| i);
                now += &line[..cut];
                line = line[cut..].to_string();
            }
            out.push(std::mem::take(&mut now));
            if code {
                now = "```\n".into(); // the block goes on in the next message
            }
        }
        if line.trim_start().starts_with("```") {
            code = !code;
        }
    }
    out.push(now);
    out.retain(|p| !p.trim().is_empty() && p.trim() != "```");
    out
}

/// The Markdown that bots write, as far as Telegram can show it. What does not fit stays as it is.
fn html(text: &str) -> String {
    let safe = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;");
    let (mut out, mut code) = (Vec::new(), false);
    for line in text.trim_end().split('\n') {
        if line.trim_start().starts_with("```") {
            code = !code;
            out.push(if code { "<pre>" } else { "</pre>" }.to_string());
            continue;
        }
        let line = safe(line);
        if code {
            out.push(line);
            continue;
        }
        let line = crate::rx!(r"^#{1,6}\s+(.+)$").replace(&line, |c: &regex::Captures| format!("**{}**", c[1].replace("**", ""))).into_owned();
        let line = crate::rx!(r"^(\s*)[-*]\s+").replace(&line, "$1• ").into_owned();
        // What stands in `code` is not looked at again.
        let parts: Vec<String> = crate::rx!(r"`[^`]+`|[^`]+|`").find_iter(&line).map(|m| {
            let t = m.as_str();
            if t.len() > 2 && t.starts_with('`') {
                return format!("<code>{}</code>", t.trim_matches('`'));
            }
            let t = crate::rx!(r"\*\*([^*]+)\*\*").replace_all(t, "<b>$1</b>");
            crate::rx!(r"\[([^\]\[]+)\]\((https://[^\s()]+)\)|(https://)(?:www\.)?([^\s/()]+)(/[^\s()]{60,})").replace_all(&t, |c: &regex::Captures| match c.get(1) {
                Some(title) => format!("<a href=\"{}\">{}</a>", &c[2], title.as_str()),
                None => format!("<a href=\"{}\">{}</a>", &c[0], &c[4]), // a long link fills the screen of a phone
            }).into_owned()
        }).collect();
        out.push(parts.concat());
    }
    if code {
        out.push("</pre>".into());
    }
    out.join("\n").replace("<pre>\n", "<pre>").replace("\n</pre>", "</pre>")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_becomes_what_telegram_shows() {
        assert_eq!(html("## Top <b>\n- **Rust** & [2.0](https://x.example/a?b=1&c=2)\n* `a<b **c**`"), "<b>Top &lt;b&gt;</b>\n• <b>Rust</b> &amp; <a href=\"https://x.example/a?b=1&amp;c=2\">2.0</a>\n• <code>a&lt;b **c**</code>");
        let long = format!("https://news.example/{}", "a1".repeat(40));
        assert_eq!(html(&format!("• One — {long}\nhttps://x.example/1")), format!("• One — <a href=\"{long}\">news.example</a>\nhttps://x.example/1"));
        assert_eq!(html("```js\nlet a = \"**1**\";\n```\nend"), "<pre>let a = &quot;**1**&quot;;</pre>\nend");
        assert_eq!(html("[x](javascript:1) \"><script>"), "[x](javascript:1) &quot;&gt;&lt;script&gt;");
    }

    #[test]
    fn long_texts_are_cut_between_lines_and_lose_nothing() {
        let rows: String = (0..400).map(|i| format!("row {i} 🦀 with some words\n")).collect();
        let cut = pieces(&rows, 500);
        assert!(cut.iter().all(|p| p.encode_utf16().count() <= 500) && cut.len() > 10);
        assert_eq!(cut.concat().trim(), rows.trim());
        let long = "🦀é".repeat(3000);
        let cut = pieces(&long, 500);
        assert!(cut.iter().all(|p| p.encode_utf16().count() <= 500));
        assert_eq!(cut.concat().replace('\n', ""), long);
        let block = pieces(&format!("```\n{}```\nend", "a line of code\n".repeat(100)), 500);
        assert!(block.iter().all(|p| p.starts_with("```")), "{block:?}");
        assert_eq!(pieces("  ", 500), Vec::<String>::new());
    }
}
