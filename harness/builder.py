"""Sets a bot up: scope -> plan -> one confirmation -> keys -> scripts -> test run -> Laya prompt -> ready.

The order is a hard-coded state machine. The LLM only fills in schemas and writes script files; every answer is
checked in code. bot_dir/setup.json holds the running phase, so retry() continues after a failure or a restart.
"""
from __future__ import annotations

import ast
import copy
import fcntl
import hashlib
import ipaddress
import json
import os
import re
import time
import traceback
from datetime import date
from pathlib import Path
from typing import Annotated, Any, Callable, Literal

from pydantic import BaseModel, BeforeValidator, Field, ValidationError, WithJsonSchema, model_validator

from . import args as arglib
from . import checker, config, events, keys, prompts, providers, results, runner, sdk, store
from .llm import CUT_OFF, LLMError, LLMKeyMissing
from .models import (NAME, Action, ArgSpec, Bot, LLMStep, Need, Plan, RouteExample, RouterSpec, RunResult, Schedule,
                     ScriptStep)
from .prompts import llm_note, without_note

MAX_FIXES = 3        # per script: for what the checker finds, and again for what goes wrong in a run
PLAN_TRIES = 3
MIN_EXAMPLES = 4     # per router option, topped up with fixed examples
FEW_EXAMPLES = 8     # below this the router never acts without review, so one more LLM call pays off
NETWORK_WAIT_S = 3

STATUS = {"scope": "scoping", "plan": "scoping", "revise": "scoping",
          "build": "building", "verify": "verifying", "train": "training"}

FIRST_QUESTION = ("What should this bot do? One or two sentences are enough, for example: "
                  "“Check my Gmail every 15 minutes and prepare draft replies to mails that need an answer.”")
SECRET_PLACEHOLDER = "[removed: this looked like a password or key]"


# ---------- what the LLM fills in ----------
class Scope(BaseModel):
    verdict: Literal["clear", "question", "unsupported"]
    summary: str = Field(min_length=1, description="one or two plain sentences to the user")
    question: str = Field(default="", description="only for verdict question")
    closest: str = Field(default="", description="only for verdict unsupported")
    assumptions: list[str] = []


class PlanDraft(Plan):
    """A Plan as an LLM writes it: harmless slips are corrected here instead of costing another call."""
    test_args: dict[str, dict[str, Any]] = Field(default={}, description="action name to argument values for the test run")

    @model_validator(mode="before")
    @classmethod
    def _tidy(cls, d: Any) -> Any:
        if not isinstance(d, dict):
            return d
        d = copy.deepcopy({k: v for k, v in d.items() if v is not None})
        d["hosts"] = [re.sub(r"^https?://", "", str(h).strip().lower()).split("/")[0] for h in d.get("hosts") or []]
        for need in d.get("needs") or []:
            if isinstance(need, dict) and need.get("kind") == "secret":
                need["value"] = None
        for action in d.get("actions") or []:
            for step in (action.get("steps") or []) if isinstance(action, dict) else []:
                if not isinstance(step, dict):
                    continue
                step.setdefault("kind", "script" if "file" in step else "llm")
                known = ScriptStep if step["kind"] == "script" else LLMStep
                for extra in set(step) - set(known.model_fields):
                    del step[extra]
                if isinstance(step.get("file"), str) and not step["file"].endswith(".py"):
                    step["file"] += ".py"
        return d


class Revision(BaseModel):
    reply: str = Field(min_length=1, description="one to three sentences to the user")
    plan: PlanDraft | None = Field(default=None, description="the complete changed plan, or null if nothing changes")


class Doubt(BaseModel):
    file: str = Field(default="", description="the script that has to change")
    problem: str


class Verdict(BaseModel):
    ok: bool
    problems: list[Doubt] = []


def _in_one_list(options: Any) -> Any:
    """Groups make the LLM write every form of message. For Laya they are one list per option."""
    if not isinstance(options, dict):
        return options
    return {name: [t for rows in x.values() for t in rows] if isinstance(x, dict) else x for name, x in options.items()}


_GROUPS = {"type": "object", "description": "option name to group name to example messages", "additionalProperties": {
    "type": "object", "additionalProperties": {"type": "array", "items": {"type": "string"}}}}


class RouterDraft(BaseModel):
    instructions: str = ""
    descriptions: dict[str, str] = Field(description="option name to description")
    examples: Annotated[dict[str, list[str]], BeforeValidator(_in_one_list), WithJsonSchema(_GROUPS)]


# ---------- what the builder remembers ----------
class Setup(BaseModel):
    phase: str = ""                          # running or failed phase; "" = waiting for the user, or done
    question: str = ""                       # the clarifying question that is open
    offer: str = ""                          # the closest possible thing, offered for an unsupported request
    talk: list[tuple[str, str]] = []         # (what the bot asked, what the user answered)
    summary: str = ""
    assumptions: list[str] = []
    change: str = ""                         # the plan change being applied
    back: str = ""                           # the status to return to when that was only a question
    test_args: dict[str, dict[str, Any]] = {}
    written: dict[str, str] = {}             # file -> fingerprint of the job it was written for
    fixes: dict[str, int] = {}               # "check file.py" and "run file.py" -> repairs used


class SetupFailed(Exception):
    def __init__(self, reason: str, detail: str = "", resume: str = ""):
        super().__init__(reason)
        self.reason, self.detail, self.resume = reason, detail, resume


class NeedsUser(Exception):
    """Only the user can fix this: a refused password, a missing folder."""


# ---------- reading the user's words without an LLM ----------
_WEAK_YES = set("it that do please thanks thank you hai kar looks k".split())
_YES = _WEAK_YES | set("yes y yep yeah yup ok okay sure go ahead confirm confirmed good great fine perfect lgtm works "
                       "build start proceed haan haa han ji theek thik karo si oui ja 👍 ✅".split())
_DONE = _YES | set("done added pasted saved finished ready i have i've them the keys key filled ho gaya hogaya".split())
_RETRY = set("retry try again once more".split())


def _said_only(text: str, words: set[str]) -> bool:
    said = re.findall(r"[^\W_]+(?:'\w+)?|👍|✅", text.lower())
    return "?" not in text and 0 < len(said) <= 6 and set(said) <= words


def is_yes(text: str) -> bool:
    """A clear yes and nothing else. Anything more is a change request."""
    said = set(re.findall(r"[^\W_]+|👍|✅", text.lower()))
    return _said_only(text, _YES) and (bool(said - _WEAK_YES) or {"do", "it"} <= said or {"kar", "do"} <= said)


