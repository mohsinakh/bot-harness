//! Starts scheduled actions. The runs themselves go through the bot's own queue.
//!
//! Last-run times are kept in data/bots/<id>/schedule.json, so a restart neither repeats nor loses a run. A job missed
//! while the computer was asleep or the app was closed runs once, because only the latest due time counts.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Datelike, Local, NaiveTime, TimeDelta, TimeZone};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::app::Harness;
use crate::engine::Trigger;
use crate::models::{Bot, RunResult, Schedule, Status};
use crate::results;
use crate::workers::Workers;

const TICK: Duration = Duration::from_secs(15);
/// Failures in a row before backing off and going quiet.
const QUIET_AFTER: u32 = 3;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Row {
    last: Option<DateTime<Local>>,
    fails: u32,
}
type Rows = BTreeMap<String, Row>;

fn key(s: &Schedule) -> String {
    let mut key = json!([s.action, s.daily_at, s.every_minutes, s.args]);
    if !s.on_days.is_empty() { // so the rows of older schedules stay valid
        key.as_array_mut().unwrap().push(json!(s.on_days));
    }
    key.to_string()
}

fn active(bot: &Bot) -> BTreeMap<String, Schedule> {
    let plan = bot.plan.as_ref().filter(|_| bot.status == Status::Ready);
    plan.iter().flat_map(|p| &p.schedules).filter(|s| s.enabled).map(|s| (key(s), s.clone())).collect()
}

pub fn is_due(s: &Schedule, last: Option<DateTime<Local>>, fails: u32, now: DateTime<Local>) -> bool {
    if let Some(at) = s.daily_at.as_deref().and_then(|t| NaiveTime::parse_from_str(t, "%H:%M").ok()) {
        let on = |day: chrono::NaiveDate| Local.from_local_datetime(&day.and_time(at)).earliest().unwrap_or(now); // local wall time
        let due = (0..=7).map(|n| now.date_naive() - TimeDelta::days(n)).filter(|d| s.runs_on(d.weekday())).map(on).find(|t| *t <= now);
        return last.zip(due).is_some_and(|(l, d)| l < d);
    }
    let Some(last) = last.filter(|l| *l <= now) else { return true }; // never ran, or the clock was set back
    let mut wait = TimeDelta::minutes(s.every_minutes.unwrap_or(1).max(1) as i64);
    if fails >= QUIET_AFTER {
        wait = wait.max((wait * 2i32.pow((fails - QUIET_AFTER + 1).min(10))).min(TimeDelta::days(1)));
    }
    now - last >= wait
}

/// When it runs next, for the interface.
pub fn next_run(s: &Schedule, last: Option<DateTime<Local>>, now: DateTime<Local>) -> Option<DateTime<Local>> {
    if let Some(at) = s.daily_at.as_deref().and_then(|t| NaiveTime::parse_from_str(t, "%H:%M").ok()) {
        let on = |day: chrono::NaiveDate| Local.from_local_datetime(&day.and_time(at)).earliest();
        return (0..=7).map(|n| now.date_naive() + TimeDelta::days(n)).filter(|d| s.runs_on(d.weekday())).filter_map(on).find(|t| *t > now);
    }
    Some(last? + TimeDelta::minutes(s.every_minutes? as i64)).map(|t| t.max(now))
}

#[derive(Clone)]
pub struct Scheduler {
    h: Harness,
    workers: Workers,
    /// Queued or running, so a slow job is never started twice.
    running: Arc<Mutex<HashSet<(String, String)>>>,
    files: Arc<Mutex<()>>,
}

impl Scheduler {
    pub fn new(h: Harness, workers: Workers) -> Scheduler {
        Scheduler { h, workers, running: Arc::default(), files: Arc::default() }
    }

    pub fn start(&self) {
        let me = self.clone();
        let _ = std::thread::Builder::new().name("scheduler".into()).spawn(move || loop {
            me.tick();
            std::thread::sleep(TICK);
        });
    }

    /// Starts everything that is due now.
    pub fn tick(&self) {
        let now = (self.h.clock)();
        for bot in self.h.home.list_bots().into_iter().map(|b| self.h.as_it_works(b)) {
            let wanted = active(&bot);
            let rows = {
                let _one = self.files.lock().unwrap_or_else(|e| e.into_inner());
                let saved = self.load(&bot.id);
                // A new daily job waits for its next time; a new interval job runs at once. Rows of removed or paused
                // schedules are dropped, so turning one back on does not "catch up" the pause.
                let rows: Rows = wanted.iter().map(|(k, s)| {
                    let fresh = Row { last: s.daily_at.is_some().then_some(now), fails: 0 };
                    (k.clone(), saved.get(k).cloned().unwrap_or(fresh))
                }).collect();
                if rows != saved {
                    self.save(&bot.id, &rows);
                }
                rows
            };
            for (k, s) in &wanted {
                let id = (bot.id.clone(), k.clone());
                if !is_due(s, rows[k].last, rows[k].fails, now) || !self.running.lock().unwrap().insert(id.clone()) {
                    continue;
                }
                self.h.home.log("schedule.tick", json!({"bot_id": bot.id, "action": s.action, "last": rows[k].last, "fails": rows[k].fails}));
                let me = self.clone();
                self.workers.submit(&bot.id, Box::new(move || {
                    me.run(&id.0, &id.1);
                    me.running.lock().unwrap().remove(&id);
                }));
            }
        }
    }

