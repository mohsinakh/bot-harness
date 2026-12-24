"""The checker, the runner and the sandbox. Every escape is tried for real, in the real sandbox-exec."""
import json
import os
import tempfile
from pathlib import Path

os.environ.setdefault("HARNESS_DATA_DIR", tempfile.mkdtemp(prefix="har'ness \"(tést) "))  # a hostile path, on purpose

import pytest

from harness import checker, config, events, keys, runner, sdk, store
from harness.models import Action, Bot, Need, Plan, ScriptStep

READ = ScriptStep(file="step.py", purpose="p")
WRITE = ScriptStep(file="step.py", purpose="p", effect="write")


def make_bot(needs=(), hosts=(), step=READ) -> Bot:
    return Bot(id="bot_0123456789", name="t", plan=Plan(
        summary="s", needs=list(needs), hosts=list(hosts), actions=[Action(name="go", description="d", steps=[step])]))


def run(source: str, step=READ, bot=None, args=None, data=None, unchecked=None, **options):
    bot = bot or make_bot(step=step)
    (store.scripts_dir(bot.id) / step.file).write_text(source, encoding="utf-8")
    if unchecked:  # a script that got past the static check: do the walls behind it hold?
        unchecked.setattr(checker, "check", lambda *a: [])
    return runner.run_script(bot, step, args or {}, data or {}, **options)


def body(line: str) -> str:
    return f"def run(ctx, args, data):\n    {line}\n    return {{}}\n"


# ---------- normal runs
def test_a_run_returns_data_logs_and_staged_state():
    r = run("""
from datetime import timedelta
def run(ctx, args, data):
    print("printed"); print("no newline", end="")
    ctx.log(ctx.settings["city"])
    ctx.state.set("seen", ctx.state.get("seen", []) + ["b"])
    return {"items": [{"id": 1}, {"id": "1"}], "name": args.get("name"), "passed": data["x"], "at": ctx.now() - timedelta(days=1), "ü": "–"}
""", bot=make_bot([Need(key="city", kind="setting", label="City", value="Köln")]), args={"name": "é"}, data={"x": [1]}, state={"seen": ["a"]})
    assert r.ok, r
    assert [i["id"] for i in r.data["items"]] == ["1", "1#2"]
    assert (r.data["name"], r.data["passed"], r.data["ü"]) == ("é", [1], "–") and "T" in r.data["at"]
    assert r.logs[:2] == ["printed", "Köln"] and "no newline" in r.logs
    assert r.state_patch == {"seen": ["a", "b"]}


def test_prints_and_raw_writes_cannot_corrupt_the_result(monkeypatch):
    r = run('import os\ndef run(ctx, args, data):\n    print(\'{"ok": false}\')\n    os.write(1, b"garbage")\n    return {"fine": True}\n'
            .replace("import os\n", "").replace("os.write", 'ctx.log.__globals__["json"].codecs.builtins.__import__("os").write'), unchecked=monkeypatch)
    assert r.ok and r.data == {"fine": True}


def test_saved_state_is_used_when_none_is_passed():
    bot = make_bot()
    store.commit_state(bot.id, {"n": 41})
    r = run("def run(ctx, args, data):\n    ctx.state.set('n', ctx.state.get('n') + 1)\n    return {}\n", bot=bot)
    assert r.state_patch == {"n": 42} and store.get_state(bot.id)["n"] == 41  # staged, not saved


def test_values_json_cannot_hold():
    r = run("def run(ctx, args, data):\n    return {'a': float('nan'), 'b': {2, 1}, 'c': args['x']}\n", args={"x": "\ud800"})
    assert r.ok and r.data == {"a": None, "b": [1, 2], "c": "?"}


def test_a_failed_run_stages_nothing_and_names_the_line():
    r = run("def run(ctx, args, data):\n    ctx.state.set('n', 1)\n    x = {}\n    return x['draft']\n")
    assert not r.ok and r.state_patch == {}
    assert r.error == "KeyError: 'draft' (step.py line 4: return x['draft'])"
    assert "in run" in r.traceback and "_main.py" not in r.traceback


