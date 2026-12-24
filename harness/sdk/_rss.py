"""ctx.rss: RSS and Atom feeds as plain items."""
import xml.etree.ElementTree as ET
from datetime import datetime, timezone
from email.utils import parsedate_to_datetime

from ._errors import NetworkError, SdkError
from ._text import cap, html_to_text

ACCEPT = "application/rss+xml, application/atom+xml, application/xml, text/xml, */*"


class Rss:
    def __init__(self, http):
        self._http = http

    def fetch(self, url, limit=30):
        r = self._http.get(url, headers={"Accept": ACCEPT})
        if not r.ok:
            raise NetworkError(f"the feed {r.url} answered with status {r.status}")
        return parse(r.body, r.url)[:int(limit)]


def parse(body: bytes, url: str) -> list[dict]:
    if b"<!ENTITY" in body:
        raise SdkError(f"{url} defines XML entities, which feeds do not need. It was not read.")
    try:
        root = ET.fromstring(body.strip())
    except ET.ParseError as e:
        raise SdkError(f"{url} is not an RSS or Atom feed ({e}). Use the address of the feed, not of the web page.") from None
    items: dict[str, dict] = {}
    for node in root.iter():
        if _name(node) in ("item", "entry"):
            item = _item(node)
            if item["id"]:
                items.setdefault(item["id"], item)
    return list(items.values())


def _name(node) -> str:
    return node.tag.rsplit("}", 1)[-1] if isinstance(node.tag, str) else ""


def _item(node) -> dict:
    texts: dict[str, str] = {}
    link = ""
    for child in node:
        name = _name(child)
        texts.setdefault(name, "".join(child.itertext()).strip())
        if name == "link" and child.get("rel", "alternate") == "alternate":
            link = link or (child.get("href") or child.text or "").strip()
    title = html_to_text(texts.get("title", ""))
    summary = texts.get("description") or texts.get("summary") or texts.get("encoded") or texts.get("content") or ""
    when = texts.get("pubDate") or texts.get("published") or texts.get("updated") or texts.get("date") or ""
    return {"id": texts.get("guid") or texts.get("id") or link or title, "title": title, "link": link,
            "published": _iso(when), "summary": cap(html_to_text(summary), 1000)}


def _iso(when: str) -> str:
    for read in (datetime.fromisoformat, parsedate_to_datetime):
        try:
            d = read(when)
            return (d if d.tzinfo else d.replace(tzinfo=timezone.utc)).astimezone().isoformat(timespec="seconds")
        except (ValueError, TypeError):
            continue
    return ""
