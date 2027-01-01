.PHONY: all ios android macos devapp run-android-emulator install-android-emulator install-android-phone \
	release-ios release-android release-android-apk

all: ios android macos

ios:
	crates/purrly-ffi/build-ios.sh --fast

android:
	crates/purrly-ffi/build-android.sh --fast

macos:
	cargo build --profile fast

devapp: macos
	cargo devapp

# Start an Android emulator: `make run-android-emulator avd=<name>`, as
# `emulator -list-avds` names it. Without it, the first one.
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
install-android-emulator: adb_device = -e
install-android-phone: adb_device = -d
install-android-emulator install-android-phone: android
	@serial="$(serial)"; \
	[ -n "$$serial" ] || serial=$$("$$ANDROID_HOME/platform-tools/adb" $(adb_device) get-serialno) || exit 1; \
	cd mobile/android && ANDROID_SERIAL="$$serial" ./gradlew installDev

# The stores want a higher number with each upload: the number of commits.
build_number = $(shell git rev-list --count HEAD)

# Archive the iOS app for the App Store: `make release-ios team=<id>`, with the id
# of the paid team. The archive is then in Xcode's Organizer, to be uploaded.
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
