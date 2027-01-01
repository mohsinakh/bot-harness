# Bot Harness, the desktop app

You describe a job in plain words. The bot asks at most one question, shows its plan, and builds itself. After that, a
small decision model picks what each message needs, fixed scripts do the work, and the LLM only writes text.

This is the [Python version](../docs/python-version.md) written again in Rust, with a window. It shares no data with it. How
to install and use the app is in the [main readme](../README.md).

## Run and build

```bash
cargo test -p harness -p laya                             # no network, no key
cargo run -p harness --example serve "" 8790              # the interface in a browser, at http://127.0.0.1:8790
cd app && npx @tauri-apps/cli@2.13.1 build --bundles app,dmg   # Mac, needs the Xcode command line tools
```

Linux: `npx @tauri-apps/cli@2.13.1 build --bundles deb,appimage`, with the system libraries listed in
`.github/workflows/desktop.yml`. Windows: `--bundles nsis`.

A push to the branch `desktop-app` tests the app on Linux at GitHub, builds its packages there and starts them once.

## Make a release

1. Set the version in `Cargo.toml` and commit.
2. `git tag v0.2.0 && git push origin v0.2.0`. GitHub tests and builds the Windows and Linux files and puts them into a
   draft release with the text of `RELEASE.md`. This takes about 40 minutes.
3. On a Mac with Apple silicon: `tools/release_mac.sh v0.2.0`. It builds the Mac app from the same version and adds it to
   the draft.
4. Look at the draft under Releases, and publish it. The links in the main readme point to the newest published release.

## Where things are

| | |
|---|---|
| Mac | `~/Library/Application Support/Bot Harness` |
| Windows | `%APPDATA%\Bot Harness` |
| Linux | `~/.local/share/Bot Harness` |
| `private/` | keys and sign-ins, and nowhere else. Never shown again, never logged |
| `data/` | settings, bots, their scripts and chats, and the log |

`BOT_HARNESS_HOME` names another folder.

## The parts

| Folder | What it is |
|---|---|
| `laya/` | Laya's encoder in Rust, read from Laya's own weights |
| `core/` | everything except the window. `api.rs` is the one door: a command and JSON in, JSON out |
| `app/` | the window (Tauri 2) |
| `ui/` | the interface, plain HTML, CSS and JavaScript without a build step |
| `connectors/` | ready actions: Web, Hacker News, News, Weather, Wikipedia, Exchange rates, GitHub, Papers, Stack Exchange, Crypto prices |
| `tools/` | starts Laya; builds the Mac release; makes `core/data/models.json.gz` and the recorded answers of the Python harness in `core/tests/golden` |

