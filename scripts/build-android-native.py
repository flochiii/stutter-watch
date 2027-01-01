"""Build the shared recorder for explicit Android ABIs using the pinned NDK."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
TARGETS = {
    "armeabi-v7a": ("armv7-linux-androideabi", "armv7a-linux-androideabi29"),
    "arm64-v8a": ("aarch64-linux-android", "aarch64-linux-android29"),
    "x86_64": ("x86_64-linux-android", "x86_64-linux-android29"),
}

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--abis", default="armeabi-v7a,arm64-v8a")
    args = parser.parse_args()
    sdk = Path(os.environ.get("ANDROID_HOME") or os.environ["ANDROID_SDK_ROOT"])
    ndk = sdk / "ndk/28.2.13676358"
    host = "windows-x86_64" if os.name == "nt" else "linux-x86_64"
    bin_dir = ndk / "toolchains/llvm/prebuilt" / host / "bin"
    ext = ".exe" if os.name == "nt" else ""
    clang = bin_dir / f"clang{ext}"
    ar = bin_dir / f"llvm-ar{ext}"
    ranlib = bin_dir / f"llvm-ranlib{ext}"
    if not clang.is_file():
        parser.error("Install Android NDK 28.2.13676358")
    for abi in args.abis.split(","):
        if abi not in TARGETS:
            parser.error("Unsupported Android ABI")
        target, triple = TARGETS[abi]
        subprocess.run(["rustup", "target", "add", target], check=True)
        env = os.environ.copy()
        key = target.upper().replace("-", "_")
        cc_key = target.replace("-", "_")
        env.pop("RUSTFLAGS", None)
        env.pop("CARGO_ENCODED_RUSTFLAGS", None)
        env[f"CARGO_TARGET_{key}_LINKER"] = str(clang)
        env[f"CARGO_TARGET_{key}_RUSTFLAGS"] = f"-C link-arg=--target={triple} -C link-arg=-Wl,-z,max-page-size=16384"
        env[f"CC_{cc_key}"] = str(clang)
        env[f"CFLAGS_{cc_key}"] = f"--target={triple}"
        env[f"AR_{cc_key}"] = str(ar)
        env[f"RANLIB_{cc_key}"] = str(ranlib)
        subprocess.run(["cargo", "build", "--locked", "--release", "-p", "stutter-watch-android", "--target", target], cwd=ROOT, env=env, check=True)
        dest = ROOT / "android/app/build/generated/jniLibs" / abi
        dest.mkdir(parents=True, exist_ok=True)
        shutil.copy2(ROOT / "target" / target / "release/libstutter_android.so", dest)
    subprocess.run([sys.executable, str(ROOT / "scripts/fetch-android-trace-processor.py"), "--abis", args.abis], check=True)
    subprocess.run([sys.executable, str(ROOT / "scripts/package-android-notices.py"), "--abis", args.abis], check=True)

if __name__ == "__main__":
    main()
