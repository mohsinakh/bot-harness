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
   - **Laya:** the open model, inside the app. Download the folder
     [laya-multilingual](https://huggingface.co/convaiinnovations/laya-multilingual) (about 680 MB) and choose it in the app.
     A running `laya-serve` works too.
   - **Neither:** a small built-in classifier takes the clear messages and the LLM takes the rest.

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

## For developers

- [desktop/README.md](desktop/README.md): how the app is built, and how a release is made
- [docs/python-version.md](docs/python-version.md): the first version, in Python
