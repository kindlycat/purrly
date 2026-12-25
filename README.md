<p align="center"><img src="assets/screenshots/promo.png" alt="Purrly: a cozy desktop app for Twitch chat, shown in all six themes"></p>

# Purrly

A Twitch chat desktop app built with Rust and GPUI Kit. Purely vibecoded.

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
