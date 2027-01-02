.PHONY: help all ios android macos devapp run-android-emulator install-android-emulator install-android-phone \
	release-ios release-android release-android-apk changes-desktop changes-mobile

# Plain `make` lists the targets, from the lines that start with `##`.
## help: show this list
help:
	@echo "Usage: make <target>"
	@echo
	@awk -F': ' '/^## / { printf "  %-50s %s\n", substr($$1, 4), $$2 }' $(MAKEFILE_LIST)

## all: build the desktop app and the core for both mobile apps
all: ios android macos

## ios: build the core for the iOS app
ios:
	crates/purrly-ffi/build-ios.sh --fast

## android: build the core for the Android app
android:
	crates/purrly-ffi/build-android.sh --fast

## macos: build the desktop app
macos:
	cargo build --profile fast

## devapp: build the desktop app and open it
devapp: macos
	cargo devapp

# Start an Android emulator: `make run-android-emulator avd=<name>`, as
# `emulator -list-avds` names it. Without it, the first one.
## run-android-emulator [avd=<name>]: start an Android emulator
run-android-emulator:
	@for sdk in "$$ANDROID_HOME" "$$HOME/Library/Android/sdk" "$$HOME/Android/Sdk" \
		/opt/homebrew/share/android-commandlinetools; do \
		emulator="$$sdk/emulator/emulator"; \
		[ -x "$$emulator" ] && break; \
	done; \
	[ -x "$$emulator" ] || { echo "No Android emulator found. Set ANDROID_HOME." >&2; exit 1; }; \
	avd="$(avd)"; \
	[ -n "$$avd" ] || avd=$$("$$emulator" -list-avds | grep -v '^INFO' | head -n 1); \
	[ -n "$$avd" ] || { echo "No emulator to start: create one first." >&2; exit 1; }; \
	"$$emulator" -avd "$$avd"

# Install the Android app on one device: `make install-android-phone serial=<serial>`,
# as `adb devices` lists it. Without it, on the only emulator or the only phone on USB.
## install-android-emulator [serial=<serial>]: install the Android app on an emulator
## install-android-phone [serial=<serial>]: install the Android app on a phone
install-android-emulator: adb_device = -e
install-android-phone: adb_device = -d
install-android-emulator install-android-phone: android
	@serial="$(serial)"; \
	[ -n "$$serial" ] || serial=$$("$$ANDROID_HOME/platform-tools/adb" $(adb_device) get-serialno) || exit 1; \
	cd mobile/android && ANDROID_SERIAL="$$serial" ./gradlew installDev

# The stores want a higher number with each upload. It is raised by hand.
build_number = $(shell cat mobile/build-number)

# Archive the iOS app for the App Store: `make release-ios team=<id>`, with the id
# of the paid team. The archive is then in Xcode's Organizer, to be uploaded.
## release-ios team=<id>: archive the iOS app for the App Store
release-ios:
	@[ -n "$(team)" ] || { echo "Give the id of the paid team: make release-ios team=<id>" >&2; exit 1; }
	crates/purrly-ffi/build-ios.sh
	xcodebuild archive -project mobile/ios/Purrly.xcodeproj -scheme Purrly \
		-configuration Release -destination 'generic/platform=iOS' -allowProvisioningUpdates \
		PRODUCT_BUNDLE_IDENTIFIER=io.github.kindlycat.purrly DEVELOPMENT_TEAM="$(team)" \
		CURRENT_PROJECT_VERSION="$(build_number)"

# Bundle the Android app for Google Play, or make an APK to install without it. Both
# are signed with the key that `mobile/android/signing.properties` names: storeFile,
# storePassword, keyAlias and keyPassword.
## release-android: bundle the Android app for Google Play
## release-android-apk: make a signed APK of the Android app
release-android: gradle_task = bundleRelease
release-android: output = bundle/release/app-release.aab
release-android-apk: gradle_task = assembleRelease
release-android-apk: output = apk/release/app-release.apk
release-android release-android-apk:
	@[ -f mobile/android/signing.properties ] || \
		{ echo "No key to sign with: create mobile/android/signing.properties." >&2; exit 1; }
	crates/purrly-ffi/build-android.sh
	cd mobile/android && ./gradlew $(gradle_task) -PbuildNumber=$(build_number)
	@echo "Built mobile/android/app/build/outputs/$(output)"

# List the commits since the last release of an app that touch what it is made of, to
# check its changelog against. `since=<tag>` starts from another release.
## changes-desktop [since=<tag>]: list commits for the desktop changelog
## changes-mobile [since=<tag>]: list commits for the mobile changelog
changes-desktop: tags = v[0-9]*
changes-desktop: paths = src crates/purrly-core assets themes build.rs Cargo.toml Packager.toml ':!assets/screenshots'
changes-mobile: tags = mobile-v[0-9]*
changes-mobile: paths = mobile crates/purrly-ffi crates/purrly-core assets/sounds themes ':!mobile/CHANGELOG.md'
changes-desktop changes-mobile:
	@since="$(since)"; \
	[ -n "$$since" ] || since=$$(git describe --tags --abbrev=0 --match '$(tags)' 2>/dev/null); \
	git log --no-merges --format='%h %s' "$${since:+$$since..}HEAD" -- $(paths)
