"""The text the LLM reads. Everything here must stay true to the code; tests/test_sdk.py checks and runs the examples."""
from ._rules import ALLOWED_IMPORTS

HELPER_SECRETS = {
    "gmail": {
        "GMAIL_ADDRESS": "The Gmail address the bot reads and drafts for, such as name@gmail.com",
        "GMAIL_APP_PASSWORD": "A Gmail app password (16 letters), not the normal password. Turn on 2-Step Verification, "
                              "then create one at https://myaccount.google.com/apppasswords",
    },
}

READ_EXAMPLE = '''\
# fetch_mail.py, effect="read": return the unread mails that arrived since the last run
def run(ctx, args, data):
    last_uid = ctx.state.get("fetch_mail_last_uid")
    mails = ctx.gmail.fetch(unread=True, since_uid=last_uid, limit=args.get("limit", 20))
    if mails:
        ctx.state.set("fetch_mail_last_uid", max(m["uid"] for m in mails))
    return {"items": mails, "count": len(mails)}
'''

WRITE_EXAMPLE = '''\
# create_drafts.py, effect="write", only_ok: save the replies the llm step wrote in item["llm"]["draft"]
def run(ctx, args, data):
    results = []
    for mail in data.get("items", []):
        results.append(ctx.gmail.create_draft(mail["llm"]["draft"], reply_to=mail))
    return {"items": results, "created": sum(1 for r in results if r["created"])}
'''


def capabilities() -> str:
    return """\
What a script can do:
- Gmail: read mails in the inbox (search, unread, new since last run) and save drafts, as replies or new mails.
- Web: GET and POST to https hosts the user approved (JSON APIs, web pages as text).
- RSS and Atom feeds: read entries.
- Files: list, read and write text files in folders the user approved.
- Remember values between runs, and know the current local time.
What a script cannot do:
- Send mail (only drafts), delete, archive or label mail, read attachments, or read other mail accounts.
- Use a browser, log in to web sites, run programs, control apps, or open PDF, Word or image files.
- Reach plain http, localhost, or any host or folder the user did not approve.
- Think or write text: that is an llm step between two scripts. A script only fetches, computes and saves."""


def reference() -> str:
    return f"""\
# How to write a script
A script is one Python 3.12 file that defines exactly this function:

def run(ctx, args, data):
    ...
    return {{"items": [...]}}

- args: dict of the action's arguments. An optional argument without a value is absent: use args.get("name", default). Dates are "YYYY-MM-DD" strings.
- data: dict returned by the previous step, {{}} in the first step. Use data.get("items", []).
- Return a dict of plain data (text, numbers, booleans, lists, dicts). A list of things goes under "items": each item is a dict with an "id" string that is the same thing's id on every run. Add short totals next to it, such as "count".
- After an llm step every item also has item["llm"] = {{"ok": bool, "reason": str, and the step's output fields}}.
- Keep all fields of an item when you pass it on. Later steps need them.
- At the top level only imports, constants and functions. No code outside functions.
- Let errors rise. Never write "except Exception" or a bare except: the harness reports the error with its line. Catch a specific error only when the script can really go on.

# ctx
ctx.settings["key"]            value the user chose in the plan
ctx.secret("NAME")             an API key the user approved, for http headers. Not for Gmail, which signs in by itself.
ctx.now()                      current local datetime with time zone
ctx.log("text")                a line in the log
ctx.dry_run                    True in a test run. Write helpers already respect it: never test it yourself.
ctx.state.get("key", default)  value remembered from earlier runs
ctx.state.set("key", value)    remember plain data. It is saved only if the whole run succeeds. For lists of seen ids keep the end: ids[-1000:]
  All scripts of the bot share this memory, so start each key with the script's name: "fetch_mail_last_uid".

ctx.gmail.fetch(unread=True, since_uid=None, query=None, limit=20) -> list of mails (inbox only, never marks them read)
  mail = {{"id": str, "uid": int, "thread_id": str, "message_id": str, "from": "Anna <anna@x.com>", "to": str, "subject": str, "date": ISO datetime str, "unread": bool, "text": str}}
  text is the plain new text, without quoted history or signature. unread=False means read and unread mails.
  since_uid=N gives only mails with uid > N, the oldest first. Without it: the newest first.
  query uses Gmail search words: "from:anna@x.com newer_than:7d subject:invoice".
ctx.gmail.create_draft(text, reply_to=mail)  WRITE. Saves a reply draft; address, subject and thread come from the mail. A mail that already has a draft or an answer is skipped, so a repeated run is safe.
ctx.gmail.create_draft(text, to="a@b.com", subject="Hello", key="weekly-2026-01-31")  WRITE. A new mail. The same key never makes a second draft.
  both -> {{"id": str, "to": str, "subject": str, "created": bool, "dry_run": bool}}, plus "reason" when no draft was needed
  There is no way to send mail.

ctx.http.get(url, params=None, headers=None) -> r
ctx.http.get_many(urls, headers=None) -> list of r, in the order of urls (at most 500). Fetches them in parallel.
  Use it whenever there is more than one URL, such as one per id. Never call ctx.http.get in a loop: a script is stopped after 60 seconds.
  A URL that fails gives an r with r.ok False: skip it. Only when every URL fails does get_many raise an error.
    for r in ctx.http.get_many([f"https://api.x.com/item/{{i}}" for i in ids[:200]]):
        if r.ok: items.append(r.json())
ctx.http.post(url, params=None, headers=None, json=None) -> r  WRITE. In a test run nothing is sent and r.json() is {{}}, so read it with .get().
  r.status (int), r.ok (status < 400), r.json(), r.text (str), r.plain() (a web page as readable text without tags)
  r.raise_for_status() stops the run with a clear error when the status is 400 or higher. Call it before r.json(), unless a bad status is a normal result.
  https and approved hosts only. Retries and redirects are handled. An unreachable host raises ConnectionError.

ctx.rss.fetch(url, limit=30) -> list of {{"id": str, "title": str, "link": str, "published": ISO datetime str or "", "summary": str}}

ctx.files.list("folder_key", path="") -> list of {{"id": str, "path": str, "name": str, "is_folder": bool, "size": int, "modified": ISO datetime str}} (one level)
ctx.files.read("folder_key", path) -> str (text files only)
ctx.files.write("folder_key", path, text, overwrite=False) -> {{"id": str, "path": str, "dry_run": bool}}  WRITE
  path is relative to the approved folder.

Lines marked WRITE are allowed only in a step with effect="write", and such a step must use at least one of them.

# Imports
Only these: {", ".join(sorted(ALLOWED_IMPORTS - {"__future__"}))}.
No os, sys, pathlib, requests, httpx, imaplib, smtplib, subprocess, threading, logging. No open, eval, exec, getattr, and no names that start with an underscore after a dot.

# Common mistakes
- Items are dicts: write mail["subject"], not mail.subject.
- ctx.now is a function: ctx.now().date().isoformat().
- Match words with re.search(r"\\bAI\\b", text, re.I), never with "in": "ai" is also in "said".
- Compare dates as datetimes: datetime.fromisoformat(item["date"]) > ctx.now() - timedelta(days=7).
- Write the setting, secret and folder names as plain strings: ctx.settings["city"], not ctx.settings[name].
- Remember a position (last uid, seen ids) only when the job is about what is new since the last run. For "show my unread mail" read without it, or the second answer is empty.
- Do not invent data. If something is missing, return fewer items.
- Do not write reply text or summaries in a script. The llm step does that.

# Example, effect="read"
{READ_EXAMPLE}
# Example, effect="write"
{WRITE_EXAMPLE}"""
