"""A stand-in for the harness server, to look at the web app without the other components.

    .venv/bin/python tests/web_mock.py            # http://127.0.0.1:8799, SPEED=3 makes the steps three times faster

It keeps everything in memory, calls no model and reads no key. Seeded bots: one ready with history, one failed,
one waiting for access, one with an empty chat. A new bot goes through every status. In the ready bot's chat:
"html", "long", "unsure", "offline", "error", "ask", "boiler" show special answers; anything with "mail" runs a script.
"""
from __future__ import annotations

import os
import queue
import sys
import threading
import time
import uuid
from datetime import datetime, timedelta, timezone
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))

import uvicorn
from fastapi import FastAPI, HTTPException, Request
from fastapi.responses import FileResponse, JSONResponse
from pydantic import BaseModel

from harness.models import Bot, Message, Plan, RouterSpec, Schedule

PORT = 8799
SPEED = float(os.environ.get("SPEED", "1"))
WEB = Path(__file__).resolve().parent.parent / "web"
KEYS_FILE = "/Users/someone/code/bot-harness/private/keys.env"
CSP = ("default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; img-src 'self' data:; "
       "form-action 'none'; base-uri 'none'; frame-ancestors 'none'")

HTML = ('<img src=x onerror="document.title=\'HACKED\'"> <script>document.title="HACKED"</script>\n\n'
        '**<b onmouseover=alert(1)>bold</b>** and `<script>alert(2)</script>` and [a link](https://evil.example/x) '
        'and [bad](javascript:alert(3))\n\n| <i>head</i> | b |\n|---|---|\n| <svg onload=alert(4)> | 2 |')
LONG = ("## Three mails need you\n\n1. **Asha Rao** asks whether the *March* invoice was paid. Reference `INV-2031`.\n"
        "   - Sent 08:12\n   - No attachment\n2. **Landlord**: the boiler check is on Tuesday.\n\n---\n\n"
        "| Sender | Subject | Waiting |\n|---|---|---|\n| Asha Rao | Invoice for March, second reminder | 3 days |\n| Tom | Lunch? | 1 hour |\n\n"
        "```python\nfor mail in items:\n    print(mail['subject'], 'a deliberately long line that has to scroll sideways inside its own box', mail['from'])\n```\n\n"
        + "This paragraph repeats so that the answer is much longer than the window. " * 25
        + "\n\nhttps://example.com/" + "averylongaddresswithoutanyspaces" * 8)


