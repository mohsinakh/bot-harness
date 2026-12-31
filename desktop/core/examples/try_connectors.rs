//! Every shipped connector against its real website: cargo run --example try_connectors
use std::sync::Arc;
use std::time::Duration;

use harness::{app::Harness, home::Home, net::Internet};
use serde_json::{json, Map, Value};

fn main() {
    let h = Harness::new(Home::at(std::env::temp_dir().join("bot-harness-connectors")), Arc::new(Internet::default()));
    let calls: Vec<(&str, Value)> = vec![("hackernews.front_page", json!({"limit": 3})), ("hackernews.search", json!({"query": "rust", "days": 7, "limit": 3})), ("news.headlines", json!({"limit": 3})),
        ("news.search", json!({"query": "monsoon", "days": 3, "limit": 3})), ("weather.forecast", json!({"place": "Pune", "days": 2})), ("wikipedia.search", json!({"query": "Taj Mahal", "limit": 2})),
        ("wikipedia.search", json!({"query": "ताज महल", "language": "hi", "limit": 1})), ("exchange.rates", json!({"from": "USD", "to": "INR,EUR", "amount": 10})), ("github.search_repositories", json!({"query": "tauri", "limit": 2})),
        ("github.search_issues", json!({"query": "repo:tauri-apps/tauri is:issue tray", "limit": 2})), ("github.releases", json!({"repo": "tauri-apps/tauri", "limit": 2})),
        ("papers.search", json!({"query": "sodium-ion battery cathodes", "limit": 2})), ("stackexchange.search", json!({"query": "rust borrow checker mutable twice", "limit": 2})), ("crypto.prices", json!({"coins": "bitcoin, ETH", "currency": "inr"})),
        ("web.search", json!({"query": "tauri 2 release notes", "limit": 3})), ("web.read", json!({"url": "https://www.rust-lang.org/learn"})), ("web.feed", json!({"url": "https://blog.rust-lang.org", "limit": 2}))];
    let rows: Vec<_> = calls.into_iter().map(|(name, args)| {
        let h = h.clone();
        std::thread::Builder::new().stack_size(8 << 20).spawn(move || {
            let r = h.use_action(name, args.as_object().unwrap(), &Map::new(), Map::new(), false, Duration::from_secs(40));
            let items = r.data.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
            format!("{} {name}: {} items in {:.0} ms {}\n    {}", if r.ok && !items.is_empty() { "ok " } else { "BAD" }, items.len(), r.ms, r.error.unwrap_or_default(), harness::text::first(&items.first().cloned().unwrap_or_default().to_string(), 330))
        }).unwrap()
    }).collect();
    rows.into_iter().for_each(|r| println!("{}", r.join().unwrap()));
}
