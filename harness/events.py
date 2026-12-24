"""The log of everything: one JSON line per event in data/logs/YYYY-MM-DD.jsonl.

log(kind, **data) picks up bot_id and run_id from the context set by scope(). Secrets are redacted.
"""
from __future__ import annotations

import contextlib
import contextvars
import json
import threading
import uuid
from datetime import datetime
from typing import Any, Iterator

from . import config, keys
from .models import now

_ctx: contextvars.ContextVar[dict] = contextvars.ContextVar("harness_scope", default={})
_lock = threading.Lock()


def new_id(prefix: str) -> str:
    return f"{prefix}_{uuid.uuid4().hex[:10]}"


@contextlib.contextmanager
def scope(**kv: Any) -> Iterator[None]:
    """with scope(bot_id=..., run_id=...): every log() inside carries them."""
    token = _ctx.set({**_ctx.get(), **{k: v for k, v in kv.items() if v is not None}})
    try:
        yield
    finally:
        _ctx.reset(token)


def current() -> dict:
    return dict(_ctx.get())


def log(kind: str, **data: Any) -> dict:
    """Kinds are dotted: llm.call, laya.route, laya.train, script.run, script.check, run.start,
    run.step, run.end, setup.<phase>, schedule.tick, http.request, error."""
    ids = current()
    event = {"id": uuid.uuid4().hex[:12], "ts": now(), "kind": kind,
             "bot_id": data.pop("bot_id", ids.get("bot_id")),
             "run_id": data.pop("run_id", ids.get("run_id")), "data": data}
    line = keys.redact(json.dumps(event, ensure_ascii=False, default=str))
    folder = config.DATA_DIR / "logs"
    with _lock:
        folder.mkdir(parents=True, exist_ok=True)
        with open(folder / f"{datetime.now():%Y-%m-%d}.jsonl", "a", encoding="utf-8", errors="replace") as f:
            f.write(line + "\n")
    return event


def read(bot_id: str | None = None, run_id: str | None = None, kind: str | None = None,
         limit: int = 200) -> list[dict]:
    """Newest first. kind matches a prefix, so 'llm' finds llm.call."""
    out: list[dict] = []
    for path in sorted((config.DATA_DIR / "logs").glob("*.jsonl"), reverse=True):
        for line in reversed(path.read_text(encoding="utf-8").splitlines()):
            try:
                e = json.loads(line)
            except ValueError:
                continue
            if bot_id and e.get("bot_id") != bot_id or run_id and e.get("run_id") != run_id:
                continue
            if kind and not e["kind"].startswith(kind):
                continue
            out.append(e)
            if len(out) >= limit:
                return out
    return out
