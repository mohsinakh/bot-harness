"""The whole harness with everything real except the LLM: real Laya, real scripts in the sandbox, real web app.

    .venv/bin/python tests/standin_server.py      # http://127.0.0.1:8766, its own data folder

The stand-in LLM can build exactly one bot: a Hacker News reader. Use it to try the harness without a key.
"""
from __future__ import annotations

import json
import os
import re
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))
os.environ.setdefault("HARNESS_PORT", "8766")
os.environ.setdefault("HARNESS_DATA_DIR", tempfile.mkdtemp(prefix="harness-standin-"))

from harness import events, llm as real_llm, server  # noqa: E402
from harness.testing import FakeLLM  # noqa: E402

API = "https://hacker-news.firebaseio.com/v0"
TOP = f'''```python
def run(ctx, args, data):
    limit = min(int(args.get("limit", 5)), 20)
    items = []
    for sid in ctx.http.get("{API}/topstories.json").json()[:limit]:
        s = ctx.http.get(f"{API}/item/{{sid}}.json").json() or {{}}
        items.append({{"id": str(sid), "title": s.get("title", ""), "score": s.get("score", 0), "url": s.get("url", "")}})
    return {{"items": items}}
```'''
SEARCH = '''```python
def run(ctx, args, data):
    r = ctx.http.get("https://hn.algolia.com/api/v1/search", params={"query": args["topic"], "tags": "story", "hitsPerPage": 5})
    return {"items": [{"id": h["objectID"], "title": h.get("title") or "", "score": h.get("points") or 0, "url": h.get("url") or ""} for h in r.json()["hits"]]}
```'''
SAVE = '''```python
def run(ctx, args, data):
    seen = set(ctx.state.get("saved", []))
    new = [i for i in data.get("items", []) if i["id"] not in seen]
    ctx.state.set("saved", (list(seen) + [i["id"] for i in new])[-500:])
    return {"items": new, "saved": len(new)}
```'''
PLAN = {
    "summary": "Reads the top stories on Hacker News, finds stories on a topic, and keeps a reading list of the good ones.",
    "needs": [{"key": "taste", "kind": "setting", "label": "What you like", "why": "Used to pick stories for the list",
               "value": "AI, programming, science"}],
    "hosts": ["hacker-news.firebaseio.com", "hn.algolia.com"],
    "actions": [
        {"name": "show_top_stories", "description": "The user wants to see the current top stories on Hacker News",
         "args": [{"name": "limit", "type": "integer", "description": "how many stories", "default": 5}],
         "steps": [{"kind": "script", "file": "top_stories.py", "effect": "read",
                    "purpose": "Get the newest top stories. Everything, remember nothing."}]},
        {"name": "find_stories", "description": "The user wants Hacker News stories about a topic",
         "args": [{"name": "topic", "type": "string", "description": "the topic to look for", "required": True}],
         "steps": [{"kind": "script", "file": "find_stories.py", "effect": "read",
                    "purpose": "Search stories on args.topic. Everything, remember nothing."}]},
        {"name": "update_reading_list", "description": "The user wants good new stories picked and put on the reading list",
         "steps": [{"kind": "script", "file": "new_top_stories.py", "effect": "read", "purpose": "Get 10 top stories. Everything, remember nothing."},
                   {"kind": "llm", "instructions": "ok if the story fits the setting taste. Say why.", "output_fields": {"why": "one short sentence"}},
                   {"kind": "script", "file": "save_list.py", "effect": "read", "only_ok": True, "purpose": "Remember the ids of new stories."}]}],
    "schedules": [{"action": "update_reading_list", "daily_at": "08:00"}],
    "assumptions": ["Stories are read from the public Hacker News pages"],
    "test_args": {"find_stories": {"topic": "python"}},
}


