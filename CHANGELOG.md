# Changelog

All notable changes to Stutter Watch are documented here. Full per-release notes live in [`docs/releases/`](docs/releases/).

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and releases follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.8.0] - 2026-12-20

### Added
- Global opt-in MCP server (`stutter-watch mcp`) disabled by default (`mcp.enabled = false`) with shared `control` layer (38 tools, T0–T3 scopes, elevation guard, weighted rate limiter, hash-chained audit log, privacy redaction, resources, prompts), loopback HTTP opt-in, `print-config`, `docs/AGENTS.md`, and **AI Access** controls on Windows and Linux.
- Deterministic hypothesis verdict engine (`src/analysis/verdict.rs`, `schema/verdict.schema.json`) wired into `workflow` and Android `CaptureWorkbench`.
- Deterministic bootstrap 95% CI, MDE, and `within_noise` statistical comparison helpers (`src/analysis/findings.rs`).
- Report templates (`personal`, `discord`, `support`, `studio`), self-contained HTML report export, `--safe-mode` with crash-loop breaker, `docs/ANTI_CHEAT.md`, and `docs/METHODOLOGY.md`.

### Fixed
- Redacted private local paths in desktop diagnostic bundles (`src/diag_log.rs`) and Android exported diagnostic reports (`DiagnosticLog.kt`).
- Replaced full-file `readText()` with bounded `RandomAccessFile` tail reads in Android `DiagnosticLog.kt`.
- Details: [docs/releases/v0.8.0.md](docs/releases/v0.8.0.md)

## [0.7.0] - 2026-12-17

### Added
- Segment time-range index (`index.jsonl`) with atomic updates, conservative fallback, `verify --rebuild-index`, and `report --since` / `--until` range selection.
- On-disk `Record::Format` (`schema_version = 1`) marker, honest unknown loss reporting for legacy/newer captures, `verify` format reporting, and `schema/record.schema.json` envelope schema with `docs/FORMAT.md`.
- Tolerant capture reading in `analyze`/`compare`/`summarize` (with `--strict` to fail on the first damaged record) and a read-only `verify` CLI command (`--json`, exit code `3` on damaged captures).
- Added GitHub Actions-based Linux, Windows, Android, and website validation and release-candidate workflows, including package lifecycle smoke checks and provenance attestations.
- Added dependency update and security scanning workflows, a suspect-attribution issue template, and public contribution and conduct guidance.
- Added Minisign verification for Windows release updates and recovery for interrupted Windows updates.

### Changed
- Unified summary and analyzer metric keys via `MetricKey`, renamed `Stats.min_ts_ms`/`max_ts_ms` to `min_value_ts_ms`/`max_value_ts_ms` with legacy serde aliases, and extracted `Record::Summary` timeline points in `analyze`.
- Added PresentMon v2 `QPCFrequency` conversion and `CPUStartTime` clock-basis validation, MangoHud per-frame auto-detection (`PerFrame` vs `Sampled`), and a unified `capture_import::import` path for `import-mangohud`.
- Unified `1% low` / `0.1% low` calculation across HUD, ETW collector, and analyzer, stopped overwriting the 2s HUD `1% low` with 30s sample values, and labeled measurement windows (`2s` vs `full window`).
- Split large Windows, Linux, Android, updater, storage, analysis, and ETW modules into smaller components with focused regression coverage.
- Hardened recording verification, update installation and recovery, release identity checks, packaging validation, and desktop shutdown behavior.
- Added public Linux and Android packages, setup guides, release verification instructions, and a dedicated GitHub Pages site.
- Kept recordings and configuration files local while adding explicit package provenance and dependency notices.
- Details: [docs/releases/v0.7.0.md](docs/releases/v0.7.0.md)

## [0.6.21] - 2026-12-08
- Restored **System Access** and **Collection Sources** to the **Data** tab across Windows, Linux, and Android.
- Fixed mutex re-entrancy deadlock when adjusting the graph width slider on Windows.
- Added sampled frame fallback for HUD FPS/frametime when ETW live queue is idle, matched legend colors to series, and clipped long legends cleanly.
- Unified button corner radius and action button sizing across desktop and Android.
- Details: [docs/releases/v0.6.21.md](docs/releases/v0.6.21.md)

## [0.6.2] - 2026-12-07
- Added Compact RTSS-Style HUD with 1 px dark outline, accent colors, font scaling, edge margins, and 0%–100% opacity slider.
- Added visual node-based HUD Graph Builder (`0–16` custom graphs, Line/Area/Bars styles, shared graph panel width) across Windows, Linux, and Android.
- Added dedicated ~60 Hz ETW HUD pacer thread on Windows for smooth real-time frame graphing.
- Fixed Android overlay timestamp key mismatch and aligned Android multi-metric graph rendering with desktop.
- Added rotating internal diagnostic/crash logging (100 MB cap) and one-click log report export.
- Details: [docs/releases/v0.6.2.md](docs/releases/v0.6.2.md)

## [0.6.1] - 2026-12-06
- Refined game detection (`500 ms` enter / `1500 ms` exit, excluding browsers/IDEs/video calls).
- Upgraded Desktop FPS HUD with `0%–100%` opacity, 420-frame history, dual Frametime + FPS graphs, and per-metric customization.
- Improved Android Shizuku connection timeout and retry flow.
- Details: [docs/releases/v0.6.1.md](docs/releases/v0.6.1.md)

## [0.6.0] - 2026-12-05
- Added click-through Desktop FPS HUD (`Ctrl+Shift+F11`) without DLL hooks or process injection.
- Added high-frequency `100 ms` game telemetry mode and fast `.session-library/sidecar_cache.json` indexing.
- Redesigned Android UI with scrollable navigation, collapsible Capture Library, and draggable floating overlay.
- Details: [docs/releases/v0.6.0.md](docs/releases/v0.6.0.md)

## [0.5.1] and Earlier
- See [`docs/releases/`](docs/releases/) for full release notes from `v0.1.0` through `v0.5.1`.
