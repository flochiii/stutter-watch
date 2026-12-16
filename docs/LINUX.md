# Stutter Watch for Linux

[Docs](README.md) · [Getting Started](GETTING_STARTED.md) · [Releases](https://github.com/flochiii/stutter-watch/releases/latest)

Download Debian, RPM, AppImage or portable tar packages from [Releases](https://github.com/flochiii/stutter-watch/releases/latest). Supported architectures: `x86_64` (`amd64` / `x64`) and `aarch64` (`arm64`), glibc 2.35 or later. The desktop runs on X11 and Wayland; compositor integrations expose different capabilities.

![Monitor](https://raw.githubusercontent.com/flochiii/stutter-watch/main/docs/images/linux-monitor.png)

## Install

- Debian/Ubuntu: `sudo apt install ./stutter-watch_0.6.21_amd64.deb` (or `_arm64.deb`)
- Fedora: `sudo dnf install ./stutter-watch-0.6.21-1.x86_64.rpm` (or `.aarch64.rpm`)
- AppImage: make `stutter-watch-0.6.21-linux-x64.AppImage` (or `-linux-arm64.AppImage`) executable, then open it. Keep it at a stable path if you enable autostart. If FUSE is unavailable, use `./stutter-watch-0.6.21-linux-x64.AppImage --appimage-extract-and-run`.
- Verify downloads against `SHA256SUMS.txt` (`sha256sum -c --ignore-missing SHA256SUMS.txt`).

Run the desktop entry or `stutter-watch`. Closing the window leaves the recorder running; Quit stops it and flushes pending writes. Open it again to restore the last ten minutes. Desktop packages do not enable autostart automatically. Enable or disable it on the **Settings** tab.

Configuration: `$XDG_CONFIG_HOME/stutter-watch/config.toml` (default `~/.config/stutter-watch/config.toml`). Recordings: `$XDG_STATE_HOME/stutter-watch/logs` (default `~/.local/state/stutter-watch/logs`). An explicit `--config PATH` keeps relative log paths beside that configuration. Removing the package preserves these files.

## Shared features and platform sources

Windows and Linux share protected bookmarks, compressed history, configurable collection, automatic annotations, reports, ten languages, and local MangoHud CSV import. On either platform, choose **Import MangoHud CSV** on Incidents or run `stutter-watch --config PATH import-mangohud finished.csv`. MangoHud logging is configured by the user. Imported FPS and frame time use a relative timeline; they are not silently correlated with system timestamps.

![Collection settings](https://raw.githubusercontent.com/flochiii/stutter-watch/main/docs/images/linux-data.png)

Linux reads CPU, memory, disks, processes and pressure stalls from procfs. GPU coverage depends on readable DRM fdinfo/sysfs, permissions and driver support. Sleeping or unconfirmed GPUs are not queried for detailed sensors. Missing measurements remain unavailable. PSI identifies time waiting for resources; high CPU utilization alone does not prove a stutter.

Windows-only providers (ETW Present API work, DPC/ISR and Win32 window probes) do not exist on Linux. Their controls explain that limitation. No synthetic FPS or substituted zero is reported for an unavailable provider. MangoHud import is available on both platforms; its CSV measures a different source from ETW.

The tray uses StatusNotifierItem. Some GNOME desktops require an AppIndicator extension; without a tray host, the window and recorder continue working. X11 shortcuts use passive grabs. Wayland shortcuts require desktop support for the GlobalShortcuts portal and may prompt for approval. Wayland does not provide one universal foreground-window API, and the compositor controls overlay placement, topmost behavior and click-through. Auto-show or HUD features can therefore be unavailable or limited; manual target selection remains available where the UI provides it. The Data tab reports integration availability. Missing foreground or overlay support does not establish why a game window is occluded.

## Build

On Ubuntu 22.04 or later, install Rust 1.97.1 and the development packages listed in `.github/workflows/linux.yml`, then run `cargo build --locked --release`. Package with `python3 scripts/package-linux.py`; this additionally requires `dpkg-deb`, `rpmbuild`, and `mksquashfs`. Builds collect third-party licenses and record the exact source commit and binary digest.

The Linux desktop uses an OpenGL renderer. System graphics, X11/Wayland and keyboard libraries remain supplied by the distribution; driver libraries are never bundled. AppImage users need these desktop libraries too: on Ubuntu, `sudo apt install libx11-6 libxkbcommon0 libxkbcommon-x11-0 libwayland-client0 libegl1 libgl1`. Translation catalogs and Noto font subsets are embedded for offline use.

Stutter Watch is licensed under the **GNU General Public License v3.0** (`GPL-3.0-only`); see `LICENSE` and `THIRD_PARTY_NOTICES.md`.
