# Product Definition: Zerx

## Vision

- Zerx exists to validate real-world data in Rust at runtime — including data that is not JSON-clean (binary buffers, Lua values from sibling runtimes, PostgreSQL JSONBs) — against schemas assembled programmatically as runtime values.
- It serves Rust programs, and the AIs that drive them, that must validate dynamic data whose shape is not known at compile time and that need that validation to roundtrip through JSON Schema.
- Zerx is the Rust sibling of Zex; it reuses Zex's ideas, not its TypeScript constraints.

## Scope

- The product covers runtime validation of dynamic values against schemas that are built, cloned, sliced, and extended at runtime.
- The product covers bidirectional JSON Schema (Draft 2020-12) export and import, carrying non-JSON types through format markers.
- The product covers validation of non-JSON-clean values: binary buffers (with MIME) natively, and Lua values via schema-directed validation under an optional feature.
- The product MUST support native schema documents, optional restrictive caller-owned vocabulary and lossless fallible JSON adaptation.

- The product MUST support native Rust schema description and owned conversion, with optional derivation.

## Non-Goals (product-level)

- Zerx MUST NOT provide compile-time type inference from schemas.
- Zerx MUST NOT be a derive-macro field validator — that ground is owned by `validator` and `garde`.
- Zerx MUST NOT localise error messages; messages are English-only.

## Features

- `Runtime schema assembly` — schemas are values built from runtime data and composed via `omit`, `partial`, and `extend`.
- `Dynamic value access` — values MUST support ordered map editing, RFC 6901 read and mutable access, and typed deserialization.
- `Dynamic value validation` — explicitly compiled schemas MUST check borrowed values or parse owned values; the serde convenience MUST serialize once and parse.
- `Field defaults` — missing defaulted builder fields MUST be omittable; owned parsing MUST validate defaults when inserting them.
- `Non-JSON-clean validation` — buffers and Lua data values validate without first being made JSON-clean.
- `Strict validation` — unknown object properties are rejected by default; relaxing is explicit.
- `Bidirectional JSON Schema` — schemas export to and import from JSON Schema, with format markers preserving non-JSON types.
- `Schema navigation` — conservative reusable subvalue views MUST support borrowed checks and possible-type guidance; whole-value mutation MUST be validated at the root.
- `Restricted import` — callers MAY restrict admitted types, keywords and owned formats; default import MUST preserve unknown annotations and formats.
- `Bounded input` — deep or cyclic input, values and JSON Schema documents are refused with a structured error, never by a stack overflow.

- `Native Rust types` — fallible description and conversion MUST connect Rust data to native values, with explicit numeric and roundtrip limits.

## Entities

- `Schema` — a runtime-built, cloneable schema builder.
- `CompiledSchema` — an immutable executable schema shared between operations and threads.
- `SchemaView` — a conservative description of a subvalue position.
- `Vocabulary` — the admitted schema language and value domain.
- `ZerxValue` — a validated dynamic value spanning serde's full data model.
- `Rust schema identity` — a stable name and provenance for reusable native type descriptions.
- `Bytes` — a native Rust buffer distinct from an integer array.
- `ZerxError` — a structured, machine-readable validation failure.
- `Validator` — a pluggable constraint attached to a schema (e.g. `min`, `regex`).
- `Modifier` — a schema attribute that composes across types (e.g. `optional`, `default`, `describe`).

## Success Criteria

- The product is successful when non-JSON data is first-class: buffers (with MIME) validate and roundtrip through format markers, and Lua data values validate via schema-directed disambiguation, without first being made `serde_json`-clean.
- Representable native schema documents MUST reach an exact export/import/compile/export fixpoint, including recursive references and native literals; JSON export MUST fail on loss instead of substituting payloads. Runtime predicates and caller stripping remain outside document fidelity.
- The product is successful when strict mode catches typos and rejects unexpected fields at runtime by default.
- The product is successful when any `T: Serialize` validates directly and any `ZerxValue` serialises to any serde format.
- The product is successful when schemas are built, cloned, sliced (`omit`/`partial`), and extended at runtime.
- The product is successful when schemas hand off to LLMs/tool-use as JSON Schema and their output, including Lua data from sibling runtimes, validates.

- Typed values MUST roundtrip through dynamic values with equal results when their serialization preserves their information and numeric values are exactly representable.

- Native Rust values MUST satisfy their descriptions when conversion succeeds; exact numeric representability, nested optional states, skipped data and unordered container order MUST have explicit documented limits.