_KNOWN_KEY = re.compile(r"\b(?:sk|pk|rk|ghp|gho|ghs|github_pat|glpat|xox[abeprs]|hf|ntn|gsk)[-_][A-Za-z0-9_\-]{16,}"
                        r"|\bAKIA[A-Z0-9]{16}|\bAIza[\w\-]{30,}|\beyJ[\w\-]{10,}\.[\w\-]{10,}|-----BEGIN [A-Z ]*PRIVATE KEY")
_NAMED_KEY = re.compile(r"(?:password|passwd|passcode|api[ _-]?key|token|secret)\w*\s*"
                        r"(?:[=:]\s*(?=\S{6})|\bis\s+(?=\S*\d)(?=\S*[a-z])(?=\S{6}))", re.I)
_APP_PASSWORD = re.compile(r"(?<![a-z])([a-z]{4}) ([a-z]{4}) ([a-z]{4}) ([a-z]{4})(?![a-z])")
_SECRET_WORD = re.compile(r"\b(?:password|passcode|pass|key|token|secret)\b", re.I)


def looks_like_secret(text: str) -> bool:
    """A password or key pasted into the chat. A wrong alarm is cheap, a leaked key is not."""
    if _KNOWN_KEY.search(text) or _NAMED_KEY.search(text):
        return True
    named, words = bool(_SECRET_WORD.search(text)), text.split()
    app = _APP_PASSWORD.search(text)  # Google shows it as four groups of four letters
    if app and (named or any(not re.search(r"[aeiouy]", g) for g in app.groups())):
        return True
    if len(words) == 1 and re.fullmatch(r"[a-z]{16}", words[0]):
        return True
    for w in words:
        if "://" in w or "@" in w or w.startswith(("/", "~")) or not (named or len(words) == 1):
            continue
        for run in re.findall(r"[A-Za-z0-9]{20,}", w):
            if sum(c.isdigit() for c in run) >= 3 and sum(c.isalpha() for c in run) >= 4:
                return True
    return False


# ---------- checks on the plan and on the user's choices ----------
def _true_path(p: Path) -> Path:
    """The one real name of a folder. macOS also reaches ~/.ssh as ~/.SSH and /System/Volumes/Data/Users/me/.ssh."""
    fd = os.open(p, os.O_RDONLY)
    try:
        return Path(os.fsdecode(fcntl.fcntl(fd, fcntl.F_GETPATH, bytes(1024)).split(b"\0")[0]))
    finally:
        os.close(fd)


def folder_problem(text: str) -> tuple[str, str]:
    """(absolute path, "") for a folder a bot may use, or ("", why not)."""
    p = Path(text).expanduser()
    if not p.is_absolute():
        return "", f"“{text}” is not a full path. Write it like ~/Documents/notes"
    try:
        p, home = _true_path(p) if p.is_dir() else p, _true_path(Path.home())
    except OSError:
        return "", f"macOS does not let the harness open {p}"
    why = runner.folder_problem(str(p))  # must exist, and be neither the home folder nor the harness itself
    if why:
        return "", why
    if p.is_relative_to(home):
        top = p.relative_to(home).parts[0]
        if top.startswith(".") or top == "Library":
            return "", f"~/{top} holds private settings and keys, so a bot may not use it."
    return str(p), ""


def _script_steps(plan: Plan) -> list[tuple[Action, ScriptStep]]:
    return [(a, s) for a in plan.actions for s in a.steps if isinstance(s, ScriptStep)]


def _users_of(plan: Plan, file: str) -> list[Action]:
    return [a for a in plan.actions if any(isinstance(s, ScriptStep) and s.file == file for s in a.steps)]


def add_helper_secrets(plan: Plan, helper: str) -> None:
    """The logins that the ctx helpers use are known, so no LLM has to name them."""
    wanted = sdk.HELPER_SECRETS[helper]
    made_up = re.compile(rf"({helper}|google|e?mail|imap)_", re.I)
    plan.needs = [n for n in plan.needs if n.kind != "secret" or n.key in wanted or not made_up.match(n.key)]
    have = {n.key for n in plan.needs}
    plan.needs += [Need(key=k, kind="secret", label=k.replace("_", " ").capitalize(), why=why)
                   for k, why in wanted.items() if k not in have]


def approve_setting_hosts(plan: Plan) -> None:
    """An address the user sees and confirms on the card is an approved host. Scripts can only use https."""
    for n in plan.needs:
        if n.kind != "setting":
            continue
        if isinstance(n.value, str):
            n.value = re.sub(r"^\s*http://", "https://", n.value)
        for value in n.value if isinstance(n.value, list) else [n.value]:
            m = re.match(r"https://([^/:?#\s]+)", value.strip()) if isinstance(value, str) else None
            if m and m[1].lower() not in plan.hosts:
                plan.hosts.append(m[1].lower())


_TIMING = re.compile(r"\b(?:every|each)\s+(?:\d+\s+)?(?:day|morning|noon|afternoon|evening|night|week|hour|minute)s?\b"
                     r"(?:\s+at\s+\d{1,2}(?::\d\d)?\s*(?:am|pm)?\b)?|\b(?:daily\s+)?at\s+\d{1,2}(?::\d\d|\s*(?:am|pm))"
                     r"(?:\s*(?:am|pm))?\b|\bdaily\b|\bautomatically\b|\bon a schedule\b", re.I)


def without_timing(description: str) -> str:
    """Laya compares a message with this text, and nobody types "at 08:00" when asking for the news."""
    text = re.sub(r"\s+([,.])", r"\1", " ".join(_TIMING.sub(" ", description).split())).lstrip(" ,.")
    return text[:1].upper() + text[1:] if text.strip(" ,.") else description


def ask_instead_of_guessing(plan: PlanDraft, said: str) -> None:
    """A topic the user never mentioned is a guess. Without it the bot asks, and a schedule keeps the value."""
    for a in plan.actions:
        texts = [x for x in a.args if x.type == "string" and not x.enum]
        guess = str(texts[0].default or "").strip() if len(texts) == 1 else ""
        if not guess or guess.lower() in ("all", "any", "*") or guess.lower() in said.lower():
            continue
        x = texts[0]
        x.default, x.required = None, True
        plan.test_args.setdefault(a.name, {}).setdefault(x.name, guess)
        for s in plan.schedules:
            if s.action == a.name:
                s.args.setdefault(x.name, guess)


_FILE_WORDS = re.compile(r"\b(?:files?|folders?|director(?:y|ies)|sav(?:e|es|ed|ing)|store|export|write down|notes?|log|"
                         r"downloads?|documents?|desktop|txt|csv|md|markdown|datei(?:en)?|ordner|archivos?|carpeta|fichiers?|"
                         r"dossier)\b|~/|/Users/", re.I)