    fn run(&self, bot_id: &str, key: &str) {
        let Ok(bot) = self.h.home.load_bot(bot_id).map(|b| self.h.as_it_works(b)) else { return };
        let Some(s) = active(&bot).remove(key) else { return }; // paused or removed while it was waiting in the queue
        self.h.stop(bot_id, false);
        self.update(bot_id, key, |r| r.last = Some((self.h.clock)()));
        self.h.run_and_tell(&bot, &s.action, &s.args, Trigger::Schedule, |r| self.words(bot_id, key, &s, r));
    }

    /// What to post after a scheduled run, or None for silence.
    fn words(&self, bot_id: &str, key: &str, s: &Schedule, r: &RunResult) -> Option<String> {
        let fails = self.load(bot_id).get(key).map_or(0, |x| x.fails);
        self.update(bot_id, key, |x| x.fails = if r.ok { 0 } else { fails + 1 });
        if r.ok {
            let mut text = if results::did_something(&r.data) { format!("Scheduled run of {}:\n{}", s.action, self.h.in_words(r)) } else { String::new() };
            if fails >= QUIET_AFTER {
                text = format!("The scheduled run of {} works again.\n{text}", s.action).trim().to_string();
            }
            return (!text.is_empty()).then_some(text);
        }
        if fails + 1 > QUIET_AFTER {
            return None;
        }
        let mut text = format!("Scheduled run: {}", self.h.in_words(r));
        if fails + 1 == QUIET_AFTER {
            let how = if s.daily_at.is_some() { "keep trying at its usual times" } else { "now try less often" };
            text += &format!("\nThat is {QUIET_AFTER} failures in a row. I will {how} and stay quiet until it works again.");
        }
        Some(text)
    }

    /// For the interface: when each schedule of a bot runs next.
    pub fn next(&self, bot: &Bot) -> Vec<Option<DateTime<Local>>> {
        let (rows, now) = (self.load(&bot.id), (self.h.clock)());
        bot.plan.iter().flat_map(|p| &p.schedules).map(|s| if s.enabled && bot.status == Status::Ready { next_run(s, rows.get(&key(s)).and_then(|r| r.last), now) } else { None }).collect()
    }

    // ---------- saved rows ----------
    fn load(&self, bot_id: &str) -> Rows {
        self.h.home.bot_dir(bot_id).ok().and_then(|d| self.h.home.read_json(&d.join("schedule.json"))).unwrap_or_default()
    }
    fn save(&self, bot_id: &str, rows: &Rows) {
        if let Ok(dir) = self.h.home.bot_dir(bot_id) {
            let _ = self.h.home.write_json(&dir.join("schedule.json"), rows);
        }
    }
    fn update(&self, bot_id: &str, key: &str, change: impl FnOnce(&mut Row)) {
        let _one = self.files.lock().unwrap_or_else(|e| e.into_inner());
        let mut rows = self.load(bot_id);
        if let Some(r) = rows.get_mut(key) {
            change(r);
            self.save(bot_id, &rows);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_for_mondays_runs_on_mondays() {
        let at = |t: &str| Local.from_local_datetime(&chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M").unwrap()).unwrap();
        let of = |days: &[&str]| serde_json::from_value::<Schedule>(json!({"action": "a", "daily_at": "08:00", "on_days": days})).unwrap();
        let s = of(&["mon"]); // 4 January 2027 is a Monday
        assert_eq!(next_run(&s, None, at("2027-01-01 10:00")), Some(at("2027-01-04 08:00")));
        assert_eq!(next_run(&s, None, at("2027-01-04 08:00")), Some(at("2027-01-11 08:00")));
        assert!(!is_due(&s, Some(at("2026-12-28 08:01")), 0, at("2027-01-04 07:59")));
        assert!(is_due(&s, Some(at("2026-12-28 08:01")), 0, at("2027-01-04 08:00")));
        assert!(is_due(&s, Some(at("2026-12-28 08:01")), 0, at("2027-01-06 12:00"))); // the computer was off on Monday
        assert!(!is_due(&s, Some(at("2027-01-06 12:00")), 0, at("2027-01-10 12:00")));
        assert_eq!((s.longest_gap(), of(&["mon", "tue", "wed", "thu", "fri"]).longest_gap(), of(&[]).longest_gap()), (7, 3, 1));
        assert_eq!(key(&of(&[])), json!(["a", "08:00", null, {}]).to_string());
        assert!(of(&["monday"]).problem().is_some());
    }
}