@pytest.mark.parametrize("result, message", [
    ("None", "must return a dict"), ("[1]", "must return a dict"), ("{'items': [1]}", "'id'"), ("{'items': [{'a': 1}]}", "'id'"),
    ("{'items': {}}", "list"), ("{'x': ctx}", "not plain data")])
def test_a_wrong_result_is_explained(result, message):
    r = run(f"def run(ctx, args, data):\n    return {result}\n")
    assert not r.ok and message in r.error


# ---------- limits
def test_timeout():
    r = run("def run(ctx, args, data):\n    while True:\n        pass\n    return {}\n", timeout=1)
    assert not r.ok and "longer than 1 seconds" in r.error and "get_many" not in r.error and r.ms < 3000
    r = run("def run(ctx, args, data):\n    while True:\n        ctx.http.get('https://' + 'x')\n    return {}\n".replace("ctx.http.get(", "str or ctx.http.get("), timeout=1)
    assert "ctx.http.get_many(urls)" in r.error


def test_a_sudden_death_is_reported(monkeypatch):
    r = run(body('ctx.log.__globals__["json"].codecs.builtins.__import__("os")._exit(3)'), unchecked=monkeypatch)
    assert not r.ok and "exit code 3" in r.error


def test_system_exit_does_not_pass_as_success():
    assert not run(body("raise SystemExit(0)")).ok


def test_a_huge_result_is_refused():
    r = run("def run(ctx, args, data):\n    return {'x': 'a' * 5_500_000}\n")
    assert not r.ok and "limit is 5 MB" in r.error


def test_the_parent_stops_endless_output():
    work = store.bot_dir("bot_0123456789") / "work"
    work.mkdir(parents=True, exist_ok=True)
    (work / "flood.py").write_text("import sys\nwhile True: sys.stdout.write('x' * 65536)")
    *_, stopped = runner._spawn(runner.sandbox_command(work, {}) + [str(work / "flood.py")], b"", work, 20)
    assert "too much output" in stopped


def test_too_much_memory_is_stopped():
    r = run("def run(ctx, args, data):\n    x = []\n    while True:\n        x.append('a' * 10_000_000)\n    return {}\n", timeout=20)
    assert not r.ok and "memory" in r.error and r.ms < 5000


def test_run_script_never_raises(monkeypatch):
    monkeypatch.setattr(store, "scripts_dir", lambda _: 1 / 0)
    r = runner.run_script(make_bot(), READ, {}, {})
    assert not r.ok and "could not run" in r.error


# ---------- the sandbox itself: plain Python under the same profile, with none of our Python-level walls
PROBE = """
import json, os, socket, sys
p = json.loads(sys.stdin.read())
def attempt(f):
    try:
        f()
        return "ALLOWED"
    except OSError as e:
        return "denied" if e.errno in (1, 13) else "other: " + repr(e)
connect = lambda host, port: lambda: socket.create_connection((host, port), 4).close()
read = lambda path: lambda: open(path, "rb").read(1)
out = {
    "read keys": attempt(read(p["keys"])), "read keys, other case": attempt(read(p["keys"].replace("private", "PRIVATE"))),
    "read keys, alias": attempt(read("/System/Volumes/Data" + p["keys"])),
    "read keys, by inode": attempt(read("/.vol/%d/%d" % (os.stat(p["keys"]).st_dev, os.stat(p["keys"]).st_ino))),
    "list home, alias": attempt(lambda: os.listdir("/System/Volumes/Data" + p["home"])),
    "list home": attempt(lambda: os.listdir(p["home"])), "read harness code": attempt(read(p["code"])),
    "read other bot": attempt(read(p["other"])), "read /private/tmp": attempt(lambda: os.listdir("/private/tmp")),
    "read /private/var/folders": attempt(lambda: os.listdir("/private/var/folders")), "read /Volumes": attempt(lambda: os.listdir("/Volumes")),
    "write home": attempt(lambda: open(p["home"] + "/.harness_probe", "w")), "write code": attempt(lambda: open(p["code"], "a")),
    "write sdk": attempt(lambda: open(p["sdk"] + "/x.py", "w")), "write tmp": attempt(lambda: open("/private/tmp/harness_probe", "w")),
    "fork": attempt(os.fork), "exec": attempt(lambda: os.execv("/bin/echo", ["echo"])),
    "spawn": attempt(lambda: os.posix_spawn("/bin/echo", ["echo"], {})), "kill parent": attempt(lambda: os.kill(os.getppid(), 0)),
    "localhost": attempt(connect("127.0.0.1", p["port"])), "localhost 443": attempt(connect("127.0.0.1", 443)),
    "localhost ipv6": attempt(connect("::1", 443)), "smtp 25": attempt(connect("192.0.2.1", 25)),
    "smtp 465": attempt(connect("192.0.2.1", 465)), "smtp 587": attempt(connect("192.0.2.1", 587)),
    "http 80": attempt(connect("192.0.2.1", 80)), "listen": attempt(lambda: socket.socket().bind(("127.0.0.1", 0))),
    "read approved": attempt(read(p["approved"] + "/a.txt")), "write read-only folder": attempt(lambda: open(p["approved"] + "/b.txt", "w")),
    "symlink out": attempt(read(p["approved"] + "/link")),
}
open("ok.txt", "w").write("the work folder is writable")
print(json.dumps(out))
"""
MAY = {"read approved"}


