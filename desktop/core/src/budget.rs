//! How much text one request may hold. Everything the app sends to an LLM is cut to these sizes, and they follow from
//! the model that is chosen right now, so switching the model shifts them all.
//!
//! The size of the window is looked up in this order: what the user set, what an error said, what the server's own list
//! says, models.dev, the family of the model, a careful guess that the interface marks as assumed.

use serde::Serialize;

use crate::catalogue::ModelInfo;
use crate::settings::{Learned, ModelChoice};

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Window {
    /// Tokens for prompt and reply together.
    pub context: usize,
    /// The longest reply the model gives.
    pub output: usize,
    /// The longest prompt, when that is less than the window.
    pub input: Option<usize>,
    /// Tokens per minute of the account. One request, prompt and reply together, must stay below it.
    pub per_minute: Option<usize>,
    /// Where the size comes from, for the user.
    pub source: String,
    pub assumed: bool,
}

/// All in tokens. Reply limits only stop a runaway reply: what is billed is what is really used.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Sizes {
    /// Prompt and reply together.
    pub request: usize,
    pub max_output: usize,
    /// The visible reply when the caller sets no limit.
    pub chat: usize,
    pub json: usize,
    /// On top of that, because thinking counts as output: low, medium, high.
    pub think: [usize; 3],
    /// What one request of a list job holds.
    pub map_input: usize,
    pub map_output: usize,
    /// Earlier messages of a chat. Older ones are summed up.
    pub history: usize,
    /// Results of a run in one answer.
    pub results: usize,
    /// A longer wait is reported, not waited for.
    pub max_wait: f64,
}

/// What a provider wraps around the messages.
pub const OVERHEAD: usize = 100;
/// The first limit per minute is free again after a minute at most.
const MINUTE: f64 = 65.0;

impl Sizes {
    pub fn of(w: &Window) -> Sizes {
        let limited = w.per_minute.filter(|m| *m < w.context);
        let r = limited.unwrap_or(w.context).max(1000);
        Sizes {
            request: r,
            max_output: w.output.clamp(500, 32_000),
            chat: (r * 3 / 16).min(4096),
            json: (r * 5 / 16).min(8192),
            think: [(r / 10).min(2000), (r / 4).min(6000), (r / 2).min(16_000)],
            map_input: (r / 2).min((r / 8).max(60_000)),
            map_output: (r * 3 / 16).min(8000),
            history: (r / 4).min(32_000.max((r / 16).min(64_000))),
            results: 8000.max((r / 16).min(32_000)),
            max_wait: if w.per_minute.is_some() { MINUTE } else { 30.0 },
        }
    }

    /// How many estimated tokens a prompt for a normal answer may hold.
    pub fn prompt(&self, w: &Window) -> usize {
        let room = self.request.saturating_sub(OVERHEAD + self.think[0] + self.chat);
        w.input.map_or(room, |i| room.min(i.saturating_sub(OVERHEAD)))
    }
}

/// Windows of model families, for a model that no list knows. The first match wins.
const FAMILIES: &[(&str, usize)] = &[
    (r"claude-(?:haiku-4|3)", 200_000), (r"claude", 1_000_000), (r"gemini", 1_000_000), (r"gpt-oss", 131_072), (r"gpt-(?:[5-9]|\d\d)", 400_000),
    (r"gpt-4\.1", 1_000_000), (r"gpt-4o|o[134]\b", 128_000), (r"llama-?4", 131_072), (r"llama-?3\.[1-3]|llama3\.[1-3]", 131_072),
    (r"llama-?3", 8192), (r"qwen-?[3-9]", 131_072), (r"qwen", 32_768), (r"deepseek", 131_072), (r"mi[sx]tral|ministral|devstral", 131_072),
    (r"gemma-?[3-9]", 131_072), (r"gemma", 8192), (r"phi-?[4-9]", 16_384), (r"glm-?[4-9]", 131_072), (r"kimi", 262_144), (r"grok", 256_000),
];
/// A local server cuts a longer prompt without saying so, and memory is short, so it gets this unless told otherwise.
pub const LOCAL_CONTEXT: usize = 16_384;
const UNKNOWN_HOSTED: usize = 32_768;
const UNKNOWN_LOCAL: usize = 8192;
/// Groq's free plan, until its first answer says what the account really has.
const GROQ_FREE_PER_MINUTE: usize = 8000;

pub fn family(model: &str) -> Option<usize> {
    let name = model.to_lowercase();
    FAMILIES.iter().find(|(p, _)| regex::Regex::new(p).is_ok_and(|r| r.is_match(&name))).map(|(_, n)| *n)
}

pub fn window(provider: &str, local: bool, choice: &ModelChoice, known: &ModelInfo, learned: &Learned) -> Window {
    let ollama = provider == crate::catalogue::OLLAMA;
    let found = choice.context.map(|n| (n, "set by you"))
        .or(learned.error_context.map(|n| (n, "learned from an error of the server")))
        // Ollama takes the size with every request, so the model's own maximum is only a ceiling.
        .or(learned.asked_context.map(|n| if ollama { (n.min(LOCAL_CONTEXT), "fits most computers; you can raise it") } else { (n, "from the server") }))
        .or(known.context.map(|n| (n, "from models.dev")))
        .or(family(&choice.model).filter(|_| !local).map(|n| (n, "usual for this family of models")));
    let (context, source, assumed) = match found {
        Some((n, s)) => (n, s, s.starts_with("usual")),
        None => (if local { UNKNOWN_LOCAL } else { UNKNOWN_HOSTED }, "assumed, because nobody says how large it is", true),
    };
    let output = learned.error_output.or(learned.asked_output).or(known.output).filter(|n| *n > 0).unwrap_or(context / 2).min(context);
    Window {
        context,
        output,
        input: known.input.filter(|i| *i < context),
        per_minute: choice.per_minute.or(learned.per_minute).or((provider == "groq").then_some(GROQ_FREE_PER_MINUTE)),
        source: source.into(),
        assumed,
    }
}
