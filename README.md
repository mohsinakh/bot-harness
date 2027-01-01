# Bot Harness

Describe a job in plain words, such as "every morning at 8, show me the top Hacker News stories about AI". The app plans
the bot, writes and tests its scripts, and then runs it when you ask or at the times you set.

A small decision model picks what each message needs and fixed scripts do the work. The LLM is only asked when text has to
be written or a choice is unclear, so a message costs few tokens.

![The Connections page of the app](docs/app.png)

## Download

| | | |
|---|---|---|
| **Mac** | macOS 13 or newer, Apple silicon | [Bot-Harness-mac-apple-silicon.dmg](https://github.com/mohsinakh/bot-harness/releases/latest/download/Bot-Harness-mac-apple-silicon.dmg) |
| **Windows** | 64-bit | [Bot-Harness-windows-setup.exe](https://github.com/mohsinakh/bot-harness/releases/latest/download/Bot-Harness-windows-setup.exe) |
| **Linux** | Ubuntu 22.04, Debian 12 or newer, 64-bit Intel or AMD | [Bot-Harness-linux-x64.deb](https://github.com/mohsinakh/bot-harness/releases/latest/download/Bot-Harness-linux-x64.deb) |
| **Linux** | other distributions | [Bot-Harness-linux-x64.AppImage](https://github.com/mohsinakh/bot-harness/releases/latest/download/Bot-Harness-linux-x64.AppImage) |

This repository is private: the links work in a browser that is signed in to a GitHub account with access to it. All
versions are under [Releases](https://github.com/mohsinakh/bot-harness/releases).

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

Measured in the app on 25 December 2026, with bots that were not in the training:

| | Original Laya, one set of examples per bot | Original Laya, two sets | **Fine-tuned Laya, two sets** |
|---|---|---|---|
| **Six bots, 1,347 messages by real people** | | | |
| Right action | 71.4% | 75.6% | **80.0%** |
| Decided without the LLM | 43.1% | 51.7% | **54.0%** |
| Of those, wrong | 52 of 580 | 69 of 697 | **46 of 727** |
| **Eight bots, 448 messages written by an LLM** | | | |
| Right action | 65.4% | 71.7% | **83.7%** |
| Decided without the LLM | 58.0% | 50.0% | 50.7% |
| Of those, wrong | 56 of 260 | 26 of 224 | **6 of 227** |
| **Gmail, GitHub and expenses, 177 messages** | | | |
| Right action | 89.3% | 91.5% | 91.5% |
| Decided without the LLM | 72.9% | 72.9% | 63.3% |
| Of those, wrong | 4 of 129 | 3 of 129 | **0 of 112** |
| **Time per message** | | | |
| Mac with M1 | 0.01 s | 0.01 s | 0.3 s |
| Linux, small server with 2 threads | 0.05 s | 0.05 s | 1.5 s |
| Windows, small server with 2 threads | 0.04 s | 0.04 s | 1.0 s |

- **Two sets of examples** are new in 0.2.0: when a bot is built, the LLM is asked a second time for the messages that the first
  set misses. This helps the original Laya too and costs one more LLM request per bot. Build an older bot again to give it the
  second set.
- **Not all of the last column comes from the new weights.** With two sets and only the weights changed it is 78.0%, 82.1% and
  91.5%. The rest is Laya's own answer as a second opinion, and a formula for how sure a decision is.
- **Expect a smaller gain with your own messages.** The messages by real people come from the same public sets as the training
  messages. Other kinds of requests were tested, but the way of writing is alike.
- **In the last group the difference may be chance.** There are too few messages to tell.
- **It is slower,** because it also reads what every action of the bot is for. After version 0.2.1 it only does that when the
  small classifier is neither sure nor lost by itself. That is about one message in three, and the average on the M1 falls
  from 0.30 to 0.12 seconds. It needs the newest `decide.json` from the download page. The table shows version 0.2.1. The two servers are the ones that GitHub builds
  this app on. They were timed with weights of the same size. A computer with more cores should be faster.
- **It is still wrong at times when it is sure.** An action that changes something therefore always needs the LLM's agreement:
  a file, a website, or since version 0.2.1 also a list or note that the bot keeps for you. The LLM can be wrong as well: asked
  about "im out of eggs", it first agreed to take eggs off a shopping list, until its question was made clearer.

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

To change a bot that is ready, tell it what should be different from now on, such as "always add a one-line summary". It shows the
changed plan. Until you confirm it the bot works as before, and "cancel" leaves it like that.

Under **Connections** you can also turn on ready connectors (Web, Hacker News, News, Weather, Wikipedia, Exchange rates,
GitHub, Papers, Stack Exchange, Crypto prices), add MCP servers by address, and run a health check.

A bot can also look things up: ask it something that none of its actions covers, and it searches the web, reads the pages, follows
links and answers with its sources. This needs no key. Your search words then go to a search service (Exa, Parallel or Keenable, or
the one whose key you add under **Connections**, **Web**). To turn it off, use the switch in the bot's **Plan**, or turn off **Web**.

Bots run only while the app is running and the computer is awake. Closing the window keeps the app running. To quit, use
⌘Q on a Mac, or the icon in the tray on Windows and Linux. If your Linux desktop shows no tray icons, open the app again to
get the window back.

## From your phone, through Telegram

Off until you turn it on: **Connections**, **Phone**, **Telegram**. The app then shows two steps: paste the token of a new Telegram
bot, which @BotFather gives you, then write anything to that bot and confirm in the app that it was you. One Telegram bot is enough:
each of your bots gets a topic of its own in that chat. What you write there goes to that bot, and its scheduled results arrive there.

- **It goes through Telegram.** What you write on the phone, the answers and the results of scheduled runs pass through
  Telegram's servers and stay in your Telegram chat. Chats with Telegram bots are not end-to-end encrypted. What you write in the
  app itself stays out of Telegram.
- Only the phone that you confirmed can write to your bots. Whoever can open your Telegram account can use them too.
- Keys are only entered on the computer. One that is typed into Telegram is not used, and the app deletes the message there.
- The computer has to be awake with the app open. Telegram keeps what you write for up to 24 hours.
- Nothing on your computer is opened to the internet: the app asks Telegram for new messages.

## Your data

Keys, bots and chats stay on your computer, in one folder. A key is sent only to its own service. What a bot reads goes to
your language model when text has to be written or judged. If you turn Telegram on, chats on the phone go through Telegram.

| | |
|---|---|
| Mac | `~/Library/Application Support/Bot Harness` |
| Windows | `%APPDATA%\Bot Harness` |
| Linux | `~/.local/share/Bot Harness` |

## Next steps

- **Android and iOS apps.** Phone apps that connect to the harness while it runs on your laptop: read and answer your bots'
  chats, confirm a plan, and see when a bot has finished. The bots, keys and scripts stay on the laptop, so it has to be on.
- **Gmail and Google sign-in** in the desktop app.

## For developers

- [desktop/README.md](desktop/README.md): how the app is built, and how a release is made
- [docs/python-version.md](docs/python-version.md): the first version, in Python
