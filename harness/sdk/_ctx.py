"""The ctx object a script receives. It only wires the helpers together."""
import copy
import json
from datetime import datetime

from ._errors import AccessError, SdkError
from ._files import Files
from ._gmail import Gmail
from ._http import Http
from ._rss import Rss
from ._text import cap

MAX_LOG_LINES = 300
GMAIL_SECRETS = ("GMAIL_ADDRESS", "GMAIL_APP_PASSWORD")


class Writes:
    """Every write helper asks here first."""

    def __init__(self, effect: str, dry_run: bool, log):
        self._effect, self._dry_run, self._log = effect, dry_run, log

    def allow(self, what: str) -> bool:
        if self._effect != "write":
            raise SdkError(f"This step is declared effect='read', so it must not {what.split(' ')[0]}. "
                           "Return the data; a later step with effect='write' does the writing.")
        if self._dry_run:
            self._log(f"[dry run] would {what}")
        return not self._dry_run


class State:
    """What the bot remembers between runs. Changes are staged here and saved by the engine after a successful run."""

    def __init__(self, saved: dict):
        self._saved, self._patch = saved, {}

    def get(self, key, default=None):
        value = self._patch[key] if key in self._patch else self._saved.get(key)
        return default if value is None else copy.deepcopy(value)

    def set(self, key, value):
        if not isinstance(key, str) or key.startswith("_"):
            raise SdkError("ctx.state.set needs a string key that does not start with '_'.")
        self._put(key, value)

    def _put(self, key, value):
        try:
            text = json.dumps(value)
        except (TypeError, ValueError):
            raise SdkError(f"ctx.state.set({key!r}, ...) needs plain data: text, numbers, lists, dicts.") from None
        if len(text) > 500_000:
            raise SdkError(f"ctx.state.set({key!r}, ...) is too large. Keep only the last entries, such as ids[-1000:].")
        self._patch[key] = json.loads(text)


class Ctx:
    def __init__(self, request: dict, *, transport=None, imap=None):
        self.logs: list[str] = []
        self.settings: dict = request.get("settings", {})
        self.dry_run: bool = request.get("dry_run", False)
        self._secrets: dict = request.get("secrets", {})
        writes = Writes(request.get("effect", "read"), self.dry_run, self.log)
        self.state = State(request.get("state", {}))
        self.http = Http(request.get("hosts", []), writes, self.log, transport)
        self.rss = Rss(self.http)
        self.files = Files(request.get("folders", {}), writes, self.log, request.get("denied", []))
        self.gmail = Gmail(*(self._secrets.get(n) for n in GMAIL_SECRETS), self.state, writes, self.log,
                           **({"connect": imap} if imap else {}))

    def secret(self, name):
        if name in GMAIL_SECRETS:
            raise SdkError("ctx.gmail signs in by itself. Do not read the Gmail password.")
        if name not in self._secrets:
            allowed = [n for n in self._secrets if n not in GMAIL_SECRETS]
            raise SdkError(f"The secret {name!r} is not approved for this bot. Approved: {', '.join(allowed) or 'none'}.")
        if not self._secrets[name]:
            raise AccessError(f"{name} is empty in private/keys.env.")
        return self._secrets[name]

    def log(self, message):
        if len(self.logs) < MAX_LOG_LINES:
            self.logs.append(cap(str(message), 500))

    def now(self):
        return datetime.now().astimezone()

    def _close(self):
        self.http._close()
        self.gmail._close()
