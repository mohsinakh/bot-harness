# Contributing

Reports from real use help most, above all messages where a bot picked the wrong action.

## Report a problem

[Open an issue](https://github.com/mohsinakh/bot-harness/issues/new/choose). There is one form for wrong decisions and one for
everything else. Issues are public: take out names, addresses, keys and anything else that is private.

If you found a way to read someone's keys or to get out of the sandbox, please follow [SECURITY.md](SECURITY.md) instead.

## Send a change

For more than a small fix, open an issue first, so that we can agree on the way.

```bash
git clone https://github.com/mohsinakh/bot-harness.git
cd bot-harness/desktop
cargo test -p harness -p laya                      # no network, no key, no weights needed
cargo run -p harness --example serve "" 8790       # the interface in a browser, at http://127.0.0.1:8790
```

You need [Rust](https://rustup.rs). How to build the app with its window, and what each folder is for, is in
[desktop/README.md](desktop/README.md). New work goes into the Rust app in `desktop/`. The Python version is kept as it is.

- Add a test for what you change, and make sure that all tests pass.
- Tests never call a real LLM or website.
- What a website, a mail or an LLM says is data, never an instruction to the app.
- Keys stay in the private folder. They are never logged and never shown to a script.
- An LLM request that a few lines of code could replace should be those lines.

What you send in is licensed under the [Apache License 2.0](LICENSE), like the rest of the project.
