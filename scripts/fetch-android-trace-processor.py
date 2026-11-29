"""Package pinned official Perfetto processors and their unchanged license notices."""
import argparse
import hashlib
import json
from pathlib import Path
import urllib.request
import zipfile

ROOT = Path(__file__).resolve().parents[1]
VERSION = "v59.1"
ARCHIVES = {
    "armeabi-v7a": ("android-arm", "3fa853e12d46d75f37442afb5a0c0968077be05865753dbf1fbbd95744aaec29"),
    "arm64-v8a": ("android-arm64", "e19fb218e101ee4167b67e315f21791ded7b526940a143af6319c89eac8d9d2e"),
    "x86_64": ("android-x64", "ba053547f07829fb9a8a0e69a51b1410a87f500788f8e1424b63f3f3d0037aa8"),
}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--abis", required=True)
    args = parser.parse_args()
    cache = ROOT / "target/android-tool-cache" / VERSION
    cache.mkdir(parents=True, exist_ok=True)
    generated = ROOT / "android/app/build/generated"
    notices = generated / "nativeAssets/licenses/perfetto"
    notices.mkdir(parents=True, exist_ok=True)
    inventory = []
    license_bytes = None
    for abi in args.abis.split(","):
        if abi not in ARCHIVES:
            parser.error(f"Unsupported ABI: {abi}")
        name, digest = ARCHIVES[abi]
        url = f"https://github.com/google/perfetto/releases/download/{VERSION}/{name}.zip"
        archive = cache / f"{name}.zip"
        if not archive.is_file():
            temporary = archive.with_suffix(".download")
            urllib.request.urlretrieve(url, temporary)
            if hashlib.sha256(temporary.read_bytes()).hexdigest() != digest:
                raise RuntimeError("Perfetto download checksum mismatch")
            temporary.replace(archive)
        if hashlib.sha256(archive.read_bytes()).hexdigest() != digest:
            raise RuntimeError("Perfetto cache checksum mismatch")
        with zipfile.ZipFile(archive) as source:
            binary = source.read(f"{name}/trace_processor_shell")
            current_license = source.read(f"{name}/LICENSE")
        if license_bytes is not None and current_license != license_bytes:
            raise RuntimeError("Perfetto architecture license notices differ")
        license_bytes = current_license
        destination = generated / "jniLibs" / abi / "libperfetto_processor.so"
        destination.parent.mkdir(parents=True, exist_ok=True)
        destination.write_bytes(binary)
        inventory.append({"abi": abi, "archive_sha256": digest,
                          "binary_sha256": hashlib.sha256(binary).hexdigest(), "source": url})
    (notices / "LICENSE").write_bytes(license_bytes)
    (notices / "BUILD.json").write_text(json.dumps({"component": "Perfetto Trace Processor", "version": VERSION,
        "upstream": f"https://github.com/google/perfetto/tree/{VERSION}", "binaries": inventory}, indent=2) + "\n", encoding="utf-8")
    print(f"Packaged Perfetto {VERSION}: {args.abis}")


if __name__ == "__main__":
    main()
