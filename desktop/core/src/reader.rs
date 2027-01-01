//! Reads one public web page: fetches it, takes out the text that a person would read, and picks the passages that belong
//! to a question. All of that is plain code, so an LLM sees a few hundred tokens of a page instead of all of it.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use dom_smoothie::dom_query::Document;
use dom_smoothie::{Config, Readability, TextMode};
use serde::Serialize;
use serde_json::{json, Value};
use url::Url;

use crate::app::Harness;
use crate::net::{Request, Response, Trouble, NOT_PUBLIC};
use crate::rx;
use crate::text::{cap, chars, estimate_tokens, first, head, squeeze};
use crate::web::{decode, host_problem, parse_feed, NETWORK};

const MAX_BYTES: usize = 5_000_000;
const MAX_TEXT: usize = 200_000;
const MAX_LINKS: usize = 600;
const HOPS: usize = 6;
/// A page that was read a moment ago is not fetched again.
const FRESH: Duration = Duration::from_secs(15 * 60);
const KEPT: usize = 60;
/// Less text than this, and the page is probably put together by its scripts.
const HARDLY_ANY: usize = 200;

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Page {
    pub url: String,
    pub title: String,
    /// ISO text, or "" when the page does not say.
    pub published: String,
    /// Markdown without the addresses of its links.
    pub text: String,
    /// (words, address), in the order of the page.
    pub links: Vec<(String, String)>,
    /// "" when the app read the website itself, else the service that did.
    pub by: String,
}

/// An address that a bot may open: https, a public host name, nothing that smells of a password.
pub fn public_address(url: &str) -> Result<Url, String> {
    let text = url.trim().trim_matches(['<', '>', '"', '\'', '`']);
    let text = if text.contains("://") { text.to_string() } else { format!("https://{text}") };
    let mut u = Url::parse(&text).map_err(|_| format!("{:?} is not a web address", first(text.trim(), 200)))?;
    if u.scheme() == "http" {
        let _ = u.set_scheme("https"); // nearly every website has it, and nobody on the way can change the page then
    }
    if u.scheme() != "https" || u.port().is_some() {
        return Err(format!("only normal https addresses can be read, not {:?}", first(&text, 200)));
    }
    if !u.username().is_empty() || u.password().is_some() {
        return Err("the address holds a user name or password".into());
    }
    if let Some(problem) = host_problem(u.host_str().unwrap_or("")) {
        return Err(problem);
    }
    u.set_fragment(None);
    Ok(u)
}

const TOO_MUCH: &str = "which is too much for a page";

impl Harness {
    /// One page, from memory when it was read in the last minutes. The error is one sentence for the LLM and the user.
    pub fn read_page(&self, url: &str, limit: Duration) -> Result<Page, String> {
        let u = public_address(url)?;
        if let Some(p) = self.pages.lock().unwrap().iter().find(|(at, k, _)| *k == u.as_str() && at.elapsed() < FRESH).map(|(_, _, p)| p.clone()) {
            return Ok(p);
        }
        let started = Instant::now();
        let result = self.fetch_page(&u, limit);
        self.home.log("web.read", json!({"url": crate::net::show(u.as_str()), "ok": result.is_ok(), "ms": started.elapsed().as_millis() as u64,
            "chars": result.as_ref().map_or(0, |p| chars(&p.text)), "by": result.as_ref().map_or("", |p| p.by.as_str()), "error": result.as_ref().err()}));
        let page = result?;
        let mut kept = self.pages.lock().unwrap();
        kept.retain(|(at, k, _)| at.elapsed() < FRESH && *k != u.as_str());
        if kept.len() >= KEPT {
            kept.remove(0);
        }
        kept.push((Instant::now(), u.to_string(), page.clone()));
        Ok(page)
    }

