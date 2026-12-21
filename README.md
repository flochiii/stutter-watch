<p align="center"><img src="assets/app.svg" width="72" alt="Stutter Watch"></p>
<h1 align="center">Stutter Watch</h1>
<p align="center">A local flight recorder for diagnosing stutters on Windows, Linux, and Android.</p>

<p align="center">
  <a href="https://github.com/flochiii/stutter-watch/actions/workflows/ci.yml"><img src="https://github.com/flochiii/stutter-watch/actions/workflows/ci.yml/badge.svg?branch=main" alt="Windows CI"></a>
  <a href="https://github.com/flochiii/stutter-watch/actions/workflows/linux.yml"><img src="https://github.com/flochiii/stutter-watch/actions/workflows/linux.yml/badge.svg?branch=main" alt="Linux CI"></a>
  <a href="https://github.com/flochiii/stutter-watch/actions/workflows/android.yml"><img src="https://github.com/flochiii/stutter-watch/actions/workflows/android.yml/badge.svg?branch=main" alt="Android CI"></a>
  <a href="https://github.com/flochiii/stutter-watch/releases"><img src="https://img.shields.io/badge/Release-v0.8.0-4f93e6" alt="Release v0.8.0"></a>
  <a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-1.97.1-orange?logo=rust" alt="Rust 1.97.1"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPLv3-6a9ed8" alt="License"></a>
</p>

<p align="center">
  <a href="https://github.com/flochiii/stutter-watch/releases/latest">Download</a> · <a href="https://flochiii.github.io/stutter-watch/">Website</a> · <a href="docs/WINDOWS_PORTABLE.md">Windows</a> · <a href="docs/LINUX.md">Linux</a> · <a href="docs/ANDROID.md">Android</a> · <a href="docs/README.md">Documentation</a>
</p>

**Stutter Watch** keeps a rolling local history around every hitch so you never miss what happened before a freeze. Press **`Ctrl+Shift+F12`** after a stutter to save the window with frame timing, CPU, disk, process, and driver data in one report.

<p align="center"><img src="website/images/demo.gif" width="100%" alt="Stutter Watch workflow"></p>

## What it does

- **Rolling history:** Keeps the seconds before and after a hitch so you can capture it after the fact.
- **One local report:** Correlates frame pacing with CPU, RAM, disk latency, processes, and DPC/ISR activity.
- **Log import & clean export:** Imports PresentMon and MangoHud CSVs for side-by-side comparison and exports redacted Markdown reports or PNG cards.
- **Native on every platform:** Win32/GDI on Windows, `egui` on Linux (X11/Wayland), and a native Android app with a Rust core.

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

## Screenshots

![Incidents](docs/images/windows-incidents.png)

![Analysis and comparison](docs/images/windows-analysis.png)

![Linux monitor](docs/images/linux-monitor.png)

![Android overview](docs/images/android-collage.png)

## Privacy &amp; Security

- **No game injection:** Reads only standard OS APIs (ETW/PDH on Windows, `procfs`/PSI/`sysfs` on Linux, FrameTimeline/Perfetto on Android). No DLL injection, rendering hooks, or third-party kernel drivers.
- **Local only:** Recordings, profiles, and configs stay on your device. No accounts, analytics, or automatic uploads.
- **No Electron or WebView2:** Lightweight native binaries. Closing the window minimizes to the tray; **Quit** stops recording.
- **Permissions:** Runs as a standard user. Administrator (or `Performance Log Users`) on Windows adds kernel ETW, DPC/ISR, and cross-process frame data; **Shizuku** on Android unlocks deeper FrameTimeline and Perfetto traces.
- **Local history & Defender:** Default ordinary history retains **7 days (168 h)** within a **1 GB** budget. On Windows, adding the local `logs` folder to Windows Defender exclusions can reduce real-time scan I/O spikes during heavy recording.
- **Optional local MCP server:** Disabled by default (`[mcp] enabled = false`). When enabled, permissions are scoped by tier (**T0** read-only, **T1** additive, **T2** config/HUD with `dryRun`, **T3** destructive with confirm token).
- **Windows SmartScreen:** Windows builds are currently unsigned, so SmartScreen may warn on first launch. Releases include `SHA256SUMS.txt` and GitHub build provenance attestations:

```sh
gh attestation verify PACKAGE --repo flochiii/stutter-watch
```

## Quick Install

Download pre-built binaries from [**GitHub Releases**](https://github.com/flochiii/stutter-watch/releases/latest) or the [**Downloads page**](https://flochiii.github.io/stutter-watch/#downloads).

- **Windows:** Installer or portable ZIP for x64 and ARM64 ([Windows guide](docs/WINDOWS_PORTABLE.md)).
- **Linux:** `.deb`, `.rpm`, AppImage, or `.tar.gz` for x64 and ARM64 on X11/Wayland ([Linux guide](docs/LINUX.md)).
- **Android 10+:** ARM64 or universal APK ([Android guide](docs/ANDROID.md)).

<details>
<summary><strong>Build from source (Rust 1.97.1+)</strong></summary>

Requires Rust 1.97.1 and the [Windows](docs/WINDOWS_PORTABLE.md) or [Linux](docs/LINUX.md) build dependencies:

```sh
cargo build --locked --release
```

</details>

<details>
<summary><strong>FAQ</strong></summary>

- **Why does the HUD refresh at ~60 Hz when my game runs at 240 FPS?** Only the overlay redraw rate is capped at ~60 Hz; recorded frame events still use their original high-precision timestamps.
- **Why isn't the HUD visible in a game?** Some games block desktop overlays in exclusive fullscreen. Switch to Borderless Windowed mode — recording works either way.
- **Can I import captures from other tools?** Yes. Open **Analysis** to import **PresentMon** or **MangoHud** CSV logs and compare runs side by side.

</details>

[Documentation Index](docs/README.md) · [Data &amp; privacy](docs/DATA_AND_PRIVACY.md) · [Contributing](CONTRIBUTING.md) · [Changelog](CHANGELOG.md) · [Roadmap](docs/ROADMAP.md)

## License

[GNU General Public License v3.0](LICENSE) (`GPL-3.0-only`). Dependencies retain their [own licenses](THIRD_PARTY_NOTICES.md).
