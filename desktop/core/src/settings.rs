//! What the user chose, in data/settings.json, and what the app learned about models, in data/limits.json. No secrets.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::home::Home;
use crate::wire::Style;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub model: Option<ModelChoice>,
    pub engine: EngineChoice,
    /// A server with an address of its own, such as vLLM or a company gateway.
    pub custom: Option<CustomServer>,
    /// The first-run page was finished or skipped.
    pub welcomed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelChoice {
    pub provider: String,
    pub model: String,
    /// Set by the user. Wins over everything the app finds out by itself.
    pub context: Option<usize>,
    pub per_minute: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CustomServer {
    pub name: String,
    pub url: String,
    pub style: Style,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EngineKind {
    /// Jev when it has a key, else Laya when it has an address, else the LLM.
    #[default]
    Auto,
    Jev,
    Laya,
    Llm,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EngineChoice {
    pub kind: EngineKind,
    /// The folder with Laya's weights, to run it inside the app. Empty = not used. Goes before `laya_url`.
    pub laya_folder: String,
    /// Where laya-serve runs. Empty = not used.
    pub laya_url: String,
    /// Pinned, because a newer model answers with other numbers and the bots would need new training.
    pub jev_model: String,
}

impl Default for EngineChoice {
    fn default() -> Self {
        EngineChoice { kind: EngineKind::Auto, laya_folder: String::new(), laya_url: String::new(), jev_model: "jev-1.16.0".into() }
    }
}

/// What a server or an error said about one model.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Learned {
    /// From the server's own list of models.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asked_context: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asked_output: Option<usize>,
    /// From an error, so it wins over what the list says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_context: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_output: Option<usize>,
    /// Tokens per minute of this account.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub per_minute: Option<usize>,
    /// Request fields that this model does not take.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub refuses: Vec<String>,
}

pub type Limits = BTreeMap<String, Learned>;

impl Home {
    pub fn settings(&self) -> Settings {
        self.read_json(&self.data().join("settings.json")).unwrap_or_default()
    }
    pub fn save_settings(&self, s: &Settings) -> Result<(), String> {
        self.write_json(&self.data().join("settings.json"), s).map_err(|e| format!("The settings could not be saved: {e}"))
    }
    pub fn learned(&self, provider: &str, model: &str) -> Learned {
        self.read_json::<Limits>(&self.data().join("limits.json")).unwrap_or_default().remove(&format!("{provider}|{model}")).unwrap_or_default()
    }
    /// Changes one row. Returns false when nothing is new.
    pub fn learn(&self, provider: &str, model: &str, change: impl FnOnce(&mut Learned)) -> bool {
        let path = self.data().join("limits.json");
        let mut all: Limits = self.read_json(&path).unwrap_or_default();
        let row = all.entry(format!("{provider}|{model}")).or_default();
        let before = row.clone();
        change(row);
        *row != before && self.write_json(&path, &all).is_ok()
    }
}
