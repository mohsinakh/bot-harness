"""Reads private/keys.env. Values never leave this module except to the caller that needs them."""
from __future__ import annotations

import os
import re
import stat

from . import config

_LINE = re.compile(r"^\s*(?:export\s+)?([A-Z][A-Z0-9_]*)\s*=\s*(.*?)\s*$")


def _read() -> dict[str, str]:
    try:
        text = config.KEYS_FILE.read_text(encoding="utf-8-sig")
    except FileNotFoundError:
        return {}
    out = {}
    for line in text.splitlines():
        m = _LINE.match(line)
        if m and not line.lstrip().startswith("#"):
            v = m.group(2)
            if len(v) >= 2 and v[0] == v[-1] and v[0] in "\"'":
                v = v[1:-1]
            out[m.group(1)] = v
    return out


def get(name: str) -> str | None:
    """Re-read every time, so a key pasted while the harness runs works at once."""
    return _read().get(name) or None


def present(names: list[str]) -> dict[str, bool]:
    values = _read()
    return {n: bool(values.get(n)) for n in names}


def ensure_lines(names_and_help: dict[str, str]) -> list[str]:
    """Add empty NAME= lines the user still has to fill in. Existing lines are never touched."""
    have = _read()
    missing = [n for n in names_and_help if n not in have]
    for n in missing:
        if not re.fullmatch(r"[A-Z][A-Z0-9_]*", n):
            raise ValueError(f"bad key name {n!r}")
    if missing:
        config.KEYS_FILE.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        fd = os.open(config.KEYS_FILE, os.O_RDWR | os.O_APPEND | os.O_CREAT, 0o600)
        with os.fdopen(fd, "a", encoding="utf-8") as f:
            for n in missing:
                f.write(f"\n# {' '.join(names_and_help[n].split())}\n{n}=\n")
        os.chmod(config.KEYS_FILE, stat.S_IRUSR | stat.S_IWUSR)
    return missing


def redact(text: str) -> str:
    """Replace every known secret value. The event log runs all output through this."""
    for name, value in _read().items():
        if len(value) >= 6 and "ADDRESS" not in name:
            text = text.replace(value, f"[{name}]")
            compact = value.replace(" ", "")  # Google shows app passwords in groups of four
            if compact != value:
                text = text.replace(compact, f"[{name}]")
    return text
