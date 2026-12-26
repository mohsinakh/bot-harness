//! Long codes, such as the unreadable part of a link, are swapped for a short mark before a text goes to the LLM and put
//! back in what it writes. They say nothing to the LLM, cost most of the tokens of a list with links, and take most of the
//! time when it copies them, sometimes wrongly. What a person can read in a link stays: the website, words, a file name.

use std::cell::RefCell;

use regex::Captures;
use serde_json::Value;

use crate::rx;

/// The codes of one question to the LLM, in the order in which they were found.
#[derive(Default)]
pub struct Codes(RefCell<Vec<String>>);

/// "ace-robotics-launches-three-robots-in-2026" is words. A code has a long piece that mixes letters and digits.
fn is_code(run: &str) -> bool {
    run.split(['-', '_']).any(|p| p.len() >= 20 && p.bytes().any(|b| b.is_ascii_digit()) && p.bytes().any(|b| b.is_ascii_alphabetic()))
}

impl Codes {
    pub fn hide(&self, text: &str) -> String {
        rx!(r"[A-Za-z0-9_-]{32,}").replace_all(text, |c: &Captures| {
            if !is_code(&c[0]) {
                return c[0].to_string();
            }
            let mut all = self.0.borrow_mut();
            let n = all.iter().position(|x| *x == c[0]).unwrap_or_else(|| {
                all.push(c[0].to_string());
                all.len() - 1
            });
            format!("~c{}", n + 1)
        }).into_owned()
    }

    pub fn hide_in(&self, value: &Value) -> Value {
        each_text(value, &|t| self.hide(t))
    }

    /// A mark that stands for nothing stays as it is.
    pub fn show(&self, text: &str) -> String {
        let all = self.0.borrow();
        rx!(r"~c(\d{1,6})").replace_all(text, |c: &Captures| c[1].parse::<usize>().ok().and_then(|n| all.get(n.checked_sub(1)?)).cloned().unwrap_or_else(|| c[0].to_string())).into_owned()
    }

    pub fn show_in(&self, value: &Value) -> Value {
        each_text(value, &|t| self.show(t))
    }
}

fn each_text(value: &Value, change: &impl Fn(&str) -> String) -> Value {
    match value {
        Value::String(s) => change(s).into(),
        Value::Array(rows) => rows.iter().map(|v| each_text(v, change)).collect(),
        Value::Object(m) => Value::Object(m.iter().map(|(k, v)| (k.clone(), each_text(v, change))).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CODE: &str = "CBMiekFVX3lxTFAweFN5Qk1oUEYwYXFmaUJjMUdFSHVrWkFNWWprc1pmbnJPeldrMGpVbmpBbWl1VU5yYmZ1";

    #[test]
    fn a_code_is_short_for_the_llm_and_whole_for_the_user() {
        let codes = Codes::default();
        let item = json!({"id": CODE, "link": format!("https://news.example.com/rss/articles/{CODE}?oc=5"), "n": 3});
        assert_eq!(codes.hide_in(&item), json!({"id": "~c1", "link": "https://news.example.com/rss/articles/~c1?oc=5", "n": 3}));
        assert_eq!(codes.show("See [this](https://news.example.com/rss/articles/~c1?oc=5), ~c2 and ~5 more."), format!("See [this](https://news.example.com/rss/articles/{CODE}?oc=5), ~c2 and ~5 more."));
        assert_eq!(codes.show_in(&codes.hide_in(&item)), item);
    }

    #[test]
    fn what_a_person_can_read_stays() {
        for text in ["https://example.com/2026/12/ace-robotics-launches-three-dual-brain-robots-on-kairos-3-2.html", "https://github.com/python/cpython/issues/128384", "f81d4fae-7dec-11d0-a765-00a0c91e6bf6",
            "Donaudampfschifffahrtsgesellschaftskapitän", "some_function_name_that_is_really_long_v2", "12345678901234567890123456789012345"] {
            assert_eq!(Codes::default().hide(text), text);
        }
    }
}
