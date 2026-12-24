"""What differs between the LLM providers: limits, the shape of requests and replies, error texts, the status check.

Everything else (prompts, JSON repair, batching, retries, logging) is the same for all and lives in llm.py.
"""
from __future__ import annotations

import re
from datetime import datetime, timedelta, timezone
from email.utils import parsedate_to_datetime
from typing import Any

import httpx

from . import config, keys


class LLMError(Exception):
    """.user_message is safe and useful to show. .kind is one of key_missing, auth, credits, forbidden, model,
    bad_request, bad_format, too_long, rate_limit, daily_limit, server, network, timeout, bad_reply."""

    def __init__(self, user_message: str, kind: str = "bad_reply", retry_after: float | None = None):
        super().__init__(user_message)
        self.user_message, self.kind, self.retry_after = user_message, kind, retry_after


class LLMKeyMissing(LLMError):
    def __init__(self):
        names = [p.key_name for p in PROVIDERS.values() if config.LLM_PROVIDER in ("", p.name)]
        super().__init__(f"There is no key for the LLM yet. Paste it after {' or '.join(f'{n}=' for n in names)} in "
                         f"{config.KEYS_FILE}, then try again.", "key_missing")


def valid(text: Any) -> str:
    """Text without half emoji and the like, which can be neither sent nor logged."""
    return str(text or "").encode("utf-8", "replace").decode()


def _said(r: httpx.Response) -> str:
    """The server's own error text."""
    try:
        e = r.json()["error"]
        e = e["message"] if isinstance(e, dict) else e
    except (ValueError, KeyError, TypeError):
        return ""
    text = re.sub(r" in organization \S+", "", " ".join(valid(e).split()))
    return keys.redact(text)[:200]


def _seconds(text: str) -> float | None:
    """'2m59.56s' as seconds."""
    parts = re.findall(r"(\d+(?:\.\d+)?)(ms|d|h|m|s)", text)
    return sum(float(n) * {"ms": 0.001, "s": 1, "m": 60, "h": 3600, "d": 86400}[u] for n, u in parts) if parts else None


def _retry_after(r: httpx.Response) -> float | None:
    value = r.headers.get("retry-after", "").strip()
    if re.fullmatch(r"\d+(\.\d+)?", value):
        return float(value)
    try:
        return max(0.0, (parsedate_to_datetime(value) - datetime.now(timezone.utc)).total_seconds())
    except (ValueError, TypeError):
        return None


def _when(wait: float | None) -> str:
    if wait is None:
        return "in a few minutes"
    if wait < 90:
        return f"in {wait:.0f} seconds"
    amount = f"{wait / 60:.0f} minutes" if wait < 5400 else f"{wait / 3600:.0f} hours"
    return f"in about {amount} (around {datetime.now() + timedelta(seconds=wait):%H:%M})"