def unasked_files(plan: Plan, said: str) -> list[str]:
    """Worth one more try, but no reason to give up: the user may have asked in words this list does not know."""
    folders = [n.key for n in plan.needs if n.kind == "folder" and n.access == "write"]
    if not folders or _FILE_WORDS.search(said):
        return []
    return [f"the plan writes files into {', '.join(folders)}, but the REQUEST does not seem to ask for a file. Results "
            "always appear in the chat. Remove the folder and the step that writes files, unless the user really wants a file"]


def complete_plan(plan: PlanDraft, said: str = "") -> None:
    """Settle in code what needs no judgement. said = everything the user wrote about this bot."""
    ask_instead_of_guessing(plan, said)
    for a in plan.actions:
        a.description = without_timing(a.description)
    for a in plan.actions:
        judged = False
        for s in a.steps:
            if isinstance(s, LLMStep):
                judged = True
            else:  # nothing the LLM rejected may ever be written
                s.only_ok = judged and (s.only_ok or s.effect == "write")
    purposes = "\n".join(s.purpose for _, s in _script_steps(plan))
    for helper in sdk.HELPER_SECRETS:
        if re.search(rf"\b{helper}\b", purposes, re.I):
            add_helper_secrets(plan, helper)
    for n in plan.needs:
        if n.kind == "folder" and n.value is not None:
            n.value = folder_problem(str(n.value))[0] or None  # then the user picks one on the card
    approve_setting_hosts(plan)
    uses_llm = any(isinstance(s, LLMStep) for a in plan.actions for s in a.steps)
    private = any(n.kind in ("secret", "folder") for n in plan.needs)
    plan.assumptions = without_note(plan.assumptions) + ([llm_note()] if uses_llm or private else [])


def _host_problem(host: str) -> str:
    try:
        ipaddress.ip_address(host)
        return f"host {host}: use a public host name, not an address"
    except ValueError:
        pass
    if not re.fullmatch(r"(?:[a-z0-9](?:[a-z0-9-]*[a-z0-9])?\.)+[a-z]{2,}", host) or \
            host.endswith((".local", ".internal", ".localhost")):
        return f"host {host!r} is not a public host name such as api.github.com"
    return ""


def schedule_problems(plan: Plan, schedules: list[Schedule]) -> list[str]:
    actions = {a.name: a for a in plan.actions}
    out = []
    for s in schedules:
        if s.action not in actions:
            out.append(f"the schedule names an unknown action {s.action}")
            continue
        try:
            missing = arglib.complete(actions[s.action].args, s.args, date.today())[1]
        except ValueError as e:
            out.append(f"the schedule for {s.action}: {e}")
            continue
        if missing:
            out.append(f"the schedule for {s.action} must set args for: {', '.join(m.name for m in missing)}")
    return out


def plan_problems(plan: Plan) -> list[str]:
    """What the schema cannot see. Plain words, because they go back to the LLM."""
    out = [p for p in map(_host_problem, plan.hosts) if p]
    folders = [n for n in plan.needs if n.kind == "folder"]
    first: dict[str, ScriptStep] = {}
    for a, s in _script_steps(plan):
        if first.setdefault(s.file, s).purpose.strip() != s.purpose.strip():
            out.append(f"{s.file} is used with two different purposes. Use the same purpose, or two file names")
        writes = re.search(r"files\.write|create_draft|http\.post", s.purpose)
        if writes and s.effect == "read":
            out.append(f'{s.file} in {a.name} uses {writes[0]}, so its effect must be "write"')
        if "ctx.files" in s.purpose and not folders:
            out.append(f"{s.file} uses ctx.files, but needs has no folder")
        elif "files.write" in s.purpose and not any(n.access == "write" for n in folders):
            out.append(f'{s.file} writes files, but no folder in needs has "access": "write"')
        if re.search(r"ctx\.(http|rss)", s.purpose) and not plan.hosts:
            out.append(f"{s.file} calls a web address, but hosts is empty")
    for file, s in first.items():
        users = [a.name for a in _users_of(plan, file)]
        if len(users) > 1 and re.search(r"ctx\.state|\bremember(?!s? nothing)|already (?:seen|handled)|since the last run", s.purpose, re.I):
            out.append(f"{file} remembers what it has handled, but {' and '.join(users)} both use it, so one would hide "
                       "things from the other. Give each its own file, and let an action that only shows things remember nothing")
    wanted = [n.key for n in plan.needs]
    out += [f"needs lists {k} twice" for k in sorted({k for k in wanted if wanted.count(k) > 1})]
    for n in plan.needs:
        if not re.fullmatch(r"[A-Z][A-Z0-9_]*" if n.kind == "secret" else NAME, n.key):
            out.append(f"needs key {n.key!r} must be " + ("UPPER_CASE" if n.kind == "secret" else "snake_case"))
        if n.kind == "setting" and re.search(r"password|passcode|secret|token|api_?key", n.key, re.I):
            out.append(f'{n.key} is a secret: use "kind": "secret" and an UPPER_CASE key')
    for a in plan.actions:
        for x in a.args:
            if x.default is not None:
                try:
                    arglib.coerce(x, x.default, date.today())
                except ValueError as e:
                    out.append(f"action {a.name}, default of {e}")
    return out + schedule_problems(plan, plan.schedules)


def unused_settings(plan: Plan, sources: dict[str, str]) -> list[Need]:
    """Settings on the card that change nothing, because no script reads them and no llm step mentions them."""
    used = "\n".join([*sources.values(), *(s.instructions for a in plan.actions for s in a.steps if isinstance(s, LLMStep))])
    return [n for n in plan.needs if n.kind == "setting" and not re.search(rf"\b{re.escape(n.key)}\b", used)]


def _typed(old: Any, value: Any) -> Any:
    """The user's value in the type of the proposed one, or ValueError in plain words."""
    if isinstance(old, list):
        rows = value if isinstance(value, list) else re.split(r"[\n,]", str(value))
        return [str(r).strip() for r in rows if str(r).strip()]
    kind = "boolean" if isinstance(old, bool) else "integer" if isinstance(old, int) else \
        "number" if isinstance(old, float) else "string"
    try:
        return arglib.coerce(ArgSpec(name="value", type=kind, description=""), value, date.today())
    except ValueError as e:
        raise ValueError(str(e).removeprefix("value ")) from None


