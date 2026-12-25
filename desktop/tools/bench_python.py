"""Start, memory and time per message of the Python harness with Laya loaded. core/examples/bench.rs does the same in Rust.

    ../.venv/bin/python tools/bench_python.py
"""
import time

STARTED = time.perf_counter()
import os  # noqa: E402
import subprocess  # noqa: E402
import sys  # noqa: E402
import tempfile  # noqa: E402
from pathlib import Path  # noqa: E402

os.environ["HARNESS_DATA_DIR"] = tempfile.mkdtemp(prefix="harness_bench_")
sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from harness import router, server  # noqa: E402, F401  server: what run.sh starts
from tests.router_eval.run import BOTS, load  # noqa: E402


def memory() -> str:
    run = lambda *a: subprocess.run(a, capture_output=True, text=True).stdout  # noqa: E731
    own = [line.split("Footprint:")[1].split(" (")[0].strip() for line in run("footprint", "-p", str(os.getpid())).splitlines() if "Footprint:" in line]
    return f"own memory {own[0] if own else '?'}, with file pages {int(run('ps', '-o', 'rss=', '-p', str(os.getpid()))) / 1024:.0f} MB"


def middle(ms: list[float]) -> str:
    ms = sorted(ms)
    return f"median {ms[len(ms) // 2]:.1f} ms, 9 of 10 below {ms[len(ms) * 9 // 10]:.1f} ms"


r = router.Router()
r.warm()
assert r.status()["loaded"], r.status()
print(f"ready after {time.perf_counter() - STARTED:.2f} s, {memory()}")
learned, rows = [], []
for n, name in enumerate(BOTS):
    spec, texts, _ = load(name, "final")
    bot, t = f"bot_{n:010x}", time.perf_counter()
    r.train(bot, spec)
    learned.append(f"{time.perf_counter() - t:.1f} s")
    rows += [(bot, spec, t) for t in texts]
print("a bot learns in", ", ".join(learned))
time.sleep(3)
chat = []
for row in rows[::6]:
    time.sleep(1)
    chat.append(r.route(*row).ms)
print(f"{len(chat)} messages, one a second: {middle(chat)}")
print(f"{len(rows)} messages without a pause: {middle([r.route(*row).ms for row in rows])}")
time.sleep(3)
print("idle:", memory())
