# Stutter Watch Documentation

[README](../README.md) · [Website](https://flochiii.github.io/stutter-watch/) · [Releases](https://github.com/flochiii/stutter-watch/releases) · [Changelog](../CHANGELOG.md)

## Getting Started & Platform Guides

| Guide | Audience | Covers |
| --- | --- | --- |
| [Getting Started](GETTING_STARTED.md) | All desktop users | First run, `Ctrl+Shift+F12` capture, CLI commands, autostart, troubleshooting |
| [Windows Guide](WINDOWS_PORTABLE.md) | Windows 10/11 (x64 & ARM64) | Installer vs Portable ZIP, SmartScreen, SHA-256 & attestation verification, updating |
| [Linux Guide](LINUX.md) | Linux X11 / Wayland (x64 & ARM64) | `.deb` / `.rpm` / `.AppImage`, `procfs`/PSI/DRM sources, MangoHud import, building |
| [Android Guide](ANDROID.md) | Android 10+ | Standard vs Shizuku vs Root, Quick Settings tile, FrameTimeline/Perfetto, building |

## Analysis, Privacy & Internals

| Document | Covers |
| --- | --- |
| [Analysis Guide](ANALYSIS.md) | Capture library, named scenes, before/after comparisons, PresentMon/MangoHud CSV import, CLI |
| [Data & Privacy](DATA_AND_PRIVACY.md) | Local-only storage, ring-buffer retention, redaction in exports, diagnostic logs |
| [Architecture & Limits](ARCHITECTURE.md) | Collector pipeline, ~60 Hz ETW HUD pacer, node graph builder, measurement limits |
| [Releasing](RELEASING.md) | Maintainer release validation, local packaging, checksum & provenance verification |
| [Roadmap](ROADMAP.md) | Current capabilities and upcoming work |
| [Contributing](../CONTRIBUTING.md) | Building & testing on Windows, Linux, and Android; design constraints |