def make_plan(minutes: int = 15) -> Plan:
    return Plan.model_validate({
        "summary": "Checks your Gmail inbox and prepares draft replies for mails that need one. It never sends mail.",
        "needs": [
            {"key": "GMAIL_ADDRESS", "kind": "secret", "label": "Gmail address", "why": "To sign in to your mailbox."},
            {"key": "GMAIL_APP_PASSWORD", "kind": "secret", "label": "Gmail app password",
             "why": "Lets the script read mail and save drafts. Make one at myaccount.google.com/apppasswords."},
            {"key": "SLACK_TOKEN", "kind": "secret", "label": "Slack token", "why": "Only for notifications.", "required": False},
            {"key": "tone", "kind": "setting", "label": "Tone of the drafts", "why": "Used in every draft.", "value": "Short and friendly"},
            {"key": "max_mails", "kind": "setting", "label": "Mails per check", "why": "More mails cost more tokens.", "value": 20},
            {"key": "skip_newsletters", "kind": "setting", "label": "Skip newsletters", "value": True},
            {"key": "ignore", "kind": "setting", "label": "Senders to ignore", "value": ["noreply@github.com", "news@example.com"], "required": False},
            {"key": "notes_dir", "kind": "folder", "label": "Folder with background notes", "why": "Facts the drafts may use.",
             "access": "read", "value": "~/Documents/notes"},
        ],
        "hosts": ["slack.com"],
        "actions": [
            {"name": "check_mail", "description": "Look at new mail and write draft replies.",
             "args": [{"name": "limit", "type": "integer", "description": "How many mails to look at.", "default": 20},
                      {"name": "since", "type": "date", "description": "Only mails after this day."},
                      {"name": "sort", "description": "Which mails come first.", "enum": ["newest", "oldest"], "default": "newest"},
                      {"name": "only_unread", "type": "boolean", "description": "Leave out mails you have read.", "default": True}],
             "steps": [
                 {"kind": "script", "file": "fetch_mail.py", "purpose": "Read unread mails from the inbox.", "effect": "read"},
                 {"kind": "llm", "instructions": "Decide whether each mail needs a reply, and write one if it does.",
                  "output_fields": {"draft": "the reply", "subject": "the subject line"}},
                 {"kind": "script", "file": "create_drafts.py", "purpose": "Save each reply as a Gmail draft.", "effect": "write", "only_ok": True}]},
            {"name": "find_mail", "description": "Find mails about something.",
             "args": [{"name": "query", "description": "Words to look for.", "required": True}],
             "steps": [{"kind": "script", "file": "search_mail.py", "purpose": "Search the mailbox and return matches.", "effect": "read"}]}],
        "schedules": [{"action": "check_mail", "every_minutes": minutes, "args": {"limit": 20}},
                      {"action": "check_mail", "daily_at": "08:00", "enabled": False}],
        "assumptions": ["Only the inbox is read, not other labels.", "Drafts are written in the language of the mail."],
    })


SCRIPTS = {f: f'"""{f}: written by the LLM, checked before use."""\n\n\ndef run(ctx, args, data):\n'
              f'    items = ctx.gmail.fetch(unread=True, limit=args.get("limit", 20))  # <script>alert("source")</script>\n'
              f'    ctx.log(f"found {{len(items)}} mails")\n    return {{"items": items}}\n'
           for f in ("fetch_mail.py", "create_drafts.py", "search_mail.py")}


