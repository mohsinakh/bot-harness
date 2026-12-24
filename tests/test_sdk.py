"""The ctx helpers. Gmail runs against a small IMAP server on localhost that answers the way Gmail does."""
import email
import email.policy
import imaplib
import os
import re
import socketserver
import tempfile
import threading
from datetime import datetime

os.environ.setdefault("HARNESS_DATA_DIR", tempfile.mkdtemp())

import httpx
import pytest

from harness import sdk
from harness.sdk import _main, _rss, _text

_main._package()  # execute() uses the package under the name it has in the child process
ADDRESS, PASSWORD = "me@gmail.com", "abcd efgh ijkl mnop"


# ---------- a stand-in for imap.gmail.com
class Mailbox:
    def __init__(self):
        self.folders = {"INBOX": [], "[Gmail]/Entw&APw-rfe": [], "[Gmail]/Gesendet": [], '[Gmail]/Alle "Nachrichten"': []}
        self.commands: list[str] = []
        self.next = 100
        self.password = "abcdefghijklmnop"
        self.fail_append_after = None

    drafts = property(lambda self: self.folders["[Gmail]/Entw&APw-rfe"])

    def add(self, folder, raw, seen=False, thread=None, all_mail=True):
        self.next += 1
        raw = raw if isinstance(raw, bytes) else raw.replace("\n", "\r\n").encode("utf-8")
        m = {"uid": self.next, "msgid": 1_800_000_000_000_000_000 + self.next, "thread": thread or 1_700_000_000_000_000_000 + self.next,
             "seen": seen, "raw": raw}
        self.folders[folder].append(m)
        if all_mail and folder != '[Gmail]/Alle "Nachrichten"':
            self.folders['[Gmail]/Alle "Nachrichten"'].append({**m, "uid": m["uid"] + 5000})
        return m


class Session(socketserver.StreamRequestHandler):
    def handle(self):
        box: Mailbox = self.server.box
        selected: list = []
        self.wfile.write(b"* OK Gimap ready\r\n")
        while line := self.rfile.readline():
            line = line.rstrip(b"\r\n")
            literal = b""
            if m := re.search(rb"\{(\d+)\}$", line):
                self.wfile.write(b"+ go ahead\r\n")
                literal = self.rfile.read(int(m.group(1)))
                self.rfile.readline()
            text = line.decode()
            box.commands.append(re.sub(r"LOGIN .*", "LOGIN", text.split(" ", 1)[1]))
            tag, _, rest = text.partition(" ")
            command = rest.split(" ")[0].upper()
            done = f"{tag} OK done\r\n".encode()
            if command == "CAPABILITY":
                self.wfile.write(b"* CAPABILITY IMAP4rev1 X-GM-EXT-1 UIDPLUS\r\n")
            elif command == "LOGIN":
                if rest != f'LOGIN {ADDRESS} "{box.password}"':
                    done = f"{tag} NO [AUTHENTICATIONFAILED] Invalid credentials (Failure)\r\n".encode()
            elif command == "LIST":
                self.wfile.write(b'* LIST (\\HasNoChildren) "/" "INBOX"\r\n* LIST (\\HasChildren \\Noselect) "/" "[Gmail]"\r\n'
                                 b'* LIST (\\Drafts \\HasNoChildren) "/" "[Gmail]/Entw&APw-rfe"\r\n* LIST (\\HasNoChildren \\Sent) "/" "[Gmail]/Gesendet"\r\n'
                                 b'* LIST (\\All \\HasNoChildren) "/" "[Gmail]/Alle \\"Nachrichten\\""\r\n')
            elif command in ("EXAMINE", "SELECT"):
                selected = box.folders[self._name(rest)]
                self.wfile.write(f"* {len(selected)} EXISTS\r\n".encode())
            elif command == "APPEND":
                if box.fail_append_after is not None and len(box.drafts) >= box.fail_append_after:
                    return  # the connection drops
                m = email.message_from_bytes(literal, policy=email.policy.default)
                parent = next((x for f in box.folders.values() for x in f if m["In-Reply-To"] and f"Message-ID: {m['In-Reply-To']}".encode() in x["raw"]), None)
                box.add(self._name(rest), literal, thread=parent and parent["thread"])
            elif rest.upper().startswith("UID SEARCH"):
                if literal == b"broken(":
                    done = f"{tag} BAD Could not parse command\r\n".encode()
                else:
                    uids = [str(x["uid"]) for x in selected if self._match(x, rest, literal, selected)]
                    self.wfile.write(("* SEARCH " + " ".join(uids)).rstrip().encode() + b"\r\n")
            elif command == "FETCH" or rest.upper().startswith("UID FETCH"):
                assert "PEEK" in rest
                by_uid = rest.upper().startswith("UID")
                which = rest.split(" ")[2 if by_uid else 1]
                for n, x in enumerate(selected, 1):
                    if by_uid and str(x["uid"]) in which.split(",") or not by_uid and n >= int(which.split(":")[0]):
                        self._send(n, x, rest)
            self.wfile.write(done)
            if command == "LOGOUT":
                return

    @staticmethod
    def _name(rest):
        return re.sub(r"\\(.)", r"\1", re.search(r'"((?:\\.|[^"\\])*)"', rest).group(1))

    @staticmethod
    def _match(x, rest, literal, selected):
        if "UNSEEN" in rest and x["seen"]:
            return False
        if m := re.search(r"UID (\d+):\*", rest):
            last = max(y["uid"] for y in selected)
            if not min(int(m.group(1)), last) <= x["uid"] <= max(int(m.group(1)), last):
                return False  # like a real server: "900:*" still matches the last mail
        for word, key in (("X-GM-MSGID", "msgid"), ("X-GM-THRID", "thread")):
            if (m := re.search(word + r" (\d+)", rest)) and int(m.group(1)) != x[key]:
                return False
        return literal in x["raw"]

    def _send(self, n, x, rest):
        raw = x["raw"]
        if "HEADER.FIELDS" in rest:
            wanted = re.search(r"FIELDS \(([^)]*)\)", rest).group(1).lower().split()
            head = raw.split(b"\r\n\r\n")[0] + b"\r\n"
            raw = b"".join(h for h in re.findall(rb"[^\r\n]+\r\n(?:[ \t][^\r\n]*\r\n)*", head) if h.split(b":")[0].decode().lower() in wanted) + b"\r\n"
            part = "BODY[HEADER.FIELDS (X)]"
        else:
            raw, part = raw[:200_000], "BODY[]<0>"
        flags = f"FLAGS ({chr(92) + 'Seen' if x['seen'] else ''})"
        self.wfile.write(f'* {n} FETCH (X-GM-THRID {x["thread"]} X-GM-MSGID {x["msgid"]} UID {x["uid"]} INTERNALDATE "24-Dec-2026 10:00:00 +0000" '
                         f'{part} {{{len(raw)}}}\r\n'.encode() + raw + f" {flags})\r\n".encode())


