# Bot Harness, the desktop app

You describe a job in plain words. The bot asks at most one question, shows its plan, and builds itself. After that, a
small decision model picks what each message needs, fixed scripts do the work, and the LLM only writes text.

This is the [Python version](../docs/python-version.md) written again in Rust, with a window. It shares no data with it. How
to install and use the app is in the [main readme](../README.md).

## Run and build

```bash
cargo test -p harness                                     # no network, no key
cargo run -p harness --example serve "" 8790              # the interface in a browser, at http://127.0.0.1:8790
cd app && npx @tauri-apps/cli@2.13.1 build --bundles app,dmg   # Mac, needs the Xcode command line tools
```

Linux: `npx @tauri-apps/cli@2.13.1 build --bundles deb,appimage`, with the system libraries listed in
`.github/workflows/desktop.yml`. Windows: `--bundles nsis`.

A push to the branch `desktop-app` tests the app on Linux at GitHub, builds its packages there and starts them once.

## Make a release

1. Set the version in `Cargo.toml` and commit.
2. `git tag v0.1.1 && git push origin v0.1.1`. GitHub tests and builds the Windows and Linux files and puts them into a
   draft release with the text of `RELEASE.md`. This takes about 40 minutes.
3. On a Mac with Apple silicon: `tools/release_mac.sh v0.1.1`. It builds the Mac app from the same version and adds it to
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
| `core/` | everything except the window. `api.rs` is the one door: a command and JSON in, JSON out |
| `app/` | the window (Tauri 2) |
| `ui/` | the interface, plain HTML, CSS and JavaScript without a build step |
| `connectors/` | ready actions: Hacker News, News, Weather, Wikipedia, Exchange rates, GitHub |
| `tools/` | starts Laya; builds the Mac release; makes `core/data/models.json.gz` and the recorded answers of the Python harness in `core/tests/golden` |

**Models.** Any provider in the catalogue of [models.dev](https://models.dev), Ollama, LM Studio, or your own server. The
size of the context window comes from, in this order: what you set, what an error of the server taught, what the server
says, the catalogue, the usual size of the model's family. Prompts, replies, list jobs and the chat history follow it.
What no longer fits in the history is summed up once; the chat on disk stays whole.

**Decisions.** Jev with a key, else a running Laya (`laya-serve`), else the app's own small classifier for clear messages
and the LLM for the rest. An action that changes something always needs the LLM's agreement. `tools/start_laya.sh` starts the Laya of this project
on a Mac that has the Python harness set up; the app finds it there.

**Scripts** are JavaScript in QuickJS, inside the app. They have no file system, network or programs of their own, only
`ctx`: the approved websites over https, the approved folders, and the tools and connector actions in the plan. A key is a
placeholder to them, filled in on the way out and only for the key's own websites.

**A connector** is a folder with `connector.json` and `connector.js`. Before it is turned on, the app shows its websites,
keys and actions. An update that wants more is off until you agree again.

**MCP servers** are added by address. Bots may use only the tools you tick.

Gmail and Google sign-in are not in it yet.