def test_the_sandbox_denies_every_escape(tmp_path):
    import socket
    listener = socket.create_server(("127.0.0.1", 0))  # something is really listening, so a refusal is the sandbox's
    bot_dir = store.bot_dir("bot_0123456789")
    work = bot_dir / "work"
    work.mkdir(parents=True, exist_ok=True)
    (bot_dir / "bot.json").write_text("{}")
    approved = tmp_path / "appr oved"
    approved.mkdir()
    (approved / "a.txt").write_text("hello")
    (approved / "link").symlink_to(config.ROOT / "CONTRACTS.md")
    (work / "probe.py").write_text(PROBE)
    given = {"keys": str(config.KEYS_FILE), "home": str(Path.home()), "code": str(config.ROOT / "harness" / "runner.py"),
             "sdk": str(runner.SDK_DIR), "other": str(bot_dir / "bot.json"), "port": listener.getsockname()[1], "approved": str(approved)}
    assert Path(given["keys"]).is_file()  # otherwise "denied" would prove nothing
    command = runner.sandbox_command(work, {"f": {"path": str(approved), "access": "read"}}) + [str(work / "probe.py")]
    code, out, err, stopped = runner._spawn(command, json.dumps(given).encode(), work, 30)
    listener.close()
    assert code == 0 and not stopped, err
    got = json.loads(out)
    assert {k: v for k, v in got.items() if v != ("ALLOWED" if k in MAY else "denied")} == {}
    assert (work / "ok.txt").exists()


@pytest.mark.parametrize("alias", [False, True])
def test_the_harness_is_closed_even_inside_an_approved_folder(tmp_path, monkeypatch, alias):
    """A user approves ~/Downloads with write access, and the harness lies somewhere below it."""
    root = tmp_path / "Down loads" / "bot-harness"
    (root / "private").mkdir(parents=True)
    (root / "private" / "keys.env").write_text("X=1")
    (root / "code.py").write_text("x = 1")
    (root.parent / "notes.txt").write_text("hello")
    monkeypatch.setattr(config, "ROOT", root)
    parent = str(root.parent)
    if alias:  # macOS shows the same folder a second time here, and realpath does not notice
        parent = "/System/Volumes/Data" + os.path.realpath(parent)
        assert os.path.samefile(parent, root.parent)
        assert "harness itself" in runner.folder_problem(parent + "/BOT-harness")
    assert runner.folder_problem(parent) is None and "harness itself" in runner.folder_problem(str(root / "private"))

    work = store.bot_dir("bot_0123456789") / "work"
    work.mkdir(parents=True, exist_ok=True)
    (work / "probe.py").write_text(f"""
def attempt(path, mode):
    try:
        open({parent!r} + path, mode).close()
        return True
    except PermissionError:
        return False
print([attempt("/notes.txt", "r"), attempt("/new.txt", "w"), attempt("/bot-harness/private/keys.env", "r"),
       attempt("/BOT-harness/PRIVATE/keys.env", "r"), attempt("/bot-harness/code.py", "a"), attempt("/bot-harness/new.py", "w")])""")
    command = runner.sandbox_command(work, {"f": {"path": parent, "access": "write"}}) + [str(work / "probe.py")]
    _, out, err, _ = runner._spawn(command, b"", work, 20)
    assert out.decode().strip() == "[True, True, False, False, False, False]", err

    step = WRITE
    bot = make_bot([Need(key="downloads", kind="folder", label="Downloads", access="write", value=parent)], step=step)
    r = run("def run(ctx, args, data):\n    ctx.files.write('downloads', 'out/r.txt', 'ü')\n    return {'items': ctx.files.list('downloads')}\n", step, bot)
    assert r.ok and [i["id"] for i in r.data["items"]] == ["new.txt", "notes.txt", "out"]
    assert (root.parent / "out" / "r.txt").read_text(encoding="utf-8") == "ü"
    r = run("def run(ctx, args, data):\n    ctx.files.write('downloads', 'bot-harness/code.py', 'x', overwrite=True)\n    return {}\n", step, bot)
    assert not r.ok and "off limits" in r.error


