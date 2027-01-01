//! Jev or Laya: which option of a bot fits a message? Jev and a Laya server speak the same protocol, POST /v1/systemone,
//! and give a probability for each option. Laya inside the app gives more: what its inner layers make of the message.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{json, Value};

use crate::app::Harness;
use crate::certainty::{self, Certainty};
use crate::models::RouterSpec;
use crate::net::{Request, Response, Trouble};
use crate::router::Reading;
use crate::settings::EngineKind;
use crate::text::first;

pub const JEV_KEY: &str = "TYPESAFE_API_KEY";
pub const JEV_KEY_PAGE: &str = "https://console.typesafe.ai/keys";
pub const LAYA_KEY: &str = "LAYA_API_KEY";
/// Where laya-serve listens unless told otherwise.
pub const LAYA_URL: &str = "http://127.0.0.1:8000";
const JEV: &str = "https://api.typesafe.ai";
/// The layers of Laya that a decision reads. Short messages are told apart best in the middle; the later ones look for an
/// answer to Laya's own kind of question. Layers after the last one here are never run.
pub const LAYERS: [usize; 3] = [8, 11, 14];
/// How many example messages go to Laya at once. More would block the chat of another bot for too long.
const BATCH: usize = 16;

#[derive(Clone, Debug, PartialEq)]
pub enum Decider {
    Jev { key: String, model: String },
    Laya { url: String, key: Option<String> },
    /// Laya inside the app, from the folder with its weights.
    Own { folder: PathBuf },
}

impl Decider {
    /// Another id means other numbers, so the bots have to learn again.
    pub fn id(&self) -> String {
        match self {
            Decider::Jev { model, .. } => format!("jev {model}"),
            Decider::Laya { .. } => "laya".into(),
            Decider::Own { folder } => format!("laya inside {}", weights_mark(folder)),
        }
    }
    pub fn name(&self) -> &'static str {
        match self {
            Decider::Jev { .. } => "Jev",
            Decider::Laya { .. } | Decider::Own { .. } => "Laya",
        }
    }
    pub fn reads_layers(&self) -> bool {
        matches!(self, Decider::Own { .. })
    }
    /// How far to trust these weights. None: they come without it, or it is not Laya inside the app.
    pub fn formula(&self) -> Option<Certainty> {
        if let Decider::Own { folder } = self { Certainty::read(folder) } else { None }
    }
    fn request(&self, path: &str, body: Option<&Value>) -> Request {
        let (base, key) = match self {
            Decider::Jev { key, .. } => (JEV, Some(key)),
            Decider::Laya { url, key } => (url.trim_end_matches('/'), key.as_ref()),
            Decider::Own { .. } => unreachable!("Laya inside the app is not asked over the network"),
        };
        let url = format!("{base}{path}");
        let request = body.map_or_else(|| Request::get(&url), |b| Request::post(&url, b));
        key.map_or(request.clone(), |k| request.header("authorization", &format!("Bearer {k}")))
    }
}

/// Tells one set of weights from another: a fine-tuned Laya has the same names and the same size as the original, and a bot
/// that learned from one must not decide with the other. Reads 16 small pieces of the file, which takes no time.
fn weights_mark(folder: &Path) -> String {
    const PIECES: u64 = 16;
    let read = || -> std::io::Result<u32> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = std::fs::File::open(folder.join("model.safetensors"))?;
        let size = file.metadata()?.len();
        let mut hash = crc32fast::Hasher::new();
        hash.update(&size.to_le_bytes());
        for i in 0..PIECES {
            file.seek(SeekFrom::Start(size / PIECES * i))?;
            let mut piece = Vec::with_capacity(4096);
            (&mut file).take(4096).read_to_end(&mut piece)?;
            hash.update(&piece);
        }
        Ok(hash.finalize())
    };
    read().map_or_else(|_| "?".into(), |h| format!("{h:08x}"))
}

impl Harness {
    /// The one the user set up. None: the LLM decides.
    pub fn decider(&self) -> Option<Decider> {
        let engine = self.home.settings().engine;
        let jev = || self.home.key(JEV_KEY).map(|key| Decider::Jev { key, model: engine.jev_model.clone() });
        let own = || (!engine.laya_folder.is_empty()).then(|| Decider::Own { folder: engine.laya_folder.clone().into() });
        let served = || (!engine.laya_url.is_empty()).then(|| Decider::Laya { url: engine.laya_url.clone(), key: self.home.key(LAYA_KEY) });
        match engine.kind {
            EngineKind::Auto => jev().or_else(own).or_else(served),
            EngineKind::Jev => jev(),
            EngineKind::Laya => own().or_else(served),
            EngineKind::Llm => None,
        }
    }