@pytest.fixture
def box():
    server = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Session)
    server.daemon_threads = True
    server.box = Mailbox()
    threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True).start()
    server.box.connect = lambda: imaplib.IMAP4("127.0.0.1", server.server_address[1], timeout=5)
    yield server.box
    server.shutdown()
    server.server_close()


def execute(source, *, box=None, web=None, effect="read", data=None, args=None, **request):
    stand_ins = {"imap": box.connect} if box else {}
    if web:
        stand_ins["transport"] = httpx.MockTransport(web)
    return _main.execute({"file": "s.py", "source": source, "effect": effect, "args": args or {}, "data": data or {}, "hosts": ["api.example.com"],
                          "secrets": {"GMAIL_ADDRESS": ADDRESS, "GMAIL_APP_PASSWORD": PASSWORD}, **request}, **stand_ins)


def call(expression, **k):
    out = execute(f"def run(ctx, args, data):\n    return {{'r': {expression}}}\n", **k)
    assert out["ok"], out["error"]
    return out["data"]["r"]


def failure(expression, **k):
    out = execute(f"def run(ctx, args, data):\n    return {{'r': {expression}}}\n", **k)
    assert not out["ok"]
    return out["error"]


def mail(n=1, sender="Anna Müller <anna@x.com>", body="Can we meet on Friday?", extra=""):
    return f"From: {sender}\nTo: me@gmail.com\nSubject: Meeting {n}\nMessage-ID: <m{n}@x.com>\n{extra}Content-Type: text/plain; charset=utf-8\n\n{body}\n"


