"""Paths and fixed settings. No secrets here: those live in private/keys.env only."""
from __future__ import annotations

import os
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
KEYS_FILE = ROOT / "private" / "keys.env"
DATA_DIR = Path(os.environ.get("HARNESS_DATA_DIR", ROOT / "data"))
WEB_DIR = ROOT / "web"
LAYA_DIR = Path(os.environ.get("HARNESS_LAYA_DIR", ROOT.parent / "laya-multilingual"))
VENV_PYTHON = ROOT / ".venv" / "bin" / "python"

HOST = "127.0.0.1"
PORT = int(os.environ.get("HARNESS_PORT", "8765"))

# The LLM provider. Empty = Groq when its key is filled in, otherwise Ollama.
LLM_PROVIDER = os.environ.get("HARNESS_LLM_PROVIDER", "").strip().lower()
if LLM_PROVIDER not in ("", "groq", "ollama"):
    raise ValueError(f"HARNESS_LLM_PROVIDER must be groq or ollama, not {LLM_PROVIDER!r}")

# Direct Ollama Cloud API (docs.ollama.com/cloud/api). No "-cloud" suffix on this route.
OLLAMA_HOST = os.environ.get("HARNESS_OLLAMA_HOST", "https://ollama.com")
OLLAMA_MODEL = os.environ.get("HARNESS_OLLAMA_MODEL", "gpt-oss:120b")
OLLAMA_KEY_NAME = "OLLAMA_API_KEY"
# USD per million tokens, ollama.com/pricing read 2026-12-24. Used only for the cost shown in logs.
PRICE_IN, PRICE_OUT = 0.15, 0.60
LLM_CONTEXT_TOKENS = 128_000

# Groq (console.groq.com/docs), OpenAI-compatible.
GROQ_HOST = os.environ.get("HARNESS_GROQ_HOST", "https://api.groq.com/openai/v1")
GROQ_MODEL = os.environ.get("HARNESS_GROQ_MODEL", "openai/gpt-oss-120b")
GROQ_KEY_NAME = "GROQ_API_KEY"
# Tokens per minute: 8,000 on the free plan. One request, prompt and reply together, must stay below it.
GROQ_TPM = int(os.environ.get("HARNESS_GROQ_TPM", "8000"))
# USD per million tokens (new input, cached input, output), the model's page read 2026-12-24. The free plan costs nothing.
GROQ_PRICES = (0.33, 0.17, 0.71)

LLM_KEY_NAMES = (OLLAMA_KEY_NAME, GROQ_KEY_NAME)  # the harness's own keys: never handed to a bot's script

SCRIPT_TIMEOUT_S = 60
LLM_ANSWER = "llm_answer"  # the router label that means "no script, let the LLM answer"
MAX_ROUTE_OPTIONS = 15     # Laya degrades past about 15 to 20 options
