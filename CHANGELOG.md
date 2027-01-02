# Changelog

All notable changes to Stutter Watch are documented here. Full per-release notes live in [`docs/releases/`](docs/releases/).

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and releases follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.8.9] - 2027-01-02

### Changed
- Double-buffered the Windows bottom-left history/rate footer (`STATIC` ID `31`) to eliminate text flicker on ARM64 and x64.
- Bracketed Windows `scroll_host` relayout with `WM_SETREDRAW(FALSE/TRUE)` and synchronous `RDW_UPDATENOW` repaints to eliminate scroll and tab-switch artifacts on ARM64.
- Clamped minimum desktop UI layout scale factor to `0.75`.

### Fixed
- Fixed Windows control ID collision where **Settings** UI scale and HUD opacity controls (`680..=683`) collided with **Data** monitor chart heading and comboboxes (`680..=684`), moving **Settings** controls to `690..=693`.
- Forced immediate repaint of slider edit boxes (`692`, `693`, `648`) and trackbars (`690`, `638`, `647`) when updated from either side.
- Fixed the **Load more** (`145`) button click filter in the Windows analysis workbench (`130..=144` → `130..=145`).
- Details: [docs/releases/v0.8.9.md](docs/releases/v0.8.9.md)

## [0.8.6] - 2027-01-01

### Added
- Encrypted, `zstd`-compressed `.swlog` storage container (`ChaCha20-Poly1305` AEAD, Windows `DPAPI` key sealing, `0600` key file on Linux/Android) across all three platforms while keeping all recorded fields intact inside the container.
- Shared `ui_scale` responsive scaling and Win32 vertical scrolling on **Data** and **Settings** tabs.

### Changed
- Replaced rigid Windows coordinates with a flow-based adaptive layout (2-column to 1-column fallback, header collision protection, non-overlapping HUD sliders and edit boxes).
- Moved **Monitor charts** and log/report buttons (**Open logs**, **24h report**, **Export log report**) from **Settings** to **Data**.
- Updated Cargo dependencies (`zbus 5.19.3`, `zvariant 5.15.3`, `zstd 0.14.6`, `tokio 1.55.1`, `chrono 0.4.46`, `flate2 1.2.0`, `ksni 0.3.9`, `libc 0.2.192`, `toml 1.2.3`).

### Fixed
- Fixed Windows initial window size override (`960 × 680`, min `640 × 460`).
- Passed Android NDK `CC`/`AR`/`RANLIB`/`CFLAGS` in `scripts/build-android-native.py` so `zstd-sys` builds cleanly for Android targets.
- Details: [docs/releases/v0.8.6.md](docs/releases/v0.8.6.md)

## [0.8.5] - 2026-12-31

### Added
- Android `LinearProgressIndicator` (`0–100%`) for APK update downloads and explicit borders on **Check now** / **Update** buttons.

### Changed
- Compact default and vertically resizable minimum window sizes on Windows (`960 × 680`, min `780 × 560`) and Linux (`940 × 660`, min `780 × 540`).
- Set **Present / UI, ms** as the default bottom-left Windows Monitor chart slot (`[CpuRam, DiskLatency, PresentUi, GpuVram]`).

### Fixed
- Routed `monitor_charts` slot changes through `submit_config` so selections persist across updates and restarts.
- Removed `RDW_ERASE` from `RedrawWindow` in `src/panel/layout.rs` to stop white flicker on redraws and slider drags.
- Details: [docs/releases/v0.8.5.md](docs/releases/v0.8.5.md)

## [0.8.4] - 2026-12-31

### Added
- Dynamic Win32 text-width measurement and automatic row wrapping for Windows MCP checkboxes and Defender tip.
- DXGI + PDH VRAM fallback in `src/collectors/gpu_optimus.rs` so Windows reports live VRAM % on hybrid laptops (while dGPU sleeps) and non-NVIDIA GPUs without waking sleeping hardware.

### Changed
- Reorganized Android Settings into four clean rounded cards with a collapsible **Customize overlay & graph nodes** section.
- Switched Linux `check_row` to `TextWrapMode::Wrap` and Linux MCP controls to `horizontal_wrapped`.
- Localized remaining Linux MCP strings, Android HUD/API 36 strings, export footer (`export_footer`), and repeated-run summaries (`run_markdown_localized`) across all 10 languages.

