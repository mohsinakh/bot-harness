//! Measuring and trimming text, reading JSON out of LLM replies, and turning web pages into plain text.

use serde::Serialize;
use serde_json::Value;

use crate::rx;

// ---------- size ----------
/// On the high side for normal text: 3 ASCII characters or 2 other UTF-8 bytes per token.
pub fn estimate_tokens(text: &str) -> usize {
    let ascii = text.bytes().filter(u8::is_ascii).count();
    ascii / 3 + (text.len() - ascii) / 2 + 1
}

/// The largest n in 0..=high for which fits(n) is true, when fits(smaller) is true too.
pub fn largest(high: usize, fits: impl Fn(usize) -> bool) -> usize {
    let (mut low, mut high) = (0, high);
    while low < high {
        let mid = (low + high).div_ceil(2);
        if fits(mid) {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    low
}

pub fn chars(text: &str) -> usize {
    text.chars().count()
}

/// The first n characters.
pub fn first(text: &str, n: usize) -> &str {
    text.char_indices().nth(n).map_or(text, |(i, _)| &text[..i])
}

pub fn head(text: &str, n: usize) -> String {
    let all = chars(text);
    if n >= all { text.into() } else { format!("{} [cut: only the first {n} of {all} characters are shown]", first(text, n)) }
}

/// The text, cut with a visible note when it is longer than max_tokens.
pub fn fit(text: &str, max_tokens: usize) -> String {
    if estimate_tokens(text) <= max_tokens {
        return text.into();
    }
    head(text, largest(chars(text).saturating_sub(1), |n| estimate_tokens(&head(text, n)) <= max_tokens))
}

pub fn cap(text: &str, limit: usize) -> String {
    if chars(text) <= limit { text.into() } else { format!("{} …[cut]", first(text, limit).trim_end()) }
}

/// One line without extra spaces, at most `limit` characters.
pub fn short(text: &str, limit: usize) -> String {
    let text = squeeze(text);
    if chars(&text) <= limit { text } else { format!("{}…", first(&text, limit - 1)) }
}

pub fn squeeze(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn upper_first(text: &str) -> String {
    let mut c = text.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// JSON with a space after each comma and colon: LLMs read it a little better, and long lines can wrap.
pub fn dumps(value: &impl Serialize) -> String {
    struct Spaced;
    impl serde_json::ser::Formatter for Spaced {
        fn begin_array_value<W: ?Sized + std::io::Write>(&mut self, w: &mut W, first: bool) -> std::io::Result<()> {
            if first { Ok(()) } else { w.write_all(b", ") }
        }
        fn begin_object_key<W: ?Sized + std::io::Write>(&mut self, w: &mut W, first: bool) -> std::io::Result<()> {
            if first { Ok(()) } else { w.write_all(b", ") }
        }
        fn begin_object_value<W: ?Sized + std::io::Write>(&mut self, w: &mut W) -> std::io::Result<()> {
            w.write_all(b": ")
        }
    }
    let mut out = Vec::new();
    let mut s = serde_json::Serializer::with_formatter(&mut out, Spaced);
    value.serialize(&mut s).map(|_| String::from_utf8(out).unwrap_or_default()).unwrap_or_default()
}

/// A value as plain text: a string without quotes, anything else as JSON.
pub fn plain(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => dumps(other),
    }
}

pub fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    }
}

pub fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

// ---------- replies ----------
/// Drops reasoning that leaked into the reply.
pub fn final_text(text: &str) -> String {
    let mut text = text.to_string();
    if let Some(i) = text.rfind("<|channel|>final") {
        text = rx!(r"<\|\w+\|>").replace_all(&text[i + "<|channel|>final".len()..], "").into_owned();
    }
    rx!(r"(?s)^\s*<think>.*?</think>").replace(&text, "").trim().to_string()
}

fn next_start(text: &str, from: usize) -> Option<usize> {
    let mut at = from;
    while let Some(i) = text[at..].find(['{', '[']) {
        let start = at + i;
        let next = text[start + 1..].trim_start().chars().next();
        let wanted: &[char] = if text[start..].starts_with('{') { &['"', '}'] } else { &['{'] };
        if next.is_some_and(|c| wanted.contains(&c)) {
            return Some(start);
        }
        at = start + 1;
    }
    None
}

const STRING: &str = r#""(?:[^"\\]|\\.)*""#;

/// Where the JSON at `start` stops: at its closing bracket, or with by_line at the next line that starts with {.
fn end_of(text: &str, start: usize, by_line: bool) -> usize {
    let limit = if by_line { text[start..].find("\n{").map(|i| start + i + 1) } else { None }.unwrap_or(text.len());
    let mut depth = 0i64;
    for m in rx!(&format!(r"(?s){STRING}|[{{}}\[\]]")).find_iter(&text[start..limit]) {
        depth += match m.as_str() {
            "{" | "[" => 1,
            "}" | "]" => -1,
            _ => 0,
        };
        if depth == 0 {
            return start + m.end();
        }
    }
    limit
}

/// Trailing commas go, and raw line breaks inside strings are escaped.
fn repaired(piece: &str) -> String {
    rx!(&format!(r"(?s)({STRING})|,(\s*[}}\]])")).replace_all(piece, |c: &regex::Captures| match c.get(1) {
        Some(s) => s.as_str().chars().map(|c| match c {
            '\n' => "\\n".into(),
            '\r' => "\\r".into(),
            '\t' => "\\t".into(),
            c if c.is_control() => " ".into(),
            c => c.to_string(),
        }).collect::<String>(),
        None => c[2].to_string(),
    }).into_owned()
}

/// Every outermost JSON object or list of objects in the text, and the first syntax error.
///
/// Broken JSON is skipped as a whole, because a fragment of it could pass for the answer. by_line is for replies with one
/// object per line: there a broken line must not take the next ones with it.
pub fn find_json(text: &str, by_line: bool) -> (Vec<Value>, Option<String>) {
    let (mut found, mut error, mut at) = (Vec::new(), None, 0);
    while let Some(start) = next_start(text, at) {
        let mut stream = serde_json::Deserializer::from_str(&text[start..]).into_iter::<Value>();
        if let Some(Ok(value)) = stream.next() {
            at = start + stream.byte_offset();
            found.push(value);
            continue;
        }
        let end = end_of(text, start, by_line);
        let piece = repaired(&text[start..end]);
        match serde_json::from_str::<Value>(&piece) {
            Ok(value) => found.push(value),
            Err(e) => {
                let line = piece.lines().nth(e.line().saturating_sub(1)).unwrap_or("");
                let from = e.column().saturating_sub(31);
                let near: String = line.chars().skip(from).take(50).collect();
                error.get_or_insert(format!("Invalid JSON: {} near {near:?}", e.to_string().split(" at line").next().unwrap_or("")));
            }
        }
        at = end.max(start + 1);
    }
    (found, error)
}

/// The first JSON object of a reply with the closing brackets that small models forget or write twice. "" when it is not
/// clear what belongs together, because then a part of the answer would get lost.
pub fn balanced(text: &str) -> String {
    let Some(start) = next_start(text, 0) else { return String::new() };
    let text = &text[start..];
    let (mut out, mut open, mut at): (String, Vec<char>, usize) = (String::new(), vec![], 0);
    for m in rx!(&format!(r"(?s){STRING}|[{{}}\[\]]")).find_iter(text) {
        out += &text[at..m.start()];
        at = m.end();
        match m.as_str() {
            "{" => open.push('}'),
            "[" => open.push(']'),
            close @ ("}" | "]") => {
                let Some(depth) = open.iter().rposition(|c| close.starts_with(*c)) else { continue }; // it closes nothing
                while open.len() > depth + 1 {
                    out.extend(open.pop());
                }
                open.pop();
            }
            _ => {}
        }
        out += m.as_str();
        if open.is_empty() {
            return if text[at..].contains(['"', '{', '[']) { String::new() } else { out };
        }
    }
    out += text[at..].trim_end();
    out.extend(open.into_iter().rev());
    out
}

// ---------- web pages ----------
const BLOCK: &[&str] = &["p", "div", "br", "tr", "li", "ul", "ol", "table", "h1", "h2", "h3", "h4", "h5", "h6", "section", "article",
    "header", "footer", "pre", "hr", "title"];
const SKIP: &[&str] = &["script", "style", "noscript", "template", "svg"];

fn tidy(text: &str) -> String {
    let text = text.replace("\r\n", "\n").replace('\r', "\n");
    let text = rx!("[\u{200b}-\u{200f}\u{2060}\u{feff}\u{00ad}\u{034f}]").replace_all(&text, "");
    let lines: Vec<String> = text.split('\n').map(|l| rx!("[ \t\u{a0}]+").replace_all(l, " ").trim().to_string()).collect();
    rx!(r"\n{3,}").replace_all(&lines.join("\n"), "\n\n").trim().to_string()
}

/// A web page as readable text without tags.
pub fn html_to_text(html: &str) -> String {
    let (mut out, mut at) = (String::new(), 0);
    let mut skipping: Option<(String, i32)> = None;
    let push = |out: &mut String, raw: &str| {
        out.push_str(&rx!(r"\s+").replace_all(&unescape(raw), " "));
    };
    while at < html.len() {
        let rest = &html[at..];
        let Some(open) = rest.find('<') else {
            if skipping.is_none() {
                push(&mut out, rest);
            }
            break;
        };
        if open > 0 && skipping.is_none() {
            push(&mut out, &rest[..open]);
        }
        let tag = &rest[open..];
        if tag.starts_with("<!--") {
            at += open + tag.find("-->").map_or(tag.len(), |i| i + 3);
            continue;
        }
        let Some(m) = rx!(r#"^<(/?)([a-zA-Z][^\s/>]*)((?:[^>"']|"[^"]*"|'[^']*')*)>"#).captures(tag) else {
            if tag.starts_with("<!") || tag.starts_with("<?") {
                at += open + tag.find('>').map_or(tag.len(), |i| i + 1);
            } else {
                if skipping.is_none() {
                    out.push('<');
                }
                at += open + 1;
            }
            continue;
        };
        at += open + m[0].len();
        let (closing, name) = (!m[1].is_empty(), m[2].to_lowercase());
        if let Some((tag, depth)) = &mut skipping {
            if *tag == name {
                *depth += if closing { -1 } else { 1 };
                if *depth <= 0 {
                    skipping = None;
                }
            }
        } else if !closing && SKIP.contains(&name.as_str()) {
            if !m[3].trim_end().ends_with('/') {
                skipping = Some((name, 1));
            }
        } else if BLOCK.contains(&name.as_str()) {
            out.push('\n');
        } else if name == "td" && !closing {
            out.push(' ');
        }
    }
    tidy(&out)
}

/// The entities that really occur in feeds and pages.
pub fn unescape(text: &str) -> String {
    rx!(r"&(#[xX]?[0-9a-fA-F]+|[a-zA-Z]+[0-9]*);").replace_all(text, |c: &regex::Captures| {
        let name = &c[1];
        if let Some(number) = name.strip_prefix('#') {
            let code = match number.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => number.parse(),
            };
            return code.ok().and_then(char::from_u32).map_or(c[0].to_string(), String::from);
        }
        let known = match name {
            "amp" => "&", "lt" => "<", "gt" => ">", "quot" => "\"", "apos" => "'", "nbsp" => "\u{a0}", "euro" => "€", "pound" => "£",
            "yen" => "¥", "cent" => "¢", "copy" => "©", "reg" => "®", "trade" => "™", "hellip" => "…", "mdash" => "—", "ndash" => "–",
            "lsquo" => "‘", "rsquo" => "’", "ldquo" => "“", "rdquo" => "”", "laquo" => "«", "raquo" => "»", "bull" => "•",
            "middot" => "·", "deg" => "°", "times" => "×", "auml" => "ä", "ouml" => "ö", "uuml" => "ü", "Auml" => "Ä",
            "Ouml" => "Ö", "Uuml" => "Ü", "szlig" => "ß", "eacute" => "é", "egrave" => "è", "agrave" => "à", "aacute" => "á",
            "iacute" => "í", "oacute" => "ó", "uacute" => "ú", "ntilde" => "ñ", "ccedil" => "ç", "ecirc" => "ê", "rarr" => "→",
            "larr" => "←", "sect" => "§", "para" => "¶", "plusmn" => "±", "frac12" => "½", "shy" => "\u{ad}", "zwnj" => "\u{200c}",
            _ => return c[0].to_string(),
        };
        known.to_string()
    }).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brackets_are_put_right_only_when_it_is_clear() {
        assert_eq!(balanced(r#"Here: {"a": {"b": ["x]", "y"]}"#), r#"{"a": {"b": ["x]", "y"]}}"#);
        assert_eq!(balanced(r#"{"a": ["x", "y"}"#), r#"{"a": ["x", "y"]}"#);
        assert_eq!(balanced(r#"{"a": ["x"]]} thanks"#), r#"{"a": ["x"]}"#);
        assert_eq!(balanced(r#"{"a": {"b": 1}}, "c": {"d": 2}}"#), "", "c would be lost");
        assert_eq!(balanced("no json"), "");
    }
}
