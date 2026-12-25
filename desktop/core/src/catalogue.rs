//! Every provider and model the app knows. The list ships with the app and comes from models.dev (MIT licence);
//! the user can refresh it. Servers on this computer and one address of the user's own come on top.

use std::collections::BTreeMap;
use std::io::Read;

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::home::Home;
use crate::net::{Net, Request};
use crate::settings::CustomServer;
use crate::wire::Style;

const SHIPPED: &[u8] = include_bytes!("../data/models.json.gz");
pub const SOURCE: &str = "https://models.dev/api.json";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelInfo {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<usize>,
    /// Some models take less text than the window holds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<usize>,
    /// USD per million tokens: new input, output, cached input.
    #[serde(rename = "in", skip_serializing_if = "Option::is_none")]
    pub price_in: Option<f64>,
    #[serde(rename = "out", skip_serializing_if = "Option::is_none")]
    pub price_out: Option<f64>,
    #[serde(rename = "cached", skip_serializing_if = "Option::is_none")]
    pub price_cached: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<bool>,
    /// Can it force a reply into a JSON schema?
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json: Option<bool>,
    /// The thinking levels it takes by name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<Vec<Option<String>>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub released: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old: Option<bool>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Row {
    name: String,
    api: Option<String>,
    npm: Option<String>,
    env: Option<Vec<String>>,
    doc: Option<String>,
    models: BTreeMap<String, ModelInfo>,
}

/// Where to send requests and with which key.
#[derive(Clone, Debug, PartialEq)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub style: Style,
    /// Without a slash at the end.
    pub base: String,
    /// The name of its key in keys.env. None: it needs no key.
    pub key_name: Option<String>,
    /// Where the user makes a key.
    pub key_page: String,
    pub local: bool,
}

/// Addresses that models.dev leaves out, because its own software has them built in.
const ADDRESSES: &[(&str, &str)] = &[
    ("openai", "https://api.openai.com/v1"), ("anthropic", "https://api.anthropic.com/v1"), ("groq", "https://api.groq.com/openai/v1"),
    ("google", "https://generativelanguage.googleapis.com/v1beta/openai"), ("mistral", "https://api.mistral.ai/v1"),
    ("xai", "https://api.x.ai/v1"), ("togetherai", "https://api.together.xyz/v1"), ("cerebras", "https://api.cerebras.ai/v1"),
    ("deepinfra", "https://api.deepinfra.com/v1/openai"), ("perplexity", "https://api.perplexity.ai"),
    ("cohere", "https://api.cohere.ai/compatibility/v1"), ("venice", "https://api.venice.ai/api/v1"),
    ("vercel", "https://ai-gateway.vercel.sh/v1"), ("aihubmix", "https://aihubmix.com/v1"), ("ollama-cloud", "https://ollama.com"),
];
/// Named first in the lists. The pages are where a key is made.
const KNOWN: &[(&str, &str)] = &[
    ("groq", "https://console.groq.com/keys"), ("anthropic", "https://platform.claude.com/settings/keys"),
    ("openai", "https://platform.openai.com/api-keys"), ("google", "https://aistudio.google.com/apikey"),
    ("openrouter", "https://openrouter.ai/settings/keys"), ("ollama-cloud", "https://ollama.com/settings/keys"),
    ("deepseek", "https://platform.deepseek.com/api_keys"), ("mistral", "https://console.mistral.ai/api-keys"),
    ("xai", "https://console.x.ai"), ("cerebras", "https://cloud.cerebras.ai"), ("togetherai", "https://api.together.ai/settings/api-keys"),
    ("fireworks-ai", "https://app.fireworks.ai/settings/users/api-keys"), ("moonshotai", "https://platform.moonshot.ai/console/api-keys"),
    ("zai", "https://z.ai/manage-apikey/apikey-list"), ("huggingface", "https://huggingface.co/settings/tokens"),
    ("nvidia", "https://build.nvidia.com/settings/api-keys"), ("perplexity", "https://www.perplexity.ai/settings/api"),
    ("cohere", "https://dashboard.cohere.com/api-keys"), ("deepinfra", "https://deepinfra.com/dash/api_keys"),
];
/// The model proposed when a key of this provider is the first one. For the others the user picks.
const FIRST_MODEL: &[(&str, &str)] = &[
    ("groq", "openai/gpt-oss-120b"), ("ollama-cloud", "gpt-oss:120b"),
    ("openrouter", "openai/gpt-oss-120b"), ("cerebras", "gpt-oss-120b"),
];

pub const OLLAMA: &str = "ollama";
pub const LMSTUDIO: &str = "lmstudio";
pub const CUSTOM: &str = "custom";
pub const CUSTOM_KEY: &str = "CUSTOM_LLM_API_KEY";

