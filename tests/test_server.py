"""The HTTP API with stand-ins for the builder, the LLM, Laya and the scripts."""
import os
import tempfile

os.environ.setdefault("HARNESS_DATA_DIR", tempfile.mkdtemp())

import threading
import time

import pytest
from fastapi.testclient import TestClient

from harness import config, events, store
from harness.builder import SECRET_PLACEHOLDER
from harness.engine import Engine
from harness.models import Bot, Plan, RouterSpec, ScriptResult
from harness.scheduler import Scheduler
from harness.server import create_app
from harness.testing import FakeLLM, FakeRouter

PORT = 8765
PLAN = Plan.model_validate({
    "summary": "Checks mail.",
    "needs": [{"key": "GMAIL_APP_PASSWORD", "kind": "secret", "label": "App password"},
              {"key": "tone", "kind": "setting", "label": "Tone"}],
    "actions": [{"name": "check_mail", "description": "check mail",
                 "args": [{"name": "limit", "type": "integer", "description": "how many", "required": True}],
                 "steps": [{"kind": "script", "file": "fetch_mail.py", "purpose": "new mail"}]}]})
SECRET = "sk-proj-" + "a1B2c3D4e5F6" * 4  # made up


class Builder:
    """Records the calls. `gate` holds a call open, `fail` makes it raise."""

    def __init__(self):
        self.calls, self.gate, self.fail = [], None, False

    def _call(self, name, *rest):
        self.calls.append((name, *rest))
        if self.gate:
            self.gate.wait(5)
        if self.fail:
            raise RuntimeError("boom")

    def start(self, bot):
        self._call("start")
        store.add_message(bot.id, "bot", "What should I do?")

    def on_message(self, bot, text):
        self._call("on_message", text)

    def warn_secret(self, bot):
        self._call("warn_secret")

    def confirm(self, bot, values, schedules):
        self._call("confirm", values, schedules)
        bot.status = "ready"
        store.save_bot(bot)

    def recheck_access(self, bot):
        self._call("recheck")

    def retry(self, bot):
        self._call("retry")


class Site:
    def __init__(self):
        self.builder, self.script_gate = Builder(), None
        llm = FakeLLM(run__chat="Hello!", run__answer="Two mails.")
        self.engine = Engine(llm, FakeRouter({"mail": "check_mail"}), run_script=self.script)
        self.app = create_app(self.engine, self.builder, Scheduler(self.engine), port=PORT)
        self.http = TestClient(self.app, base_url=f"http://127.0.0.1:{PORT}", headers={"X-Harness": "1"})

    def script(self, *_, **__):
        if self.script_gate:
            self.script_gate.wait(5)
        return ScriptResult(ok=True, data={"items": [{"id": "1", "subject": "Lunch?"}]})

    def bot(self, status="ready"):
        options = {"llm_answer": "anything else", "check_mail": "check mail"}
        return store.save_bot(Bot(id=events.new_id("bot"), name="Mail", status=status, plan=PLAN.model_copy(deep=True),
                                  router=RouterSpec(options=options))).id

    def wait(self, bot_id):
        end = time.time() + 5
        while self.app.state.workers.busy(bot_id):
            assert time.time() < end, "the worker did not finish"
            time.sleep(0.01)

    def settle(self, bot_id):
        self.wait(bot_id)
        return self.http.get(f"/api/bots/{bot_id}/messages").json()["messages"]


@pytest.fixture
def site(tmp_path, monkeypatch):
    web = tmp_path / "web"
    web.mkdir()
    (web / "index.html").write_text("<title>harness</title>")
    monkeypatch.setattr(config, "DATA_DIR", tmp_path / "data")
    monkeypatch.setattr(config, "KEYS_FILE", tmp_path / "keys.env")
    monkeypatch.setattr(config, "WEB_DIR", web)
    return Site()


# ---------- who may talk to it ----------
@pytest.mark.parametrize("host", ["evil.example", "127.0.0.1", "127.0.0.1:9999", "evil.example:8765", ""])
def test_other_host_names_are_refused(site, host):
    for path in ("/", "/api/bots"):
        assert site.http.get(path, headers={"Host": host}).status_code == 403
    assert site.http.get("/api/bots", headers={"Host": f"localhost:{PORT}"}).status_code == 200


