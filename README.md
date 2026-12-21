# Zerx

Runtime schema validation for Rust data, including bytes and optional Lua input.

This checkout on `zerx-4` contains unreleased compiled-schema work. Package metadata remains 3.3.0 until concept closeout; the released 3.3.0 API differs. No zerx 4 release is published. Native Rust traits/derive are pending the next plan.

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

Schema views provide conservative subvalue navigation, checks and possible-type guidance. Successful child checks do not authorize mutation: edit with value pointers/Map operations and check the whole root. `Map` remains insertion ordered with indexed lookup and borrowed iteration; bytes remain distinct from integer arrays. Borrowed serde deserialization remains available.

Read [migration notes](docs/migration-zerx-4.md) for breaking changes and limits. [Definition](docs/definition.md), [decisions](docs/decisions.md) and [architecture](docs/architecture/_overview.md) define current intent.

Run `scripts/verify all` for formatting, lint, Lua on/off tests, isolated arbitrary-precision tests and negative compile API checks. [docs/tests.md](docs/tests.md) defines the verification contract.
