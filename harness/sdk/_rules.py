"""What a script may import and call. The checker reads this before a run, the child process enforces it during one."""
import builtins

ALLOWED_IMPORTS = {
    "__future__", "base64", "bisect", "calendar", "collections", "collections.abc", "copy", "csv", "datetime", "decimal", "difflib",
    "email.utils", "fractions", "functools", "hashlib", "heapq", "hmac", "html", "html.parser", "io", "itertools",
    "json", "math", "operator", "random", "re", "statistics", "string", "textwrap", "time", "typing", "unicodedata",
    "urllib.parse", "xml.etree.ElementTree", "zoneinfo",
}

# name -> what to do instead
BANNED_BUILTINS = {
    "open": "use ctx.files.read / ctx.files.write",
    "eval": "use json.loads for data, or plain code",
    "exec": "write the code directly",
    "compile": "write the code directly",
    "__import__": "write a normal import at the top of the file",
    "input": "read values from args or ctx.settings",
    "breakpoint": "remove it",
    "globals": "pass values as function arguments",
    "locals": "pass values as function arguments",
    "vars": "items are plain dicts, read them with item.get('name')",
    "dir": "items are plain dicts, read them with item.get('name')",
    "getattr": "items are plain dicts, read them with item.get('name')",
    "setattr": "items are plain dicts, set them with item['name'] = value",
    "delattr": "items are plain dicts, use item.pop('name', None)",
    "help": "remove it",
    "exit": "return a dict from run",
    "quit": "return a dict from run",
}

SAFE_BUILTINS = {n for n in dir(builtins) if n not in BANNED_BUILTINS and not n.startswith("_")}


def import_ok(name: str, fromlist=()) -> bool:
    """`import a.b` needs a.b allowed. `from a import b` also passes when a.b is an allowed module."""
    return name in ALLOWED_IMPORTS or bool(fromlist) and all(f"{name}.{f}" in ALLOWED_IMPORTS for f in fromlist)


def clean_host(host: str) -> str:
    """'https://API.github.com/x' -> 'api.github.com'"""
    return host.strip().lower().split("://")[-1].split("/")[0].split(":")[0].rstrip(".")


def host_ok(host: str, approved) -> bool:
    """Exact host names only. www.x and x count as the same site, because one usually redirects to the other."""
    bare = clean_host(host).removeprefix("www.")
    return bool(bare) and bare in {clean_host(h).removeprefix("www.") for h in approved}
