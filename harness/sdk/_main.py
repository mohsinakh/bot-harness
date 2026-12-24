"""The fixed entry point of the child process: python -I _main.py, inside sandbox-exec.

One JSON request comes in on stdin, one JSON result goes out on the original stdout. Before the script runs, stdout is
swapped, so its own prints land in the logs and can never corrupt the result.
"""
import importlib.util
import io
import json
import linecache
import os
import sys
import traceback
from datetime import date
from decimal import Decimal
from pathlib import Path

HERE = Path(__file__).resolve().parent
MAX_RESULT = 5_000_000


def _package():
    """Load this folder as a package by path. The rest of the harness is never importable here."""
    spec = importlib.util.spec_from_file_location("harness_sdk", HERE / "__init__.py", submodule_search_locations=[str(HERE)])
    module = importlib.util.module_from_spec(spec)
    sys.modules["harness_sdk"] = module
    spec.loader.exec_module(module)


class _PrintToLog(io.TextIOBase):
    def __init__(self, log):
        self._log, self._rest = log, ""

    def write(self, text):
        *lines, self._rest = (self._rest + text).split("\n")
        for line in lines:
            if line.strip():
                self._log(line)
        self._rest = self._rest[-10_000:]
        return len(text)


def execute(request: dict, **stand_ins) -> dict:
    """Run one script in this process. Tests call it directly, with stand-ins for the network."""
    from harness_sdk._ctx import Ctx
    from harness_sdk._errors import SdkError
    from harness_sdk._guard import script_builtins

    name, source = request["file"], request["source"]
    ctx = Ctx(request, **stand_ins)
    linecache.cache[name] = (len(source), None, source.splitlines(True), name)  # tracebacks can quote the line
    printed, sys.stdout = sys.stdout, _PrintToLog(ctx.log)
    out = {"ok": False, "data": {}, "error": None, "traceback": None}
    try:
        space = {"__name__": "script", "__builtins__": script_builtins()}
        exec(compile(source, name, "exec"), space)
        out["data"] = _clean(space["run"](ctx, request["args"], request["data"]), ctx.log)
        out["ok"] = True
    except BaseException as e:  # SystemExit and KeyboardInterrupt too: a script must not end the process quietly
        out["error"], out["traceback"] = _explain(e, name, isinstance(e, SdkError))
    finally:
        print()  # flush a last line without a newline
        sys.stdout = printed
        ctx._close()
    return {**out, "logs": ctx.logs, "state_patch": ctx.state._patch if out["ok"] else {}}


def _explain(e: BaseException, name: str, is_sdk: bool) -> tuple[str, str]:
    from harness_sdk._errors import ACCESS, NETWORK
    frames = [f for f in traceback.extract_tb(e.__traceback__) if f.filename == name]
    what = str(e) if is_sdk else f"{type(e).__name__}: {e}"
    cause = str(e.__cause__ or e.__context__)
    if not is_sdk and cause.startswith((ACCESS, NETWORK)):  # the script raised its own error on top: still say who can fix it
        what = f"{cause} ({what})"
    where = ""
    if frames:
        where = f" ({name} line {frames[-1].lineno}: {(frames[-1].line or '')[:160]})"
    elif isinstance(e, SyntaxError):
        where = f" ({name} line {e.lineno}: {(e.text or '').strip()[:160]})"
    lines = [f"{name} line {f.lineno}, in {f.name}:\n    {f.line}" for f in frames[-8:]]
    return what[:1500] + where, "\n".join(lines + [what[:3000]])


def _clean(result, log) -> dict:
    """The promise to the next step: a JSON-able dict whose items are dicts with unique string ids."""
    if not isinstance(result, dict):
        raise TypeError(f"run returned {type(result).__name__}; it must return a dict such as {{'items': [...]}}")
    result = json.loads(json.dumps(result, ensure_ascii=False, default=_plain), parse_constant=lambda _: None)  # no NaN
    if "items" in result:
        if not isinstance(result["items"], list):
            raise TypeError("'items' must be a list of dicts")
        seen: set[str] = set()
        for n, item in enumerate(result["items"]):
            if not isinstance(item, dict) or item.get("id") in (None, ""):
                raise TypeError(f"items[{n}] must be a dict with an 'id' that stays the same on every run")
            wanted = item["id"] = str(item["id"])
            k = 2
            while item["id"] in seen:
                item["id"], k = f"{wanted}#{k}", k + 1
            if item["id"] != wanted:
                log(f"two items share the id {wanted!r}; one became {item['id']!r}")
            seen.add(item["id"])
    return result


def _plain(value):
    if isinstance(value, date):  # datetime too
        return value.isoformat()
    if isinstance(value, (set, frozenset)):
        return sorted(value, key=str)
    if isinstance(value, Decimal):
        return float(value)
    raise TypeError(f"run returned a {type(value).__name__}, which is not plain data. Return text, numbers, lists and dicts.")


def main() -> None:
    request = json.load(sys.stdin.buffer)
    result_pipe = os.fdopen(os.dup(1), "wb")
    nothing = os.open(os.devnull, os.O_RDWR)
    os.dup2(nothing, 0)
    os.dup2(nothing, 1)
    try:
        os.listdir(request["canary"])  # the user's home folder: a working sandbox refuses this
    except PermissionError:
        _package()
        from harness_sdk._guard import limit_network, limit_process
        limit_process(request["timeout"])
        limit_network(request["hosts"] + (["imap.gmail.com"] if "GMAIL_APP_PASSWORD" in request["secrets"] else []))
        result = execute(request)
    else:
        result = {"ok": False, "error": "The sandbox is not active, so the script was not run."}
    raw = json.dumps(result, ensure_ascii=False).encode("utf-8", errors="replace")
    if len(raw) > MAX_RESULT:
        size = f"{len(raw) / 1e6:.1f} MB"
        raw = json.dumps({"ok": False, "error": f"The result is {size}, the limit is {MAX_RESULT // 1_000_000} MB. "
                                                "Return fewer items or shorter text."}).encode()
    with result_pipe:
        result_pipe.write(raw)
    os._exit(0)


if __name__ == "__main__":
    main()
