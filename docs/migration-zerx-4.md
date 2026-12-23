# Migration to zerx 4

Version 4.0.0 is released as git tag `v4.0.0`. Pin the tag; branch 3.x remains unchanged.
Schemas accepted by zerx 3 retain validation, parsed output, diagnostics and JSON
export behavior, with the retained distinctions below. The Rust execution API changes.

## Compile once, then execute

Build a typed Schema, call compile(), and share the resulting CompiledSchema.
check borrows a ZerxValue; parse consumes one; validate serializes once and parses.
validate_lua belongs to the compiled handle under the optional lua feature.
Export is also on the compiled handle and returns Result.

~~~rust
use zerx::{Modify, Schema, ZerxValue};
let builder: Schema = zerx::object([
    ("name", zerx::string().into()),
    ("role", zerx::string().default("guest").into()),
]).into();
let schema = builder.compile()?;
let value = ZerxValue::from_serialize(&serde_json::json!({"name":"Ada"}))?;
schema.check(&value)?; // accepts missing role without inserting it
let parsed = schema.parse(value)?;
assert_eq!(parsed.get("role").and_then(ZerxValue::as_str), Some("guest"));
# Ok::<(), zerx::ZerxError>(())
~~~

A default makes a builder field omittable without optional, as in zerx 3. Invalid
defaults do not fail import, compile or check; parse validates them when inserting.
An explicitly required imported field stays required even with a default.

check never copies payloads, inserts defaults or strips. It rejects extras even
when parse is configured to strip. A refinement sees original input in check and
filled/stripped input in parse, so those operations can disagree. No transformed
copy or virtual default view is built. Without those effects their verdicts agree.
Parsed object fields follow declaration order, then retained extras in input order.

## References, views and values

Replace lazy thunks with reference(name).with_definitions(...), then compile.
Compiled ownership is immutable, Send + Sync and leak-free. Invalid definitions,
patterns, discriminants and non-progress cycles are diagnosed before execution.

parse_delta and immutable replace are removed. Navigate conservatively with
at_pointer/at and SchemaView, edit through ZerxValue pointers or Map, then check
the whole root. A child view's success does not prove root validity; failed checks
do not roll back caller edits.

Map has indexed ordered storage and borrowed iteration returning (&str, &ZerxValue).
Use is_identical for exact representation, bits and order. Rust PartialEq/Hash
retain integer-class-sensitive semantic equality. Schema literals, const, enum,
uniqueItems and discriminants use the zerx 3 mathematical comparison: 1 equals 1.0,
and adjacent large integers remain distinct. number().int() accepts integral floats.

Global policy registration and document/type transforms are removed. Existing
ImportOptions and Vocabulary expose caller-owned restrictions/registered checks;
default import preserves unknown annotations and formats. No new API is required.

## Native Rust types

Describe, IntoZerx, FromZerx and ToZerx connect native Rust data and schemas.
Enable derive for the optional Zerx macro and keep the dependency named zerx.
Bytes represents a native buffer; Vec<u8> remains an integer array. Option fields
omit None, while standalone Option is nullable. Struct descriptions explicitly
close additional properties; map descriptions use schema-valued extras.

Conversions retain exact representability checks and move owned payloads.
consistency_check exposes schema/conversion mismatches; skipped data, nested Option
states and unordered collections do not have a universal Rust roundtrip guarantee.
Native schema import/export preserves representable ZerxValue payloads and bounds.
JSON export refuses native bytes inside literals, defaults and examples; buffer()
itself still exports {"type":"string","format":"buffer"}, reimports as a bytes
schema, accepts Bytes and rejects strings. Other special builders retain zerx 3
checking and marker behavior.

## Retained differences

- A bytes literal formerly exported false; lossless JSON export returns
  export_unsupported at const instead. Native export retains its bytes payload.
- An invalid discriminated-union builder formerly exported false; explicit
  compilation reports invalid_discriminated_union instead.
- Recursive-reference values formerly rejected by schema-step depth accounting
  can now validate within the input-container limit. Containers at depth 100
  pass and 101 fail; same-value traversal has a separate fatal guard.

No ordinary validation-wording exception remains in the differential corpus.
Known cases compare code, path, message, expected and received.

Schemas refused by zerx 3 but representable in 4 remain supported: properties with
schema-valued extras, explicit required plus default, open/typed prefix tails and
large exact bounds. They follow JSON Schema 2020-12 except absent
additionalProperties stays closed. Absent items after prefixItems is open. Both imports of prefixItems with items:false retain zerx 3's exact tuple length when minItems is absent or at most the prefix length and maxItems is absent or at least that length.
Since 4.0.1, native import uses the same exact-tuple rule as JSON import, replacing 4.0.0's shorter-prefix acceptance for these documents.
An array built with prefix_items(..).closed_items() still accepts shorter arrays, but
its export is read back as an exact tuple; set min and max both to the prefix length,
or use tuple(), if the schema has to keep its meaning through export and import. Open rest exports {}.
This is not a complete JSON Schema conformance claim.

Resource exhaustion remains fatal through alternatives, views, defaults and Lua.
Input-size work caps are absent, container depth is independent of reference steps,
and stack/ownership safeguards remain. Exact conversion, Rust equality, Map and
native type APIs are retained. The permanent pinned differential fixture runs in
scripts/verify all; its executable allowances identify the three cases above.
