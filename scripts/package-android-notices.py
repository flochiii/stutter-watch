"""Include target-specific Rust notices in the Android application assets."""
import argparse
import importlib.util
from pathlib import Path
import shutil
import tempfile

ROOT = Path(__file__).resolve().parents[1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--abis", required=True)
    args = parser.parse_args()
    targets = {"armeabi-v7a": "armv7-linux-androideabi", "arm64-v8a": "aarch64-linux-android", "x86_64": "x86_64-linux-android"}
    specification = importlib.util.spec_from_file_location("package_notices", ROOT / "scripts/package-notices.py")
    notices = importlib.util.module_from_spec(specification)
    specification.loader.exec_module(notices)
    output = ROOT / "android/app/build/generated/noticeAssets"
    for abi in args.abis.split(","):
        with tempfile.TemporaryDirectory(prefix="stutter-android-notices-") as directory:
            stage = Path(directory)
            inventory = notices.inventory(ROOT, stage, targets[abi], "stutter-watch-android")
            shutil.copytree(stage / "licenses", output / "licenses/native" / abi, dirs_exist_ok=True)
            print(f"Included {len(inventory)} Rust dependency notices for {abi}")


if __name__ == "__main__":
    main()