def test_changes_need_the_header_and_there_are_no_cors_headers(site):
    bot_id = site.bot()
    plain = TestClient(site.app, base_url=f"http://127.0.0.1:{PORT}")
    for r in (plain.post("/api/bots", json={}), plain.delete(f"/api/bots/{bot_id}"),
              plain.options("/api/bots", headers={"Origin": "https://evil.example"})):
        assert r.status_code == 403 and "X-Harness" in r.json()["detail"]
    r = site.http.get("/api/bots", headers={"Origin": "https://evil.example"})
    assert not [h for h in r.headers if h.startswith("access-control")]


def test_web_app_and_headers(site):
    r = site.http.get("/")
    assert "harness" in r.text and r.headers["cache-control"] == "no-cache"
    assert "frame-ancestors 'none'" in r.headers["content-security-policy"]
    assert site.http.get("/api/status").headers["cache-control"] == "no-store"
    assert site.http.get("/docs").status_code == 404 and site.http.get("/..%2Fkeys.env").status_code == 404


def test_status(site):
    s = site.http.get("/api/status").json()
    assert s["llm"]["ok"] and s["laya"]["ok"] and s["keys_file"].endswith("keys.env")


# ---------- bots ----------
def test_create_starts_the_builder(site):
    r = site.http.post("/api/bots", json={"purpose": "Check my mail every morning please"})
    bot = r.json()
    assert r.status_code == 201 and bot["name"] == "Check my mail every morning" and bot["status"] == "scoping"
    assert [(m["role"], m["text"]) for m in site.settle(bot["id"])] == [
        ("user", "Check my mail every morning please"), ("bot", "What should I do?")]
    assert site.builder.calls == [("start",)]
    empty = site.http.post("/api/bots", json={"name": "Bob"}).json()
    assert empty["name"] == "Bob" and [m["role"] for m in site.settle(empty["id"])] == ["bot"]


def test_bot_view_lists_secrets_without_values(site):
    config.KEYS_FILE.write_text("GMAIL_APP_PASSWORD=abcd efgh ijkl mnop\n")
    bot_id = site.bot()
    r = site.http.get(f"/api/bots/{bot_id}")
    assert r.json()["secrets"] == {"GMAIL_APP_PASSWORD": True} and "abcd" not in r.text
    assert [b["id"] for b in site.http.get("/api/bots").json()["bots"]] == [bot_id]


def test_delete_moves_to_the_trash_after_the_running_job(site):
    bot_id, site.script_gate = site.bot(), threading.Event()
    for _ in range(3):
        site.http.post(f"/api/bots/{bot_id}/messages", json={"text": "mail 5"})
    assert site.http.delete(f"/api/bots/{bot_id}").json() == {"ok": True}
    assert site.http.get(f"/api/bots/{bot_id}").status_code == 404 and site.http.get("/api/bots").json() == {"bots": []}
    site.script_gate.set()
    site.wait(bot_id)
    [trashed] = (config.DATA_DIR / "trash").iterdir()
    assert (trashed / "bot.json").exists() and not store.bot_dir(bot_id).exists()


@pytest.mark.parametrize("bad", ["bot_0000000000", "nope", "..%2F..%2Fetc"])
def test_unknown_bots_are_404(site, bad):
    r = site.http.get(f"/api/bots/{bad}")
    assert r.status_code == 404 and r.json()["detail"]


