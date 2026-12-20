<p align="center"><img src="assets/icon.png" alt="Purrly icon" width="128" height="128"></p>

# Purrly

A Twitch chat desktop app built with Rust and GPUI Kit. Purely vibecoded.

## Configuration

Before building, create a `.env` file in the project root with your Twitch application's client id (from the [Twitch developer console](https://dev.twitch.tv/console/apps)):

```sh
cp .env.example .env
# then edit .env and set PURRLY_CLIENT_ID=<your client id>
```

## Building

Run from source:

```sh
cargo run --release
```
