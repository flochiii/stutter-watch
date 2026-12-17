"""Build a Windows portable archive (x64 or arm64) from an explicit public-file allowlist.

Requires Python 3.11+, the locked Rust toolchain, MSVC Build Tools and Windows SDK.
Run from any directory. Output defaults to target/dist; existing assets are refused.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import struct
import subprocess
import tempfile
import tomllib
import zipfile

import checksums

ROOT = Path(__file__).resolve().parents[1]
PUBLIC_REPOSITORY_URL = "https://github.com/flochiii/stutter-watch.git"
ARCH_SPECS = {
    "x64": ("x86_64-pc-windows-msvc", 0x8664, "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS"),
    "arm64": ("aarch64-pc-windows-msvc", 0xAA64, "CARGO_TARGET_AARCH64_PC_WINDOWS_MSVC_RUSTFLAGS"),
}


def default_arch():
    machine = platform.machine().lower()
    return "arm64" if machine in ("arm64", "aarch64") else "x64"


def command(*args, **kwargs):
    return subprocess.check_output(args, cwd=ROOT, text=True, **kwargs).strip()


def require_clean_source():
    status = command(
        "git", "status", "--porcelain=v1", "--untracked-files=all", "--ignored=no"
    )
    if status:
        raise RuntimeError("Commit tracked changes and remove untracked source files before packaging")


def verify_published_source(commit, version):
    event = os.environ.get("GITHUB_EVENT_NAME")
    ref = os.environ.get("GITHUB_REF")
    github_sha = os.environ.get("GITHUB_SHA")
    if github_sha and github_sha != commit:
        raise RuntimeError("Checked-out commit does not match the GitHub Actions event commit")

    # Pull request artifacts are built only for CI smoke checks; they are never
    # release inputs. Record their real ref while still verifying the checkout SHA.
    if event == "pull_request":
        if not ref or not re.fullmatch(r"refs/pull/[0-9]+/merge", ref):
            raise RuntimeError("Pull request packaging requires the Actions merge ref")
        return ref

    if event == "workflow_dispatch":
        if not ref or not re.fullmatch(r"refs/(heads|tags)/[^/]+", ref):
            raise RuntimeError("Manual packaging requires a branch or tag ref")
        return ref

    if event:
        if ref == "refs/heads/main":
            source_ref = ref
        elif event == "push" and ref == f"refs/tags/v{version}":
            source_ref = ref
        else:
            raise RuntimeError("Windows packaging is allowed only from main, its release tags, or pull request CI")
    else:
        if command("git", "branch", "--show-current") != "main":
            raise RuntimeError("Local Windows packaging requires the main branch")
        source_ref = "refs/heads/main"

    try:
        published_main = command(
            "git", "ls-remote", PUBLIC_REPOSITORY_URL, "refs/heads/main"
        ).split()[0]
        fetched_main = command("git", "rev-parse", "refs/remotes/origin/main")
    except (IndexError, subprocess.CalledProcessError) as error:
        raise RuntimeError("Unable to verify the published main source commit") from error
    if not re.fullmatch(r"[0-9a-f]{40}", published_main):
        raise RuntimeError("GitHub returned an invalid published main commit")
    if fetched_main != published_main:
        raise RuntimeError("Fetched origin/main is stale; refresh the checkout before packaging")

    ancestry = subprocess.run(
        ["git", "merge-base", "--is-ancestor", commit, published_main], cwd=ROOT
    )
    if ancestry.returncode:
        raise RuntimeError("Windows package source is not a published commit on main")
    if not event and commit != published_main:
        raise RuntimeError("Local Windows packaging requires the published main tip")
    return source_ref


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=sorted(ARCH_SPECS), default=default_arch())
    parser.add_argument("--output", type=Path, default=ROOT / "target/dist")
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("Windows MSVC build tools are required")
    try:
        require_clean_source()
    except RuntimeError as error:
        parser.error(str(error))
    target, machine_code, rustflags_env = ARCH_SPECS[args.arch]
    version = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["package"]["version"]
    commit = command("git", "rev-parse", "HEAD")
    try:
        source_ref = verify_published_source(commit, version)
    except RuntimeError as error:
        parser.error(str(error))
    name = f"stutter-watch-{version}-windows-{args.arch}"
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    archive = output / f"{name}.zip"
    if archive.exists():
        parser.error("Release output already exists; use a fresh output directory")

    # An explicit target keeps these flags away from host proc-macro crates.
    env = os.environ.copy()
    for key in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_RUSTFLAGS"):
        env.pop(key, None)
    env["CARGO_TARGET_DIR"] = str(ROOT / "target")
    env[rustflags_env] = "-C target-feature=+crt-static"
    subprocess.run(["cargo", "build", "--locked", "--release", "--target", target],
                   cwd=ROOT, env=env, check=True)
    if command("git", "rev-parse", "HEAD") != commit:
        raise RuntimeError("Source changed during the build; package a committed, frozen checkout")
    require_clean_source()
    binary = ROOT / "target" / target / "release/stutter-watch.exe"
    data = binary.read_bytes()
    pe = struct.unpack_from("<I", data, 0x3C)[0]
    if (data[pe:pe + 4] != b"PE\0\0" or
            struct.unpack_from("<H", data, pe + 4)[0] != machine_code or
            struct.unpack_from("<H", data, pe + 24 + 68)[0] != 2):
        raise RuntimeError(f"Expected a Windows {args.arch} GUI executable")

    metadata = json.loads(command("cargo", "metadata", "--locked", "--format-version", "1",
                                  "--filter-platform", target))
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    root = metadata["resolve"]["root"]
    included = set()
    pending = [root]
    while pending:
        key = pending.pop()
        if key in included:
            continue
        included.add(key)
        for dep in nodes[key]["deps"]:
            if any(kind["kind"] != "dev" for kind in dep["dep_kinds"]):
                pending.append(dep["pkg"])

    with tempfile.TemporaryDirectory(prefix="stutter-watch-package-") as temporary:
        stage = Path(temporary) / name
        stage.mkdir()
        shutil.copy2(binary, stage / "stutter-watch.exe")
        # Never copy a live config, recordings, internal plans, or workspace trees.
        for relative in ["LICENSE", "THIRD_PARTY_NOTICES.md", "config.example.toml",
                         "docs/GETTING_STARTED.md", "docs/DATA_AND_PRIVACY.md",
                         "docs/ARCHITECTURE.md", "docs/ROADMAP.md"]:
            destination = stage / relative
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / relative, destination)
        shutil.copy2(ROOT / "docs/WINDOWS_PORTABLE.md", stage / "README.md")
        inventory = []
        for package in sorted(metadata["packages"], key=lambda p: (p["name"], p["version"])):
            if package["id"] not in included or package["id"] == root:
                continue
            if package.get("source") is None:
                if package.get("license") != "GPL-3.0-only":
                    raise RuntimeError(f"Review missing licensing for {package['name']}")
                continue
            source = Path(package["manifest_path"]).parent
            notices = [p for p in source.iterdir() if p.is_file() and p.name.lower().startswith(
                ("license", "licence", "copying", "notice", "copyright"))]
            if package.get("license_file"):
                notices.append(source / package["license_file"])
            notices = sorted(set(notices))
            if not package["license"] or not notices:
                raise RuntimeError(f"Review missing licensing for {package['name']}")
            folder = Path("licenses") / f"{package['name']}-{package['version']}"
            (stage / folder).mkdir(parents=True)
            for notice in notices:
                shutil.copy2(notice, stage / folder / notice.name)
            inventory.append({"name": package["name"], "version": package["version"],
                              "license": package["license"], "repository": package["repository"],
                              "notices": [(folder / p.name).as_posix() for p in notices]})
        rust_docs = Path(command("rustc", "--print", "sysroot")) / "share/doc/rust"
        rust_folder = stage / "licenses/rust"
        rust_folder.mkdir()
        shutil.copy2(rust_docs / "COPYRIGHT-library.html", rust_folder)
        shutil.copytree(rust_docs / "licenses", rust_folder / "licenses")
        shutil.copytree(ROOT / "assets/fonts", stage / "licenses/fonts",
                        ignore=shutil.ignore_patterns("*.otf", "*.ttf"))
        (stage / "licenses/dependencies.json").write_text(
            json.dumps(inventory, indent=2) + "\n", encoding="utf-8")
        build = {"product": "Stutter Watch", "version": version, "commit": commit,
                 "source_ref": source_ref, "target": target,
                 "rustc": command("rustc", "--version"),
                 "crt": "static", "exe_sha256": hashlib.sha256(data).hexdigest(),
                 "license": "GPL-3.0-only",
                 "source": f"https://github.com/flochiii/stutter-watch/tree/{commit}"}
        (stage / "BUILD.json").write_text(json.dumps(build, indent=2) + "\n", encoding="utf-8")
        # Registry archives can carry Unix-epoch mtimes, outside ZIP's date range.
        temporary_archive = Path(temporary) / archive.name
        with zipfile.ZipFile(temporary_archive, "x", compression=zipfile.ZIP_DEFLATED,
                             compresslevel=9, strict_timestamps=False) as bundle:
            for path in sorted(stage.rglob("*")):
                if path.is_file():
                    bundle.write(path, path.relative_to(stage.parent).as_posix())
        with archive.open("xb") as destination, temporary_archive.open("rb") as source:
            shutil.copyfileobj(source, destination)
    digest = checksums.sha256_file(archive)
    checksums.update(output, [archive])
    print(json.dumps({"archive": str(archive), "sha256": digest,
                      "dependency_count": len(inventory), "commit": commit}))


if __name__ == "__main__":
    main()
