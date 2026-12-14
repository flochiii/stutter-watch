# Capture record format

Capture files (`.jsonl` and `.jsonl.lz4`) store one JSON-serialized [`Record`](../src/model.rs) per line, tagged with `"type"`.

## Format marker

Every capture file written by current builds starts with a `format` record:

```json
{"type":"format","schema_version":1,"app_version":"0.6.21"}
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
