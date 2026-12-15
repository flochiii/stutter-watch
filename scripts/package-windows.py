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
import shutil
import struct
import subprocess
import tempfile
import tomllib
import zipfile

import checksums

ROOT = Path(__file__).resolve().parents[1]
ARCH_SPECS = {
    "x64": ("x86_64-pc-windows-msvc", 0x8664, "CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_RUSTFLAGS"),
    "arm64": ("aarch64-pc-windows-msvc", 0xAA64, "CARGO_TARGET_AARCH64_PC_WINDOWS_MSVC_RUSTFLAGS"),
}


def default_arch():
    machine = platform.machine().lower()
    return "arm64" if machine in ("arm64", "aarch64") else "x64"


def command(*args, **kwargs):
    return subprocess.check_output(args, cwd=ROOT, text=True, **kwargs).strip()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=sorted(ARCH_SPECS), default=default_arch())
    parser.add_argument("--output", type=Path, default=ROOT / "target/dist")
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("Windows MSVC build tools are required")
    if subprocess.run(["git", "diff", "--quiet", "HEAD", "--"], cwd=ROOT).returncode:
        parser.error("Commit tracked source changes before packaging")
    target, machine_code, rustflags_env = ARCH_SPECS[args.arch]
    version = tomllib.loads((ROOT / "Cargo.toml").read_text("utf-8"))["package"]["version"]
    commit = command("git", "rev-parse", "HEAD")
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
    if (command("git", "rev-parse", "HEAD") != commit or
            subprocess.run(["git", "diff", "--quiet", "HEAD", "--"], cwd=ROOT).returncode):
        raise RuntimeError("Source changed during the build; package a committed, frozen checkout")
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
                 "target": target, "rustc": command("rustc", "--version"),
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
