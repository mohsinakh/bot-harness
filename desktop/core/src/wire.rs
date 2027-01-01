//! What differs between the ways to talk to an LLM: the shape of requests and replies, and what the errors mean.
//! Three styles cover every provider in the catalogue: OpenAI-compatible, Anthropic Messages, and Ollama's own.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::budget::{Sizes, Window};
use crate::catalogue::{ModelInfo, Provider, OLLAMA};
use crate::net::{Failure, Request, Response, Trouble};
use crate::rx;
use crate::text::{first, squeeze};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Style {
    #[default]
    OpenAi,
    Anthropic,
    Ollama,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Think {
    Low,
    Medium,
    High,
}

impl Think {
    pub fn word(self) -> &'static str {
        ["low", "medium", "high"][self as usize]
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    NoModel,
    KeyMissing,
    Auth,
    Credits,
    Forbidden,
    Model,
    BadRequest,
    /// The answer could not be forced into the schema. The same request without the schema may work.
    BadFormat,
    /// The model does not take this field of the request.
    Unsupported(String),
    TooLong,
    /// The reply limit is higher than the model allows.
    ReplyLimit,
    RateLimit,
    DailyLimit,
    Refused,
    Server,
    Network,
    Timeout,
    BadReply,
    /// The user pressed Stop.
    Stopped,
}

/// `message` is safe and useful to show.
#[derive(Clone, Debug)]
pub struct LlmError {
    pub why: Why,
    pub message: String,
    pub retry_after: Option<f64>,
    /// What the error says about the size of the window, of the longest reply, or the tokens per minute.
    pub says: Option<usize>,
    /// The reply that the server threw away, because it did not fit the forced schema. It has been paid for.
    pub partial: Option<String>,
}

impl LlmError {
    pub fn new(why: Why, message: impl Into<String>) -> LlmError {
        LlmError { why, message: message.into(), retry_after: None, says: None, partial: None }
    }
    fn after(mut self, seconds: Option<f64>) -> LlmError {
        self.retry_after = seconds;
        self
    }
    fn saying(mut self, n: Option<usize>) -> LlmError {
        self.says = n;
        self
    }
}

impl std::fmt::Display for LlmError {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

/// The model that answers right now, with everything known about it.
#[derive(Clone, Debug)]
pub struct Target {
    pub provider: Provider,
    pub model: String,
    pub info: ModelInfo,
    pub window: Window,
    pub sizes: Sizes,
    pub refuses: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Msg {
    pub role: &'static str,
    pub text: String,
}

pub fn system(text: impl Into<String>) -> Msg {
    Msg { role: "system", text: text.into() }
}
pub fn user(text: impl Into<String>) -> Msg {
    Msg { role: "user", text: text.into() }
}
pub fn assistant(text: impl Into<String>) -> Msg {
    Msg { role: "assistant", text: text.into() }
}

pub struct Ask<'a> {
    pub messages: &'a [Msg],
    pub think: Think,
    pub temperature: f64,
    pub max_tokens: usize,
    pub schema: Option<&'a Value>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reading {
    pub reply: String,
    pub thinking: String,
    pub cut: bool,
    pub done_reason: String,
    pub tokens_in: Option<u64>,
    pub tokens_cached: Option<u64>,
    pub tokens_out: Option<u64>,
}

pub const ANTHROPIC_VERSION: &str = "2026-10-21";

impl Provider {
    pub fn host(&self) -> String {
        crate::net::host_of(&self.base)
    }

    pub fn authorised(&self, mut r: Request, key: Option<&str>) -> Result<Request, LlmError> {
        if let Some(key) = key {
            if key.chars().any(|c| !c.is_ascii_graphic()) {
                return Err(LlmError::new(Why::Auth, format!("The {} key holds characters that cannot be in a key. Paste it again under Connections.", self.name)));
            }
            r = if self.style == Style::Anthropic { r.header("x-api-key", key) } else { r.header("authorization", &format!("Bearer {key}")) };
        }
        Ok(if self.style == Style::Anthropic { r.header("anthropic-version", ANTHROPIC_VERSION) } else { r })
    }

    pub fn transport_error(&self, e: &Failure) -> LlmError {
        if e.kind == Trouble::Timeout {
            return LlmError::new(Why::Timeout, format!("{} took too long to answer. Try again in a few minutes.", self.name));
        }
        if self.local {
            return LlmError::new(Why::Network, format!("{} is not answering at {}. Is it running?", self.name, self.base));
        }
        LlmError::new(Why::Network, format!("Could not reach {}. Check the internet connection.", self.host()))
    }
}

impl Target {
    pub fn url(&self) -> String {
        match self.provider.style {
            Style::OpenAi => format!("{}/chat/completions", self.provider.base),
            Style::Anthropic => format!("{}/messages", self.provider.base),
            Style::Ollama => format!("{}/api/chat", self.provider.base),
        }
    }

    pub fn takes(&self, field: &str) -> bool {
        !self.refuses.iter().any(|r| r == field)
    }

    /// The level by the name this model knows, or None when it has no levels.
    fn effort(&self, think: Think) -> Option<&str> {
        let known = self.info.effort.as_ref()?;
        let has = |w: &str| known.iter().flatten().find(|k| *k == w).map(String::as_str);
        match think {
            Think::Low => has("low").or(has("minimal")).or(has("none")),
            Think::Medium => has("medium").or(has("high")),
            Think::High => has("high").or(has("medium")),
        }
    }

    pub fn body(&self, ask: &Ask) -> Value {
        let chat = |messages: &[Msg]| messages.iter().map(|m| json!({"role": m.role, "content": m.text})).collect::<Vec<_>>();
        let warm = self.info.temperature != Some(false) && self.takes("temperature");
        match self.provider.style {
            Style::OpenAi => {
                let limit = if matches!(self.provider.id.as_str(), "openai" | "groq" | "cerebras") != self.refuses.iter().any(|r| r == "max_tokens_name") {
                    "max_completion_tokens"
                } else {
                    "max_tokens"
                };
                let mut body = json!({"model": self.model, "messages": chat(ask.messages), "stream": false, limit: ask.max_tokens});
                if warm {
                    body["temperature"] = json!(ask.temperature);
                }
                if let Some(level) = self.effort(ask.think).filter(|_| self.takes("reasoning_effort")) {
                    body["reasoning_effort"] = level.into();
                }
                if let Some(schema) = ask.schema.filter(|_| self.info.json == Some(true) && self.takes("response_format")) {
                    body["response_format"] = json!({"type": "json_schema", "json_schema": {"name": "reply", "strict": true, "schema": schema}});
                }
                body
            }
            Style::Anthropic => {
                let rules: Vec<&str> = ask.messages.iter().filter(|m| m.role == "system").map(|m| m.text.as_str()).collect();
                let talk: Vec<Msg> = ask.messages.iter().filter(|m| m.role != "system").cloned().collect();
                let mut body = json!({"model": self.model, "max_tokens": ask.max_tokens, "messages": chat(&talk)});
                if !rules.is_empty() {
                    body["system"] = rules.join("\n\n").into();
                }
                // No temperature: this version of the API refuses it. Thinking is left at the model's own setting.
                if let Some(level) = self.effort(ask.think).filter(|_| self.takes("effort")) {
                    body["output_config"]["effort"] = level.into();
                }
                if let Some(schema) = ask.schema.filter(|_| self.info.json != Some(false) && self.takes("format")) {
                    body["output_config"]["format"] = json!({"type": "json_schema", "schema": schema});
                }
                body
            }
            Style::Ollama => {
                let mut options = json!({"temperature": ask.temperature, "num_predict": ask.max_tokens});
                if self.provider.id == OLLAMA {
                    options["num_ctx"] = self.window.context.into(); // otherwise it cuts long prompts without a word
                }
                let mut body = json!({"model": self.model, "messages": chat(ask.messages), "stream": false, "options": options});
                if self.takes("think") {
                    if self.model.contains("gpt-oss") {
                        body["think"] = ask.think.word().into();
                    } else if self.info.reasoning == Some(true) {
                        body["think"] = (ask.think != Think::Low).into();
                    }
                }
                if let Some(schema) = ask.schema.filter(|_| self.provider.id == OLLAMA && self.takes("format")) {
                    body["format"] = schema.clone();
                }
                body
            }
        }
    }

    /// Whether this request forces the reply into a schema.
    pub fn forces_json(body: &Value) -> bool {
        body.get("response_format").is_some() || body.get("format").is_some() || body.pointer("/output_config/format").is_some()
    }

    pub fn read(&self, answer: &Response) -> Result<Reading, LlmError> {
        let unfinished = || {
            let said = said(answer);
            LlmError::new(Why::Server, format!("{} sent an incomplete reply. Try again.{}", self.provider.name, if said.is_empty() { String::new() } else { format!(" It says: \"{said}\"") }))
        };
        let data = answer.json().ok_or_else(unfinished)?;
        let text = |v: &Value| v.as_str().unwrap_or("").to_string();
        let mut out = match self.provider.style {
            Style::OpenAi => {
                let choice = data["choices"].get(0).filter(|c| c["message"].is_object()).ok_or_else(unfinished)?;
                let (message, usage) = (&choice["message"], &data["usage"]);
                let content = match &message["content"] {
                    Value::Array(parts) => parts.iter().filter_map(|p| p["text"].as_str()).collect(),
                    other => text(other),
                };
                if message["refusal"].as_str().is_some_and(|r| !r.is_empty()) && content.is_empty() {
                    return Err(self.refused());
                }
                Reading {
                    reply: content, thinking: message["reasoning"].as_str().or(message["reasoning_content"].as_str()).unwrap_or("").into(),
                    done_reason: text(&choice["finish_reason"]), tokens_in: usage["prompt_tokens"].as_u64(),
                    tokens_cached: usage.pointer("/prompt_tokens_details/cached_tokens").and_then(Value::as_u64),
                    tokens_out: usage["completion_tokens"].as_u64(), cut: false,
                }
            }
            Style::Anthropic => {
                let blocks = data["content"].as_array().ok_or_else(unfinished)?;
                let of = |kind: &str| blocks.iter().filter(|b| b["type"] == kind).filter_map(|b| b[kind].as_str()).collect::<String>();
                let (new, cached) = (data["usage"]["input_tokens"].as_u64(), data["usage"]["cache_read_input_tokens"].as_u64());
                Reading {
                    reply: of("text"), thinking: of("thinking"), done_reason: text(&data["stop_reason"]),
                    tokens_in: new.map(|n| n + cached.unwrap_or(0)), tokens_cached: cached, tokens_out: data["usage"]["output_tokens"].as_u64(), cut: false,
                }
            }
            Style::Ollama => {
                let message = data.get("message").filter(|_| data["done"] != false).ok_or_else(unfinished)?;
                Reading {
                    reply: text(&message["content"]), thinking: text(&message["thinking"]), done_reason: text(&data["done_reason"]),
                    tokens_in: data["prompt_eval_count"].as_u64(), tokens_cached: data["prompt_eval_cached_count"].as_u64(),
                    tokens_out: data["eval_count"].as_u64(), cut: false,
                }
            }
        };
        match out.done_reason.as_str() {
            "length" | "max_tokens" | "model_context_window_exceeded" => out.cut = true,
            "refusal" | "content_filter" => return Err(self.refused()),
            "schema_enforcement_failed" => return Err(LlmError::new(Why::BadFormat, format!("{} could not give the answer in the required form.", self.provider.name))),
            _ => {}
        }
        Ok(out)
    }

    fn refused(&self) -> LlmError {
        LlmError::new(Why::Refused, format!("{} declined to answer this. Say it in other words, or choose another model.", self.model))
    }

    pub fn error(&self, r: &Response, estimated_in: usize) -> LlmError {
        let (name, said, wait) = (&self.provider.name, said(r), r.retry_after());
        let low = said.to_lowercase();
        let quote = if said.is_empty() { String::new() } else { format!(" {name} says: \"{said}\"") };
        let number = |re: &regex::Regex| re.captures(&low).and_then(|c| c[1].replace([',', '_'], "").parse::<usize>().ok()).filter(|n| *n >= 256);

        let per_minute = low.contains("per min") || low.contains("tpm");
        if per_minute && (r.status == 413 || low.contains("too large")) {
            let limit = number(rx!(r"limit:?\s*(\d[\d,_]*)"));
            return LlmError::new(Why::TooLong, format!("This is too much text for one request to the model. {name} allows this account about {} tokens a minute, prompt and reply together.",
                limit.unwrap_or(self.sizes.request))).saying(limit);
        }
        // Ollama's words, and a status 500, for what others call "the model called a tool": its reply is at fault, not the server.
        if low.contains("parsing tool call") {
            return LlmError::new(Why::BadRequest, format!("The model called a tool instead of answering.{quote}"));
        }
        match r.status {
            401 => return LlmError::new(Why::Auth, format!("{name} did not accept the key. Replace it under Connections.")),
            402 => return LlmError::new(Why::Credits, format!("Your {name} credits are used up, or this model needs a paid plan.{quote}")),
            403 => return LlmError::new(Why::Forbidden, format!("{name} refused access for this account or key.{quote}")),
            404 => {
                let hint = if self.provider.local { " Load or download it there first." } else { " Choose another one below the message box." };
                return LlmError::new(Why::Model, format!("{name} does not offer the model {:?}.{hint}{quote}", self.model));
            }
            429 => return self.limit(r, &said, wait),
            500.. => {
                let what = if self.provider.local { "Look at its own window or log." } else { "Try again in a few minutes." };
                return LlmError::new(Why::Server, format!("{name} has a problem right now (HTTP {}). {what}{quote}", r.status)).after(wait);
            }
            _ => {}
        }
        if rx!(r"billing|credit balance|insufficient.{0,10}(?:quota|balance|credit)|spend limit|blocked_api_access").is_match(&low) || r.text().contains("blocked_api_access") {
            return LlmError::new(Why::Credits, format!("Your {name} account has no credit left or reached its spend limit.{quote}"));
        }
        // "max_tokens is too large: 32000. This model supports at most 16384 completion tokens": the reply, not the prompt
        if rx!(r"max_(?:completion_|output_|new_)?tokens").is_match(&low) && !rx!(r"unsupported|not supported|unknown|unrecognized|use 'max").is_match(&low) {
            if let Some(n) = number(rx!(r"(?:at most|less than or equal to|<=|maximum (?:value )?(?:allowed )?(?:is|of|for)?|up to|limit (?:is|of)|must be (?:in|between|within).{0,20}?(?:,|and|to))\D{0,12}(\d[\d,_]*)")) {
                if n < self.window.output.max(self.sizes.max_output) && !low.contains("context") {
                    return LlmError::new(Why::ReplyLimit, format!("{name} does not allow replies this long.{quote}")).saying(Some(n));
                }
            }
        }
        // Anthropic's own list says how large the window is, so nothing is read from its text.
        let near_the_end = estimated_in * 10 > self.window.context * 8;
        let anthropic = self.provider.style == Style::Anthropic;
        if r.status == 413 || (anthropic && near_the_end) || !anthropic && rx!(r"context[_ ](?:length|window|size)|maximum context|too (?:long|large|many tokens)|exceeds? the (?:maximum|limit|available context)|n_ctx").is_match(&low) {
            let limit = if anthropic { None } else {
                number(rx!(r"(?:maximum|max|available) (?:context|input|prompt|allowed)[^.\d]{0,40}?(\d[\d,_]*)")).or_else(|| number(rx!(r"context (?:length|window|size)[^.\d]{0,30}(\d[\d,_]*)")))
                    .or_else(|| number(rx!(r"n_ctx\D{0,6}(\d[\d,_]*)"))).or_else(|| number(rx!(r"(\d[\d,_]*)\)? (?:maximum|token limit)")))
                    .or_else(|| number(rx!(r"(?:<=|limit (?:is|of))\s*(\d[\d,_]*)")))
            };
            return LlmError::new(Why::TooLong, format!("This is too much text for one request to the model.{quote}")).saying(limit);
        }
        if rx!(r"unsupported|not support|unknown|unrecognized|unexpected|extra inputs|not permitted|invalid (?:parameter|argument)|does not (?:support|allow)|only the default|use 'max").is_match(&low) {
            for (field, word) in [("max_tokens_name", "max_tokens"), ("max_tokens_name", "max_completion_tokens"), ("temperature", "temperature"),
                ("reasoning_effort", "reasoning_effort"), ("reasoning_effort", "reasoning effort"), ("effort", "effort"), ("think", "think")] {
                if low.contains(word) && self.takes(field) {
                    return LlmError::new(Why::Unsupported(field.into()), format!("{name} rejected the request.{quote}"));
                }
            }
        }
        let thrown_away = r.json().and_then(|v| v["error"]["failed_generation"].as_str().map(String::from)).filter(|t| !t.trim().is_empty());
        if thrown_away.is_some() && low.contains("json") || rx!(r"json_validate_failed|failed to validate json|json_schema|response_format|expected schema|output_config|structured output|schema|grammar").is_match(&low) {
            return LlmError { partial: thrown_away, ..LlmError::new(Why::BadFormat, format!("{name} could not give the answer in the required form.{quote}")) };
        }
        LlmError::new(Why::BadRequest, format!("{name} rejected the request (HTTP {}).{quote}", r.status))
    }

    /// Per minute: worth waiting for. Per day: tell the user at once.
    fn limit(&self, r: &Response, said: &str, wait: Option<f64>) -> LlmError {
        let (name, low) = (&self.provider.name, said.to_lowercase());
        if low.contains("insufficient_quota") || low.contains("exceeded your current quota") && !low.contains("per") {
            return LlmError::new(Why::Credits, format!("Your {name} account has no credit left. {name} says: \"{said}\""));
        }
        let daily = rx!(r"(?i)per day|\([TR]PD\)|daily").is_match(said) || r.header("x-ratelimit-remaining-requests") == Some("0");
        let wait = wait.or_else(|| rx!(r"(?i)(?:try again|retry) in ([\d.dhms]+)").captures(said).and_then(|c| seconds(&c[1])))
            .or_else(|| r.header(if daily { "x-ratelimit-reset-requests" } else { "x-ratelimit-reset-tokens" }).and_then(seconds));
        if daily {
            let when = wait.map_or("tomorrow".into(), when);
            return LlmError::new(Why::DailyLimit, format!("The daily {name} limit for this model is used up. Try again {when}, or choose another model.")).after(wait);
        }
        LlmError::new(Why::RateLimit, format!("The {name} limit per minute is reached. Try again {}.", wait.map_or("in a few minutes".into(), when))).after(wait)
    }

    /// USD at list prices, or None when no price is known.
    pub fn cost(&self, r: &Reading) -> Option<f64> {
        let (new, out) = (self.info.price_in?, self.info.price_out?);
        let total = r.tokens_in.unwrap_or(0) as f64;
        let cached = (r.tokens_cached.unwrap_or(0) as f64).min(total);
        let usd = (total - cached) * new + cached * self.info.price_cached.unwrap_or(new) + r.tokens_out.unwrap_or(0) as f64 * out;
        Some((usd / 1e6 * 1e6).round() / 1e6)
    }
}

/// The account's tokens per minute, which some providers name in every answer.
pub fn per_minute(r: &Response) -> Option<usize> {
    ["x-ratelimit-limit-tokens", "x-ratelimit-limit-tokens-minute", "anthropic-ratelimit-input-tokens-limit"].iter()
        .find_map(|h| r.header(h)).and_then(|v| v.trim().parse().ok()).filter(|n| *n >= 1000)
}

/// The server's own error text.
pub fn said(r: &Response) -> String {
    let data = r.json().unwrap_or_default();
    let data = data.as_array().and_then(|a| a.first()).cloned().unwrap_or(data); // Google wraps it in a list
    let e = &data["error"];
    let text = e["message"].as_str().or(e.as_str()).or(data["message"].as_str()).or(data["detail"].as_str()).unwrap_or("");
    let text = rx!(r" in organization \S+").replace_all(&squeeze(text), "").into_owned();
    first(&text, 300).into()
}

/// "2m59.56s" as seconds.
pub fn seconds(text: &str) -> Option<f64> {
    let parts: Vec<f64> = rx!(r"(\d+(?:\.\d+)?)(ms|d|h|m|s)").captures_iter(text).filter_map(|c| {
        let unit = match &c[2] { "ms" => 0.001, "s" => 1.0, "m" => 60.0, "h" => 3600.0, _ => 86400.0 };
        Some(c[1].parse::<f64>().ok()? * unit)
    }).collect();
    if parts.is_empty() { None } else { Some(parts.iter().sum()) }
}

pub fn when(wait: f64) -> String {
    if wait < 90.0 {
        return format!("in {wait:.0} seconds");
    }
    let amount = if wait < 5400.0 { format!("{:.0} minutes", wait / 60.0) } else { format!("{:.0} hours", wait / 3600.0) };
    let at = chrono::Local::now() + chrono::Duration::milliseconds((wait * 1000.0) as i64);
    format!("in about {amount} (around {})", at.format("%H:%M"))
}
