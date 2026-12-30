.PHONY: all ios android macos devapp run-android-emulator install-android-emulator install-android-phone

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
	cd mobile/android && ANDROID_SERIAL="$$serial" ./gradlew installRelease
