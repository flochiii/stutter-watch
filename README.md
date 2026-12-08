<p align="center"><img src="assets/app.svg" width="72" alt="Stutter Watch"></p>
<h1 align="center">Stutter Watch</h1>
<p align="center">Local flight recorder for PC &amp; Android freezes and micro-stutters. Native Rust, zero telemetry.</p>

<p align="center">
  <a href="https://github.com/flochiii/stutter-watch/actions/workflows/ci.yml"><img src="https://github.com/flochiii/stutter-watch/actions/workflows/ci.yml/badge.svg?branch=main" alt="Windows CI"></a>
  <a href="https://github.com/flochiii/stutter-watch/actions/workflows/linux.yml"><img src="https://github.com/flochiii/stutter-watch/actions/workflows/linux.yml/badge.svg?branch=main" alt="Linux CI"></a>
  <a href="https://github.com/flochiii/stutter-watch/actions/workflows/android.yml"><img src="https://github.com/flochiii/stutter-watch/actions/workflows/android.yml/badge.svg?branch=main" alt="Android CI"></a>
  <a href="https://github.com/flochiii/stutter-watch/releases"><img src="https://img.shields.io/badge/Release-v0.6.21-4f93e6" alt="Release v0.6.21"></a>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-1.97.1-orange?logo=rust" alt="Rust 1.97.1"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPLv3-6a9ed8" alt="License"></a>
</p>

<p align="center">
  <a href="https://github.com/flochiii/stutter-watch/releases">Download</a> · <a href="https://flochiii.github.io/stutter-watch/">Website</a> · <a href="docs/WINDOWS_PORTABLE.md">Windows</a> · <a href="docs/LINUX.md">Linux</a> · <a href="docs/ANDROID.md">Android</a> · <a href="docs/GETTING_STARTED.md">Documentation</a>
</p>

Stutter Watch runs quietly in the background, keeps a compressed rolling ring buffer, and protects **30 seconds before and 10 seconds after** a freeze when you press **Ctrl+Shift+F12**. When a game launches, its click-through FPS HUD can appear automatically without DLL hooks or process injection, backed by ~60 Hz ETW frame pacing and a visual node graph builder. Open **Incidents** to inspect coinciding drivers, top CPU/I/O/GPU processes, and charts, then copy a privacy-safe Markdown summary or save a PNG card in one click. No accounts, no Electron/WebView2, and zero uploads.

<p align="center"><img src="docs/images/demo.gif" alt="Demo"></p>

## Why Stutter Watch

| Capability | Task Manager | LatencyMon | CapFrameX | Stutter Watch |
| --- | --- | --- | --- | --- |
| Primary focus | Live resource usage | Kernel DPC/ISR latency | Game frame benchmarking | Continuous stutter capture |
| Recording model | Live view only | Manual trace session | Timed capture run | Rolling ring + manual |
| System &amp; driver timing | Basic counters | Detailed DPC/ISR stats | Hardware sensors | System, DPC/ISR &amp; GPU |
| Frame pacing &amp; overlay | No | No | Full overlay &amp; analysis | Click-through HUD &amp; graphs |
| Before/after comparison | No | Session reports | Run comparison &amp; stats | Run comparison &amp; stats |
| Platforms | Windows | Windows | Windows | Windows, Linux &amp; Android |
| License | Proprietary | Freeware | MIT | GPL-3.0-only |

![Monitor](docs/images/windows-monitor.png)

## Features

- **System &amp; latency telemetry:** CPU, memory, disk latency/queue, GPU activity, Present/DWM timing, window responsiveness, and DPC/ISR driver spikes with automatic high-rate sampling in games.
- **Click-through FPS HUD &amp; node graph builder:** anti-cheat-safe overlay (no DLL hooks or injection) with auto-game detection, RTSS-style compact or stacked layouts, ~60 Hz ETW frame streaming, and a visual node editor to wire up to 16 live multi-metric graphs.
- **Incident suspect analysis:** surfaces coinciding `.sys` drivers, top CPU/I/O/GPU processes, page reads, and GPU wake transitions directly in **Incidents**.
- **One-click sharing:** **Copy summary** produces a privacy-safe Discord/Reddit Markdown block (&le; 1950 chars, omitting window titles and local paths); **Save PNG card** previews and exports a clean incident card.
- **Capture analysis &amp; comparison:** searchable sessions, named scenes, saved profiles, frame statistics, and before/after reports. Import local PresentMon or MangoHud CSV and export JSON, Markdown, or PNG. See the [analysis guide](docs/ANALYSIS.md).
- **Protected captures &amp; compression:** manual bookmarks stay protected from ordinary rotation (`500 MB / 24 hours` default).
- **Desktop &amp; mobile parity:** native Win32/GDI on Windows, X11/Wayland (`egui`) + MangoHud CSV import on Linux, and ten interface languages.

![Incidents](docs/images/windows-incidents.png)

![Analysis and comparison](docs/images/windows-analysis.png)

![Data](docs/images/windows-data.png)

![Settings](docs/images/windows-settings.png)

## Android

Android 10+ builds support Standard, Shizuku, and optional Root providers, Eco/Full recording modes, optional floating metrics, and local Perfetto trace analysis.

While recording, you can mark a stutter directly in the app (**Mark stutter**), from the persistent recording notification (**Mark stutter**, **Pause**, **Stop**), or with the **Quick Settings tile** without leaving your current app. See the [Android guide](docs/ANDROID.md).

<p>
  <img src="docs/images/android-monitor.png" width="240" alt="Android monitor">
  <img src="docs/images/android-data.png" width="240" alt="Android data">
  <img src="docs/images/android-incidents.png" width="240" alt="Android incidents">
</p>

## Use

1. Open Stutter Watch and leave it running (on Android, tap **Start recording**).
2. When a freeze happens, press **Ctrl+Shift+F12** or **Mark stutter** (or use the notification / Quick Settings tile on Android).
3. Open **Incidents** to inspect suspects and charts, **Copy summary**, or **Save PNG card**.

Closing the window keeps recording. **Quit** stops the application.

## Build &amp; Verify

Requires Rust 1.97.1 and the [Windows](docs/WINDOWS_PORTABLE.md) or [Linux](docs/LINUX.md) build dependencies.

```sh
cargo build --locked --release
```

Official releases include `SHA256SUMS.txt` and GitHub build provenance:

```sh
gh attestation verify PACKAGE --repo flochiii/stutter-watch
```

[Data &amp; privacy](docs/DATA_AND_PRIVACY.md) · [Contributing](CONTRIBUTING.md) · [Roadmap](docs/ROADMAP.md)

## License

[GNU General Public License v3.0](LICENSE) (`GPL-3.0-only`). Dependencies retain their [own licenses](THIRD_PARTY_NOTICES.md).
