# Benchmarks

Measured on Windows 11 Pro (Intel Core i5-12450H, 12 logical cores, 15.7 GB RAM) with the release binary (`stutter-watch.exe`, `9.58 MB`).

| Mode | CPU avg (peak) | RAM Working Set (peak) | Private Bytes |
| --- | ---: | ---: | ---: |
| Desktop idle (panel & HUD closed) | 0.12% | 30.8 MB | 13.2 MB |
| In-game (background + HUD overlay, ~2.6 min) | 0.41% (2.19%) | 51.6 MB (62.1 MB) | 29.2 MB |

Stutter Watch does not inject DLLs or graphics hooks into games. Exact overhead depends on enabled sources, polling rate, and hardware.
