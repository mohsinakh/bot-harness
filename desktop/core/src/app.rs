//! Everything in one place: the folder, the network, the clock, and what is running.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Local, NaiveDate};

use crate::catalogue::Catalogue;
use crate::engine::Doing;
use crate::home::Home;
use crate::net::Net;
use crate::reader::Page;
use crate::router::Trained;
use crate::search::{Engine, Hit};

/// A handle; copies share everything.
#[derive(Clone)]
pub struct Harness(Arc<Inner>);

impl std::ops::Deref for Harness {
    type Target = Inner;
    fn deref(&self) -> &Inner {
        &self.0
    }
}

pub struct Inner {
    pub home: Home,
    pub net: Arc<dyn Net>,
    pub clock: Box<dyn Fn() -> DateTime<Local> + Send + Sync>,
    pub sleep: Box<dyn Fn(Duration) + Send + Sync>,
    pub routers: Mutex<HashMap<String, Arc<Trained>>>,
    /// Laya inside the app, once it was used, and the folder it was opened from.
    pub laya: Mutex<Option<(PathBuf, Arc<laya::Laya>)>>,
    catalogue: RwLock<Option<Arc<Catalogue>>>,
    /// Opens a web page in the user's browser.
    pub open: Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>,
    /// Held while a list on disk is read, changed and written back.
    pub lists: Mutex<()>,
    pub renewing: Mutex<()>,
    /// What each bot is busy with right now.
    pub doing: Mutex<HashMap<String, Doing>>,
    /// Why Jev or Laya did not answer the last time. Empty: it did, or was not asked yet.
    pub decider_trouble: Mutex<String>,
    /// What the actions of a bot remembered in its set-up test, by bot: (action, what it set). Nothing of it is ever saved.
    pub trial: Mutex<HashMap<String, Vec<(String, crate::results::Data)>>>,
    /// Pages and searches of the last minutes, so the same question does not go out twice.
    pub pages: Mutex<Vec<(Instant, String, Page)>>,
    pub searches: Mutex<Vec<(Instant, String, Vec<Hit>, &'static str)>>,
    /// Search services that had enough, and until when they are left alone.
    pub resting: Mutex<HashMap<Engine, Instant>>,
    /// A random name for this start of the app. One search service wants one, to see which questions belong together.
    pub search_session: String,
    /// Bots that the user told to stop.
    stopping: Mutex<HashSet<String>>,
}

impl Harness {
    pub fn new(home: Home, net: Arc<dyn Net>) -> Harness {
        Harness::with(home, net, Local::now, std::thread::sleep, |_| Err("This version of the app cannot open a browser.".into()))
    }
    /// The clock and the waiting are given from outside, so tests need not wait.
    pub fn with(home: Home, net: Arc<dyn Net>, clock: impl Fn() -> DateTime<Local> + Send + Sync + 'static, sleep: impl Fn(Duration) + Send + Sync + 'static,
        open: impl Fn(&str) -> Result<(), String> + Send + Sync + 'static) -> Harness {
        Harness(Arc::new(Inner { home, net, clock: Box::new(clock), sleep: Box::new(sleep), open: Box::new(open), routers: Mutex::default(), laya: Mutex::default(), catalogue: RwLock::default(),
            lists: Mutex::default(), renewing: Mutex::default(), doing: Mutex::default(), decider_trouble: Mutex::default(), stopping: Mutex::default(),
            trial: Mutex::default(), pages: Mutex::default(), searches: Mutex::default(), resting: Mutex::default(), search_session: crate::home::random_hex(12) }))
    }
    /// For parts that wait on their own thread.
    pub fn sleeper(&self) -> Box<dyn Fn(Duration) + Send + Sync> {
        let h = self.clone();
        Box::new(move |d| (h.sleep)(d))
    }
    pub fn today(&self) -> NaiveDate {
        (self.clock)().date_naive()
    }
    pub fn catalogue(&self) -> Arc<Catalogue> {
        if let Some(c) = self.catalogue.read().unwrap().as_ref() {
            return c.clone();
        }
        let loaded = Arc::new(Catalogue::load(&self.home));
        *self.catalogue.write().unwrap() = Some(loaded.clone());
        loaded
    }
    /// After a new list was downloaded.
    pub fn reload_catalogue(&self) {
        *self.catalogue.write().unwrap() = None;
    }
    /// The running job of this bot ends at its next step.
    pub fn stop(&self, bot_id: &str, yes: bool) {
        let mut all = self.stopping.lock().unwrap();
        if yes { all.insert(bot_id.into()); } else { all.remove(bot_id); }
    }
    pub fn stopped(&self, bot_id: &str) -> bool {
        self.stopping.lock().unwrap().contains(bot_id)
    }
}