# ---------- reading mail
def test_fetch_returns_clean_items(box):
    m = box.add("INBOX", mail(body="Yes, Friday.\n\nOn Mon, 21 Dec 2026 at 10:00, Me <me@gmail.com> wrote:\n> old text"))
    box.add("INBOX", mail(2), seen=True)
    [item] = call("ctx.gmail.fetch()", box=box)
    assert item == {"id": f"{m['msgid']:x}", "uid": m["uid"], "thread_id": f"{m['thread']:x}", "message_id": "<m1@x.com>",
                    "from": "Anna Müller <anna@x.com>", "to": "me@gmail.com", "subject": "Meeting 1", "unread": True, "text": "Yes, Friday.",
                    "date": datetime.fromisoformat("2026-12-24T10:00:00+00:00").astimezone().isoformat()}
    assert [i["unread"] for i in call("ctx.gmail.fetch(unread=False)", box=box)] == [False, True]


def test_fetch_never_marks_mail_as_read(box):
    box.add("INBOX", mail())
    call("ctx.gmail.fetch()", box=box)
    assert not any(c.startswith(("SELECT", "UID STORE")) for c in box.commands) and any(c.startswith("EXAMINE") for c in box.commands)
    assert all("PEEK" in c for c in box.commands if "FETCH" in c)


def test_limit_and_order(box):
    uids = [box.add("INBOX", mail(n))["uid"] for n in range(5)]
    got = lambda how: [i["uid"] for i in call(f"ctx.gmail.fetch({how})", box=box)]
    assert got("limit=2") == [uids[4], uids[3]]                            # the newest first
    assert got(f"limit=2, since_uid={uids[0]}") == [uids[1], uids[2]]      # a cursor: the oldest first, nothing is skipped
    assert got(f"since_uid={uids[4]}") == []                               # although "n:*" matches the last mail


def test_query_goes_out_as_a_literal(box):
    box.add("INBOX", mail(1))
    box.add("INBOX", mail(2, body='Grüße "quoted"'))
    assert [i["subject"] for i in call("""ctx.gmail.fetch(query='Grüße "quoted"')""", box=box)] == ["Meeting 2"]
    assert "did not understand the search" in failure("ctx.gmail.fetch(query='broken(')", box=box)


def test_odd_mails_do_not_stop_a_fetch(box):
    box.add("INBOX", b"\r\n")                                                                    # nothing at all
    box.add("INBOX", b"From: <broken\r\nSubject: =?x-unknown?q?a?=\r\nContent-Type: text/plain; charset=nonsense\r\n\r\nhi \xff")
    box.add("INBOX", mail(3).replace("text/plain; charset=utf-8", "text/html").replace("Can we meet on Friday?",
            "<style>p{}</style><p>Hello&nbsp;<b>you</b></p><div class='gmail_quote'>old<div>older</div></div><br>Bye"))
    box.add("INBOX", 'From: a@b.c\nContent-Type: multipart/mixed; boundary="B"\n\n--B\nContent-Type: text/plain\n\nthe text\n--B\n'
                     'Content-Type: application/pdf\nContent-Disposition: attachment\nContent-Transfer-Encoding: base64\n\n' + "QUJD" * 100_000)
    texts = [i["text"] for i in call("ctx.gmail.fetch(limit=9)", box=box)]
    assert texts[0] == "the text" and "Hello you" in texts[1] and "old" not in texts[1] and "Bye" in texts[1]
    assert texts[2].startswith("hi") and texts[3] == ""


def test_long_mails_are_cut(box):
    box.add("INBOX", mail(body="word " * 5000))
    [item] = call("ctx.gmail.fetch()", box=box)
    assert len(item["text"]) < 5100 and item["text"].endswith("[cut]")


def test_refused_sign_in_is_the_users_problem(box):
    box.password = "something else"
    error = failure("ctx.gmail.fetch()", box=box)
    assert error.startswith("Access needed: ") and "app password" in error and "mnop" not in error
    assert "GMAIL_APP_PASSWORD is empty" in failure("ctx.gmail.fetch()", box=box, secrets={"GMAIL_ADDRESS": ADDRESS, "GMAIL_APP_PASSWORD": ""})


# ---------- drafts
def draft(box, items, state=None, **k):
    return execute(sdk.WRITE_EXAMPLE, box=box, effect="write", data={"items": items}, state=state or {}, **k)


def fetched(box, **k):
    return [{**m, "llm": {"ok": True, "reason": "", "draft": "Friday works.\n\nBest,\nMö"}} for m in call("ctx.gmail.fetch()", box=box, **k)]


