# Benchmarks and Overhead

This document records measured background resource usage for the Windows release binary of Stutter Watch. Results depend on enabled sources, polling rates, CPU core count, and system load; they are reference measurements, not guarantees across all hardware.

## Test environment

- **Build:** `stutter-watch.exe` release binary (`x86_64-pc-windows-msvc`, `9.58 MB`)
- **OS:** Microsoft Windows 11 Pro
- **CPU:** 12th Gen Intel Core i5-12450H (12 logical cores)
- **RAM:** 15.7 GB

## Background recording (desktop idle)

Measured over a 10-second sampling window while the installed recorder ran in the background with its default Windows sources enabled (`config.toml`, `run` mode, panel closed):

| Metric | Measured value |
| --- | ---: |
| Average CPU usage (normalized across 12 logical cores) | **0.117%** (`0.141 s` CPU time / `10.0 s`) |
| Working Set (RSS) | **30.8 MB** |
| Private Bytes | **13.2 MB** |
| Threads | **8** |
| Handles | **337** |

## Storage container (`SWLOG2`)

Captures use chunked `zstd` compression and `ChaCha20-Poly1305` authenticated encryption (`.swlog`):

- **Target chunk size:** `64 KiB` (hard upper bound `4 MiB` uncompressed per chunk)
- **Header overhead:** `24 bytes` (`SWLOG2` magic + flags + version + nonce prefix)
- **Memory footprint during decode:** bounded to one chunk at a time; incident headers decode from chunk `0` only.

## Notes on game FPS overhead

Stutter Watch does **not** inject DLLs or graphics hooks into game processes. Controlled in-game A/B FPS delta benchmarks across multiple GPU vendors and titles are not yet published here; please see [Architecture and measurement limits](ARCHITECTURE.md) for what each collector reads.
