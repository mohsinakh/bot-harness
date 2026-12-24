"""ctx.gmail: read the inbox and write drafts over IMAP. There is no send function, on purpose."""
import email
import email.policy
import hashlib
import imaplib
import re
import ssl
import time
from datetime import datetime
from email.message import EmailMessage
from email.utils import formatdate, getaddresses, make_msgid

from ._errors import AccessError, NetworkError, SdkError
from ._text import cap, html_to_text, trim_reply

HOST = "imap.gmail.com"
KEY_HEADER = "X-Bot-Draft-Key"
MAX_FETCH = 100          # mails per fetch call
PART_BYTES = 200_000     # read this much of each mail: the text comes before the attachments
TEXT_CHARS = 5000
REMEMBER = 2000          # draft keys kept in the bot's state
HEADERS = f"MESSAGE-ID IN-REPLY-TO REFERENCES FROM REPLY-TO SUBJECT {KEY_HEADER}"

imaplib._MAXLINE = 20_000_000  # a search in a large mailbox answers with one long line


def connect():
    import certifi
    return imaplib.IMAP4_SSL(HOST, 993, ssl_context=ssl.create_default_context(cafile=certifi.where()), timeout=20)


class GmailRefused(NetworkError):
    pass


class Gmail:
    def __init__(self, address, password, state, writes, log, connect=connect):
        self._address, self._state, self._writes, self._log = address, state, writes, log
        self._sign_in = lambda: _sign_in(connect, address, password)
        self._imap = None
        self._folders: dict[str, str] = {}   # flag -> mailbox name
        self._drafts: list[dict] | None = None

    def fetch(self, unread=True, since_uid=None, query=None, limit=20):
        limit = max(1, min(int(limit), MAX_FETCH))
        self._select("INBOX")
        criteria = ["UNSEEN"] if unread else ["ALL"]
        if since_uid is not None:
            criteria += ["UID", f"{int(since_uid) + 1}:*"]
        uids = self._search(criteria, query)
        if since_uid is None:
            chosen = uids[::-1][:limit]        # the newest first
        else:                                  # "n:*" always matches the last mail, even an older one
            chosen = [u for u in uids if u > int(since_uid)][:limit]  # the oldest first, so a cursor skips nothing
        rows = {}
        for i in range(0, len(chosen), 10):
            for attrs, raw in self._fetch(chosen[i:i + 10], f"(UID FLAGS INTERNALDATE X-GM-MSGID X-GM-THRID BODY.PEEK[]<0.{PART_BYTES}>)"):
                item = _item(attrs, raw)
                rows[item["uid"]] = item
        self._log(f"gmail: {len(uids)} matching mails, fetched {len(rows)}")
        return [rows[u] for u in chosen if u in rows]

    def create_draft(self, text, reply_to=None, to=None, subject=None, key=None):
        if not isinstance(text, str) or (reply_to is None) == (to is None):
            raise SdkError("Use ctx.gmail.create_draft(text, reply_to=mail) to answer a mail from ctx.gmail.fetch, or "
                           "ctx.gmail.create_draft(text, to='a@b.com', subject='...') for a new mail. text is a string.")
        text = text.strip()
        if reply_to is not None:
            mail = reply_to if isinstance(reply_to, dict) else {"id": reply_to}
            mail_id = str(mail.get("id", ""))
            if not re.fullmatch(r"[0-9a-f]{1,16}", mail_id):
                raise SdkError("reply_to must be a mail item from ctx.gmail.fetch, with its 'id' unchanged.")
            out = {"id": mail_id, "to": _line(mail.get("from")), "subject": _re(_line(mail.get("subject")))}
            key = _hash(mail_id)
            what = f"draft a reply to {out['to'] or mail_id}: {out['subject']}"
        else:
            people = [a for _, a in getaddresses([str(to)]) if "@" in a]
            if not people:
                raise SdkError(f"to={to!r} is not a mail address.")
            out = {"id": "", "to": ", ".join(people), "subject": _line(subject)}
            key = _hash(key or f"{out['to']}|{out['subject']}|{text}")
            out["id"], what = key, f"draft a mail to {out['to']}: {out['subject']}"
        if not text:
            return self._skip(out, "the text is empty")
        if not self._writes.allow(what):
            return {**out, "created": False, "dry_run": True, "would": what}
        if key in self._state.get("_drafted", []) or any(d["key"] == key for d in self._all_drafts()):
            return self._skip(out, "already drafted", key)

        m = EmailMessage(policy=email.policy.SMTP)
        if reply_to is not None:
            source = self._original(mail_id)
            if source is None:
                return self._skip(out, "the mail is no longer in the mailbox")
            answers = [d["in_reply_to"] for d in self._all_drafts()] + self._sent_in(source["thread"])
            if source["message_id"] and source["message_id"] in answers:
                return self._skip(out, "it already has a draft or an answer", key)
            out["to"], out["subject"] = source["reply_to"] or source["from"], _re(source["subject"])
            if source["message_id"]:
                m["In-Reply-To"] = source["message_id"]
                chain = [r for r in source["references"].split() if r != source["message_id"]]
                m["References"] = " ".join((chain[:1] + chain[1:][-8:]) + [source["message_id"]])
        m["From"], m["Subject"] = self._address, out["subject"]
        m["To"] = ", ".join(a for _, a in getaddresses([out["to"]]) if "@" in a)
        m["Date"], m["Message-ID"] = formatdate(localtime=True), make_msgid(domain=self._address.rpartition("@")[2])
        m[KEY_HEADER] = key
        m.set_content(text)
        # Long lines, because the default folding mangles long message ids.
        raw = m.as_bytes(policy=email.policy.SMTP.clone(max_line_length=990))
        self._do("append", _quote(self._folder("\\Drafts")), r"(\Draft)", imaplib.Time2Internaldate(time.time()), raw)
        self._all_drafts().append({"key": key, "in_reply_to": str(m["In-Reply-To"] or "")})
        self._remember(key)
        self._log(f"gmail: drafted for {out['to']}: {out['subject']}")
        return {**out, "created": True, "dry_run": False}

    # ---- below: not for scripts
    def _skip(self, out: dict, reason: str, key: str | None = None) -> dict:
        if key:
            self._remember(key)
        self._log(f"gmail: no draft for {out['to'] or out['id']}: {reason}")
        return {**out, "created": False, "dry_run": False, "reason": reason}

    def _remember(self, key: str) -> None:
        known = self._state.get("_drafted", [])
        if key not in known:
            self._state._put("_drafted", (known + [key])[-REMEMBER:])

    def _box(self):
        if self._imap is None:
            self._imap = self._sign_in()
        return self._imap

    def _do(self, command: str, *args, **options):
        """One IMAP command. Returns its data; everything but OK is an error worth showing."""
        try:
            status, data = getattr(self._box(), command)(*args, **options)
        except (imaplib.IMAP4.abort, OSError) as e:
            raise e if isinstance(e, NetworkError) else NetworkError(f"the connection to Gmail broke: {e}") from None
        except imaplib.IMAP4.error as e:
            status, data = "BAD", [str(e)]
        if status != "OK":
            raise GmailRefused(f"Gmail refused {command}: {_text(data[0] if data else b'')[:200]}")
        return data

    def _select(self, folder: str) -> int:
        """Always read-only, so reading never marks a mail as read. Returns the number of mails."""
        return int(self._do("select", _quote(folder), readonly=True)[0] or 0)

    def _folder(self, flag: str) -> str:
        """Folder names are translated ('[Gmail]/Entwürfe'), their flags are not."""
        if not self._folders:
            for row in self._do("list"):
                found = re.match(rb'\(([^)]*)\) (?:"[^"]*"|NIL) (.+)$', row, re.S) if isinstance(row, bytes) else None
                if found:
                    name = _text(found.group(2)).strip()
                    if name.startswith('"'):
                        name = re.sub(r"\\(.)", r"\1", name[1:-1])
                    for f in _text(found.group(1)).split():
                        self._folders.setdefault(f, name)
        if flag not in self._folders:
            raise AccessError(f"Gmail does not show its {flag[1:]} folder over IMAP. In Gmail open Settings > Labels and "
                              "tick 'Show in IMAP' for it.")
        return self._folders[flag]

    def _search(self, criteria: list[str], query: str | None = None) -> list[int]:
        args = list(criteria)
        if query:  # sent as a literal, so quotes and other alphabets need no escaping
            args = ["CHARSET", "UTF-8", *args, "X-GM-RAW"]
            self._box().literal = str(query).encode("utf-8")
        try:
            data = self._do("uid", "SEARCH", *args)
        except GmailRefused as e:
            if not query:
                raise
            raise SdkError(f"Gmail did not understand the search {query!r}: {e}. Use Gmail search words such as "
                           "'from:anna newer_than:7d'.") from None
        return sorted(int(u) for row in data if row for u in row.split())

    def _fetch(self, uids: list[int], what: str) -> list[tuple[str, bytes]]:
        return _pairs(self._do("uid", "FETCH", ",".join(map(str, uids)), what)) if uids else []

    def _headers(self, uids: list[int]) -> list[dict]:
        return [_header(a, raw) for a, raw in self._fetch(uids, f"(UID X-GM-THRID BODY.PEEK[HEADER.FIELDS ({HEADERS})])")]

    def _all_drafts(self) -> list[dict]:
        """The key and In-Reply-To of the last 500 drafts. Read once per run, compared here: Gmail's own header
        search lags behind new mails."""
        if self._drafts is None:
            count = self._select(self._folder("\\Drafts"))
            self._drafts = []
            if count:
                data = self._do("fetch", f"{max(1, count - 499)}:*", f"(UID X-GM-THRID BODY.PEEK[HEADER.FIELDS ({HEADERS})])")
                self._drafts = [_header(a, raw) for a, raw in _pairs(data)]
        return self._drafts

    def _original(self, mail_id: str) -> dict | None:
        for folder in ("INBOX", "\\All"):
            if folder != "INBOX":
                folder = self._folder(folder)
            self._select(folder)
            found = self._headers(self._search(["X-GM-MSGID", str(int(mail_id, 16))]))
            if found:
                return found[0]
        return None

    def _sent_in(self, thread: str) -> list[str]:
        """The message ids that the user already answered in this conversation."""
        self._select(self._folder("\\Sent"))
        return [h["in_reply_to"] for h in self._headers(self._search(["X-GM-THRID", thread]))]

    def _close(self) -> None:
        if self._imap is not None:
            try:
                self._imap.logout()
            except (OSError, imaplib.IMAP4.error):
                pass


