# Decisions

This file lists the project's binding design decisions. Entries are normative and review-hardened. Decisions enter the register only when promoted from a Concept Closeout or a Plan's Doc Update step. Entries may be moved to the Superseded section when replaced, or removed entirely when no longer relevant.

## Active

### D-compiled-schema-execution

**Decision:** We assemble cheap typed schema builders and execute an explicitly compiled immutable node-id arena, not a lazy thunk graph or synchronized runtime cache.
**Rationale:** Shared validation requires leak-free recursive ownership and immutable Send+Sync execution.
**Consequence:** Typed builders and universal modifiers MUST remain; type-specific methods MUST remain inherent so foreign methods fail to compile.

### D-buffer-fidelity

**Decision:** We carry bytes as a first-class `ZerxValue` bytes variant fed by serde's native `serialize_bytes`, not by coercing JSON-style number arrays, and zerx does not depend on `serde_bytes`.
**Rationale:** Serde's data model already includes bytes; coercing `[u8]` arrays would mask data-shape bugs and undermine strict-by-default.
**Consequence:** Callers who need a `Vec<u8>` to arrive as bytes MUST emit it through serde's bytes path themselves (a documented caller-side contract); how a buffer crosses JSON Schema is stated in `docs/architecture/json-schema.md`.

### D-lua-schema-directed

**Decision:** We validate Lua data through a schema-directed `validate_lua` that resolves Lua ambiguity (table → array vs object/record, byte string → string vs buffer) using the compiled schema arena, with zerx owning the Lua input type (`zerx::lua::LuaValue`) behind a `lua` feature; we do not depend on `mlua` or carry Lua host handles in `ZerxValue`.
**Rationale:** The Lua sibling runtime exposes only data (no functions, coroutines, or userdata) at its boundary, and the schema already carries the array-vs-object and string-vs-buffer distinction, so validation and disambiguation are a single pass.
**Consequence:** The `lua` feature adds no external dependency; the Lua input is an owned acyclic tree, so `validate_lua` needs no data-value cycle guard; the dependency runs consumer → zerx, never the reverse.

### D-operation-specific-strictness

**Decision:** We reject unknown properties by default and distinguish borrowed checking from explicitly stripping owned parsing, not couple transformation to validation or default to permissive objects.
**Rationale:** The validation boundary must catch injected fields while callers can deliberately transform owned inputs.
**Consequence:** Borrowed checks MUST reject closed extras; parse-only stripping MUST NOT change exported validity constraints. Defaulted builder fields MUST be omittable without making explicitly required imported fields optional.

### D-serde-value-model

**Decision:** `ZerxValue` is a serde value over serde's full data model including bytes, not modelled on `serde_json::Value` (serde minus bytes), and carries no host-opaque layer.
**Rationale:** The "bastard" is exactly what serde models but JSON discards; buffers must be first-class without being made JSON-clean first.
**Consequence:** `ZerxValue` is a single serde-bridgeable layer with full roundtrip through any serde format; the Lua input type is separate, not a `ZerxValue` layer.

### D-result-only-lossless-export

**Decision:** Fallible operations return structured Result errors, with rejected insertion input recovery and fallible lossless JSON export, not throwing APIs or substituted export payloads.
**Rationale:** Rust ownership requires recovery of rejected insertion values; native document fidelity precludes infallible lossy JSON export.
**Consequence:** Fallible operations MUST return structured Result errors without panicking/Option twins; duplicate-rejecting insertion MUST return its rejected value alongside the error. Lookup absence remains a lookup result. JSON export MUST refuse loss.

### D-serde-foundation

**Decision:** Zerx is built on `serde` + `serde_json` + `regex` (full `regex` crate, 1.x) as core dependencies; we do not pursue a zero-dependency posture.
**Rationale:** The serde data model is the premise of the library, and `regex` is required for the arbitrary-pattern validator.
**Consequence:** Where `regex` is used is stated in `docs/architecture/types.md`; `serde_bytes` and Lua crates stay out (`D-buffer-fidelity`, `D-lua-schema-directed`).

### D-import-caller-disposition

**Decision:** We select unknown-property stripping through caller-owned import options, not schema keywords or global registry policies.
**Rationale:** Schema documents describe validity; caller transformations must not redefine portable assertions.
**Consequence:** The disposition MUST remain nonserialized and MUST be supplied again on import; it MUST NOT heal forbidden schema keywords.

### D-import-fail-closed

**Decision:** We refuse recognized assertions that cannot be reconstructed, not silently replace them with permissive metadata or fallback schemas.
**Rationale:** Supported assertions need enforceable meaning while the owner-preserved zerx 3 behavior includes deliberate standard deviations.
**Consequence:** Recognized assertions MUST be enforced, vacuous for the declared type, or refused. Unknown annotations MUST remain distinct from unsupported assertions; compatibility deviations and retained newer representations MUST follow `D-zerx3-schema-behavior`.
**Scope:** docs/architecture/json-schema.md

### D-semantic-value-equality

**Decision:** We use integer-class-sensitive semantic comparison for Rust value equality, not representation equality or cross-class numeric coercion.
**Rationale:** Native consumers require consistent equality independently of integer storage width and object insertion order.
**Consequence:** Rust value equality and hashing MUST retain the same relation; schema membership MUST follow `D-zerx3-schema-behavior`. Representation-sensitive assertions MUST use identity.
**Scope:** docs/architecture/value-model.md, docs/architecture/rust-types.md

### D-zerx3-schema-behavior

