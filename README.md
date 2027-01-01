# Bot Harness

[![License: Apache 2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE)
[![Latest release](https://img.shields.io/github/v/release/mohsinakh/bot-harness)](https://github.com/mohsinakh/bot-harness/releases/latest)

A desktop app for Mac, Windows and Linux that builds small bots from a description, such as "every morning at 8, show me the
top Hacker News stories about AI". The app plans the bot, writes and tests its scripts, and then runs it when you ask or at the
times you set.

Many bots ask a large language model (LLM) about every step. Here a small decision model on your computer picks what each
message needs, and fixed scripts do the work. The LLM is only asked when text has to be written or a choice is unclear, so a
message costs few tokens.

![The Connections page of the app](docs/app.png)

## How it works

1. **Build, once.** You describe the job. An LLM of your choice writes a plan, and after your yes the scripts, which the app
   checks and tests.
2. **Decide.** For each message, [Laya](https://github.com/NandhaKishorM/laya), a small open model that runs inside the app,
   picks one action from the bot's fixed list. When it is not sure, or the action would change something, the LLM has the last
   word.
3. **Act.** The scripts run in a sandbox. They reach only the websites and folders that you approved in the plan.
4. **Answer.** The LLM writes the reply from the results. The line under each answer shows which action ran.

Written in Rust with [Tauri](https://tauri.app). On an M1 Mac with 8 GB the app itself takes about 25 MB of memory with
the original Laya loaded, plus about 195 MB of the weights file that the system can drop at any time.

This is an early version by one developer. Expect rough edges, and please [report them](CONTRIBUTING.md).

## Download

| | | |
|---|---|---|
| **Mac** | macOS 13 or newer, Apple silicon | [Bot-Harness-mac-apple-silicon.dmg](https://github.com/mohsinakh/bot-harness/releases/latest/download/Bot-Harness-mac-apple-silicon.dmg) |
| **Windows** | 64-bit | [Bot-Harness-windows-setup.exe](https://github.com/mohsinakh/bot-harness/releases/latest/download/Bot-Harness-windows-setup.exe) |
| **Linux** | Ubuntu 22.04, Debian 12 or newer, 64-bit Intel or AMD | [Bot-Harness-linux-x64.deb](https://github.com/mohsinakh/bot-harness/releases/latest/download/Bot-Harness-linux-x64.deb) |
| **Linux** | other distributions | [Bot-Harness-linux-x64.AppImage](https://github.com/mohsinakh/bot-harness/releases/latest/download/Bot-Harness-linux-x64.AppImage) |

All versions are under [Releases](https://github.com/mohsinakh/bot-harness/releases).

## Install

The apps are not signed with a paid certificate, so Mac and Windows warn you at the first start.

**Mac.** Open the `.dmg` and drag Bot Harness into Applications. Open it once. If macOS blocks it, go to System Settings,
Privacy & Security, and choose **Open Anyway**.

**Windows.** Run the installer. If a blue window appears, choose **More info**, then **Run anyway**.

**Ubuntu and Debian.** In the folder with the download:

```bash
sudo apt install ./Bot-Harness-linux-x64.deb
```

**Other Linux.** Make the file executable and start it:

```bash
chmod +x Bot-Harness-linux-x64.AppImage
./Bot-Harness-linux-x64.AppImage
```

If it says that FUSE is missing, start it with `APPIMAGE_EXTRACT_AND_RUN=1 ./Bot-Harness-linux-x64.AppImage`.

## Set up

The app asks for two things before the first bot. Both can be changed later under **Connections**.

1. **A language model.** Choose a provider and paste its key, or use Ollama, LM Studio or your own server. Groq has a free
   plan that is enough to try the app. The size of the model's context window is picked up by itself.
2. **Who decides what a message needs.** Any of these works:
   - **Jev:** paste a key.
   - **Laya:** the open model, inside the app. Get the [fine-tuned Laya](#the-fine-tuned-laya) and choose its folder in the
     app. The original [laya-multilingual](https://huggingface.co/convaiinnovations/laya-multilingual) and a running
     `laya-serve` work too.
   - **Neither:** a small built-in classifier takes the clear messages and the LLM takes the rest.

## The fine-tuned Laya

Laya reads each message and picks the action it needs. The fine-tuned version was trained for this app, on messages by real
people in 12 languages and Hinglish. It needs version 0.2.0 of the app or newer.

**Download: [mohsinakh/laya-multilingual-routing](https://huggingface.co/mohsinakh/laya-multilingual-routing)** on Hugging Face,
about 680 MB, public, no account needed. This command fetches the folder with everything the app reads, on Mac and Linux:

```bash
curl -fL --create-dirs -o "laya-multilingual-routing/#1" "https://huggingface.co/mohsinakh/laya-multilingual-routing/resolve/main/{README.md,decide.json,encoder/config.json,tokenizer/tokenizer.json,model.safetensors}"
```

On Windows, write `curl.exe` instead of `curl`. Then open **Connections**, **Laya** in the app and choose the folder. Your bots
learn again by themselves, which takes a few seconds each.

The training code and the made-up training messages are in a public repository:
[github.com/mohsinakh/laya-multilingual-routing](https://github.com/mohsinakh/laya-multilingual-routing).

### Against the original Laya

Measured in the app on 25 December 2026, with six bots that were not in the training and 1,347 messages by real people:

| | Original Laya, one set of examples per bot | Original Laya, two sets | **Fine-tuned Laya, two sets** |
|---|---|---|---|
| Right action | 71.4% | 75.6% | **80.0%** |
| Decided without the LLM | 43.1% | 51.7% | **54.0%** |
| Of those, wrong | 52 of 580 | 69 of 697 | **46 of 727** |
| Time per message, Mac with M1 | 0.01 s | 0.01 s | 0.3 s |

Part of the gain comes from the app and not from the new weights, and with your own messages it is likely to be smaller. All
results, with these limits and the times on Windows and Linux, are in [docs/fine-tuned-laya.md](docs/fine-tuned-laya.md).

**Credits.** The base model is [laya-multilingual](https://huggingface.co/convaiinnovations/laya-multilingual) by Convai
Innovations (Apache-2.0). The messages by real people come from
[MASSIVE](https://github.com/alexa/massive) (CC BY 4.0), [CLINC150](https://github.com/clinc/oos-eval) (CC BY 3.0),
[Hinglish-TOP](https://github.com/google-research-datasets/Hinglish-TOP-Dataset) (Apache-2.0) and
[BANKING77](https://github.com/PolyAI-LDN/task-specific-datasets) (CC BY 4.0). This is not an official Laya release.

## Use it

1. Press **New bot** and describe the job. It asks at most one question.
2. Read the plan: what the bot does, which websites and folders it may use, and when it runs. Change it in words, or
   confirm it.
3. If a key is missing, the chat shows a field for it. The app then writes the scripts and tests them. Nothing outside is
   changed during the test.
4. Write to the bot, or wait for its next run. **Plan**, **Scripts** and **Log** at the top right show everything it did.

Under **Connections** you can also turn on ready connectors (Hacker News, News, Weather, Wikipedia, Exchange rates,
GitHub), add MCP servers by address, and run a health check.

Bots run only while the app is running and the computer is awake. Closing the window keeps the app running. To quit, use
⌘Q on a Mac, or the icon in the tray on Windows and Linux. If your Linux desktop shows no tray icons, open the app again to
get the window back.

## Your data

Keys, bots and chats stay on your computer, in one folder. A key is sent only to its own service. What a bot reads goes to
your language model when text has to be written or judged.

| | |
|---|---|
| Mac | `~/Library/Application Support/Bot Harness` |
| Windows | `%APPDATA%\Bot Harness` |
| Linux | `~/.local/share/Bot Harness` |

## Next steps

- **Android and iOS apps.** Phone apps that connect to the harness while it runs on your laptop: read and answer your bots'
  chats, confirm a plan, and see when a bot has finished. The bots, keys and scripts stay on the laptop, so it has to be on.
- **Gmail and Google sign-in** in the desktop app.

## In development

The branch [`desktop-app`](https://github.com/mohsinakh/bot-harness/tree/desktop-app) is ahead of the newest release. It has web
search and page reading without a key, answers with links to their sources, chat with your bots from the phone through Telegram,
changing a bot by chat, and fewer LLM requests per message. To try it, [build the app yourself](desktop/README.md#run-and-build).

## For developers

- [CONTRIBUTING.md](CONTRIBUTING.md): how to report a problem or send a change
- [desktop/README.md](desktop/README.md): how the app is built, and how a release is made
- [docs/python-version.md](docs/python-version.md): the first version, in Python

## License

[Apache License 2.0](LICENSE), see also [NOTICE](NOTICE). The libraries inside the apps keep their own licenses, listed in
[desktop/THIRD_PARTY_LICENSES.md](desktop/THIRD_PARTY_LICENSES.md). Laya and its fine-tuned weights are separate downloads, also
under Apache-2.0.
