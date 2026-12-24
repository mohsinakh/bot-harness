"""Runs one bot script in a child process under sandbox-exec. run_script never raises and never runs unsandboxed."""
from __future__ import annotations

import contextlib
import ctypes
import fcntl
import json
import os
import signal
import subprocess
import threading
import time
from pathlib import Path
from typing import Any

from . import checker, config, events, keys, store
from .models import Bot, ScriptResult, ScriptStep
from .sdk._errors import ACCESS, NETWORK

SANDBOX = "/usr/bin/sandbox-exec"
SDK_DIR = Path(__file__).resolve().parent / "sdk"
_libc = ctypes.CDLL(None)
MAX_STDOUT = 6_000_000   # the child stops at 5 MB with a readable error; this is the backstop
MAX_STDERR = 20_000
MAX_MEMORY = 500_000_000   # a script normally needs 30 to 60 MB

# Nothing is allowed unless a line below allows it. Paths come in as -D parameters, so they need no escaping.
# The last matching rule wins: the harness is closed even inside an approved folder, then its few open parts follow.
_PROFILE = """(version 1)
(deny default)
(import "system.sb")
(allow process-exec (literal (param "PYTHON")) (subpath (param "BASE")))
(allow file-read-metadata)
(allow file-read-data (subpath (param "BASE")))
{folders}
(deny file-read-data file-write* (subpath (param "ROOT")) (subpath (param "DATA")))
(allow file-read-data (subpath (param "VENV")) (subpath (param "SDK")) (subpath (param "WORK")))
(allow file-write* (subpath (param "WORK")))
(allow network-outbound (literal "/private/var/run/mDNSResponder") (remote tcp "*:443") (remote tcp "*:993"))
(deny network-outbound (remote ip "localhost:*"))
"""


def run_script(bot: Bot, step: ScriptStep, args: dict, data: dict, dry_run: bool = False,
               timeout: float = config.SCRIPT_TIMEOUT_S, state: dict | None = None) -> ScriptResult:
    """state: what the script sees in ctx.state; None = the bot's saved state."""
    start = time.monotonic()
    try:
        result = _run(bot, step, args, data, dry_run, timeout, state)
    except Exception as e:  # a bug or a full disk must not take the harness down
        result = ScriptResult(ok=False, error=keys.redact(f"The harness could not run the script: {type(e).__name__}: {e}"))
    result.ms = round((time.monotonic() - start) * 1000, 1)
    with contextlib.suppress(OSError, ValueError):  # a full disk, or text that UTF-8 cannot hold
        events.log("script.run", bot_id=bot.id, file=step.file, effect=step.effect, dry_run=dry_run, ok=result.ok, ms=result.ms,
                   input={"args": args, "items": _count(data), "bytes": _size(data)},
                   output={"items": _count(result.data), "bytes": _size(result.data), "preview": _json(result.data)[:2000]},
                   state_keys=sorted(result.state_patch), logs=result.logs, error=result.error, traceback=result.traceback)
    return result


def error_kind(error: str | None) -> str:
    """Who can fix it: 'access' = the user, 'network' = time, 'script' = the script's author."""
    return "access" if (error or "").startswith(ACCESS) else "network" if (error or "").startswith(NETWORK) else "script"


def folder_problem(path: str | None) -> str | None:
    """None = a bot may be given this folder. Otherwise a sentence for the user."""
    if not path or not os.path.isabs(path) or not os.path.isdir(path):
        return f"The folder {path or '(empty)'} does not exist. Give the full path of an existing folder."
    real = _real(path)
    if _inside(_real(Path.home()), real) or _inside(real, "/System"):  # /System/Volumes/Data holds everything, home included
        return f"{path} is too broad: it holds your whole home folder. Choose a folder inside it."
    if any(_inside(real, closed) for closed in (_real(config.ROOT), _real(config.DATA_DIR))):
        return f"{path} belongs to the bot harness itself. Choose another folder."
    return None


