"""ctx.http: https only, approved hosts only, limited in size and time."""
import json as jsonlib
import re
import time
from concurrent.futures import ThreadPoolExecutor

from ._errors import NetworkError, SdkError
from ._rules import host_ok
from ._text import cap, html_to_text

MAX_BYTES = 5_000_000
TOTAL_SECONDS = 30
MAX_URLS = 500           # per get_many call
PARALLEL = 16
MANY_SECONDS = 40        # for a whole get_many call; the script itself is stopped at 60
RETRY_STATUS = {429, 500, 502, 503, 504}
USER_AGENT = "Mozilla/5.0 (compatible; bot-harness/1.0)"
KEPT_ON_REDIRECT = {"host", "accept", "accept-encoding", "connection", "user-agent", "content-type", "content-length"}


class Response:
    def __init__(self, url: str, status: int, body: bytes, headers: dict, failure: SdkError | None = None):
        self.url, self.status, self.body, self.headers = url, status, body, headers
        self._failure = failure  # get_many only: why there is no answer; the status is 0 then

    @property
    def ok(self) -> bool:
        return 0 < self.status < 400

    status_code = property(lambda self: self.status)

    @property
    def text(self) -> str:
        found = re.search(r"charset=[\"']?([\w-]+)", self.headers.get("content-type", ""), re.I)
        try:
            return self.body.decode(found.group(1) if found else "utf-8", errors="replace")
        except LookupError:
            return self.body.decode("utf-8", errors="replace")

    def raise_for_status(self) -> None:
        if self.ok:
            return
        if self._failure:
            raise self._failure
        said = f"{self.url} answered status {self.status}: {cap(self.text.strip(), 200)!r}"
        if self.status in RETRY_STATUS:
            raise NetworkError(said)
        hint = " Check the header this API expects for the key; if that is right, the key itself is wrong." if self.status in (401, 403) else ""
        raise SdkError(said + "." + hint)

    def plain(self) -> str:
        return html_to_text(self.text)

    def json(self):
        if self._failure:
            raise self._failure
        try:
            return jsonlib.loads(self.body)
        except ValueError:
            raise SdkError(f"{self.url} answered {self.status} with text that is not JSON: "
                           f"{cap(self.text.strip(), 200)!r}. Call r.raise_for_status() before r.json().") from None


