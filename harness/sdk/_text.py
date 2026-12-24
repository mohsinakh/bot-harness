"""Turn mail and web pages into short plain text, so an LLM request carries only what matters."""
import re
from html.parser import HTMLParser

_BLOCK = {"p", "div", "br", "tr", "li", "ul", "ol", "table", "h1", "h2", "h3", "h4", "h5", "h6", "section",
          "article", "header", "footer", "pre", "hr", "title"}
_SKIP = {"script", "style", "noscript", "template", "svg"}
_VOID = {"br", "hr", "img", "meta", "link", "input", "area", "base", "col", "embed", "source", "track", "wbr"}


class _Plain(HTMLParser):
    def __init__(self, drop_quotes: bool):
        super().__init__(convert_charrefs=True)
        self.out: list[str] = []
        self.drop_quotes = drop_quotes
        self.skip_tag = ""   # inside this element nothing is kept
        self.skip_depth = 0

    def handle_starttag(self, tag, attrs):
        if self.skip_tag:
            self.skip_depth += tag == self.skip_tag
            return
        css = dict(attrs).get("class") or ""
        quoted = self.drop_quotes and tag not in _VOID and re.search(r"\b(gmail_quote|gmail_signature|yahoo_quoted)\b", css)
        if tag in _SKIP or quoted:
            self.skip_tag, self.skip_depth = tag, 1
        elif tag in _BLOCK:
            self.out.append("\n")
        elif tag == "td":
            self.out.append(" ")

    def handle_endtag(self, tag):
        if self.skip_tag:
            self.skip_depth -= tag == self.skip_tag
            if self.skip_depth <= 0:
                self.skip_tag = ""
        elif tag in _BLOCK:
            self.out.append("\n")

    def handle_data(self, data):
        if not self.skip_tag:
            self.out.append(re.sub(r"\s+", " ", data))


def tidy(text: str) -> str:
    text = re.sub(r"[\u200b-\u200f\u2060\ufeff\u00ad\u034f]", "", text.replace("\r\n", "\n").replace("\r", "\n"))
    lines = [re.sub(r"[ \t\u00a0]+", " ", line).strip() for line in text.split("\n")]
    return re.sub(r"\n{3,}", "\n\n", "\n".join(lines)).strip()


def html_to_text(html: str, drop_quotes: bool = False) -> str:
    parser = _Plain(drop_quotes)
    parser.feed(html)
    parser.close()
    return tidy("".join(parser.out))


# The line a mail program puts above the message being answered, in the common languages. It may wrap.
_QUOTE_HEAD = re.compile(
    r"^[ \t]*(?:On|Am|Le|El|Il|Em|Op|Den)\b[^\n]{4,200}(?:\n[^\n]{0,200}){0,2}?"
    r"(?:wrote|schrieb|a écrit|escribió|ha scritto|escreveu|schreef|skrev)[^\n:]{0,80}:[ \t]*$"
    r"|^[ \t]*-{2,} ?(?:Original Message|Ursprüngliche Nachricht|Message d'origine|Mensaje original) ?-{2,}[ \t]*$"
    r"|^_{10,}[ \t]*\n+[ \t]*\*?From:"
    r"|^[ \t]*\*?From:[^\n]+\n[ \t]*\*?(?:Sent|Date):[^\n]+\n[ \t]*\*?(?:To|Subject):",
    re.M | re.I)
_SIGNATURE = re.compile(r"-- ?|Sent from my .{2,40}|Get Outlook for .{2,40}")


def trim_reply(text: str) -> str:
    """Drop the quoted history and the signature. A mail that is nothing but a quote is kept whole."""
    text = tidy(text)
    head = _QUOTE_HEAD.search(text)
    kept = text[:head.start()] if head else text
    lines = kept.rstrip().split("\n")
    while lines and (lines[-1].startswith(">") or not lines[-1].strip()):
        lines.pop()
    for n in range(max(0, len(lines) - 13), len(lines)):  # a signature is short and at the end
        if _SIGNATURE.fullmatch(lines[n]):
            lines = lines[:n]
            break
    return "\n".join(lines).strip() or text


def cap(text: str, limit: int) -> str:
    return text if len(text) <= limit else text[:limit].rstrip() + " …[cut]"