pub struct Catalogue {
    rows: BTreeMap<String, Row>,
    /// When the list was fetched, or None for the one that came with the app.
    pub refreshed: Option<String>,
}

impl Catalogue {
    pub fn load(home: &Home) -> Catalogue {
        if let Some(mut saved) = home.read_json::<Value>(&home.data().join("models.json")) {
            let at = saved["at"].as_str().map(String::from);
            if let Ok(rows) = serde_json::from_value(saved["providers"].take()) {
                return Catalogue { rows, refreshed: at };
            }
        }
        let mut text = String::new();
        flate2::read::GzDecoder::new(SHIPPED).read_to_string(&mut text).expect("the shipped list unpacks");
        Catalogue { rows: serde_json::from_str(&text).expect("the shipped list is valid"), refreshed: None }
    }

    /// Fetches the newest list and saves it. Nothing about the user is sent.
    pub fn refresh(home: &Home, net: &dyn Net) -> Result<Catalogue, String> {
        let mut request = Request::get(SOURCE).seconds(60);
        request.limit = 60_000_000;
        let answer = net.send(&request).map_err(|e| format!("models.dev did not answer: {}", e.detail))?;
        let rows = answer.json().map(|v| trim(&v)).filter(|r| answer.status == 200 && r.len() > 20)
            .ok_or("models.dev answered with something else than its list of models.")?;
        let at = crate::home::now();
        home.write_json(&home.data().join("models.json"), &json!({"at": at, "providers": rows})).map_err(|e| e.to_string())?;
        Ok(Catalogue { rows, refreshed: Some(at) })
    }

    pub fn provider(&self, id: &str, custom: Option<&CustomServer>) -> Option<Provider> {
        let local = |name: &str, base: &str, style| Provider {
            id: id.into(), name: name.into(), style, base: base.into(), key_name: None, key_page: String::new(), local: true,
        };
        match id {
            OLLAMA => return Some(local("Ollama on this computer", "http://127.0.0.1:11434", Style::Ollama)),
            LMSTUDIO => return Some(local("LM Studio on this computer", "http://127.0.0.1:1234/v1", Style::OpenAi)),
            CUSTOM => {
                let c = custom?;
                return Some(Provider {
                    id: id.into(), name: c.name.clone(), style: c.style, base: c.url.trim_end_matches('/').into(),
                    key_name: Some(CUSTOM_KEY.into()), key_page: String::new(), local: crate::net::is_local(&c.url),
                });
            }
            _ => {}
        }
        let row = self.rows.get(id)?;
        let npm = row.npm.as_deref().unwrap_or("");
        let base = ADDRESSES.iter().find(|(p, _)| *p == id).map(|(_, a)| a.to_string()).or_else(|| row.api.clone())?;
        if base.contains('$') || !base.starts_with("https://") || matches!(npm, "@ai-sdk/amazon-bedrock" | "@ai-sdk/azure" | "@ai-sdk/google-vertex") {
            return None; // these need more than one key and an address
        }
        let style = match npm {
            "@ai-sdk/anthropic" => Style::Anthropic,
            _ if id == "ollama-cloud" => Style::Ollama,
            _ => Style::OpenAi,
        };
        let names = row.env.as_deref().unwrap_or(&[]);
        let key = names.iter().find(|n| *n == "GEMINI_API_KEY").or_else(|| names.iter().find(|n| n.contains("KEY") || n.contains("TOKEN")))?;
        let page = KNOWN.iter().find(|(p, _)| *p == id).map(|(_, a)| a.to_string()).or_else(|| row.doc.clone()).unwrap_or_default();
        Some(Provider { id: id.into(), name: row.name.clone(), style, base: base.trim_end_matches('/').into(), key_name: Some(key.clone()), key_page: page, local: false })
    }