def apply_values(plan: Plan, values: dict[str, Any], schedules: list[Any] | None) -> list[str]:
    """Put the user's edits into the plan. Valid ones are kept even when others are wrong."""
    problems = []
    for n in plan.needs:
        if n.kind == "secret":
            continue
        value = values.get(n.key, n.value)
        if isinstance(value, str) and looks_like_secret(value):
            problems.append(f"{n.label}: this looks like a password or key. Those belong in the keys file, not on the card")
        elif value is None or value == "" or value == []:
            if n.required:
                problems.append(f"{n.label}: " + ("please choose a folder" if n.kind == "folder" else "a value is needed"))
            else:
                n.value = None
        elif n.kind == "folder":
            path, why = folder_problem(str(value))
            if why:
                problems.append(f"{n.label}: {why}")
            else:
                n.value = path
        else:
            try:
                n.value = _typed(n.value, value)
            except ValueError as e:
                problems.append(f"{n.label}: {e}")
    if schedules is not None:
        try:
            new = [s if isinstance(s, Schedule) else Schedule.model_validate(s) for s in schedules]
        except ValidationError as e:
            problems.append("Schedule: " + e.errors()[0]["msg"].removeprefix("Value error, "))
        else:
            wrong = schedule_problems(plan, new)
            problems += wrong
            if not wrong:
                plan.schedules = new
    approve_setting_hosts(plan)
    return problems


# ---------- scripts ----------
def _fingerprint(plan: Plan, file: str) -> str:
    """Changes when the job of a file changes, not when only a setting's value does."""
    jobs = [a.model_dump(mode="json") for a in _users_of(plan, file)]
    access = [[n.key, n.kind, n.access] for n in plan.needs]
    return hashlib.sha256(json.dumps([jobs, access, plan.hosts], sort_keys=True).encode()).hexdigest()[:16]


def code_of(reply: str) -> str:
    """The last code block of a reply, or "" when it was cut off or holds no script."""
    if CUT_OFF in reply:
        return ""
    blocks = re.findall(r"```(?:python|py)?[ \t]*\n(.*?)```", reply, re.S)
    code = blocks[-1] if blocks else reply
    return code.strip() + "\n" if "def run(" in code else ""


_CODING_ERRORS = {"KeyError", "TypeError", "AttributeError", "IndexError", "LookupError", "NameError"}


def without_hiding(source: str) -> str:
    """The script with `raise` in every handler that swallows a coding error, such as a wrong field name."""
    lines, spots = source.split("\n"), []
    for node in ast.walk(ast.parse(source)):
        if isinstance(node, ast.ExceptHandler) and not any(isinstance(n, ast.Raise) for n in ast.walk(node)):
            if any(isinstance(n, ast.Name) and n.id in _CODING_ERRORS for n in ast.walk(node.type or node)):
                spots.append((node.body[0].lineno, node.lineno))
    for first, handler in sorted(spots, reverse=True):
        line = lines[first - 1]
        if first > handler:
            lines.insert(first - 1, line[:len(line) - len(line.lstrip())] + "raise")
        else:  # except KeyError: pass
            lines[first - 1] = re.sub(r"^(\s*except\b[^:]*:)", r"\1 raise;", line)
    return "\n".join(lines)


def empty_files(result: RunResult) -> list[str]:
    """Scripts that had something to work on, or start the action, and still returned an empty list."""
    steps = result.data.get("steps") or []
    return [x["file"] for i, x in enumerate(steps)
            if x["kind"] == "script" and x.get("has_items", True) and not x["items_out"] and (i == 0 or x["items_in"])]


def values_for_test(action: Action, proposed: dict[str, Any]) -> dict[str, Any]:
    """Real values for a test run: the plan's, else the default, else something harmless of the right type."""
    out = {}
    for x in action.args:
        spare = x.enum[0] if x.enum else {"date": "today", "integer": 1, "number": 1, "boolean": False}.get(x.type, "test")
        for value in (proposed.get(x.name), x.default, spare if x.required else None):
            if value is None:
                continue
            try:
                out[x.name] = arglib.coerce(x, value, date.today())
                break
            except ValueError:
                continue
    return out


# ---------- the Laya prompt ----------
_SPARE_ANSWERS = ["hi", "hello", "thanks!", "ok", "what can you do?", "how does this work?", "good morning", "who made you"]


_FILLER = set("a an the me my i you we it is are was s any some all please pls plz can could would show give tell get fetch find "
              "want what whats to of on in for from about with and there new now today hey".split())


def _gist(text: str) -> frozenset[str]:
    """The words that carry the meaning, to see whether two messages ask for the same thing."""
    return frozenset(re.findall(r"\w+", text.casefold().replace("'", ""))) - _FILLER


def clean_examples(plan: Plan, draft: RouterDraft) -> tuple[dict[str, list[str]], list[str]]:
    """The LLM's examples without those that would mislead Laya, and the ones left out."""
    timed = {s.action for s in plan.schedules}
    args = [x.name for a in plan.actions for x in a.args]
    code_names = [n for n in args + [a.name for a in plan.actions] if "_" in n]
    syntax = re.compile("|".join([r"[a-z_]\s*=\s*\S", r"[{}]", *(rf"\b{n}\b" for n in code_names), *(rf"\b{n}:" for n in args)]), re.I)
    kept: dict[str, list[str]] = {}
    seen: set[str] = set()
    dropped: list[str] = []
    asked: set[frozenset[str]] = set()  # what the actions' examples ask for
    for label in [a.name for a in plan.actions] + ["llm_answer"]:  # the actions first: a message in both is theirs
        kept[label] = []
        for text in draft.examples.get(label, []):
            text, gist = " ".join(str(text).split())[:300], _gist(str(text))
            if not text or text.casefold() in seen:
                continue
            seen.add(text.casefold())
            if label == "llm_answer":
                same = gist in asked if len(gist) < 2 else any(gist <= other for other in asked)
                wrong = bool(gist) and same  # "whats the latest news" next to "latest ai news"
            else:  # the user asks for it now; "send it at 8am" would teach the wrong thing
                wrong = label in timed and bool(_TIMING.search(text) or re.search(r"\bschedul", text, re.I))
            if wrong or syntax.search(text):
                dropped.append(f"{label}: {text}")
                continue
            kept[label].append(text)
            if label != "llm_answer":
                asked.add(gist)
    return kept, dropped


def router_spec(plan: Plan, draft: RouterDraft) -> RouterSpec:
    """The Laya prompt from the LLM's draft, with a few fixed examples where too few good ones are left."""
    options = {a.name: without_timing(draft.descriptions.get(a.name) or a.description) for a in plan.actions}
    options["llm_answer"] = draft.descriptions.get("llm_answer") or \
        "Anything else: greetings, general questions, and questions about earlier answers."
    texts = clean_examples(plan, draft)[0]
    seen = {t.casefold() for rows in texts.values() for t in rows}
    for label, rows in texts.items():
        spoken = label.replace("_", " ")
        for spare in _SPARE_ANSWERS if label == "llm_answer" else [spoken, f"please {spoken}", f"can you {spoken}", f"{spoken} now"]:
            if len(rows) < MIN_EXAMPLES and spare.casefold() not in seen:
                seen.add(spare.casefold())
                rows.append(spare)
    return RouterSpec(instructions=draft.instructions or "Which action should handle this user message?", options=options,
                      examples=[RouteExample(text=t, label=label) for label, rows in texts.items() for t in rows])


