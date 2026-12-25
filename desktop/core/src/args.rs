//! Fills an action's arguments from a message with plain rules. The LLM is asked only when these leave a gap.

use chrono::{Days, NaiveDate};
use serde_json::{Map, Value};

use crate::models::{ArgSpec, ArgType};
use crate::rx;
use crate::text::is_word;

const DATE: &str = r"(?i)(?P<iso>\b\d{4}-\d{2}-\d{2}\b)|(?P<range>\b(?:last|past|previous)\s+(?P<days>\d{1,4})\s+days?\b)|(?P<week>\b(?:last|past)\s+week\b)|\b(?P<word>today|yesterday|tomorrow)\b";
const ISO: &str = r"\b\d{4}-\d{2}-\d{2}\b";
const TRUE: &[&str] = &["true", "yes", "y", "on", "1"];
const FALSE: &[&str] = &["false", "no", "n", "off", "0"];
/// Not "one": "that one" is no number.
const WORDS: &[&str] = &["two", "three", "four", "five", "six", "seven", "eight", "nine", "ten"];

/// One day, or first and last for a range.
fn dates(m: &regex::Captures, today: NaiveDate) -> Option<Vec<NaiveDate>> {
    if let Some(iso) = m.name("iso") {
        return Some(vec![iso.as_str().parse().ok()?]);
    }
    if let Some(n) = m.name("days") {
        return Some(vec![today.checked_sub_days(Days::new(n.as_str().parse().ok()?))?, today]);
    }
    if m.name("week").is_some() {
        return Some(vec![today - Days::new(7), today]);
    }
    Some(vec![match m["word"].to_lowercase().as_str() {
        "today" => today,
        "yesterday" => today - Days::new(1),
        _ => today + Days::new(1),
    }])
}

/// The value in the type the script expects, or the problem in plain words.
pub fn coerce(spec: &ArgSpec, value: &Value, today: NaiveDate) -> Result<Value, String> {
    let text = match value {
        Value::String(s) => s.trim().to_string(),
        Value::Bool(b) => if *b { "True".into() } else { "False".into() },
        other => other.to_string(),
    };
    let name = &spec.name;
    if text.is_empty() {
        return Err(format!("{name} is empty"));
    }
    if let Some(options) = &spec.options {
        return options.iter().find(|o| o.to_lowercase() == text.to_lowercase()).map(|o| Value::from(o.as_str()))
            .ok_or_else(|| format!("{name} must be one of: {}", options.join(", ")));
    }
    let number = || if value.is_boolean() { None } else { text.parse::<f64>().ok().filter(|n| n.is_finite()) };
    let (found, what) = match spec.kind {
        ArgType::String => (Some(Value::from(text.as_str())), ""),
        ArgType::Boolean => {
            let low = text.to_lowercase();
            let known = TRUE.contains(&low.as_str()) || FALSE.contains(&low.as_str());
            (known.then(|| TRUE.contains(&low.as_str()).into()), "yes or no")
        }
        ArgType::Date => {
            let whole = rx!(DATE).captures(&text).filter(|m| m[0].len() == text.len());
            let day = match whole {
                Some(m) => dates(&m, today).map(|d| d[0]),
                None => text.parse().ok().or_else(|| NaiveDate::parse_from_str(&text, "%Y%m%d").ok().filter(|_| text.len() == 8)),
            };
            (day.map(|d| d.to_string().into()), "a date like 2026-01-31")
        }
        ArgType::Number => (number().map(Value::from), "a number"),
        ArgType::Integer => (number().filter(|n| n.fract() == 0.0 && n.abs() < 9e15).map(|n| Value::from(n as i64)), "a whole number"),
    };
    found.ok_or_else(|| format!("{name} must be {what}"))
}

/// The pieces in quotes, and the text without them.
fn quoted(text: &str) -> (Vec<String>, String) {
    let c: Vec<char> = text.chars().collect();
    let (mut found, mut rest, mut i) = (Vec::new(), String::new(), 0);
    while i < c.len() {
        let close = match c[i] {
            '"' => '"',
            '“' => '”',
            '\'' if i == 0 || !is_word(c[i - 1]) => '\'',
            other => {
                rest.push(other);
                i += 1;
                continue;
            }
        };
        let end = (i + 1..c.len()).find(|&j| c[j] == close).filter(|&j| j > i + 1);
        match end.filter(|&j| close != '\'' || c.get(j + 1).is_none_or(|n| !is_word(*n))) {
            Some(j) => {
                found.push(c[i + 1..j].iter().collect::<String>().trim().to_string());
                rest.push(' ');
                i = j + 1;
            }
            None => {
                rest.push(c[i]);
                i += 1;
            }
        }
    }
    (found, rest)
}