def test_a_reply_draft_is_threaded_and_lands_in_the_drafts_folder(box):
    source = box.add("INBOX", mail(extra="Reply-To: desk@x.com\nReferences: " + " ".join(f"<{'r' * 70}{n}@x.com>" for n in range(12)) + "\n"))
    out = draft(box, fetched(box))
    assert out["ok"] and out["data"]["created"] == 1, out
    [d] = box.drafts
    m = email.message_from_bytes(d["raw"], policy=email.policy.default)
    assert m["To"] == "desk@x.com" and m["From"] == ADDRESS and m["Subject"] == "Re: Meeting 1" and m["In-Reply-To"] == "<m1@x.com>"
    refs = m["References"].split()
    assert refs[0].endswith("0@x.com>") and refs[-1] == "<m1@x.com>" and len(refs) == 10 and b"=?utf-8" not in d["raw"].split(b"\r\n\r\n")[0]
    assert m.get_content().replace("\r\n", "\n") == "Friday works.\n\nBest,\nMö\n" and d["thread"] == source["thread"]
    assert any(c.startswith('APPEND "[Gmail]/Entw&APw-rfe" (\\Draft)') for c in box.commands)
    assert out["state_patch"]["_drafted"] and not out["data"]["items"][0]["dry_run"]


def test_a_repeated_run_makes_no_second_draft(box):
    box.add("INBOX", mail())
    items = fetched(box)
    first = draft(box, items)
    assert first["data"]["created"] == 1
    again = draft(box, items, state=first["state_patch"])  # the normal case: the bot remembers
    lost = draft(box, items)                               # the first run failed later on, so nothing was remembered
    assert again["data"]["created"] == lost["data"]["created"] == 0 and len(box.drafts) == 1
    assert lost["data"]["items"][0]["reason"] == "already drafted" and lost["state_patch"]["_drafted"]


def test_an_edited_draft_or_an_answer_also_counts(box):
    box.add("INBOX", mail(1))
    source = box.add("INBOX", mail(2))
    box.add("[Gmail]/Entw&APw-rfe", mail(8, sender=ADDRESS, extra="In-Reply-To: <m1@x.com>\n"))  # Gmail drops our header when the user edits
    box.add("[Gmail]/Gesendet", mail(9, sender=ADDRESS, extra="In-Reply-To: <m2@x.com>\n"), thread=source["thread"])
    out = draft(box, fetched(box))
    assert out["ok"] and [i["reason"] for i in out["data"]["items"]] == ["it already has a draft or an answer"] * 2 and len(box.drafts) == 1


def test_a_new_mail_in_the_same_conversation_gets_its_own_draft(box):
    first = box.add("INBOX", mail(1))
    draft(box, fetched(box))
    first["seen"] = True
    box.add("INBOX", mail(2, extra="In-Reply-To: <m1@x.com>\n"), thread=first["thread"])
    assert draft(box, fetched(box))["data"]["created"] == 1 and len(box.drafts) == 2


def test_a_run_that_breaks_halfway_is_finished_by_the_next(box):
    for n in range(4):
        box.add("INBOX", mail(n))
    items = fetched(box)
    box.fail_append_after = 2
    broken = draft(box, items)
    assert broken["error"].startswith("Network problem: ") and broken["state_patch"] == {} and len(box.drafts) == 2
    box.fail_append_after = None
    assert draft(box, items)["data"]["created"] == 2 and len(box.drafts) == 4


def test_an_archived_mail_is_found_and_a_deleted_one_is_skipped(box):
    box.add("INBOX", mail(1))
    box.add("INBOX", mail(2))
    items = fetched(box)
    box.folders["INBOX"].clear()
    box.folders['[Gmail]/Alle "Nachrichten"'].pop()
    out = draft(box, items)
    assert {i["subject"]: i.get("reason") for i in out["data"]["items"]} == {"Re: Meeting 1": None, "Re: Meeting 2": "the mail is no longer in the mailbox"}


def test_dry_run_touches_nothing(box):
    box.add("INBOX", mail())
    items = fetched(box)
    box.commands.clear()
    out = draft(box, items, dry_run=True)
    assert out["ok"] and out["data"]["items"][0]["dry_run"] and out["data"]["created"] == 0 and box.commands == []
    assert out["logs"] == ["[dry run] would draft a reply to Anna Müller <anna@x.com>: Re: Meeting 1"]


def test_a_new_mail_draft_and_its_key(box):
    make = lambda text, key: call(f"ctx.gmail.create_draft({text!r}, to='Bob <bob@x.com>', subject='Week\\nly', key={key!r})", box=box, effect="write")
    assert make("a", "week-1")["created"] and not make("b", "week-1")["created"] and make("b", "week-2")["created"]
    m = email.message_from_bytes(box.drafts[0]["raw"], policy=email.policy.default)
    assert m["To"] == "bob@x.com" and m["Subject"] == "Week ly" and m["In-Reply-To"] is None


