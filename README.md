# Zerx

Runtime schema validation for Rust data, including bytes and optional Lua input.

The current release is 4.0.0, tagged `v4.0.0`; main is 4.0.2, untagged. It is not published on crates.io; use the git dependency and pin the tag. The previous Rust API line lives on branch `3.x` and receives fixes only.

```rust
use zerx::{Modify, Schema, ZerxValue};

let builder: Schema = zerx::object([
    ("name", zerx::string().min(2).into()),
    ("role", zerx::string().default("guest").into()),
]).into();
let schema = builder.compile()?;
let input = ZerxValue::from_serialize(&serde_json::json!({"name":"Ada"}))?;
schema.check(&input)?;       // borrowed: no defaults, stripping or payload copies
let output = schema.parse(input)?; // owned: inserts the role default
assert_eq!(output.get("role").and_then(ZerxValue::as_str), Some("guest"));
# Ok::<(), zerx::ZerxError>(())
```

Compile once and share `CompiledSchema` across threads. Builders remain infallible and typed; compilation diagnoses invalid definitions, patterns and non-progress recursion. Defaults are checked when parse inserts them; an unused invalid default does not fail import, compile or check. `validate(&serializable)` on a compiled handle serializes once and parses. `validate_lua` also belongs to the compiled handle under the `lua` feature.

`from_value_schema` imports native documents preserving bytes and full-range bounds. `from_json_schema` is an adapter to the same core. Both return builders. Compiled native export preserves representable documents; JSON export returns `Result` and refuses loss. A `buffer()` schema itself exports as `{"type":"string","format":"buffer"}`; refusal of native bytes concerns bytes inside literal, default and example payloads. Runtime predicates and caller stripping are not exported. Checked-fragment collisions retain their documented conservative fail-closed export boundary.

Validation and JSON export preserve zerx 3 behavior for schemas it accepted, including closed objects by default, checked special-type markers, permissive unknown annotations and mathematical schema numeric equality. Rust `ZerxValue::PartialEq` and `Hash` retain their integer/float distinction. This is not a full JSON Schema conformance claim.

Arrays with absent `items` have open rest, including after `prefixItems`. Both imports of `prefixItems` with `items:false` retain zerx 3's exact tuple length when `minItems` is absent or at most the prefix length and `maxItems` is absent or at least that length. Use explicit `items:false` for a closed array without a prefix. Open arrays export `items:{}`. String-keyed Rust map descriptions emit object type and `additionalProperties`, without `format:record` or empty `properties`.

Container nesting is bounded at 100 independently of same-value schema traversal. `from_serialize` and `validate` bound the whole input. `check` bounds what it walks: under the unrestricted vocabulary it accepts open positions (`{}`, open extras) without looking inside, so a deeper value built by hand in Rust can pass there. Ref/union chains have a same-value step guard that restarts at each child position; validation has no total-work cap based on input size. Navigation retains separate budgets. Guard exhaustion returns `PARSE_DEPTH_EXCEEDED` through check, parse, views and Lua rather than a variant mismatch.

Recursive `oneOf`/`anyOf` variants without a constant or enum field that tells them apart can take time exponential in the depth of the value. `check` tests such fields first, wherever the value lists them. `parse` and `validate` follow the order of the schema: declare the distinguishing constant first, or use a discriminator. A `serde_json::Value` sorts object members by name unless its `preserve_order` feature is on, so through `from_json_schema` and `to_json_schema` only a discriminator is independent of the field names.

Schema views provide conservative subvalue navigation, checks and possible-type guidance. Successful child checks do not authorize mutation: edit with value pointers/Map operations and check the whole root. `Map` remains insertion ordered with indexed lookup and borrowed iteration; bytes remain distinct from integer arrays. Borrowed serde deserialization remains available.

Native conversion consumes owned strings and buffers; `&T` conversion borrows its source and produces owned output. Enable `zerx = { path = "...", features = ["derive"] }` to use the optional macro (keep the dependency name `zerx`).

```rust
use zerx::{Bytes, FromZerx, IntoZerx, Zerx};
#[derive(Debug, PartialEq, Zerx)]
struct Message {
    text: String,
    attachment: Option<Bytes>,
}
let document = zerx::schema_for::<Message>()?;
let schema = zerx::from_value_schema(&document)?.compile()?;
let message = Message { text: "hello".into(), attachment: None };
let value = message.into_zerx()?;
schema.check(&value)?;
let recovered = Message::from_zerx(value)?;
assert_eq!(recovered.text, "hello");
# Ok::<(), zerx::ZerxError>(())
```

Native `Bytes` represents a buffer; `Vec<u8>` represents an integer array. Option fields omit None, while standalone Option is nullable. Schema-valid numbers may still fail exact Rust conversion. `consistency_check` checks description, import, compilation, output, schema validity and input conversion; it does not promise universal Rust equality for skipped data, nested Option or unordered collections.

Read [migration notes](docs/migration-zerx-4.md) for breaking changes and limits. [Definition](docs/definition.md), [decisions](docs/decisions.md) and [architecture](docs/architecture/_overview.md) define current intent.

Run `scripts/verify all` for formatting, lint, the Lua/derive feature matrix, isolated arbitrary-precision tests, macro/consumer tests, diagnostic compile failures and the pinned zerx 3 differential fixture. [docs/tests.md](docs/tests.md) defines the verification contract.
