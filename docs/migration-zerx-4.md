# Migration to zerx 4 (unreleased)

These notes describe delivered runtime and native Rust APIs on `zerx-4`. Package version metadata is 4.0.0 after concept closeout. Native Rust traits/derive are included; this is not a release announcement. The historical 3.3.0 import profile does not describe these semantics.

## Build, compile, check and parse

Before: `schema.validate(&input)` on a builder executed validation. Now compile explicitly once; execution/export belongs to `CompiledSchema`.

```rust
use zerx::{Modify, Schema, ZerxValue};
let builder: Schema = zerx::object([
    ("name", zerx::string().into()),
    ("role", zerx::string().default("guest").optional().into()),
]).into();
let compiled = builder.compile()?;
let input = ZerxValue::from_serialize(&serde_json::json!({"name":"Ada"}))?;
compiled.check(&input)?;
let parsed = compiled.parse(input)?;
assert_eq!(parsed.get("role").and_then(ZerxValue::as_str), Some("guest"));
let _ = compiled.validate(&serde_json::json!({"name":"Ada"}))?;
# Ok::<(), zerx::ZerxError>(())
```

Check borrows and never inserts defaults or strips. Parse owns input and moves retained buffers; its refinements observe transformed children. Check refinements see original values. Required wins over defaults: missing required fails even when a default exists; mark fields optional when omission should receive a default. Explicit null never means absent. Existing object key order survives, defaults append in schema order.

Unknown properties remain closed by default. Check rejects closed extras even when parse strip was selected. Parse prestrip/strip runs before required/default processing. Typed extras and open extras are retained. `record(T)` is typed extras without declared properties. Arrays combine prefix and rest. Without prefixItems, absent items admits domain-valid elements, including when uniqueItems is present. With prefixItems present (including empty), absent items closes rest; this retains a deliberate narrowing relative to JSON Schema. Use explicit items:false for a closed array without a prefix. Shorter prefixes remain valid unless minimum length forbids them. Tuples keep fixed length. All array kinds support uniqueness on the input before child transforms.

Integer class accepts integer variants only; `number().int()` rejects F64(1.0). Number accepts integers and finite floats; `format("float")` narrows to finite F64. Semantic equality collapses integer widths, distinguishes integers/floats, equates float zeros and leaves NaN unequal. `is_identical` compares exact variants/bits/order. Map iteration now yields borrowed `(&str, &ZerxValue)` pairs; key/value convenience iteration also borrows.

## Explicit recursion

Before: lazy thunks captured schemas and resolved at runtime. Now register explicit definitions and references, including forward references:

```rust
use zerx::{reference, Modify, Schema};
let node: Schema = zerx::object([
    ("name", zerx::string().into()),
    ("next", reference("Node").optional()),
]).into();
let compiled = reference("Node").with_definitions([("Node", node)]).compile()?;
# Ok::<(), zerx::ZerxError>(())
```

Nested definitions merge into the root namespace; conflicts are compile errors. Duplicate/unresolved names and non-progress cycles fail at compile. Nullable/ref unions preserve source union representation where collapsing a bare reference would lose source diagnostic paths; runtime meaning is equivalent. Deep builder payloads fail at compile instead of first-use/export fallback. Refine and custom validators require pure Send+Sync predicates. `Validator::native_schema` can contribute exact native payloads; the existing JSON fragment interface remains available.

## Native documents, vocabulary and JSON

```rust
use zerx::{from_value_schema, from_value_schema_with, FormatBinding, ImportOptions, Vocabulary, ZerxValue};
let document = ZerxValue::from_serialize(&serde_json::json!({"type":"string"}))?;
let compiled = from_value_schema(&document)?.compile()?;
let native = compiled.to_value_schema()?;
let _json = compiled.to_json_schema()?;
let vocabulary = Vocabulary::standard()
    .with_format("local-id", FormatBinding::String, |value| {
        value.as_str().is_some_and(|text| text.starts_with("id:"))
    })?;
let options = ImportOptions { strip_unknown: false, vocabulary };
let _ = from_value_schema_with(&native, &options)?.compile()?;
# Ok::<(), zerx::ZerxError>(())
```