    /// Laya inside the app. It is opened with the first message and stays open; that takes a millisecond, because its weights
    /// are only looked at where they are on disk.
    pub fn laya(&self, folder: &Path) -> Result<Arc<laya::Laya>, String> {
        let mut open = self.laya.lock().unwrap();
        if let Some((_, laya)) = open.as_ref().filter(|(of, _)| of == folder) {
            return Ok(laya.clone());
        }
        let laya = Arc::new(laya::Laya::open(folder, &self.home.data().join("laya-tokenizer.bin"))?);
        if laya.layers() < LAYERS[LAYERS.len() - 1] {
            return Err("This Laya has fewer layers than the app reads.".into());
        }
        *open = Some((folder.into(), laya.clone()));
        Ok(laya)
    }

    /// Where the weights of Laya may be: in the app's own folder, or where HARNESS_LAYA_DIR says.
    pub fn usual_laya_folders(&self) -> Vec<PathBuf> {
        let told = std::env::var_os("HARNESS_LAYA_DIR").map(PathBuf::from);
        told.into_iter().chain([self.home.data().join("laya")]).filter(|f| f.join("model.safetensors").is_file()).collect()
    }

    /// What the engine says about each text.
    pub fn readings(&self, d: &Decider, spec: &RouterSpec, texts: &[String]) -> Result<Vec<Reading>, String> {
        let Decider::Own { folder } = d else {
            return Ok(self.option_scores(d, spec, texts)?.into_iter().map(Reading::Scores).collect());
        };
        let started = std::time::Instant::now();
        let laya = self.laya(folder).inspect_err(|e| self.decider_trouble.lock().unwrap().clone_from(e))?;
        let out = laya.read(texts, &LAYERS).into_iter().map(Reading::Layers).collect();
        self.home.log("decide.call", json!({"engine": d.id(), "states": texts.len(), "ms": started.elapsed().as_millis() as u64}));
        Ok(out)
    }

    /// Laya's own answer to a message, one probability per option. It reads all options for that, so it is slow.
    pub fn own_answer(&self, d: &Decider, formula: &Certainty, spec: &RouterSpec, text: &str) -> Option<Vec<f64>> {
        let Decider::Own { folder } = d else { return None };
        let laya = self.laya(folder).ok()?;
        let options: Vec<(String, String)> = spec.options.iter().map(|(name, about)| {
            let known = spec.examples.iter().filter(|e| e.label == *name).map(|e| e.text.as_str());
            (name.clone(), certainty::with_examples(about.as_str().unwrap_or_default(), &certainty::closest(text, known, formula.shown)))
        }).collect();
        let answer = laya.answer(&laya.question(certainty::QUESTION, &options, if formula.shown > 0 { 384 } else { 256 }), &[text])?.pop()?;
        Some(answer.into_iter().map(f64::from).collect())
    }

    /// Does it answer, and does it take the key? Costs nothing. The answer says what it is in a few words.
    pub fn test_decider(&self, d: &Decider) -> Result<String, String> {
        if let Decider::Own { folder } = d {
            let laya = self.laya(folder)?;
            let tuned = Certainty::read(folder).is_some();
            let started = std::time::Instant::now();
            laya.read(&["hi"], &LAYERS);
            if tuned { // then a decision also takes Laya's own answer
                let options = [("mail", "The user wants to see new mail"), ("other", "Anything else")].map(|(k, v)| (k.to_string(), v.to_string()));
                laya.answer(&laya.question(certainty::QUESTION, &options, 256), &["hi"]);
            }
            return Ok(format!("{} runs inside the app. It answered in {} ms.", if tuned { "The fine-tuned Laya" } else { "Laya" }, started.elapsed().as_millis().max(1)));
        }
        let path = if matches!(d, Decider::Jev { .. }) { "/v1/models" } else { "/health" };
        let answer = self.net.send(&d.request(path, None).seconds(8)).map_err(|e| unreachable(d, e.kind))?;
        if answer.status != 200 {
            return Err(refused(d, &answer));
        }
        let data = answer.json().unwrap_or_default();
        match d {
            Decider::Jev { model, .. } => {
                let known: Vec<&str> = data["models"].as_array().or(data["data"].as_array()).into_iter().flatten()
                    .filter_map(|m| m.as_str().or(m["id"].as_str()).or(m["name"].as_str())).collect();
                if known.is_empty() || known.contains(&model.as_str()) { Ok(format!("Jev answers. Model {model}.")) }
                else { Err(format!("Jev does not offer the model {model} to this key. It offers {}.", known.join(", "))) }
            }
            Decider::Laya { .. } if data["status"] == "ok" => {
                let device = data["device"].as_str().map(|d| format!(" on {d}")).unwrap_or_default();
                Ok(format!("Laya answers{device}."))
            }
            Decider::Laya { url, .. } => Err(format!("Something answers at {url}, but it is not Laya.")),
            Decider::Own { .. } => unreachable!("answered above"),
        }
    }