class Provider:
    name = label = model = url = key_name = ""
    key_page = account_page = ""             # where the user makes a key, and sees limits and credits
    prices = (0.0, 0.0, 0.0)                 # USD per million tokens: new input, cached input, output
    strict_json = False                      # can it force a reply into a JSON schema?

    # All in tokens. Reply limits only stop a runaway reply: what is billed is what is really used.
    request_tokens = 0                       # prompt and reply together
    max_output = 0
    chat_tokens = json_tokens = 0            # the visible reply when the caller sets no limit
    think_room: dict[str, int] = {}          # on top of that, because thinking counts as output
    map_input = map_output = 0               # map_items: what one request holds
    max_wait_s = 30                          # a longer wait is reported, not waited for

    def body(self, messages: list[dict], think: str, temperature: float, max_tokens: int, schema: dict | None) -> dict:
        raise NotImplementedError

    def read(self, data: dict) -> dict:
        """{reply, thinking, done_reason, tokens_in, tokens_cached, tokens_out}. Fails with a KeyError, IndexError,
        TypeError, ValueError or AttributeError when the reply is not complete."""
        raise NotImplementedError

    def status(self, client: httpx.Client, headers: dict) -> str:
        """What to show about a key that works. Raises LLMError otherwise. Must not cost tokens."""
        raise NotImplementedError

    @property
    def host(self) -> str:
        return httpx.URL(self.url).host

    def headers(self, key: str) -> dict[str, str]:
        if not re.fullmatch(r"[\x21-\x7e]+", key):  # httpx would fail with the key in its error
            raise LLMError(f"The {self.key_name} line in {config.KEYS_FILE} holds characters that cannot be in a key. "
                           "Paste it again.", "auth")
        return {"Authorization": f"Bearer {key}"}

    def cost(self, tokens_in: int | None, cached: int | None, tokens_out: int | None) -> float:
        new, old, out = self.prices
        cached = min(cached or 0, tokens_in or 0)
        return round((((tokens_in or 0) - cached) * new + cached * old + (tokens_out or 0) * out) / 1e6, 6)

    def error(self, r: httpx.Response) -> LLMError:
        code, said, wait = r.status_code, _said(r), _retry_after(r)
        quote = f' {self.label} says: "{said}"' if said else ""
        if code == 401:
            return LLMError(f"{self.label} did not accept the API key. Check the {self.key_name} line in "
                            f"{config.KEYS_FILE}.", "auth")
        if code == 402:
            return LLMError(f"Your {self.label} credits are used up, or this model needs a paid plan. "
                            f"See {self.account_page}.{quote}", "credits")
        if code == 403:
            return LLMError(f"{self.label} refused access for this account or key.{quote}", "forbidden")
        if code == 404:
            return LLMError(f"{self.label} does not offer the model {self.model!r} (any more).{quote}", "model")
        if code == 413 or code == 400 and re.search(r"context|too (long|large)|exceed", said, re.I):
            return LLMError(f"This is too much text for one request to the model.{quote}", "too_long")
        if code == 429:
            return LLMError(f"The {self.label} usage limit is reached. Try again {_when(wait)}.{quote}", "rate_limit", wait)
        if code >= 500:
            return LLMError(f"{self.label} has a problem right now (HTTP {code}). Try again in a few minutes.{quote}",
                            "server", wait)
        return LLMError(f"{self.label} rejected the request (HTTP {code}).{quote}", "bad_request")

    def incomplete(self, r: httpx.Response) -> LLMError:
        said = _said(r)
        return LLMError(f"{self.label} sent an incomplete reply. Try again." + (f' It says: "{said}"' if said else ""),
                        "server")

    def transport_error(self, e: httpx.HTTPError) -> LLMError:
        if isinstance(e, httpx.TimeoutException) and not isinstance(e, httpx.ConnectTimeout):
            return LLMError(f"{self.label} took too long to answer. Try again in a few minutes.", "timeout")
        return LLMError(f"Could not reach {self.host}. Check the internet connection.", "network")


class Ollama(Provider):
    """docs.ollama.com/api/chat. Its cloud has no structured outputs."""
    name, label, key_name = "ollama", "Ollama", config.OLLAMA_KEY_NAME
    key_page, account_page = "ollama.com/settings/keys", "ollama.com/settings"
    model, url = config.OLLAMA_MODEL, f"{config.OLLAMA_HOST}/api/chat"
    prices = (config.PRICE_IN, config.PRICE_IN, config.PRICE_OUT)  # no cached price is known
    request_tokens, max_output = config.LLM_CONTEXT_TOKENS, 32_000
    chat_tokens, json_tokens = 4096, 8192
    think_room = {"low": 2000, "medium": 6000, "high": 16_000}
    map_input, map_output = 60_000, 8_000

    def body(self, messages, think, temperature, max_tokens, schema):
        return {"model": self.model, "messages": messages, "stream": False, "think": think,
                "options": {"temperature": temperature, "num_predict": max_tokens}}

    def read(self, data):
        if not data.get("done", True):
            raise ValueError("not done")
        message = data["message"]
        return {"reply": valid(message.get("content")), "thinking": valid(message.get("thinking")),
                "done_reason": data.get("done_reason"), "tokens_in": data.get("prompt_eval_count"),
                "tokens_cached": data.get("prompt_eval_cached_count"), "tokens_out": data.get("eval_count")}

    def status(self, client, headers):
        r = client.get(f"{config.OLLAMA_HOST}/api/balance", headers=headers, timeout=3)
        if r.status_code in (429, 503):
            return "The key is set. The balance check is busy, so credits are unknown."
        if r.status_code != 200:
            raise self.error(r)
        try:
            return self._balance(r.json())
        except (ValueError, KeyError, TypeError, AttributeError):
            return "The key works. The credits could not be read."

    @staticmethod
    def _balance(data: dict) -> str:
        """Credits in USD, or session and weekly percentages on older plans (docs.ollama.com/api/balance)."""
        included, bought = data["included"], data["purchased"]["balance_usd"]
        if "session" in included:
            limits = {"session": included["session"], "weekly": included["weekly"]}
            left = all(v["remaining_percent"] > 0 for v in limits.values())
            text = " and ".join(f"{v['remaining_percent']:.0f}% of the {name} limit" for name, v in limits.items()) + " left"
            until = max([v["resets_at"] for v in limits.values() if v["remaining_percent"] <= 0], default="")
        else:
            left = included["balance_usd"] > 0
            text = f"${included['balance_usd']:.2f} of ${included['allowance_usd']:.2f} included credits left"
            until = included["period"]["until"]
        if bought > 0:
            text += f", plus ${bought:.2f} purchased"
        if left or bought > 0:
            return f"The key works. {text}."
        until = until[:16].replace("T", " ")
        raise LLMError(f"No credits left, so requests may be refused until {until} UTC. {text}.", "credits")


