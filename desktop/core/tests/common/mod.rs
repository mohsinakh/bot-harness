//! Stand-ins, so no test touches the network, a real key or the user's data.
#![allow(dead_code)]

use std::sync::{Arc, Mutex};

use harness::home::Home;
use harness::net::{Failure, Net, Request, Response, Trouble};
use serde_json::Value;

type Answerer = Box<dyn Fn(&Request) -> Option<Response> + Send + Sync>;

/// Answers what the test told it to and remembers what was asked. Everything else is "not reachable".
#[derive(Default)]
pub struct Fake {
    answers: Mutex<Vec<Answerer>>,
    pub seen: Mutex<Vec<Request>>,
}

impl Fake {
    pub fn new() -> Arc<Fake> {
        Arc::default()
    }
    /// The one added last is asked first.
    pub fn on(self: &Arc<Self>, answer: impl Fn(&Request) -> Option<Response> + Send + Sync + 'static) -> Arc<Fake> {
        self.answers.lock().unwrap().insert(0, Box::new(answer));
        self.clone()
    }
    pub fn at(self: &Arc<Self>, start: &str, answer: Response) -> Arc<Fake> {
        let start = start.to_string();
        self.on(move |r| r.url.starts_with(&start).then(|| answer.clone()))
    }
    pub fn urls(&self) -> Vec<String> {
        self.seen.lock().unwrap().iter().map(|r| r.url.clone()).collect()
    }
    pub fn count(&self, start: &str) -> usize {
        self.urls().iter().filter(|u| u.starts_with(start)).count()
    }
}

impl Net for Fake {
    fn send(&self, r: &Request) -> Result<Response, Failure> {
        self.seen.lock().unwrap().push(r.clone());
        self.answers.lock().unwrap().iter().find_map(|a| a(r)).ok_or(Failure { kind: Trouble::Connect, detail: "not in this test".into() })
    }
}

pub fn reply(status: u16, body: &Value) -> Response {
    Response { status, headers: vec![("content-type".into(), "application/json".into())], body: body.to_string().into_bytes() }
}
pub fn text(status: u16, kind: &str, body: &str) -> Response {
    Response { status, headers: vec![("content-type".into(), kind.into())], body: body.as_bytes().to_vec() }
}
pub fn with(mut r: Response, name: &str, value: &str) -> Response {
    r.headers.push((name.into(), value.into()));
    r
}

/// An empty folder for one test.
pub fn home() -> Home {
    // Not the system's folder for temporary files: on Windows that is inside AppData, which no bot may use.
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("bot-harness-tests").join(harness::home::random_hex(8));
    std::fs::create_dir_all(&dir).unwrap();
    Home::at(dir)
}
