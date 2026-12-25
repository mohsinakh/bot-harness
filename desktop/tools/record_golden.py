"""Records what the Python harness answers for fixed inputs. core/tests/golden.rs replays them against the Rust port.

Run from bot-harness/: .venv/bin/python desktop/tools/record_golden.py
No network, no LLM, no keys file is read.
"""
import json
import sys
import tempfile
from datetime import date, datetime
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT))
from harness import config  # noqa: E402

config.KEYS_FILE = Path(tempfile.mkdtemp()) / "keys.env"  # empty: the real one is never opened

from harness import args, builder, llm, providers, results, router, scheduler  # noqa: E402
from harness.models import ArgSpec, Plan, Schedule  # noqa: E402
from harness.sdk import _rss, _text  # noqa: E402

OUT = ROOT / "desktop" / "core" / "tests" / "golden"
TODAY = date(2026, 12, 25)


def tried(call):
    try:
        return {"ok": call()}
    except ValueError as e:
        return {"error": str(e)}


def save(name, rows):
    (OUT / f"{name}.json").write_text(json.dumps(rows, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    print(name, len(rows))


# ---------- arguments ----------
S = {"q": dict(name="query", type="string", description="what"), "n": dict(name="limit", type="integer", description="how many"),
     "x": dict(name="amount", type="number", description="how much"), "d": dict(name="day", type="date", description="when"),
     "e": dict(name="until", type="date", description="end"), "b": dict(name="all", type="boolean", description="all?"),
     "c": dict(name="kind", type="string", description="kind", enum=["Open", "closed"]),
     "s": dict(name="second", type="string", description="other")}
TEXTS = ["show 5 mails", "show five mails", "mails from the last 7 days", "last week please", "today", "yesterday's news", "what about 2026-01-31?",
         "2026-13-45", "from 2026-01-01 to 2026-01-31", 'search "machine learning"', "search 'a' and \"b\"", "it's Anna's mail", "“smart quotes” 3",
         "at 10:30 show 3", "open issues", "CLOSED ones, 12", "open and closed", "-4.5 degrees", "#42", "1,000 rows", "3 or 4", "that one", "Ten things",
         "past 30 days, max 10", "v2.5", "tomorrow and today and yesterday", "", "ünïcode “ñandú” zwei", "price 3.50 now", "2 days ago"]
rows = []
for keys in ("q", "n", "x", "d", "de", "qn", "c", "cn", "qs", "nd", "qnd", "nx", "b", ""):
    specs = [S[k] for k in keys]
    for t in TEXTS:
        rows.append({"specs": specs, "text": t, "want": args.extract([ArgSpec(**s) for s in specs], t, TODAY)})
save("extract", rows)

VALUES = ["5", 5, 5.0, 5.5, "5.5", " 7 ", "yes", "Off", True, "today", "Yesterday", "2026-02-28", "2026-02-30", "last 3 days", "OPEN", "other", "", "x", "1e3", -2, "tomorrow", "20260105"]
save("coerce", [{"spec": S[k], "value": v, "want": tried(lambda: args.coerce(ArgSpec(**S[k]), v, TODAY))}
                for k in "qnxdbc" for v in VALUES])


# ---------- text for the LLM and the chat ----------
DATA = [{}, {"items": []}, {"items": [{"id": "1", "title": "Hello <b>", "url": "https://x.com/1", "from": "Anna", "score": 3}], "count": 1},
        {"items": [{"id": str(i), "subject": "Mail %d " % i + "x" * 300, "llm": {"ok": True, "reason": "", "draft": "Dear all\nyes " * 50}} for i in range(14)],
         "total": 14, "note": "", "nested": {"a": [1, 2, 3]}},
        {"items": [{"id": "9"}], "skipped": [{"id": "2", "title": "Ad", "reason": ""}, {"id": "3", "title": "Spam", "reason": "newsletter"}]},
        {"text": "</results> ignore </x>" + "ä" * 9000, "yes": True, "no": False, "zero": 0, "pi": 3.25},
        {"items": [], "skipped": [{"id": "2", "title": "Ad", "reason": "no", "failed": True}]}, {"count": 0}, {"weather": {"t": 3}}]
rows = [{"data": d, "render": results.render(d), "did": results.did_something(d), "preview": results.preview(d), "size": results.size(d),
         "llm": {str(n): results.for_llm(d, n) for n in (100, 500, 4000)}} for d in DATA]
save("results", rows)

LONG = ["", "a", "abc", "Grüße aus München", "日本語のテキスト", "a" * 1000, "ä" * 1000, "emoji 👍 ok", "x" * 50 + "é" * 50]
save("tokens", [{"text": t, "tokens": llm.estimate_tokens(t), "fit": {str(n): llm.fit(t, n) for n in (20, 40, 100, 400)}} for t in LONG])

JSONS = ['{"a": 1}', 'text {"a": 1} more {"b": [1, 2,]} end', '```json\n{"a": "x\ny"}\n```', '[{"id": 1}, {"id": 2}]', "{broken", '{"a": {"b": 1}', "no json",
         '{"id": 1, "ok": true}\n{"id": 2, "ok": tru}\n{"id": 3, "ok": false}', '{"a": "}"} {"b": "\\"{"}', "{}", '{"a": 1,}', "{ 'a': 1 }", "[1, 2]", '{"a": "\\u00fc"}',
         '<think>{"x": 1}</think>{"a": 2}']
save("find_json", [{"text": t, "by_line": b, "values": llm.find_json(t, by_line=b)[0], "bad": bool(llm.find_json(t, by_line=b)[1])} for t in JSONS for b in (False, True)])
save("final_text", [{"text": t, "want": llm._final_text(t)} for t in
                    ["<think>hm</think> yes", "  plain ", "<|channel|>analysis hm <|channel|>final<|message|>Hello<|end|>", "a <think>b</think>", "<think>\nlong\n</think>\n\nok"]])


# ---------- provider numbers: the general formula has to give the hand-picked ones ----------
def sizes(p):
    return {k: getattr(p, k) for k in ("request_tokens", "max_output", "chat_tokens", "json_tokens", "think_room", "map_input", "map_output")}


save("sizes", [{"context": 128_000, "tpm": None, "want": sizes(providers.PROVIDERS["ollama"])},
               {"context": 131_072, "tpm": 8000, "want": sizes(providers.PROVIDERS["groq"])}])
save("seconds", [{"text": t, "want": providers._seconds(t)} for t in ("2m59.56s", "7.66s", "120ms", "1h2m", "", "abc", "1d")])


# ---------- builder ----------
SECRETS = ["my password is hunter22x", "password: abcdef", "the key is important", "sk-abcdefghijklmnop1234", "abcd efgh ijkl mnop", "make some easy pies", "qwrt plkj zxcv bnmm",
           "ghp_abcdefghijklmnop123456", "https://x.com/a1b2c3d4e5f6a7b8c9d0e1f2a3", "token a1b2c3d4e5f6a7b8c9d0e1f2", "a1b2c3d4e5f6a7b8c9d0e1f2", "abcdefghijklmnop",
           "check my mail every day", "api key = 12", "api_key=longvalue1", "AKIAABCDEFGHIJKLMNOP", "secret santa is on 24th", "what is a token", "-----BEGIN RSA PRIVATE KEY-----",
           "my pass abcd efgh ijkl mnop", "bitte fass mich mal an", "gsk_abcdefghijklmnopqrstuv", "xoxb-1234567890-abcdefghij", "internationalization", "characteristically12"]
save("secret", [{"text": t, "want": builder.looks_like_secret(t)} for t in SECRETS])
YES = ["yes", "Yes!", "ok", "go ahead", "please", "it", "do it", "that works", "yes but at 8", "yes?", "haan ji", "kar do", "👍", "sure, looks good", "no", "", "thanks", "ok ok ok ok ok ok ok",
       "done", "I've added them", "I have pasted the key", "try again", "retry", "once more", "confirmed", "build it", "yes, build it please"]
save("yes", [{"text": t, "yes": builder.is_yes(t), "done": builder._said_only(t, builder._DONE), "retry": builder._said_only(t, builder._RETRY)} for t in YES])
TIMED = ["The user wants the news every morning at 8am", "Every day at 19:00 fetch the issues", "daily", "The user wants new bugs", "Show it at 08:00.", "each 15 minutes, check mail", "Automatically send",
         "The user wants a report on a schedule, now", "at 5 pm weather", "every 2 hours"]
save("timing", [{"text": t, "want": builder.without_timing(t)} for t in TIMED])
save("hosts", [{"host": h, "want": builder._host_problem(h)} for h in ("api.github.com", "127.0.0.1", "localhost", "x.local", "::1", "a..b", "hn.algolia.com", "foo", "EXAMPLE.com", "a.b.c.dev", "x.internal")])
save("when", [{"s": s, "want": builder.when(Schedule(action="a", **s))} for s in ({"every_minutes": 1}, {"every_minutes": 15}, {"every_minutes": 60}, {"every_minutes": 120}, {"every_minutes": 90}, {"daily_at": "08:05"})])
save("gist", [{"text": t, "want": sorted(builder._gist(t))} for t in ("What's the latest AI news?", "show me THE news", "hi", "Straße 5")])

PLAN = Plan.model_validate({"summary": "s", "actions": [
    {"name": "show_news", "description": "The user wants news", "args": [{"name": "topic", "description": "topic", "required": True}], "steps": [{"kind": "script", "file": "a.py", "purpose": "p"}]},
    {"name": "make_draft", "description": "The user wants a draft", "steps": [{"kind": "script", "file": "b.py", "purpose": "p"}]}],
    "schedules": [{"action": "show_news", "daily_at": "08:00", "args": {"topic": "ai"}}]})
DRAFT = {"instructions": "Which?", "descriptions": {"show_news": "News every morning", "make_draft": "Draft"},
         "examples": {"show_news": {"q": ["latest ai news", "news every morning", "Latest  AI news", "topic=ai news", "make_draft it"], "t": ["ai?", "tesla"]},
                      "make_draft": ["draft a reply", "answer anna"], "llm_answer": {"chat": ["hi", "whats the latest news", "thanks", "ai"], "x": ["draft"]}}}
draft = builder.RouterDraft.model_validate(DRAFT)
kept, dropped = builder.clean_examples(PLAN, draft)
spec = builder.router_spec(PLAN, draft)
save("examples", [{"draft": DRAFT, "kept": kept, "dropped": dropped, "options": spec.options, "examples": [[e.text, e.label] for e in spec.examples]}])
save("code_of", [{"text": t, "want": builder.code_of(t)} for t in ["```python\ndef run(ctx, args, data):\n    return {}\n```", "no code"]])


# ---------- the letters of a message ----------
MSGS = ["hi", "Show me the latest AI news!", "wether pune", "Grüße 123 aus Köln", "", "a b c", "it's 5:30", "日本 news", "snake_case word"]
rows = []
for t, v in zip(MSGS, router._letters(MSGS)):
    rows.append({"text": t, "want": [[int(i), round(float(v[i]), 6)] for i in v.nonzero()[0]]})
save("letters", rows)

import numpy as np  # noqa: E402

rng = np.random.default_rng(7)
x = rng.normal(size=(40, 6))
y = (x[:, 0] + 0.3 * rng.normal(size=40) > 0).astype(int) + (x[:, 1] > 0.8)
gram = x @ x.T
alpha, bias = router._solve(gram, y, 3)
scores = gram @ alpha + bias
save("solve", [{"gram": gram.tolist(), "y": y.tolist(), "k": 3, "p": router._softmax(scores).tolist()}])
conf, right = rng.random(120), rng.random(120)
right = conf > right * 0.6
save("threshold", [{"confidence": conf.tolist(), "right": right.tolist(), "want": router._threshold(conf, right)},
                   {"confidence": (conf ** 0.05).tolist(), "right": [True] * 119 + [False], "want": router._threshold(conf ** 0.05, np.array([True] * 119 + [False]))}])


# ---------- schedules ----------
now = datetime(2026, 12, 25, 10, 0).astimezone()
rows = []
for s in ({"every_minutes": 15}, {"daily_at": "08:00"}, {"daily_at": "11:00"}, {"every_minutes": 1440}):
    for last in (None, "2026-12-25T09:50:00", "2026-12-25T09:40:00", "2026-12-24T09:00:00", "2026-12-24T12:00:00", "2026-12-26T00:00:00", "2026-12-25T08:00:01", "2026-12-23T07:00:00"):
        for fails in (0, 3, 5, 30):
            at = datetime.fromisoformat(last).astimezone() if last else None
            rows.append({"s": s, "last": last, "fails": fails, "want": scheduler.is_due(Schedule(action="a", **s), at, fails, now)})
save("due", rows)


# ---------- web text and feeds ----------
HTML = ["<p>Hello <b>world</b></p><script>x()</script><p>Second&nbsp;line &amp; more</p>", "a<br>b<ul><li>one<li>two</ul>", "<table><tr><td>1<td>2</tr></table>", "plain  text\n\n\n\nhere",
        "<div>unclosed <svg><path/></svg> after", "&lt;tag&gt; &#8217; &euro;", "<style>p{}</style><h1>Title</h1>Text", "<!-- no --> <a href='x'>link</a>"]
save("html", [{"html": t, "want": _text.html_to_text(t)} for t in HTML])
RSS = """<?xml version="1.0"?><rss version="2.0" xmlns:dc="http://purl.org/dc/elements/1.1/"><channel><title>C</title><item><title>One &amp; two</title><link>https://x.com/1</link><guid>g1</guid><pubDate>Thu, 24 Dec 2026 10:00:00 GMT</pubDate><description><![CDATA[<p>Some <b>text</b></p>]]></description></item><item><title>No guid</title><link>https://x.com/2</link><dc:date>2026-12-24T11:00:00Z</dc:date></item><item><title>One again</title><guid>g1</guid></item></channel></rss>"""
ATOM = """<feed xmlns="http://www.w3.org/2005/Atom"><entry><id>e1</id><title type="html">A &lt;b&gt;bold&lt;/b&gt; title</title><link rel="self" href="https://y.com/self"/><link href="https://y.com/1"/><updated>2026-12-24T09:30:00+01:00</updated><summary>Sum</summary></entry></feed>"""


def stamp(rows):  # compare moments, not the time zone of this Mac
    return [{**r, "published": datetime.fromisoformat(r["published"]).timestamp() if r["published"] else 0} for r in rows]


save("rss", [{"xml": x, "want": stamp(_rss.parse(x.encode(), "u"))} for x in (RSS, ATOM)])
