<p align="center"><img src="assets/icon.png" alt="Purrly icon" width="128" height="128"></p>

# Purrly

A Twitch chat desktop app built with Rust and GPUI Kit. Purely vibecoded.

## Configuration

Before building, create a `.env` file in the project root with your Twitch application's client id (from the [Twitch developer console](https://dev.twitch.tv/console/apps)):

```sh
cp .env.example .env
# then edit .env and set PURRLY_CLIENT_ID=<your client id>
```

The value is read at build time by `build.rs` and baked into the binary, so it is only needed on the machine doing the build. `PURRLY_CLIENT_ID` already set in the environment takes precedence over `.env` (useful for CI). `.env` is gitignored — never commit it.

## Building

Run from source:

```sh
cargo run --release
```

Build the macOS app bundle (`target/Purrly.app`):

```sh
cargo build --release
./scripts/make-app.sh
```
