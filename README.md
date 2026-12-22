# Zerx

Runtime schema validation for Rust data, including bytes and optional Lua input.

This checkout on `zerx-4` contains unreleased compiled-schema work. Package metadata is 4.0.0; the released 3.3.0 API differs. No zerx 4 release is published. Native Rust traits and optional derive are available in this checkout.

```rust
use zerx::{Modify, Schema, ZerxValue};

let builder: Schema = zerx::object([
    ("name", zerx::string().min(2).into()),
    ("role", zerx::string().default("guest").optional().into()),
]).into();
let schema = builder.compile()?;
let input = ZerxValue::from_serialize(&serde_json::json!({"name":"Ada"}))?;
schema.check(&input)?;       // borrowed: no defaults, stripping or payload copies
let output = schema.parse(input)?; // owned: inserts the optional role default
assert_eq!(output.get("role").and_then(ZerxValue::as_str), Some("guest"));
# Ok::<(), zerx::ZerxError>(())
```

Compile once and share `CompiledSchema` across threads. Builders remain infallible and typed; compilation diagnoses invalid defaults, definitions, patterns and non-progress recursion. `validate(&serializable)` on a compiled handle serializes once and parses. `validate_lua` also belongs to the compiled handle under the `lua` feature.

`from_value_schema` imports native documents preserving bytes and full-range bounds. `from_json_schema` is an adapter to the same core. Both return builders. Compiled native export preserves representable documents; JSON export returns `Result` and refuses loss. Runtime predicates and caller stripping are not exported. Checked-fragment collisions retain their documented conservative fail-closed export boundary.

Imported arrays without `items` or `prefixItems` admit domain-valid elements. A present `prefixItems` (even empty) still closes the rest when `items` is absent; use explicit `items:false` for a closed array without a prefix. String-keyed Rust map descriptions emit object type and `additionalProperties`, without `format:record` or empty `properties`.

Container nesting is bounded at 100 independently of same-value schema traversal. Ref/union chains have a same-value step guard that restarts at each child position; validation has no total-work cap based on input size. Navigation retains separate budgets. Guard exhaustion returns `PARSE_DEPTH_EXCEEDED` through check, parse, views and Lua rather than a variant mismatch.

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

Run `scripts/verify all` for formatting, lint, the Lua/derive feature matrix, isolated arbitrary-precision tests, macro/consumer tests and diagnostic compile failures. [docs/tests.md](docs/tests.md) defines the verification contract.
