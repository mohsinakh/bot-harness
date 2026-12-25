//! For developing the interface in a browser: the same commands as the desktop window, on this computer only.
//! cargo run --example serve [folder] [port]

use std::sync::Arc;

use harness::api::App;
use harness::app::Harness;
use harness::home::Home;
use harness::net::Internet;
use serde_json::{json, Value};
use tiny_http::{Header, Method, Response, Server};

fn main() {
    let mut given = std::env::args().skip(1);
    let home = given.next().filter(|p| !p.is_empty()).map_or_else(Home::usual, Home::at);
    let port: u16 = given.next().and_then(|p| p.parse().ok()).unwrap_or(8790);
    let open = |url: &str| std::process::Command::new("open").arg(url).spawn().map(|_| ()).map_err(|e| e.to_string());
    let app = App::new(Harness::with(home, Arc::new(Internet::default()), chrono::Local::now, std::thread::sleep, open));
    app.start();
    let ui = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../ui");
    let server = Arc::new(Server::http(("127.0.0.1", port)).expect("the port is free"));
    println!("http://127.0.0.1:{port}  data: {}", app.harness().home.dir().display());
    let threads: Vec<_> = (0..8).map(|_| {
        let (server, app, ui) = (server.clone(), app.clone(), ui.clone());
        std::thread::Builder::new().stack_size(8 << 20).spawn(move || while let Ok(mut r) = server.recv() {
            let header = |r: &tiny_http::Request, n: &'static str| r.headers().iter().find(|h| h.field.equiv(n)).map(|h| h.value.to_string());
            let kind = |k: &str| Header::from_bytes("content-type", k).unwrap();
            let ours = header(&r, "Host").is_some_and(|h| h == format!("127.0.0.1:{port}") || h == format!("localhost:{port}"));
            let path = r.url().split('?').next().unwrap_or("/").to_string();
            let answer = if let Some(command) = path.strip_prefix("/api/").filter(|_| *r.method() == Method::Post) {
                if !ours || header(&r, "X-Harness").is_none() { // another site's page must not reach this
                    Response::from_string("{}").with_status_code(403)
                } else {
                    let mut body = String::new();
                    let _ = r.as_reader().read_to_string(&mut body);
                    let out = app.call(command, serde_json::from_str(&body).unwrap_or(Value::Null));
                    Response::from_string(match out { Ok(v) => json!({"ok": v}), Err(e) => json!({"error": e}) }.to_string()).with_header(kind("application/json"))
                }
            } else {
                let name = if path == "/" { "index.html" } else { path.trim_start_matches('/') };
                match std::fs::read(ui.join(name)).ok().filter(|_| ours && !name.contains("..")) {
                    Some(bytes) => Response::from_data(bytes).with_header(kind(match name.rsplit('.').next() { Some("js") => "text/javascript", Some("css") => "text/css", Some("svg") => "image/svg+xml", Some("png") => "image/png", _ => "text/html; charset=utf-8" })),
                    None => Response::from_string("not here").with_status_code(404),
                }
            };
            let _ = r.respond(answer);
        }).unwrap()
    }).collect();
    threads.into_iter().for_each(|t| t.join().unwrap());
}