# ---------- chat text ----------
def when(s: Schedule) -> str:
    if s.daily_at:
        return f"every day at {s.daily_at}"
    n = s.every_minutes
    if n % 60 == 0:
        return "every hour" if n == 60 else f"every {n // 60} hours"
    return "every minute" if n == 1 else f"every {n} minutes"


def _plain(description: str) -> str:
    text = re.sub(r"^the user (?:wants|asks)(?: to)?\s+", "", description.strip(), flags=re.I).rstrip(".")
    return text[:1].upper() + text[1:]


def tested_line(action: Action, result: RunResult) -> str:
    """What the test run really did, in one line."""
    steps = result.data.get("steps") or []
    found = steps[0].get("items_out") if steps else None
    if found == 0 and steps[0].get("has_items", True):
        return f"- **{action.name}**: works, but found nothing just now" + (
            ", so the steps after that had nothing to work on and are not tested yet." if len(action.steps) > 1 else ".")
    line = f"- **{action.name}**: really ran" + (f" and found {found} item{'s' if found != 1 else ''}" if found else "") + "."
    would = [x.removeprefix("[dry run]").strip().rstrip(".")
             for s in steps for x in s.get("logs") or [] if x.startswith("[dry run]")]
    if would:
        line += f" Only simulated: {would[0]}" + (f" (and {len(would) - 1} more)" if len(would) > 1 else "") + "."
    for done, step in zip(steps, action.steps):
        if isinstance(step, ScriptStep) and step.only_ok and not done.get("items_in"):
            line += f" The LLM marked no item as ok, so {step.file} had nothing to do and is not tested yet."
    return line


def router_line(report: dict[str, Any]) -> str:
    accuracy, share, size = report.get("test_accuracy"), report.get("auto_share"), report.get("test_size")
    if accuracy is None:
        line = "There were too few example messages to measure how well Laya picks the right action."
    else:
        line = f"On {size or 'the'} example messages, Laya picked the right action {accuracy:.0%} of the time."
        if share is not None:
            line += f" It was sure enough to decide alone in {share:.0%} of them; the LLM decides the rest."
        line += " Real messages are less tidy, so expect a bit less."
    return line + "".join(f"\n- Note: {w}" for w in report.get("warnings") or [])


def ready_text(bot: Bot) -> str:
    names = {a.name: _plain(a.description) for a in bot.plan.actions}
    lines = [f"**{bot.name} is ready.** You can ask for:"] + [f"- {n}" for n in names.values()]
    running = [s for s in bot.plan.schedules if s.enabled]
    if running:
        lines += ["", "It also runs by itself:"] + [f"- {names[s.action]}: {when(s)}" for s in running]
    else:
        lines += ["", "It runs only when you ask. No schedule is on."]
    return "\n".join(lines)


