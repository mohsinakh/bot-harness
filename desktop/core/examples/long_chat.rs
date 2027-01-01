//! How long does a message wait for the chat itself to be read? A chat of 5,000 messages, read like one message and ten looks of the window do.
//!   cargo run --release --example long_chat
use std::time::Instant;

use harness::{home::Home, models::{Kind, Role}};
use serde_json::json;

fn main() {
    let dir = std::env::temp_dir().join(format!("harness-chat-{}", std::process::id()));
    let h = Home::at(&dir);
    std::fs::create_dir_all(h.bot_dir("bot_0000000001").unwrap()).unwrap();
    for n in 0..5000 {
        h.add_message("bot_0000000001", if n % 2 == 0 { Role::User } else { Role::Bot }, Kind::Text, &"some words of a chat ".repeat(40), json!({"looked": vec![json!({"text": "a page", "url": "https://example.com/a/b/c"}); 8]})).unwrap();
    }
    let started = Instant::now();
    for _ in 0..10 {
        assert_eq!(h.messages("bot_0000000001", 4999).len(), 1);
        assert_eq!(h.last_message("bot_0000000001").0, 5000);
    }
    println!("20 looks at a chat of 5,000 messages: {:.1} ms each", started.elapsed().as_secs_f64() * 50.0);
    let started = Instant::now();
    for _ in 0..20 {
        h.add_message("bot_0000000001", Role::User, Kind::Text, "one more", json!({})).unwrap();
    }
    println!("a new message: {:.1} ms", started.elapsed().as_secs_f64() * 50.0);
    let _ = std::fs::remove_dir_all(dir);
}
