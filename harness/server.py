"""The local HTTP API and the web app. Only this Mac can reach it. Start with: python -m harness.server"""
from __future__ import annotations

import contextlib
import fcntl
import queue
import re
import socket
import sys
import threading
import time
import traceback
from datetime import date
from typing import Any, Callable

from fastapi import FastAPI, HTTPException, Query, Request
from fastapi.exceptions import RequestValidationError
from fastapi.responses import JSONResponse
from fastapi.staticfiles import StaticFiles
from pydantic import BaseModel, ConfigDict, Field

from . import args as arg_rules
from . import config, events, keys, store
from .builder import SECRET_PLACEHOLDER, looks_like_secret
from .models import Bot, Message, Plan, Schedule

_BUILDING = ("building", "verifying", "training")
_HEADERS = {
    "Content-Security-Policy": "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; "
                               "img-src 'self' data:; form-action 'none'; base-uri 'none'; frame-ancestors 'none'",
    "X-Content-Type-Options": "nosniff",
    "Referrer-Policy": "no-referrer",
}


class _Body(BaseModel):
    model_config = ConfigDict(extra="forbid")


class NewBot(_Body):
    name: str = Field(default="", max_length=60)
    purpose: str = Field(default="", max_length=20_000)


class Text(_Body):
    text: str = Field(max_length=20_000)


class Confirm(_Body):
    values: dict[str, Any] = {}
    schedules: list[Schedule] | None = None


class RunArgs(_Body):
    args: dict[str, Any] = {}


class Schedules(_Body):
    schedules: list[Schedule]


class Workers:
    """One queue and one thread per bot, so two things never happen to the same bot at once."""

    def __init__(self):
        self._lock = threading.Lock()
        self._queues: dict[str, queue.Queue] = {}
        self._open: dict[str, int] = {}  # jobs queued or running
        self._closed: set[str] = set()

    def submit(self, bot_id: str, job: Callable[[], None]) -> None:
        with self._lock:
            if bot_id not in self._closed:
                self._put(bot_id, job)

    def _put(self, bot_id: str, job: Callable[[], None]) -> None:
        if bot_id not in self._queues:
            self._queues[bot_id] = queue.Queue()
            threading.Thread(target=self._work, args=(bot_id,), name=f"worker-{bot_id}", daemon=True).start()
        self._open[bot_id] = self._open.get(bot_id, 0) + 1
        self._queues[bot_id].put(job)

    def busy(self, bot_id: str) -> bool:
        return self._open.get(bot_id, 0) > 0

    def closed(self, bot_id: str) -> bool:
        return bot_id in self._closed

    def close(self, bot_id: str, last: Callable[[], None]) -> None:
        """Drops what is waiting, lets the running job end, then runs `last`."""
        with self._lock:
            waiting = self._queues.get(bot_id)
            while waiting and not waiting.empty():
                with contextlib.suppress(queue.Empty):
                    waiting.get_nowait()
                    self._open[bot_id] -= 1
            self._closed.add(bot_id)
            self._put(bot_id, last)

    def _work(self, bot_id: str) -> None:
        while True:
            job = self._queues[bot_id].get()
            try:
                job()
            except Exception as e:
                events.log("error", bot_id=bot_id, where="worker", error=repr(e), traceback=traceback.format_exc())
            finally:
                with self._lock:
                    self._open[bot_id] -= 1


def recover() -> None:
    """A set-up or an answer that a restart cut off is shown as such, instead of hanging forever."""
    for bot in store.list_bots():
        rows = store.messages(bot.id)
        unanswered = not rows or rows[-1].role == "user" or rows[-1].kind == "progress"
        if bot.status in _BUILDING or (bot.status == "scoping" and unanswered):
            _fail(bot, "The harness stopped during set-up. Press Retry to continue.")
        elif rows and rows[-1].role == "user":
            store.add_message(bot.id, "system", "The harness restarted before I could answer that. Please send it again.",
                              kind="error")


def _fail(bot: Bot, why: str) -> None:
    bot.status, bot.status_detail = "failed", why
    store.save_bot(bot)
    store.add_message(bot.id, "system", why, kind="error")


