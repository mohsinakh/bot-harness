"""Router: Laya decides which option handles a message, or says it is not sure (route="review").

Laya's own zero-shot choice is right less than half of the time on a new bot, and its confidence says nothing. So
train() fits a small classifier per bot on what Laya's frozen encoder makes of the example messages, plus the letters
of the text. Cross-validation on the same examples gives the confidence scale and the threshold for acting without
asking the LLM. The numbers behind these choices: tests/router_eval/.
"""
from __future__ import annotations

import hashlib
import json
import os
import re
import tempfile
import threading
import time
import zlib
from dataclasses import dataclass
from pathlib import Path

import numpy as np

from . import config, events, store
from .laya_engine import LayaEngine
from .models import RouteDecision, RouterSpec

VERSION = 1               # raise it when the features or the classifier change: old artefacts are then refused
TARGET = 0.97             # accuracy wanted on held-out examples above the threshold; real messages are harder
FLOOR = 0.95              # the threshold is never lower: examples are cleaner than real typing, so they flatter it
MIN_EXAMPLES = 8          # an option with fewer is never chosen without review
MIN_CONFIDENT = 10        # held-out examples needed above the threshold, or there is no threshold
STRENGTH = 100.0          # how closely the classifier follows the examples
FOLDS, REPEATS = 5, 3
CHAR_DIM = 2048
ZERO_SHOT_SAMPLE = 40
# From tests/router_eval (183 new messages, three bots). Update it when that table changes.
REALITY = ("These numbers come from the example messages, and real messages are harder. In our tests with three bots, "
           "Laya picked the right option for 85% of realistic messages. It decided 62% of them without asking the LLM, "
           "and 96% of those were right.")


@dataclass
class Trained:
    labels: list[str]
    weak: list[str]           # options with too few examples
    mean: np.ndarray          # (layers, 768)
    std: np.ndarray
    weights: np.ndarray       # (features, labels)
    bias: np.ndarray
    scale: float
    threshold: float | None   # None: never act without review
    key: str

    def probabilities(self, feats: np.ndarray, texts: list[str]) -> np.ndarray:
        return _softmax((_vectors(feats, texts, self.mean, self.std) @ self.weights + self.bias) * self.scale)