def test_wrong_use_of_create_draft_is_explained(box):
    assert "reply_to=mail" in failure("ctx.gmail.create_draft({'id': '1'}, 'text')", effect="write", box=box)
    assert "unchanged" in failure("ctx.gmail.create_draft('text', reply_to={'id': 'nope!'})", effect="write", box=box)
    assert "not a mail address" in failure("ctx.gmail.create_draft('text', to='Bob')", effect="write", box=box)
    assert "effect='read'" in failure("ctx.gmail.create_draft('text', to='b@x.com')", box=box)
    assert call("ctx.gmail.create_draft('  ', to='b@x.com')", effect="write", box=box)["reason"] == "the text is empty"
    assert box.drafts == []


def test_there_is_no_way_to_send():
    from harness.sdk import _gmail
    public = [n for n in vars(_gmail.Gmail) if not n.startswith("_")]
    assert public == ["fetch", "create_draft"]
    source = open(_gmail.__file__, encoding="utf-8").read()
    assert "smtplib" not in source and "SMTP(" not in source


# ---------- text
@pytest.mark.parametrize("text, kept", [
    ("Hi\n\nOn Mon, Dec 21, 2026 at 5:00 PM A Very Long Name\n<a@b.c> wrote:\n\n> old", "Hi"),
    ("Ja\n\nAm Mo., 21. Dez. 2026 um 17:00 Uhr schrieb A <a@b.c>:\n> alt", "Ja"),
    ("Ok\n\n-----Original Message-----\nFrom: x\nold", "Ok"),
    ("Ok\n\n________________________________\nFrom: x\nSent: y\nold", "Ok"),
    ("Ok\n\nFrom: x\nSent: y\nTo: z\nSubject: s\nold", "Ok"),
    ("Text\n\n-- \nAnna\nCEO", "Text"), ("Text\n\nSent from my iPhone", "Text"),
    ("> a question\nmy answer", "> a question\nmy answer"),
    ("On Monday we wrote the plan.\nIt is good.", "On Monday we wrote the plan.\nIt is good."),
    ("> only a quote", "> only a quote"),
])
def test_quotes_and_signatures_are_trimmed(text, kept):
    assert _text.trim_reply(text) == kept


def test_hostile_text_does_not_hang():
    import time
    start = time.monotonic()
    for text in (("On " + "a" * 190 + "\n") * 1000, "On a\n" * 40_000, ">" * 200_000, "From: a\n" * 25_000, "-- \n" * 50_000, "<div class=gmail_quote>" * 9000):
        _text.trim_reply(text)
        _text.html_to_text(text, drop_quotes=True)
    assert time.monotonic() - start < 5


# ---------- http
def test_http_get_post_and_dry_run():
    seen = []

    def web(r):
        seen.append((r.method, str(r.url), r.headers.get("x-key"), r.content))
        return httpx.Response(200, json={"ok": 1})
    assert call("ctx.http.get('https://api.example.com/a?x=1', params={'q': 'ü', 'n': None}, headers={'X-Key': 'k'}).json()", web=web) == {"ok": 1}
    assert call("ctx.http.post('https://api.example.com/b', json={'t': 1}).json()", web=web, effect="write") == {"ok": 1}
    assert seen == [("GET", "https://api.example.com/a?x=1&q=%C3%BC", "k", b""), ("POST", "https://api.example.com/b", None, b'{"t":1}')]
    out = execute("def run(ctx, args, data):\n    r = ctx.http.post('https://api.example.com/b?key=s', json={'t': 1})\n    return {'s': r.status, 'j': r.json()}\n",
                  web=web, effect="write", dry_run=True)
    assert out["data"] == {"s": 200, "j": {}} and len(seen) == 2 and out["logs"] == ['[dry run] would POST {"t": 1} to https://api.example.com/b']


@pytest.mark.parametrize("url, message", [
    ("http://api.example.com/", "only https"), ("https://api.example.com:8443/", "only https"), ("https://evil.com/", "not approved"),
    ("https://api.example.com.evil.com/", "not approved"), ("https://api.example.com@evil.com/", "not approved"), ("https://127.0.0.1/", "not approved"),
    ("file:///etc/passwd", "only https"), ("nonsense", "only https")])
