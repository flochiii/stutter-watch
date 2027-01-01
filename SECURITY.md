# Security policy

## Supported versions

| Version | Supported |
| --- | --- |
| `0.8.x` (latest release) | Yes |
| `< 0.8.0` | No |

Security fixes ship on `main` and in the latest `0.8.x` release across Windows, Linux, and Android.

## Report a vulnerability privately

Use [GitHub private vulnerability reporting](https://github.com/flochiii/stutter-watch/security/advisories/new). Include the affected version or commit, reproduction steps, impact, and a minimal proof of concept. Do not publish exploit details or sensitive recordings in a public issue.

If the private form is unavailable, open a public issue asking the maintainer for a private contact without including vulnerability details.

## Release verification and storage security

- **Offline release signing:** Every release publishes `SHA256SUMS.txt` signed offline with Minisign (Ed25519) in `SHA256SUMS.txt.minisig`. The built-in updater verifies the signature fail-closed before verifying package hashes.
- **Build provenance:** Release artifacts include GitHub/Sigstore attestation bundles in `PROVENANCE.jsonl`.
- **Encrypted local storage:** Capture files (`.swlog`, `SWLOG2`) use chunked `zstd` compression and `ChaCha20-Poly1305` authenticated encryption with OS-backed key storage (Windows DPAPI, Android Keystore, Linux Secret Service with `0600` key-file fallback when no keyring daemon is reachable).

## Diagnostic privacy

Window titles are disabled by default (`privacy.window_titles = false`), but process names, PIDs, timing, hardware details, and driver names can still be sensitive. There is no automatic upload. Review files before sharing them. See [Data and privacy](docs/DATA_AND_PRIVACY.md).
