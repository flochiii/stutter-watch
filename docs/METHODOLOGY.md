# Measurement Methodology

Stutter Watch prioritizes traceable, honest numbers over guesses.

## Key Metrics
- **Frame time (`ms`):** Time interval between consecutive frames or sampled work windows. The capture format distinguishes `PerFrame` providers from `Sampled` snapshots.
- **`1% low` / `0.1% low`:** Computed from the worst 1% / 0.1% of frame intervals using a unified helper across HUD, collector, and analyzer. The measurement window is labeled explicitly (`2s` rolling window in the live HUD vs. full capture window in offline analysis).
- **Candidate attribution:** A correlation between a frame-time spike and a high DPC/ISR, disk latency, memory pressure, or CPU/GPU sample indicates a **candidate cause**, not proof of causality.

## Statistical Comparisons
When comparing repeated runs (`summarize` / `evaluate_run_difference`):
- Independent runs are summarized with **median**, **min**, and **max**—runs are never pooled into a fake single sample.
- A deterministic bootstrap 95% confidence interval and minimum detectable effect (MDE) flag differences that fall **within noise**.

## Deterministic Verdicts & Coverage
Every verdict (`schema/verdict.schema.json`) reports:
- **Coverage:** frame sample count, system sample count, presence of DPC/GPU/disk channels, and skipped damaged records (`corrupt_lines`).
- **Evidence citations:** metric keys, values, and timestamps.
- **Contradictions:** overlapping signals that weaken a single-cause claim.
- **`insufficient_data`:** returned explicitly when telemetry cannot support a reliable conclusion.
