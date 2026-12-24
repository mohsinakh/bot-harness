"""Starts scheduled actions. One thread; the runs themselves go through `submit` (the bot's worker queue).

Last-run times are kept in data/bots/<id>/schedule.json, so a restart neither repeats nor loses a run. A job missed
during sleep or downtime runs once, because only the latest due time counts.
"""
from __future__ import annotations

import json
import threading
import traceback
from datetime import datetime, time, timedelta
from typing import Any, Callable

from . import events, results, store
from .models import Bot, RunResult, Schedule

TICK_S = 15
QUIET_AFTER = 3  # failures in a row before backing off and going quiet


def _key(s: Schedule) -> str:
    return json.dumps([s.action, s.every_minutes or s.daily_at, s.args], sort_keys=True)


def _active(bot: Bot) -> dict[str, Schedule]:
    return {_key(s): s for s in bot.plan.schedules if s.enabled} if bot.status == "ready" and bot.plan else {}


def is_due(s: Schedule, last: datetime | None, fails: int, now: datetime) -> bool:
    if s.daily_at:
        at = datetime.combine(now.date(), time.fromisoformat(s.daily_at))  # local wall time
        if at.astimezone() > now:
            at -= timedelta(days=1)
        return last is not None and last < at.astimezone()
    if last is None or last > now:  # never ran, or the clock was set back
        return True
    wait = timedelta(minutes=s.every_minutes)
    if fails >= QUIET_AFTER:
        wait = max(wait, min(wait * 2 ** min(fails - QUIET_AFTER + 1, 10), timedelta(days=1)))
    return now - last >= wait


class Scheduler:
    def __init__(self, engine, clock: Callable[[], datetime] = lambda: datetime.now().astimezone()):
        self.engine, self._clock = engine, clock
        self.submit: Callable[[str, Callable[[], None]], Any] = lambda bot_id, job: job()  # the server sets its queue
        self._lock = threading.RLock()
        self._running: set[tuple[str, str]] = set()  # queued or running, so a slow job is never started twice
        self._stop = threading.Event()

    def start(self) -> None:
        threading.Thread(target=self._loop, name="scheduler", daemon=True).start()

    def stop(self) -> None:
        self._stop.set()

    def _loop(self) -> None:
        while True:
            try:
                self.tick()
            except Exception as e:  # one bad bot file must not end all schedules
                events.log("error", where="scheduler", error=repr(e), traceback=traceback.format_exc())
            if self._stop.wait(TICK_S):
                return

    def tick(self) -> None:
        """Starts everything that is due now."""
        now = self._clock()
        for bot in store.list_bots():
            wanted = _active(bot)
            with self._lock:
                saved = self._load(bot.id)
                # A new daily job waits for its next time; a new interval job runs at once. Rows of removed or paused
                # schedules are dropped, so turning one back on does not "catch up" the pause.
                rows = {k: saved.get(k) or {"last": now.isoformat() if s.daily_at else None, "fails": 0}
                        for k, s in wanted.items()}
                if rows != saved:
                    self._save(bot.id, rows)
            for k, s in wanted.items():
                last = rows[k]["last"] and datetime.fromisoformat(rows[k]["last"])
                with self._lock:
                    if (bot.id, k) in self._running or not is_due(s, last, rows[k]["fails"], now):
                        continue
                    self._running.add((bot.id, k))
                events.log("schedule.tick", bot_id=bot.id, action=s.action, last=rows[k]["last"], fails=rows[k]["fails"])
                self.submit(bot.id, lambda bot_id=bot.id, key=k: self._run(bot_id, key))

    def _run(self, bot_id: str, key: str) -> None:
        try:
            bot = store.load_bot(bot_id)
            schedule = _active(bot).get(key)
            if not schedule:  # paused or removed while it was waiting in the queue
                return
            self._update(bot_id, key, last=self._clock().isoformat())
            self.engine.run_and_tell(bot, schedule.action, schedule.args, "schedule",
                                     lambda result: self._words(bot_id, key, schedule, result))
        finally:
            with self._lock:
                self._running.discard((bot_id, key))

    def _words(self, bot_id: str, key: str, s: Schedule, result: RunResult) -> str | None:
        """What to post after a scheduled run, or None for silence."""
        fails = self._load(bot_id).get(key, {}).get("fails", 0)
        self._update(bot_id, key, fails=0 if result.ok else fails + 1)
        if result.ok:
            text = f"Scheduled run of {s.action}:\n{self.engine.plain(result)}" if results.did_something(result.data) else ""
            if fails >= QUIET_AFTER:
                text = f"The scheduled run of {s.action} works again.\n{text}".strip()
            return text or None
        if fails + 1 > QUIET_AFTER:
            return None
        text = f"Scheduled run: {self.engine.plain(result)}"
        if fails + 1 == QUIET_AFTER:
            how = "keep trying once a day" if s.daily_at else "now try less often"
            text += f"\nThat is {QUIET_AFTER} failures in a row. I will {how} and stay quiet until it works again."
        return text

    # ---------- saved rows ----------
    def _load(self, bot_id: str) -> dict[str, dict]:
        try:
            return json.loads((store.bot_dir(bot_id) / "schedule.json").read_text(encoding="utf-8"))
        except (FileNotFoundError, ValueError):
            return {}

    def _save(self, bot_id: str, rows: dict[str, dict]) -> None:
        store._atomic(store.bot_dir(bot_id) / "schedule.json", json.dumps(rows, indent=2))

    def _update(self, bot_id: str, key: str, **change: Any) -> None:
        with self._lock:
            rows = self._load(bot_id)
            if key in rows:
                rows[key].update(change)
                self._save(bot_id, rows)
