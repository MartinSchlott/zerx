# Concern: Rust Types

## Purpose

- This concern MUST own native Rust schema description, owned conversions and optional derivation.

## Non-Goals

- Runtime schema execution MUST remain owned by `schema-core`.
- Native document interpretation MUST remain owned by `json-schema`.
- Borrowed serde deserialization MUST remain owned by `value-model`.
- Consumer operation contexts and withdrawal syntax MUST NOT enter native conversion.

## Consumes from

- `value-model`: `ZerxValue` (native conversion representation and explicit serde adapter bridge)
- `schema-core`: `compiled graph` (consistency checking of described values)
- `schema-core`: `MAX_PARSE_DEPTH` (bounded structural description)
- `json-schema`: `native document import` (description consistency substrate)

## Provides to

None.

## External Contracts

- Describe MUST produce fallible native schema documents with stable named definitions.
- IntoZerx and FromZerx MUST consume owned input; borrowing conversion MUST remain available through ToZerx and references.
- Zerx MUST be implemented by one blanket implementation over the three native description/conversion traits.
- DescribeContext MUST support manual registration with the same identity and collision rules as derivation.
- Consistency helpers MUST distinguish description, import, compilation, output conversion, validation and input conversion failures.

## External Services

None.

## Architecturally Significant Dependencies

- `syn`, `quote` and `proc-macro2` define the syntax-processing boundary in the optional derive crate; the root runtime MUST NOT directly depend on them.
- `serde` defines the explicit foreign-field adapter boundary; native fields MUST NOT require serde conversion.

## Constraints

### Identity and documents

- Named definitions MUST use the declared or explicitly overridden base name, never Rust runtime type-name strings.
- Type and const arguments MUST receive deterministic unambiguous length-delimited identity encoding, including nested arguments; lifetimes MUST NOT change schemas.
- Public names MUST omit module provenance; reuse identity and collision diagnostics MUST retain declaration and argument provenance.
- Registration MUST reserve identity before descending so repeated recursive definitions emit references.
- Distinct origins claiming the same emitted name MUST fail with both origins and that name, even for equal schema bodies.
- Reference emission MUST escape JSON Pointer tokens exactly once.
- Structural description MUST enforce the shared depth bound.
- String-keyed map descriptions MUST use object type and schema-valued additionalProperties, omitting the record format marker and empty properties.

### Conversion and correspondence

- Owned strings, buffers and nested payloads MUST move storage where representation permits; borrowed conversion MAY copy to produce owned output.
- Shared-owner conversion MUST attempt ownership recovery and MAY copy when another owner remains.
- Ordinary owned conversion MUST NOT require the borrowing helper unless shared ownership requires its fallback.
- Numeric conversion MUST reuse the serde bridge's exact conversion rules rather than define a second numeric policy.
- Integer descriptions MUST retain exact bounds and accept mathematical integers; float descriptions MUST admit numbers while exposing exact representability gaps.
- Nonfinite numeric output MUST be refused.
- Standalone Option MUST be nullable; field hooks MUST describe its inner schema, omit None, read absence as None and convert present values through the inner type.
- Field behavior MUST be trait-driven, including aliases, rather than inferred from macro syntax.
- Struct descriptions MUST state closed additional properties explicitly; map descriptions MUST retain schema-valued extras.
- Nested Option, skipped data and unordered collection order MUST NOT carry a universal Rust roundtrip guarantee.
- Bytes MUST represent a buffer; Vec of bytes MUST remain an integer array with byte bounds.
- Unit MUST represent null; Ignored MUST accept any input through FromZerx only.
- Set output MUST refuse collisions under Zerx equality; set input MUST refuse duplicates under target Rust equality.
- Map and set schema documents MUST be independent of runtime iteration order.

### Derivation

- Derive MUST remain optional and disabled by default.
- Unit-only enums MUST use strings; mixed enums MUST use external tagging unless explicit internal tagging is selected.
- Internal tagging MUST support unit and named payloads and refuse tuple/newtype payloads.
- Unsupported attributes, invalid placements and wire-name collisions MUST be diagnosed at compilation.
- Skipped fields MUST default on input and disappear from output/schema; skipped variants MUST fail conversion explicitly.
- Foreign-field serde conversion MUST require an explicit schema; callers MUST ensure it describes the adapter's output.
- Consistency checking MUST expose adapter/schema disagreement rather than promise arbitrary caller schemas are correct.

## Related Decisions

- `D-buffer-fidelity`
- `D-result-only-lossless-export`
- `D-serde-foundation`
- `D-semantic-value-equality`
- `D-native-type-conversion`
- `D-stable-definition-names`
