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
runner=nz.ripcord.test/androidx.test.runner.AndroidJUnitRunner
adb shell -n am instrument -w -e session true -e class nz.ripcord.SessionTest "$runner"
adb shell -n am instrument -w -e messaging true -e class nz.ripcord.MessagingTest "$runner"
adb shell -n am instrument -w -e experience true -e class nz.ripcord.ExperienceTest "$runner"
adb shell -n am instrument -w -e class nz.ripcord.voice.VoiceUiTest "$runner"
```

Run each class separately. `SessionTest` registers a disposable account, restores an expired session, checks token rotation and signs out. The remaining tests cover messaging, account settings, conversations and call controls.

For the live call test, set `fixture` to the directory printed after `Android fixture directory:` in the first terminal. Pipe the peer password into the app's private cache. Never print it or put it in runner arguments or logs. The test grants microphone and notification permissions on the emulator.

```sh
(
  set -e
  trap 'adb shell -n run-as nz.ripcord rm -f cache/voice-peer.password' EXIT
  adb shell -T 'run-as nz.ripcord sh -c "cat > cache/voice-peer.password"' < "${fixture:?Set fixture first}/peer.password"
  adb shell -n am instrument -w -e class nz.ripcord.voice.VoiceCallTest "$runner"
)
```

For a manual run, open Ripcord and enter `http://127.0.0.1:4991`. Create a test account, send a message in General Text and join Tone in General Voice. Press Ctrl-C in the first terminal to remove the fixture data and port mapping.

Only the explicit loopback debug build accepts HTTP on `127.0.0.1` with a port. Never distribute it. Reinstall the ordinary debug build without `-PtestLoopback=true` for HTTPS-only use.

## Opt in to Firebase Cloud Messaging

Default builds omit Firebase. To enable push, register `nz.ripcord` in Firebase, enable the FCM HTTP v1 API and place the **client** `google-services.json` in `android/app/`. After building the release native library, run:

```sh
./gradlew -PenableFcm=true :app:installDebug
```

Configure the [server's Android notifications](../docs/self-hosting.md#optional-android-notifications) for the same Firebase project. The private service account JSON belongs **only on the server**. Never commit either file. On a device with Google Play services, open **Settings → Notifications** in Ripcord, enable alerts and allow notifications. Send a direct message from another account with Ripcord in the background and tap the alert to check that it opens the conversation.

### Pre-merge FCM build without credentials

From `android/`, after `./build-native.sh --release`, run this build-only check. It uses an existing client config if present. Otherwise it creates a temporary fake config and removes it on exit. This checks packaging, not push delivery.

```sh
(
  set -eC
  config=app/google-services.json
  if [ ! -e "$config" ] && [ ! -L "$config" ]; then
    cat > "$config" <<'JSON'
{
  "project_info": {"project_number":"100000000000","project_id":"ripcord-fixture"},
  "client": [{"client_info": {"mobilesdk_app_id":"1:100000000000:android:00112233445566778899aa",
    "android_client_info":{"package_name":"nz.ripcord"}},
    "api_key":[{"current_key":"fixture-only-no-credentials"}]}],
  "configuration_version":"1"
}
JSON
    trap 'rm -f "$config"' EXIT
  fi
  ./gradlew :app:assembleDebug -PenableFcm=true
)
```
