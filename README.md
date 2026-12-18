<p align="center"><img src="assets/app.svg" width="72" alt="Stutter Watch"></p>
<h1 align="center">Stutter Watch</h1>
<p align="center">24/7 stutter flight recorder, FPS HUD, and frame-time analyzer for Windows, Linux, and Android. Native Rust; recordings stay on your device.</p>

<p align="center">
  <a href="https://github.com/flochiii/stutter-watch/actions/workflows/ci.yml"><img src="https://github.com/flochiii/stutter-watch/actions/workflows/ci.yml/badge.svg?branch=main" alt="Windows CI"></a>
  <a href="https://github.com/flochiii/stutter-watch/actions/workflows/linux.yml"><img src="https://github.com/flochiii/stutter-watch/actions/workflows/linux.yml/badge.svg?branch=main" alt="Linux CI"></a>
  <a href="https://github.com/flochiii/stutter-watch/actions/workflows/android.yml"><img src="https://github.com/flochiii/stutter-watch/actions/workflows/android.yml/badge.svg?branch=main" alt="Android CI"></a>
  <a href="https://github.com/flochiii/stutter-watch/releases"><img src="https://img.shields.io/badge/Release-v0.7.0-4f93e6" alt="Release v0.7.0"></a>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-1.97.1-orange?logo=rust" alt="Rust 1.97.1"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPLv3-6a9ed8" alt="License"></a>
</p>

<p align="center">
  <a href="https://github.com/flochiii/stutter-watch/releases/latest">Download</a> · <a href="https://flochiii.github.io/stutter-watch/">Website</a> · <a href="docs/WINDOWS_PORTABLE.md">Windows</a> · <a href="docs/LINUX.md">Linux</a> · <a href="docs/ANDROID.md">Android</a> · <a href="docs/README.md">Documentation</a>
</p>

**Stutter Watch** runs quietly in the background with an LZ4-compressed rolling ring buffer and overlays a click-through ~60 Hz FPS HUD using standard read-only OS APIs. Press **`Ctrl+Shift+F12`** after a hitch to lock **30 seconds before + 10 seconds after**, inspect coinciding `.sys` drivers and top processes in **Incidents**, and copy a privacy-safe report or PNG card in one click.

<p align="center"><video controls muted loop playsinline preload="metadata" poster="docs/images/windows-monitor.png" aria-label="Stutter Watch workflow demo"><source src="docs/images/demo.mp4" type="video/mp4"></video></p>

## Why Stutter Watch

- **24/7 Flight Recorder (`Ctrl+Shift+F12`)** — Keeps a compressed rolling ring buffer (`500 MB / 24 hours` default). Bookmarking a freeze protects **30s before + 10s after** from rotation and correlates coinciding `.sys` drivers (DPC/ISR), top CPU/I/O/GPU processes, page reads, and GPU wake transitions.
- **Click-Through FPS HUD & Node Graph Builder** — ~60 Hz ETW frame-pacing overlay with automatic game detection, compact RTSS-style or stacked layouts, and a visual node editor to wire up to **16 synchronized live charts** (Line, Area, or Bars).
- **Capture Library, Comparisons & 1-Click Share** — Organize sessions by named scene and hardware profile, run before/after frame comparisons, import **PresentMon** or **MangoHud** CSVs, and export JSON, redacted Markdown, or PNG cards.
- **Native Across Windows, Linux & Android** — Native **Win32/GDI** on Windows (x64/ARM64), native **egui** (X11/Wayland + PSI) on Linux (x64/ARM64), and **Android 10+** with Standard, Shizuku (no root), and optional Root modes plus local Perfetto trace analysis.

<details>
<summary><strong>Platform capability matrix (Windows · Linux · Android)</strong></summary>

| Capability | Windows (x64 / ARM64) | Linux (x64 / ARM64) | Android 10+ |
| :--- | :---: | :---: | :---: |
| UI stack | Native Win32 / GDI | Native `egui` (X11 &amp; Wayland) | Native Android + Rust core |
| 24/7 rolling ring &amp; protected bookmarks | Yes (`Ctrl+Shift+F12`) | Yes | Yes (App / Notification / QS Tile) |
| Stutter &amp; frame correlation | ETW (`DxgKrnl`/DXGI/DWM) + DPC/ISR `.sys` | `procfs`, PSI, task-delay &amp; DRM GPU | FrameTimeline &amp; Perfetto traces |
| Click-through HUD &amp; Node Graph Builder | Yes (~60 Hz ETW, up to 16 charts) | Live charts &amp; desktop HUD | Floating metrics overlay |
| Access model | Standard user or Admin (for kernel ETW/DPC) | Standard user | Standard, Shizuku (no root), or Root |
| Imports &amp; exports | PresentMon / MangoHud CSV · MD / PNG / JSON | MangoHud / PresentMon CSV · MD / PNG / JSON | Local Perfetto · MD / PNG / JSON |

</details>

## What a real capture looks like

Click **Copy summary** to paste a privacy-safe Markdown block into Discord, Reddit, or GitHub Issues (auto-trimmed to **&le; 1950 characters** with window titles and local paths omitted), or click **Save PNG card** to export a clean incident card.

```text
Stutter Watch Incident — 2026-12-08 21:14:32 UTC
Window: -30s .. +10s (Protected) | Trigger: Manual (Ctrl+Shift+F12)
Target: game_dx12.exe (DXGI / Fullscreen Borderless)

Frame Pacing (40s window):
• Avg: 138.4 FPS (7.2 ms) | 1% Low: 64.2 FPS | 0.1% Low: 11.8 FPS
• Peak frame time: 184.6 ms | Stutters (>33ms): 2

Top Correlated Suspects:
1. [DPC/ISR]  nvlddmkm.sys      peak 6.84 ms
2. [Disk I/O] Storage queue 14  read latency 48.3 ms
3. [Process]  MsMpEng.exe       CPU +24.1% | Disk R 118 MB/s

Privacy: window titles, usernames & local paths omitted.
```

