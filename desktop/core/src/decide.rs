//! Jev or Laya: which option of a bot fits a message? Both speak the same protocol, POST /v1/systemone.

use serde_json::{json, Value};

use crate::app::Harness;
use crate::models::RouterSpec;
use crate::net::{Request, Response, Trouble};
use crate::settings::EngineKind;
use crate::text::first;

pub const JEV_KEY: &str = "TYPESAFE_API_KEY";
pub const JEV_KEY_PAGE: &str = "https://console.typesafe.ai/keys";
pub const LAYA_KEY: &str = "LAYA_API_KEY";
/// Where laya-serve listens unless told otherwise.
pub const LAYA_URL: &str = "http://127.0.0.1:8000";
const JEV: &str = "https://api.typesafe.ai";
/// How many example messages go to Laya at once. More would block the chat of another bot for too long.
const BATCH: usize = 16;

#[derive(Clone, Debug, PartialEq)]
pub enum Decider {
    Jev { key: String, model: String },
    Laya { url: String, key: Option<String> },
}

impl Decider {
    /// Another id means other numbers, so the bots have to learn again.
    pub fn id(&self) -> String {
        match self {
            Decider::Jev { model, .. } => format!("jev {model}"),
            Decider::Laya { .. } => "laya".into(),
        }
    }
    pub fn name(&self) -> &'static str {
        match self {
            Decider::Jev { .. } => "Jev",
            Decider::Laya { .. } => "Laya",
        }
    }
    fn request(&self, path: &str, body: Option<&Value>) -> Request {
        let (base, key) = match self {
            Decider::Jev { key, .. } => (JEV, Some(key)),
            Decider::Laya { url, key } => (url.trim_end_matches('/'), key.as_ref()),
        };
        let url = format!("{base}{path}");
        let request = body.map_or_else(|| Request::get(&url), |b| Request::post(&url, b));
        key.map_or(request.clone(), |k| request.header("authorization", &format!("Bearer {k}")))
    }
}

impl Harness {
    /// The one the user set up. None: the LLM decides.
    pub fn decider(&self) -> Option<Decider> {
        let engine = self.home.settings().engine;
        let jev = || self.home.key(JEV_KEY).map(|key| Decider::Jev { key, model: engine.jev_model.clone() });
        let laya = || (!engine.laya_url.is_empty()).then(|| Decider::Laya { url: engine.laya_url.clone(), key: self.home.key(LAYA_KEY) });
        match engine.kind {
            EngineKind::Auto => jev().or_else(laya),
            EngineKind::Jev => jev(),
            EngineKind::Laya => laya(),
            EngineKind::Llm => None,
        }
    }

    /// Does it answer, and does it take the key? Costs nothing. The answer says what it is in a few words.
    pub fn test_decider(&self, d: &Decider) -> Result<String, String> {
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
