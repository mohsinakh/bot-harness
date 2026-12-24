"""Static check of a script before it ever runs. Every message goes back to an LLM, so it says what to write instead.

This is the first wall, and the one that teaches. The import guard, the audit hook and sandbox-exec stand behind it.
"""
from __future__ import annotations

import ast
import dis
import importlib
import inspect
import re
import types

from . import config
from .models import Plan, ScriptStep
from .sdk._ctx import GMAIL_SECRETS, Ctx, State
from .sdk._files import Files
from .sdk._gmail import Gmail
from .sdk._http import Http
from .sdk._rss import Rss
from .sdk._rules import ALLOWED_IMPORTS, BANNED_BUILTINS, SAFE_BUILTINS, clean_host, host_ok, import_ok

HELPERS = {"gmail": Gmail, "http": Http, "rss": Rss, "files": Files, "state": State}
VALUES = {"settings", "dry_run"}
FUNCTIONS = {"secret", "log", "now"}
WRITES = {"gmail.create_draft", "http.post", "files.write"}
MAX_SOURCE = 30_000
CATCHABLE = "ConnectionError, LookupError, TypeError, ValueError, AttributeError, ArithmeticError"  # what tidy puts for Exception

INSTEAD = {
    "requests": "use ctx.http.get / ctx.http.post", "httpx": "use ctx.http.get / ctx.http.post",
    "aiohttp": "use ctx.http.get / ctx.http.post", "urllib": "use ctx.http, or import urllib.parse to build URLs",
    "http": "use ctx.http.get / ctx.http.post", "socket": "use ctx.http", "ssl": "use ctx.http",
    "imaplib": "use ctx.gmail.fetch", "poplib": "use ctx.gmail.fetch", "email": "use ctx.gmail, or import email.utils",
    "smtplib": "mail cannot be sent; use ctx.gmail.create_draft", "googleapiclient": "use ctx.gmail",
    "feedparser": "use ctx.rss.fetch", "bs4": "use r.plain() for page text, or html.parser", "lxml": "use r.plain() or html.parser",
    "os": "use ctx.files for files and ctx.secret for keys", "sys": "use ctx.log for output", "pathlib": "use ctx.files",
    "shutil": "use ctx.files", "glob": "use ctx.files.list", "tempfile": "use ctx.files.write",
    "logging": "use ctx.log", "sqlite3": "use ctx.state", "pickle": "use json and ctx.state", "shelve": "use ctx.state",
    "uuid": "build ids from the data so they stay the same on every run", "dateutil": "use datetime and zoneinfo",
    "pytz": "use zoneinfo", "pandas": "use csv, collections and statistics", "numpy": "use math and statistics",
    "subprocess": "programs cannot be started", "threading": "work through items one after another",
    "asyncio": "work through items one after another", "concurrent": "work through items one after another",
    "multiprocessing": "work through items one after another",
}
# Modules that must not be reached through another module, such as dataclasses.sys
HIDDEN = {"sys", "os", "builtins", "subprocess", "socket", "importlib", "inspect", "ctypes", "open", "modules"}


def check(source: str, step: ScriptStep, plan: Plan | None = None) -> list[str]:
    """Problems in plain words; [] = fine. With a plan, literal secret, setting, folder and host names are checked too."""
    if len(source) > MAX_SOURCE:
        return [f"The script has {len(source)} characters, the limit is {MAX_SOURCE}. Write a short script that only composes ctx helpers."]
    try:
        tree = ast.parse(source, step.file)
    except (SyntaxError, ValueError, RecursionError, MemoryError) as e:
        line = getattr(e, "lineno", None)
        return [f"line {line}: Python cannot read the file: {getattr(e, 'msg', e)}. Return only valid Python code, without Markdown fences."
                if line else f"Python cannot read the file: {e}."]
    c = _Check(step, plan)
    try:
        c.top_level(tree)
        c.visit(tree)
        c.names(compile(tree, step.file, "exec"))
        c.effect()
    except RecursionError:
        c.add(None, "The code is nested too deeply. Write it flatter.")
    return c.problems