class Router:
    def __init__(self, model_dir: Path = config.LAYA_DIR, engine: LayaEngine | None = None):
        self.engine = engine or LayaEngine(model_dir)
        self._bots: dict[str, Trained] = {}
        self._lock = threading.Lock()

    # ---------- used by the other components ----------
    def warm(self) -> None:
        """Load the model now. Never raises; status() says what went wrong."""
        try:
            self.engine.load()
        except Exception as e:
            events.log("error", where="router.warm", error=str(e))

    def status(self) -> dict:
        e = self.engine
        return {"ok": e.state != "error", "loaded": e.state == "ready", "device": e.device, "detail": e.detail}

    def train(self, bot_id: str, spec: RouterSpec) -> RouterSpec:
        start = time.perf_counter()
        labels = list(spec.options)
        examples = _unique(spec)
        texts, y = [t for t, _ in examples], np.array([labels.index(l) for _, l in examples], dtype=int)
        counts = np.bincount(y, minlength=len(labels))
        weak = [l for l, n in zip(labels, counts) if n < MIN_EXAMPLES]
        warnings = [f"Only {counts[labels.index(l)]} examples for {l!r} (at least {MIN_EXAMPLES} are needed): "
                    "messages for it always go to the LLM for review." for l in weak]
        report = {"method": "classifier on frozen Laya features", "examples": len(texts), "test_size": 0,
                  "zero_shot_accuracy": None, "test_accuracy": None, "auto_share": None, "auto_accuracy": None,
                  "threshold": None, "seconds": 0.0, "warnings": warnings}
        if (counts > 0).sum() < 2:
            self._forget(bot_id)
            warnings.append("Too few examples to train on, so every message goes to the LLM for review.")
        else:
            trained = self._fit(spec, texts, y, weak, report)
            self._save(bot_id, trained)
        report["seconds"] = round(time.perf_counter() - start, 1)
        spec.report = report
        events.log("laya.train", bot_id=bot_id, options=labels, **report)
        return spec

    def route(self, bot_id: str, spec: RouterSpec, text: str) -> RouteDecision:
        start = time.perf_counter()
        trained, reason = self._load(bot_id, spec), ""
        if trained is None:
            reason = "not trained for these options"
        elif not text.strip():
            reason = "empty message"
        if reason:
            decision = RouteDecision(label=config.LLM_ANSWER, confidence=0.0, route="review")
        else:
            p = trained.probabilities(self.engine.features([text]), [text])[0]
            label, confidence = trained.labels[int(p.argmax())], float(p.max())
            sure = trained.threshold is not None and confidence >= trained.threshold and label not in trained.weak
            decision = RouteDecision(label=label, confidence=round(confidence, 4), route="auto" if sure else "review",
                                     probabilities={l: round(float(v), 4) for l, v in zip(trained.labels, p)})
        decision.ms = round((time.perf_counter() - start) * 1000, 1)
        events.log("laya.route", bot_id=bot_id, text=text[:500], reason=reason,
                   threshold=trained.threshold if trained else None, **decision.model_dump())
        return decision

    # ---------- training ----------
    def _fit(self, spec: RouterSpec, texts: list[str], y: np.ndarray, weak: list[str], report: dict) -> Trained:
        labels, k = list(spec.options), len(spec.options)
        feats = self.engine.features(texts)
        mean, std = feats.mean(0), feats.std(0) + 1e-6
        x = _vectors(feats, texts, mean, std)
        gram = x @ x.T
        held_out = _cross_validate(gram, y, k)                       # (repeats, examples, options)
        scale = _fit_scale(held_out, y)
        p = _softmax(held_out * scale)
        confidence, right = p.max(-1).ravel(), (p.argmax(-1) == y).ravel()
        usable = np.isin(p.argmax(-1).ravel(), [i for i, l in enumerate(labels) if l not in weak])
        threshold = _threshold(confidence[usable], right[usable])
        auto = usable & (confidence >= (threshold if threshold is not None else 2))
        report.update(test_size=len(texts), test_accuracy=_rate(right), auto_share=_rate(auto),
                      auto_accuracy=_rate(right[auto]) if auto.any() else None, threshold=threshold,
                      zero_shot_accuracy=self._zero_shot(spec, texts, y))
        report["warnings"].append(REALITY)
        if threshold is None:
            report["warnings"].append("The examples are too few or too alike to know when Laya is right, "
                                      "so every message goes to the LLM for review.")
        alpha, bias = _solve(gram, y, k)
        return Trained(labels, weak, mean, std, x.T @ alpha, bias, scale, threshold, _key(spec))

    def _zero_shot(self, spec: RouterSpec, texts: list[str], y: np.ndarray) -> float:
        pick = np.random.default_rng(0).permutation(len(texts))[:ZERO_SHOT_SAMPLE]
        scores = self.engine.option_scores([texts[i] for i in pick], spec.instructions, spec.options)
        return _rate(scores.argmax(1) == y[pick])

    # ---------- files ----------
    def _save(self, bot_id: str, t: Trained) -> None:
        folder = store.bot_dir(bot_id) / "laya"
        folder.mkdir(parents=True, exist_ok=True)
        meta = {"key": t.key, "labels": t.labels, "weak": t.weak, "scale": t.scale, "threshold": t.threshold}
        fd, tmp = tempfile.mkstemp(dir=folder, prefix=".tmp")
        with os.fdopen(fd, "wb") as f:
            np.savez(f, meta=json.dumps(meta), mean=t.mean, std=t.std, weights=t.weights.astype(np.float32), bias=t.bias)
        os.replace(tmp, folder / "router.npz")
        with self._lock:
            self._bots[bot_id] = t

    def _load(self, bot_id: str, spec: RouterSpec) -> Trained | None:
        """None when the bot was never trained, or was trained for other options."""
        with self._lock:
            trained = self._bots.get(bot_id)
        if trained is None:
            path = store.bot_dir(bot_id) / "laya" / "router.npz"
            if not path.exists():
                return None
            try:
                with np.load(path, allow_pickle=False) as z:
                    meta = json.loads(str(z["meta"]))
                    trained = Trained(mean=z["mean"], std=z["std"], weights=z["weights"], bias=z["bias"], **meta)
            except Exception as e:
                events.log("error", where="router.load", bot_id=bot_id, error=repr(e))
                return None
            with self._lock:
                self._bots[bot_id] = trained
        return trained if trained.key == _key(spec) else None

    def _forget(self, bot_id: str) -> None:
        with self._lock:
            self._bots.pop(bot_id, None)
        (store.bot_dir(bot_id) / "laya" / "router.npz").unlink(missing_ok=True)


# ---------- the small maths ----------
def _key(spec: RouterSpec) -> str:
    return hashlib.sha256(json.dumps([VERSION, sorted(spec.options.items())]).encode()).hexdigest()