class MockBot:
    def __init__(self, name: str, purpose: str, bot_id: str | None = None, **fields):
        self.bot = Bot(id=bot_id or f"bot_{uuid.uuid4().hex[:10]}", name=name, purpose=purpose, **fields)
        self.messages: list[Message] = []
        self.have = {"GMAIL_ADDRESS": True, "GMAIL_APP_PASSWORD": False, "SLACK_TOKEN": False}
        self.scripts: dict[str, str] = {}
        self.failed_once = self.asked = False
        self.jobs: queue.Queue = queue.Queue()
        threading.Thread(target=self._work, daemon=True).start()

    # -- the worker, one job at a time like the real one
    def _work(self):
        while True:
            fn = self.jobs.get()
            try:
                fn()
            finally:
                self.jobs.task_done()

    @property
    def busy(self) -> bool:
        return self.jobs.unfinished_tasks > 0  # from the moment a job is queued until it is done

    def public(self) -> dict:
        names = [n.key for n in self.bot.plan.needs if n.kind == "secret"] if self.bot.plan else []
        return {**self.bot.model_dump(), "secrets": {n: self.have.get(n, False) for n in names}, "busy": self.busy}

    def say(self, text: str, kind="text", role="bot", ago=0, **data) -> Message:
        ts = (datetime.now(timezone.utc) - timedelta(minutes=ago)).isoformat(timespec="milliseconds")
        m = Message(seq=len(self.messages) + 1, ts=ts, role=role, kind=kind, text=text, data=data)
        self.messages.append(m)
        return m

    def set(self, status: str, detail: str = ""):
        self.bot.status, self.bot.status_detail = status, detail
        log("setup.status", self.bot.id, status=status, detail=detail)

    # -- setup
    def start(self):
        pause(1.5)
        if self.bot.purpose:
            self.propose()
        else:
            self.say("What should this bot do? One or two sentences are enough, for example what it should look at and what you want back.")

    def propose(self, minutes: int = 15):
        self.bot.status_detail = "Writing the plan."
        pause(2)
        self.bot.plan = make_plan(minutes)
        self.set("awaiting_confirm")
        self.say(self.bot.plan.summary, "plan", plan=self.bot.plan.model_dump(), secrets=self.public()["secrets"])

    def confirm(self, values: dict, schedules: list[Schedule] | None):
        for n in self.bot.plan.needs:
            if n.key in values:
                n.value = values[n.key]
        if schedules is not None:
            self.bot.plan.schedules = schedules
        self.build()

    def build(self):
        missing = [k for k in ("GMAIL_ADDRESS", "GMAIL_APP_PASSWORD") if not self.have[k]]
        if missing:
            self.set("awaiting_access", "One line in the keys file is still empty.")
            self.say("One value is missing: the Gmail app password.", missing=missing, keys_file=KEYS_FILE)
            return
        self.set("building", "Writing 3 scripts.")
        for f in SCRIPTS:
            self.say(f"Writing {f}", "progress", phase="building")
            pause(1)
            self.scripts[f] = SCRIPTS[f]
            self.bot.updated_at = datetime.now(timezone.utc).isoformat()
            self.say(f"{f} passed the check", "progress", phase="building", ok=True)
        self.set("verifying", "Running each script once without changing anything.")
        self.say("Running fetch_mail.py in the sandbox", "progress", phase="verifying")
        pause(1.5)
        if "fail" in self.bot.purpose.lower() and not self.failed_once:
            self.failed_once = True
            self.say("fetch_mail.py could not sign in", "progress", phase="verifying", ok=False)
            self.say("The check run failed three times: Gmail refused the sign-in.", "error", phase="verifying",
                     detail='Traceback (most recent call last):\n  File "fetch_mail.py", line 6, in run\nimaplib.error: [AUTHENTICATIONFAILED] Invalid credentials')
            self.set("failed", "Gmail refused the sign-in. Check the app password in the keys file, then retry.")
            return
        self.say("All scripts ran, 4 mails found", "progress", phase="verifying", ok=True)
        self.set("training", "Teaching Laya when to use which action.")
        self.say("Teaching Laya with 48 example messages", "progress", phase="training")
        pause(2)
        self.make_ready()
        self.say("Laya chose right in 11 of 12 test messages", "progress", phase="training", ok=True)
        self.say("The bot is ready. It checks your mail every 15 minutes, and you can ask it things here.")

    def make_ready(self):
        self.bot.router = RouterSpec(options={"check_mail": "Look at new mail", "find_mail": "Find mails", "llm_answer": "Anything else"},
                                     report={"method": "adapted head", "examples": 48, "test_size": 12, "zero_shot_accuracy": 0.67, "test_accuracy": 0.92,
                                             "auto_share": 0.83, "auto_accuracy": 1.0, "threshold": 0.71, "seconds": 6.4, "warnings": []})
        self.set("ready")

    # -- answering
    def answer(self, text: str):
        t = text.lower()
        pause(1.2)
        if self.bot.status != "ready":
            self.bot.purpose = self.bot.purpose or text
            return self.propose(30 if self.bot.plan else 15)
        if "html" in t:
            self.reply(HTML, "llm_answer", 0.97)
        elif "long" in t:
            self.reply(LONG, "check_mail", 0.96, scripts=["fetch_mail.py", "create_drafts.py"], calls=3)
        elif "unsure" in t:
            self.reply("I found two mails about the boiler.", "check_mail", 0.52, final="find_mail", scripts=["search_mail.py"], calls=3)
        elif "offline" in t:
            self.reply("I cannot reach the LLM, so I did not run anything.", "check_mail", 0.44, final="llm_answer", calls=0, decided_by="fallback")
        elif "error" in t:
            self.reply("fetch_mail.py stopped: Gmail did not answer within 60 seconds.", "check_mail", 0.95, scripts=["fetch_mail.py"], ok=False, calls=0)
        elif "ask" in t:
            self.reply("What should I look for?", "find_mail", 0.91, calls=1, pending={"action": "find_mail"})
        elif "boiler" in t:
            self.reply("Two mails are about the boiler.", "llm_answer", 0.61, final="find_mail", scripts=["search_mail.py"], decided_by="question")
        elif "mail" in t:
            self.reply("You have **4 new mails**. Two need a reply, and I saved a draft for each.", "check_mail", 0.97, scripts=["fetch_mail.py", "create_drafts.py"], calls=2)
        else:
            self.reply("That needs no script, so I answered it directly.", "llm_answer", 0.88)

    def reply(self, text, label=None, confidence=0.0, final=None, scripts=(), calls=1, ok=True, trigger="message", ago=0, decided_by=None, **data):
        run_id = f"run_{uuid.uuid4().hex[:10]}"
        final = final or label
        action = None if final == "llm_answer" else final
        rest = 1 - confidence
        route = label and {"label": label, "confidence": confidence, "route": "auto" if confidence >= 0.71 else "review", "source": "laya", "ms": 34.1,
                           "probabilities": {label: confidence, **{o: round(rest * w, 3) for o, w in
                                             zip([x for x in ("check_mail", "find_mail", "llm_answer") if x != label], (0.8, 0.2))}}}
        decided_by = decided_by or (route and ("laya" if route["route"] == "auto" else "llm"))
        tokens = {"prompt_tokens": 610 * calls, "completion_tokens": 120 * calls} if calls else {"prompt_tokens": None, "completion_tokens": None}
        runs = [{"file": f, "ok": ok or f != scripts[-1], "ms": 812.0} for f in scripts]
        if route:
            log("laya.route", self.bot.id, run_id, ago=ago, **{k: v for k, v in route.items()})
        log("run.start", self.bot.id, run_id, ago=ago, action=action, trigger=trigger, args={"limit": 20})
        for r in runs:
            log("script.run", self.bot.id, run_id, ago=ago, **r, **({} if r["ok"] else {"error": "TimeoutError: no answer within 60 seconds"}))
        for _ in range(calls):
            log("llm.call", self.bot.id, run_id, ago=ago, purpose="run.answer", model="gpt-oss:120b", ms=1050, tokens_in=610, tokens_out=120, messages=[{"role": "user", "content": HTML}], reply=text)
        log("run.end", self.bot.id, run_id, ago=ago, action=action, ok=ok, ms=5120)
        self.say(text, "text" if ok else "error", ago=ago, run_id=run_id, action=action, trigger=trigger, ok=ok, ms=5120, route=route or None,
                 final=final, decided_by=decided_by, scripts=runs, llm={"calls": calls, "ms": 1050 * calls, **tokens}, **data)

    def run(self, action: str, trigger: str):
        pause(1.5)
        file = "fetch_mail.py" if action == "check_mail" else "search_mail.py"
        self.reply("Found 4 mails, nothing new since the last run.", final=action, scripts=[file], calls=0, trigger=trigger)