    fn fetch_page(&self, u: &Url, limit: Duration) -> Result<Page, String> {
        let until = Instant::now() + limit;
        let left = || until.saturating_duration_since(Instant::now()).max(Duration::from_secs(1));
        let (at, r) = match self.get_public(u, left()) {
            Err(e) if e.contains(TOO_MUCH) => return self.read_elsewhere(u.as_str(), left()).ok_or(e), // most of these are PDFs with pictures
            other => other?,
        };
        let host = at.host_str().unwrap_or("").to_string();
        if matches!(r.status, 401 | 402 | 403 | 429 | 451 | 999) { // its owner does not want programs there, so nobody else is asked either
            return Err(format!("{host} does not let programs read this page (status {}). Use another source", r.status));
        }
        if matches!(r.status, 404 | 410) {
            return Err(format!("there is no such page on {host} (status {})", r.status));
        }
        if r.status >= 400 {
            return Err(format!("{NETWORK}{host} answered with status {}", r.status));
        }
        let kind = r.header("content-type").unwrap_or("").to_lowercase();
        let pdf = kind.contains("pdf") || r.body.starts_with(b"%PDF");
        let page = if pdf { None } else { Some(page_of(&at, &kind, &r)?) };
        match page {
            Some((page, false)) => Ok(page),
            // A PDF, or a page that is empty without its scripts. The free readers can open both.
            other => match self.read_elsewhere(at.as_str(), left()) {
                Some(p) => Ok(p),
                None => other.map(|(p, _)| p).filter(|p| chars(&p.text) >= HARDLY_ANY / 2).ok_or_else(|| {
                    if pdf { format!("the PDF at {host} could not be read") } else { format!("{host} shows its text only in a browser, so it could not be read. Use another source") }
                }),
            },
        }
    }

    /// Follows redirects itself, because each new address has to be a public one as well.
    fn get_public(&self, u: &Url, limit: Duration) -> Result<(Url, Response), String> {
        let mut r = Request::get(u.as_str()).header("accept", "text/html, application/xhtml+xml, text/markdown;q=0.9, text/plain;q=0.8, application/json;q=0.7, */*;q=0.5").header("accept-language", "en, *;q=0.5");
        (r.limit, r.public, r.timeout) = (MAX_BYTES, true, limit);
        self.follow_public(u.clone(), r)
    }

    pub(crate) fn follow_public(&self, mut u: Url, mut r: Request) -> Result<(Url, Response), String> {
        let until = Instant::now() + r.timeout;
        for _ in 0..HOPS {
            let host = u.host_str().unwrap_or("").to_string();
            (r.url, r.timeout) = (u.to_string(), until.saturating_duration_since(Instant::now()).max(Duration::from_secs(1)));
            let answer = self.net.send(&r).map_err(|e| match e.kind {
                Trouble::TooBig => format!("{host} sent more than {} MB, {TOO_MUCH}", MAX_BYTES / 1_000_000),
                _ if e.detail.contains(NOT_PUBLIC) => format!("{host} is not a public website"),
                Trouble::Timeout => format!("{NETWORK}{host} took too long to answer"),
                _ => format!("{NETWORK}{host} did not answer"),
            })?;
            let to = answer.header("location").filter(|_| matches!(answer.status, 301 | 302 | 303 | 307 | 308)).and_then(|l| u.join(l).ok());
            match to {
                None => return Ok((u, answer)),
                Some(to) => u = public_address(to.as_str())?,
            }
        }
        Err(format!("{} redirects too many times", u.host_str().unwrap_or("")))
    }
}

