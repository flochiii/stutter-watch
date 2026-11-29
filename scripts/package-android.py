"""Verify signed Android installers built from the published main commit."""
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]


def command(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True, encoding="utf-8").strip()


def main():
    assert command("git", "branch", "--show-current") == "main", "Package from main"
    assert not command("git", "status", "--porcelain", "--untracked-files=no"), "Commit source changes before packaging"
    commit = command("git", "rev-parse", "HEAD")
    assert commit == command("git", "rev-parse", "origin/main"), "Publish source before packaging"
    sdk = Path(os.environ.get("ANDROID_HOME") or os.environ["ANDROID_SDK_ROOT"])
    tools = sdk / "build-tools/36.0.0"
    suffix = ".bat" if os.name == "nt" else ""
    executable = ".exe" if os.name == "nt" else ""
    version = re.search(r'versionName = "([^"]+)"', (ROOT / "android/app/build.gradle.kts").read_text()).group(1)
    destination = ROOT / "target/android-release" / version
    destination.mkdir(parents=True, exist_ok=True)
    files = []
    certificate = None
    for flavor, abis in [("universal", "armeabi-v7a,arm64-v8a"), ("arm64", "arm64-v8a")]:
        source = ROOT / f"android/app/build/outputs/apk/{flavor}/release/app-{flavor}-release.apk"
        subprocess.run([sys.executable, str(ROOT / "scripts/check-android-apk.py"), str(source), "--abis", abis], check=True)
        manifest = command(str(tools / f"aapt2{executable}"), "dump", "badging", str(source))
        assert "application-debuggable" not in manifest, "Refusing a debuggable release"
        assert "name='io.github.flochiii.stutterwatch'" in manifest and f"versionName='{version}'" in manifest
        signature = command(str(tools / f"apksigner{suffix}"), "verify", "--verbose", "--print-certs", str(source))
        digest = re.search(r"Signer #1 certificate SHA-256 digest: ([0-9a-f]+)", signature).group(1)
        assert certificate is None or digest == certificate, "Installers have different signing certificates"
        certificate = digest
        output = destination / f"stutter-watch-android-v{version}-{flavor}.apk"
        shutil.copy2(source, output)
        files.append({"name": output.name, "bytes": output.stat().st_size, "sha256": hashlib.sha256(output.read_bytes()).hexdigest(), "abis": abis.split(",")})
    metadata = destination / "BUILD.json"
    metadata.write_text(json.dumps({"version": version, "source": f"https://github.com/flochiii/stutter-watch/commit/{commit}", "commit": commit, "signing_certificate_sha256": certificate, "rust": command("rustc", "--version"), "files": files}, indent=2) + "\n", encoding="utf-8")
    sums = [f"{row['sha256']}  {row['name']}" for row in files]
    sums.append(f"{hashlib.sha256(metadata.read_bytes()).hexdigest()}  BUILD.json")
    (destination / "SHA256SUMS").write_text("\n".join(sums) + "\n", encoding="utf-8")
    print(json.dumps({"directory": str(destination), "certificate_sha256": certificate, "files": files}, indent=2))


if __name__ == "__main__":
    main()
