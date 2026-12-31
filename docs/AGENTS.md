# Agent Guide for Stutter Watch

Stutter Watch is a local, hook-free stutter flight recorder and frame-time analyzer. This document defines how automated agents should interact with it safely via the Model Context Protocol (`stutter-watch mcp`) or CLI.

## Core Principles

1. **Disabled by default.** Global MCP access is off (`mcp.enabled = false`) until the user explicitly enables it in **Settings → AI Access** (or `config.toml`).
2. **Never elevated.** The MCP adapter (`stutter-watch mcp`) refuses to execute privileged or destructive mutations when running inside an elevated process. If the recorder runs elevated for Kernel ETW, the non-elevated MCP adapter accesses only allowed read-only endpoints and IPC snapshots.
3. **ID-only references.** Captures are referenced strictly by library ID (`captures.list` → `id`), never by arbitrary filesystem paths. Imports (`captures.import_csv`, `captures.import_mangohud`) accept paths strictly inside user-configured `mcp.import_allowlist`.
4. **Privacy by default.** `mcp.redact_private = true` strips window titles, local user directory prefixes, and sensitive paths unless the user explicitly disables redaction.
5. **Evidence over speculation.** Analysis verdicts cite concrete metric keys and timestamps. Treat `"insufficient_data"` as a valid, honest result—do not fabricate causes.

## Permission Tiers

| Tier | Scope flag | Behavior | Example tools |
|---|---|---|---|
| **T0** | `mcp.scopes.read` | Read-only, no dialog | `status.get`, `status.series`, `status.incidents`, `sources.health`, `sources.capabilities`, `captures.list`, `captures.get`, `captures.profiles.list`, `analysis.run`, `analysis.compare`, `analysis.summarize`, `config.get`, `config.validate`, `hud.get`, `privacy.get`, `diagnostics.doctor`, `diagnostics.tail_log`, `diagnostics.self_test` |
| **T1** | `mcp.scopes.additive` | Additive writes/exports | `captures.mark`, `captures.metadata.update`, `captures.regions.set`, `captures.profile.apply`, `captures.import_csv`, `captures.import_mangohud`, `analysis.export`, `export.report_md`, `export.card_png`, `export.bundle_json`, `app.show_panel` |
| **T2** | `mcp.scopes.configure` | Configuration & UI changes (`dryRun` default `true`, diff consent) | `config.patch`, `privacy.set`, `hud.set`, `hud.toggle`, `maintenance.autostart_set` |
| **T3** | `mcp.scopes.destructive` | Destructive/lifecycle (`dryRun` + confirm token + consent) | `captures.delete` (`confirm: "DELETE"`), `maintenance.prune` (`confirm: "PRUNE"`), `maintenance.compress_history`, `maintenance.shutdown` (`confirm: "SHUTDOWN"`) |

## Connecting an MCP Client

Use `stutter-watch mcp print-config --client <claude|cursor|vscode|codex|antigravity>` to generate a ready-to-paste client configuration.

Standard stdio invocation:

```json
{
  "mcpServers": {
    "stutter-watch": {
      "command": "stutter-watch",
      "args": ["mcp", "--stdio"]
    }
  }
}
```

For loopback Streamable HTTP (opt-in only, requires `mcp.allow_http = true` and a configured bearer token):

```text
stutter-watch mcp --http 127.0.0.1:47821
```

## CLI Contract & Exit Codes

All offline read-only commands support `--json` where applicable:

- `0` — Success
- `1` — General error
- `2` — Invalid arguments / usage error
- `3` — Verification/diagnostic degraded or damaged capture detected (`verify`, `doctor`)

Useful read-only commands:
- `stutter-watch doctor --json`
- `stutter-watch verify <file> --json`
- `stutter-watch analyze <file> --format json`
- `stutter-watch compare <before> <after> --format json [--fail-on-regression] [--max-regression-pct 5.0]` (exits with code `3` when p99 frame time regresses beyond threshold)
- `stutter-watch summarize <run1> <run2> ... --format json`

Offline `analyze` verdicts (`src/analysis/verdict.rs`) perform temporal correlation within `±500 ms` / `±2000 ms` around frame-time spikes, include top-process attribution, report real loss/gap counters when known, and localize output across all 10 interface languages.