# ---------- below: private
def _run(bot, step, args, data, dry_run, timeout, state) -> ScriptResult:
    if not os.access(SANDBOX, os.X_OK):
        return ScriptResult(ok=False, error=f"{SANDBOX} is missing on this Mac, so scripts are not run at all.")
    path = store.scripts_dir(bot.id) / step.file
    if not path.is_file():
        return ScriptResult(ok=False, error=f"The script {step.file} does not exist yet.")
    source = path.read_text(encoding="utf-8")
    problems = checker.check(source, step, bot.plan)
    if problems:
        return ScriptResult(ok=False, error=f"{step.file} did not pass the check: {problems[0]}", traceback="\n".join(problems))

    needs = bot.plan.needs if bot.plan else []
    folders = {n.key: {"path": n.value, "access": n.access} for n in needs if n.kind == "folder" and (n.value or n.required)}
    for f in folders.values():
        if problem := folder_problem(f["path"]):
            return ScriptResult(ok=False, error=ACCESS + problem)
        f["path"] = _real(f["path"])
    names = [n.key for n in needs if n.kind == "secret" and n.key not in config.LLM_KEY_NAMES]
    secrets = {n: keys.get(n) or "" for n in names}
    request = {
        "file": step.file, "source": source, "effect": step.effect, "args": args, "data": data, "dry_run": dry_run,
        "settings": {n.key: n.value for n in needs if n.kind == "setting"},
        "state": store.get_state(bot.id) if state is None else state,
        "secrets": secrets, "hosts": bot.plan.hosts if bot.plan else [], "folders": folders,
        "denied": [_real(config.ROOT), _real(config.DATA_DIR)], "canary": _real(Path.home()), "timeout": timeout,
    }
    work = store.bot_dir(bot.id) / "work"
    work.mkdir(parents=True, exist_ok=True)
    command = sandbox_command(work, folders) + [str(SDK_DIR / "_main.py")]
    code, out, err, stopped = _spawn(command, json.dumps(request, ensure_ascii=False, default=str).encode("utf-8", errors="replace"), work, timeout)
    if stopped:
        slow = "ctx.http.get(" in source and "longer than" in stopped
        return ScriptResult(ok=False, error=stopped + (" To fetch more than one URL use ctx.http.get_many(urls)." if slow else ""))
    try:
        result = json.loads(_redact(out.decode("utf-8", errors="replace"), secrets))
        return ScriptResult(**{k: result[k] for k in ("ok", "data", "error", "traceback", "logs", "state_patch") if result.get(k) is not None})
    except ValueError:
        tail = _redact(err.decode("utf-8", errors="replace"), secrets).strip()
        return ScriptResult(ok=False, error=f"The script process ended without a result (exit code {code}).", traceback=tail[-3000:] or None)


def sandbox_command(work: Path, folders: dict[str, dict]) -> list[str]:
    """Everything up to the file to run. Folders: {key: {"path", "access"}}, already checked with folder_problem."""
    python = Path(config.VENV_PYTHON)
    params = {"PYTHON": str(python), "BASE": _real(python.resolve().parent.parent), "VENV": _real(python.parent.parent),
              "SDK": _real(SDK_DIR), "ROOT": _real(config.ROOT), "DATA": _real(config.DATA_DIR), "WORK": _real(work)}
    rules = []
    for i, folder in enumerate(folders.values()):
        params[f"FOLDER{i}"] = _real(folder["path"])
        what = "file-read-data file-write*" if folder["access"] == "write" else "file-read-data"
        rules.append(f'(allow {what} (subpath (param "FOLDER{i}")))')
    defines = [part for k, v in params.items() for part in ("-D", f"{k}={v}")]
    return [SANDBOX, *defines, "-p", _PROFILE.format(folders="\n".join(rules)), str(python), "-I", "-B", "-X", "utf8"]


