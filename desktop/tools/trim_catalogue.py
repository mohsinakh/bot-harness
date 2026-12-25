"""Makes core/data/models.json.gz, the model list that ships with the app, from https://models.dev/api.json (MIT).

Run: python3 -I trim_catalogue.py models_dev.json ../core/data/models.json.gz
The app reads the full file itself when the user refreshes the list; core/src/catalogue.rs trims it the same way.
"""
import gzip
import json
import sys


def trim(source: dict) -> dict:
    out = {}
    for pid, p in source.items():
        models = {}
        for mid, m in p["models"].items():
            limit, cost = m.get("limit") or {}, m.get("cost") or {}
            if "text" not in (m.get("modalities") or {}).get("output", ["text"]) or not limit.get("context"):
                continue
            effort = next((o.get("values") for o in m.get("reasoning_options") or [] if o.get("type") == "effort"), None)
            row = {"name": m.get("name"), "context": limit["context"], "output": limit.get("output"), "input": limit.get("input"),
                   "in": cost.get("input"), "out": cost.get("output"), "cached": cost.get("cache_read"),
                   "reasoning": m.get("reasoning"), "temperature": m.get("temperature"), "json": m.get("structured_output"), "effort": effort,
                   "released": m.get("release_date"), "old": m.get("status") == "deprecated" or None}
            models[mid] = {k: v for k, v in row.items() if v is not None}
        if models:
            row = {"name": p["name"], "api": p.get("api"), "npm": p.get("npm"), "env": p.get("env"), "doc": p.get("doc")}
            out[pid] = {**{k: v for k, v in row.items() if v is not None}, "models": models}
    return out


if __name__ == "__main__":
    with open(sys.argv[1], encoding="utf-8") as f:
        data = trim(json.load(f))
    raw = json.dumps(data, separators=(",", ":"), ensure_ascii=False).encode()
    with open(sys.argv[2], "wb") as f:
        f.write(gzip.compress(raw, 9, mtime=0))
    print(len(data), "providers,", sum(len(p["models"]) for p in data.values()), "models,", len(raw), "bytes unpacked")
