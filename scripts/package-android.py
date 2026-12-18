"""Stage attested unsigned Android CI APKs and sign those exact artifacts locally."""
import argparse
import base64
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import zipfile

import checksums

ROOT = Path(__file__).resolve().parents[1]
REPOSITORY = "flochiii/stutter-watch"
SIGNER_WORKFLOW = "flochiii/stutter-watch/.github/workflows/android.yml"
PACKAGE_ID = "io.github.flochiii.stutterwatch"
HISTORIC_CERTIFICATE_SHA256 = "0570056021c75f4dbe9f4137c2b8d509b2ef46141db52911ae95584a49071687"
MAX_DISTRIBUTED_VERSION_CODE = 20
FLAVORS = {
    "universal": "armeabi-v7a,arm64-v8a",
    "arm64": "arm64-v8a",
}


def command(*args, cwd=ROOT, env=None):
    result = subprocess.run(args, cwd=cwd, env=env, text=True, encoding="utf-8", capture_output=True)
    if result.returncode:
        raise RuntimeError(f"Command failed: {Path(args[0]).name}; details were suppressed")
    return result.stdout.strip()


def repository_identity(require_published_main):
    branch = command("git", "branch", "--show-current")
    commit = command("git", "rev-parse", "HEAD")
    dirty = command("git", "status", "--porcelain", "--untracked-files=all")
    if branch != "main":
        raise RuntimeError("Android packaging requires the main branch")
    if dirty:
        raise RuntimeError("Android packaging refuses tracked, staged, or untracked changes")
    if require_published_main and commit != command("git", "rev-parse", "origin/main"):
        raise RuntimeError("Android packaging requires the published origin/main commit")
    return commit


def source_identity_from_apk(path):
    try:
        with zipfile.ZipFile(path) as apk:
            value = json.loads(apk.read("assets/BUILD.json"))
    except (OSError, KeyError, zipfile.BadZipFile, json.JSONDecodeError) as error:
        raise RuntimeError(f"APK has no valid embedded assets/BUILD.json: {path.name}") from error
    required = {
        "schema_version": 1,
        "application_id": PACKAGE_ID,
        "source_dirty": False,
    }
    for key, expected in required.items():
        if value.get(key) != expected:
            raise RuntimeError(f"APK build identity has an invalid {key}: {path.name}")
    if not re.fullmatch(r"[0-9a-f]{40}", value.get("source_commit", "")):
        raise RuntimeError(f"APK build identity has an invalid source commit: {path.name}")
    if value.get("source_ref") != "refs/heads/main":
        raise RuntimeError(f"APK was not built from refs/heads/main: {path.name}")
    if not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", value.get("version_name", "")):
        raise RuntimeError(f"APK build identity has an invalid version: {path.name}")
    if not isinstance(value.get("version_code"), int) or value["version_code"] <= 0:
        raise RuntimeError(f"APK build identity has an invalid versionCode: {path.name}")
    return value


def versions_from_source():
    output = command(sys.executable, str(ROOT / "scripts/check-versions.py"))
    result = json.loads(output)
    gradle = (ROOT / "android/app/build.gradle.kts").read_text("utf-8")
    name = re.findall(r'\bversionName\s*=\s*"([^"]+)"', gradle)
    code = re.findall(r"\bversionCode\s*=\s*([0-9]+)\b", gradle)
    if name != [result["version"]] or len(code) != 1:
        raise RuntimeError("Android Gradle version does not agree with checked Cargo versions")
    return result["version"], int(code[0]), result["published_version"]


def require_new_release_version(version, version_code, published_version):
    current = tuple(int(part) for part in version.split("."))
    published = tuple(int(part) for part in published_version.split("."))
    if current < published:
        raise RuntimeError("Android release source version must not be older than the published website version")
    if version_code <= MAX_DISTRIBUTED_VERSION_CODE:
        raise RuntimeError("Android release versionCode must exceed all currently distributed APKs")


def android_tools():
    sdk = Path(os.environ.get("ANDROID_HOME") or os.environ.get("ANDROID_SDK_ROOT", ""))
    if not sdk.is_dir():
        raise RuntimeError("Set ANDROID_HOME or ANDROID_SDK_ROOT to the Android SDK")
    tools = sdk / "build-tools/36.0.0"
    suffix = ".bat" if os.name == "nt" else ""
    executable = ".exe" if os.name == "nt" else ""
    return tools / f"aapt2{executable}", tools / f"apksigner{suffix}", tools / f"zipalign{suffix}"


