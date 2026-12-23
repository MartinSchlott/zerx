# Concern: Value Model

## Purpose

- This concern owns `ZerxValue`: the validated dynamic value spanning serde's full data model (including bytes).
- This concern owns the serde bridge — accepting serializable typed values, deserializing borrowed dynamic values into typed data, and serialising dynamic values to serde formats.

## Non-Goals

- This concern does NOT own validation rules or schema shape — see `schema-core`.
- This concern does NOT own JSON Schema representation — see `json-schema`.

## Consumes from

- `errors`: `ZerxError` (structured serialization/deserialization, map-editing and value-navigation failures)
- `schema-core`: `MAX_PARSE_DEPTH` (nesting bound enforced by the serde-in bridge)

## Provides to

- `schema-core`: `JSON Pointer parsing` (shared decoded value paths)

- `schema-core`: `ZerxValue` (the validated dynamic value produced by the parse flow)
- `schema-core`: `Map` (the ordered object map carried inside `ZerxValue::Object`)
- `lua`: `ZerxValue` (the output of `validate_lua`)
- `types`: `ZerxValue` (validated and constant values)
- `json-schema`: `ZerxValue` (literal, default and annotation values)

- `rust-types`: `ZerxValue` (native conversion representation and explicit serde adapter bridge)

## External Contracts

- Borrowed dynamic values MUST expose serde deserialization with structured errors and borrowed string/byte access.

## External Services

None.

## Architecturally Significant Dependencies

- `serde` — the serialization and deserialization traits define the architecture of the bridge; replacing serde would require redesigning this entire concern.

## Constraints

- `ZerxValue` MUST carry these variants: `Null`, `Bool(bool)`, `I64(i64)`, `U64(u64)`, `I128(i128)`, `U128(u128)`, `F64(f64)`, `String(String)`, `Bytes(Vec<u8>)`, `Array(Vec<ZerxValue>)`, `Object(Map)`.
- The serde-in bridge MUST produce `Bytes` only from `serialize_bytes`; zerx MUST NOT coerce number arrays into `Bytes`.
- zerx MUST NOT depend on `serde_bytes`; bytes fidelity via `serialize_bytes` is a documented caller-side contract.
- Signed integers `i8..i64` MUST map to `I64`; `i128` MUST map to `I128`; unsigned `u8..u64` MUST map to `U64`; `u128` MUST map to `U128`; floats MUST map to `F64`; `char` MUST map to a one-character `String`.
- `ZerxValue::from_serialize` MUST accept any `T: Serialize + ?Sized` and return `Result<ZerxValue, ZerxError>`; the `Bytes` variant MUST be produced when the source calls `serialize_bytes`.
- `ZerxValue::from_serialize` MUST refuse input nested more than `MAX_PARSE_DEPTH` containers deep with `PARSE_DEPTH_EXCEEDED`, counting each container; an enum variant's two output containers count as one level.
- Container bounds MUST be checked before further recursion, except a reserved-number candidate MAY defer its own container charge until its shape is known; its children MUST remain depth/frame bounded, and ordinary fallback MUST check every emitted field value, including overwritten duplicates.
- `ZerxValue::from_serialize` MUST bound the total of nested serializer calls, transparent wrappers (`Option`, newtype structs, newtype map keys) included, at three times `MAX_PARSE_DEPTH`, refusing beyond it with `PARSE_DEPTH_EXCEEDED`, because wrappers recurse without adding a value level.
- The serde-in bridge MUST recognize the reserved serde_json number protocol only for a struct named `$serde_json::private::Number`, declaring one field and emitting exactly one field of that same name.
- A confirmed protocol payload MUST emit `serialize_str` directly and contain a strict JSON number lexeme; malformed payloads MUST return `SERIALIZATION_FAILED` with an explicit reserved-number-protocol diagnostic.
- Maps with the reserved key and structs with other names, keys or field counts MUST retain ordinary serialization results, ordering, duplicate handling and errors; probing MUST NOT reject an early field solely for failing the numeric probe.
- A custom Rust type deliberately emitting the exact reserved protocol MUST be interpreted as a number; collision with serde_json's indistinguishable protocol is unavoidable.
- Confirmed number wrappers MUST add no container depth and MUST still consume a serializer frame.
- JSON numbers MUST use the same conversion rules in the payload bridge and importer: representable non-negative integers map to `U64`, negative integers to `I64`, fractions/exponents and wider integers to `F64`; retained negative zero MUST preserve its sign.
- Feature-off native JSON floats MUST retain their bits; arbitrary-precision retained lexemes MUST decode through std parsing to correctly rounded finite `f64` values, preserving `Number::from_f64` input bits in both feature graphs.
- Floating JSON text parsed through zerx's `serde_json` dependency MUST decode to correctly rounded `f64` bits in both feature graphs via `float_roundtrip`; importer and payload conversion MUST agree.
- This text-parsing guarantee MUST NOT cover Values a caller built or misparsed before zerx received them, or the documented bare `-0` limitation.
- Bare JSON `-0` parsed under `arbitrary_precision` MUST remain `U64(0)` because serde_json already lost its sign; feature-off parsed bare `-0` and retained negative-zero lexemes MUST remain negative floating zero.
- `ZerxValue` MUST implement `Serialize`; the `Bytes` variant MUST serialise via `serialize_bytes` to preserve byte fidelity on byte-aware formats and MUST degrade to a number array on JSON.
- Object entries MUST be stored and serialised in insertion order.
- `Map::insert` MUST overwrite the existing value in place for a duplicate key and MUST preserve the insertion position of the first occurrence.
- `From<Vec<u8>>` MUST NOT be implemented for `ZerxValue`; `Bytes` MUST be constructed explicitly to prevent the array/bytes ambiguity.