def tidy(source: str) -> str:
    """Narrow every handler that catches everything to the errors a script may really go on from.

    LLMs write `except Exception` out of habit, and a repair call for it costs more than this. A wrong password, a wrong
    helper call or a host that is not approved still stops the run. A handler that raises again stays as it is. Line
    numbers do not change. Call it before check, and save what it returns. It never raises.
    """
    source = source.replace("\r\n", "\n").replace("\r", "\n")
    try:
        tree = ast.parse(source)
    except (SyntaxError, ValueError, RecursionError, MemoryError):
        return source  # check explains it
    edits = []
    for node in ast.walk(tree):
        if isinstance(node, ast.ExceptHandler) and not _raises(node):
            if node.type is None:
                edits.append((node.lineno, node.col_offset + len("except"), 0, f" ({CATCHABLE})"))
            for kind in _broad(node):
                edits.append((kind.lineno, kind.col_offset, len(kind.id), CATCHABLE if isinstance(node.type, ast.Tuple) else f"({CATCHABLE})"))
    lines = [line.encode() for line in source.split("\n")]  # ast counts columns in bytes
    for line, column, length, text in sorted(edits, reverse=True):
        old = lines[line - 1]
        lines[line - 1] = old[:column] + text.encode() + old[column + length:]
    return b"\n".join(lines).decode()


def _broad(handler: ast.ExceptHandler) -> list[ast.Name]:
    """The names in `except ...` that catch everything. A bare except names none and catches everything as well."""
    kinds = handler.type.elts if isinstance(handler.type, ast.Tuple) else [handler.type]
    return [k for k in kinds if isinstance(k, ast.Name) and k.id in ("Exception", "BaseException")]


def _raises(handler: ast.ExceptHandler) -> bool:
    return any(isinstance(n, ast.Raise) for n in ast.walk(handler))