def router(_):
    """The same kind of examples the real LLM is asked for."""
    top = """show top stories|top stories|what's on hacker news|hn front page|whats trending on hn|any good stories today|top 10 pls|show me 5 top posts|what is popular right now|hacker news today|give me the headlines|front page?|latest top posts|aaj ka top news dikhao|top stries|what are people reading on HN|show the best 3 stories|list the current top stories|anything interesting on hn|update me on hacker news"""
    find = """find stories about rust|anything about openai?|search for postgres|stories on climate|look up python news|is there something about the iphone|find posts about startups|search hn for linux kernel|articles about space|show me stories about databases|kuch AI ke bare me dhundo|find 'quantum computing'|any posts on kubernetes|what does hn say about apple|search compilers|news about nvidia|look for security breaches|find me something on game engines|stories mentioning tesla|serch for javascript"""
    save = """update my reading list|add good stories to my list|pick stories for me|refresh the reading list|save the good ones|choose what i should read|make my reading list|put new stories on the list|reading list update karo|pick today's reads|select stories i would like|fill my list|update list|get my reads ready|build today's reading list|save new stories i'd like|find what fits my taste and save it|curate stories for me|prepare my reading list|add new picks"""
    chat = """hi|hello|thanks|thank you!|ok|cool|who are you|what can you do|how do you pick stories|what is hacker news|who made hacker news|why is the sky blue|tell me a joke|what's 12*9|can you post on hn for me|delete my list|that story was great|how often do you run|what does the score mean|good morning|bye|kaise ho|write a poem about code|what is a reading list|explain what rust is|are you an ai|can you send me an email|what's the weather|i liked the second one|nice work"""
    return {"instructions": "Which action should handle this message to a Hacker News bot?",
            "descriptions": {"show_top_stories": "The user wants the current top stories.",
                             "find_stories": "The user wants stories about a given topic.",
                             "update_reading_list": "The user wants stories picked and saved to the reading list.",
                             "llm_answer": "Greetings, small talk, questions about the bot or general knowledge."},
            "examples": {"show_top_stories": top.split("|"), "find_stories": find.split("|"),
                         "update_reading_list": save.split("|"), "llm_answer": chat.split("|")}}


def script(messages):
    name = re.search(r"The file to write: (\w+\.py)", messages[-1]["content"]).group(1)
    return {"top_stories.py": TOP, "find_stories.py": SEARCH, "save_list.py": SAVE,
            "new_top_stories.py": TOP.replace('args.get("limit", 5)', "10")}[name]


def arguments(messages):
    text = messages[-1]["content"]
    m = re.search(r"\b(?:about|on|for|of)\s+(.+?)[?.!]*$", text, re.I)
    return {"topic": m.group(1) if m else None}


def answer(messages):
    """What the real LLM would phrase; here just the titles from the results it was given."""
    titles = re.findall(r'"title": ?"((?:[^"\\]|\\.)*)"', messages[-1]["content"])[:10]
    return "\n".join(f"- {t}" for t in titles) or "The script found nothing."


class StandInLLM(FakeLLM):
    """Counts its calls like the real client, so the chat shows where an LLM would have been used."""

    def _count(self, purpose):
        usage = events.current().get("usage")
        if usage is not None:
            usage.append({"purpose": purpose, "prompt_tokens": None, "completion_tokens": None, "ms": 0.0})

    def _answer(self, purpose, messages):
        self._count(purpose)
        return super()._answer(purpose, messages)

    def map_items(self, items, *args, **kw):
        self._count("run.map")
        return super().map_items(items, *args, **kw)


def main():
    fake = StandInLLM(**{
        "setup.scope": lambda m: {"verdict": "clear", "summary": PLAN["summary"], "assumptions": PLAN["assumptions"]},
        "setup.plan": lambda m: json.loads(json.dumps(PLAN)), "setup.write_script": script, "setup.router": router,
        "setup.verify": {"ok": True, "problems": []},
        "run.route": {"option": "llm_answer"}, "run.args": arguments,
        "run.map": lambda i: {"ok": bool(re.search(r"\b(AI|LLM|code|program|python|rust|science|model)", i["title"], re.I)),
                              "reason": "judged by the stand-in", "why": "It matches your taste."},
        "run.chat": "This is the stand-in LLM. The real one would chat with you here.",
        "run.answer": answer})
    real_llm.LLM = lambda: fake
    events.log("standin.start")
    server.main()


if __name__ == "__main__":
    main()