/// Numbers that stand on their own: not in 10:30, 1,000, v2.5 or 3rd.
fn numbers(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for m in rx!(r"#?-?\d+(?:\.\d+)?").find_iter(text) {
        let glued = |c: char| is_word(c) || matches!(c, '.' | ',' | '-');
        let (mut start, before) = (m.start(), text[..m.start()].chars().next_back());
        if m.as_str().starts_with('#') {
            start += 1;
        } else if before.is_some_and(glued) {
            continue;
        }
        let mut after = text[m.end()..].chars();
        let next = after.next();
        if next.is_some_and(|c| is_word(c) || c == '-') || next.is_some_and(|c| ".,:".contains(c)) && after.next().is_some_and(|c| c.is_numeric()) {
            continue;
        }
        out.push(text[start..m.end()].to_string());
    }
    out
}

fn mentions(text: &str, option: &str) -> bool {
    let Ok(re) = regex::RegexBuilder::new(&regex::escape(option)).case_insensitive(true).build() else { return false };
    let found = re.find_iter(text).any(|m| {
        !text[..m.start()].chars().next_back().is_some_and(is_word) && !text[m.end()..].chars().next().is_some_and(is_word)
    });
    found
}

/// Only what the text says without doubt. Two possible values for one argument means no value.
pub fn extract(specs: &[ArgSpec], text: &str, today: NaiveDate) -> Map<String, Value> {
    let mut out = Map::new();
    for s in specs {
        let hits: Vec<&String> = s.options.iter().flatten().filter(|o| mentions(text, o)).collect();
        if let [only] = hits[..] {
            out.insert(s.name.clone(), only.as_str().into());
        }
    }

    let (quotes, text) = quoted(text); // words inside quotes are a value, never a date or a number
    let strings: Vec<&ArgSpec> = specs.iter().filter(|s| s.kind == ArgType::String && s.options.is_none()).collect();
    if quotes.len() == strings.len() || !quotes.is_empty() && strings.len() == 1 {
        for (s, q) in strings.iter().zip(&quotes).filter(|(_, q)| !q.is_empty()) {
            out.insert(s.name.clone(), q.as_str().into());
        }
    }

    let date_args: Vec<&ArgSpec> = specs.iter().filter(|s| s.kind == ArgType::Date).collect();
    if !date_args.is_empty() {
        let days: Vec<NaiveDate> = rx!(DATE).captures_iter(&text).filter_map(|m| dates(&m, today)).flatten().collect();
        if days.len() <= 2 {
            for (s, d) in date_args.iter().zip(days) {
                out.insert(s.name.clone(), d.to_string().into());
            }
        }
    }

    let wanted: Vec<&ArgSpec> = specs.iter().filter(|s| matches!(s.kind, ArgType::Integer | ArgType::Number) && s.options.is_none()).collect();
    if let [only] = wanted[..] {
        let rest = if date_args.is_empty() { rx!(ISO).replace_all(&text, " ") } else { rx!(DATE).replace_all(&text, " ") };
        let rest = rx!(r"\b\d{1,2}:\d{2}\b").replace_all(&rest, " ");
        let rest = rx!(r"(?i)\b(two|three|four|five|six|seven|eight|nine|ten)\b").replace_all(&rest, |c: &regex::Captures| {
            let word = c[1].to_lowercase();
            (WORDS.iter().position(|w| *w == word).unwrap_or(0) + 2).to_string()
        });
        if let [n] = &numbers(&rest)[..] {
            if let Ok(v) = coerce(only, &n.as_str().into(), today) {
                out.insert(only.name.clone(), v);
            }
        }
    }
    out
}

/// Coerced values plus defaults, and the required ones still missing. An error for a bad or unknown value.
pub fn complete<'a>(specs: &'a [ArgSpec], given: &Map<String, Value>, today: NaiveDate) -> Result<(Map<String, Value>, Vec<&'a ArgSpec>), String> {
    let mut unknown: Vec<&str> = given.keys().filter(|k| !specs.iter().any(|s| &s.name == *k)).map(String::as_str).collect();
    if !unknown.is_empty() {
        unknown.sort();
        return Err(format!("unknown argument: {}", unknown.join(", ")));
    }
    let mut out = Map::new();
    for s in specs {
        let value = given.get(&s.name).filter(|v| !v.is_null() && v.as_str() != Some("")).unwrap_or(&s.default);
        if !value.is_null() {
            out.insert(s.name.clone(), coerce(s, value, today)?);
        }
    }
    let missing = specs.iter().filter(|s| s.required && !out.contains_key(&s.name)).collect();
    Ok((out, missing))
}