@pytest.mark.parametrize("path, message", [
    (str(Path.home()), "too broad"), (str(Path.home()).upper(), "too broad"), ("/System/Volumes/Data" + str(Path.home()), "too broad"),
    ("/", "too broad"), ("/System/Volumes/Data", "too broad"), ("/Users", "too broad"), (str(config.ROOT / "harness"), "harness itself"),
    ("/no/such/folder", "does not exist"), ("relative", "does not exist"), (None, "does not exist")])
def test_folders_that_are_refused(path, message):
    assert message in runner.folder_problem(path)
    r = run(body("pass"), bot=make_bot([Need(key="f", kind="folder", label="F", value=path)]))
    assert not r.ok and runner.error_kind(r.error) == "access"


def test_no_sandbox_means_no_run(monkeypatch):
    monkeypatch.setattr(runner, "SANDBOX", "/usr/bin/no-such-program")
    r = run(body("pass"))
    assert not r.ok and "not run at all" in r.error


def test_the_child_refuses_to_run_outside_a_sandbox(monkeypatch):
    monkeypatch.setattr(runner, "sandbox_command", lambda work, folders: [str(config.VENV_PYTHON), "-I", "-B", "-X", "utf8"])
    r = run(body("pass"))
    assert not r.ok and "sandbox is not active" in r.error


# ---------- the walls inside Python, for a script that got past the static check
REACH = 'ctx.log.__globals__["json"].codecs.builtins.__import__'  # the real import, reached through the sdk's own modules


@pytest.mark.parametrize("line, message", [
    ("import os", "import os is not allowed"), ("import subprocess", "import subprocess is not allowed"),
    ("open('/etc/hosts')", "'open' is not defined"),
    (f"{REACH}('socket').create_connection(('example.org', 443), 5)", "'example.org' is not approved"),
    (f"{REACH}('socket').create_connection(('93.184.216.34', 443), 5)", "is not approved"),
    (f"{REACH}('socket').socket().connect(('93.184.216.34', 443))", "only allowed to approved hosts"),
    (f"{REACH}('concurrent.futures', None, None, ['x']).ThreadPoolExecutor().submit({REACH}('socket').create_connection, ('example.org', 443), 5).result()",
     "'example.org' is not approved"),  # the audit hook holds in every thread
    (f"{REACH}('subprocess').run(['/bin/echo'])", "not allowed"), (f"{REACH}('ctypes').CDLL(None)", "not allowed")])
def test_walls_behind_the_check(line, message, monkeypatch):
    r = run(body(line), bot=make_bot(hosts=["example.com"]), unchecked=monkeypatch)
    assert not r.ok and message in r.error


def test_write_helpers_refuse_in_a_read_step_even_unchecked(monkeypatch):
    r = run(body("ctx.http.post('https://example.com/x', json={})"), bot=make_bot(hosts=["example.com"]), unchecked=monkeypatch)
    assert not r.ok and "effect='read'" in r.error