    /// The well-known ones first, then the others by name. Local servers and the custom one are not in here.
    pub fn providers(&self) -> Vec<Provider> {
        let mut out: Vec<Provider> = self.rows.keys().filter(|id| *id != LMSTUDIO).filter_map(|id| self.provider(id, None)).collect();
        let rank = |p: &Provider| KNOWN.iter().position(|(k, _)| *k == p.id).unwrap_or(usize::MAX);
        out.sort_by(|a, b| rank(a).cmp(&rank(b)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
        out
    }

    pub fn is_known(id: &str) -> bool {
        KNOWN.iter().any(|(k, _)| *k == id)
    }

    /// Which provider a key belongs to. Several can share a name; the first in the list wins.
    pub fn by_key(&self, key_name: &str) -> Option<Provider> {
        self.providers().into_iter().find(|p| p.key_name.as_deref() == Some(key_name))
    }

    pub fn models(&self, provider: &str) -> Option<&BTreeMap<String, ModelInfo>> {
        self.rows.get(provider).map(|r| &r.models)
    }

    /// What is known about a model. A server of the user's own may offer one that another provider describes.
    pub fn model(&self, provider: &str, model: &str) -> Option<ModelInfo> {
        self.models(provider)?.get(model).cloned()
    }

    pub fn first_model(provider: &str) -> Option<&'static str> {
        FIRST_MODEL.iter().find(|(p, _)| *p == provider).map(|(_, m)| *m)
    }

    pub fn count(&self) -> (usize, usize) {
        (self.rows.len(), self.rows.values().map(|r| r.models.len()).sum())
    }
}

/// models.dev's file in the short form that ships with the app. tools/trim_catalogue.py does the same.
fn trim(source: &Value) -> BTreeMap<String, Row> {
    let mut out = BTreeMap::new();
    for (id, p) in source.as_object().into_iter().flatten() {
        let mut row: Row = Row {
            name: p["name"].as_str().unwrap_or(id).into(),
            api: p["api"].as_str().map(String::from),
            npm: p["npm"].as_str().map(String::from),
            env: serde_json::from_value(p["env"].clone()).ok(),
            doc: p["doc"].as_str().map(String::from),
            models: BTreeMap::new(),
        };
        for (name, m) in p["models"].as_object().into_iter().flatten() {
            let writes_text = m["modalities"]["output"].as_array().is_none_or(|o| o.iter().any(|x| x == "text"));
            let size = |v: &Value| v.as_u64().filter(|n| *n > 0).map(|n| n as usize);
            let Some(context) = size(&m["limit"]["context"]).filter(|_| writes_text) else { continue };
            let effort = m["reasoning_options"].as_array().into_iter().flatten().find(|o| o["type"] == "effort")
                .and_then(|o| serde_json::from_value(o["values"].clone()).ok());
            row.models.insert(name.clone(), ModelInfo {
                name: m["name"].as_str().map(String::from), context: Some(context), output: size(&m["limit"]["output"]),
                input: size(&m["limit"]["input"]), price_in: m["cost"]["input"].as_f64(), price_out: m["cost"]["output"].as_f64(),
                price_cached: m["cost"]["cache_read"].as_f64(), reasoning: m["reasoning"].as_bool(), temperature: m["temperature"].as_bool(),
                json: m["structured_output"].as_bool(), effort, released: m["release_date"].as_str().map(String::from),
                old: (m["status"] == "deprecated").then_some(true),
            });
        }
        if !row.models.is_empty() {
            out.insert(id.clone(), row);
        }
    }
    out
}

/// One entry of a server's own model list, whatever that server calls the fields.
pub fn read_entry(m: &Value) -> (String, ModelInfo) {
    let size = |paths: &[&str]| paths.iter().find_map(|p| m.pointer(p).and_then(Value::as_u64)).filter(|n| *n > 0).map(|n| n as usize);
    let id = m["id"].as_str().or_else(|| m["name"].as_str()).or_else(|| m["model"].as_str()).unwrap_or("").trim_start_matches("models/").to_string();
    let info = ModelInfo {
        name: m["display_name"].as_str().or_else(|| m["name"].as_str()).filter(|n| *n != id).map(String::from),
        // Groq, OpenRouter and Together, Anthropic, vLLM, Mistral, LM Studio, llama.cpp
        context: size(&["/loaded_context_length", "/top_provider/context_length", "/context_window", "/context_length", "/max_input_tokens", "/max_model_len",
            "/max_context_length", "/meta/n_ctx", "/meta/n_ctx_train", "/inputTokenLimit"]),
        output: size(&["/top_provider/max_completion_tokens", "/max_completion_tokens", "/max_output_tokens", "/max_output_length", "/outputTokenLimit"])
            .or_else(|| m.get("max_input_tokens").and_then(|_| size(&["/max_tokens"]))),
        ..ModelInfo::default()
    };
    (id, info)
}

/// The list in an answer of {data: [...]}, {models: [...]} or [...].
pub fn read_list(answer: &Value) -> Vec<(String, ModelInfo)> {
    let rows = answer["data"].as_array().or_else(|| answer["models"].as_array()).or_else(|| answer.as_array());
    rows.into_iter().flatten().map(read_entry).filter(|(id, _)| !id.is_empty()).collect()
}

/// For the interface.
pub fn info_json(id: &str, info: &ModelInfo) -> Map<String, Value> {
    let mut row = match serde_json::to_value(info) {
        Ok(Value::Object(m)) => m,
        _ => Map::new(),
    };
    row.insert("id".into(), id.into());
    row
}
