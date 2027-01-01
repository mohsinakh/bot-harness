//! One JSON schema per LLM answer, used four ways: as TypeScript text in the prompt, as the strict schema some
//! providers can force, to check the answer, and to say in plain words what is wrong with it.

use serde_json::{json, Value};

use crate::text::{dumps, first};

fn name_of(reference: &str) -> &str {
    reference.rsplit('/').next().unwrap_or(reference)
}

fn variants(s: &Value) -> Option<&Vec<Value>> {
    s["anyOf"].as_array()
}

/// True when the value has no field that the schema does not name: a sign that a repaired bracket stands where it should.
pub fn known(schema: &Value, value: &Value) -> bool {
    fn fits(root: &Value, s: &Value, v: &Value) -> bool {
        if let Some(r) = s["$ref"].as_str() {
            return fits(root, &root["$defs"][name_of(r)], v);
        }
        if let Some(all) = variants(s) {
            return all.iter().any(|x| fits(root, x, v));
        }
        match v {
            Value::Object(m) => m.iter().all(|(k, x)| match s["properties"].as_object() {
                Some(p) => p.get(k).is_some_and(|p| fits(root, p, x)),
                None => fits(root, &s["additionalProperties"], x),
            }),
            Value::Array(rows) => rows.iter().all(|x| fits(root, &s["items"], x)),
            _ => true,
        }
    }
    fits(schema, schema, value)
}

// ---------- as TypeScript, the notation LLMs know; far shorter than JSON Schema ----------
fn ts_type(s: &Value) -> String {
    if let Some(r) = s["$ref"].as_str() {
        return name_of(r).into();
    }
    if let Some(c) = s.get("const") {
        return dumps(c);
    }
    if let Some(options) = s["enum"].as_array().filter(|_| s["said"].is_null()) { // "said": the prompt has listed them already
        return options.iter().map(dumps).collect::<Vec<_>>().join("|");
    }
    if let Some(all) = variants(s) {
        return all.iter().map(ts_type).collect::<Vec<_>>().join("|");
    }
    if s["said"].is_string() {
        return "string".into();
    }
    match s["type"].as_str() {
        Some("array") => {
            let inner = ts_type(&s["items"]);
            if inner.contains('|') { format!("({inner})[]") } else { format!("{inner}[]") }
        }
        Some("object") => format!("{{[key: string]: {}}}", if s["additionalProperties"].is_object() { ts_type(&s["additionalProperties"]) } else { "any".into() }),
        Some(kind) => kind.into(),
        None => "any".into(),
    }
}

fn note(s: &Value) -> String {
    let mut parts: Vec<String> = [&s["description"], &s["said"]].iter().filter_map(|t| t.as_str()).map(crate::text::squeeze).collect();
    for (key, words) in [("minimum", ">="), ("maximum", "<="), ("pattern", "matches "), ("minLength", "min length "), ("minItems", "min items "), ("maxItems", "max items ")] {
        if let Some(v) = s.get(key) {
            parts.push(format!("{words}{}", crate::text::plain(v)));
        }
    }
    if parts.is_empty() { String::new() } else { format!(" // {}", parts.join(", ")) }
}

fn ts_object(name: &str, s: &Value) -> String {
    let Some(fields) = s["properties"].as_object() else { return format!("type {name} = {}{}", ts_type(s), note(s)) };
    let lines: Vec<String> = fields.iter().map(|(field, p)| {
        let optional = if required(s, field) { "" } else { "?" };
        let default = p.get("default").filter(|d| !optional.is_empty() && !crate::text::is_empty(d)).map_or(String::new(), |d| format!(" = {}", dumps(d)));
        format!(" {field}{optional}: {}{default}{}", ts_type(p), note(p))
    }).collect();
    format!("type {name} = {{\n{}\n}}", lines.join("\n"))
}

pub fn typescript(schema: &Value) -> String {
    let mut out: Vec<String> = schema["$defs"].as_object().into_iter().flatten().map(|(n, d)| ts_object(n, d)).collect();
    out.push(ts_object("Reply", schema));
    out.join("\n")
}

fn required(s: &Value, field: &str) -> bool {
    s["required"].as_array().is_some_and(|r| r.iter().any(|f| f == field))
}

// ---------- for providers that can force the reply into a schema ----------
/// None when the schema has open objects or untyped values, which strict mode cannot say.
pub fn strict(schema: &Value) -> Option<Value> {
    let mut out = closed(schema)?;
    if let Some(defs) = schema["$defs"].as_object() {
        let mut all = serde_json::Map::new();
        for (n, d) in defs {
            all.insert(n.clone(), closed(d)?);
        }
        out["$defs"] = all.into();
    }
    Some(out)
}

fn closed(s: &Value) -> Option<Value> {
    if s.get("$ref").is_some() {
        return Some(json!({"$ref": s["$ref"]}));
    }
    if let Some(c) = s.get("const") {
        return Some(json!({"type": "string", "enum": [c]}));
    }
    if let Some(e) = s.get("enum") {
        return Some(json!({"type": "string", "enum": e}));
    }
    if let Some(all) = variants(s) {
        return Some(json!({"anyOf": all.iter().map(closed).collect::<Option<Vec<_>>>()?}));
    }
    match s["type"].as_str()? {
        "array" => Some(json!({"type": "array", "items": closed(s.get("items")?)?})),
        "object" => {
            let mut fields = serde_json::Map::new();
            for (k, v) in s["properties"].as_object()? {
                fields.insert(k.clone(), closed(v)?);
            }
            let names: Vec<&String> = fields.keys().collect();
            Some(json!({"type": "object", "required": names, "additionalProperties": false, "properties": fields}))
        }
        kind @ ("string" | "integer" | "number" | "boolean" | "null") => Some(json!({"type": kind})),
        _ => None,
    }
}