class _Check(ast.NodeVisitor):
    def __init__(self, step: ScriptStep, plan: Plan | None):
        self.step, self.plan = step, plan
        self.problems: list[str] = []
        self.modules: dict[str, str] = {}     # local name -> module it is bound to
        self.used_writes: set[str] = set()
        self.texts: dict[str, str] = {}       # top-level text constants
        self.called: set[int] = set()         # ids of nodes that are the function of a call

    def add(self, node, message: str) -> None:
        text = f"line {node.lineno}: {message}" if node is not None else message
        if text not in self.problems:
            self.problems.append(text)

    # ---------- the shape of the file
    def top_level(self, tree: ast.Module) -> None:
        run = None
        functions = {n.name for n in tree.body if isinstance(n, ast.FunctionDef)}
        for n in tree.body:
            if isinstance(n, ast.FunctionDef):
                run = n if n.name == "run" else run
                if n.decorator_list:
                    self.add(n, "Remove the decorator; functions here are plain functions.")
            elif isinstance(n, (ast.Import, ast.ImportFrom)):
                pass
            elif isinstance(n, ast.Expr) and isinstance(n.value, ast.Constant):
                pass  # a docstring
            elif isinstance(n, (ast.Assign, ast.AnnAssign)):
                target = n.targets[0] if isinstance(n, ast.Assign) else n.target
                if isinstance(target, ast.Name) and isinstance(n.value, ast.Constant) and isinstance(n.value.value, str):
                    self.texts[target.id] = n.value.value
                for call in (c for c in ast.walk(n) if isinstance(c, ast.Call)):
                    root = call.func
                    while isinstance(root, (ast.Attribute, ast.Call)):
                        root = root.value if isinstance(root, ast.Attribute) else root.func
                    if isinstance(root, ast.Name) and (root.id in functions or root.id in ("ctx", "print")):
                        self.add(n, "Only constants may be set at the top level. Move this call into run().")
            else:
                self.add(n, "Only imports, constants and functions are allowed at the top level. Move this into run() "
                            "(and leave out any 'if __name__' block and class).")
        if run is None:
            self.add(None, "The file must define def run(ctx, args, data): and return a dict from it.")
            return
        a = run.args
        if [p.arg for p in a.posonlyargs + a.args] != ["ctx", "args", "data"] or a.vararg or a.kwarg or a.kwonlyargs:
            self.add(run, "The signature must be exactly def run(ctx, args, data):")
        own = _own_nodes(run)
        if any(isinstance(n, (ast.Yield, ast.YieldFrom)) for n in own):
            self.add(run, "run must return a dict, not yield. Collect the items in a list and return {'items': items}.")
        elif not any(isinstance(n, ast.Return) and n.value is not None for n in own):
            self.add(run, "run never returns a value. End it with return {'items': items} or another dict.")

    # ---------- imports
    def visit_Import(self, node):
        for a in node.names:
            if not import_ok(a.name):
                self._bad_import(node, a.name)
            else:
                self.modules[a.asname or a.name.split(".")[0]] = a.name if a.asname else a.name.split(".")[0]

    def visit_ImportFrom(self, node):
        names = [a.name for a in node.names]
        module = node.module or ""
        if node.level or not import_ok(module, names):
            return self._bad_import(node, "." * node.level + module)
        for a in node.names:
            if a.name == "*":
                self.add(node, f"Do not use import *. Import the names you need from {module}.")
            elif import_ok(f"{module}.{a.name}"):
                self.modules[a.asname or a.name] = f"{module}.{a.name}"
            elif a.name.startswith("_") or _is_module(module, a.name) or a.name in HIDDEN:
                self.add(node, f"Do not import {a.name} from {module}. " + _instead(a.name))

    def _bad_import(self, node, name: str) -> None:
        self.add(node, f"import {name} is not allowed. " + _instead(name))

    # ---------- names and attributes
    def visit_Expr(self, node):
        if not isinstance(node.value, ast.Constant):  # a docstring may say anything
            self.generic_visit(node)

    def visit_Constant(self, node):
        if isinstance(node.value, str) and re.search(r"__\w+__", node.value):
            self.add(node, "Names with double underscores are not allowed, not even in a string.")

    def visit_Attribute(self, node):
        chain = _chain(node)
        if node.attr.startswith("_"):
            self.add(node, f".{node.attr}: names that start with an underscore are not allowed. Use the documented ctx helpers.")
        elif chain and chain[0] == "ctx":
            self._ctx_use(node, chain)
        elif chain and chain[0] in self.modules and _is_module(".".join([self.modules[chain[0]], *chain[1:-1]]), chain[-1]) \
                and not _leads_to_allowed(".".join([self.modules[chain[0]], *chain[1:]])):
            self.add(node, f"{'.'.join(chain)} is another module and not allowed. " + _instead(node.attr))
        elif node.attr in HIDDEN:
            self.add(node, f".{node.attr} is not allowed. " + _instead(node.attr))
        self.generic_visit(node)

    def visit_Call(self, node):
        self.called.add(id(node.func))
        chain = _chain(node.func)
        if chain and chain[0] == "ctx" and len(chain) >= 2:
            self._ctx_call(node, chain)
        self.generic_visit(node)

    def visit_Subscript(self, node):
        if _chain(node.value) == ["ctx", "settings"]:
            self._setting(node, node.slice)
        self.generic_visit(node)

    def _ctx_use(self, node, chain: list[str]) -> None:
        name = chain[1]
        known = HELPERS.keys() | VALUES | FUNCTIONS
        if len(chain) == 2:
            if name not in known:
                self.add(node, f"ctx.{name} does not exist. ctx has: {', '.join(sorted(known))}.")
            elif isinstance(node.ctx, ast.Store):
                self.add(node, f"Do not assign to ctx.{name}. Use ctx.state.set to remember a value.")
            elif name in FUNCTIONS and id(node) not in self.called:
                self.add(node, f"ctx.{name} is a function. Write ctx.{name}(...).")
        elif name in HELPERS and len(chain) == 3:
            methods = _methods(HELPERS[name])
            if chain[2] not in methods:
                extra = " Mail cannot be sent, only drafted." if name == "gmail" else ""
                self.add(node, f"ctx.{name}.{chain[2]} does not exist. ctx.{name} has: {', '.join(methods)}.{extra}")
            elif id(node) not in self.called:
                self.add(node, f"ctx.{name}.{chain[2]} is a function. Call it.")

    def _ctx_call(self, node: ast.Call, chain: list[str]) -> None:
        path = ".".join(chain[1:])
        if path in WRITES:
            self.used_writes.add(path)
            if self.step.effect != "write":
                self.add(node, f"This script is declared effect='read', so it must not call ctx.{path}. "
                               "Return the data instead; a later step with effect='write' does the writing.")
        function = None
        if len(chain) == 2 and chain[1] in FUNCTIONS:
            function = getattr(Ctx, chain[1])
        elif len(chain) == 3 and chain[1] in HELPERS and chain[2] in _methods(HELPERS[chain[1]]):
            function = getattr(HELPERS[chain[1]], chain[2])
        if function is None:
            if path == "settings.get" and node.args:
                self._setting(node, node.args[0])
            return
        signature = inspect.signature(function)
        if not any(isinstance(a, ast.Starred) for a in node.args) and all(k.arg for k in node.keywords):
            try:
                signature.bind(None, *node.args, **{k.arg: None for k in node.keywords})
            except TypeError as e:
                shown = signature.replace(parameters=list(signature.parameters.values())[1:])
                self.add(node, f"ctx.{path}: {e}. The form is ctx.{path}{shown}.")
        if self.plan is None:
            return
        if path in ("http.get", "http.get_many", "http.post", "rss.fetch"):
            urls = node.args[:1] or [k.value for k in node.keywords if k.arg in ("url", "urls")]
            if urls and isinstance(urls[0], (ast.List, ast.Tuple)):
                urls = urls[0].elts
            elif urls and isinstance(urls[0], (ast.ListComp, ast.GeneratorExp)):
                urls = [urls[0].elt]
            for url in urls:
                host = re.match(r"https?://([^/?#]+)[/?#]", self._url_start(url))
                if host and not host_ok(host.group(1), self.plan.hosts):
                    self.add(node, f"The host {clean_host(host.group(1))} is not in the approved plan. "
                                   f"Approved hosts: {', '.join(self.plan.hosts) or 'none'}.")
        if node.args and isinstance(node.args[0], ast.Constant):
            first = node.args[0].value
            needs = {n.key: n for n in self.plan.needs}
            if path == "secret":
                names = [k for k, n in needs.items() if n.kind == "secret" and k not in (*GMAIL_SECRETS, *config.LLM_KEY_NAMES)]
                if first in GMAIL_SECRETS:
                    self.add(node, "ctx.gmail signs in by itself. Do not read the Gmail address or password.")
                elif first not in names:
                    self.add(node, f"The secret {first!r} is not in the approved plan. Approved: {', '.join(names) or 'none'}.")
            elif chain[1] == "files":
                folders = [k for k, n in needs.items() if n.kind == "folder"]
                if first not in folders:
                    self.add(node, f"The folder {first!r} is not in the approved plan. Approved folder keys: {', '.join(folders) or 'none'}.")
                elif path == "files.write" and needs[first].access != "write":
                    self.add(node, f"The folder {first!r} was approved for reading only.")

    def _url_start(self, node, whole=True) -> str:
        """The literal text a URL begins with, as far as it can be read here. The child process checks every real URL."""
        if isinstance(node, ast.Constant):
            return str(node.value) + "/" * whole  # a whole URL may end right after the host
        if isinstance(node, ast.Name):
            return self.texts.get(node.id, "") + "/" * whole
        if isinstance(node, ast.BinOp):
            return self._url_start(node.left, False)
        if isinstance(node, ast.FormattedValue):
            return self._url_start(node.value, False)
        if isinstance(node, ast.JoinedStr):
            texts = [self._url_start(part, False) for part in node.values]
            known = next((i for i, t in enumerate(texts) if not t), len(texts))
            return "".join(texts[:known])
        return ""

    def _setting(self, node, key) -> None:
        if self.plan is None or not isinstance(key, ast.Constant):
            return
        names = [n.key for n in self.plan.needs if n.kind == "setting"]
        if key.value not in names:
            self.add(node, f"The setting {key.value!r} is not in the approved plan. Settings: {', '.join(names) or 'none'}. "
                           "Values of this one request come in args.")

    # ---------- statements
    def visit_ExceptHandler(self, node):
        if (node.type is None or _broad(node)) and not _raises(node):
            self.add(node, "Do not catch every exception: it hides failures. Remove the try, or catch one specific error "
                           "such as KeyError, ValueError or ConnectionError.")
        self.generic_visit(node)

    def visit_ClassDef(self, node):
        self.add(node, "Do not define classes. Use dicts and functions.")

    def visit_AsyncFunctionDef(self, node):
        self.add(node, "Do not use async. ctx helpers are normal functions.")

    visit_AsyncFor = visit_AsyncWith = visit_Await = visit_AsyncFunctionDef

    # ---------- the whole file
    def names(self, code: types.CodeType) -> None:
        """Every name that is neither defined in the file nor a safe builtin: banned builtins and forgotten imports."""
        defined = {i.argval for i in dis.get_instructions(code) if i.opname in ("STORE_NAME", "STORE_GLOBAL")}
        todo, line = [code], None
        while todo:
            block = todo.pop()
            todo += [c for c in block.co_consts if isinstance(c, types.CodeType)]
            defined |= {i.argval for i in dis.get_instructions(block) if i.opname == "STORE_GLOBAL"}
            known = defined | SAFE_BUILTINS | {"__annotations__"}
            for i in dis.get_instructions(block):
                line = i.positions.lineno if i.positions and i.positions.lineno else line
                if i.opname not in ("LOAD_GLOBAL", "LOAD_NAME") or i.argval in known:
                    continue
                if i.argval in BANNED_BUILTINS:
                    text = f"line {line}: {i.argval} is not allowed: {BANNED_BUILTINS[i.argval]}."
                elif i.argval.startswith("__"):
                    text = f"line {line}: {i.argval} is not allowed in a script."
                elif i.argval in ("ctx", "args", "data"):
                    text = f"line {line}: {i.argval} is not known in this function. Pass it as a parameter."
                else:
                    text = f"line {line}: {i.argval} is not defined. Import it at the top of the file or define it."
                if text not in self.problems:
                    self.problems.append(text)

    def effect(self) -> None:
        if self.step.effect == "write" and not self.used_writes:
            self.add(None, "This script is declared effect='write' but writes nothing. It must call "
                           + " or ".join(f"ctx.{w}" for w in sorted(WRITES)) + " directly on ctx.")