def test_http_refuses(url, message):
    assert message in failure(f"ctx.http.get({url!r}).status", web=lambda r: httpx.Response(200))


def test_every_redirect_is_checked():
    def web(r):
        if r.url.host == "www.api.example.com":
            return httpx.Response(200, json={"key": r.headers.get("x-key"), "auth": r.headers.get("authorization")})
        return httpx.Response(302, headers={"location": "https://evil.com/" if r.url.path == "/evil" else "https://www.api.example.com/"})
    headers = "headers={'X-Key': 'k', 'Authorization': 'a'}"
    assert call(f"ctx.http.get('https://api.example.com/', {headers}).json()", web=web) == {"key": None, "auth": None}
    assert "evil.com' is not approved" in failure("ctx.http.get('https://api.example.com/evil').status", web=web)
    assert "too many times" in failure("ctx.http.get('https://api.example.com/').status",
                                       web=lambda r: httpx.Response(302, headers={"location": "https://api.example.com/"}))


def test_retries(monkeypatch):
    waits, calls = [], []
    monkeypatch.setattr("time.sleep", waits.append)

    def web(r):
        calls.append(r.method)
        return httpx.Response(429, headers={"retry-after": "3"}) if len(calls) == 1 else httpx.Response(503) if len(calls) == 2 else httpx.Response(200)
    assert call("ctx.http.get('https://api.example.com/').status", web=web) == 200 and waits == [3, 2]
    calls[:] = ["GET"]  # the next answer is 503, and the POST may have been carried out
    assert call("ctx.http.post('https://api.example.com/').status", web=web, effect="write") == 503 and calls == ["GET", "POST"]

    def down(r):
        raise httpx.ConnectError("refused")
    error = failure("ctx.http.get('https://api.example.com/').status", web=down)
    assert error.startswith("Network problem: ") and "did not answer" in error
    caught = "def run(ctx, args, data):\n    try:\n        ctx.http.get('https://api.example.com/')\n    except ConnectionError:\n        return {'up': False}\n    return {'up': True}\n"
    assert execute(caught, web=down)["data"] == {"up": False}


def test_get_many_is_parallel_and_keeps_the_order():
    import time
    busy, most, lock = [0], [0], threading.Lock()

    def web(r):
        with lock:
            busy[0] += 1
            most[0] = max(most[0], busy[0])
        time.sleep(0.02)
        with lock:
            busy[0] -= 1
        n = int(r.url.path[1:])
        if n == 3:
            raise httpx.ReadError("gone")
        return httpx.Response(404 if n == 4 else 200, json={"n": n, "key": r.headers.get("x-key")})
    source = """
def run(ctx, args, data):
    found = ctx.http.get_many([f"https://api.example.com/{n}" for n in range(60)] + ["https://evil.com/x", None], headers={"X-Key": "k"})
    return {"items": [r.json() | {"id": n} for n, r in enumerate(found) if r.ok], "bad": [(n, r.status, r.text) for n, r in enumerate(found) if not r.ok]}
"""
    out = execute(source, web=web)
    assert out["ok"], out["error"]
    assert [i["n"] for i in out["data"]["items"]] == [n for n in range(60) if n not in (3, 4)] and out["data"]["items"][0]["key"] == "k"
    assert [b[:2] for b in out["data"]["bad"]] == [[3, 0], [4, 404], [60, 0], [61, 0]]
    assert 8 <= most[0] <= 16
    assert out["logs"][0].startswith("GET 62 URLs, the first https://api.example.com/0 -> 58 ok, 4 failed") and len(out["logs"]) == 5
    assert any("evil.com' is not approved" in line for line in out["logs"])


def test_get_many_raises_when_nothing_worked_or_it_is_misused(monkeypatch):
    monkeypatch.setattr("time.sleep", lambda _: None)
    many = lambda urls, web: failure(f"[r.status for r in ctx.http.get_many({urls})]", web=web)
    two = "['https://api.example.com/1', 'https://api.example.com/2']"
    assert "answered status 404" in many(two, lambda r: httpx.Response(404)) and many(two, lambda r: httpx.Response(503)).startswith("Network problem: ")
    assert "not approved" in many("['https://evil.com/']", lambda r: httpx.Response(200))
    assert "needs a list" in many("'https://api.example.com/'", None) and "at most 500 URLs, not 501" in many("['x'] * 501", None)
    assert call("ctx.http.get_many([])") == []

    def one_down(r):
        if r.url.path == "/2":
            raise httpx.ConnectError("refused")
        return httpx.Response(200, json=1)
    assert "did not answer" in failure(f"[r.json() for r in ctx.http.get_many({two})]", web=one_down)  # not skipped, so it is told


