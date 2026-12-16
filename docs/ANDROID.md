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

Standard mode does not expose the same system CPU, active-app FPS, frame timing, or GPU readings as Shizuku/Root. Provider access varies by Android version, vendor, driver, helper availability, and permissions; unavailable values remain unavailable rather than being estimated from unrelated device-wide counters.

FPS measures frames produced by the active app, rather than the display refresh rate. Availability depends on Android, the driver and the selected access provider. A static app can legitimately produce very few frames. Missed frame deadlines are recorded separately from long frame delays.

Start recording explicitly. While recording, you can mark a stutter inside the app (**Mark stutter**), from the persistent recording notification (**Mark stutter**, **Pause**, **Stop**), or via the **Quick Settings tile**. Eco mode pauses expensive sources after the screen has been off for 30 seconds. Full mode keeps selected sources active while Android permits. Background restrictions and manufacturer autostart settings can affect both modes.

The app uses no account and does not upload recordings. Detailed system traces can contain app and process names. Root is optional; Stutter Watch does not root or modify a phone.

Detailed recordings are saved in bounded segments, compressed without losing measurements and analyzed on the phone. Incidents lists the recorded frames, late frames and longest frame. Analysis waits when free memory is low; recording continues. FrameTimeline measurements require Android 12 or newer and may be absent when no app is producing frames. Mark protects the available 30 seconds before and 10 seconds after the event. Interrupted captures remain available and are labeled incomplete.

The history limit covers ordinary measurements and detailed recordings together. Protected incidents are kept separately. Recording stops writing detailed traces when free storage is low.

## Build

Install JDK 21, Rust 1.97.1, Python 3.11+, Android SDK 37 and NDK 28.2.13676358. Set `ANDROID_HOME` to the SDK directory.

```sh
android/gradlew -p android --project-prop=android.overridePathCheck=true --dependency-verification=strict :app:testUniversalDebugUnitTest :app:assembleUniversalDebug :app:assembleArm64Debug
```

Gradle dependency versions and artifact SHA-256 values are locked in the repository. Use strict dependency verification for local builds as CI does.

Universal includes ARM32 and ARM64. ARM64 is a smaller download with the same features. Debug builds use a separate application ID and are not release installers.

On Windows, use an ASCII build path or a directory junction if AIDL cannot read a path containing non-ASCII characters.

Shizuku 13.6.0 has an [upstream UserService startup issue on some HyperOS/MediaTek devices](https://github.com/RikkaApps/Shizuku/issues/1198). Official Shizuku 13.5.4 works on the affected device tested with Stutter Watch. Replacing Shizuku requires granting its permissions again. Standard recording remains available when the helper cannot start.

In-app updates are verified against the detached Minisign signature for the release checksum manifest before the APK is downloaded. A missing or invalid signature stops the update. Android APKs keep the existing distribution signing certificate so an upgrade installs over the existing app; do not install a differently signed build over a release installation.

## Signed installers

The Android workflow can build unsigned universal and ARM64 Release APKs from a clean `main` commit. Dispatch it on `main` with `release_candidate=true`; ordinary pushes run only the regular Android checks. Each APK embeds its source commit, source ref, dirty flag, package ID, version, and versionCode at build time. CI checks both ABI layouts and 16 KiB native alignment, then attaches GitHub provenance attestations to the APKs, build metadata, and SHA256 manifest. The Android signing key and passwords are never sent to Actions.

```sh
gh run download <run-id> --name android-release-unsigned --dir target/android-release-unsigned
python scripts/package-android.py sign --input-dir target/android-release-unsigned --output-dir target/android-release/<version>
```

Run the signing command in a clean checkout of the same published `main` commit that produced the CI artifact. It requires GitHub CLI and the Android SDK build-tools. Before signing, it verifies the attestation signer workflow, `main` source ref and commit, embedded build identity, exact artifact contents, APK hashes, package version, ABIs, notices, analyzer hashes, and page alignment. It checks the local keystore certificate against the SHA-256 certificate used by v0.6.21, then signs the downloaded APK bytes and checks the resulting signatures and APKs again. It refuses dirty or untracked source and a different signing key.

Set `ANDROID_SIGNING_STORE`, `ANDROID_SIGNING_PASSWORD`, and `ANDROID_SIGNING_ALIAS` in the local signing environment. `ANDROID_SIGNING_KEY_PASSWORD` is optional when it matches the store password. Keep the same key for future updates; never commit the key or passwords. The output `BUILD.json` records the source commit, unsigned CI artifact hashes, local signing certificate, and final signed APK hashes. These locally signed APKs are not wholly produced by a hosted runner. Unsigned CI APKs are validation artifacts and cannot update the distributed app.

Stutter Watch is licensed under the **GNU General Public License v3.0** (`GPL-3.0-only`); see [LICENSE](../LICENSE) and [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md).
