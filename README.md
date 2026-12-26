<p align="center"><img src="assets/screenshots/promo.png" alt="Purrly: a cozy desktop app for Twitch chat, shown in all six themes"></p>

# Purrly

Purrly is a desktop app for Twitch. Built with Rust and GPUI Kit. Purely vibecoded.

## Features

- **Channels in tabs:** at the top, left or right of the window, with recent messages loaded when you open a channel. You can read chats without signing in.
- **Emotes:** Twitch, 7TV, BetterTTV, FrankerFaceZ and emoji, with BetterTTV and FrankerFaceZ effects, a searchable emote panel, autocomplete and larger previews on hover.
- **Replies and mentions:** reply threads, highlighted mentions with an optional sound, and one list of mentions from all open channels.
- **Previews:** images and Twitch clips shown right in the chat, and an image viewer with zoom and rotation.
- **Live channels:** a list of the live channels you follow, and notifications when a channel in your tabs goes online or offline.
- **Whispers:** notifications that stay until you close them, with emotes and a field to reply.
- **Commands:** Twitch's chat commands, such as `/announce`, `/slow` and `/raid`, suggested and explained as you type `/`.
- **Moderation:** delete messages, time out and ban from the chat, and review messages held by AutoMod.
- **Themes:** Latte, Rosé Pine Dawn, GitHub Light, Frappé, Macchiato and Mocha, following the system's light or dark mode if you want, with your own colors on top.
- **Layout:** compact or edge-to-edge messages, separators, alternating rows, font and timestamp format.
- **Presets and shortcuts:** save sets of settings and switch between them, and change the keyboard shortcuts.
- **Always on top:** pin the window above the others (macOS and Windows).
- **Updates:** the installed app checks for new versions and installs them when you agree.

## Screenshots

<table>
  <tr>
    <td width="50%"><a href="assets/screenshots/latte-emotes.png?raw=true"><img src="assets/screenshots/latte-emotes.png" alt="Latte theme with tabs on the left and the emote panel open"></a></td>
    <td width="50%"><a href="assets/screenshots/github-light-compact.png?raw=true"><img src="assets/screenshots/github-light-compact.png" alt="GitHub Light theme with compact edge-to-edge messages"></a></td>
  </tr>
  <tr>
    <td align="center">Latte, tabs on the left, emote panel</td>
    <td align="center">GitHub Light, compact messages with separators</td>
  </tr>
  <tr>
    <td width="50%"><a href="assets/screenshots/rose-pine-dawn-follows.png?raw=true"><img src="assets/screenshots/rose-pine-dawn-follows.png" alt="Rosé Pine Dawn theme with the list of followed live channels"></a></td>
    <td width="50%"><a href="assets/screenshots/macchiato-side-tabs.png?raw=true"><img src="assets/screenshots/macchiato-side-tabs.png" alt="Macchiato theme with tabs on the right and an image preview"></a></td>
  </tr>
  <tr>
    <td align="center">Rosé Pine Dawn, live channels you follow</td>
    <td align="center">Macchiato, tabs on the right, alternating rows</td>
  </tr>
  <tr>
    <td width="50%"><a href="assets/screenshots/frappe-thread.png?raw=true"><img src="assets/screenshots/frappe-thread.png" alt="Frappé theme with a reply thread open"></a></td>
    <td width="50%"><a href="assets/screenshots/mocha-mentions.png?raw=true"><img src="assets/screenshots/mocha-mentions.png" alt="Mocha theme with tabs on the left and the list of mentions"></a></td>
  </tr>
  <tr>
    <td align="center">Frappé, reply thread</td>
    <td align="center">Mocha, tabs on the left, mentions from all channels</td>
  </tr>
</table>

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