def test_get_many_gives_up_in_time(monkeypatch):
    import time
    monkeypatch.setattr("harness_sdk._http.MANY_SECONDS", 1.5)

    def slow(r):
        time.sleep(0.4)
        return httpx.Response(200)
    out = execute("def run(ctx, args, data):\n    rs = ctx.http.get_many(['https://api.example.com/'] * 100)\n    return {'ok': sum(r.ok for r in rs), 'n': len(rs)}\n", web=slow)
    assert out["data"]["n"] == 100 and 16 <= out["data"]["ok"] < 60 and "was not fetched" in " ".join(out["logs"])


def test_an_error_the_script_wraps_keeps_its_kind():
    def down(r):
        raise httpx.ConnectError("refused")
    wrap = "def run(ctx, args, data):\n    try:\n        ctx.http.get('https://api.example.com/')\n    except Exception as e:\n        raise RuntimeError('no news')%s\n    return {}\n"
    for how in ("", " from e"):
        error = execute(wrap % how, web=down)["error"]
        assert error.startswith("Network problem: ") and "RuntimeError: no news" in error


def test_http_size_and_status_errors(monkeypatch):
    assert "larger than 5 MB" in failure("ctx.http.get('https://api.example.com/').status", web=lambda r: httpx.Response(200, content=b"x" * 5_000_001))
    error = failure("ctx.http.get('https://api.example.com/').json()", web=lambda r: httpx.Response(404, text="<h1>Not found</h1>"))
    assert "answered 404" in error and "Not found" in error
    status = lambda n: failure("ctx.http.get('https://api.example.com/').raise_for_status()", web=lambda r: httpx.Response(n, text="why"))
    assert "Check the header" in status(401) and not status(404).startswith("Network problem") and "'why'" in status(404)
    monkeypatch.setattr("time.sleep", lambda _: None)
    assert status(503).startswith("Network problem: ")
    assert call("ctx.http.get('https://api.example.com/').raise_for_status()", web=lambda r: httpx.Response(204)) is None


# ---------- rss
def test_rss_and_atom():
    feed = """<?xml version="1.0"?><rss xmlns:content="c"><channel><title>T</title><item><title>A &amp;amp; B</title><link>https://x/1</link>
      <pubDate>Thu, 24 Dec 2026 10:00:00 GMT</pubDate><description>&lt;p&gt;Hi &lt;b&gt;you&lt;/b&gt;&lt;/p&gt;</description></item>
      <item><guid>g2</guid><title>Two</title></item><item><guid>g2</guid><title>Again</title></item></channel></rss>"""
    items = call("ctx.rss.fetch('https://api.example.com/feed')", web=lambda r: httpx.Response(200, text=feed))
    assert [i["id"] for i in items] == ["https://x/1", "g2"] and items[0]["title"] == "A & B" and items[0]["summary"] == "Hi you"
    assert datetime.fromisoformat(items[0]["published"]) == datetime.fromisoformat("2026-12-24T10:00:00+00:00") and items[1]["published"] == ""
    [entry] = _rss.parse(b'<feed xmlns="http://www.w3.org/2005/Atom"><entry><id>e</id><title>E</title><link rel="self" href="no"/><link href="https://x/e"/>'
                         b'<updated>2026-12-24T10:00:00Z</updated></entry></feed>', "u")
    assert entry["link"] == "https://x/e" and entry["published"]


def test_bad_feeds():
    assert "not an RSS or Atom feed" in failure("ctx.rss.fetch('https://api.example.com/')", web=lambda r: httpx.Response(200, text="<html><br></html>"))
    assert "status 404" in failure("ctx.rss.fetch('https://api.example.com/')", web=lambda r: httpx.Response(404))
    assert "entities" in failure("ctx.rss.fetch('https://api.example.com/')", web=lambda r: httpx.Response(200, text='<!DOCTYPE a [<!ENTITY b "c">]><a/>'))