/// The page, and whether it is probably empty only because its scripts did not run.
fn page_of(at: &Url, kind: &str, r: &Response) -> Result<(Page, bool), String> {
    let raw = decode(r);
    let start = raw.trim_start().get(..200).unwrap_or(raw.trim_start()).to_lowercase();
    let html = kind.contains("html") || start.starts_with("<!doctype html") || start.starts_with("<html");
    if html {
        let page = from_html(&raw, at);
        let empty = chars(&page.text) < HARDLY_ANY && raw.contains("<script");
        return Ok((page, empty));
    }
    let text = if kind.contains("json") {
        serde_json::from_str::<Value>(&raw).map(|v| crate::text::dumps(&v)).unwrap_or(raw)
    } else if kind.contains("xml") || start.starts_with("<?xml") || start.starts_with("<rss") || start.starts_with("<feed") {
        match parse_feed(&raw, at.as_str()) {
            Ok(items) if !items.is_empty() => {
                let links = items.iter().take(MAX_LINKS).filter_map(|i| Some((squeeze(i["title"].as_str()?), i["link"].as_str().filter(|l| l.starts_with("http"))?.to_string()))).collect();
                let text = items.iter().map(|i| format!("{} ({})\n{}", i["title"].as_str().unwrap_or(""), i["published"].as_str().unwrap_or(""), i["summary"].as_str().unwrap_or(""))).collect::<Vec<_>>().join("\n\n");
                return Ok((Page { url: at.to_string(), title: at.host_str().unwrap_or("").into(), text: cap(&text, MAX_TEXT), links, ..Page::default() }, false));
            }
            _ => crate::text::html_to_text(&raw),
        }
    } else if kind.starts_with("text/") || kind.is_empty() || kind.contains("javascript") || kind.contains("yaml") || kind.contains("toml") {
        if r.body.contains(&0) {
            return Err(format!("{} is not a text", crate::net::show(at.as_str())));
        }
        raw
    } else {
        return Err(format!("{} is a file of the type {}, not a page to read", crate::net::show(at.as_str()), first(kind.split(';').next().unwrap_or(""), 60)));
    };
    let title = at.path_segments().and_then(|mut s| s.next_back()).filter(|s| !s.is_empty()).or(at.host_str()).unwrap_or("").to_string();
    Ok((Page { url: at.to_string(), title, text: cap(text.trim(), MAX_TEXT), ..Page::default() }, false))
}

/// The article of a page, or everything it says when it is no article: a list of releases, a table, a start page.
pub fn from_html(html: &str, at: &Url) -> Page {
    let config = Config { text_mode: TextMode::Markdown, max_elements_to_parse: 60_000, ..Config::default() };
    let article = Readability::new(html, Some(at.as_str()), Some(config)).and_then(|mut r| r.parse()).ok();
    let (mut title, mut published, mut text) = article.map(|a| (squeeze(&a.title), a.published_time.unwrap_or_default().to_string(), clean(&a.text_content))).unwrap_or_default();
    let doc = Document::from(html);
    if title.is_empty() {
        title = squeeze(&doc.select("title").first().text());
    }
    // Encyclopedias name the day a page was made, which says nothing about how old its text is.
    if at.host_str().is_some_and(|h| h.ends_with("wikipedia.org")) {
        published.clear();
    }
    let mut seen = HashSet::new();
    let links = doc.select("a[href]").iter().filter_map(|a| {
        let words = squeeze(&a.text());
        let mut to = at.join(a.attr("href")?.trim()).ok().filter(|u| matches!(u.scheme(), "http" | "https"))?;
        to.set_fragment(None);
        (chars(&words) >= 3 && to != *at && seen.insert(to.to_string())).then(|| (head(&words, 120), to.to_string()))
    }).take(MAX_LINKS).collect();
    doc.select("script, style, noscript, template, svg, nav, footer, form, iframe, button, [hidden], [aria-hidden=true]").remove();
    let main = ["main", "[role=main]", "article"].iter().map(|s| doc.select(s)).filter(|s| s.length() == 1).map(|s| markdown_of(&s)).max_by_key(|t| t.len()).unwrap_or_default();
    let body = markdown_of(&doc.select("body"));
    let whole = if main.len() * 3 > body.len() { main } else { body };
    if text.len() * 5 < whole.len() * 2 {
        text = whole;
    }
    Page { url: at.to_string(), title: head(&title, 300), published, text: cap(&text, MAX_TEXT), links, by: String::new() }
}

fn markdown_of(found: &dom_smoothie::dom_query::Selection) -> String {
    clean(&found.nodes().first().map(|n| n.md(None).to_string()).unwrap_or_default())
}

/// Markdown as an LLM needs it: no pictures, links as their words, no signs in front of every dot.
pub fn clean(text: &str) -> String {
    let text = rx!(r"!\[[^\]]*\]\([^)]*\)").replace_all(text, "");
    let text = rx!(r"\[((?:[^\[\]]|\\[\[\]])*)\]\(((?:[^()\s]|\([^()\s]*\))*)(?:\s+(?:\x22[^\x22]*\x22|'[^']*'))?\)").replace_all(&text, "$1");
    let text = rx!(r"\\([\\`*_{}\[\]()#+\-.!|<>~&:])").replace_all(&text, "$1");
    let mut out: Vec<String> = vec![];
    for line in text.lines() {
        let line = rx!("[ \t\u{a0}\u{200b}\u{feff}]+").replace_all(line.trim_end(), " ").into_owned();
        let blank = line.trim().is_empty() || rx!(r"^[\s*#>|\-]+$").is_match(&line) && !line.contains("--");
        if blank && out.last().is_none_or(String::is_empty) || !blank && chars(&line) > 20 && out.last() == Some(&line) {
            continue;
        }
        out.push(if blank { String::new() } else { line });
    }
    out.join("\n").trim().to_string()
}