# ---------- messages ----------
def test_a_message_is_stored_at_once_and_answered_later(site):
    bot_id, site.script_gate = site.bot(), threading.Event()
    r = site.http.post(f"/api/bots/{bot_id}/messages", json={"text": "mail 5"})
    assert r.status_code == 202 and r.json()["message"]["seq"] == 1
    site.http.post(f"/api/bots/{bot_id}/messages", json={"text": "hello"})
    now = site.http.get(f"/api/bots/{bot_id}/messages").json()
    assert now["busy"] and now["status"] == "ready" and [m["text"] for m in now["messages"]] == ["mail 5", "hello"]
    end = time.time() + 5
    while "fetch_mail.py" not in now["status_detail"] and time.time() < end:
        now = site.http.get(f"/api/bots/{bot_id}/messages").json()
    assert now["status_detail"] == site.http.get(f"/api/bots/{bot_id}").json()["status_detail"] == "Running check_mail: fetch_mail.py"
    assert store.load_bot(bot_id).status_detail == ""
    site.script_gate.set()
    rows = site.settle(bot_id)
    assert [m["text"] for m in rows] == ["mail 5", "hello", "Two mails.", "Hello!"]
    assert "hello" not in str(site.engine.llm.calls[0]["messages"])
    after = site.http.get(f"/api/bots/{bot_id}/messages?after=3").json()
    assert [m["seq"] for m in after["messages"]] == [4] and not after["busy"] and after["status_detail"] == ""


def test_messages_go_to_the_builder_until_the_bot_is_ready(site):
    bot_id = site.bot("awaiting_confirm")
    site.http.post(f"/api/bots/{bot_id}/messages", json={"text": "make it hourly"})
    site.settle(bot_id)
    assert site.builder.calls == [("on_message", "make it hourly")]


@pytest.mark.parametrize("status,call", [("ready", ("warn_secret",)), ("scoping", ("on_message", SECRET))])
def test_a_pasted_secret_is_not_stored_or_sent(site, status, call):
    bot_id = site.bot(status)
    r = site.http.post(f"/api/bots/{bot_id}/messages", json={"text": SECRET})
    assert r.json()["message"]["text"] == SECRET_PLACEHOLDER
    site.settle(bot_id)
    assert site.builder.calls == [call] and site.engine.llm.calls == []
    assert not [p for p in config.DATA_DIR.rglob("*") if p.is_file() and SECRET in p.read_text()]


def test_a_secret_in_the_create_dialog(site):
    bot = site.http.post("/api/bots", json={"purpose": f"use {SECRET} please"}).json()
    rows = site.settle(bot["id"])
    assert bot["purpose"] == "" and rows[0]["text"] == SECRET_PLACEHOLDER
    assert site.builder.calls == [("warn_secret",), ("start",)]


# ---------- set-up steps ----------
def test_confirm_runs_once_and_only_when_asked_for(site):
    bot_id, site.builder.gate = site.bot("awaiting_confirm"), threading.Event()
    body = {"values": {"tone": "friendly"}, "schedules": [{"action": "check_mail", "every_minutes": 5}]}
    assert [site.http.post(f"/api/bots/{bot_id}/confirm", json=body).status_code for _ in range(2)] == [202, 202]
    site.builder.gate.set()
    site.settle(bot_id)
    assert len(site.builder.calls) == 1 and site.builder.calls[0][1] == {"tone": "friendly"}
    assert site.builder.calls[0][2][0].every_minutes == 5
    assert site.http.post(f"/api/bots/{bot_id}/confirm", json=body).status_code == 409


def test_secrets_are_refused_in_confirm(site):
    bot_id = site.bot("awaiting_confirm")
    r = site.http.post(f"/api/bots/{bot_id}/confirm", json={"values": {"GMAIL_APP_PASSWORD": "abcd"}})
    assert r.status_code == 422 and site.builder.calls == []


@pytest.mark.parametrize("path,status", [("recheck", "awaiting_access"), ("retry", "failed")])
def test_recheck_and_retry(site, path, status):
    bot_id = site.bot(status)
    assert site.http.post(f"/api/bots/{bot_id}/{path}").status_code == 202
    site.settle(bot_id)
    assert site.builder.calls == [(path,)]
    assert site.http.post(f"/api/bots/{site.bot()}/{path}").status_code == 409


def test_a_crash_in_the_builder_ends_as_failed(site):
    bot_id, site.builder.fail = site.bot("awaiting_access"), True
    site.http.post(f"/api/bots/{bot_id}/recheck")
    rows = site.settle(bot_id)
    bot = site.http.get(f"/api/bots/{bot_id}").json()
    assert bot["status"] == "failed" and "Retry" in bot["status_detail"] and rows[-1]["kind"] == "error"
    assert "boom" not in rows[-1]["text"] and events.read(bot_id=bot_id, kind="error")