class Groq(Provider):
    """console.groq.com/docs, OpenAI-compatible. All sizes follow from the tokens per minute, because Groq is reported
    to count the prompt plus the whole reply limit of a request against them."""
    name, label, key_name = "groq", "Groq", config.GROQ_KEY_NAME
    key_page, account_page = "console.groq.com/keys", "console.groq.com/settings/limits"
    model, url = config.GROQ_MODEL, f"{config.GROQ_HOST}/chat/completions"
    prices = config.GROQ_PRICES
    strict_json = True
    _tpm = config.GROQ_TPM
    request_tokens, max_output = min(_tpm, 131_072), 32_000
    chat_tokens, json_tokens = min(4096, _tpm * 3 // 16), min(8192, _tpm * 5 // 16)  # free plan: 1500 and 2500
    think_room = {"low": min(2000, _tpm // 10), "medium": min(6000, _tpm // 4), "high": min(16_000, _tpm // 2)}
    map_input, map_output = min(60_000, _tpm // 2), min(8000, _tpm * 3 // 16)        # free plan: 4000 and 1500
    max_wait_s = 65  # the limit per minute is free again after a minute at most

    def body(self, messages, think, temperature, max_tokens, schema):
        body = {"model": self.model, "messages": messages, "stream": False, "reasoning_effort": think,
                "temperature": temperature, "max_completion_tokens": max_tokens}
        if schema:
            body["response_format"] = {"type": "json_schema",
                                       "json_schema": {"name": "reply", "strict": True, "schema": schema}}
        return body

    def read(self, data):
        choice, usage = data["choices"][0], data.get("usage") or {}
        message = choice["message"]
        return {"reply": valid(message.get("content")), "thinking": valid(message.get("reasoning")),
                "done_reason": choice.get("finish_reason"), "tokens_in": usage.get("prompt_tokens"),
                "tokens_cached": (usage.get("prompt_tokens_details") or {}).get("cached_tokens"),
                "tokens_out": usage.get("completion_tokens")}

    def status(self, client, headers):
        r = client.get(f"{config.GROQ_HOST}/models", headers=headers, timeout=3)
        if r.status_code in (429, 503):
            return "The key is set. The check is busy, so it is not tested yet."
        if r.status_code != 200:
            raise self.error(r)
        try:
            offered = {m["id"] for m in r.json()["data"]}
        except (ValueError, KeyError, TypeError):
            return "The key works. The list of models could not be read."
        if self.model not in offered:
            raise LLMError(f"The key works, but the model {self.model!r} is not offered to it.", "model")
        return f"The key works. Your limits: {self.account_page}."

    def error(self, r):
        said = _said(r)
        if r.status_code == 429:
            return self._limit(r, said)
        if r.status_code == 413:
            return LLMError("This is too much text for one request to the model. Groq allows this account about "
                            f"{self.request_tokens} tokens a minute, prompt and reply together.", "too_long")
        if r.status_code == 400 and "blocked_api_access" in r.text:
            return LLMError("The spend limit of your Groq account is reached. See console.groq.com/settings/billing/limits.",
                            "credits")
        if r.status_code == 400 and re.search(r"json_validate_failed|json_schema|response_format|expected schema", r.text):
            return LLMError(f'Groq could not give the answer in the required form. It says: "{said}"', "bad_format")
        return super().error(r)

    def _limit(self, r: httpx.Response, said: str) -> LLMError:
        """Per minute: worth waiting for. Per day: tell the user at once."""
        daily = bool(re.search(r"per day|\([TR]PD\)", said)) or r.headers.get("x-ratelimit-remaining-requests") == "0"
        wait = _retry_after(r)
        if wait is None and (m := re.search(r"try again in ([\d.dhms]+)", said, re.I)):
            wait = _seconds(m[1])
        if wait is None:
            wait = _seconds(r.headers.get(f"x-ratelimit-reset-{'requests' if daily else 'tokens'}", ""))
        if daily:
            when = _when(wait) if wait is not None else "tomorrow"
            return LLMError(f"The daily Groq limit for this model is used up. Try again {when}. "
                            f"Your limits: {self.account_page}.", "daily_limit", wait)
        return LLMError(f"The Groq limit per minute is reached. Try again {_when(wait)}.", "rate_limit", wait)


PROVIDERS: dict[str, Provider] = {p.name: p for p in (Ollama(), Groq())}


def current() -> Provider:
    """Looked up for every call, so a key pasted while the harness runs works at once."""
    return PROVIDERS[config.LLM_PROVIDER or ("groq" if keys.get(config.GROQ_KEY_NAME) else "ollama")]