class Http:
    def __init__(self, hosts, writes, log, transport=None):
        self._hosts, self._writes, self._log, self._transport = list(hosts), writes, log, transport
        self._client = None

    def get(self, url, params=None, headers=None):
        return self._send("GET", url, params, headers, None)

    def get_many(self, urls, headers=None):
        if isinstance(urls, (str, bytes, dict)):
            raise SdkError("ctx.http.get_many needs a list of URLs. For one URL use ctx.http.get(url).")
        urls = list(urls)
        if len(urls) > MAX_URLS:
            raise SdkError(f"ctx.http.get_many takes at most {MAX_URLS} URLs, not {len(urls)}. Take the first ones: urls[:{MAX_URLS}].")
        if not urls:
            return []
        start = time.monotonic()

        def one(url) -> Response:
            try:
                left = start + MANY_SECONDS - time.monotonic()
                if left < 1:
                    raise NetworkError(f"{show(url)} was not fetched: {MANY_SECONDS} s were not enough for all {len(urls)} URLs")
                return self._send("GET", url, None, headers, None, seconds=min(left, TOTAL_SECONDS), log=False)
            except SdkError as e:
                return Response(show(url), 0, b"", {}, e)

        self._open()
        with ThreadPoolExecutor(PARALLEL) as pool:
            answers = list(pool.map(one, urls))
        failed = [r for r in answers if not r.ok]
        self._log(f"GET {len(urls)} URLs, the first {show(urls[0])} -> {len(urls) - len(failed)} ok, {len(failed)} failed, "
                  f"{sum(len(r.body) for r in answers)} bytes, {(time.monotonic() - start) * 1000:.0f} ms")
        for r in failed[:5]:
            self._log(f"failed: {r.url}: {r._failure or f'status {r.status}'}")
        if len(failed) == len(urls):
            failed[0].raise_for_status()
        return answers

    def post(self, url, params=None, headers=None, json=None):
        self._check(self._url(url, None))
        body = cap(jsonlib.dumps(json, ensure_ascii=False, default=str), 300)
        if not self._writes.allow(f"POST {body} to {show(url)}"):
            return Response(show(url), 200, b"{}", {"content-type": "application/json"})
        return self._send("POST", url, params, headers, json)

    # ---- below: not for scripts
    def _url(self, url, params):
        import httpx
        try:
            u = httpx.URL(str(url).strip())
            return u.copy_merge_params({k: v for k, v in params.items() if v is not None}) if params else u
        except (httpx.InvalidURL, TypeError) as e:
            raise SdkError(f"{show(url)!r} is not a valid URL: {e}") from None

    def _check(self, u) -> None:
        if u.scheme != "https" or u.port not in (None, 443):
            raise SdkError(f"{show(u)!r}: only https:// URLs on the normal port are allowed.")
        if not host_ok(u.host, self._hosts):
            raise SdkError(f"The host {u.host!r} is not approved for this bot. "
                           f"Approved hosts: {', '.join(self._hosts) or 'none'}.")

    def _open(self) -> None:
        import httpx
        if self._client is None:
            self._client = httpx.Client(trust_env=False, transport=self._transport, headers={"User-Agent": USER_AGENT},
                                        limits=httpx.Limits(max_connections=PARALLEL, max_keepalive_connections=PARALLEL))

    def _send(self, method, url, params, headers, json, seconds=TOTAL_SECONDS, log=True):
        import httpx
        self._open()
        u = self._url(url, params)
        self._check(u)
        headers = {str(k): str(v) for k, v in (headers or {}).items() if v is not None}
        start = time.monotonic()
        deadline = start + seconds
        for attempt in range(3):
            response, failure, wait = None, None, 2 ** attempt
            try:
                patience = max(1.0, min(15.0, deadline - time.monotonic()))
                response = self._once(self._client.build_request(method, u, headers=headers, json=json, timeout=patience), deadline)
            except (httpx.TransportError, OSError) as e:
                failure = e if isinstance(e, NetworkError) else NetworkError(
                    f"{u.host} did not answer ({type(e).__name__}: {cap(str(e), 200)})")
                # A POST may have arrived before the connection broke. Only a refused connection is safe to repeat.
                again = method == "GET" or isinstance(e, httpx.ConnectError)
            else:
                again = response.status == 429 or method == "GET" and response.status in RETRY_STATUS
                after = response.headers.get("retry-after", "")
                wait = int(after) if after.isdigit() else wait
            if not again or attempt == 2 or time.monotonic() + wait > deadline - 5:
                break
            time.sleep(wait)
        if failure:
            raise failure
        if log:
            self._log(f"{method} {show(u)} -> {response.status}, {len(response.body)} bytes, "
                      f"{(time.monotonic() - start) * 1000:.0f} ms")
        return response

    def _once(self, request, deadline) -> Response:
        """One request. Every redirect is checked against the approved hosts before it is followed."""
        for _ in range(6):
            answer = self._client.send(request, stream=True, follow_redirects=False)
            try:
                following = answer.next_request
                if following is None:
                    body = bytearray()
                    for chunk in answer.iter_bytes():
                        body += chunk
                        if len(body) > MAX_BYTES:
                            raise SdkError(f"{show(request.url)} is larger than {MAX_BYTES // 1_000_000} MB.")
                        if time.monotonic() > deadline:
                            raise NetworkError(f"{request.url.host} took too long to answer.")
                    return Response(show(request.url), answer.status_code, bytes(body), dict(answer.headers))
            finally:
                answer.close()
            self._check(following.url)
            if following.url.host != request.url.host:  # keys in custom headers stay with the host they were for
                for name in list(following.headers):
                    if name not in KEPT_ON_REDIRECT:
                        del following.headers[name]
            request = following
        raise SdkError(f"{show(request.url)} redirects too many times.")

    def _close(self) -> None:
        if self._client:
            self._client.close()


def show(url) -> str:
    """A URL for logs and messages, without the query, which may hold a key."""
    return cap(str(url).split("?")[0].split("#")[0], 200)
