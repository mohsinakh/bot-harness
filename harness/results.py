"""Turns run results into log previews, LLM input within a budget, and plain chat text. No LLM call here."""
from __future__ import annotations

import json
from typing import Any

from .llm import estimate_tokens, fit

LLM_CHARS = 24_000  # at most, whatever the provider allows: enough for some 20 mails, cheap enough for every answer
_CUTS = ((4000, 200), (1500, 100), (500, 50), (160, 30), (80, 10))  # (characters per text, entries per list)
_TITLE = ("title", "subject", "name", "text", "summary", "id")
_DETAIL = ("from", "sender", "author", "date", "published", "url", "link")


def cut(value: Any, chars: int, entries: int) -> Any:
    """The same shape with long texts and long lists shortened, each with a note saying how much is gone."""
    if isinstance(value, str) and len(value) > chars:
        return f"{value[:chars]}… ({len(value) - chars} more characters)"
    if isinstance(value, dict):
        return {str(k): cut(v, chars, entries) for k, v in value.items()}
    if isinstance(value, (list, tuple)):
        out = [cut(v, chars, entries) for v in value[:entries]]
        return out + [f"… {len(value) - entries} more not shown"] if len(value) > entries else out
    return value


def _json(value: Any) -> str:
    return json.dumps(value, ensure_ascii=False, default=str)


def for_llm(data: dict[str, Any], max_tokens: int) -> str:
    """JSON of at most LLM_CHARS and max_tokens. "</" is escaped, so a mail cannot close the tag the results are wrapped in."""
    for chars, entries in _CUTS:
        text = _json(cut(data, chars, entries)).replace("</", "<\\/")
        if len(text) <= LLM_CHARS and estimate_tokens(text) <= max_tokens:
            return text
    return fit(text[:LLM_CHARS], max_tokens)


def preview(value: Any, limit: int = 600) -> str:
    text = _json(cut(value, 200, 3))
    return text if len(text) <= limit else text[:limit] + "…"


def size(data: dict[str, Any]) -> dict[str, int]:
    return {"items": len(items(data)), "chars": len(_json(data))}


def items(data: dict[str, Any]) -> list:
    found = data.get("items")
    return found if isinstance(found, list) else []


def title(item: Any) -> str:
    if not isinstance(item, dict):
        return _short(item)
    return next((_short(item[k]) for k in _TITLE if item.get(k)), "(no title)")


def _short(value: Any, limit: int = 120) -> str:
    text = " ".join(str(value).split())
    return text if len(text) <= limit else text[:limit - 1] + "…"


def did_something(data: dict[str, Any]) -> bool:
    """False when a scheduled run has nothing worth a message. Items left out on purpose are not worth one."""
    if any(s.get("failed") for s in data.get("skipped") or []):
        return True
    if "items" in data:
        return bool(items(data))
    return any(v for k, v in data.items() if k != "skipped")


def render(data: dict[str, Any], limit: int = 10) -> str:
    """The results as plain text, for scheduled runs, button runs and when the LLM is not available."""
    lines = []
    found = items(data)
    for item in found[:limit]:
        detail = [_short(item[k], 80) for k in _DETAIL if item.get(k)] if isinstance(item, dict) else []
        lines.append(" — ".join(["• " + title(item), *detail[:2]]))
        written = item.get("llm") if isinstance(item, dict) else None
        for k, v in (written or {}).items():
            if k not in ("ok", "reason") and v:
                lines.append(f"   {k}: {_short(v, 400)}")
    if len(found) > limit:
        lines.append(f"… and {len(found) - limit} more")
    for k, v in data.items():
        if k not in ("items", "skipped") and v not in (None, "", [], {}):
            lines.append(f"{k}: {_short(v if isinstance(v, (str, int, float)) else _json(v), 400)}")
    left = data.get("skipped") or []
    if left:
        shown = "; ".join(f"{s['title']} ({s['reason'] or 'not needed'})" for s in left[:5])
        lines.append(f"Left out {len(left)}: {shown}{'; …' if len(left) > 5 else ''}")
    return "\n".join(lines) or "Nothing new."
