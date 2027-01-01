# Changelog of the desktop app

## Unreleased

### New

- Right-click a message to reply, mention, copy, moderate, block its sender or report it.
- The emote panel has a tab with the emotes you sent last in the channel, opens with <kbd>Cmd</kbd>/<kbd>Ctrl</kbd>+<kbd>E</kbd>, and its search covers all tabs.
- Moderators can pin a message and lift a timeout or ban from the moderation popup.
- A Storage page in the settings shows how much space saved emotes, badges, avatars and previews take, and clears them.

### Improved

- The emote panel loads the emotes you are looking at first.
- Chats reconnect at once after the computer wakes up.
- Click anywhere on the line above a reply to open its thread.
- Users who never chose a color get one of Twitch's, always the same, instead of gray.
- Moderators see the messages of users they blocked in the channels they moderate.
- Images are kept for 30 days in the system's cache folder, and are not downloaded again meanwhile.

### Changed

- The pin button is no longer among the buttons of a message. Pin from the moderation popup instead.
- The proxy always has the same address, which can no longer be changed.

### Fixed

- Emotes that could not be loaded are tried again when you turn the proxy on or off.
- Emotes and badges no longer stay blank when the system empties the cache folder while Purrly runs.

## 0.6.0 and earlier

See the [releases on GitHub](https://github.com/kindlycat/purrly/releases).
