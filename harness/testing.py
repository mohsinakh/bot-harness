"""Stand-ins so every component can be tested without a key and without loading Laya."""
from __future__ import annotations

from typing import Any, Callable

from .models import RouteDecision, RouterSpec


class FakeLLM:
    """Same surface as harness.llm.LLM. on[purpose] = a value, or a function of the messages."""

    def __init__(self, **on: Any):
        self.on: dict[str, Any] = {k.replace("__", "."): v for k, v in on.items()}
        self.calls: list[dict] = []

    def _answer(self, purpose: str, messages: list[dict]) -> Any:
        self.calls.append({"purpose": purpose, "messages": messages})
        if purpose not in self.on:
            raise AssertionError(f"FakeLLM has no answer for purpose {purpose!r}")
        v = self.on[purpose]
        if isinstance(v, list):  # a queue: one answer per call
            v = v.pop(0)
        return v(messages) if callable(v) else v

    def chat(self, messages, *, purpose, think="low", max_tokens=None) -> str:
        return str(self._answer(purpose, messages))

    def json(self, messages, schema, *, purpose, think="low", retries=2, max_tokens=None):
        v = self._answer(purpose, messages)
        return v if isinstance(v, schema) else schema.model_validate(v)

    def map_items(self, items, instructions, output_fields, *, purpose="run.map", context="") -> list[dict]:
        fn: Callable = self.on.get(purpose) or (lambda i: {"ok": True, "reason": "", **{k: f"<{k}>" for k in output_fields}})
        self.calls.append({"purpose": purpose, "items": items})
        return [{**i, "llm": fn(i)} for i in items]

    def status(self) -> dict:
        return {"key_present": True, "model": "fake", "ok": True, "detail": "stand-in LLM"}


class FakeRouter:
    """Same surface as harness.router.Router. Routes by keyword: {word: label}."""

    def __init__(self, words: dict[str, str] | None = None):
        self.words = words or {}
        self.trained: list[str] = []

    def train(self, bot_id: str, spec: RouterSpec) -> RouterSpec:
        self.trained.append(bot_id)
        spec.report = {"test_accuracy": 1.0, "threshold": 0.5, "method": "fake"}
        return spec

    def route(self, bot_id: str, spec: RouterSpec, text: str) -> RouteDecision:
        for w, label in self.words.items():
            if w in text.lower():
                return RouteDecision(label=label, confidence=0.99, route="auto")
        return RouteDecision(label="llm_answer", confidence=0.9, route="auto")

    def status(self) -> dict:
        return {"loaded": True, "device": "fake", "ok": True}