def verify_layout(path, flavor, version, version_code, expected_commit=None):
    abis = FLAVORS[flavor]
    command(sys.executable, str(ROOT / "scripts/check-android-apk.py"), str(path), "--abis", abis)
    identity = source_identity_from_apk(path)
    if identity["version_name"] != version or identity["version_code"] != version_code:
        raise RuntimeError(f"APK version identity does not match the checkout: {path.name}")
    if expected_commit is not None and identity["source_commit"] != expected_commit:
        raise RuntimeError(f"APK source commit does not match this checkout: {path.name}")

    aapt2, _, _ = android_tools()
    badging = command(str(aapt2), "dump", "badging", str(path))
    if "application-debuggable" in badging:
        raise RuntimeError(f"Refusing a debuggable Android release APK: {path.name}")
    package = re.search(r"package: name='([^']+)' versionCode='([^']+)' versionName='([^']+)'", badging)
    if not package or package.groups() != (PACKAGE_ID, str(version_code), version):
        raise RuntimeError(f"APK package identity does not match the build metadata: {path.name}")
    return identity


def assert_unsigned(path):
    _, apksigner, _ = android_tools()
    result = subprocess.run(
        [str(apksigner), "verify", "--verbose", "--print-certs", str(path)],
        text=True,
        encoding="utf-8",
        capture_output=True,
    )
    if result.returncode == 0:
        raise RuntimeError(f"Expected an unsigned CI APK: {path.name}")


def require_empty_output(path):
    if path.exists() and (not path.is_dir() or any(path.iterdir())):
        raise RuntimeError(f"Output directory must be absent or empty: {path}")
    path.mkdir(parents=True, exist_ok=True)


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def prepare_ci(output_dir):
    if os.environ.get("GITHUB_REF") != "refs/heads/main":
        raise RuntimeError("CI APK artifacts may be prepared only by the main-branch workflow")
    commit = repository_identity(require_published_main=False)
    expected_ci_sha = os.environ.get("GITHUB_SHA")
    if not expected_ci_sha or expected_ci_sha != commit:
        raise RuntimeError("GitHub Actions source identity does not match checked-out HEAD")
    version, version_code, published_version = versions_from_source()
    require_new_release_version(version, version_code, published_version)
    require_empty_output(output_dir)

    files = []
    embedded = None
    for flavor, abi_list in FLAVORS.items():
        source = ROOT / f"android/app/build/outputs/apk/{flavor}/release/app-{flavor}-release-unsigned.apk"
        if not source.is_file() or source.is_symlink():
            raise RuntimeError(f"Release APK is missing or is a link: {source}")
        identity = verify_layout(source, flavor, version, version_code, commit)
        if embedded is not None and identity != embedded:
            raise RuntimeError("Android ABI builds have different embedded source identities")
        embedded = identity
        assert_unsigned(source)
        name = f"stutter-watch-android-v{version}-{flavor}-unsigned.apk"
        destination = output_dir / name
        shutil.copyfile(source, destination)
        files.append({
            "name": name,
            "flavor": flavor,
            "abis": abi_list.split(","),
            "bytes": destination.stat().st_size,
            "sha256": checksums.sha256_file(destination),
        })

    build = {
        **embedded,
        "files": files,
        "provenance": {
            "repository": REPOSITORY,
            "workflow": ".github/workflows/android.yml",
            "artifact_kind": "unsigned_release_apks",
        },
    }
    write_json(output_dir / "BUILD.json", build)
    checksums.update(output_dir)
    return build


def verify_checksum_manifest(directory, expected_names):
    path = directory / "SHA256SUMS.txt"
    if not path.is_file() or path.is_symlink():
        raise RuntimeError("CI artifact checksum manifest is missing")
    entries = {}
    for line in path.read_text("ascii").splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  ([A-Za-z0-9._-]+)", line)
        if not match or match.group(2) in entries:
            raise RuntimeError("CI checksum manifest has an invalid or duplicate entry")
        entries[match.group(2)] = match.group(1)
    if set(entries) != set(expected_names):
        raise RuntimeError("CI checksum manifest does not cover exactly the expected files")
    for name, expected in entries.items():
        file = directory / name
        if not file.is_file() or file.is_symlink() or checksums.sha256_file(file) != expected:
            raise RuntimeError(f"CI artifact checksum mismatch: {name}")
    return entries


