"""Check the packaged Android native ABI and 16 KiB load-segment alignment."""
import argparse
import hashlib
import json
from pathlib import Path
import struct
import zipfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("apk", type=Path)
    parser.add_argument("--abis", required=True)
    args = parser.parse_args()
    expected = set(args.abis.split(","))
    machines = {"armeabi-v7a": (1, 40), "arm64-v8a": (2, 183), "x86_64": (2, 62)}

    def require(condition, message):
        if not condition:
            raise ValueError(message)

    with zipfile.ZipFile(args.apk) as apk:
        native = [name for name in apk.namelist() if name.startswith("lib/") and name.endswith(".so")]
        require({name.split("/")[1] for name in native} == expected, "Unexpected APK architectures")
        for abi in expected:
            require(f"lib/{abi}/libstutter_android.so" in native, "Missing recorder")
            require(f"lib/{abi}/libperfetto_processor.so" in native, "Missing trace processor")
            require(f"assets/licenses/native/{abi}/dependencies.json" in apk.namelist(), "Missing native dependency notices")
        inventory = json.loads(apk.read("assets/licenses/perfetto/BUILD.json"))
        processors = {item["abi"]: item for item in inventory["binaries"]}
        for abi in expected:
            require(hashlib.sha256(apk.read(f"lib/{abi}/libperfetto_processor.so")).hexdigest() == processors[abi]["binary_sha256"], "Modified trace processor")
        for name in native:
            data = apk.read(name)
            abi = name.split("/")[1]
            require(abi in machines, f"Unsupported APK ABI: {abi}")
            elf_class, machine = machines[abi]
            require(data[:4] == b"\x7fELF" and data[4:6] == bytes([elf_class, 1]), name)
            require(struct.unpack_from("<H", data, 18)[0] == machine, name)
            if elf_class == 2:
                offset = struct.unpack_from("<Q", data, 32)[0]
                size, count = struct.unpack_from("<HH", data, 54)
                for index in range(count):
                    header = offset + size * index
                    if struct.unpack_from("<I", data, header)[0] == 1:
                        require(struct.unpack_from("<Q", data, header + 48)[0] >= 16384, f"4 KiB native library: {name}")
        require("assets/mobile/en.json" in apk.namelist(), "Missing English locale")
        require("assets/LICENSE" in apk.namelist(), "Missing product license")
        require("assets/licenses/android/Shizuku-API-LICENSE.txt" in apk.namelist(), "Missing Shizuku license")
        require("assets/licenses/android/dependencies.txt" in apk.namelist(), "Missing Android dependency inventory")
    print(json.dumps({"apk": args.apk.name, "abis": sorted(expected), "native_libraries": len(native), "page_alignment": "passed"}))


if __name__ == "__main__":
    main()