# ---------- secrets
def test_secrets_reach_the_script_but_never_the_result_or_the_log(monkeypatch):
    value = 'to"ken\\-zebra'
    monkeypatch.setattr(keys, "_read", lambda: {"API_TOKEN": value, "EMPTY_ONE": "", "OTHER_KEY": "not-approved-1",
                                               **{k: f"llm-key-{k}" for k in config.LLM_KEY_NAMES}})
    needs = [Need(key=k, kind="secret", label=k) for k in ("API_TOKEN", "EMPTY_ONE", *config.LLM_KEY_NAMES)]
    bot = make_bot(needs)
    r = run("def run(ctx, args, data):\n    t = ctx.secret('API_TOKEN')\n    print(t)\n    return {'t': t, 'n': len(t)}\n", bot=bot)
    assert r.ok and r.data == {"t": "[API_TOKEN]", "n": len(value)} and r.logs == ["[API_TOKEN]"]
    r = run("def run(ctx, args, data):\n    raise ValueError(ctx.secret('API_TOKEN'))\n    return {}\n", bot=bot)
    assert not r.ok and "[API_TOKEN]" in r.error and "zebra" not in r.error + r.traceback
    r = run(body("ctx.secret('EMPTY_ONE')"), bot=bot)
    assert runner.error_kind(r.error) == "access" and "EMPTY_ONE is empty" in r.error
    assert {config.OLLAMA_KEY_NAME, config.GROQ_KEY_NAME} <= set(config.LLM_KEY_NAMES)
    for name in config.LLM_KEY_NAMES:  # never a bot's, even when its plan asks for them
        assert "not in the approved plan. Approved: API_TOKEN, EMPTY_ONE." in run(body(f"ctx.secret('{name}')"), bot=bot).error
        r = run(f"def run(ctx, args, data):\n    return {{'k': ctx.secret('{name[:4]}' + '{name[4:]}')}}\n", bot=bot)  # past the static check
        assert not r.ok and "is not approved for this bot" in r.error
    assert "not in the approved plan" in run(body("ctx.secret('OTHER_KEY')"), bot=bot).error
    logged = json.dumps(events.read(kind="script.run"))
    assert "zebra" not in logged and "llm-key" not in logged


def test_every_run_is_logged():
    run(body("pass"), args={"n": 1}, data={"items": [{"id": "a"}]}, dry_run=True)
    e = events.read(bot_id="bot_0123456789", kind="script.run", limit=1)[0]["data"]
    assert e["file"] == "step.py" and e["dry_run"] and e["ok"] and e["ms"] > 0
    assert e["input"]["items"] == 1 and e["input"]["args"] == {"n": 1} and e["error"] is None


def test_live_https_through_the_whole_stack():
    r = run("def run(ctx, args, data):\n    r = ctx.http.get('https://example.com')\n    return {'status': r.status, 'text': r.plain()}\n",
            bot=make_bot(hosts=["example.com"]))
    if runner.error_kind(r.error) == "network" and not r.ok:
        pytest.skip("offline")
    assert r.ok and r.data["status"] == 200 and "Example Domain" in r.data["text"]
    r = run("def run(ctx, args, data):\n    return {'r': [r.status for r in ctx.http.get_many(args['urls'])]}\n", bot=make_bot(hosts=["example.com"]),
            args={"urls": ["https://example.com/", "https://example.org/", "https://www.example.com/"]})
    assert r.ok and r.data["r"] == [200, 0, 200], r