def verify_ci_bundle(input_dir, version, version_code, expected_commit):
    apk_names = {
        flavor: f"stutter-watch-android-v{version}-{flavor}-unsigned.apk"
        for flavor in FLAVORS
    }
    expected_names = set(apk_names.values()) | {"BUILD.json"}
    actual = {path.name for path in input_dir.iterdir() if path.is_file()}
    if actual != expected_names | {"SHA256SUMS.txt"} or any(path.is_dir() or path.is_symlink() for path in input_dir.iterdir()):
        raise RuntimeError("Input must be the complete, unmodified android-release-unsigned CI artifact")
    hashes = verify_checksum_manifest(input_dir, expected_names)
    build_path = input_dir / "BUILD.json"
    try:
        build = json.loads(build_path.read_text("utf-8"))
    except (OSError, json.JSONDecodeError) as error:
        raise RuntimeError("CI BUILD.json is invalid") from error
    if (build.get("schema_version") != 1 or build.get("application_id") != PACKAGE_ID
            or build.get("source_commit") != expected_commit or build.get("source_ref") != "refs/heads/main"
            or build.get("source_dirty") is not False or build.get("version_name") != version
            or build.get("version_code") != version_code):
        raise RuntimeError("CI BUILD.json does not identify this clean main checkout")
    listed = {item.get("name"): item for item in build.get("files", []) if isinstance(item, dict)}
    if set(listed) != set(apk_names.values()):
        raise RuntimeError("CI BUILD.json does not list exactly the two Android APKs")

    identities = {}
    for flavor, name in apk_names.items():
        path = input_dir / name
        identity = verify_layout(path, flavor, version, version_code, expected_commit)
        assert_unsigned(path)
        if identity != {key: build[key] for key in identity}:
            raise RuntimeError(f"Embedded APK identity does not agree with CI BUILD.json: {name}")
        item = listed[name]
        if item.get("sha256") != hashes[name] or item.get("sha256") != checksums.sha256_file(path):
            raise RuntimeError(f"CI metadata hash does not match APK bytes: {name}")
        identities[flavor] = identity
    if identities["universal"] != identities["arm64"]:
        raise RuntimeError("Android ABI APKs do not share one source identity")
    if build.get("provenance", {}).get("repository") != REPOSITORY or build.get("provenance", {}).get("workflow") != ".github/workflows/android.yml":
        raise RuntimeError("CI BUILD.json does not identify the Android release workflow")
    return build, apk_names, hashes


def verify_github_attestation(path, commit):
    args = [
        "gh", "attestation", "verify", str(path),
        "--repo", REPOSITORY,
        "--signer-workflow", SIGNER_WORKFLOW,
        "--source-ref", "refs/heads/main",
        "--source-digest", f"sha1:{commit}",
    ]
    result = subprocess.run(args, cwd=ROOT, text=True, encoding="utf-8", capture_output=True)
    if result.returncode:
        raise RuntimeError(f"GitHub attestation verification failed for {path.name}; no APK was signed")


def signing_certificate_from_keystore(store, alias):
    password = os.environ.get("ANDROID_SIGNING_PASSWORD")
    if not password:
        raise RuntimeError("ANDROID_SIGNING_PASSWORD must be set in the local signing environment")
    result = subprocess.run(
        ["keytool", "-exportcert", "-rfc", "-alias", alias, "-keystore", str(store),
         "-storepass:env", "ANDROID_SIGNING_PASSWORD"],
        text=True,
        encoding="utf-8",
        capture_output=True,
        env=os.environ.copy(),
    )
    if result.returncode:
        raise RuntimeError("Could not read the certificate from the configured Android keystore")
    match = re.search(r"-----BEGIN CERTIFICATE-----\s*(.*?)\s*-----END CERTIFICATE-----", result.stdout, re.S)
    if not match:
        raise RuntimeError("Android keystore did not return an X.509 certificate")
    der = base64.b64decode("".join(match.group(1).split()), validate=True)
    digest = hashlib.sha256(der).hexdigest()
    if digest != HISTORIC_CERTIFICATE_SHA256:
        raise RuntimeError("Configured Android keystore does not match the certificate used by v0.6.21")
    return digest