- Duplicate-rejecting insertion MUST return the rejected value alongside a structured `DUPLICATE_KEY` error and MUST leave existing entries and order unchanged.
- Map removal MUST preserve the relative order of remaining entries; absent lookup or removal MUST return no value without mutation.
- Value pointers MUST use value-owned RFC 6901 parsing, address the root with an empty pointer, and treat object keys literally after decoding.
- Pointer navigation MUST distinguish malformed syntax from missing keys, out-of-range indices and scalar descent using the stable value-pointer error codes and paths.
- Mutable pointer navigation MUST NOT modify the tree before returning a target or on failure.

### Equality and ordered-map access

- `PartialEq` for values and maps MUST retain their Rust semantic comparison independently of schema membership and uniqueness.
- Integer variants MUST compare by exact mathematical value across widths and signs; integers MUST NOT equal floats.
- Floating equality MUST equate signed zeros and MUST leave NaN unequal to every value; values and maps MUST NOT implement `Eq`.
- Bytes MUST compare by content and remain distinct from strings and arrays.
- Arrays MUST compare by position; objects MUST compare by key/value independently of insertion order.
- Representation identity MUST compare exact variants, floating bits and object insertion order recursively, including same-bit NaNs.
- Equality and representation identity MUST use bounded call-stack space on caller-built deep trees.
- Value and map hashing MUST normalize equal integers and floating zeros and combine object entries independently of order.
- Hashing MUST remain depth-bounded; collision decisions MUST use full semantic equality.
- Map lookup MUST use one standard hash-map probe followed by one indexed entry access, without scanning entries.
- For fixed-length keys, map lookup and per-entry incremental construction/overwrite MUST have expected constant work; this MUST NOT be presented as a worst-case bound.
- Each live map key MUST have exactly one ordered entry and one matching index position.
- Successful insertion MUST add exactly one entry and index position; duplicate rejection MUST change neither.
- Ordered removal MUST repair every shifted index position; linear removal work MAY be retained.
- Mutable lookup MUST expose values without permitting key/index invalidation.
- Value accessors, navigation, map iteration and typed deserialization MUST borrow backing storage without copying values or materializing entry lists.
- Map iteration MUST yield borrowed string slices paired with borrowed values in insertion order; key-only and value-only iteration MUST preserve the same borrowing and order.
- The map comparison evidence MUST retain the selected standard-library index's duplicated key storage and IndexMap's lower memory and faster ordered removal; the production index is boxed to keep recursive inline storage small.
- The retained Darwin comparison MUST label the original timing target missed: total lookup growth was 23.9398× for the selected index and 26.2781× for IndexMap; selected build growth was 10.8306×. Cache effects remain a plausible hypothesis, not a proven cause. Full measurements are in `benches/map_bench/REPORT.md`.

### Typed deserialization

- Typed numeric requests MUST accept only numeric variants exactly representable in the requested sign, width and format; rounding, truncation and saturation MUST be refused.
- Numeric deserialization and dynamic numeric dispatch MUST refuse non-finite floats with `DESERIALIZATION_FAILED`.
- Float paths MUST preserve signed zero; integral negative zero MAY become integer zero.
- Dynamic dispatch MUST visit the stored kind without coercion.
- Strings MUST remain strings; character requests MUST require exactly one Unicode scalar.
- Bytes MUST deserialize only through the bytes or byte-buffer path; numeric arrays MUST NOT become bytes and bytes MUST NOT become sequences.
- Sequences and tuples MUST require arrays; maps and structs MUST require objects, including for empty containers.
- Tuple deserialization MUST require the requested length; successful visitors MUST NOT leave sequence elements or map entries unconsumed.
- Unit MUST accept only null; options MUST map null to absence and other values to presence.
- Ignored values MUST be accepted without traversing their contents, including non-finite or deeply nested contents.
- Newtype structs MUST remain transparent.
- Enum deserialization MUST support the serializer's string unit variants and single-key object payload variants with matching payload kinds; unit payloads in objects MUST require null.
- Only map-key deserialization MAY decode stored strings as scalar keys, unit enums or newtypes, using the canonical text emitted by the serializer.
- Numeric keys MUST be finite and use an exact roundtrip spelling; compound key forms unsupported by serialization MUST remain unsupported.
- Typed roundtrip guarantees MUST exclude information discarded by serialization, including colliding key spellings and option states serialized identically to null.
- Deserialization failures MUST use `DESERIALIZATION_FAILED` with root-relative paths through array indices, object keys and enum payload variants.
- Missing struct fields MUST identify their containing object; invalid keys MUST include the key segment.
- Deserialization MUST bound container depth by `MAX_PARSE_DEPTH` and nested calls by three times that limit, including transparent wrappers and newtype keys; exceeding either MUST return `PARSE_DEPTH_EXCEEDED` before recursion.
- Struct and tuple enum payload containers MUST share their variant's charged level, matching serializer accounting.

### Native conversion boundary

- Native owned conversion MUST coexist with the borrowed serde bridge without changing its number protocol or depth bounds.
- Native Bytes MUST use the bytes variant directly; the serde bridge MUST continue to require serialize_bytes for byte fidelity.

## Related Decisions

- `D-serde-value-model`
- `D-buffer-fidelity`
- `D-semantic-value-equality`
- `D-native-type-conversion`