def pause(seconds: float):
    time.sleep(seconds / SPEED)


EVENTS: list[dict] = []


def log(kind: str, bot_id: str | None = None, run_id: str | None = None, ago=0, **data):
    ts = (datetime.now(timezone.utc) - timedelta(minutes=ago)).isoformat(timespec="milliseconds")
    EVENTS.append({"id": uuid.uuid4().hex[:12], "ts": ts, "kind": kind, "bot_id": bot_id, "run_id": run_id, "data": data})


# ---------- seeded bots, with fixed ids so the page survives a restart of this server ----------
def seed() -> dict[str, MockBot]:
    ready = MockBot("Inbox drafts", "Look at my unread mail and write draft replies. Never send anything.", "bot_00000000aa", plan=make_plan())
    ready.have["GMAIL_APP_PASSWORD"] = True
    ready.scripts = dict(SCRIPTS)
    ready.say(ready.bot.plan.summary, "plan", ago=3000, plan=ready.bot.plan.model_dump())
    for i in range(9):
        ready.say(f"Setup step {i + 1} finished", "progress", ago=2995 - i, phase="building", ok=True)
    ready.make_ready()
    ready.say("The bot is ready.", ago=2980)
    ready.say("anything new in my mail?", role="user", ago=62)
    ready.reply("You have **4 new mails**. Two need a reply, and I saved a draft for each.", "check_mail", 0.97, scripts=["fetch_mail.py", "create_drafts.py"], calls=2, ago=61)
    ready.say("what can you do?", role="user", ago=50)
    ready.reply("I check your mail, write drafts and find mails. I never send anything.", "llm_answer", 0.93, ago=50)
    ready.reply("Nothing new since 09:45.", final="check_mail", scripts=["fetch_mail.py"], calls=0, trigger="schedule", ago=20)

    failed = MockBot("A bot with a really long name that somebody typed without thinking about the width of a narrow column", "Watch releases and fail once.",
                     "bot_00000000bb", plan=make_plan())
    failed.have["GMAIL_APP_PASSWORD"] = failed.failed_once = True
    failed.say(failed.bot.plan.summary, "plan", ago=300, plan=failed.bot.plan.model_dump())
    failed.say("fetch_mail.py could not sign in", "progress", ago=299, phase="verifying", ok=False)
    failed.set("failed", "Gmail refused the sign-in. Check the app password in the keys file, then retry.")

    access = MockBot("Waiting for keys", "Draft replies.", "bot_00000000cc", plan=make_plan())
    access.say(access.bot.plan.summary, "plan", ago=30, plan=access.bot.plan.model_dump())
    access.set("awaiting_access", "One line in the keys file is still empty.")
    access.say("One value is missing: the Gmail app password.", ago=29, missing=["GMAIL_APP_PASSWORD"], keys_file=KEYS_FILE)

    empty = MockBot("Empty", "", "bot_00000000dd")
    return {b.bot.id: b for b in (ready, failed, access, empty)}