# ---------- files and state
def test_files(tmp_path):
    (tmp_path / "in" / "sub").mkdir(parents=True)
    (tmp_path / "in" / "a.txt").write_text("hällo")
    (tmp_path / "in" / "b.bin").write_bytes(b"\0\1")
    (tmp_path / "in" / ".hidden").write_text("x")
    (tmp_path / "secret.txt").write_text("secret")
    (tmp_path / "in" / "link").symlink_to(tmp_path / "secret.txt")
    folders = {"docs": {"path": str(tmp_path / "in"), "access": "write"}, "look": {"path": str(tmp_path / "in"), "access": "read"},
               "gone": {"path": "/no/such", "access": "read"}}
    k = {"folders": folders, "effect": "write"}
    assert [(i["id"], i["is_folder"]) for i in call("ctx.files.list('docs')", **k)] == [("a.txt", False), ("b.bin", False), ("sub", True)]
    assert call("ctx.files.read('docs', 'a.txt')", **k) == "hällo"
    for path, message in [("../secret.txt", "outside"), (str(tmp_path / "secret.txt"), "outside"), ("link", "outside"), ("b.bin", "not a text file"), ("no.txt", "no file")]:
        assert message in failure(f"ctx.files.read('docs', {path!r})", **k)
    assert "outside" in failure("ctx.files.write('docs', '../x.txt', 'x')", **k) and "outside" in failure("ctx.files.write('docs', 'link', 'x')", **k)
    assert call("ctx.files.write('docs', 'new/r.txt', 'x')", **k, dry_run=True)["would"] and not (tmp_path / "in" / "new").exists()
    assert call("ctx.files.write('docs', 'new/r.txt', 'x')", **k) and (tmp_path / "in" / "new" / "r.txt").read_text() == "x"
    assert "already exists" in failure("ctx.files.write('docs', 'new/r.txt', 'y')", **k)
    assert call("ctx.files.write('docs', 'new/r.txt', 'y', overwrite=True)", **k) and (tmp_path / "in" / "new" / "r.txt").read_text() == "y"
    assert "reading only" in failure("ctx.files.write('look', 'z.txt', 'x')", **k)
    assert "folder keys: docs" in failure("ctx.files.list('nope')", **k) and failure("ctx.files.list('gone')", **k).startswith("Access needed: ")
    assert (tmp_path / "secret.txt").read_text() == "secret"


def test_state_rules():
    assert "plain data" in failure("ctx.state.set('a', {1, 2})") and "start with '_'" in failure("ctx.state.set('_drafted', [])")
    out = execute("def run(ctx, args, data):\n    ctx.state.set('a', None)\n    return {'a': ctx.state.get('a', 5)}\n", state={"a": 1})
    assert out["data"] == {"a": 5} and out["state_patch"] == {"a": None}


# ---------- the text for the LLM
def test_the_reference_is_true_and_short(box):
    from harness import checker
    from harness.sdk._rules import ALLOWED_IMPORTS
    text = sdk.reference()
    assert len(text) < 10_000 and len(sdk.capabilities().splitlines()) <= 13
    for name, helper in checker.HELPERS.items():
        for method in checker._methods(helper):
            assert f"ctx.{name}.{method}(" in text, f"{name}.{method} is not documented"
    for name in checker.FUNCTIONS | checker.VALUES:
        assert f"ctx.{name}" in text
    assert all(m in text for m in ALLOWED_IMPORTS - {"__future__"})
    assert set(sdk.HELPER_SECRETS["gmail"]) == {"GMAIL_ADDRESS", "GMAIL_APP_PASSWORD"}
    # the documented fields are the real ones, in the real order
    box.add("INBOX", mail())
    [item] = call("ctx.gmail.fetch()", box=box)
    documented = re.search(r'mail = (\{.*\})', text).group(1)
    assert re.findall(r'"(\w+)":', documented) == list(item)
    made = call("ctx.gmail.create_draft('x', to='a@b.com')", box=box, effect="write")
    assert re.findall(r'"(\w+)":', re.search(r"both -> (\{.*?\})", text).group(1)) == list(made)


def test_the_examples_run_as_a_pair(box):
    for n in range(3):
        box.add("INBOX", mail(n))
    read = execute(sdk.READ_EXAMPLE, box=box, args={"limit": 2})
    assert read["ok"] and read["data"]["count"] == 2 and read["state_patch"]["fetch_mail_last_uid"] == max(m["uid"] for m in read["data"]["items"])
    again = execute(sdk.READ_EXAMPLE, box=box, state=read["state_patch"])
    assert again["data"] == {"items": [], "count": 0} and again["state_patch"] == {}
    items = [{**m, "llm": {"ok": True, "reason": "", "draft": "Hello"}} for m in read["data"]["items"]]
    assert execute(sdk.WRITE_EXAMPLE, box=box, effect="write", data={"items": items})["data"]["created"] == 2
