# Purrly

A Twitch chat desktop app.

## Commands

- Run: `cargo run --profile fast`. Use this for any non-debug build.
- Test: `cargo test --workspace --locked`
- Format: `cargo fmt --check`
- Lint: `cargo clippy --workspace --all-targets --locked -- -D warnings`
- Build the core for the iOS app: `crates/purrly-ffi/build-ios.sh`, into `target/ios/`. Needed before the app is built, and after changes to the core. `--fast` rebuilds quicker, for everyday use.
- Build the iOS app: open `mobile/ios/Purrly.xcodeproj`. For a phone, put `DEVELOPMENT_TEAM = <id>` into `mobile/ios/Local.xcconfig`.
- Build the core for the Android app: `crates/purrly-ffi/build-android.sh`, into `target/android/`. Needed like the one for iOS, and takes `--fast` too.
- Build the Android app: `./gradlew assembleDev lintDebug` in `mobile/android/`, with JDK 21 in `JAVA_HOME` and the SDK in `ANDROID_HOME`; `installDev` puts it on a phone or emulator. Twitch's page often refuses to sign in on emulators: use "Sign in with a code" in the app's menu there, which only builds with the `.dev` ID have.
- IDs of the mobile apps: `io.github.kindlycat.purrly`, with `.dev` at the end for builds that are not for the stores. Those are called Purrly-dev.
- Build for the stores: `make release-ios team=<id>` archives the iOS app into Xcode's Organizer. `make release-android` makes a bundle, and `make release-android-apk` an APK to install without the store. Both are signed with the key from `mobile/android/signing.properties` (`storeFile`, `storePassword`, `keyAlias`, `keyPassword`). The build number of both apps is in `mobile/build-number`. Raise it by one for each release, and before another upload of the same version: the stores refuse a number they already have.
- Changelogs: `CHANGELOG.md` for the desktop app, `mobile/CHANGELOG.md` for the mobile apps. Add a line under `## Unreleased` with each change that users notice, in their words. A change in `crates/purrly-core` goes into the changelog of every app where it is noticed, one in `crates/purrly-ffi` only into the mobile one. Leave out internal changes.
- Release: check the changelog against `make changes-desktop` or `make changes-mobile`, rename `## Unreleased` to `## <version>`, set the version (`Cargo.toml` and `Cargo.lock` for desktop, both apps and `mobile/build-number` for mobile), and push the tag. A stable version takes over the sections of its betas; other released sections stay as they are.
- Tags of releases: `v<version>` for the desktop app, built by `.github/workflows/release.yml`, and `mobile-v<version>` for the mobile apps, for which `.github/workflows/mobile-release.yml` builds an APK and packs the source code. Both make a draft release with the notes from the changelog, which the user publishes. A mobile release must not be set as the latest one: `gh release edit mobile-v<version> --draft=false --latest=false` publishes it without that.

## Structure

`crates/purrly-core/src/` is everything without a UI, to be shared with mobile apps. It must not depend on gpui:

- `chat/`: the state of a channel's chat, and what its messages consist of
- `twitch/`: IRC, EventSub, Helix API, sign-in
- `emotes/`: 7TV, BTTV, FFZ, emoji
- `images/`: image downloads, the order they run in, and the files they are kept in
- `net/`: HTTP, WebSocket, proxy, retries

`crates/purrly-ffi/src/` is what the mobile apps see of the core, through UniFFI:

- `session.rs`: runs an open channel and turns its state into updates
- `account.rs`: signing in, and the tokens of the account
- `follows.rs`: the followed channels, which of them are live, and the search for others
- `options.rs`: the settings that the core needs
- `preview.rs`: previews of links
- `row.rs`: what is shown for a line of the chat
- `cards.rs`: the pinned message, the prediction and the poll, shown over the top of the chat
- `panel.rs`: what the emote panel lists
- `recent.rs`: the emotes last sent, and the file they are kept in
- `moderation.rs`: pinning, unpinning and deleting messages, timeouts and bans, and lifting them
- `blocking.rs`: the block list
- `effects.rs`: emotes with the effects of BetterTTV and FrankerFaceZ
- `decode.rs`: the frames of emotes
- `stream.rs`: the video of a live channel, for a player of our own
- `theme.rs`: the themes and the colors of highlighted rows