def _chain(node) -> list[str] | None:
    """ctx.gmail.fetch -> ['ctx', 'gmail', 'fetch']; None when it does not start with a plain name."""
    parts: list[str] = []
    while isinstance(node, ast.Attribute):
        parts.append(node.attr)
        node = node.value
    return [node.id, *reversed(parts)] if isinstance(node, ast.Name) else None


def _methods(helper: type) -> list[str]:
    return [n for n, f in vars(helper).items() if inspect.isfunction(f) and not n.startswith("_")]


def _is_module(module: str, name: str) -> bool:
    """Is module.name itself a module? Only allowed modules, which are plain standard library, are ever imported here."""
    if not _leads_to_allowed(module):
        return False
    try:
        return inspect.ismodule(getattr(importlib.import_module(module), name, None))
    except ImportError:
        return False


def _leads_to_allowed(name: str) -> bool:
    return any(m == name or m.startswith(name + ".") for m in ALLOWED_IMPORTS)


def _instead(name: str) -> str:
    hint = INSTEAD.get(name.lstrip(".").split(".")[0])
    return (hint[0].upper() + hint[1:] if hint else "Use the ctx helpers or one of the allowed standard library modules") + "."


def _own_nodes(function: ast.FunctionDef) -> list[ast.AST]:
    """The nodes of a function without those of the functions inside it."""
    out, todo = [], list(function.body)
    while todo:
        n = todo.pop()
        out.append(n)
        if not isinstance(n, (ast.FunctionDef, ast.Lambda, ast.AsyncFunctionDef)):
            todo += ast.iter_child_nodes(n)
    return out
