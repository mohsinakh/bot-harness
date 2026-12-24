import json
import os
import tempfile
import threading
import time
import zlib

os.environ.setdefault("HARNESS_DATA_DIR", tempfile.mkdtemp(prefix="harness_test_"))

import numpy as np  # noqa: E402
import pytest  # noqa: E402

from harness import config, events, router, store  # noqa: E402
from harness.laya_engine import LAYERS, LayaEngine  # noqa: E402
from harness.models import RouterSpec  # noqa: E402
from harness.router import Router  # noqa: E402

BOT = "bot_0000000001"
OPTIONS = {"fetch_mail": "new mail", "draft_replies": "reply drafts", "llm_answer": "anything else"}
WORDS = {"fetch_mail": ["inbox", "unread", "mail", "new"], "draft_replies": ["reply", "draft", "answer", "write"],
         "llm_answer": ["hello", "joke", "weather", "thanks"]}
REPORT_KEYS = {"method", "examples", "test_size", "zero_shot_accuracy", "test_accuracy", "auto_share", "auto_accuracy",
               "threshold", "seconds", "warnings"}


class StubEngine:
    """Each word is a fixed random direction, so texts that share words are close. No model."""
    state, detail, device = "ready", "stub", "cpu"

    def load(self):
        pass

    def features(self, texts):
        out = np.zeros((len(texts), len(LAYERS), 768), np.float32)
        for row, text in zip(out, texts):
            for word in text.lower().split():
                row += np.random.default_rng(zlib.crc32(word.encode())).normal(size=768)
        return out

    def option_scores(self, texts, instructions, options):
        return np.zeros((len(texts), len(options)), np.float32)


def spec_with(per_option: int = 12, **counts: int) -> RouterSpec:
    fill = ["please", "now", "today", "again", "quickly", "for me", "this week", "if you can", "right away", "tonight",
            "soon", "first"]
    examples = [{"text": f"{WORDS[l][i % 4]} {WORDS[l][(i + 1) % 4]} {fill[i % 12]}", "label": l}
                for l in OPTIONS for i in range(counts.get(l, per_option))]
    return RouterSpec(options=dict(OPTIONS), examples=examples)


@pytest.fixture(autouse=True)
def data_dir(tmp_path, monkeypatch):
    monkeypatch.setattr(config, "DATA_DIR", tmp_path)


@pytest.fixture
def trained():
    r = Router(engine=StubEngine())
    return r, r.train(BOT, spec_with())


def test_train_fills_the_report_and_routes(trained):
    r, spec = trained
    assert set(spec.report) == REPORT_KEYS
    assert spec.report["test_size"] == spec.report["examples"] == 36
    assert spec.report["test_accuracy"] >= 0.9 and spec.report["threshold"] >= router.FLOOR
    assert spec.report["warnings"] == [router.REALITY]  # the numbers above are measured on examples
    json.dumps(spec.report)
    d = r.route(BOT, spec, "unread mail please")
    assert (d.label, d.route, d.source) == ("fetch_mail", "auto", "laya")
    assert set(d.probabilities) == set(OPTIONS) and sum(d.probabilities.values()) == pytest.approx(1, abs=0.01)


def test_unknown_words_go_to_review(trained):
    r, spec = trained
    assert r.route(BOT, spec, "qzx vbnm wrtp").route == "review"


def test_empty_message_goes_to_review(trained):
    r, spec = trained
    d = r.route(BOT, spec, "  \n")
    assert (d.route, d.label, d.confidence) == ("review", "llm_answer", 0.0)


def test_untrained_bot_goes_to_review():
    d = Router(engine=StubEngine()).route(BOT, spec_with(), "unread mail")
    assert (d.route, d.label) == ("review", "llm_answer")


def test_artefact_survives_a_restart(trained):
    r, spec = trained
    again = Router(engine=StubEngine())
    first, second = r.route(BOT, spec, "draft reply today"), again.route(BOT, spec, "draft reply today")
    assert second.route == "auto" and second.probabilities == pytest.approx(first.probabilities, abs=1e-3)
    assert (store.bot_dir(BOT) / "laya" / "router.npz").exists()


def test_artefact_is_refused_when_the_options_changed(trained):
    r, spec = trained
    changed = spec.model_copy(deep=True)
    changed.options["fetch_mail"] = "something else"
    for one in (r, Router(engine=StubEngine())):
        assert one.route(BOT, changed, "unread mail please").route == "review"
    assert r.route(BOT, spec, "unread mail please").route == "auto"


