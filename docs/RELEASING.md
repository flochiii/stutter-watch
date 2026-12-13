# Desktop releases

Maintainer changes are committed and pushed directly to `main`. Keep commits focused on real implementation progress and inspect Windows and Linux CI after each push. Never publish configuration, recordings, internal planning or verification files.

## Prepare and validate

1. Update the Cargo version, lockfile, guides and `docs/releases/vX.Y.Z.md`.
2. Run formatting, Clippy and relevant tests. Review the exact public diff and commit the changes to `main`.
3. Wait for Windows and Linux CI to pass. Windows CI checks the portable archive, installer, running update, rollback and removal. Linux CI launches native X11 and Wayland desktops and packages Debian, RPM and AppImage downloads.
4. Run **Desktop release** manually from `main`. Disable the development-candidate option for a final build; enable the 30-minute resource test when validating a new release. The workflow builds packages, collects notices, tests clean Linux distributions, and creates provenance attestations. It does not publish releases.
5. Download the artifacts and verify checksums, embedded `BUILD.json` source identity, dependency notices, test results and screenshots.
6. Sign the consolidated `SHA256SUMS.txt` manifest **offline** on the maintainer's machine using the private Minisign key (`minisign -Sm SHA256SUMS.txt`). Never place the private signing key in `.github/workflows/**`, repository files, GitHub Secrets, or CI environment variables.
7. Prepare a draft release through the maintainer account and attach the verified artifacts, `SHA256SUMS.txt`, and the detached signature `SHA256SUMS.txt.minisig`. Publish when validation and the maintainer's publication decision are complete.

A version tag alone is not a downloadable release. Use a GitHub Release with a clear title, notes, installation instructions, package files, SHA256 checksums and `SHA256SUMS.txt.minisig`. Published stable releases should be marked as the latest release. Development previews must be identified accurately.

Note: Signing `SHA256SUMS.txt` with Minisign protects the in-app updater against release manifest or asset tampering, **not** Windows SmartScreen or OS code signing. Those are separate mechanisms—in-app updates are cryptographically verified against the embedded public key, while Windows "Unknown publisher" warnings remain without an Authenticode code-signing certificate.

Important signing rules:
- Always sign in modern pre-hashed mode (`minisign -Sm SHA256SUMS.txt`). Legacy non-prehashed signatures (`minisign -l`) are rejected by the updater (`allow_legacy = false`).
- Installed versions verify updates against the public key embedded in their binary. Rotating or replacing the signing key causes existing installations to reject future updates (fail-closed) and require a manual update. Keep an offline backup of the private signing key—losing it means losing the ability to deliver automatic updates to already-installed versions.

## Build locally

Windows: Python 3.11+, Rust 1.97.1, MSVC Build Tools and Windows SDK. Run `python scripts/package-windows.py`, then `python scripts/installer-windows.py --archive <zip>`. Test with `scripts/smoke-windows.ps1` and `scripts/smoke-installer-windows.ps1`.

Linux: use the Ubuntu 22.04 build dependencies listed in `.github/workflows/linux.yml`, then `python3 scripts/package-linux.py`. The build baseline is glibc 2.35. Distribution packages retain system graphics and driver libraries.

Packaging accepts committed source and a fresh output directory. It uses an explicit public file list and records the exact source commit and binary checksum. Official downloads come from the `main` release workflow. Byte-for-byte reproducibility, code signing and automatic updates are not claimed.

## Verify downloads

Verify package checksums against the consolidated `SHA256SUMS.txt` file attached to each release (`sha256sum -c SHA256SUMS.txt` on Linux, or `Get-FileHash` in PowerShell on Windows). Official desktop artifacts also have GitHub provenance:

```sh
gh attestation verify PACKAGE --repo flochiii/stutter-watch
```

For an archived build with a downloaded attestation bundle, verify it offline with `gh attestation verify PACKAGE --bundle BUNDLE.jsonl --repo flochiii/stutter-watch`.
