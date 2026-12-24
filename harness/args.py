"""Fills an action's arguments from a message with plain rules. The LLM is asked only when these leave a gap."""
from __future__ import annotations

import re
from datetime import date, timedelta
from typing import Any

from .models import ArgSpec

_ISO = r"\b\d{4}-\d{2}-\d{2}\b"
_RANGE = r"\b(?:last|past|previous)\s+(\d{1,4})\s+days?\b"
_DATE = re.compile(rf"(?P<iso>{_ISO})|(?P<range>{_RANGE})|(?P<week>\b(?:last|past)\s+week\b)"
                   r"|\b(?P<word>today|yesterday|tomorrow)\b", re.I)
_TIME = re.compile(r"\b\d{1,2}:\d{2}\b")
_NUMBER = re.compile(r"(?<![\w.,-])#?(-?\d+(?:\.\d+)?)(?![\w-]|[.,:]\d)")
_QUOTED = re.compile(r"\"([^\"]+)\"|“([^”]+)”|(?<!\w)'([^']+)'(?!\w)")
_WORDS = {w: str(n) for n, w in enumerate(
    "two three four five six seven eight nine ten".split(), start=2)}  # not "one": "that one" is no number
_TRUE, _FALSE = {"true", "yes", "y", "on", "1"}, {"false", "no", "n", "off", "0"}


def coerce(spec: ArgSpec, value: Any, today: date) -> Any:
    """The value in the type the script expects, or ValueError in plain words."""
    text = str(value).strip()
    if not text:
        raise ValueError(f"{spec.name} is empty")
    if spec.enum:
        for option in spec.enum:
            if option.lower() == text.lower():
                return option
        raise ValueError(f"{spec.name} must be one of: {', '.join(spec.enum)}")
    try:
        if spec.type == "string":
            return text
        if spec.type == "boolean":
            if text.lower() in _TRUE | _FALSE:
                return text.lower() in _TRUE
            raise ValueError
        if spec.type == "date":
            found = _DATE.fullmatch(text)
            return _dates(found, today)[0].isoformat() if found else date.fromisoformat(text).isoformat()
        if isinstance(value, bool):
            raise ValueError
        number = float(text)
        if spec.type == "number":
            return number
        if number != int(number):
            raise ValueError
        return int(number)
    except (ValueError, OverflowError):
        what = {"integer": "a whole number", "number": "a number", "boolean": "yes or no",
                "date": "a date like 2026-01-31"}[spec.type]
        raise ValueError(f"{spec.name} must be {what}") from None


def _dates(m: re.Match, today: date) -> list[date]:
    """One day, or [first, last] for a range."""
    if m["iso"]:
        return [date.fromisoformat(m["iso"])]
    if m["range"]:
        return [today - timedelta(days=int(re.search(r"\d+", m["range"])[0])), today]
    if m["week"]:
        return [today - timedelta(days=7), today]
    return [today + timedelta(days={"today": 0, "yesterday": -1, "tomorrow": 1}[m["word"].lower()])]


def extract(specs: list[ArgSpec], text: str, today: date) -> dict[str, Any]:
    """Only what the text says without doubt. Two possible values for one argument means no value."""
    out: dict[str, Any] = {}

    for s in specs:
        if s.enum:
            hits = [o for o in s.enum if re.search(rf"(?<!\w){re.escape(o)}(?!\w)", text, re.I)]
            if len(hits) == 1:
                out[s.name] = hits[0]

    quoted = [next(g for g in m.groups() if g).strip() for m in _QUOTED.finditer(text)]
    strings = [s for s in specs if s.type == "string" and not s.enum]
    if len(quoted) == len(strings) or (quoted and len(strings) == 1):
        out.update({s.name: q for s, q in zip(strings, quoted) if q})
    text = _QUOTED.sub(" ", text)  # words inside quotes are a value, never a date or a number

    date_args = [s for s in specs if s.type == "date"]
    days: list[date] = []
    for m in _DATE.finditer(text) if date_args else ():
        try:
            days += _dates(m, today)
        except (ValueError, OverflowError):  # 2026-13-45
            pass
    if len(days) <= 2:
        out.update({s.name: d.isoformat() for s, d in zip(date_args, days)})

    numbers = [s for s in specs if s.type in ("integer", "number") and not s.enum]
    if numbers:
        rest = _TIME.sub(" ", _DATE.sub(" ", text) if date_args else re.sub(_ISO, " ", text))
        rest = re.sub(rf"\b({'|'.join(_WORDS)})\b", lambda m: _WORDS[m[0].lower()], rest, flags=re.I)
        found = _NUMBER.findall(rest)
        if len(found) == 1 and len(numbers) == 1:
            try:
                out[numbers[0].name] = coerce(numbers[0], found[0], today)
            except ValueError:
                pass
    return out


def complete(specs: list[ArgSpec], given: dict[str, Any], today: date) -> tuple[dict[str, Any], list[ArgSpec]]:
    """Coerced values plus defaults, and the required ones still missing. ValueError for a bad or unknown value."""
    unknown = set(given) - {s.name for s in specs}
    if unknown:
        raise ValueError(f"unknown argument: {', '.join(sorted(unknown))}")
    out: dict[str, Any] = {}
    for s in specs:
        value = given.get(s.name)
        if value is None or value == "":
            value = s.default
        if value is not None:
            out[s.name] = coerce(s, value, today)
    return out, [s for s in specs if s.required and s.name not in out]