def test_broken_artefact_goes_to_review(trained):
    _, spec = trained
    (store.bot_dir(BOT) / "laya" / "router.npz").write_bytes(b"broken")
    assert Router(engine=StubEngine()).route(BOT, spec, "unread mail please").route == "review"
    assert events.read(kind="error")


def test_option_with_few_examples_is_never_automatic():
    r = Router(engine=StubEngine())
    spec = r.train(BOT, spec_with(draft_replies=4))
    assert any("'draft_replies'" in w for w in spec.report["warnings"])
    d = r.route(BOT, spec, "reply draft please")
    assert (d.label, d.route) == ("draft_replies", "review")
    assert r.route(BOT, spec, "unread mail please").route == "auto"


@pytest.mark.parametrize("spec", [RouterSpec(options=OPTIONS), spec_with(0, fetch_mail=5), spec_with(1), spec_with(2)])
def test_too_few_examples_send_everything_to_review(spec):
    r = Router(engine=StubEngine())
    report = r.train(BOT, spec).report
    assert report["warnings"] and report["threshold"] is None
    assert r.route(BOT, spec, "unread mail please").route == "review"


def test_training_with_too_few_examples_removes_the_old_artefact(trained):
    r, spec = trained
    spec.examples = spec.examples[:3]
    r.train(BOT, spec)
    assert Router(engine=StubEngine()).route(BOT, spec, "unread mail please").route == "review"


def test_duplicate_examples_count_once():
    spec = spec_with()
    spec.examples += [e.model_copy(update={"text": e.text.upper()}) for e in spec.examples]
    assert Router(engine=StubEngine()).train(BOT, spec).report["examples"] == 36


def test_train_and_route_are_logged(trained):
    r, spec = trained
    r.route(BOT, spec, "unread mail please")
    route, train = events.read(bot_id=BOT, kind="laya.route")[0]["data"], events.read(bot_id=BOT, kind="laya.train")[0]["data"]
    assert route["text"] == "unread mail please" and route["label"] == "fetch_mail" and route["threshold"]
    assert train["examples"] == 36 and train["seconds"] >= 0


def test_many_threads(trained):
    r, spec = trained
    out = []
    jobs = [threading.Thread(target=lambda: out.append(r.route(BOT, spec, "unread mail please").label)) for _ in range(16)]
    jobs.append(threading.Thread(target=lambda: r.train(BOT, spec_with())))
    [j.start() for j in jobs]
    [j.join() for j in jobs]
    assert out == ["fetch_mail"] * 16


def test_status_answers_while_loading_and_the_model_loads_once(monkeypatch):
    calls, go = [], threading.Event()
    monkeypatch.setattr(LayaEngine, "_load", lambda self: (calls.append(1), go.wait(5), object())[2])
    r = Router()
    assert r.status() == {"ok": True, "loaded": False, "device": "", "detail": "loads on first use"}
    jobs = [threading.Thread(target=r.warm) for _ in range(4)]
    [j.start() for j in jobs]
    while not calls:
        time.sleep(0.01)
    start = time.perf_counter()
    status = r.status()
    assert time.perf_counter() - start < 0.05 and status["ok"] and not status["loaded"]
    go.set()
    [j.join() for j in jobs]
    assert len(calls) == 1 and r.status()["loaded"]


def test_warm_never_raises_and_status_says_why(tmp_path):
    r = Router(model_dir=tmp_path / "missing")
    r.warm()
    status = r.status()
    assert not status["ok"] and not status["loaded"] and "no Laya weights" in status["detail"]


@pytest.mark.slow
def test_real_model():
    data = json.loads((config.ROOT / "tests" / "router_eval" / "bots" / "gmail.json").read_text(encoding="utf-8"))
    examples = [{"text": t, "label": l} for p in ("train", "train_casual", "train_scope") for l, ts in data[p].items() for t in ts]
    r, spec = Router(), RouterSpec(options=data["options"], examples=examples)
    report = r.train(BOT, spec).report
    assert r.status()["loaded"] and report["test_accuracy"] > 0.85 and report["seconds"] < 60
    got = {t: r.route(BOT, spec, t) for t in ("any new mail today?", "reply to the last mail saying yes", "thanks!")}
    assert [d.label for d in got.values()] == ["fetch_unread_mail", "draft_replies", "llm_answer"]
    right = [r.route(BOT, spec, t) for t in data["test"]["search_mail"]]
    assert sum(d.label == "search_mail" for d in right) >= 11