def _unique(spec: RouterSpec) -> list[tuple[str, str]]:
    seen: dict[str, tuple[str, str]] = {}
    for e in spec.examples:
        text = e.text.strip()
        if text:
            seen.setdefault(" ".join(text.lower().split()), (text, e.label))
    return list(seen.values())


def _rate(flags: np.ndarray) -> float:
    return round(float(np.mean(flags)), 3)


def _letters(texts: list[str]) -> np.ndarray:
    """Hashed letter groups and words. Catches typos and names the encoder blurs together."""
    x = np.zeros((len(texts), CHAR_DIM), np.float32)
    for row, text in zip(x, texts):
        s = " " + re.sub(r"\d", "0", " ".join(re.findall(r"\w+", text.lower()))) + " "
        grams = [s[i:i + n] for n in (2, 3, 4) for i in range(len(s) - n + 1)] + ["w:" + w for w in s.split()] * 2
        for g in grams:
            row[zlib.crc32(g.encode()) % CHAR_DIM] += 1
    return _unit(np.log1p(x))


def _unit(x: np.ndarray) -> np.ndarray:
    return x / (np.linalg.norm(x, axis=-1, keepdims=True) + 1e-9)


def _vectors(feats: np.ndarray, texts: list[str], mean: np.ndarray, std: np.ndarray) -> np.ndarray:
    """One row per text, every layer and the letters weighing the same."""
    layers = _unit((feats - mean) / std)
    parts = [layers[:, i] for i in range(layers.shape[1])] + [_letters(texts)]
    return np.concatenate(parts, 1) / np.sqrt(len(parts))


def _softmax(z: np.ndarray) -> np.ndarray:
    e = np.exp(z - z.max(-1, keepdims=True))
    return e / e.sum(-1, keepdims=True)


def _solve(gram: np.ndarray, y: np.ndarray, k: int) -> tuple[np.ndarray, np.ndarray]:
    """Multinomial logistic regression with every option weighing the same. Solved over examples, not features,
    because there are about 150 examples and 6,000 features. Scores are gram @ alpha + bias."""
    import torch

    g, target, n = torch.tensor(gram, dtype=torch.float64), torch.tensor(y), len(y)
    alpha = torch.zeros(n, k, dtype=torch.float64, requires_grad=True)
    bias = torch.zeros(k, dtype=torch.float64, requires_grad=True)
    weight = (n / (k * torch.bincount(target, minlength=k).clamp(min=1).double()))[target]
    optimizer = torch.optim.LBFGS([alpha, bias], max_iter=60, line_search_fn="strong_wolfe", tolerance_change=1e-6)

    def loss():
        optimizer.zero_grad()
        ga = g @ alpha
        errors = torch.nn.functional.cross_entropy(ga + bias, target, reduction="none") * weight
        value = errors.sum() * STRENGTH + 0.5 * (alpha * ga).sum()
        value.backward()
        return value

    optimizer.step(loss)
    return alpha.detach().numpy(), bias.detach().numpy()


def _cross_validate(gram: np.ndarray, y: np.ndarray, k: int) -> np.ndarray:
    """Scores for every example from classifiers that did not see it."""
    out = np.zeros((REPEATS, len(y), k))
    for r in range(REPEATS):
        rng, fold = np.random.default_rng(r), np.zeros(len(y), int)
        for c in np.unique(y):
            members = rng.permutation(np.where(y == c)[0])
            fold[members] = (np.arange(len(members)) + rng.integers(FOLDS)) % FOLDS
        for f in range(FOLDS):
            train, test = np.where(fold != f)[0], np.where(fold == f)[0]
            if len(test):
                alpha, bias = _solve(gram[np.ix_(train, train)], y[train], k)
                out[r, test] = gram[np.ix_(test, train)] @ alpha + bias
    return out


def _fit_scale(scores: np.ndarray, y: np.ndarray) -> float:
    """Temperature scaling: makes a confidence of 0.9 mean about 90% right on held-out examples."""
    def loss(s):
        return -np.log(_softmax(scores * s)[:, np.arange(len(y)), y] + 1e-9).mean()
    return float(min(np.geomspace(0.05, 20, 60), key=loss))


def _threshold(confidence: np.ndarray, right: np.ndarray) -> float | None:
    """The lowest confidence above which held-out examples are right often enough."""
    order = np.argsort(-confidence)
    rate = np.cumsum(right[order]) / np.arange(1, len(order) + 1)
    good = [i for i in np.where(rate >= TARGET)[0] if i + 1 >= MIN_CONFIDENT * REPEATS]
    return round(max(float(confidence[order][good[-1]]), FLOOR), 4) if good else None
