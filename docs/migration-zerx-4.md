# Runtime migration to zerx 4 (unreleased)

These notes describe delivered runtime APIs on `zerx-4`. Package version metadata is unchanged until concept closeout. Native Rust traits/derive remain pending; this is not a release announcement. The historical 3.3.0 import profile does not describe these semantics.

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

Unknown properties remain closed by default. Check rejects closed extras even when parse strip was selected. Parse prestrip/strip runs before required/default processing. Typed extras and open extras are retained. `record(T)` is typed extras without declared properties. Arrays combine prefix and rest; absent items closes rest, shorter prefixes remain valid unless minimum length forbids them. Tuples keep fixed length. All array kinds support uniqueness on the input before child transforms.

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
