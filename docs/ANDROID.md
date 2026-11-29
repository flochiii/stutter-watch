# Android

[README](../README.md) · [Data and privacy](DATA_AND_PRIVACY.md) · [License](../LICENSE)

Stutter Watch for Android 10 and newer records locally, restores chart history, and keeps marked incidents protected from ordinary history rotation.

<p>
  <img src="images/android-monitor.png" width="260" alt="Android monitor charts">
  <img src="images/android-data.png" width="260" alt="Android data access and sources">
  <img src="images/android-incidents.png" width="260" alt="Android incident detail charts">
</p>

| Access | Measurements |
| --- | --- |
| Standard | System memory, battery, thermal status and accessible clock readings |
| Shizuku or Root | System CPU, active app FPS, frame timing and supported GPU sensors |

FPS measures frames produced by the active app, rather than the display refresh rate. Availability depends on Android, the driver and the selected access provider. A static app can legitimately produce very few frames. Missed frame deadlines are recorded separately from long frame delays.

Start recording explicitly. While recording, you can mark a stutter inside the app (**Mark stutter**), from the persistent recording notification (**Mark stutter**, **Pause**, **Stop**), or via the **Quick Settings tile**. Eco mode pauses expensive sources after the screen has been off for 30 seconds. Full mode keeps selected sources active while Android permits. Background restrictions and manufacturer autostart settings can affect both modes.

The app uses no account and does not upload recordings. Detailed system traces can contain app and process names. Root is optional; Stutter Watch does not root or modify a phone.

Detailed recordings are saved in bounded segments, compressed without losing measurements and analyzed on the phone. Incidents lists the recorded frames, late frames and longest frame. Analysis waits when free memory is low; recording continues. FrameTimeline measurements require Android 12 or newer and may be absent when no app is producing frames. Mark protects the available 30 seconds before and 10 seconds after the event. Interrupted captures remain available and are labeled incomplete.

The history limit covers ordinary measurements and detailed recordings together. Protected incidents are kept separately. Recording stops writing detailed traces when free storage is low.

## Build

Install JDK 21, Rust 1.97.1, Python 3.11+, Android SDK 37 and NDK 28.2.13676358. Set `ANDROID_HOME` to the SDK directory.

```sh
android/gradlew -p android :app:testUniversalDebugUnitTest :app:assembleUniversalDebug :app:assembleArm64Debug
```

Universal includes ARM32 and ARM64. ARM64 is a smaller download with the same features. Debug builds use a separate application ID and are not release installers.

On Windows, use an ASCII build path or a directory junction if AIDL cannot read a path containing non-ASCII characters.

Shizuku 13.6.0 has an [upstream UserService startup issue on some HyperOS/MediaTek devices](https://github.com/RikkaApps/Shizuku/issues/1198). Official Shizuku 13.5.4 works on the affected device tested with Stutter Watch. Replacing Shizuku requires granting its permissions again. Standard recording remains available when the helper cannot start.

## Signed installers

For release builds, set `ANDROID_SIGNING_STORE`, `ANDROID_SIGNING_PASSWORD`, and `ANDROID_SIGNING_ALIAS` to a private signing key. `ANDROID_SIGNING_KEY_PASSWORD` is optional when it matches the store password. Keep the same key for future updates; never commit it or its passwords.

```sh
android/gradlew -p android :app:assembleUniversalRelease :app:assembleArm64Release
python scripts/package-android.py
```

Without signing variables, Gradle produces unsigned APKs. The packaging command requires signed, non-debuggable installers from a clean, published `main` commit. It verifies both architectures, native page alignment, bundled notices, analyzer hashes and the shared signing certificate, then writes APKs, source metadata and `SHA256SUMS.txt` to `target/android-release`.

Stutter Watch is licensed under the **GNU General Public License v3.0** (`GPL-3.0-only`); see [LICENSE](../LICENSE) and [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md).