# ---------- the state machine ----------
class Builder:
    """Each phase method returns the next phase, or None when it is the user's turn or the bot is ready."""

    def __init__(self, llm, router, engine):
        self.llm, self.router, self.engine = llm, router, engine

    # --- called by the server, on the bot's worker thread
    def start(self, bot: Bot) -> None:
        with events.scope(bot_id=bot.id):
            if looks_like_secret(bot.purpose):
                bot.purpose = ""
                self.warn_secret(bot)
            if bot.purpose.strip():
                self._run(bot, "scope")
            else:
                self._wait(bot, "scoping", "Waiting for you to say what it should do")
                self._say(bot, FIRST_QUESTION)

    def on_message(self, bot: Bot, text: str) -> None:
        with events.scope(bot_id=bot.id):
            again = is_yes(text) or _said_only(text, _RETRY)
            if looks_like_secret(text):
                self.warn_secret(bot)
            elif bot.status == "failed" and again:
                self.retry(bot)
            elif bot.status == "scoping" or bot.status == "failed" and not bot.plan:
                self._scope_answer(bot, text)
            elif bot.status == "awaiting_confirm" and is_yes(text):
                self.confirm(bot, {}, None)
            elif bot.status == "awaiting_access" and _said_only(text, _DONE):
                self.recheck_access(bot)
            elif bot.status in ("awaiting_confirm", "awaiting_access", "failed"):
                s = self._load(bot)
                s.change, s.back = text, bot.status
                self._run(bot, "revise", s)
            else:
                self._say(bot, "I am still setting this bot up. I will write here as soon as it is ready.")

    def confirm(self, bot: Bot, values: dict[str, Any] | None, schedules: list[Any] | None) -> None:
        with events.scope(bot_id=bot.id):
            if bot.status != "awaiting_confirm" or not bot.plan:
                self._say(bot, "There is no plan waiting for a confirmation right now.")
                return
            problems = apply_values(bot.plan, values or {}, schedules)
            store.save_bot(bot)
            events.log("setup.confirm", ok=not problems, problems=problems)
            if problems:
                self._say(bot, "Before I can start:\n" + "\n".join(f"- {p}" for p in problems), kind="error")
                self._post_plan(bot)
            else:
                self._run(bot, "access")

    def recheck_access(self, bot: Bot) -> None:
        with events.scope(bot_id=bot.id):
            if bot.status == "awaiting_access":
                self._run(bot, "access")
            else:
                self._say(bot, "No keys are missing right now.")

    def retry(self, bot: Bot) -> None:
        with events.scope(bot_id=bot.id):
            if bot.status in ("ready", "awaiting_confirm", "awaiting_access"):
                self._say(bot, "There is nothing to retry right now.")
                return
            s = self._load(bot)
            s.fixes = {}
            phase = s.phase or ("access" if bot.plan else "scope")
            events.log("setup.retry", phase=phase)
            if phase == "scope" and not bot.purpose.strip():
                self.start(bot)
            else:
                self._run(bot, phase, s)

    def warn_secret(self, bot: Bot) -> None:
        """Also used by the server for a ready bot."""
        events.log("setup.secret_in_chat", bot_id=bot.id)
        self._say(bot, "That looks like a password or key, so I did not use it and did not send it to the LLM. Keys go "
                       f"into the file `{config.KEYS_FILE}`. Because this one was typed into a chat, replace it with a "
                       "new one first. If it was no secret, please say it again in other words.")

    # --- running phases
    def _run(self, bot: Bot, phase: str | None, s: Setup | None = None) -> None:
        s = s or self._load(bot)

        def waiting(seconds: float, kind: str) -> None:  # called by the LLM client before it pauses
            why = "limit per minute" if kind == "rate_limit" else "service to answer again"
            self._progress(bot, f"Waiting about {seconds:.0f} seconds for the LLM's {why}", "wait")

        try:
            while phase:
                s.phase = phase
                self._save(bot, s)
                if phase in STATUS:  # "access" sets its own, and only when something is missing
                    self._wait(bot, STATUS[phase], "")
                events.log(f"setup.{phase}")
                with events.scope(on_llm_wait=waiting):
                    phase = getattr(self, f"_{phase}")(bot, s)
            s.phase = ""
            self._save(bot, s)
        except NeedsUser as e:
            s.phase = ""
            self._save(bot, s)
            events.log("setup.needs_user", reason=str(e))
            self._wait(bot, "awaiting_access", str(e))
            self._say(bot, f"{e}\n\nFix that, then say “done” and I will go on.")
        except LLMKeyMissing:
            offered = [p for p in providers.PROVIDERS.values() if config.LLM_PROVIDER in ("", p.name)]
            keys.ensure_lines({p.key_name: f"Key for the LLM ({p.label}), from {p.key_page}" for p in offered})
            self._failed(bot, s, f"The key for the LLM is missing. Fill in the line {' or '.join(p.key_name + '=' for p in offered)} "
                                 f"in {config.KEYS_FILE}, save the file and press Retry.")
        except LLMError as e:
            self._failed(bot, s, e.user_message)
        except SetupFailed as e:
            s.phase = e.resume or s.phase
            self._failed(bot, s, e.reason, e.detail)
        except Exception as e:
            self._failed(bot, s, f"Something went wrong in the harness itself ({type(e).__name__}). Press Retry to go on "
                                 "from here.", traceback.format_exc())

    def _failed(self, bot: Bot, s: Setup, reason: str, detail: str = "") -> None:
        self._save(bot, s)
        self._wait(bot, "failed", reason)
        events.log("setup.failed", phase=s.phase, reason=reason, detail=detail)
        self._say(bot, reason, kind="error", phase=s.phase, **({"detail": detail[-4000:]} if detail else {}))

    def _wait(self, bot: Bot, status: str, detail: str) -> None:
        bot.status, bot.status_detail = status, detail
        store.save_bot(bot)

    def _load(self, bot: Bot) -> Setup:
        path = store.bot_dir(bot.id) / "setup.json"
        return Setup.model_validate_json(path.read_text(encoding="utf-8")) if path.exists() else Setup()

    def _save(self, bot: Bot, s: Setup) -> None:
        store._atomic(store.bot_dir(bot.id) / "setup.json", s.model_dump_json(indent=2))

    def _say(self, bot: Bot, text: str, kind: str = "text", **data: Any) -> None:
        store.add_message(bot.id, "bot", text, kind=kind, **data)

    def _progress(self, bot: Bot, text: str, phase: str, **data: Any) -> None:
        self._say(bot, text, kind="progress", phase=phase, **data)

    # --- 1. scope
    def _request(self, bot: Bot, s: Setup) -> str:
        return "\n".join([bot.purpose] + [f"Bot: {q}\nUser: {a}" if q else f"User: {a}" for q, a in s.talk])

    def _scope_answer(self, bot: Bot, text: str) -> None:
        s = self._load(bot)
        if s.offer and is_yes(text):
            bot.purpose, s.talk = s.offer, []
        elif not bot.purpose.strip():
            bot.purpose = text
        else:
            s.talk.append((s.question or (f"I cannot do that. The closest thing: {s.offer}" if s.offer else ""), text))
        s.question = s.offer = ""
        store.save_bot(bot)
        self._run(bot, "scope", s)

    def _scope(self, bot: Bot, s: Setup) -> str | None:
        self._progress(bot, "Reading what this bot should do", "scope")
        r = self.llm.json(prompts.scope(self._request(bot, s), bot.asked_question), Scope, purpose="setup.scope",
                          max_tokens=1000)  # a tight limit, because Groq counts it against the minute
        s.summary, s.assumptions = r.summary, r.assumptions
        if r.verdict == "unsupported":
            s.offer = r.closest.strip()
            self._wait(bot, "scoping", "Waiting for your answer")
            self._say(bot, r.summary + (f"\n\nThe closest thing I can do: {s.offer}\n\nShall I build that? Say yes, or "
                                        "tell me what you want instead." if s.offer else
                                        "\n\nTell me what you want instead."))
            return None
        if r.verdict == "question" and r.question.strip() and not bot.asked_question:
            bot.asked_question, s.question = True, r.question.strip()
            self._wait(bot, "scoping", "Waiting for your answer")
            self._say(bot, s.question)
            return None
        return "plan"

    # --- 2. plan
    def _ask_for_plan(self, make: Callable[[list[str], Any], list[dict]], schema: type[BaseModel], purpose: str,
                      plan_of: Callable[[Any], PlanDraft | None], said: str, before: Plan | None = None) -> Any:
        """Ask, complete, check. Problems go back to the LLM."""
        problems, last = [], None
        for attempt in range(PLAN_TRIES):
            answer = self.llm.json(make(problems, last), schema, purpose=purpose, think="medium")
            plan = plan_of(answer)
            if plan is None:
                return answer
            for n in plan.needs:  # a value the user already chose is not lost because the LLM left it out
                old = next((o for o in before.needs if (o.key, o.kind) == (n.key, n.kind)), None) if before else None
                if old and n.value is None:
                    n.value = old.value
            complete_plan(plan, said)
            problems = plan_problems(plan) + (unasked_files(plan, said) if attempt == 0 else [])
            events.log("setup.plan_check", ok=not problems, problems=problems)
            if not problems:
                return answer
            last = answer.model_dump(mode="json", exclude_defaults=True)
        raise SetupFailed(f"I could not make a plan that holds together. The last problem: {problems[0]}.",
                          "\n".join(problems))

    def _take_plan(self, bot: Bot, s: Setup, draft: PlanDraft) -> None:
        bot.plan = Plan.model_validate(draft.model_dump(exclude={"test_args"}))
        bot.router = None
        s.test_args = draft.test_args
        self._post_plan(bot)

    def _post_plan(self, bot: Bot) -> None:
        secrets = keys.present([n.key for n in bot.plan.needs if n.kind == "secret"])
        self._wait(bot, "awaiting_confirm", "Waiting for you to confirm the plan")
        self._say(bot, f"{bot.plan.summary}\n\nThis is the plan. Change what you like on the card and confirm it, or just "
                       "tell me what to change.", kind="plan", plan=bot.plan.model_dump(mode="json"), secrets=secrets)

    def _plan(self, bot: Bot, s: Setup) -> None:
        self._progress(bot, "Working out the steps, the access it needs and the timing", "plan")
        request = self._request(bot, s)
        draft = self._ask_for_plan(lambda problems, last: prompts.plan(request, s.summary, s.assumptions, problems, last),
                                   PlanDraft, "setup.plan", lambda a: a, said=request)
        self._take_plan(bot, s, draft)

    def _revise(self, bot: Bot, s: Setup) -> None:
        self._progress(bot, "Looking at your message", "plan")
        current = bot.plan.model_dump(mode="json", exclude_none=True)
        current["assumptions"] = without_note(bot.plan.assumptions)
        current["test_args"] = s.test_args
        request = self._request(bot, s)
        try:
            r = self._ask_for_plan(lambda problems, last: prompts.revise_plan(request, current, s.change, problems, last),
                                   Revision, "setup.revise_plan", lambda a: a.plan, said=f"{request}\n{s.change}",
                                   before=bot.plan)
        except SetupFailed as e:  # the confirmed or shown plan is still good
            r = Revision(reply=f"I could not make that change, so the plan stays as it was. {e.reason}")
        self._say(bot, r.reply)
        if r.plan is not None:
            s.talk.append(("", s.change))
            self._take_plan(bot, s, r.plan)
        elif s.back == "awaiting_access":
            self._wait(bot, "awaiting_access", "Waiting for you to add the missing access")
        else:
            self._wait(bot, "awaiting_confirm", "Waiting for you to confirm the plan")

    # --- 3. access
    def _access(self, bot: Bot, s: Setup) -> str | None:
        wanted = {n.key: n for n in bot.plan.needs if n.kind == "secret"}
        have = keys.present(list(wanted))
        missing = [k for k, n in wanted.items() if n.required and not have[k]]
        if not missing:
            if wanted:
                self._progress(bot, "The keys are in place", "access", ok=True)
            return "build"
        keys.ensure_lines({k: n.why or n.label for k, n in wanted.items()})
        start = "These lines are still empty" if bot.status == "awaiting_access" else \
            "Now I need something only you can add. Fill in these lines"
        lines = "\n".join(f"- `{k}=`  {wanted[k].why or wanted[k].label}" for k in missing)
        self._wait(bot, "awaiting_access", f"Waiting for {', '.join(missing)} in the keys file")
        self._say(bot, f"{start} in the file `{config.KEYS_FILE}`:\n{lines}\n\nPaste each value right after the `=`, save "
                       "the file, and say “done” here. Never paste a password or key into this chat.",
                  missing=missing, keys_file=str(config.KEYS_FILE))
        return None

    # --- 4. scripts
    def _build(self, bot: Bot, s: Setup) -> str:
        plan, folder = bot.plan, store.scripts_dir(bot.id)
        steps = plan.scripts()
        for old in folder.glob("*.py"):  # left over from an earlier plan
            if old.name not in steps:
                old.unlink()
        for file, step in steps.items():
            job = _fingerprint(plan, file)
            if s.written.get(file) == job and (folder / file).exists() \
                    and not checker.check(self._source(bot, file), step, plan):
                continue
            s.written.pop(file, None)
            self._progress(bot, f"Writing {file}", "script", file=file)
            reply = self.llm.chat(prompts.write_script(plan, step, self._sources(bot, s)), purpose="setup.write_script",
                                  think="medium", max_tokens=4000)
            self._keep_clean(bot, s, step, code_of(reply))
            s.written[file] = job
            self._save(bot, s)
        have = {n.key for n in plan.needs}
        for helper, wanted in sdk.HELPER_SECRETS.items():  # a script signs in somewhere the plan did not mention
            if not set(wanted) <= have and any(re.search(rf"\bctx\.{helper}\b", x) for x in self._sources(bot, s).values()):
                add_helper_secrets(plan, helper)
                s.written = {f: _fingerprint(plan, f) for f in s.written}
                store.save_bot(bot)
                return "access"
        self._progress(bot, f"{len(steps)} script{'s' if len(steps) != 1 else ''} passed the safety check", "check", ok=True)
        return "verify"

    def _source(self, bot: Bot, file: str) -> str:
        return (store.scripts_dir(bot.id) / file).read_text(encoding="utf-8")

    def _sources(self, bot: Bot, s: Setup) -> dict[str, str]:
        folder = store.scripts_dir(bot.id)
        return {f: self._source(bot, f) for f in bot.plan.scripts() if f in s.written and (folder / f).exists()}

    def _keep_clean(self, bot: Bot, s: Setup, step: ScriptStep, source: str) -> None:
        """Save a script once the checker has nothing against it. Nothing is ever run before that."""
        while True:
            source = checker.tidy(source)
            problems = checker.check(source, step, bot.plan) if source.strip() else \
                ["The answer was cut off or held no complete Python file. Write a shorter file."]
            users = [a.name for a in _users_of(bot.plan, step.file)]
            if len(users) > 1 and re.search(r"ctx\.state\.set\b", source):
                problems.append(f"{' and '.join(users)} both use this file, so it must not use ctx.state: one would hide "
                                "things from the other. Remove ctx.state")
            events.log("setup.script_check", file=step.file, ok=not problems, problems=problems)
            if not problems:
                store._atomic(store.scripts_dir(bot.id) / step.file, source)
                return
            source = self._fix(bot, s, "check", step, source, "\n".join(problems)) or source

    def _fix(self, bot: Bot, s: Setup, found_by: str, step: ScriptStep, source: str, problem: str, trace: str = "",
             sample: Any = None) -> str:
        """found_by is "check" or "run". Each has its own budget, so slips of form do not use up the repairs that real
        failures need."""
        count = f"{found_by} {step.file}"
        used, headline = s.fixes.get(count, 0), (problem.strip().splitlines() or ["unknown"])[0]
        if used >= MAX_FIXES:
            s.written.pop(step.file, None)  # Retry writes it from scratch instead of patching on
            used_keys = sorted(set(re.findall(r"ctx\.secret\(\s*[\"'](\w+)", source)))
            hint = f" The key itself may also be wrong: check {', '.join(used_keys)} in the keys file." if used_keys else ""
            raise SetupFailed(f"I could not get {step.file} to work after {MAX_FIXES} repairs. The last problem: "
                              f"{headline[:300]}{hint}", f"{problem}\n\n{trace}".strip(), resume="build")
        s.fixes[count] = used + 1
        self._save(bot, s)
        self._progress(bot, f"Repairing {step.file} ({used + 1} of {MAX_FIXES}): {headline[:200]}", "script",
                       file=step.file, ok=False)
        reply = self.llm.chat(prompts.fix_script(bot.plan, step, self._sources(bot, s), source, problem, trace, sample),
                              purpose="setup.fix_script", think="medium", max_tokens=4000)
        return code_of(reply)

    def _repair(self, bot: Bot, s: Setup, file: str, problem: str, trace: str = "", sample: Any = None) -> None:
        step, source = bot.plan.scripts()[file], self._source(bot, file)
        self._keep_clean(bot, s, step, self._fix(bot, s, "run", step, source, problem, trace, sample) or source)

    # --- 5. test run
    def _test_all(self, bot: Bot, s: Setup, done: dict[str, RunResult]) -> None:
        """Run every action that has no result yet. The engine only simulates writes."""
        waited = False
        doubted: dict[str, str] = {}  # file -> its normal source, while a version that hides no error is tried
        checked: set[str] = set()
        while todo := [a for a in bot.plan.actions if a.name not in done]:
            a = todo[0]
            self._progress(bot, f"Testing {a.name}", "verify")
            r = self.engine.run_action(bot, a.name, values_for_test(a, s.test_args.get(a.name, {})), dry_run=True,
                                       trigger="verify")
            if r.ok:
                for file in empty_files(r):  # nothing there, or an error that was swallowed? One more run tells
                    source = self._source(bot, file)
                    if file not in checked and without_hiding(source) != source:
                        checked.add(file)
                        doubted[file] = source
                        store._atomic(store.scripts_dir(bot.id) / file, without_hiding(source))
                        break
                else:
                    for file, source in doubted.items():
                        store._atomic(store.scripts_dir(bot.id) / file, source)
                    doubted.clear()
                    done[a.name] = r
                continue
            file, error = r.data.get("file"), r.error or "no reason given"
            doubted.pop(file, None)  # it did hide an error, so the open version stays and is repaired
            if r.data.get("llm_error"):
                raise SetupFailed(f"The LLM step of {a.name} failed: {error}")
            if file not in bot.plan.scripts():
                raise SetupFailed(f"The test of {a.name} could not run: {error}")
            kind = runner.error_kind(error)
            if kind == "access":
                raise NeedsUser(f"{file} could not get in. {error}")
            if kind == "network":
                if waited:
                    raise SetupFailed(f"{file} could not reach the network. {error}")
                waited = True
                time.sleep(NETWORK_WAIT_S)
                continue
            logs = (r.data.get("steps") or [{}])[-1].get("logs") or []  # one line per web request, among others
            trace = "\n".join([r.data.get("traceback") or "", *logs[-10:]]).strip()
            self._repair(bot, s, file, error, trace, results.cut(r.data.get("input"), 300, 3))
            for other in _users_of(bot.plan, file):  # what used the old file must run again
                done.pop(other.name, None)

    def _verify(self, bot: Bot, s: Setup) -> str:
        done: dict[str, RunResult] = {}
        self._test_all(bot, s, done)
        doubts = self._judge(bot, s, done)
        fixable = [d for d in doubts if d.file in bot.plan.scripts() and s.fixes.get(f"run {d.file}", 0) < MAX_FIXES][:2]
        if fixable:
            working, again = self._sources(bot, s), dict(done)
            try:
                for d in fixable:
                    self._repair(bot, s, d.file, d.problem, sample=self._output_of(done, d.file))
                    for a in _users_of(bot.plan, d.file):
                        again.pop(a.name, None)
                self._test_all(bot, s, again)
                done, doubts = again, self._judge(bot, s, again)
            except SetupFailed:  # the judge can be wrong: go back to the scripts that ran
                for file, source in working.items():
                    store._atomic(store.scripts_dir(bot.id) / file, source)
                    s.written[file] = _fingerprint(bot.plan, file)
        text = "I ran everything once as a test:\n" + "\n".join(tested_line(a, done[a.name]) for a in bot.plan.actions)
        for n in unused_settings(bot.plan, self._sources(bot, s)):
            text += f"\n- The setting “{n.label}” is not used by any step, so changing it has no effect."
        if doubts:
            text += "\n\nPlease check this yourself. I am not sure it is what you want:\n" + \
                    "\n".join(f"- {d.problem}" for d in doubts)
        events.log("setup.verified", actions=list(done), doubts=[d.problem for d in doubts])
        self._say(bot, text)
        return "train"

    @staticmethod
    def _output_of(done: dict[str, RunResult], file: str) -> Any:
        """What the file returned in the test, so its repair sees real data."""
        return next(({"your_output": x.get("sample")} for r in done.values() for x in r.data.get("steps") or []
                     if x.get("file") == file), None)

    def _judge(self, bot: Bot, s: Setup, done: dict[str, RunResult]) -> list[Doubt]:
        shown = [{"action": name, "steps": r.data.get("steps")} for name, r in done.items()]
        v = self.llm.json(prompts.verify(self._request(bot, s), bot.plan, shown), Verdict, purpose="setup.verify",
                          max_tokens=1000)
        return [] if v.ok else v.problems

    # --- 6. Laya
    def _train(self, bot: Bot, s: Setup) -> None:
        self._progress(bot, "Teaching Laya which message needs which script", "train")
        if bot.router is None:
            said = [m.text for m in store.messages(bot.id) if m.role == "user"] or [bot.purpose]
            per_action = max(12, min(24, 160 // len(bot.plan.actions)))
            actions = [a.model_copy(update={"description": without_timing(a.description)}) for a in bot.plan.actions]
            labels, few = [a.name for a in bot.plan.actions] + ["llm_answer"], []
            draft = RouterDraft(descriptions={}, examples={})
            for _ in range(2):
                more = self.llm.json(prompts.router(said[-20:], actions, per_action, few), RouterDraft,
                                     purpose="setup.router", max_tokens=500 + 20 * (per_action * len(labels) + 45))
                draft = RouterDraft(instructions=draft.instructions or more.instructions,
                                    descriptions={**more.descriptions, **draft.descriptions},
                                    examples={x: draft.examples.get(x, []) + more.examples.get(x, []) for x in labels})
                kept, dropped = clean_examples(bot.plan, draft)
                events.log("setup.examples", kept={x: len(rows) for x, rows in kept.items()}, dropped=dropped)
                few = [x for x in labels if len(kept[x]) < FEW_EXAMPLES]
                if not few:
                    break
            bot.router = router_spec(bot.plan, draft)
            store.save_bot(bot)  # a crash in training does not cost this call again
        bot.router = self.router.train(bot.id, bot.router)
        events.log("setup.ready", report=bot.router.report)
        self._say(bot, router_line(bot.router.report))
        self._wait(bot, "ready", "")
        self._say(bot, ready_text(bot))