// ---------- checking an answer ----------
/// What is wrong with the value, at most ten lines. Empty = it fits.
pub fn problems(schema: &Value, value: &Value) -> Vec<String> {
    let mut out = Vec::new();
    check(schema, schema, value, "", &mut out);
    out.truncate(10);
    out
}

fn check(root: &Value, s: &Value, v: &Value, at: &str, out: &mut Vec<String>) {
    let place = if at.is_empty() { "the object" } else { at };
    let got = || if v.is_object() || v.is_array() { String::new() } else { format!(" (got {})", first(&dumps(v), 80)) };
    if let Some(r) = s["$ref"].as_str() {
        return check(root, &root["$defs"][name_of(r)], v, at, out);
    }
    if let Some(all) = variants(s) {
        let mut best: Option<Vec<String>> = None;
        for option in all {
            let mut found = Vec::new();
            check(root, option, v, at, &mut found);
            if found.is_empty() {
                return;
            }
            // The variant whose constant matches is the one the LLM meant.
            let target = option["$ref"].as_str().map_or(option, |r| &root["$defs"][name_of(r)]);
            let meant = target["properties"].as_object().is_some_and(|p| p.iter().any(|(k, f)| f.get("const").is_some_and(|c| v.get(k) == Some(c))));
            if meant || best.is_none() {
                best = Some(found);
            }
            if meant {
                break;
            }
        }
        out.extend(best.unwrap_or_default());
        return;
    }
    if let Some(c) = s.get("const") {
        if v != c {
            out.push(format!("- {place}: must be {}{}", dumps(c), got()));
        }
        return;
    }
    if let Some(options) = s["enum"].as_array() {
        if !options.contains(v) {
            out.push(format!("- {place}: must be one of {}{}", options.iter().map(dumps).collect::<Vec<_>>().join(", "), got()));
        }
        return;
    }
    let fits = match s["type"].as_str() {
        None => true,
        Some("string") => v.is_string(),
        Some("integer") => v.as_f64().is_some_and(|n| n.fract() == 0.0),
        Some("number") => v.is_number(),
        Some("boolean") => v.is_boolean(),
        Some("null") => v.is_null(),
        Some("array") => v.is_array(),
        Some("object") => v.is_object(),
        Some(_) => false,
    };
    if !fits {
        let kind = s["type"].as_str().unwrap_or("");
        out.push(format!("- {place}: must be {} {kind}{}", if kind.starts_with(['a', 'i', 'o']) { "an" } else { "a" }, got()));
        return;
    }
    if let (Some(p), Some(t)) = (s["pattern"].as_str(), v.as_str()) {
        if !regex::Regex::new(p).is_ok_and(|r| r.is_match(t)) {
            out.push(format!("- {place}: must match {p}{}", got()));
        }
    }
    if let (Some(n), Some(t)) = (s["minLength"].as_u64(), v.as_str()) {
        if (t.trim().chars().count() as u64) < n {
            out.push(format!("- {place}: must not be empty"));
        }
    }
    if let Some(n) = v.as_f64() {
        if s["minimum"].as_f64().is_some_and(|m| n < m) || s["maximum"].as_f64().is_some_and(|m| n > m) {
            out.push(format!("- {place}: must be from {} to {}{}", s["minimum"], s["maximum"], got()));
        }
    }
    if let Some(rows) = v.as_array() {
        if s["minItems"].as_u64().is_some_and(|m| (rows.len() as u64) < m) || s["maxItems"].as_u64().is_some_and(|m| rows.len() as u64 > m) {
            out.push(format!("- {place}: has {} entries, which is too few or too many", rows.len()));
        }
        if s["items"].is_object() {
            for (i, row) in rows.iter().enumerate() {
                check(root, &s["items"], row, &format!("{at}{}{i}", if at.is_empty() { "" } else { "." }), out);
            }
        }
    }
    if let Some(fields) = v.as_object() {
        let known = s["properties"].as_object();
        for (k, value) in fields {
            let place = format!("{at}{}{k}", if at.is_empty() { "" } else { "." });
            match known.and_then(|p| p.get(k)) {
                Some(p) if value.is_null() && !required(s, k) && p.get("anyOf").is_none() => {} // null for "not given"
                Some(p) => check(root, p, value, &place, out),
                None if s["additionalProperties"].is_object() => check(root, &s["additionalProperties"], value, &place, out),
                None if known.is_some() && s["additionalProperties"] != true => out.push(format!("- {place}: there is no such field")),
                None => {}
            }
        }
        for field in s["required"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            if !fields.contains_key(field) {
                out.push(format!("- {}{field}: is missing", if at.is_empty() { String::new() } else { format!("{at}.") }));
            }
        }
    }
}
