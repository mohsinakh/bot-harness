"""The shared data contracts. Every component imports these; change them only by agreement."""
from __future__ import annotations

from datetime import datetime, timezone
from typing import Annotated, Any, Literal, Union

from pydantic import BaseModel, ConfigDict, Field, field_validator, model_validator

NAME = r"^[a-z][a-z0-9_]{1,39}$"


def now() -> str:
    return datetime.now(timezone.utc).isoformat(timespec="milliseconds")


class Strict(BaseModel):
    model_config = ConfigDict(extra="forbid")


# ---------- what a bot needs from the user ----------
class Need(Strict):
    """One thing the user must grant or choose before the bot is built."""
    key: str = Field(description="secret: the UPPER_CASE name in keys.env. Others: snake_case")
    kind: Literal["secret", "setting", "folder"]
    label: str
    why: str = ""
    required: bool = True
    access: Literal["read", "write"] = "read"  # folders only
    value: Any = None  # chosen or default value. ALWAYS None for secrets.

    @model_validator(mode="after")
    def _no_secret_values(self):
        if self.kind == "secret" and self.value is not None:
            raise ValueError("a secret's value must never be stored in the bot")
        return self


class Schedule(Strict):
    """Exactly one of every_minutes / daily_at (local time)."""
    action: str
    every_minutes: int | None = Field(default=None, ge=1, le=10080)
    daily_at: str | None = Field(default=None, pattern=r"^([01]\d|2[0-3]):[0-5]\d$")
    args: dict[str, Any] = {}
    enabled: bool = True

    @model_validator(mode="after")
    def _one(self):
        if (self.every_minutes is None) == (self.daily_at is None):
            raise ValueError("set exactly one of every_minutes or daily_at")
        return self


# ---------- what a bot can do ----------
class ArgSpec(Strict):
    name: str = Field(pattern=NAME)
    type: Literal["string", "integer", "number", "boolean", "date"] = "string"
    description: str
    required: bool = False
    default: Any = None
    enum: list[str] | None = None


class ScriptStep(Strict):
    kind: Literal["script"] = "script"
    file: str = Field(pattern=r"^[a-z][a-z0-9_]{0,39}\.py$", description="a file in the bot's scripts/ folder")
    purpose: str = Field(description="exactly what run(ctx, args, data) must do and return")
    effect: Literal["read", "write"] = "read"  # write = changes something outside the bot's own folder
    only_ok: bool = False  # receive only the items the previous llm step flagged ok


class LLMStep(Strict):
    """Hard-coded batching: as many data["items"] as fit go into one request.

    Every item comes back with item["llm"] = {"ok": bool, "reason": str, **output_fields}.
    """
    kind: Literal["llm"] = "llm"
    instructions: str
    output_fields: dict[str, str] = Field(description="field name to description, e.g. {'draft': 'reply text'}")


Step = Annotated[Union[ScriptStep, LLMStep], Field(discriminator="kind")]


class Action(Strict):
    name: str = Field(pattern=NAME)
    description: str = Field(description="what the user wants when this action is right; Laya reads it")
    args: list[ArgSpec] = []
    steps: list[Step] = Field(min_length=1)

    @field_validator("name")
    @classmethod
    def _reserved(cls, v):
        if v == "llm_answer":
            raise ValueError("llm_answer is reserved")
        return v


class Plan(Strict):
    summary: str
    needs: list[Need] = []
    hosts: list[str] = Field(default=[], description="hostnames ctx.http may call, e.g. api.github.com")
    actions: list[Action] = Field(min_length=1, max_length=14)
    schedules: list[Schedule] = []
    assumptions: list[str] = []

    @model_validator(mode="after")
    def _consistent(self):
        names = [a.name for a in self.actions]
        if len(set(names)) != len(names):
            raise ValueError("action names must be unique")
        for s in self.schedules:
            if s.action not in names:
                raise ValueError(f"schedule names an unknown action {s.action!r}")
        for a in self.actions:
            if not any(isinstance(s, ScriptStep) for s in a.steps):
                raise ValueError(f"action {a.name!r} has no script step")
            if isinstance(a.steps[0], LLMStep):
                raise ValueError(f"action {a.name!r} must start with a script step")
        files: dict[str, ScriptStep] = {}
        for a in self.actions:
            for s in a.steps:
                if isinstance(s, ScriptStep):
                    if s.file in files and files[s.file].effect != s.effect:
                        raise ValueError(f"{s.file} is used with two different effects")
                    files.setdefault(s.file, s)
        return self

    def scripts(self) -> dict[str, ScriptStep]:
        return {s.file: s for a in self.actions for s in a.steps if isinstance(s, ScriptStep)}


# ---------- Laya ----------
class RouteExample(Strict):
    text: str
    label: str


class RouterSpec(Strict):
    """The 'Laya prompt': the question, one description per option, and examples to adapt on."""
    instructions: str = "Which action should handle this user message?"
    options: dict[str, str]
    examples: list[RouteExample] = []
    report: dict[str, Any] = {}  # filled by Router.train

    @model_validator(mode="after")
    def _opts(self):
        if "llm_answer" not in self.options:
            raise ValueError("options must include llm_answer")
        if len(self.options) > 15:
            raise ValueError("at most 15 options")
        bad = {e.label for e in self.examples} - set(self.options)
        if bad:
            raise ValueError(f"examples use unknown labels {sorted(bad)}")
        return self


class RouteDecision(Strict):
    label: str
    confidence: float
    route: Literal["auto", "review"]  # review = not sure enough, the engine asks the LLM to pick
    source: Literal["laya", "llm", "rule"] = "laya"
    probabilities: dict[str, float] = {}
    ms: float = 0.0


# ---------- running ----------
class ScriptResult(Strict):
    ok: bool
    data: dict[str, Any] = {}
    error: str | None = None        # short and readable; full traceback is in `traceback`
    traceback: str | None = None
    logs: list[str] = []
    state_patch: dict[str, Any] = {}  # staged ctx.state changes; committed only when the run succeeds
    ms: float = 0.0


class RunResult(Strict):
    run_id: str
    bot_id: str
    action: str
    ok: bool
    dry_run: bool = False
    data: dict[str, Any] = {}
    error: str | None = None
    ms: float = 0.0


# ---------- the bot ----------
Status = Literal["scoping", "awaiting_confirm", "awaiting_access", "building", "verifying",
                 "training", "ready", "failed"]


class Bot(Strict):
    id: str
    name: str
    purpose: str = ""
    status: Status = "scoping"
    status_detail: str = ""
    asked_question: bool = False  # the builder may ask one clarifying question, then must propose
    plan: Plan | None = None
    router: RouterSpec | None = None
    created_at: str = Field(default_factory=now)
    updated_at: str = Field(default_factory=now)


class Message(Strict):
    seq: int = 0
    ts: str = Field(default_factory=now)
    role: Literal["user", "bot", "system"]
    kind: Literal["text", "plan", "progress", "run", "error"] = "text"
    text: str
    data: dict[str, Any] = {}  # plan: {"plan": Plan}; run: {"run_id", "action", "route", ...}
