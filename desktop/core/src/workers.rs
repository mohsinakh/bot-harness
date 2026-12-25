//! One queue per bot and one thread at a time for it, so two things never happen to the same bot at once.

use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex, MutexGuard};

pub type Job = Box<dyn FnOnce() + Send>;

/// Scripts run on this thread too, and the interpreter wants room.
const STACK: usize = 8 << 20;

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Job>,
    /// A thread is taking jobs from this queue.
    alive: bool,
    running: bool,
}

#[derive(Default)]
struct Inner {
    queues: HashMap<String, Queue>,
    closed: HashSet<String>,
}

#[derive(Clone, Default)]
pub struct Workers(Arc<Mutex<Inner>>);

impl Workers {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn submit(&self, bot_id: &str, job: Job) {
        let mut all = self.lock();
        if !all.closed.contains(bot_id) {
            self.put(&mut all, bot_id, job);
        }
    }

    fn put(&self, all: &mut Inner, bot_id: &str, job: Job) {
        let queue = all.queues.entry(bot_id.into()).or_default();
        queue.waiting.push_back(job);
        if !queue.alive {
            queue.alive = true;
            let (me, id) = (self.clone(), bot_id.to_string());
            let _ = std::thread::Builder::new().name(format!("worker-{bot_id}")).stack_size(STACK).spawn(move || me.work(&id));
        }
    }

    fn work(&self, bot_id: &str) {
        loop {
            let job = {
                let mut all = self.lock();
                let Some(queue) = all.queues.get_mut(bot_id) else { return };
                let Some(job) = queue.waiting.pop_front() else {
                    all.queues.remove(bot_id);
                    return;
                };
                queue.running = true;
                job
            };
            let _ = catch_unwind(AssertUnwindSafe(job)); // the job reports its own trouble; the queue goes on in any case
            if let Some(q) = self.lock().queues.get_mut(bot_id) {
                q.running = false;
            }
        }
    }

    /// Something is running or waiting for this bot.
    pub fn busy(&self, bot_id: &str) -> bool {
        self.lock().queues.get(bot_id).is_some_and(|q| q.running || !q.waiting.is_empty())
    }
    pub fn any_busy(&self) -> bool {
        self.lock().queues.values().any(|q| q.running || !q.waiting.is_empty())
    }
    pub fn closed(&self, bot_id: &str) -> bool {
        self.lock().closed.contains(bot_id)
    }

    /// Drops what is waiting, lets the running job end, then runs `last`.
    pub fn close(&self, bot_id: &str, last: Job) {
        let mut all = self.lock();
        if let Some(q) = all.queues.get_mut(bot_id) {
            q.waiting.clear();
        }
        all.closed.insert(bot_id.into());
        self.put(&mut all, bot_id, last);
    }
}
