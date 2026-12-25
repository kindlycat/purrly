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

The user is working on the same screen, so disturb them as little as possible:

- Use `cargo test` for whatever it can check. Run the app only for the rest, such as looks or CPU use, and briefly.
- The script sets `PURRLY_BACKGROUND=1`: the app starts without taking the focus and, on macOS, without a Dock icon. A binary built before this was added ignores it and takes the focus.
- When the window has to be in front, ask the user first, then run with `PURRLY_BACKGROUND=0`.

## Fake messages

In a temporary copy of the project (without `.env`, with `PURRLY_CLIENT_ID=test`), start a thread in `IrcClient::connect` (`src/twitch/irc.rs`) that sends the event this returns to the tab, with a new `id` each time:

```rust
handle_line("@display-name=User;id=1;user-id=1 :user!u@u PRIVMSG #chan :text")
```

For emotes, add `emotes/7tv_user_<channel id>.json` and the images in `emotes/img/` to the app's data folder in the home.

## Measuring CPU use

- Ask the user before measuring, then run every version in front with `PURRLY_BACKGROUND=0`. In the background, emotes stand still and fewer frames are drawn, so the numbers come out too low.
- Run the old and new versions one after the other, with the same setup.
- Ignore the first seconds, when the app is starting.
- macOS stops drawing covered windows, and a window started in the background may be covered. Count drawn frames in the copy, and discard runs without any.