def certificate_from_apk(apk):
    _, apksigner, _ = android_tools()
    output = command(str(apksigner), "verify", "--verbose", "--print-certs", str(apk))
    match = re.search(r"Signer #1 certificate SHA-256 digest: ([0-9a-fA-F]{64})", output)
    if not match:
        raise RuntimeError(f"APK signature certificate is unavailable: {apk.name}")
    return match.group(1).lower()


def sign(input_dir, output_dir):
    commit = repository_identity(require_published_main=True)
    version, version_code, published_version = versions_from_source()
    require_new_release_version(version, version_code, published_version)
    if os.environ.get("ANDROID_SIGNING_STORE") is None:
        raise RuntimeError("Set ANDROID_SIGNING_STORE to the existing local Android keystore")
    store = Path(os.environ["ANDROID_SIGNING_STORE"])
    alias = os.environ.get("ANDROID_SIGNING_ALIAS") or "stutter-watch"
    if not store.is_file():
        raise RuntimeError("Configured Android signing keystore does not exist")
    build, apk_names, ci_hashes = verify_ci_bundle(input_dir, version, version_code, commit)

    # Authenticate every downloaded CI file before touching the local signing key.
    for name in sorted(set(apk_names.values()) | {"BUILD.json", "SHA256SUMS.txt"}):
        verify_github_attestation(input_dir / name, commit)
    keystore_certificate = signing_certificate_from_keystore(store, alias)
    require_empty_output(output_dir)
    _, apksigner, _ = android_tools()
    key_password_env = "ANDROID_SIGNING_KEY_PASSWORD" if os.environ.get("ANDROID_SIGNING_KEY_PASSWORD") else "ANDROID_SIGNING_PASSWORD"
    signed_files = []
    for flavor, unsigned_name in apk_names.items():
        source = input_dir / unsigned_name
        name = f"stutter-watch-android-v{version}-{flavor}.apk"
        destination = output_dir / name
        command(
            str(apksigner), "sign", "--ks", str(store), "--ks-key-alias", alias,
            "--ks-pass", "env:ANDROID_SIGNING_PASSWORD",
            "--key-pass", f"env:{key_password_env}",
            "--out", str(destination), str(source),
        )
        if certificate_from_apk(destination) != keystore_certificate:
            raise RuntimeError(f"Locally signed APK has the wrong distribution certificate: {name}")
        verify_layout(destination, flavor, version, version_code, commit)
        signed_files.append({
            "name": name,
            "flavor": flavor,
            "abis": FLAVORS[flavor].split(","),
            "unsigned_sha256": ci_hashes[unsigned_name],
            "signed_sha256": checksums.sha256_file(destination),
            "bytes": destination.stat().st_size,
        })

    metadata = {
        "schema_version": 1,
        "application_id": PACKAGE_ID,
        "version_name": version,
        "version_code": version_code,
        "source_commit": commit,
        "source_ref": "refs/heads/main",
        "source_dirty": False,
        "ci_artifact": "android-release-unsigned",
        "ci_source_identity": build,
        "ci_attestation": {
            "verified_by": "gh attestation verify",
            "repository": REPOSITORY,
            "signer_workflow": SIGNER_WORKFLOW,
            "source_ref": "refs/heads/main",
            "source_commit": commit,
        },
        "signing": {
            "performed_locally_after_ci": True,
            "certificate_sha256": keystore_certificate,
        },
        "files": signed_files,
    }
    write_json(output_dir / "BUILD.json", metadata)
    checksums.update(output_dir)
    print(json.dumps({"directory": str(output_dir), "certificate_sha256": keystore_certificate, "files": signed_files}, indent=2))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    subparsers = parser.add_subparsers(dest="operation", required=True)
    prepare = subparsers.add_parser("prepare-ci", help="validate and stage unsigned release APKs in CI")
    prepare.add_argument("--output-dir", type=Path, required=True)
    signing = subparsers.add_parser("sign", help="verify an attested CI artifact and sign it locally")
    signing.add_argument("--input-dir", type=Path, required=True)
    signing.add_argument("--output-dir", type=Path, required=True)
    args = parser.parse_args()
    try:
        if args.operation == "prepare-ci":
            build = prepare_ci(args.output_dir.resolve())
            print(json.dumps({"directory": str(args.output_dir.resolve()), "source_commit": build["source_commit"], "files": build["files"]}, indent=2))
        else:
            sign(args.input_dir.resolve(), args.output_dir.resolve())
    except (OSError, RuntimeError, ValueError, subprocess.SubprocessError) as error:
        print(f"Android packaging failed: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