Vocabulary restrictions intersect admitted types, keywords and formats without redefining their semantics. Null/type restrictions apply recursively under Any and implicit open children. Unknown schema keywords and unknown formats (including x-prefixed formats) fail closed; supported annotations and x-annotation keys remain available. Unused definitions are scanned too. Caller `strip_unknown` affects object properties during parse, never forbidden schema keywords, and is not serialized.

Native export retains literal/default/annotation buffers, integer classes, exact full-range bounds and all examples. Annotated Any children remain explicit schemas in array rest and object extras; unannotated Json children retain their format marker. Nullable Any/Json retains its anyOf-null export wrapper. These document distinctions do not change navigation dominance: unconstrained annotated Any/Json views remain Open within the admitted domain. Representable native documents reach a stable fixpoint. JSON export is fallible: bytes, unrepresentable integers and nonfinite payloads produce structured refusal instead of null/false substitution. Under isolated arbitrary-precision serde_json, representable integer lexemes can retain the full range; the standard graph refuses beyond its range.

The old 2^53-bound refusal is retired: finite float bounds mean their already parsed f64 value and are compared exactly. Integral float bounds stay floats on export. This does not recover source decimal precision: a parsed 9007199254740993.0 can already represent 9007199254740992.0. Both graphs preserve correctly rounded float bits; upstream bare -0 sign loss and unchecked noncanonical AP integer lexemes remain documented limitations.

Three export boundaries differ. Nonexpressible runtime-empty constraints such as rejecting NaN bounds export false, which is not importable. Representable contradictions such as minimum 5/maximum 3 export those constraints and are importable. Colliding checked fragments can be satisfiable (patterns ^a and b$ accept ab) yet conservatively export false because one keyword cannot carry both; this retained limitation is outside the fixpoint promise. A false root carries no definitions/dialect. Annotation-only format hints yield to validator/kind formats (email plus date-time hint exports email); checked-format collisions still fail closed. Vacuous infinite bounds retain exact native values and native fixpoints; JSON export refuses them rather than omitting them.

## Navigation and mutation

Before: parse_delta parsed a schema position and replace rebuilt/revalidated an immutable tree. Both are removed. A view is now read-only and conservative:

```rust
use zerx::{Position, Schema, ValueType, ZerxValue};
let compiled = Schema::from(zerx::object([("name", zerx::string().into())])).compile()?;
match compiled.at_pointer("/name")? {
    Position::Open(view) | Position::Described(view) => {
        view.check(&ZerxValue::String("Ada".into()))?;
        assert!(view.possible_types()?.contains(ValueType::String));
    }
    Position::Excluded => panic!("declared property is navigable"),
}
let mut value = ZerxValue::from_serialize(&serde_json::json!({"name":"Ada"}))?;
*value.pointer_mut("/name")? = ZerxValue::String("Grace".into());
compiled.check(&value)?;
# Ok::<(), zerx::ZerxError>(())
```

For adding/removing keys, navigate to the parent and use Map get_mut/try_insert/remove; duplicate rejection returns the rejected input. Failed root check does not undo mutation. Clone/stage first when transactions are needed. Value pointer error codes and paths stay stable; helpers moved to value.rs. Schema navigation separately treats canonical overflowing array indices as Excluded; object keys such as 01 remain literal keys. Invalid pointer syntax fails before walking.

Views share the original arena/reference/vocabulary context. Parent alternatives merge as anyOf only when descending; a terminal child's own oneOf/refine remains intact. Empty path check equals root check. Views have no parse/default/export operations. Match Position to obtain the view; Position itself only forwards navigation. Possible types are conservative, not a satisfiability solver. Queries have depth, work and entry budgets and return errors rather than partial answers.

## Removed policies and retained Lua

Global policy registration, SQL rewrites, document/type transforms and external deref are removed. Import documents under a fixed owned vocabulary or assemble the intended schema explicitly; external normalization belongs to the caller. No legacy semantics adapter remains. `ImportOptions` carries only vocabulary and caller strip disposition.

Under feature lua, `validate_lua` moves from Schema to CompiledSchema. It still disambiguates tables and byte strings using the compiled graph and runs owned parse. Lua feature-off behavior and dependency policy remain unchanged; zerx owns no Lua runtime handles.


## Native Rust types and owned conversion