**Decision:** We preserve zerx 3 schema validation and JSON export behavior alongside retained zerx 4 capabilities, not replace existing schema semantics with a stricter language or general standard conformance.
**Rationale:** The owner's compatibility rule binds consumer documents independently of the Rust execution architecture.
**Consequence:** Schema membership and uniqueness MUST preserve mathematical numeric equality independently of Rust value equality. Newer representable schemas and retained correctness fixes MUST follow the contracts in `docs/architecture/json-schema.md` and `docs/architecture/schema-core.md`.
**Scope:** docs/architecture/types.md, docs/architecture/json-schema.md, docs/architecture/schema-core.md, docs/architecture/lua.md

### D-native-type-conversion

**Decision:** We derive native schema documents and conversions together, not a schema-only derive paired with an implicit serde blanket.
**Rationale:** The owner-approved native field contract must agree across description, output and input, including contextual optional fields.
**Consequence:** Native field behavior MUST remain trait-driven; serde adaptation MUST remain explicit at the foreign-type boundary.
**Scope:** docs/architecture/rust-types.md, docs/architecture/value-model.md

### D-stable-definition-names

**Decision:** We compose public definition names from declared names and stable argument identities, not runtime Rust type-name strings or encounter-order numbering.
**Rationale:** Reusable public documents require deterministic generic names and diagnosable declaration collisions across modules.
**Consequence:** Description MUST retain collision provenance without using it as an implicit public namespace; naming rules belong to `docs/architecture/rust-types.md`.
**Scope:** docs/architecture/rust-types.md

### D-graph-sharing-schema-views

**Decision:** We navigate with graph-sharing entry-set views, not reconstructed documents or synthetic executable child schemas.
**Rationale:** The accepted subvalue interface must preserve reference context without recompilation or inventing transformation semantics.
**Consequence:** Views MUST retain their original graph and vocabulary; their query-only capability boundary belongs to `docs/architecture/schema-core.md`.
**Scope:** docs/architecture/schema-core.md

### D-conservative-schema-projection

**Decision:** We use bounded conservative subvalue projection, not exact existential projection or inherited parent exclusivity.
**Rationale:** Owner-accepted navigation favors predictable on-demand work while whole-value validity remains the value owner's responsibility.
**Consequence:** Projection MUST retain reached local constraints without importing conditions of departed parents; it MUST NOT imply mutation validity.
**Scope:** docs/architecture/schema-core.md

## Superseded

### D-modifier-composition

**Decision:** We represent a schema as one concrete `Schema` value — an enum kind plus a shared modifier/validator carrier, fronted by typed builder structs — not as a `Box<dyn SchemaType>` trait-object tree and not as a bare enum without typed builders.
**Rationale:** Programmatic assembly needs one uniform cloneable value (which forces type erasure), an enum gives cheap exhaustive matching for export, and typed builders make type-specific methods like `.min()` uncallable on the wrong type at compile time.
**Consequence:** Universal modifiers MUST reach every builder through one blanket trait and type-specific validators MUST stay inherent to their builder; the representation, dispatch and ownership rules live in `docs/architecture/schema-core.md` and `docs/architecture/types.md`.
**Superseded by:** `D-compiled-schema-execution`

### D-strict-by-default

**Decision:** Object validation rejects unknown properties by default (`unknown_property`), with relaxing explicit via `.passthrough()` or `.strip()`; we do not default to permissive object validation.
**Rationale:** Rejecting unknown keys at the validation edge is a security boundary that catches typos and injected fields.
**Consequence:** Three modes (`strict`/`passthrough`/`strip`) govern unknown keys; mode setters keep the runtime mode and the exported `additionalProperties` in sync.
**Superseded by:** `D-operation-specific-strictness`

### D-result-only-api-with-insert-recovery

**Decision:** Fallible operations return structured errors through `Result`, not throwing or parallel safe/throwing APIs; duplicate-rejecting map insertion additionally returns its rejected input.
**Rationale:** Rust's `Result` and `?` provide one idiomatic failure path; rejected insertion must preserve caller ownership without embedding values in the shared error model.
**Consequence:** Every fallible public operation MUST return `Result<_, ZerxError>`, except `Map::try_insert`, which MUST return `Result<(), (ZerxError, ZerxValue)>`. No panicking or `Option`-returning twin MAY be added. Absence from map lookup, mutable lookup or removal is a lookup result, not an operation failure. JSON Schema export remains infallible by design.
**Superseded by:** `D-result-only-lossless-export`

### D-import-unknown-caller-policy

**Decision:** The disposition of unknown properties on JSON Schema import is a caller-side option in `ImportOptions`, not a schema keyword, vendor extension, or named registry policy.
**Rationale:** JSON Schema is a validation vocabulary, not a transform vocabulary; `additionalProperties: false` says unknown properties do not belong, and whether that means reject or remove is the caller's choice — encoding it in the document would make a portable schema carry zerx-specific meaning.
**Consequence:** Import-time behaviour that is not a statement about validity MUST enter through `ImportOptions` and MUST NOT be introduced as an `x-`-prefixed keyword; such an option MUST NOT be encoded into the exported document and MUST be re-supplied on every import; it stays orthogonal to `policy` so it composes with any registered policy.
**Scope:** docs/architecture/json-schema.md, docs/architecture/policy.md
**Superseded by:** `D-import-caller-disposition`

### D-result-only-api

**Decision:** Every fallible operation returns `Result<_, ZerxError>`; we provide no throwing variant and do not mirror Zex's `parse`/`safeParse` split.
**Rationale:** Rust's `Result` and `?` collapse Zex's dual API into one idiomatic path.
**Consequence:** Every fallible public operation MUST return `Result` with no panicking or `Option`-returning twin; JSON Schema export is infallible by design (`docs/architecture/json-schema.md`).
**Superseded by:** `D-result-only-api-with-insert-recovery` — preserves the result-only API with rejected insertion input recovery.
