**New in 0.2.1**

- Before a bot changes a list or note that it keeps for you, the LLM now checks that this is what your message asks for. Laya
  alone was enough before, and could be wrong. This costs one small LLM request per change. It also works for bots that you
  already have.
- The LLM now also considers what a plain statement such as "im out of eggs" means for you. Both can still be wrong. The
  line under each answer shows which action ran.

**New in 0.2.0**

- Laya, the open decision model, now runs inside the app. No Python and no server are needed: choose its folder under
  Connections, Laya.
- The [fine-tuned Laya](https://github.com/mohsinakh/bot-harness#the-fine-tuned-laya) works in it. On 1,347 messages by real
  people it picks the right action for 80.0%. The original Laya gets 75.6% in this version.
- A new bot learns from a second set of example messages, which helps with either version of Laya. Build an older bot again to
  give it the same.

Download the file for your computer below. How to install and use it: [README](https://github.com/mohsinakh/bot-harness#install).

| File | For |
|---|---|
| `Bot-Harness-mac-apple-silicon.dmg` | Mac with Apple silicon, macOS 13 or newer |
| `Bot-Harness-windows-setup.exe` | Windows, 64-bit |
| `Bot-Harness-linux-x64.deb` | Ubuntu 22.04, Debian 12 or newer |
| `Bot-Harness-linux-x64.AppImage` | other Linux distributions, 64-bit Intel or AMD |

The apps are not signed with a paid certificate, so Mac and Windows show a warning at the first start.
