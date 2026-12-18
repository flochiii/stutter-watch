<p align="center"><img src="assets/app.svg" width="72" alt="Stutter Watch"></p>
<h1 align="center">Stutter Watch</h1>
<p align="center">A local companion for diagnosing stutters on Windows, Linux, and Android. Recordings stay on your device.</p>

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

**Stutter Watch** keeps a rolling local history around a hitch and puts system, driver, disk, process, and frame timing in one report. Press **`Ctrl+Shift+F12`** after a freeze to save the surrounding window, inspect the evidence, and share a privacy-safe report.

<p align="center"><img src="docs/images/demo.gif" alt="Stutter Watch workflow demo"></p>

## What it adds

- **Rolling history:** Keep the moments before and after a hitch for later review.
- **One local report:** Bring frame timing together with system, disk, process, and driver evidence.
- **Works with your tools:** Import PresentMon and MangoHud logs, then export a redacted Markdown report or PNG card.
- **Native apps:** Use the desktop recorder on Windows and Linux, or collect local telemetry on Android.

<details>
<summary><strong>Platform capabilities</strong></summary>

| Capability | Windows | Linux | Android |
| :--- | :---: | :---: | :---: |
| UI stack | Native Win32 and GDI | Native `egui` on X11 and Wayland | Native Android and Rust core |
| Rolling history and bookmarks | Yes with `Ctrl+Shift+F12` | Yes | Yes from the app, notification, or Quick Settings |
| Stutter and frame correlation | ETW, DPC, and ISR data | `procfs`, PSI, task delay, and DRM GPU data | FrameTimeline and Perfetto traces |
| HUD and custom graphs | Yes, with up to 16 charts | Live charts and desktop HUD | Floating metrics overlay |
| Access model | Standard user or Administrator for kernel data | Standard user | Standard, Shizuku, or Root |
| Imports &amp; exports | PresentMon / MangoHud CSV · MD / PNG / JSON | MangoHud / PresentMon CSV · MD / PNG / JSON | Local Perfetto · MD / PNG / JSON |

</details>

## What a real capture looks like

Click **Copy summary** to paste a privacy-safe Markdown block into Discord, Reddit, or GitHub Issues (auto-trimmed to **&le; 1950 characters** with window titles and local paths omitted), or click **Save PNG card** to export a clean incident card.

```text
Stutter Watch Incident — 2026-12-08 21:14:32 UTC
Window: -30s .. +10s | Trigger: Manual via Ctrl+Shift+F12
Target: game_dx12.exe

Frame pacing over 40 seconds:
• Average: 138.4 FPS, frame time 7.2 ms
• 1% low: 64.2 FPS | 0.1% low: 11.8 FPS
• Peak frame time: 184.6 ms | Stutters over 33 ms: 2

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
- **Privileges explained:** General telemetry runs as a standard user. Run as Administrator or join `Performance Log Users` on Windows for kernel ETW, DPC, ISR, and cross-process frame data. On Android, **Shizuku** unlocks deeper FrameTimeline and Perfetto telemetry.
- **Local data:** Recordings, profiles, and configs stay on your device. There are no analytics or automatic recording uploads. When enabled, update checks contact GitHub for public release metadata.
- **Windows SmartScreen:** Windows builds are currently unsigned with Authenticode, so SmartScreen may warn on first launch. GitHub provenance and checksums are available only where listed on the release page; a checksum by itself does not authenticate its publisher. Review the release's verification instructions before running a download.

```sh
gh attestation verify PACKAGE --repo flochiii/stutter-watch
```

## Works with your existing tools

Stutter Watch is a local companion for Task Manager, LatencyMon, PresentMon, CapFrameX, and MangoHud. Keep using the tool that shows the metric you need, then use Stutter Watch to preserve the moment around a hitch.

Import PresentMon or MangoHud logs for side by side review. Export a redacted report when you need to share evidence with a support thread or a developer.

## Linux &amp; Android

![Linux monitor](docs/images/linux-monitor.png)

![Android overview](docs/images/android-collage.png)

## Quick Install

Download pre-built binaries from [**GitHub Releases**](https://github.com/flochiii/stutter-watch/releases/latest) or the [**Downloads page**](https://flochiii.github.io/stutter-watch/#downloads).

- **Windows:** Install the x64 or ARM64 package. See the [Windows guide](docs/WINDOWS_PORTABLE.md).
- **Linux:** Install the Debian, RPM, AppImage, or archive package on X11 or Wayland. See the [Linux guide](docs/LINUX.md).
- **Android 10 and newer:** Install the ARM64 or universal APK, choose Standard or Shizuku, and mark stutters from the notification or Quick Settings tile. See the [Android guide](docs/ANDROID.md).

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