// ---------- the part that matters ----------
const FILLER: &str = "a an the of to in on for and or is are was were be been do does did has have had how what which who whom whose when where why it its this that these those there with from by at as about into \
    than then can could would should will shall may might i you he she we they me my your our their any some all more most latest new newest current today now please tell find search give show list explain";

/// The words of a question that a passage can be found by, in lower case and without the ending of a plural.
pub fn keys(text: &str) -> Vec<String> {
    let low = text.to_lowercase();
    let mut seen = HashSet::new();
    words(&low).filter(|w| !FILLER.split_whitespace().any(|f| f == *w)).map(stem).filter(|w| seen.insert(w.clone())).collect()
}

fn words(low: &str) -> impl Iterator<Item = &str> {
    rx!(r"[\p{L}\p{N}]+(?:[.,]\p{N}+)*").find_iter(low).map(|m| m.as_str())
}

fn stem(word: &str) -> String {
    match word.strip_suffix('s') {
        Some(rest) if rest.len() >= 3 && !rest.ends_with('s') && rest.is_ascii() => rest.into(),
        _ => word.into(),
    }
}

/// How well each text fits the words (BM25: a rare word counts more, a word that is repeated counts a little more).
pub fn scores(texts: &[&str], wanted: &[String]) -> Vec<f64> {
    let found: Vec<(HashMap<String, usize>, usize)> = texts.iter().map(|t| {
        let mut n = 0;
        let mut count: HashMap<String, usize> = HashMap::new();
        for w in words(&t.to_lowercase()).map(stem) {
            n += 1;
            if wanted.contains(&w) {
                *count.entry(w).or_default() += 1;
            }
        }
        (count, n)
    }).collect();
    let all = found.len().max(1) as f64;
    let usual = (found.iter().map(|(_, n)| *n).sum::<usize>() as f64 / all).max(1.0);
    let rare: Vec<f64> = wanted.iter().map(|w| {
        let with = found.iter().filter(|(c, _)| c.contains_key(w)).count() as f64;
        (1.0 + (all - with + 0.5) / (with + 0.5)).ln()
    }).collect();
    found.iter().map(|(count, n)| wanted.iter().zip(&rare).filter_map(|(w, r)| {
        let f = *count.get(w)? as f64;
        Some(r * f * 2.2 / (f + 1.2 * (0.25 + 0.75 * *n as f64 / usual)))
    }).sum()).collect()
}

/// Pieces of a few sentences each. A heading stays with the text below it.
fn pieces(text: &str) -> Vec<String> {
    const LONG: usize = 600;
    let mut out: Vec<String> = vec![];
    let mut open = String::new();
    let push = |open: &mut String, out: &mut Vec<String>| if !open.trim().is_empty() {
        out.push(std::mem::take(open).trim_end().to_string());
    };
    for line in text.lines() {
        let heading = line.starts_with('#');
        let ends = line.trim().is_empty() && open.len() > LONG / 3 && !open.trim_end().lines().last().is_some_and(|l| l.starts_with('#'));
        if heading || ends || open.len() + line.len() > LONG && open.len() > LONG / 3 {
            push(&mut open, &mut out);
        }
        if line.trim().is_empty() {
            continue;
        }
        if line.len() <= LONG * 3 / 2 {
            open += line;
            open.push('\n');
            continue;
        }
        for sentence in rx!(r"[^.!?。]+(?:[.!?。]+[\s\x22')\]]*|$)").find_iter(line) {
            if open.len() + sentence.len() > LONG && open.len() > LONG / 3 {
                push(&mut open, &mut out);
            }
            open += sentence.as_str();
        }
        open.push('\n');
    }
    push(&mut open, &mut out);
    out
}