def create_app(engine, builder, scheduler, port: int = config.PORT) -> FastAPI:
    workers = Workers()
    scheduler.submit = workers.submit

    @contextlib.asynccontextmanager
    async def lifespan(_app):
        recover()
        scheduler.start()
        yield
        scheduler.stop()

    app = FastAPI(lifespan=lifespan, docs_url=None, redoc_url=None, openapi_url=None)
    app.state.workers = workers
    hosts = {f"127.0.0.1:{port}", f"localhost:{port}"}

    @app.middleware("http")
    async def guard(request: Request, call_next):
        started, changing = time.perf_counter(), request.method not in ("GET", "HEAD")
        if request.headers.get("host") not in hosts:  # another site's name pointing at this Mac
            response = _error(403, "This address is not allowed.")
        elif changing and request.headers.get("x-harness") != "1":  # another site's page posting here
            response = _error(403, "The X-Harness header is missing.")
        else:
            try:
                response = await call_next(request)
            except Exception as e:
                events.log("error", where="http", path=request.url.path, error=repr(e), traceback=traceback.format_exc())
                response = _error(500, "Something went wrong inside the harness. The log has the details.")
        response.headers.update(_HEADERS)
        response.headers["Cache-Control"] = "no-store" if request.url.path.startswith("/api") else "no-cache"
        if changing:
            bot = re.match(r"/api/bots/(bot_[a-f0-9]{10})", request.url.path)
            events.log("http.request", bot_id=bot and bot[1], method=request.method, path=request.url.path,
                       status=response.status_code, ms=round((time.perf_counter() - started) * 1000, 1))
        return response

    @app.exception_handler(RequestValidationError)
    async def invalid(_request, e: RequestValidationError):
        return _error(422, _plain_errors(e.errors()))

    # ---------- helpers ----------
    def load(bot_id: str, status: str | None = None) -> Bot:
        try:
            if workers.closed(bot_id):
                raise KeyError(bot_id)
            bot = store.load_bot(bot_id)
        except KeyError:
            raise HTTPException(404, "There is no such bot.") from None
        if status and bot.status != status:
            raise HTTPException(409, f"Not possible now: the bot is {bot.status.replace('_', ' ')}.")
        return bot

    def detail(bot: Bot) -> str:
        return engine.doing(bot.id) or bot.status_detail

    def view(bot: Bot) -> dict:
        names = [n.key for n in bot.plan.needs if n.kind == "secret"] if bot.plan else []
        return {**bot.model_dump(mode="json"), "status_detail": detail(bot), "secrets": keys.present(names), "busy": workers.busy(bot.id)}

    def enqueue(bot_id: str, call: Callable[[Bot], Any], status: str | None = None) -> None:
        """Runs call(bot) on the bot's worker. The status is checked again there, so a double click does nothing."""
        def job():
            bot = store.load_bot(bot_id)
            if status and bot.status != status:
                return
            with events.scope(bot_id=bot_id):
                try:
                    call(bot)
                except Exception as e:
                    events.log("error", where="worker", error=repr(e), traceback=traceback.format_exc())
                    why = "Something went wrong inside the harness. The log has the details."
                    bot = store.load_bot(bot_id)
                    if bot.status == "ready":
                        store.add_message(bot_id, "system", why, kind="error")
                    else:
                        _fail(bot, f"{why} Press Retry to continue.")
        workers.submit(bot_id, job)

    accepted = {"ok": True, "busy": True}

    # ---------- API ----------
    @app.get("/api/status")
    def status():
        return {"llm": engine.llm.status(), "laya": engine.router.status(), "keys_file": str(config.KEYS_FILE)}

    @app.get("/api/bots")
    def bots():
        return {"bots": [view(b) for b in store.list_bots() if not workers.closed(b.id)]}

    @app.post("/api/bots", status_code=201)
    def create(body: NewBot):
        purpose, name = body.purpose.strip(), body.name.strip()
        leaked = looks_like_secret(purpose) or looks_like_secret(name)
        if leaked:
            purpose = name = ""
        bot = store.save_bot(Bot(id=events.new_id("bot"), name=name or " ".join(purpose.split()[:5])[:60] or "New bot",
                                 purpose=purpose))
        if purpose or leaked:
            store.add_message(bot.id, "user", SECRET_PLACEHOLDER if leaked else purpose)

        def begin(b: Bot):
            if leaked:
                builder.warn_secret(b)
            builder.start(b)
        enqueue(bot.id, begin)
        return view(bot)

    @app.get("/api/bots/{bot_id}")
    def one(bot_id: str):
        return view(load(bot_id))

    @app.delete("/api/bots/{bot_id}")
    def delete(bot_id: str):
        load(bot_id)
        workers.close(bot_id, lambda: store.trash_bot(bot_id))  # after the running job, which still writes there
        return {"ok": True}

    @app.get("/api/bots/{bot_id}/messages")
    def messages(bot_id: str, after: int = 0):
        busy = workers.busy(bot_id)  # read first: busy=false then means the last reply is already in the list
        bot = load(bot_id)
        return {"messages": store.messages(bot_id, after), "busy": busy, "status": bot.status,
                "status_detail": detail(bot)}

    @app.post("/api/bots/{bot_id}/messages", status_code=202)
    def send(bot_id: str, body: Text):
        load(bot_id)
        text = body.text.strip()
        if not text:
            raise HTTPException(422, "The message is empty.")
        leaked = looks_like_secret(text)
        stored = store.add_message(bot_id, "user", SECRET_PLACEHOLDER if leaked else text)

        def handle(bot: Bot):
            if bot.status != "ready":
                builder.on_message(bot, text)
            elif leaked:
                builder.warn_secret(bot)
            else:
                engine.on_message(bot, text, message=stored)
        enqueue(bot_id, handle)
        return {**accepted, "message": stored}

    @app.post("/api/bots/{bot_id}/confirm", status_code=202)
    def confirm(bot_id: str, body: Confirm):
        bot = load(bot_id, "awaiting_confirm")
        if any(n.kind == "secret" and n.key in body.values for n in bot.plan.needs):
            raise HTTPException(422, "Passwords and keys go into the keys file, never into this page.")
        enqueue(bot_id, lambda b: builder.confirm(b, body.values, body.schedules), "awaiting_confirm")
        return accepted

    @app.post("/api/bots/{bot_id}/recheck", status_code=202)
    def recheck(bot_id: str):
        load(bot_id, "awaiting_access")
        enqueue(bot_id, builder.recheck_access, "awaiting_access")
        return accepted

    @app.post("/api/bots/{bot_id}/retry", status_code=202)
    def retry(bot_id: str):
        load(bot_id, "failed")
        enqueue(bot_id, builder.retry, "failed")
        return accepted

    @app.post("/api/bots/{bot_id}/actions/{name}/run", status_code=202)
    def run(bot_id: str, name: str, body: RunArgs):
        bot = load(bot_id, "ready")
        _check_args(bot.plan, name, body.args)
        enqueue(bot_id, lambda b: engine.run_and_tell(b, name, body.args, "button"), "ready")
        return accepted

    @app.post("/api/bots/{bot_id}/schedules")
    def schedules(bot_id: str, body: Schedules):
        bot = load(bot_id, "ready")
        for s in body.schedules:
            _check_args(bot.plan, s.action, s.args)
        bot.plan = Plan.model_validate({**bot.plan.model_dump(), "schedules": [s.model_dump() for s in body.schedules]})
        return view(store.save_bot(bot))

    @app.get("/api/bots/{bot_id}/scripts")
    def scripts(bot_id: str):
        load(bot_id)
        return {"files": {p.name: p.read_text(encoding="utf-8") for p in sorted(store.scripts_dir(bot_id).glob("*.py"))}}

    @app.get("/api/logs")
    def logs(bot_id: str | None = None, run_id: str | None = None, kind: str | None = None,
             limit: int = Query(200, ge=1, le=1000)):
        return {"events": events.read(bot_id, run_id, kind, limit)}

    app.mount("/", StaticFiles(directory=config.WEB_DIR, html=True))
    return app


