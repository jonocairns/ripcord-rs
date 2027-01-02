# Ripcord for Android

Ripcord runs on **64-bit ARM devices (`arm64-v8a`) with Android 14 or later** (API 34+). It targets Android 17 (API 37). Use an ARM64 emulator, not an x86 image. Google Play services are only needed for optional push notifications.

Enter the server's HTTPS address without a path. The server certificate must be trusted by Android. On Android 17, a local server may also need **Nearby devices** permission. Ripcord offers that choice when it detects a local address, including a private address returned by DNS. Public servers do not require this permission.

## Build and run

On macOS or Linux, install the repository's [development environment](../README.md#development), JDK 21 and Android SDK command-line tools. Set `JAVA_HOME` to the JDK and `ANDROID_HOME` to the SDK. Run these commands from `android/`:

```sh
export PATH="$ANDROID_HOME/cmdline-tools/latest/bin:$ANDROID_HOME/platform-tools:$PATH"
sdkmanager 'platform-tools' 'platforms;android-37.0' 'build-tools;37.0.0' 'ndk;27.1.12297006'
./build-native.sh --release
./gradlew :app:testDebugUnitTest :app:assembleDebug
./gradlew :app:installDebug
```

The native script installs the `aarch64-linux-android` Rust target, builds the shared client and generates Kotlin bindings. Run it again after Rust or UniFFI changes. **Both normal debug and release builds use the release native library and require HTTPS.** `./gradlew :app:assembleRelease` produces an unsigned release APK. Find APKs under `app/build/outputs/apk/`.

For JVM tests alone, `./build-native.sh --bindings-only` generates the bindings without cross-compiling. It does not produce an installable app.

## Test with a disposable server

Start a signed-out ARM64 emulator, preferably API 37. Use a dedicated emulator because the fixture build uses the same application ID as a normal install. In one terminal, from `android/`, run:

```sh
../scripts/e2e-android.sh
```

Leave it running. The script starts a local server and media peer and forwards the emulator's port 4991 with `adb reverse`. In a second terminal with the same SDK environment, run:

```sh
./build-native.sh --debug
./gradlew -PtestLoopback=true :app:installDebug :app:installDebugAndroidTest
adb shell am instrument -w -e session true -e class nz.ripcord.SessionTest \
  nz.ripcord.test/androidx.test.runner.AndroidJUnitRunner
```

The test registers a disposable account, restores an expired session, checks token rotation and signs out. For a manual run, open Ripcord and enter `http://127.0.0.1:4991`. Create a test account, send a message in General Text and join Tone in General Voice. Press Ctrl-C in the first terminal to remove the fixture data and port mapping.

Only the explicit loopback debug build accepts HTTP on `127.0.0.1` with a port. Never distribute it. Reinstall the ordinary debug build without `-PtestLoopback=true` for HTTPS-only use.

## Opt in to Firebase Cloud Messaging

Default builds omit Firebase. To enable push, register `nz.ripcord` in Firebase, enable the FCM HTTP v1 API and place the **client** `google-services.json` in `android/app/`. After building the release native library, run:

```sh
./gradlew -PenableFcm=true :app:installDebug
```

Configure the [server's Android notifications](../docs/self-hosting.md#optional-android-notifications) for the same Firebase project. The private service account JSON belongs **only on the server**. Never commit either file. On a device with Google Play services, open **Settings → Notifications** in Ripcord, enable alerts and allow notifications. Send a direct message from another account with Ripcord in the background and tap the alert to check that it opens the conversation.