Historical 3.x: conversion used `ZerxValue::from_serialize` and borrowed serde deserialization; Rust schema derivation was not provided. Both serde operations remain available independently. Native types implement Describe, IntoZerx and FromZerx; the blanket Zerx trait combines them. ToZerx supplies borrowing support and the blanket IntoZerx for references. Ordinary owned delegation needs only IntoZerx; add ToZerx only when borrowing is requested. Rc/Arc require it for the shared-owner fallback.

The `derive` feature is default off. Enable it on the dependency named `zerx`; generated paths use `::zerx`. No renamed-dependency discovery is provided. The optional macro crate alone directly uses syn, quote and proc-macro2.

```rust
use zerx::{Bytes, FromZerx, Ignored, IntoZerx, Zerx};
#[derive(Debug, PartialEq, Zerx)]
#[zerx(name = "example/Packet~v1", rename_all = "camelCase")]
struct Packet {
    display_name: String,
    payload: Bytes,
    note: Option<String>,
}
let packet = Packet {
    display_name: "Ada".into(), payload: Bytes::from(vec![1, 2]), note: None,
};
let copied = (&packet).into_zerx()?; // source remains usable
let moved = packet.into_zerx()?;    // strings and buffers move
assert_eq!(copied, moved);
assert!(moved.get("note").is_none());
let document = zerx::schema_for::<Packet>()?;
let schema = zerx::from_value_schema(&document)?.compile()?;
schema.check(&moved)?;
let recovered = Packet::from_zerx(moved)?;
assert_eq!(recovered.payload.as_slice(), &[1, 2]);
let _ = Ignored::from_zerx(copied)?; // sink only: no Describe/IntoZerx
assert!(matches!(vec![1_u8, 2].into_zerx()?, zerx::ZerxValue::Array(_)));
# Ok::<(), zerx::ZerxError>(())
```

String/Bytes storage moves in both owned directions and through nested derived fields where shape permits. Vec element payloads move; changing the element representation does not promise reuse of the outer Vec allocation. Unique Rc/Arc can unwrap and move; shared owners may copy. Borrowed str/slices/references produce owned output and have no owned FromZerx implementation. Cow input conversion produces owned data. Borrowed serde reads remain the path for borrowed typed destinations.

Manual implementations can use the same schema-fragment helpers and registration context:

```rust
use zerx::{Describe, DescribeContext, SchemaIdentity, ZerxError, ZerxValue};
struct Label;
impl Describe for Label {
    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::declaration(module_path!(), "Label")
    }
    fn describe(ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        ctx.register_named(Self::schema_identity(), |_| Ok(zerx::string_schema()))
    }
}
let document = zerx::schema_for::<Label>()?;
zerx::from_value_schema(&document)?.compile()?.check(&ZerxValue::String("ok".into()))?;
# Ok::<(), zerx::ZerxError>(())
```

Description is fallible. Named definitions reserve identity before describing children, supporting recursion through refs. Public names use declared names or `zerx(name)`, with length-delimited type/const arguments; lifetimes do not affect schemas. Module provenance is retained for reuse and diagnostics, not emitted names. Same-name declarations from different modules fail with `schema_definition_collision`, even if structurally equal; use explicit names to disambiguate. Refs escape `/` and `~` once. Manual implementations must supply equally stable identities and use the shared context for nested description.

## Field hooks, enum shapes and attributes

Requiredness and schema/conversion hooks belong to traits, so aliases and fully qualified Option fields behave identically. Describe supplies field_required/field_schema; output uses to_field; input uses from_absent/from_field. Standalone Option accepts null; a field of Option<T> uses T's schema, omits None, reads absent as None, and passes present values through T. Explicit null in an Option<String> field is rejected. An Option<Option<String>> field preserves present null as Some(None); standalone nested Option collapses Some(None) and None to null. Custom field implementations must keep all hooks consistent.

Unit structs and () represent null, newtypes are transparent, tuple structs/arrays/tuples have fixed lengths, and named structs are closed objects. Unit-only enums use strings. Mixed enums use a string for unit variants and one-key objects for data variants. `zerx(tag = "kind")` selects internal tagging for unit and named variants only; tuple/newtype variants are rejected.