BOTS = {} if os.environ.get("EMPTY") else seed()
app = FastAPI()


class NewBot(BaseModel):
    name: str = ""
    purpose: str = ""


class Text(BaseModel):
    text: str


class Confirm(BaseModel):
    values: dict = {}
    schedules: list[Schedule] | None = None


class Schedules(BaseModel):
    schedules: list[Schedule]


class Args(BaseModel):
    args: dict = {}


@app.middleware("http")
async def guard(request: Request, call_next):
    if request.headers.get("host") not in (f"127.0.0.1:{PORT}", f"localhost:{PORT}"):
        res = JSONResponse({"detail": "Unknown host."}, 403)
    elif request.method != "GET" and request.headers.get("x-harness") != "1":
        res = JSONResponse({"detail": "The X-Harness header is missing."}, 403)
    else:
        res = await call_next(request)
    res.headers.update({"Content-Security-Policy": CSP, "X-Content-Type-Options": "nosniff", "Referrer-Policy": "no-referrer",
                        "Cache-Control": "no-store" if request.url.path.startswith("/api") else "no-cache"})
    return res


def get(bot_id: str, *statuses: str) -> MockBot:
    if bot_id not in BOTS:
        raise HTTPException(404, "There is no such bot.")
    b = BOTS[bot_id]
    if statuses and b.bot.status not in statuses:
        raise HTTPException(409, f"This is not possible while the bot is in status {b.bot.status}.")
    return b


def accepted(b: MockBot, fn, **extra):
    b.jobs.put(fn)
    return JSONResponse({"ok": True, "busy": True, **extra}, 202)