def _sign_in(connect, address, password):
    if not address or not password:
        missing = "GMAIL_ADDRESS" if not address else "GMAIL_APP_PASSWORD"
        raise AccessError(f"{missing} is empty in private/keys.env.")
    try:
        box = connect()
    except OSError as e:
        raise NetworkError(f"could not reach {HOST} ({type(e).__name__}: {e})") from None
    try:
        box.login(address, "".join(password.split()))  # Google shows the password in groups of four
    except (imaplib.IMAP4.error, UnicodeEncodeError):
        raise AccessError("Gmail refused the sign-in. GMAIL_APP_PASSWORD must be an app password (16 letters, made at "
                          "https://myaccount.google.com/apppasswords), not the normal password, and it must belong to "
                          "GMAIL_ADDRESS.") from None
    return box


def _pairs(data) -> list[tuple[str, bytes]]:
    """imaplib splits a FETCH answer into (attributes, literal) and the rest of the attributes."""
    out = []
    for row in data:
        if isinstance(row, tuple):
            out.append([_text(row[0]), row[1]])
        elif out and isinstance(row, bytes):
            out[-1][0] += " " + _text(row)
    return [(a, raw) for a, raw in out]


def _header(attrs: str, raw: bytes) -> dict:
    m = email.message_from_bytes(raw, policy=email.policy.default)
    thread = re.search(r"X-GM-THRID (\d+)", attrs)
    return {"thread": thread.group(1) if thread else "0", "key": _get(m, KEY_HEADER),
            "message_id": _get(m, "Message-ID"), "in_reply_to": _get(m, "In-Reply-To"),
            "references": _get(m, "References"), "from": _get(m, "From"), "reply_to": _get(m, "Reply-To"),
            "subject": _get(m, "Subject")}