/// A piece without the menu at its top: many short lines without a number, such as the languages of a website.
fn after_menu(piece: &str) -> &str {
    let (mut at, mut lines) = (0, 0);
    for l in piece.split_inclusive('\n') {
        if chars(l) >= 30 || l.starts_with('#') || l.contains(|c: char| c.is_ascii_digit()) || l.trim_end().ends_with(['.', ':', '!', '?']) {
            break;
        }
        at += l.len();
        lines += usize::from(!l.trim().is_empty());
    }
    if lines >= 5 { &piece[at..] } else { piece }
}

/// What of a text belongs to the question, at most `room` tokens, in the order of the text, with "…" where something is
/// left out. The start always comes along, because it says what the text is about.
pub fn passages(text: &str, question: &str, room: usize) -> String {
    if estimate_tokens(text) <= room {
        return text.trim().into();
    }
    let all = pieces(text);
    let mut texts: Vec<&str> = all.iter().map(String::as_str).collect();
    let top = texts.iter().position(|t| !after_menu(t).trim().is_empty()).unwrap_or(0);
    if let Some(t) = texts.get_mut(top) {
        *t = after_menu(t);
    }
    let wanted = keys(question);
    let mut order: Vec<(f64, usize)> = scores(&texts, &wanted).into_iter().zip(0..).collect();
    if order.iter().all(|(s, _)| *s <= 0.0) { // nothing to go by: from the top
        order.iter_mut().for_each(|(s, i)| *s = 1.0 / (*i as f64 + 1.0));
    }
    order.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let start = first(texts.get(top).unwrap_or(&""), (room * 3 / 4).min(450));
    let mut used = estimate_tokens(start);
    let mut chosen: Vec<(usize, &str)> = vec![(top, start)];
    for (score, i) in order {
        let size = estimate_tokens(texts[i]) + 2;
        if score <= 0.0 || used >= room {
            break;
        }
        if i == top && start.len() == texts[top].len() || used + size > room {
            continue;
        }
        if i == top {
            chosen[0].1 = texts[top];
        } else {
            chosen.push((i, texts[i]));
        }
        used += size;
    }
    chosen.sort_by_key(|(i, _)| *i);
    let mut out = String::new();
    let mut last = 0;
    for (i, t) in chosen {
        if i > last + 1 {
            out += "\n…";
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out += t;
        last = i;
    }
    if last + 1 < texts.len() {
        out += "\n…";
    }
    out
}

/// The links of a page that fit the question best: their numbers, counted from 1.
pub fn fitting_links(page: &Page, question: &str, most: usize) -> Vec<usize> {
    let texts: Vec<String> = page.links.iter().map(|(words, to)| format!("{words} {}", rx!(r"[/_\-.?=&]+").replace_all(to.split_once("://").map_or("", |x| x.1).split_once('/').map_or("", |x| x.1), " "))).collect();
    // One shared word, such as a year, is in half of the links of a news page.
    let wanted: Vec<String> = keys(question).into_iter().filter(|w| !w.chars().all(|c| c.is_ascii_digit())).collect();
    let least = wanted.len().min(2);
    let shared = |t: &String| { let has = keys(t); wanted.iter().filter(|w| has.contains(w)).count() };
    let mut order: Vec<(f64, usize)> = scores(&texts.iter().map(String::as_str).collect::<Vec<_>>(), &wanted).into_iter().zip(1..).filter(|(s, i)| *s > 0.0 && shared(&texts[i - 1]) >= least).collect();
    order.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut out: Vec<usize> = order.into_iter().take(most).map(|(_, i)| i).collect();
    out.sort_unstable();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(url: &str) -> Url {
        Url::parse(url).unwrap()
    }

    #[test]
    fn only_public_https_addresses_are_opened() {
        assert_eq!(public_address("http://Example.com/a#b").unwrap().as_str(), "https://example.com/a");
        assert_eq!(public_address("example.com/a?b=1").unwrap().as_str(), "https://example.com/a?b=1");
        for bad in ["https://127.0.0.1/", "https://localhost/x", "https://printer.local/", "https://me:pw@example.com/", "https://example.com:8443/", "file:///etc/passwd", "https://2130706433/", "https://[::1]/", "https://0x7f.1/", ""] {
            assert!(public_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_article_loses_its_frame_and_a_list_keeps_its_rows() {
        let words = "The council agreed on Tuesday to close the old bridge for repairs until the end of March, and traffic will use the ring road. ".repeat(12);
        let article = format!("<html><head><title>Bridge closes | Daily</title></head><body><nav><a href='/sport'>Sport news</a></nav><article><h1>Bridge closes</h1><p>{words}</p><p>{words}</p>\
            <p>Read <a href='/plan'>the whole plan</a>.</p></article><footer>Cookies and imprint</footer></body></html>");
        let p = from_html(&article, &at("https://daily.example.com/news/1"));
        assert!(p.title.contains("Bridge closes") && p.text.contains("ring road") && !p.text.contains("imprint") && !p.text.contains("Sport"), "{p:?}");
        assert!(p.links.contains(&("the whole plan".into(), "https://daily.example.com/plan".into())));
        let rows: String = (0..80).map(|n| format!("<li><a href='/v{n}'>core {n}.0.1</a> released on day {n}</li>")).collect();
        let list = from_html(&format!("<html><body><header>Menu</header><main><p>All releases of the project, newest first, with the day they came out.</p><ul>{rows}</ul></main></body></html>"), &at("https://x.example.com/release/"));
        assert!(list.text.contains("core 0.0.1") && list.text.contains("core 79.0.1"), "{}", list.text);
        assert!(!list.text.contains("](") && list.links.len() == 80);
    }

    #[test]
    fn markdown_is_cleaned() {
        assert_eq!(clean("See ![logo](a.png)[the \\[new\\] plan](https://x.com/a_(b) \"t\") v2\\.1\n\n\n\nand \\- more"), "See the [new] plan v2.1\n\nand - more");
    }

    #[test]
    fn the_passages_that_answer_are_picked() {
        let filler = |n: usize| format!("Paragraph {n} talks about gardens, weather and the long history of the old town in general terms. ").repeat(4);
        let mut parts: Vec<String> = (0..60).map(filler).collect();
        parts[0] = "This page is the manual of the pump.".into();
        parts[41] = "## Warranty\nThe pump has a warranty of 36 months from the day of purchase.".into();
        let text = parts.join("\n\n");
        let found = passages(&text, "how long is the warranty of the pump?", 300);
        assert!(found.starts_with("This page is the manual") && found.contains("36 months") && found.contains('…'), "{found}");
        assert!(estimate_tokens(&found) <= 330, "{}", estimate_tokens(&found));
        assert_eq!(passages("short text", "x", 300), "short text");
        assert!(passages(&text, "zebra", 300).starts_with("This page is the manual"));
    }

    #[test]
    fn links_are_found_by_their_words_and_their_address() {
        let page = Page { links: vec![("Home page".into(), "https://x.com/".into()), ("Read more".into(), "https://x.com/pricing/teams".into()), ("Imprint".into(), "https://x.com/i".into())], ..Page::default() };
        assert_eq!(fitting_links(&page, "what is the pricing for teams", 5), vec![2]);
    }

    #[test]
    fn an_excerpt_does_not_start_with_a_menu() {
        let menu = ["English", "Deutsch", "Français", "Italiano", "Polski", "Svenska"].join("\n");
        let filler = "This sentence is about nothing of interest to anybody, and there are many of its kind on this page. ".repeat(60);
        let text = format!("{menu}\n\n\n{}\n\n{filler}\n\nThe rent in Pune rose by a tenth, and the city says that it will rise again.", "The city council has met. ".repeat(12));
        let cut = passages(&text, "rent in pune", 200);
        assert!(cut.contains("The city council has met") && cut.contains("The rent in Pune rose") && !cut.contains("Deutsch"), "{cut}");
    }

    #[test]
    fn a_link_needs_more_than_a_year_in_common_with_the_question() {
        let links = [("New Year Sale 2027", "https://a.com/sale"), ("Stellantis sells its battery plant", "https://a.com/x"), ("Battery", "https://a.com/y")];
        let page = Page { links: links.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(), ..Page::default() };
        assert_eq!(fitting_links(&page, "stellantis battery plant 2027", 6), [2]);
    }
}