### Fixed
- Fixed Windows Settings **Graph nodes** button overlapping the **VRAM** checkbox row and tightened spacing above the footer bar.
- Fixed **GPU / VRAM** legend and curve colors (`GPU` blue, `VRAM` amber) across `theme.rs` and `render.rs`.
- Details: [docs/releases/v0.8.4.md](docs/releases/v0.8.4.md)

## [0.8.3] - 2026-12-31

### Added
- Windows **GPU / VRAM, %** Monitor chart (`dashboard::Point.values` extended to 10 series).
- Customizable 4-slot Monitor tab chart layout (`monitor_charts` in `config.toml`, **Settings → Monitor charts** selectors on Windows, dynamic legend checkboxes `400..=409`).
- Localized `monitor_charts_heading` and `graph_gpu` across all 10 interface languages.

### Fixed
- Replaced `docs/images/linux-monitor.png` with an unedited native Linux CI capture showing **Resource pressure, %** (PSI) and **GPU / VRAM, %**.
- Fixed Windows post-update relaunch by replacing `powershell.exe -EncodedCommand` with direct native `--wait-pid` relaunch via `WaitForSingleObject`.
- Details: [docs/releases/v0.8.3.md](docs/releases/v0.8.3.md)

## [0.8.2] - 2026-12-31

### Added
- Temporally correlated verdict engine (`src/analysis/verdict.rs`) with `±500 ms` / `±2000 ms` spike windows, top-process attribution, AV/indexer scan detection, thermal clock-drop verification, power/foreground transition hypotheses, and 24 evaluation tests.
- Full 10-language localization for verdict outputs (`verdict_*` keys across all `locales/*.json`).
- `--fail-on-regression` and `--max-regression-pct` (exit code `3`) on `stutter-watch compare`.
- Localized `ⓘ` tooltip next to `Enable local MCP server` explaining client config registration.

### Changed
- Read real `loss_counters_known`, `source_loss`, and `gap_before_ms` counts in `CoverageReport`.
- Added concise `Captured locally with Stutter Watch (no hooks, GPLv3)` footer to exported Markdown reports and PNG cards.
- Removed remaining production `.unwrap()` calls from `stutter-watch` library code (`src/capture_import.rs`, `src/mangohud.rs`, `src/updater/http.rs`).
- Updated `docs/AGENTS.md` and `.github/ISSUE_TEMPLATE/bug_report.yml` placeholder for `v0.8.2`.

### Fixed
- Fixed Windows Settings update banner spacing, `AI Access (MCP)` footer clipping, `T3 ⓘ` alignment, Defender tip wrapping, and missing MCP/Defender localizations.
- Fixed Windows Incidents summary clipping (`45` height `80 → 102`, charts top `330 → 352`).
- Excluded `stutter-watch` / `stutter-watch.exe` from incident CPU/I/O/GPU suspect attribution.
- Repaired broken right borders in `docs/images/android-collage.png`.
- Details: [docs/releases/v0.8.2.md](docs/releases/v0.8.2.md)

## [0.8.1] - 2026-12-21

### Changed
- Updated default `[history]` retention to **7 days (`168` hours)** and ordinary budget to **1 GB (`1_000_000_000` bytes)** in `src/config.rs` and `config.example.toml`.
- Added Windows / Linux / Android platform selectors to GitHub issue templates (`bug_report.yml`, `feature_request.yml`) and concise default-history, Windows Defender exclusion, and MCP tier notes to `README.md`.

### Fixed
- Raised warm-up threshold to `60.0` s and added a 10-minute rolling `RateTracker` in `src/capacity.rs` to eliminate bogus multi-GB/h write-rate spikes after startup.
- Reduced background storage I/O and Defender scan churn by skipping `sync_all()` on ordinary flushes and non-protected incidents (retained for `protected` marks) and throttling full-directory `maintain()` scans to 5 minutes or budget overflow.
- Backed MCP `status.incidents` and `status.series` with on-disk log readers, added read-only `T0` tool `status.report`, and bounded `analysis.run` timelines to keep structured verdicts intact instead of truncating mid-JSON.
- Added `ⓘ` info tooltips explaining MCP `T0–T3` permission tiers on Windows and Linux plus a Defender exclusion hint showing `logs_dir` on Windows.
- Details: [docs/releases/v0.8.1.md](docs/releases/v0.8.1.md)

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
