"""Maintain consolidated SHA256SUMS.txt manifests without per-file sidecars."""
import hashlib
from pathlib import Path


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def update(directory: Path, files=None) -> Path:
    manifest = directory / "SHA256SUMS.txt"
    entries = {}
    if manifest.is_file():
        for line in manifest.read_text("utf-8").splitlines():
            line = line.strip()
            if not line:
                continue
            digest, name = line.split(None, 1)
            entries[name.lstrip("*")] = digest
    targets = list(files) if files is not None else [
        path for path in directory.iterdir()
        if path.is_file() and path.name != "SHA256SUMS.txt" and not path.name.endswith(".sha256")
    ]
    for path in targets:
        entries[path.name] = sha256_file(path)
    lines = [f"{entries[name]}  {name}" for name in sorted(entries)]
    manifest.write_text("\n".join(lines) + ("\n" if lines else ""), encoding="ascii")
    return manifest