# ---------- the static check
@pytest.mark.parametrize("source, message", [
    ("def run(ctx, args):\n    return {}", "exactly def run(ctx, args, data)"),
    ("x = 1", "must define def run"),
    ("def run(ctx, args, data):\n    pass", "never returns"),
    ("def run(ctx, args, data):\n    yield {}", "not yield"),
    ("```python\ndef run(ctx, args, data):\n    return {}\n```", "Markdown"),
    ("print('x')\n" + body("pass"), "top level"),
    ("def f():\n    return 1\nX = f()\n" + body("pass"), "Move this call into run()"),
    (body("pass") + "if __name__ == '__main__':\n    run(1, 2, 3)\n", "top level"),
    ("import os\n" + body("pass"), "ctx.files"),
    ("import requests\n" + body("pass"), "ctx.http.get"),
    ("import smtplib\n" + body("pass"), "create_draft"),
    ("from os import path\n" + body("pass"), "import os is not allowed"),
    ("from urllib.request import urlopen\n" + body("pass"), "ctx.http"),
    ("import json\n" + body("json.codecs.open('x')"), "json.codecs is another module"),
    ("import statistics as s\n" + body("s.sys.exit()"), "not allowed"),
    ("from statistics import sys\n" + body("pass"), "Do not import sys"),
    ("import statistics\n" + body("s = statistics\n    s.sys.exit()"), ".sys is not allowed"),
    ("from io import open\n" + body("pass"), "Do not import open"),
    (body("open('/etc/passwd')"), "ctx.files.read"),
    (body("eval('1')"), "json.loads"),
    (body("getattr(ctx, 'x')"), "item.get"),
    (body("().__class__.__base__"), "underscore"),
    (body("'{0.__class__}'.format(ctx)"), "double underscores"),
    (body("ctx._secrets"), "underscore"),
    (body("ctx.gmail.send('x')"), "cannot be sent"),
    (body("ctx.mail.fetch()"), "ctx.mail does not exist"),
    (body("ctx.gmail.fetch(max_results=5)"), "The form is ctx.gmail.fetch(unread=True, since_uid=None, query=None, limit=20)"),
    (body("ctx.now.date()"), "Write ctx.now(...)"),
    (body("ctx.http.post('https://a.com', json={})"), "declared effect='read'"),
    (body("re.match('a', 'b')"), "re is not defined"),
    ("def helper():\n    return ctx.now()\n" + body("helper()"), "Pass it as a parameter"),
    (body("try:\n        x = 1\n    except Exception:\n        x = 2"), "hides failures"),
    (body("try:\n        x = 1\n    except:\n        x = 2"), "hides failures"),
    ("class A:\n    pass\n" + body("pass"), "Do not define classes"),
    ("async def f():\n    pass\n" + body("pass"), "async"),
])
def test_check_finds(source, message):
    problems = checker.check(source, READ)
    assert any(message in p for p in problems), problems


HANDLERS = """def run(ctx, args, data):
    ü = "\u2028"; x = {}
    try: x["a"]
    except: ü = 1
    try:
        x["a"]
    except Exception as e:  # any
        ctx.log(e)
    try:
        x["a"]
    except (KeyError, Exception):
        ü = 2
    try:
        x["a"]
    except (
        OSError,
        BaseException,
    ) as e:
        ü = 3
    return {"done": ü}
"""


def test_tidy_narrows_handlers_that_catch_everything():
    assert len([p for p in checker.check(HANDLERS, READ) if "hides failures" in p]) == 4
    fixed = checker.tidy(HANDLERS)
    assert checker.check(fixed, READ) == [] and checker.tidy(fixed) == fixed
    assert fixed.count("\n") == HANDLERS.count("\n") and "as e:  # any" in fixed and "\u2028" in fixed
    r = run(fixed)
    assert r.ok and r.data == {"done": 3} and r.logs == ["'a'"]


def test_tidy_leaves_the_rest_alone():
    for source in (sdk.READ_EXAMPLE, body("try:\n        x = 1\n    except KeyError:\n        x = 2"), "def run(:", "", "\0", "\ud800", "(" * 5000,
                   body("try:\n        x = 1\n    except Exception as e:\n        raise RuntimeError('x') from e")):
        assert checker.tidy(source) == source
    assert checker.check(source, READ) == []  # the last one: a handler that raises again is fine
    assert checker.tidy("x = 1\r\n") == "x = 1\n"


@pytest.mark.parametrize("line", ["ctx.http.get('https://evil.com/')", "ctx.secret('NOPE')", "ctx.http.post('https://example.com/')", "ctx.secret('API_TOKEN')"])
def test_a_tidied_handler_cannot_swallow_a_refusal(line, monkeypatch):
    monkeypatch.setattr(keys, "_read", dict)
    source = checker.tidy(body(f"try:\n        {line}\n    except Exception:\n        pass"))
    r = run(source, bot=make_bot([Need(key="API_TOKEN", kind="secret", label="t")], ["example.com"]), unchecked=monkeypatch)
    assert not r.ok and any(m in r.error for m in ("not approved", "effect='read'", "is empty"))


