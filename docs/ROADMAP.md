# Roadmap

This is a direction, not a release schedule. [Issues](https://github.com/flochiii/stutter-watch/issues) track concrete work.

## Available

- Native monitor, data controls, incident charts, and configurable tray preview.
- Click-through ~60 Hz ETW FPS HUD (`Ctrl+Shift+F11`) with automatic game detection and a visual node-based HUD graph builder (0–16 custom graphs).
- Selectable collection lifecycles, recent chart recovery, protected manual capture windows (`-30s / +10s`).
- Lossless chunked `zstd`-compressed, `ChaCha20-Poly1305`-encrypted `.swlog` (`SWLOG2`) history with OS-backed key storage, optional summary mode, retention and disk-space handling, and rotating diagnostic/crash logging.
- One-click privacy-safe Markdown summary (`Copy summary`) and PNG incident card export (`Save PNG card`).
- English defaults and ten interface language catalogs.
- Windows installers and portable builds (x64 and ARM64); Linux desktop packages for X11 and Wayland (x64 and ARM64); Android 10+ Universal and ARM64 builds.
- Capture library, named regions, profiles, PresentMon and MangoHud CSV imports, offline analysis, and before/after comparisons.

## Compatibility work

- Validate a clean-machine Windows build and a wider source/permission matrix.
- Expand real hardware and desktop coverage for the Windows and Linux packages.
- Check long-running resource behavior, disk failures, lock/sleep, updates, and startup.
- Review keyboard access, DPI/multiple displays, and translation quality.

## Further work

- Improve frame correlation and distinguish render work from display timing more precisely.
- Add convenient export and protected-recording management.
- Index longer history without unbounded scans.
- Improve report localization and reproducible performance measurements.
- Expand Linux GPU and desktop integration coverage without waking sleeping devices.

Useful contributions today include a reproducible bug report, translation review, or testing source availability on another GPU. Propose other work through the feature-request form.