# ---------- actions and schedules ----------
def test_run_button(site):
    bot_id = site.bot()
    url = f"/api/bots/{bot_id}/actions/check_mail/run"
    assert site.http.post(url, json={"args": {"limit": 3}}).status_code == 202
    [m] = site.settle(bot_id)
    assert m["kind"] == "run" and "Lunch?" in m["text"] and m["data"]["trigger"] == "button" and m["data"]["route"] is None
    assert site.engine.llm.calls == []
    assert site.http.post(url, json={"args": {}}).status_code == 422
    assert site.http.post(url, json={"args": {"limit": "x"}}).json()["detail"] == "limit must be a whole number."
    assert site.http.post(url.replace("check_mail", "nope"), json={}).status_code == 404


def test_schedules_are_replaced_and_checked(site):
    bot_id = site.bot()
    url = f"/api/bots/{bot_id}/schedules"
    good = {"action": "check_mail", "daily_at": "08:00", "args": {"limit": 3}}
    assert site.http.post(url, json={"schedules": [good]}).json()["plan"]["schedules"][0]["daily_at"] == "08:00"
    for bad in ({**good, "args": {}}, {**good, "daily_at": "25:00"}, {**good, "every_minutes": 5}):
        r = site.http.post(url, json={"schedules": [bad]})
        assert r.status_code == 422 and isinstance(r.json()["detail"], str)
    assert store.load_bot(bot_id).plan.schedules[0].daily_at == "08:00"


def test_scripts_and_logs(site):
    bot_id = site.bot()
    (store.scripts_dir(bot_id) / "fetch_mail.py").write_text("def run(ctx, args, data): ...")
    assert site.http.get(f"/api/bots/{bot_id}/scripts").json()["files"] == {"fetch_mail.py": "def run(ctx, args, data): ..."}
    site.http.post(f"/api/bots/{bot_id}/messages", json={"text": "private words"})
    site.settle(bot_id)
    [e] = site.http.get("/api/logs", params={"bot_id": bot_id, "kind": "http"}).json()["events"]
    assert e["data"]["status"] == 202 and "private words" not in str(e)


def test_an_unexpected_error_is_clean_json(site, monkeypatch):
    monkeypatch.setattr(store, "list_bots", lambda: 1 / 0)
    r = site.http.get("/api/bots")
    assert r.status_code == 500 and "division" not in r.text and "log" in r.json()["detail"]


# ---------- restart ----------
def test_restart_recovery(site):
    building, ready, waiting = site.bot("verifying"), site.bot(), site.bot("awaiting_confirm")
    asked, unanswered = site.bot("scoping"), site.bot("scoping")
    store.add_message(ready, "user", "hi")
    store.add_message(asked, "bot", "Which folder?")
    store.add_message(unanswered, "user", "check my mail")
    with site.http:
        status = {b["id"]: b["status"] for b in site.http.get("/api/bots").json()["bots"]}
        assert status == {building: "failed", ready: "ready", waiting: "awaiting_confirm", asked: "scoping", unanswered: "failed"}
        assert "Retry" in store.messages(building)[-1].text and "send it again" in store.messages(ready)[-1].text
        assert site.http.post(f"/api/bots/{building}/retry").status_code == 202
    assert len(store.messages(waiting)) == 0 and len(store.messages(asked)) == 1


def test_schedules_run_on_the_worker_of_the_bot(site):
    bot_id = site.bot()
    good = {"action": "check_mail", "every_minutes": 5, "args": {"limit": 3}}
    site.http.post(f"/api/bots/{bot_id}/schedules", json={"schedules": [good]})
    with site.http:
        end = time.time() + 5
        while not store.messages(bot_id) and time.time() < end:
            time.sleep(0.01)
    [m] = site.settle(bot_id)
    assert m["data"]["trigger"] == "schedule"
