# Capture analysis and comparison

[README](../README.md) · [Data and privacy](DATA_AND_PRIVACY.md)

Open **Incidents → Analysis & comparison** on desktop, or **Library** on Android. Select a recording, give it a session name and application, and save any notes. Search finds saved names, applications and scenes. Capture details can record hardware, operating system, graphics driver and power mode; enter the conditions that applied to that recording, rather than today's configuration.

Enter a target FPS to set the frame budget. Optional **From** and **To** values select a region in milliseconds from the recording's relative start. Give the region a scene name and save it to select again later. Profiles keep selected sources, target FPS and analysis filters. Loading a profile does not silently change recording permissions or enable a privileged provider.

## Frame measurements

The analyzer keeps presentation intervals, CPU frame intervals, frame work and displayed intervals separate. A frame-work duration is not a measurement of when the frame reached the screen. Multiple processes and frame streams are not silently combined; use the process and stream filters to select one population.

Per-frame populations provide nearest-rank p50/p95/p99, a duration histogram, budget overruns and percentile lows. A 1% low is 1000 divided by the mean duration of the slowest `ceil(frame_count × 0.01)` intervals; 0.1% uses `0.001`. FPS uses the frame count and observed coverage, including recorded gaps. Very short captures have correspondingly small tail populations.

Older interval samples and MangoHud recordings with unknown logging cadence retain their available measurements. They do not acquire reconstructed per-frame percentiles or lows. Missing providers, incomplete captures, event losses and downsampled display timelines are identified in the result. Statistics use the retained measurement population before chart reduction.

## Before and after

Select the first capture and choose **Set baseline**, then select another and choose **Compare**. Compare the same scene and time range under comparable conditions. Results show absolute and relative metric differences, separate relative timelines and differences in recorded conditions. Unknown conditions remain unknown. A timing coincidence or a single improved run does not establish a cause.

The evidence timeline includes available CPU, memory, disk, driver, frame, temperature, frequency and recorder-cost measurements. Findings distinguish observations, correlations and insufficient evidence. Frequency reduction alone does not confirm thermal throttling; explicit platform thermal status or provider throttle flags are shown separately.

## Import and export

Desktop **Import capture** accepts documented MangoHud CSV and PresentMon legacy/v2 CSV columns. CSV files are read locally, validated within size and row limits, and left unchanged. Relative timestamps remain relative. PresentMon variants that require an unavailable clock conversion are rejected with an explanation. No external capture program is started.

Android detailed traces retain their original archives. Derived frame analysis requires an exact application/process selection and an available FrameTimeline schema; Android 12 or later is required for FrameTimeline. Standard access and unsupported devices may lack these measurements.

Export a versioned JSON report, Markdown or PNG. Desktop exports appear in the recording directory's `exports` folder. Sharing exports omit local annotations and process/stream identifiers; local library annotations remain private. Review any artifact before sharing it.

```sh
stutter-watch import-capture capture.csv
stutter-watch analyze recording.swlog --target-fps 120 --format markdown
stutter-watch analyze recording.swlog --start-ms 10000 --end-ms 40000 --format json --output analysis.json
stutter-watch compare before.swlog after.swlog --format png --output comparison.png
stutter-watch library --query "loading"
stutter-watch verify
stutter-watch verify recording.swlog --json
```

By default, analysis skips malformed lines and truncated `.swlog` (`SWLOG2`) chunk tails while reporting skipped records and incomplete segments in warnings and the integrity counters; pass `--strict` to fail on the first damaged record. `verify` is strictly read-only (when files are passed explicitly, it neither reads nor creates `config.toml`) and exits with `0` when every checked capture is intact, `3` when any capture is damaged (corrupt lines, truncated tail, empty file, or undecodable format), `1` when a file cannot be opened (missing file or permission denied), and `2` on invalid CLI arguments (`clap`); missing an incident header is not treated as damage because rotated segments normally start with session, sample, or summary records. Loss counters are unknown for captures without a format marker (see [Format](FORMAT.md)).

## Optional diagnostic sources

The **Apply sources** control applies selected recording sources explicitly. Additional desktop diagnostics are disabled by default:

```toml
[diagnostics]
hard_faults = false
task_delays = false
sensors = false
```

Windows hard-fault events use documented ETW and need suitable permissions. Missing thread/process lifetime mappings remain unattributed. Linux task waits use the kernel's taskstats interface when delay accounting and permissions allow it; the application does not change kernel settings. Read-only hardware sensors depend on the device and driver, and runtime-suspended devices are skipped. Linux frame analysis uses imported recordings where a live provider is unavailable.
