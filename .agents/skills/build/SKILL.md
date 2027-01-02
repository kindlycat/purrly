---
name: build
description: Build Purrly with the Makefile: the desktop app, the core for iOS and Android, and the mobile apps on top of it. Use whenever anything has to be built or compiled, or installed on an Android device.
---

# Build Purrly

Always build through the `Makefile`, from the root of the worktree. Do not call `cargo build` or `crates/purrly-ffi/build-*.sh` yourself: the targets use the quick `fast` profile.

| To build | Run |
| --- | --- |
| Desktop app, into `target/fast/purrly` | `make macos` |
| Core for iOS, into `target/ios/` | `make ios` |
| Core for Android, into `target/android/` | `make android` |
| All three | `make all` |

`make` alone lists the targets.

Tests, formatting and lints are not builds: run them with the commands in `AGENTS.md`.

## The mobile apps

`make ios` and `make android` build only the core. To compile an app, run its make target first, then:

```sh
# iOS
cd mobile/ios && xcodebuild -project Purrly.xcodeproj -scheme Purrly -configuration Release \
  -destination 'generic/platform=iOS' -derivedDataPath <folder outside the project> \
  -allowProvisioningUpdates build

# Android
cd mobile/android && ./gradlew assembleDev lintDebug
```

Gradle needs JDK 21 in `JAVA_HOME` and the SDK in `ANDROID_HOME`, also when make runs it.

## For the stores

Only when the user asks for it. They build the core without `fast` first, and use the ID without `.dev`:

- `make release-ios team=<id>` archives the iOS app into Xcode's Organizer.
- `make release-android` makes `mobile/android/app/build/outputs/bundle/release/app-release.aab`. It needs the key from `mobile/android/signing.properties`.
- `make release-android-apk` makes `mobile/android/app/build/outputs/apk/release/app-release.apk`, to install without the store, with the same key.

## Installing and running

Only when the user asks for it:

- `make run-android-emulator` starts an emulator, the first one unless `avd=<name>` is given. It runs until the emulator is closed.
- `make install-android-phone` or `make install-android-emulator` builds and installs the Android app. With several devices, add `serial=<serial>`.
- `make devapp` builds the desktop app and opens it with the user's config and login. To start it for a test, use the `run-offline` skill instead.
