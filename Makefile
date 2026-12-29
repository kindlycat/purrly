.PHONY: all ios android macos devapp install-android-emulator install-android-phone

all: ios android macos

ios:
	crates/purrly-ffi/build-ios.sh --fast

android:
	crates/purrly-ffi/build-android.sh --fast

macos:
	cargo build --profile fast

devapp: macos
	cargo devapp

# Install the Android app on one device: `make install-android-phone serial=<serial>`,
# as `adb devices` lists it. Without it, on the only emulator or the only phone on USB.
install-android-emulator: adb_device = -e
install-android-phone: adb_device = -d
install-android-emulator install-android-phone: android
	@serial="$(serial)"; \
	[ -n "$$serial" ] || serial=$$("$$ANDROID_HOME/platform-tools/adb" $(adb_device) get-serialno) || exit 1; \
	cd mobile/android && ANDROID_SERIAL="$$serial" ./gradlew installRelease
