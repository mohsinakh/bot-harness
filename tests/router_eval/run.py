"""Measures the router on hand-written bots. From the bot-harness folder:

    .venv/bin/python -m tests.router_eval.run            the final test messages of the three test bots
    .venv/bin/python -m tests.router_eval.run test       the first test messages (used for design since, so flattering)

bots/*.json: `train*` is what the setup LLM would write (clean, casual, and requests the bot cannot do). `test` and
`final` are typed the way people type. `final` was written after every setting was fixed. news_dev was used for design
only. Laya's own fine-tuning with a frozen encoder is not in the table: it did not learn from this few examples
(38% on news_dev after 15 epochs and 94 s, 33% before).
"""
from __future__ import annotations

import json
import os
import resource
import sys
import tempfile
import time
from pathlib import Path

os.environ["HARNESS_DATA_DIR"] = tempfile.mkdtemp(prefix="router_eval_")

import numpy as np  # noqa: E402

from harness import router as R  # noqa: E402
from harness.models import RouterSpec  # noqa: E402

BOTS = ("gmail", "github", "expenses")
FOLDER = Path(__file__).parent / "bots"
TRAIN = ("train", "train_casual", "train_scope")


def load(name: str, part: str) -> tuple[RouterSpec, list[str], list[str]]:
    """The spec and the test messages, without any message that is also a training example."""
    d = json.loads((FOLDER / f"{name}.json").read_text(encoding="utf-8"))
    examples = [{"text": t, "label": l} for p in TRAIN for l, texts in d.get(p, {}).items() for t in texts]
    plain = lambda t: " ".join(t.lower().strip(" .!?").split())  # noqa: E731
    seen = {plain(e["text"]) for e in examples}
    rows = [(t, l) for l, texts in d[part].items() for t in texts if plain(t) not in seen]
    return RouterSpec(options=d["options"], examples=examples), [t for t, _ in rows], [l for _, l in rows]


def score(name: str, method: str, p: np.ndarray, auto: np.ndarray, want: np.ndarray, ms: float) -> dict:
    right = p.argmax(1) == want
    return {"bot": name, "method": method, "n": len(want), "right": int(right.sum()), "auto": int(auto.sum()),
            "auto_right": int((auto & right).sum()), "ms": ms}


def alternative(x: np.ndarray, x_test: np.ndarray, y: np.ndarray, k: int) -> tuple[np.ndarray, np.ndarray]:
    """The router's own training and threshold on other features."""
    gram = x @ x.T
    held_out = R._cross_validate(gram, y, k)
    scale = R._fit_scale(held_out, y)
    p = R._softmax(held_out * scale)
    threshold = R._threshold(p.max(-1).ravel(), (p.argmax(-1) == y).ravel())
    alpha, bias = R._solve(gram, y, k)
    p = R._softmax((x_test @ x.T @ alpha + bias) * scale)
    return p, p.max(1) >= (threshold if threshold is not None else 2)


def line(r: dict) -> str:
    wrong = r["auto"] - r["auto_right"]
    rate = f"{r['auto_right'] / r['auto']:.1%}" if r["auto"] else "-"
    return (f"{r['bot']:9} {r['method']:34} {r['n']:4} {r['right'] / r['n']:9.1%} {r['auto'] / r['n']:7.1%} "
            f"{rate:>9} {wrong:6} {r['ms']:6.0f}")


def main(part: str) -> None:
    router = R.Router()
    start = time.perf_counter()
    router.warm()
    print(router.status(), f"load {time.perf_counter() - start:.1f} s\n")
    rows, mistakes, reports = [], [], []
    for n, name in enumerate(BOTS):
        spec, texts, labels = load(name, part)
        bot_id, options = f"bot_{n:010x}", list(spec.options)
        want = np.array([options.index(l) for l in labels])
        reports.append((name, router.train(bot_id, spec).report))

        decisions = [router.route(bot_id, spec, t) for t in texts]
        p = np.array([[d.probabilities[o] for o in options] for d in decisions])
        auto = np.array([d.route == "auto" for d in decisions])
        rows.append(score(name, "chosen: Laya features + letters", p, auto, want, np.median([d.ms for d in decisions])))
        mistakes += [(name, t, l, d) for t, l, d in zip(texts, labels, decisions) if d.route == "auto" and d.label != l]

        examples = R._unique(spec)
        train_texts, y = [t for t, _ in examples], np.array([options.index(l) for _, l in examples])
        both = train_texts + texts
        zero, took = [], []
        for t in both:
            start = time.perf_counter()
            zero.append(router.engine.option_scores([t], spec.instructions, spec.options)[0])
            took.append((time.perf_counter() - start) * 1000)
        zero, zero_ms, m = np.array(zero), float(np.median(took)), len(train_texts)
        scale = R._fit_scale(zero[None, :m], y)
        z = R._softmax(zero * scale)
        limit = R._threshold(z[:m].max(1), z[:m].argmax(1) == y)
        rows.append(score(name, "Laya zero-shot", z[m:], z[m:].max(1) >= (limit if limit is not None else 2), want, zero_ms))

        letters = R._letters(both)
        rows.append(score(name, "letters only, no Laya", *alternative(letters[:m], letters[m:], y, len(options)), want, 0))
        trained, feats = router._bots[bot_id], router.engine.features(both)
        scores = (zero - zero[:m].mean(0)) / (zero[:m].std(0) + 1e-6)
        x = np.concatenate([R._vectors(feats, both, trained.mean, trained.std), 0.5 * R._unit(scores)], 1)
        ms = zero_ms + rows[-3]["ms"]
        rows.append(score(name, "chosen + Laya's option scores", *alternative(x[:m], x[m:], y, len(options)), want, ms))

    print(f"messages: {part}\n{'bot':9} {'method':34} {'n':>4} {'accuracy':>9} {'auto':>7} {'auto acc':>9} {'wrong':>6} {'ms':>6}")
    for r in rows:
        print(line(r))
    print()
    for method in dict.fromkeys(r["method"] for r in rows):
        same = [r for r in rows if r["method"] == method]
        total = {k: sum(r[k] for r in same) for k in ("n", "right", "auto", "auto_right")}
        print(line({"bot": "ALL", "method": method, **total, "ms": float(np.mean([r["ms"] for r in same]))}))
    print(f"\nconfident mistakes of the chosen method: {len(mistakes)}")
    for name, text, label, d in mistakes:
        print(f"  {name:9} {text!r}: wanted {label}, got {d.label} at {d.confidence:.2f}")
    print("\nwhat train() reported (measured on the examples, so better than real messages):")
    for name, r in reports:
        print(f"  {name:9} {({k: v for k, v in r.items() if k != 'method'})}")
    print(f"\npeak process memory {resource.getrusage(resource.RUSAGE_SELF).ru_maxrss / 1e6:.0f} MB")


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "final")
