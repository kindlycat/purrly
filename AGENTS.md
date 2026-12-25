# Purrly

A Twitch chat desktop app.

## Commands

- Run: `cargo run --profile fast`. Use this for any non-debug build.
- Test: `cargo test --locked`
- Format: `cargo fmt --check`
- Lint: `cargo clippy --all-targets --locked -- -D warnings`

## Structure

- `src/app/`: main window
- `src/chat/`: one channel tab, without its rendering
- `src/twitch/`: IRC, EventSub, Helix API, sign-in
- `src/emotes/`: 7TV, BTTV, FFZ, emoji
- `src/images/`: image downloads, previews, viewer, uploads
- `src/net/`: HTTP, WebSocket, proxy, retries
- `src/ui/`: custom elements and theme
- `src/platform/`: window and dock code that gpui has no API for

