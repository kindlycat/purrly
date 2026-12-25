---
name: run-offline
description: Run Purrly with a made-up config and no network, to look at it, test it or measure its CPU use without touching the user's config, login or real servers. Use whenever the app has to be started.
---

# Run Purrly offline

```sh
cargo build --profile fast --locked
.agents/skills/run-offline/run.sh [seconds] [binary]   # default: 20 target/fast/purrly
```

This runs the app in a temporary home with two invented channels (ids 1 and 2), then stops it and prints the CPU time used. To use a home of your own, set `KEEP_HOME=<folder>`.

The app opens a window on the user's screen: run it only when needed, and briefly.

## Fake messages

In a temporary copy of the project (without `.env`, with `PURRLY_CLIENT_ID=test`), start a thread in `IrcClient::connect` (`src/twitch/irc.rs`) that sends the event this returns to the tab, with a new `id` each time:

```rust
handle_line("@display-name=User;id=1;user-id=1 :user!u@u PRIVMSG #chan :text")
```

For emotes, add `emotes/7tv_user_<channel id>.json` and the images in `emotes/img/` to the app's data folder in the home.

## Measuring CPU use

- Run the old and new versions one after the other, with the same setup.
- Ignore the first seconds, when the app is starting.
- macOS stops drawing covered windows. Count drawn frames in the copy, and discard runs without any.
