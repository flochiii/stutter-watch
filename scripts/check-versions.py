"""Check source versions and references to the currently published release."""
import json
from pathlib import Path
import re
import sys
import subprocess

ROOT = Path(__file__).resolve().parents[1]
PACKAGES = ("Cargo.toml", "crates/core-model/Cargo.toml", "crates/core-storage/Cargo.toml", "android/native/Cargo.toml")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def semver(value):
    require(isinstance(value, str) and re.fullmatch(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)", value), f"Invalid release version: {value!r}")
    return tuple(map(int, value.split(".")))


def check_versions(root=ROOT):
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version", "1"],
        cwd=root, text=True, encoding="utf-8"))
    manifests = {Path(package["manifest_path"]).resolve(): package for package in metadata["packages"]}
    packages = [manifests[(root / path).resolve()] for path in PACKAGES]
    version = packages[0]["version"]
    source_version = semver(version)
    for path, package in zip(PACKAGES, packages):
        require(package["version"] == version, f"{path}: version differs from root Cargo.toml ({version})")
        require(package.get("license") == "GPL-3.0-only", f"{path}: license must be GPL-3.0-only")
    gradle = (root / "android/app/build.gradle.kts").read_text("utf-8")
    names = re.findall(r'\bversionName\s*=\s*"([^"]+)"', gradle)
    codes = re.findall(r"\bversionCode\s*=\s*([0-9]+)\b", gradle)
    require(names == [version], "Android versionName differs from root Cargo.toml")
    require(len(codes) == 1, "Android must declare one versionCode")
    code = int(codes[0])
    # Version 0.6.21 was distributed with code 20. Never reset that history.
    require(code >= 20 and (source_version <= (0, 6, 21) or code > 20), "Android versionCode must exceed distributed code 20 for a newer source version")
    site = (root / "website/index.html").read_text("utf-8")
    published = re.findall(r'"softwareVersion"\s*:\s*"([^"]+)"', site)
    require(len(published) == 1, "Website must identify one published release")
    require(semver(published[0]) <= source_version, "Website advertises a release newer than the source")
    links = set(re.findall(r"/releases/download/v([0-9]+\.[0-9]+\.[0-9]+)/", site))
    require(links == {published[0]}, "Website download links disagree with its published release")
    readme = (root / "README.md").read_text("utf-8")
    badges = re.findall(r"badge/Release-v([0-9]+\.[0-9]+\.[0-9]+)-", readme)
    dynamic_badges = re.findall(r"img\.shields\.io/github/v/release/flochiii/stutter-watch\?color=", readme)
    require((badges == published and not dynamic_badges) or
            (not badges and len(dynamic_badges) == 1),
            "README must show either the published release badge or one dynamic latest-release badge")
    require((root / f"docs/releases/v{version}.md").is_file(), f"Release notes for source version {version} are missing")
    return {"version": version, "android_version_code": code, "published_version": published[0], "packages_checked": len(PACKAGES)}


if __name__ == "__main__":
    try:
        print(json.dumps(check_versions(), sort_keys=True))
    except (OSError, KeyError, ValueError, subprocess.CalledProcessError) as error:
        print(f"Version validation failed: {error}", file=sys.stderr)
        sys.exit(2)
