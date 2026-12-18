# Release process

Release builds come from committed, published `main` source. Keep the **GNU GPL v3.0 only** license and third-party notices. Do not publish configurations, recordings, logs, credentials, local verification files, or private helper scripts.

## Prepare a release candidate

1. Set the product version to `0.7.0` across Windows, Linux, and Android: update all four Cargo workspace packages, Android `versionName`, lockfile, platform install guides, and release notes. Android `versionCode` is a separate monotonically increasing integer; it is `21` for this release because `20` was already distributed. It does not change the displayed app version. The website and README resolve to the latest published release and will advance when `0.7.0` is published. `python scripts/check-versions.py` checks source consistency.
2. Run the native checks on Windows and Linux: `cargo fmt --all -- --check`, `cargo clippy --locked -p stutter-watch -p core-model -p core-storage --all-targets -- -D warnings`, and `cargo test --locked -p stutter-watch -p core-model -p core-storage --all-targets`. `cargo-deny` checks Cargo advisories, bans, sources, and the reviewed license policy. OSV scans both `Cargo.lock` and the Android Gradle lockfile on dependency changes and weekly. Five upstream advisories currently report unmaintained Rust crates with no fixed release; their explicit exceptions are in `osv-scanner.toml`, expire 2027-03-16, and require review before expiry. These exceptions do not cover vulnerable package versions. Android JNI is built by Gradle for its explicit ABI targets; keep it out of desktop Rust test selection.
3. Require Windows x64/ARM64 CI, Linux x64/ARM64 CI, Android JVM/lint/build, and Android API 29 / 4 KiB plus API 35 / 16 KiB lifecycle checks to pass. This project has no external tester group; use the automated checks plus the maintainer's upgrade, rollback, and data-preservation smoke checks as the release acceptance process. Mark physical Root and Shizuku behavior as unverified when those devices are unavailable; emulator results do not establish those provider paths.
4. Build the final candidates from a frozen published commit in fresh output directories. Check embedded source identity, versions, package IDs, ABIs, Android page alignment, dependency notices, upgrades, and rollback. Do not infer build provenance from metadata written after copying an old binary.
5. A 72-hour Windows/Linux soak and extended physical Android run are useful follow-up evidence, but are not release blockers for this maintainer-led process. Do not claim these checks passed unless they were actually run. Report the CI matrix, owner-run smoke results, resource measurements, and unavailable hardware checks accurately.

The desktop release workflow builds Windows and Linux packages, runs clean distro install, reinstall, removal, and AppImage checks for every Linux package matrix entry, and creates GitHub provenance attestations. Its `release-desktop` artifact contains the merged Windows and Linux files plus `SHA256SUMS.txt` for the final assembly step; it does not publish a GitHub Release. The Android workflow builds clean, unsigned Release APKs from `main` when manually dispatched with `release_candidate=true`; ordinary pushes run only the regular Android checks. Each APK embeds the commit/ref/dirty state/version at build time, CI checks package identity and ABI alignment, then attests and uploads the APKs with their build metadata and checksums. The workflow does not receive an Android signing key. Android dependency locks and artifact checksums are enforced in strict Gradle mode; OSV scans the Android lockfile synchronously, and dependency submission also sends the resolved graph to GitHub for ongoing alerts.

After the Android CI job passes on the frozen `main` commit, download its `android-release-unsigned` artifact with GitHub CLI. In a separate clean checkout of that same published commit, run `gh run download <run-id> --name android-release-unsigned --dir target/android-release-unsigned`, then `python scripts/package-android.py sign --input-dir target/android-release-unsigned --output-dir target/android-release/<version>`. The command verifies the GitHub attestation for the Android workflow and `main` source commit, checks the embedded build identity and CI hashes, verifies the configured keystore certificate against the certificate used by v0.6.21, signs the exact downloaded APK bytes locally, and verifies the resulting signatures and APK contents. Set the Android keystore variables in the local signing environment; never pass signing material through Actions or commit it. The output `BUILD.json` records the unsigned CI hashes, signed APK hashes, source commit, and local signing certificate. The signed APKs have a local signing step and must not be described as wholly produced by a hosted runner.

Windows artifacts currently have no Authenticode signature. Minisign authenticates the release checksum manifest; it does not establish a Windows publisher identity or remove SmartScreen warnings. Do not promise byte-for-byte reproducible builds unless they have been measured and demonstrated.

## Sign and stage final artifacts

1. Gather the exact Windows, Linux, and signed Android files for the candidate. Reject duplicate names, stale files, mismatched versions, or artifacts from another source commit.
2. Generate one `SHA256SUMS.txt` over those final files and verify every entry. Include dependency notices and platform-specific provenance. Record that the Android APK underwent local signing after its CI build.
3. Sign the final manifest offline on the maintainer's machine with the existing Minisign private key: `minisign -Sm SHA256SUMS.txt`. Keep the private key outside source control, GitHub Secrets, workflows, and CI runners. The updater requires the detached signature and fails closed when it is missing or invalid.
4. Prepare an actual **draft GitHub Release** with downloadable assets, release notes, checksum manifest, detached `SHA256SUMS.txt.minisig`, installation instructions, and verification details. Verify website links and upgrade/rollback from 0.6.21. Publish only after acceptance gates pass and the owner chooses publication.

The published 0.6.21 assets predate the detached Minisign manifest. For a manual upgrade from a version whose updater does not verify Minisign, obtain the release manifest and signature from the official release, verify the signature with the public key pinned in the newer application source, then verify the selected asset's SHA-256 before installing. Do not treat a matching checksum without a trusted signature or independently verified provenance as publisher authentication. Never add an unsigned update fallback to a version that enforces Minisign.

## Local package checks

On Windows, use Python 3.11+, Rust 1.97.1, MSVC Build Tools and the Windows SDK. Run `python scripts/package-windows.py --arch x64` or `--arch arm64`, then `python scripts/installer-windows.py --archive <zip>`. Exercise `scripts/smoke-windows.ps1` and `scripts/smoke-installer-windows.ps1`.

On Linux, use the Ubuntu 22.04 build dependencies in `.github/workflows/linux.yml`, then run `python3 scripts/package-linux.py --arch x64` or `--arch arm64`. The baseline is glibc 2.35. Distribution packages retain system graphics and driver libraries.

For Android, install JDK 21, Rust 1.97.1, Android SDK 37, NDK 28.2.13676358, GitHub CLI, and the Android build-tools 36.0.0. CI validates debug app and instrumentation packages and produces attested unsigned Release APKs for both distributed flavors. A final release APK must preserve the established package identity and signing certificate; never create a replacement certificate for an update. The local packaging command refuses a dirty checkout, an untracked source file, an artifact from another commit, missing or invalid provenance, mismatched checksums, or another signer certificate.

## Verify downloads

Compare each package with the matching line in `SHA256SUMS.txt` (`sha256sum -c SHA256SUMS.txt` on Linux or `Get-FileHash` in PowerShell). Verify GitHub provenance only for artifacts with an attached attestation:

```sh
gh attestation verify PACKAGE --repo flochiii/stutter-watch
```

For an archived attestation bundle, use `gh attestation verify PACKAGE --bundle BUNDLE.jsonl --repo flochiii/stutter-watch`. A checksum detects file changes only when the manifest is trusted; the Minisign signature authenticates the manifest for updater clients. Neither one signs the Windows executable for SmartScreen.
