# The Python version

The first version of Bot Harness. It runs on this Mac from a terminal, with its page in the browser. The [desktop app](../README.md) is the same idea in Rust and shares no data with it.

You describe a bot. An LLM builds it once: it plans the bot, writes its scripts and tests them. After that, Laya (a small
model on this Mac) decides what each message needs, fixed scripts do the work, and the LLM is called only to write text.

## Start

From the top folder of the repository:

```bash
./run.sh
```

Open http://127.0.0.1:8765 and press **New bot**. Another port: `HARNESS_PORT=8766 ./run.sh`.

It needs macOS, Python 3.12 and the Laya weights in `../laya-multilingual` (or set `HARNESS_LAYA_DIR`).

Keys go in `private/keys.env`, never in the chat. The file is read again for every call, so there is no restart. Git ignores
`private/` and `data/`, so a fresh clone has no keys and no bots. Make the file there with:

```bash
mkdir -m 700 -p private && install -m 600 keys.env.example private/keys.env
```

| Line | Needed for |
|---|---|
| `GROQ_API_KEY` or `OLLAMA_API_KEY` | the LLM, gpt-oss 120b |
| `GMAIL_ADDRESS`, `GMAIL_APP_PASSWORD` | Gmail bots. Use an [app password](https://myaccount.google.com/apppasswords), not your normal one |
| anything else | a bot that needs a key adds its own empty line and tells you |

Groq's free plan allows 100 requests a day and 8,000 tokens a minute. Building a bot takes about 8 requests and 1 to 2
minutes, most of it waiting for the limit per minute. A message takes 1 to 3 requests.

To look around without a key: `.venv/bin/python tests/standin_server.py`, then http://127.0.0.1:8766. Everything is real
there except the LLM, and it can only build a Hacker News reader.

## What happens

**Creating a bot**
1. You fill in the dialog. If the purpose is unclear, the bot asks one question.
2. It posts one plan card: actions, access, settings, timings. You edit and confirm it once.
3. If keys are missing, it says which lines to fill in.
4. The LLM writes the scripts. A static check and one test run follow. In the test run nothing outside is changed.
   Failing scripts go back to the LLM, at most 3 times each.
5. The LLM writes the Laya prompt and example messages. Laya is adapted to them in a few seconds.

**A message**
1. Laya picks an action or "no script". If it is not sure, or the action changes something, the LLM confirms the pick
   with one small call. When Laya picks "no script", the LLM answers and can hand the message back to an action.
2. The scripts run. If a step needs text (mail drafts), as many items as fit go into one LLM request, and only the ones the LLM
   marks ok go on to the next script.
3. The results and your question go to the LLM, which writes the answer.

A schedule runs the same steps without step 1 and lists the results without an LLM answer.

## Safety

- Scripts run in the macOS sandbox. They cannot read your files or keys, start programs, send mail over SMTP, or write
  outside their own folder. They reach only the folders you approved. The list of approved websites is enforced in Python, not by the
  sandbox, so it is the weaker of the two walls.
- Gmail bots can read the inbox and save drafts. There is no send function.
- What scripts read (mail text, web pages) goes to the LLM provider when text has to be written or judged.
- Deleting a bot moves it to `data/trash/`.

## Where things are

| | |
|---|---|
| `data/bots/<id>/` | one bot: plan, chat, scripts, memory, trained Laya head |
| `data/logs/<date>.jsonl` | every LLM request and reply, Laya decision, script run and step. Also under Details, Log |
| `CONTRACTS.md` | how the components fit together |
| `harness/` | `router` + `laya_engine` (Laya), `builder` + `prompts` (setup), `engine` + `scheduler` + `server` (running), `runner` + `checker` + `sdk/` (scripts), `llm` |

## Tests

```bash
.venv/bin/python -m pytest -q -m "not slow"
```

No test calls a real LLM or Gmail. `-m slow` loads the real Laya model.
