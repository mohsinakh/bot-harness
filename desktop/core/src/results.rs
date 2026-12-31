//! Turns run results into log previews, LLM input within a budget, and plain chat text. No LLM call here.

use serde_json::{json, Map, Value};

use crate::text::{chars, dumps, estimate_tokens, first, fit, is_empty, plain, short};

/// (characters per text, entries per list): the first pair that fits is used.
const CUTS: &[(usize, usize)] = &[(20_000, 1000), (4000, 200), (1500, 100), (500, 50), (160, 30), (80, 10)];
const TITLE: &[&str] = &["title", "subject", "name", "text", "summary", "id"];
const DETAIL: &[&str] = &["from", "sender", "author", "date", "published", "url", "link"];

pub type Data = Map<String, Value>;

/// The same shape with long texts and long lists shortened, each with a note saying how much is gone.
pub fn cut(value: &Value, limit: usize, entries: usize) -> Value {
    match value {
        Value::String(s) if chars(s) > limit => format!("{}… ({} more characters)", first(s, limit), chars(s) - limit).into(),
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), cut(v, limit, entries))).collect()),
        Value::Array(rows) => {
            let mut out: Vec<Value> = rows.iter().take(entries).map(|v| cut(v, limit, entries)).collect();
            if rows.len() > entries {
                out.push(format!("… {} more not shown", rows.len() - entries).into());
            }
            Value::Array(out)
        }
        other => other.clone(),
    }
}

/// JSON of at most max_tokens. "</" is escaped, so a web page cannot close the tag the results are wrapped in.
pub fn for_llm(data: &Data, max_tokens: usize) -> String {
    let value = Value::Object(data.clone());
    let mut text = String::new();
    for (limit, entries) in CUTS {
        text = dumps(&cut(&value, *limit, *entries)).replace("</", "<\\/");
        if estimate_tokens(&text) <= max_tokens {
            return text;
        }
    }
    fit(&text, max_tokens)
}

pub fn preview(value: &Value, limit: usize) -> String {
    let text = dumps(&cut(value, 200, 3));
    if chars(&text) <= limit { text } else { format!("{}…", first(&text, limit)) }
}

pub fn size(data: &Data) -> Value {
    json!({"items": items(data).len(), "chars": chars(&dumps(data))})
}

pub fn items(data: &Data) -> &[Value] {
    data.get("items").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

pub fn link(item: &Value) -> Option<&str> {
    ["link", "url", "html_url"].iter().filter_map(|k| item[k].as_str()).find(|l| l.starts_with("http"))
}

/// Items with links and without anything to read: no text of more than a few lines, and nothing that an llm step wrote.
pub fn only_titles(data: &Data) -> bool {
    let all = items(data);
    !all.is_empty() && all.iter().all(|i| link(i).is_some() && i["llm"].is_null()
        && i.as_object().is_some_and(|m| m.iter().all(|(k, v)| matches!(k.as_str(), "title" | "link" | "url" | "html_url" | "id") || v.as_str().is_none_or(|t| t.chars().count() < 160))))
}

/// Titles in bold become links to their pages, where the LLM left the link out. `shown` holds {title, link}.
pub fn link_titles(text: &str, shown: &[Value]) -> String {
    let mut out = text.to_string();
    for i in shown {
        let (Some(title), Some(link)) = (i["title"].as_str(), i["link"].as_str()) else { continue };
        if !out.contains(link) && !title.contains(['[', ']']) && !link.contains([' ', ')', '(']) {
            out = out.replacen(&format!("**{title}**"), &format!("**[{title}]({link})**"), 1);
        }
    }
    out
}

pub fn title(item: &Value) -> String {
    match item {
        Value::Object(m) => TITLE.iter().filter_map(|k| m.get(*k)).find(|v| truthy(v)).map_or("(no title)".into(), |v| short(&plain(v), 120)),
        other => short(&plain(other), 120),
    }
}

fn truthy(v: &Value) -> bool {
    !(is_empty(v) || v == &Value::Bool(false) || v.as_f64() == Some(0.0))
}

fn skipped(data: &Data) -> &[Value] {
    data.get("skipped").and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// False when a scheduled run has nothing worth a message. Items left out on purpose are not worth one.
pub fn did_something(data: &Data) -> bool {
    if skipped(data).iter().any(|s| s["failed"] == true) {
        return true;
    }
    if data.get("answer").is_some_and(truthy) {
        return true;
    }
    if data.contains_key("items") {
        return !items(data).is_empty();
    }
    data.iter().any(|(k, v)| k != "skipped" && truthy(v))
}

/// A link that is cut does not open, so it stays whole.
fn detail(text: &str) -> String {
    if crate::rx!(r"^https?://\S+$").is_match(text) { text.into() } else { short(text, 80) }
}

/// The results as plain text, for scheduled runs, button runs and when the LLM is not available.
pub fn render(data: &Data) -> String {
    let limit = 10;
    // What a research step wrote. It names its sources itself.
    let answer = data.get("answer").and_then(Value::as_str).filter(|a| !a.is_empty());
    let mut lines: Vec<String> = answer.map(String::from).into_iter().collect();
    let found = if answer.is_some() { &[] } else { items(data) };
    for item in found.iter().take(limit) {
        let details = DETAIL.iter().filter_map(|k| item.get(*k)).filter(|v| truthy(v)).take(2).map(|v| detail(&plain(v)));
        lines.push(std::iter::once(format!("• {}", title(item))).chain(details).collect::<Vec<_>>().join(" — "));
        for (k, v) in item.get("llm").and_then(Value::as_object).into_iter().flatten() {
            if k != "ok" && k != "reason" && truthy(v) {
                lines.push(format!("   {k}: {}", short(&plain(v), 400)));
            }
        }
    }
    if found.len() > limit {
        lines.push(format!("… and {} more", found.len() - limit));
    }
    for (k, v) in data {
        if k != "items" && k != "skipped" && !(answer.is_some() && (k == "answer" || k == "count")) && !is_empty(v) {
            lines.push(format!("{k}: {}", short(&plain(v), 400)));
        }
    }
    let left = skipped(data);
    if !left.is_empty() {
        let shown: Vec<String> = left.iter().take(5).map(|s| {
            let why = s["reason"].as_str().filter(|r| !r.is_empty()).unwrap_or("not needed");
            format!("{} ({why})", s["title"].as_str().unwrap_or(""))
        }).collect();
        lines.push(format!("Left out {}: {}{}", left.len(), shown.join("; "), if left.len() > 5 { "; …" } else { "" }));
    }
    if lines.is_empty() { "Nothing new.".into() } else { lines.join("\n") }
}