![Incidents](docs/images/windows-incidents.png)

![Analysis and comparison](docs/images/windows-analysis.png)

## Trust, Compatibility &amp; Verification

> [!IMPORTANT]
> **No game injection:** Stutter Watch collects through OS APIs (Windows ETW / PDH / Win32 overlay, Linux `procfs` / PSI / `sysfs`, Android FrameTimeline / Perfetto). It does not inject DLLs into games, hook rendering APIs, read game memory, or install third-party kernel drivers. Anti-cheat products and game policies vary; this design does not certify compatibility with every game.

- **No Electron or WebView2:** Native binaries with minimal background footprint. Closing the window keeps recording in the tray; **Quit** stops the application.
- **Privileges explained:** General telemetry runs as a standard user. Run as Administrator (or join `Performance Log Users`) on Windows only when you want kernel-level ETW providers (DPC/ISR `.sys` attribution and cross-process frame pacing). On Android, **Shizuku** unlocks deeper FrameTimeline/Perfetto telemetry without root.
- **Local data:** Recordings, profiles, and configs stay on your device. There are no analytics or automatic recording uploads. When enabled, update checks contact GitHub for public release metadata.
- **Windows SmartScreen:** Windows builds are currently unsigned with Authenticode, so SmartScreen may warn on first launch. GitHub provenance and checksums are available only where listed on the release page; a checksum by itself does not authenticate its publisher. Review the release's verification instructions before running a download.

```sh
gh attestation verify PACKAGE --repo flochiii/stutter-watch
```

## How Stutter Watch compares

| Capability | Task Manager | LatencyMon | Intel PresentMon | CapFrameX | Stutter Watch |
| --- | --- | --- | --- | --- | --- |
| Recording model | Live view only | Manual session | Timed capture | Timed benchmark | **24/7 rolling ring (-30s/+10s)** |
| System &amp; driver timing | Basic counters | Detailed DPC/ISR | GPU/frame focus | Hardware sensors | **System, DPC/ISR, disk &amp; GPU** |
| Read-only OS APIs (no hooks) | Yes | Yes (ETW) | Yes (ETW) | Optional (RTSS/hooks) | **Always (no DLL injection)** |
| Live HUD &amp; custom graphs | No | No | Overlay graphs | Full overlay | **~60 Hz HUD + 16-node graph editor** |
| Before/after comparison | No | Session reports | CSV export | Run comparison | **Run comparison (+ PM/MH import)** |
| 1-click Discord/PNG report | No | Text report | No | Screenshots | **Redacted Markdown + PNG card** |
| Platforms | Windows | Windows | Windows | Windows (.NET 10) | **Windows, Linux &amp; Android** |
| License | Proprietary | Freeware | MIT | MIT | **GPL-3.0-only** |

## Linux &amp; Android

![Linux monitor](docs/images/linux-monitor.png)

![Android overview](docs/images/android-collage.png)

## Quick Install

Download pre-built binaries from [**GitHub Releases**](https://github.com/flochiii/stutter-watch/releases/latest) or the [**Downloads page**](https://flochiii.github.io/stutter-watch/#downloads).

- **Windows (x64 &amp; ARM64):** Run `stutter-watch-*-setup.exe` or extract `stutter-watch-*-windows-*.zip`. See the [Windows guide](docs/WINDOWS_PORTABLE.md).
- **Linux (x64 &amp; ARM64 · X11/Wayland):** Install `.deb`, `.rpm`, `.AppImage`, or `.tar.gz`. See the [Linux guide](docs/LINUX.md).
- **Android 10+:** Install `-arm64.apk` or `-universal.apk`, choose **Standard** or **Shizuku**, and mark stutters via the notification or **Quick Settings tile**. See the [Android guide](docs/ANDROID.md).

<details>
<summary><strong>Build from source (Rust 1.97.1+)</strong></summary>

Requires Rust 1.97.1 and the [Windows](docs/WINDOWS_PORTABLE.md) or [Linux](docs/LINUX.md) build dependencies:

```sh
cargo build --locked --release
```

</details>

<details>
<summary><strong>FAQ</strong></summary>

- **Why does the HUD update at ~60 Hz when my game runs at 240 FPS?** The overlay redraws on its own display schedule; recorded frame events use their source timestamps. HUD refresh and collection cadence are separate. CPU and compositor cost depend on the system and have not been assigned a universal budget.
- **Why is the HUD not visible in a game?** Visibility depends on the window mode, operating system, and compositor. Borderless Windowed mode can help when an overlay is hidden. HUD visibility alone does not identify the cause; recording can continue while the HUD is hidden.
- **Can I import existing captures?** Yes — import **PresentMon** and **MangoHud** CSV logs directly into **Analysis** for side-by-side before/after comparisons.

</details>

[Documentation Index](docs/README.md) · [Data &amp; privacy](docs/DATA_AND_PRIVACY.md) · [Contributing](CONTRIBUTING.md) · [Changelog](CHANGELOG.md) · [Roadmap](docs/ROADMAP.md)

## License

[GNU General Public License v3.0](LICENSE) (`GPL-3.0-only`). Dependencies retain their [own licenses](THIRD_PARTY_NOTICES.md).
