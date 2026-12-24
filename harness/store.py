"""Bots on disk, one folder each: data/bots/<id>/{bot.json, messages.jsonl, state.json, scripts/, laya/}."""
from __future__ import annotations

import json
import os
import re
import shutil
import tempfile
import threading
from pathlib import Path
from typing import Any

from . import config, keys
from .models import Bot, Message, now

_lock = threading.RLock()
_ID = re.compile(r"^bot_[a-f0-9]{10}$")


def _atomic(path: Path, text: str) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=".tmp")
    with os.fdopen(fd, "w", encoding="utf-8", errors="replace") as f:
        f.write(text)
    os.replace(tmp, path)


def bot_dir(bot_id: str) -> Path:
    if not _ID.match(bot_id):
        raise KeyError(bot_id)
    return config.DATA_DIR / "bots" / bot_id


def scripts_dir(bot_id: str) -> Path:
    p = bot_dir(bot_id) / "scripts"
    p.mkdir(parents=True, exist_ok=True)
    return p


def save_bot(bot: Bot) -> Bot:
    with _lock:
        bot.updated_at = now()
        _atomic(bot_dir(bot.id) / "bot.json", bot.model_dump_json(indent=2))
    return bot


def load_bot(bot_id: str) -> Bot:
    try:
        return Bot.model_validate_json((bot_dir(bot_id) / "bot.json").read_text(encoding="utf-8"))
    except FileNotFoundError:
        raise KeyError(bot_id) from None


def list_bots() -> list[Bot]:
    out = []
    for p in (config.DATA_DIR / "bots").glob("bot_*/bot.json"):
        out.append(Bot.model_validate_json(p.read_text(encoding="utf-8")))
    return sorted(out, key=lambda b: b.created_at)


def trash_bot(bot_id: str) -> Path:
    """Move, never delete, so a mistake can be undone."""
    with _lock:
        dest = config.DATA_DIR / "trash" / f"{bot_id}-{now().replace(':', '')}"
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.move(str(bot_dir(bot_id)), dest)
        return dest


def add_message(bot_id: str, role: str, text: str, kind: str = "text", **data: Any) -> Message:
    with _lock:
        path = bot_dir(bot_id) / "messages.jsonl"
        path.parent.mkdir(parents=True, exist_ok=True)
        seq = sum(1 for _ in open(path, encoding="utf-8")) + 1 if path.exists() else 1
        m = Message(seq=seq, role=role, kind=kind, text=text, data=data)
        with open(path, "a", encoding="utf-8", errors="replace") as f:
            f.write(keys.redact(m.model_dump_json()) + "\n")
        return m


def messages(bot_id: str, after: int = 0) -> list[Message]:
    path = bot_dir(bot_id) / "messages.jsonl"
    if not path.exists():
        return []
    rows = [Message.model_validate_json(l) for l in path.read_text(encoding="utf-8").splitlines() if l]
    return [m for m in rows if m.seq > after]


def get_state(bot_id: str) -> dict[str, Any]:
    """What scripts remember between runs (cursors, processed ids)."""
    p = bot_dir(bot_id) / "state.json"
    return json.loads(p.read_text(encoding="utf-8")) if p.exists() else {}


def commit_state(bot_id: str, patch: dict[str, Any]) -> None:
    """Called once per successful run, so a crash never skips an item. A None value removes the key."""
    if not patch:
        return
    with _lock:
        state = get_state(bot_id)
        for k, v in patch.items():
            state.pop(k, None) if v is None else state.__setitem__(k, v)
        _atomic(bot_dir(bot_id) / "state.json", json.dumps(state, indent=2, ensure_ascii=False))
