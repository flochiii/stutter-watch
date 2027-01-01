# Capture record format

Capture files (`.swlog`, container format `SWLOG2`) store chunked `zstd`-compressed, `ChaCha20-Poly1305`-encrypted streams of JSON-serialized [`Record`](../src/model.rs) lines, each tagged with `"type"`. Legacy `.jsonl` and `.jsonl.lz4` capture files are no longer supported (internal metadata `index.jsonl` and `mcp-audit.jsonl` remain plain JSONL).

## Format marker

Every capture file written by current builds starts with a `format` record:

```json
{"type":"format","schema_version":1,"app_version":"0.7.0"}
```

`RECORD_SCHEMA_VERSION` is currently `1`.

## Legacy and newer captures

- **No format marker (legacy captures):** Captures written before the format marker was introduced are valid, not damaged (`verify` reports `format=legacy` and exits `0`). Because older records may omit loss counters, `analyze` sets `loss_counters_known = false`, adds a limitation, and renders `Source loss: unknown. Completeness: Unknown.` in Markdown.
- **Newer `schema_version`:** If a capture's `schema_version` is greater than `RECORD_SCHEMA_VERSION`, `analyze` emits a warning, sets `loss_counters_known = false`, and continues reading known fields without failing.

## Envelope JSON Schema

[`schema/record.schema.json`](../schema/record.schema.json) defines the JSON Schema (draft 2020-12) for the record envelope: every record is a JSON object with a required `"type"` field from the known variant enum and `additionalProperties: true`. Full per-variant field definitions live in [`src/model.rs`](../src/model.rs).

## Evolving the format

- **Adding fields:** Annotate new fields on existing structs with `#[serde(default)]` so older captures deserialize cleanly. Never use `#[serde(default)]` to turn a missing loss/completeness counter into a false "zero loss" claim.
- **Adding variants:** Append new variants to `Record` in `src/model.rs` and add their snake_case `"type"` name to `schema/record.schema.json`. The `record_schema_envelope_covers_every_variant` unit test fails if the schema and enum diverge.

## Segment index (`index.jsonl`)

To avoid scanning and decompressing every segment when generating time-bounded reports, `logs_dir` may contain an `index.jsonl` file with one JSON object (`SegmentIndexEntry`) per managed capture file:

```json
{"path":"stutter-1735000000000-1234-000001.swlog","first_ts":1735000000000,"last_ts":1735003600000,"records":7201,"compressed_bytes":145280,"protected":false,"modified_ms":1735003600120}
```

- **Fields:** `path` (relative path from `logs_dir` using `/`), `first_ts` and `last_ts` (inclusive timestamp bounds across all valid records, including `Summary.start_ms..=end_ms`), `records` (count of valid records), `compressed_bytes`, `protected`, and `modified_ms`.
- **Safe fallback:** If `index.jsonl` is missing, contains corrupt lines, or has stale size/mtime entries, range selection conservatively includes the affected files from `managed_files` so no data is ever skipped.
- **Rebuilding:** Run `stutter-watch verify --rebuild-index` to rebuild `index.jsonl` atomically from all managed files (including `incidents/` and `protected/`).
