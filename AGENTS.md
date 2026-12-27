# Purrly

A Twitch chat desktop app.

## Commands

- Run: `cargo run --profile fast`. Use this for any non-debug build.
- Test: `cargo test --workspace --locked`
- Format: `cargo fmt --check`
- Lint: `cargo clippy --workspace --all-targets --locked -- -D warnings`

## Structure

`crates/purrly-core/src/` is everything without a UI, to be shared with mobile apps. It must not depend on gpui:

- `chat/`: the state of a channel's chat, and what its messages consist of
- `twitch/`: IRC, EventSub, Helix API, sign-in
- `emotes/`: 7TV, BTTV, FFZ, emoji
- `images/`: image downloads and the files they are kept in
- `net/`: HTTP, WebSocket, proxy, retries

`src/` is the desktop app:

- `app/`: main window
- `chat/`: one channel tab: the core's chat state with its tasks and scroller
- `images/`: drawing images, previews, viewer, uploads
- `ui/`: custom elements and theme
- `platform/`: window and dock code that gpui has no API for