def _check_args(plan: Plan, name: str, given: dict) -> None:
    action = next((a for a in plan.actions if a.name == name), None)
    if not action:
        raise HTTPException(404, f"This bot has no action called {name}.")
    try:
        _, missing = arg_rules.complete(action.args, given, date.today())
    except ValueError as e:
        raise HTTPException(422, f"{e}.") from None
    if missing:
        raise HTTPException(422, f"{name} needs: {', '.join(s.name for s in missing)}.")


def _error(status: int, detail: str) -> JSONResponse:
    return JSONResponse({"detail": detail}, status)


def _plain_errors(errors: list[dict]) -> str:
    return "; ".join(f"{'.'.join(str(p) for p in e['loc'] if p != 'body') or 'body'}: {e['msg']}" for e in errors)


def main() -> None:
    url = f"http://{config.HOST}:{config.PORT}"
    with socket.socket() as probe:
        probe.settimeout(1)
        if probe.connect_ex((config.HOST, config.PORT)) == 0:
            sys.exit(f"Port {config.PORT} is already in use. If the harness is already running, open {url}\n"
                     f"Otherwise start it on another port: HARNESS_PORT={config.PORT + 1} ./run.sh")
    config.DATA_DIR.mkdir(parents=True, exist_ok=True)
    lock = open(config.DATA_DIR / "harness.lock", "w")  # held until exit: two harnesses would run every schedule twice
    try:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        sys.exit(f"Another harness is already running with the data in {config.DATA_DIR}. Stop it first.")

    import uvicorn

    from .builder import Builder
    from .engine import Engine
    from .llm import LLM
    from .router import Router
    from .scheduler import Scheduler

    llm, router = LLM(), Router()
    engine = Engine(llm, router)
    app = create_app(engine, Builder(llm, router, engine), Scheduler(engine))
    threading.Thread(target=router.warm, name="laya-load", daemon=True).start()
    print(f"Bot harness: {url}\nLaya loads in the background (about 20 seconds). Stop with Ctrl-C.", flush=True)
    uvicorn.run(app, host=config.HOST, port=config.PORT, log_level="warning")


if __name__ == "__main__":
    main()