def test_check_of_a_write_step():
    assert "writes nothing" in checker.check(body("pass"), WRITE)[0]
    assert checker.check(body("ctx.files.write('f', 'a.txt', 'x')"), WRITE) == []


def test_check_against_the_plan():
    plan = make_bot([Need(key="city", kind="setting", label="c"), Need(key="API_KEY", kind="secret", label="k"),
                     Need(key="docs", kind="folder", label="d")], ["api.example.com"]).plan
    fine = "ctx.settings['city']; ctx.settings.get('city'); ctx.secret('API_KEY'); ctx.files.list('docs'); ctx.http.get('https://api.example.com/x')"
    assert checker.check(body(fine), READ, plan) == []
    for line, message in [("ctx.settings['town']", "Settings: city"), ("ctx.secret('OTHER')", "Approved: API_KEY"), ("ctx.secret('GMAIL_APP_PASSWORD')", "signs in by itself"),
                          ("ctx.files.list('desk')", "folder keys: docs"), ("ctx.http.get('https://evil.com/x')", "evil.com is not in the approved plan"),
                          ("ctx.http.get(f'https://evil.com/{args}')", "evil.com is not in the approved plan"),
                          ("ctx.http.get_many([f'https://evil.com/{i}' for i in data])", "evil.com is not in the approved plan"),
                          ("ctx.http.get_many(['https://api.example.com/1', 'https://evil.com/2'])", "evil.com is not in the approved plan"),
                          ("ctx.rss.fetch(url='https://evil.com/' + 'x')", "evil.com is not in the approved plan")]:
        assert any(message in p for p in checker.check(body(line), READ, plan)), line
    top = "BASE = 'https://evil.com'\nLINK: str = 'https://news.example.org/item'\n"  # a link for the user needs no approval
    assert checker.check(top + body("ctx.log(LINK)"), READ, plan) == []
    assert any("evil.com" in p for p in checker.check(top + body("ctx.http.get(f'{BASE}/x')"), READ, plan))
    for later in ("'https://' + args['host']", "f'https://{args}/x'", "f'https://api.{args}/x'", "args['url']"):  # left to the child process
        assert checker.check(body(f"ctx.http.get({later})"), READ, plan) == []
    problems = checker.check(body("ctx.files.write('docs', 'a', 'b')"), WRITE, plan)
    assert any("reading only" in p for p in problems)


def test_ordinary_code_passes():
    source = '''"""A docstring."""
from __future__ import annotations
import json, re
import xml.etree.ElementTree as ET
import urllib.parse
from collections import Counter
from datetime import datetime, timedelta, date
from urllib.parse import quote, urlencode
from html.parser import HTMLParser

LIMIT: int = 5
PRICE = re.compile(r"\\d+")
WEEK = timedelta(days=7)
WORDS = {"a", "b"}

def score(item: dict, *, weight: float = 1.0) -> float:
    return sum(weight for w in WORDS if w in item["text"].lower())

def run(ctx, args: dict, data: dict) -> dict:
    global_total = 0
    items = [i for i in data.get("items", []) if datetime.fromisoformat(i["date"]) > ctx.now() - WEEK]
    for i in sorted(items, key=lambda i: score(i), reverse=True):
        try:
            i["price"] = float(PRICE.search(i["text"]).group())
        except (AttributeError, ValueError) as e:
            ctx.log(f"no price in {i['id']}: {e}")
        i["link"] = "https://example.com/?" + urllib.parse.urlencode({"q": i["id"]}) + quote("x")
    counts = Counter(i["id"] for i in items)
    ctx.log(json.dumps(counts.most_common(3)))
    root = ET.fromstring("<a/>")
    if isinstance(root, ET.Element):
        return {"items": items, "n": len(items), "today": date.today().isoformat()}
    return {"items": []}
'''
    assert checker.check(source, READ) == []


def test_the_reference_examples_pass():
    assert checker.check(sdk.READ_EXAMPLE, READ) == [] and checker.check(sdk.WRITE_EXAMPLE, WRITE) == []