    /// Asks the one in use whether it is there, so that the app can say so before a message needs it.
    pub fn check_decider(&self) {
        *self.decider_trouble.lock().unwrap() = self.decider().and_then(|d| self.test_decider(&d).err()).unwrap_or_default();
    }

    /// For each text, the probability of every option, in the order of the options.
    pub fn option_scores(&self, d: &Decider, spec: &RouterSpec, texts: &[String]) -> Result<Vec<Vec<f64>>, String> {
        let question = json!({"pick": {"type": "choice", "instructions": spec.instructions, "criteria": spec.options}});
        let labels = spec.labels();
        let read = |answer: &Value| -> Option<Vec<f64>> {
            let p = answer["answers"]["pick"]["probabilities"].as_object()?;
            labels.iter().map(|l| p.get(l).and_then(Value::as_f64)).collect()
        };
        let odd = || format!("{} answered in a form the app does not know.", d.name());
        let mut out = Vec::with_capacity(texts.len());
        match d {
            Decider::Laya { .. } if texts.len() > 1 => {
                for part in texts.chunks(BATCH) {
                    let answer = self.ask_decider(d, "/v1/systemone/batch", &json!({"states": part, "questions": question}))?;
                    let rows: Option<Vec<Vec<f64>>> = answer["results"].as_array().map(|r| r.iter().map_while(read).collect());
                    out.extend(rows.filter(|r| r.len() == part.len()).ok_or_else(odd)?);
                }
            }
            _ => {
                for text in texts {
                    let mut body = json!({"state": text, "questions": question});
                    if let Decider::Jev { model, .. } = d {
                        body["model"] = model.as_str().into();
                    }
                    out.push(read(&self.ask_decider(d, "/v1/systemone", &body)?).ok_or_else(odd)?);
                }
            }
        }
        Ok(out)
    }

    fn ask_decider(&self, d: &Decider, path: &str, body: &Value) -> Result<Value, String> {
        const TRIES: u32 = 3;
        let started = std::time::Instant::now();
        // Laya loads its model with the first request, which can take a minute on a slow disk.
        let request = d.request(path, Some(body)).seconds(if matches!(d, Decider::Jev { .. }) { 30 } else { 120 });
        let mut attempt = 1;
        loop {
            let (error, wait) = match self.net.send(&request) {
                Ok(r) if r.status == 200 => {
                    self.home.log("decide.call", json!({"engine": d.id(), "path": path, "states": body["states"].as_array().map_or(1, Vec::len),
                        "ms": started.elapsed().as_millis() as u64, "attempt": attempt}));
                    self.decider_trouble.lock().unwrap().clear();
                    return r.json().ok_or_else(|| format!("{} answered with something that is not JSON.", d.name()));
                }
                Ok(r) => {
                    let passing = matches!(r.status, 429 | 503 | 529);
                    (refused(d, &r), passing.then(|| r.retry_after().unwrap_or(f64::from(attempt))))
                }
                Err(e) => (unreachable(d, e.kind), None),
            };
            match wait.filter(|w| attempt < TRIES && *w <= 20.0) {
                Some(w) => (self.sleep)(std::time::Duration::from_secs_f64(w)),
                None => {
                    self.home.log("error", json!({"where": "decide", "engine": d.id(), "error": error, "attempt": attempt}));
                    self.decider_trouble.lock().unwrap().clone_from(&error);
                    return Err(error);
                }
            }
            attempt += 1;
        }
    }
}

fn unreachable(d: &Decider, kind: Trouble) -> String {
    match (d, kind) {
        (_, Trouble::Timeout) => format!("{} took too long to answer.", d.name()),
        (Decider::Jev { .. }, _) => "Could not reach api.typesafe.ai. Check the internet connection.".into(),
        (Decider::Laya { url, .. }, _) => format!("Laya is not answering at {url}. Start it with: laya-serve"),
        (Decider::Own { .. }, _) => "Laya could not be read.".into(),
    }
}

fn refused(d: &Decider, r: &Response) -> String {
    let said = crate::wire::said(r);
    let said = if said.is_empty() { String::new() } else { format!(" It says: \"{}\"", first(&said, 200)) };
    match (r.status, d) {
        (401 | 403, Decider::Jev { .. }) => "Jev did not accept the key.".into(),
        (401 | 403, _) => format!("This Laya server wants a key ({LAYA_KEY}), or did not accept the one it got."),
        (402, _) => format!("The {} account has no credit left.{said}", d.name()),
        (429, _) => format!("The {} limit is reached.{said}", d.name()),
        (404, Decider::Laya { url, .. }) => format!("Something answers at {url}, but it is not Laya."),
        _ => format!("{} answered with an error (HTTP {}).{said}", d.name(), r.status),
    }
}