def _item(attrs: str, raw: bytes) -> dict:
    m = email.message_from_bytes(raw, policy=email.policy.default)
    number = {k: int(v) for k, v in re.findall(r"\b(UID|X-GM-MSGID|X-GM-THRID) (\d+)", attrs)}
    when = re.search(r'INTERNALDATE "([^"]+)"', attrs)
    flags = re.search(r"FLAGS \(([^)]*)\)", attrs)
    return {
        "id": f"{number['X-GM-MSGID']:x}", "uid": number["UID"], "thread_id": f"{number['X-GM-THRID']:x}",
        "message_id": _get(m, "Message-ID"), "from": _get(m, "From"), "to": _get(m, "To"), "subject": _get(m, "Subject"),
        "date": datetime.strptime(when.group(1).strip(), "%d-%b-%Y %H:%M:%S %z").astimezone().isoformat(timespec="seconds"),
        "unread": "\\seen" not in flags.group(1).lower(), "text": cap(_body(m), TEXT_CHARS),
    }


def _get(m, name: str) -> str:
    """A header as one clean line. The parser raises on some malformed headers, so fall back to the raw text."""
    try:
        return _line(m[name])
    except Exception:
        return _line(next((v for k, v in m.raw_items() if k.lower() == name.lower()), ""))


def _body(m) -> str:
    plain = html = ""
    for part in m.walk():
        kind = part.get_content_type()
        if kind not in ("text/plain", "text/html") or part.get_content_disposition() == "attachment":
            continue
        raw = part.get_payload(decode=True) or b""
        try:
            text = raw.decode(part.get_content_charset() or "utf-8", errors="replace")
        except LookupError:
            text = raw.decode("utf-8", errors="replace")
        if kind == "text/plain":
            plain = plain or text
        else:
            html = html or text
    if plain.strip():
        return trim_reply(plain)
    return trim_reply(html_to_text(html, drop_quotes=True) or html_to_text(html))


def _line(value) -> str:
    return " ".join(str(value or "").encode("utf-8", errors="replace").decode().split())


def _re(subject: str) -> str:
    return subject if re.match(r"re\s*:", subject, re.I) else f"Re: {subject}".strip()


def _hash(text: str) -> str:
    return hashlib.sha256(text.encode()).hexdigest()[:16]


def _text(raw) -> str:
    return raw.decode("utf-8", errors="replace") if isinstance(raw, bytes) else str(raw)


def _quote(name: str) -> str:
    return '"' + name.replace("\\", "\\\\").replace('"', '\\"') + '"'