`src/` is the desktop app:

- `app/`: main window
- `chat/`: one channel tab: the core's chat state with its tasks and scroller
- `images/`: drawing images, previews, viewer, uploads
- `ui/`: custom elements and theme
- `platform/`: window and dock code that gpui has no API for

`mobile/ios/App/` is the iOS app:

- `Tabs.swift`, `Chat.swift`: the open channels and the screen of one
- `OpenChannel.swift`: opening a channel by its name, by a search, or from the followed ones
- `Player.swift`: the stream, in Twitch's player
- `PlayerStyle.swift`: another look for that player
- `NativePlayer.swift`, `PlayerControls.swift`: the stream in the player of the system, and our buttons over it
- `Cellular.swift`: whether the phone is online through its cellular network
- `TwitchPage.swift`: pages of Twitch's website, to follow and subscribe
- `Settings.swift`: the settings
- `Preferences.swift`: what they are saved as, and the colors of the theme
- `Previews.swift`: images and clips below messages
- `ImageViewer.swift`: an image on the whole screen
- `MentionSound.swift`: the sound for mentions
- `Account.swift`: signing in, and the account in the Keychain
- `Layouter.swift`: lays out messages, in the background
- `ChatList.swift`: the list that shows them
- `StatusRows.swift`: the connection and other troubles, over the end of the list
- `TopCards.swift`: the pinned message, the prediction and the poll over the top of the list
- `Composer.swift`: the message field, with replies and suggestions
- `MessageRow.swift`: a message outside of that list
- `MessageActions.swift`: what taps and long presses on a message do
- `Thread.swift`: the sheet with the messages of a thread
- `Mentions.swift`: the sheet with the messages that mention the user
- `Moderation.swift`: the sheet to moderate a message and its sender
- `EmotePanel.swift`: the emotes to choose from
- `Pictures.swift`: decoded emotes and badges

`mobile/android/app/src/main/java/com/purrly/app/` is the Android app, in Jetpack Compose but for the chat list:

- `MainActivity.kt`: the window, also as a small one with only the stream
- `App.kt`: the screen with the stream and the open channels, and what lies over them
- `Tabs.kt`, `Chat.kt`: the open channels and the state of one
- `OpenChannel.kt`: opening a channel by its name, by a search, or from the followed ones
- `Player.kt`: the stream, in one of the two players
- `WebPlayer.kt`, `PlayerStyle.kt`: Twitch's player, and another look for it
- `NativePlayer.kt`, `PlayerControls.kt`: the stream in the player of the system, and our buttons over it
- `Cellular.kt`: whether the phone is online through its cellular network
- `TwitchPage.kt`: pages of Twitch's website, to follow and subscribe
- `Settings.kt`: the settings
- `Preferences.kt`: what they are saved as
- `Theme.kt`: the colors of the theme
- `Account.kt`: signing in, and the account, encrypted with a key of the system
- `Layouter.kt`, `RowLayout.kt`: lay out messages, in the background
- `ChatList.kt`: the list that shows them
- `Previews.kt`: images and clips below messages
- `ImageViewer.kt`: an image on the whole screen
- `StatusRows.kt`: the connection and other troubles, over the end of the list
- `TopCards.kt`: the pinned message, the prediction and the poll over the top of the list
- `Composer.kt`: the row with the message field, replies and suggestions, and the menu of the app
- `Draft.kt`, `MessageField.kt`: the message being written, and the field for it
- `EmotePanel.kt`: the emotes to choose from
- `MessageMenu.kt`: what can be done with a message
- `MessageRow.kt`: a message outside of that list
- `Thread.kt`: the sheet with the messages of a thread
- `Mentions.kt`: the sheet with the messages that mention the user
- `Moderation.kt`: the sheet to moderate a message and its sender
- `MentionSound.kt`: the sound for mentions
- `Pictures.kt`: decoded emotes and badges
- `Dialogs.kt`: sheets, questions and other shared parts
- `PurrlyApp.kt`: the app itself, and its connection to the core