def _spawn(command: list[str], stdin: bytes, work: Path, timeout: float) -> tuple[int, bytes, bytes, str | None]:
    """Returns (exit code, stdout, stderr, why it was stopped or None)."""
    env = {"LANG": "en_US.UTF-8", "HOME": str(work), "TMPDIR": str(work)}
    if "TZ" in os.environ:
        env["TZ"] = os.environ["TZ"]
    p = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                         cwd=work, env=env, start_new_session=True)
    kept: dict[str, bytearray] = {"out": bytearray(), "err": bytearray()}
    too_big = threading.Event()

    def feed():
        try:
            with p.stdin:
                p.stdin.write(stdin)
        except OSError:
            pass  # it died before reading; the exit code tells

    def drain(stream, name, limit, kill):
        with stream:
            while chunk := stream.read1(65536):
                if len(kept[name]) < limit:
                    kept[name] += chunk
                elif kill:
                    too_big.set()
                    _kill(p)
                    return

    threads = [threading.Thread(target=feed, daemon=True),
               threading.Thread(target=drain, args=(p.stdout, "out", MAX_STDOUT, True), daemon=True),
               threading.Thread(target=drain, args=(p.stderr, "err", MAX_STDERR, False), daemon=True)]
    for t in threads:
        t.start()
    stopped = None
    deadline = time.monotonic() + timeout
    while p.poll() is None and not stopped:
        try:
            p.wait(0.1)
        except subprocess.TimeoutExpired:
            if time.monotonic() > deadline:
                stopped = f"The script ran longer than {timeout:g} seconds and was stopped. Do less per run."
            elif _memory(p.pid) > MAX_MEMORY:
                stopped = f"The script used more than {MAX_MEMORY // 1_000_000} MB of memory and was stopped. Handle fewer items at a time."
    if stopped:
        _kill(p)
        p.wait()
    for t in threads:
        t.join(5)
    if too_big.is_set():
        stopped = "The script produced too much output and was stopped. Return fewer items or shorter text."
    return p.returncode, bytes(kept["out"]), bytes(kept["err"]), stopped


def _memory(pid: int) -> int:
    """The process's memory as Activity Monitor counts it, compressed pages included. macOS has no working limit for it."""
    info = (ctypes.c_uint64 * 12)()  # struct rusage_info_v0: a 16-byte uuid, then 64-bit counters; [9] is ri_phys_footprint
    return info[9] if _libc.proc_pid_rusage(pid, 0, ctypes.byref(info)) == 0 else 0


def _kill(p: subprocess.Popen) -> None:
    try:
        os.killpg(p.pid, signal.SIGKILL)
    except (ProcessLookupError, PermissionError):
        p.kill()


def _redact(text: str, secrets: dict[str, str]) -> str:
    """The text is JSON, so also look for each secret the way JSON writes it."""
    for name, value in secrets.items():
        escaped = json.dumps(value, ensure_ascii=False)[1:-1]
        if len(value) >= 6 and escaped != value and "ADDRESS" not in name:
            text = text.replace(escaped, f"[{name}]")
    return keys.redact(text)


def _real(path: Any) -> str:
    """The one true path. realpath alone leaves aliases such as /System/Volumes/Data/Users/me and the wrong letter case."""
    try:
        fd = os.open(path, os.O_EVTONLY)
    except OSError:
        return os.path.realpath(path)
    try:
        return os.fsdecode(fcntl.fcntl(fd, fcntl.F_GETPATH, bytes(1024)).split(b"\0")[0])
    finally:
        os.close(fd)


def _inside(path: str, folder: str) -> bool:
    path, folder = path.casefold(), folder.casefold().rstrip("/")  # APFS ignores case
    return path == folder or path.startswith(folder + "/")


def _json(value: Any) -> str:
    return json.dumps(value, ensure_ascii=False, default=str)


def _size(value: Any) -> int:
    return len(_json(value))


def _count(data: dict) -> int | None:
    items = data.get("items") if isinstance(data, dict) else None
    return len(items) if isinstance(items, list) else None