**Models.** Any provider in the catalogue of [models.dev](https://models.dev), Ollama, LM Studio, or your own server. The
size of the context window comes from, in this order: what you set, what an error of the server taught, what the server
says, the catalogue, the usual size of the model's family. Prompts, replies, list jobs and the chat history follow it.
What no longer fits in the history is summed up once; the chat on disk stays whole.

**Decisions.** Jev with a key, else Laya inside the app, else a running Laya server (`laya-serve`), else the app's own small
classifier for clear messages and the LLM for the rest. An action that changes a file, a website or the bot's own
notes (`ctx.state`) always needs the LLM's agreement. The app reads from the scripts which actions change notes, so this also
holds for bots that were built before. One exception: an action that fetches something and has no required argument only
remembers what it has already shown, and is not checked. A bot that can change something gets more thought from the LLM for
each such decision; one that only reads gets the quick version.

**Laya inside the app** needs a folder with its weights (Connections, Laya). The app reads the weights where they are and
runs 14 of the 22 layers on the processor. A small classifier per bot learns from what layers 8, 11 and 14 make of the example
messages, from their letters, and from up to three copies of each example with short forms and slips of the finger. Measured on
an M1 with 8 GB, Laya loaded on both sides, 183 test messages that no setting was tuned on:

| | Python harness | This app |
|---|---|---|
| Picks the right action | 84.7% | 89.6% |
| Decides without the LLM | 62.3%, 96.5% of those right | 73.2%, 97.0% of those right |
| Time per message, one a second | 29 ms | 14 ms |
| Own memory with Laya loaded | 1,440 MB | 25 MB, and 195 MB of the weights file that the system may drop |
| Ready after the start | 6 to 7 s | 0.5 s the first time, then a few milliseconds |

Repeat it: `cargo run --release --example measure -- final <folder>`, `cargo run --release --example bench -- <folder>` and
`tools/bench_python.py`. Tune with the messages in `test` and with the bot `news_dev`, never with `final`.
`laya/examples/compare.rs` checks the numbers against Laya's Python side.

**The fine-tuned Laya** is a folder of the same form, with a `decide.json` next to the weights. With that file Laya's own answer
has a say: it reads the options, each with the two examples closest to the message, and a small formula weighs that against the
classifier (`core/src/certainty.rs`). That takes 0.3 seconds per message on an M1 instead of 0.01, and 1.0 to 1.5 seconds
instead of 0.05 on GitHub's Windows and Linux computers, which have 2 processor threads. So Laya is only asked when its answer can
matter. A second formula in the same file (`quick`) says how sure the classifier is by itself: from 0.96 on the app acts at once,
below 0.70 the LLM decides at once, and only in between does Laya read the options. On 1,972 test messages that no limit was
chosen on, compared with always asking:

| | Always | In between |
|---|---|---|
| Decided without the LLM | 54.1%, 95.1% of those right | 54.8%, 95.1% of those right |
| Time per message on an M1, average and middle value | 0.30 s, 0.29 s | 0.12 s, 0.016 s |
| Messages for which Laya reads the options | all | 38% |

The most likely option for the messages that go to the LLM is right a little less often (counted over all messages 80.4% instead
of 81.8%). The LLM is never shown it. When the LLM cannot be reached, the app asks Laya after all before it names its best guess. A `decide.json`
without `quick` works as before. `cargo run --release --example voices` writes down what both say, to fit the formulas.

Bots learn again by themselves when the
weights change. What it gains is in the [main readme](../README.md#against-the-original-laya).
`cargo run --release --example decisions -- <folder> <bots.json> <out.jsonl>` writes down every decision for a set of bots.

**Scripts** are JavaScript in QuickJS, inside the app. They have no file system, network or programs of their own, only
`ctx`: the approved websites over https, the approved folders, and the tools and connector actions in the plan. A key is a
placeholder to them, filled in on the way out and only for the key's own websites.

**The web** (`core/src/search.rs`, `reader.rs`). The connector `web` is written in Rust, because it may open any public page. It
searches without a key through services that let programs do that for free: Exa, Parallel and Keenable, in this order. When one
has reached its limit it rests, and the next one answers. A Tavily or Brave key, or your own SearXNG, is asked first. Pages are
read by the app itself: the article, or the whole page when it is no article, as Markdown. A PDF and a page that is empty
without its scripts are opened by one of the free services. A website that refuses programs is left alone. Addresses of this
computer and of the local network are refused at the moment of connecting, whatever name they hide behind.
`cargo run --example try_web -- <folder> search "words"` tries it without an LLM.

**Looking things up** (`core/src/agent.rs`). When no action covers a question, or the results of one do not hold the answer, the
LLM replies with a line `LOOK:`. The app then searches, opens the best three pages at the same time and shows the LLM the
passages that fit the question. The LLM answers, or asks for more: another search, a page, a link on a page, a connector, one
of the bot's own reading actions, an MCP tool that only reads, or a calculation. After at most six rounds or 16 requests it has
to answer. Numbers such as [2] in its answer become links, put in by code, so no link is made up. It can only read, and it
opens only addresses that the user or something found has named, so a page cannot make it carry anything out. A plan can hold
the same as a step, `research`, for a report by itself; the next report knows the last one. Each bot has a switch for it.
A question about an item of the last answer ("tell me more about the second story") starts from the page of that item. A schedule is
an interval, a time of day, or a time on certain weekdays (`daily_at` with `on_days`).

**A connector** is a folder with `connector.json` and `connector.js`. Before it is turned on, the app shows its websites,
keys and actions. An update that wants more is off until you agree again.

**MCP servers** are added by address. Bots may use only the tools you tick.

**Telegram** (`core/src/phone.rs`) is off until the user turns it on, and then runs two threads: one holds a question open at
Telegram, the other sends what is new in the chats on disk. There is one paired account, everybody else is ignored without an
answer. Only answers to messages from the phone and scheduled runs go out. `data/phone.json` holds how far both sides are, so a
restart neither repeats nor loses a message, and turning it on never catches up on what was written while it was off.

Gmail and Google sign-in are not in it yet.