@app.get("/api/status")
def status():
    key = not os.environ.get("NO_KEY")
    return {"llm": {"key_present": key, "ok": key, "model": "gpt-oss:120b", "detail": "" if key else "Fill in OLLAMA_API_KEY in the keys file."},
            "laya": {"ok": True, "loaded": time.time() - STARTED > 12 / SPEED, "device": "mps", "detail": "Loading the model."}, "keys_file": KEYS_FILE}


@app.get("/api/bots")
def bots():
    return {"bots": [b.public() for b in BOTS.values()]}


@app.post("/api/bots", status_code=201)
def create(body: NewBot):
    if body.name == "refuse":
        raise HTTPException(400, "This name cannot be used. Choose another one.")
    b = MockBot(body.name or "New bot", body.purpose)
    BOTS[b.bot.id] = b
    b.jobs.put(b.start)
    return b.public()


@app.get("/api/bots/{bot_id}")
def one(bot_id: str):
    return get(bot_id).public()


@app.delete("/api/bots/{bot_id}")
def delete(bot_id: str):
    get(bot_id)
    del BOTS[bot_id]
    return {"ok": True}


@app.get("/api/bots/{bot_id}/messages")
def messages(bot_id: str, after: int = 0):
    b = get(bot_id)
    return {"messages": [m.model_dump() for m in b.messages if m.seq > after], "busy": b.busy, "status": b.bot.status, "status_detail": b.bot.status_detail}


@app.post("/api/bots/{bot_id}/messages")
def post_message(bot_id: str, body: Text):
    b = get(bot_id)
    if body.text == "refuse":
        raise HTTPException(400, "The message was refused, to show how that looks.")
    m = b.say(body.text, role="user")
    return accepted(b, lambda: b.answer(body.text), message=m.model_dump())


@app.post("/api/bots/{bot_id}/confirm")
def confirm(bot_id: str, body: Confirm):
    b = get(bot_id, "awaiting_confirm")
    return accepted(b, lambda: b.confirm(body.values, body.schedules))


@app.post("/api/bots/{bot_id}/recheck")
def recheck(bot_id: str):
    b = get(bot_id, "awaiting_access")

    def job():
        pause(1)
        b.have["GMAIL_APP_PASSWORD"] = b.asked  # the first try finds the line still empty
        b.asked = True
        b.build()
    return accepted(b, job)


@app.post("/api/bots/{bot_id}/retry")
def retry(bot_id: str):
    b = get(bot_id, "failed")
    return accepted(b, b.build)


@app.post("/api/bots/{bot_id}/actions/{name}/run")
def run(bot_id: str, name: str, body: Args):
    b = get(bot_id, "ready")
    if body.args.get("limit") == 13:
        raise HTTPException(400, "limit cannot be 13, to show how a refusal looks.")
    return accepted(b, lambda: b.run(name, "button"))


@app.post("/api/bots/{bot_id}/schedules")
def schedules(bot_id: str, body: Schedules):
    b = get(bot_id)
    b.bot.plan.schedules = body.schedules
    return b.public()


@app.get("/api/bots/{bot_id}/scripts")
def scripts(bot_id: str):
    return {"files": get(bot_id).scripts}


@app.get("/api/logs")
def logs(bot_id: str | None = None, run_id: str | None = None, kind: str | None = None, limit: int = 200):
    out = [e for e in reversed(EVENTS) if (not bot_id or e["bot_id"] == bot_id) and (not run_id or e["run_id"] == run_id)
           and (not kind or e["kind"].startswith(kind))]
    return {"events": out[:limit]}


@app.get("/")
def index():
    return FileResponse(WEB / "index.html")


@app.get("/{name}")
def static(name: str):
    if name not in ("app.js", "style.css"):
        raise HTTPException(404, "Not found.")
    return FileResponse(WEB / name)


STARTED = time.time()
if __name__ == "__main__":
    uvicorn.run(app, host="127.0.0.1", port=PORT, log_level="warning")
