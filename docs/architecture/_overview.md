# Architecture Overview

This file defines the topology of `docs/architecture/`. Every concern file in this directory MUST be listed below; every entry below MUST point to an existing concern file. Concern-to-concern edges live in the concern files' `Consumes from` / `Provides to` sections, not here.

## Concerns

- [`value-model.md`](value-model.md) — the `ZerxValue` dynamic value spanning serde's full data model.
- [`schema-core.md`](schema-core.md) — builder compilation, immutable execution, check/parse and conservative schema navigation.
- [`types.md`](types.md) — the type catalogue (basic, complex, special) and the pluggable validators.
- [`json-schema.md`](json-schema.md) — native documents, fallible JSON adaptation, vocabulary and `$defs`/`$ref`.
- [`errors.md`](errors.md) — the structured, machine-readable `ZerxError` model.
- [`lua.md`](lua.md) — the optional `lua` feature: zerx-owned Lua input types and schema-directed validation.
- [`rust-types.md`](rust-types.md) — native Rust descriptions, owned and borrowed conversions, and optional derive.

## System Seams

- Serde boundary — owned by `value-model` (serializable typed data in; typed deserialization and any serde format out).
- JSON Schema boundary — owned by `json-schema`.
- Lua data boundary (`lua` feature) — owned by `lua`.
- Native Rust type boundary — owned by `rust-types`.
