"""Validate source identity for tagged releases and explicitly marked candidates."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys

PINNED_RELEASE_SIGNING_PUBLIC_KEY = "RWSvZ5NQYEO85tMh+CMU8dexpMQCiDxWm9Wcb2dSbNKzxU6GT6ovZ7h3"

root=Path(__file__).resolve().parents[1]
versions=json.loads(subprocess.check_output([sys.executable,str(root/"scripts/check-versions.py")],cwd=root,text=True))
metadata=json.loads(subprocess.check_output(["cargo","metadata","--locked","--no-deps","--format-version","1"],cwd=root))
pkg=next(p for p in metadata["packages"] if p["name"]=="stutter-watch")
android_pkg=next(p for p in metadata["packages"] if p["name"]=="stutter-watch-android")
version=pkg["version"]
if version != versions["version"]:
    raise RuntimeError("Cargo metadata disagrees with source version validation")
if pkg.get("license")!="GPL-3.0-only" or android_pkg.get("license")!="GPL-3.0-only":
    raise RuntimeError("Cargo package licenses must be GPL-3.0-only")
license_text=(root/"LICENSE").read_text("utf-8")
if "GNU GENERAL PUBLIC LICENSE" not in license_text or "Version 3, 29 June 2007" not in license_text:
    raise RuntimeError("LICENSE must contain GNU General Public License v3.0")
candidate=os.environ.get("CANDIDATE", "false")=="true"
if os.environ.get("GITHUB_EVENT_NAME")=="push" and os.environ.get("GITHUB_REF_NAME")!="v"+version:
    raise RuntimeError("Tag must match the Cargo package version")
if not candidate:
    subprocess.run(["git","merge-base","--is-ancestor","HEAD","origin/main"],cwd=root,check=True)
    published=tuple(int(part) for part in versions["published_version"].split("."))
    source=tuple(int(part) for part in version.split("."))
    if source<=published:
        raise RuntimeError("A tagged release must be newer than the published website version")
if not (root/f"docs/releases/v{version}.md").is_file():
    raise RuntimeError("Release notes are missing")
updater_text=(root/"src/update_manifest.rs").read_text("utf-8")
key_match=re.search(r'pub\s+const\s+RELEASE_SIGNING_PUBLIC_KEY\s*:\s*&str\s*=\s*"([^"]+)"',updater_text)
if not key_match:
    raise RuntimeError("RELEASE_SIGNING_PUBLIC_KEY not found in src/update_manifest.rs")
if key_match.group(1)!=PINNED_RELEASE_SIGNING_PUBLIC_KEY:
    raise RuntimeError("RELEASE_SIGNING_PUBLIC_KEY differs from the reviewed publisher key")
print(json.dumps({"version":version,"candidate":candidate,"commit":subprocess.check_output(["git","rev-parse","HEAD"],cwd=root,text=True).strip()}))