Supported options: container name/rename_all and enum tag; field/variant rename/skip; field serde plus schema. rename_all accepts snake_case, camelCase, PascalCase, SCREAMING_SNAKE_CASE, kebab-case, lowercase and UPPERCASE. On enums it renames variants; named payload fields use their own rename. Explicit rename wins. Unsupported placements/options, empty or duplicate options, invalid tags, wire-name collisions and all-skipped enums fail compilation. Skipped fields default on input and disappear from schema/output; skipped variants cannot convert. Borrowed-reference fields cannot derive owned input conversion.

An explicit foreign-field adapter retains the serde bridge and requires a schema function:

```rust
use zerx::{DescribeContext, Zerx, ZerxError, ZerxValue};
#[derive(Debug, PartialEq, serde::Serialize, serde::Deserialize)]
struct Foreign { code: i64 }
fn foreign_schema(ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
    Ok(zerx::object_schema(
        vec![("code".into(), ctx.describe::<i64>()?)], vec!["code".into()],
    ))
}
#[derive(Zerx)]
struct Envelope {
    #[zerx(serde, schema = foreign_schema)]
    foreign: Foreign,
}
let recovered = zerx::consistency_check(Envelope { foreign: Foreign { code: 7 } })?;
assert_eq!(recovered.foreign.code, 7);
# Ok::<(), Box<dyn std::error::Error>>(())
```

Adapter fields are required unless skipped; adapter plus skip is invalid. The caller must ensure the supplied schema matches serde output. Consistency helpers expose mismatches at the Check stage; they cannot guarantee arbitrary caller schema honesty. Generated decoding uses public map_into_entries to consume ordered object entries; the doc-hidden __private::serde export supplies generated adapter bounds and is not a stable caller API.

## Correspondence limits and consumer delegation

Integers describe exact bounded integer classes. FromZerx reuses B2 exact numeric conversion and can accept exact integral F64 even though integer schemas reject F64. f32/f64 descriptions admit numbers, including integers; schema-valid integers beyond the target's exact representability may fail conversion. Nonfinite numeric output is refused. Char uses one Unicode scalar, Vec<u8> a byte-bounded integer array, Bytes a native buffer, and ZerxValue any admitted value.

String-keyed HashMap and BTreeMap descriptions use only type:object and schema-valued additionalProperties; format:record and empty properties are omitted. Record builders and document format markers retain their meaning.

Sets describe unique arrays. Output refuses Zerx-equality collisions and input refuses duplicates under target Rust equality, rather than silently discarding elements. HashMap/HashSet schema documents are deterministic; runtime ordering is not promised. Skipped fields lose data to Default. No universal Rust roundtrip guarantee covers these limits or standalone nested Option.

`consistency_check` consumes a Rust value and returns its recovered type after Describe → import → compile → IntoZerx → check → FromZerx. `consistency_check_value` checks schema-valid native input before owned conversion. Errors carry the failed stage and underlying structured error.

Lattice-facing wrappers can delegate fallible description and owned conversion while keeping their own value-domain restrictions, target resolution, Conversion context and withdrawal rules. Zerx adds no consumer context, Lattice dependency or claim that consumer blanket impls are coherent. Standalone Option/null and () do not become valid Lattice values by delegation. Borrowed consumer reads retain the serde bridge or consumer-owned APIs; no other project is changed here.

## Validation resource limits

The public container nesting bound remains 100. References and union/oneOf steps on the same input no longer consume that container depth. An internal guard bounds same-value transitions (1024), restarting for every child/value position rather than accumulating across siblings. Validation has no fixed total-work cap and does not reject valid values solely for their size; this applies to check, parse, views, defaults and Lua. Navigation retains its separately bounded depth, work and entries. Exhaustion returns PARSE_DEPTH_EXCEEDED immediately, including through variants, compile-time default validation, SchemaView alternatives and Lua candidate selection. It cannot count as a mismatching branch. Recursive values with 64 containers and several reference/variant steps per container are supported on the 2 MiB debug stack.

Restricted-domain Any/Json and implicit open positions also guard caller-built deep values with an iterative domain walk. Caller-held recursive Clone/Drop/Debug/Serialize limitations remain as tracked in docs/bug.kanban.md.
