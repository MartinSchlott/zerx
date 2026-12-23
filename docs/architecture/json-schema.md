# Concern: Schema Documents

## Purpose

- This concern MUST own native schema document import/export, the JSON adapter and immutable restrictive vocabularies.

## Non-Goals

- Runtime graph execution MUST remain owned by `schema-core`; consumer-specific conversion semantics MUST NOT enter zerx.

## Consumes from

- `schema-core`: `compiled graph` (native document import/export substrate)
- `types`: `validator contributions` (native and legacy fragments)
- `errors`: `ZerxError` (import/compile/export failures)
- `value-model`: `ZerxValue` (exact native literals and annotations)

## Provides to

- `schema-core`: `Vocabulary` (admitted domain and owned format meanings)

- `rust-types`: `native document import` (description consistency substrate)

## External Contracts

- Native and JSON import MUST return builders for explicit compilation.
- JSON import, validation and export MUST preserve accepted zerx 3 schema behavior, subject to retained lossless export and correctness guarantees.
- Newly representable schemas MUST follow JSON Schema 2020-12 except that absent additionalProperties remains closed.
- Native export MUST retain representable document fidelity; JSON export MUST fail on loss.

## External Services

None.

## Architecturally Significant Dependencies

- `serde_json` defines the public JSON adapter model.

## Constraints

### Documents and import

- Native documents MUST preserve integer classes, full-range exact bounds, bytes and every examples entry.
- Representable documents MUST reach an export/import/compile/export representation-identical fixpoint after stable definition naming.
- Runtime refine predicates and caller stripping MUST remain outside export fidelity.
- JSON export MUST refuse bytes in literal, default and example payloads, out-of-range integers, nonfinite payload floats and every other payload loss.
- Buffer schemas MUST retain the string type and buffer format marker; exporting the schema MUST NOT be confused with exporting a bytes payload.
- JSON payload conversion MUST use the same correctly rounded number interpretation as the serde bridge in both feature graphs.
- Finite float bounds MUST mean the already parsed exact f64 value, without recovery of original decimal precision or arbitrary-precision meaning through f64.
- Native float bounds MUST retain their representation; JSON integer-schema bounds MUST use the integer encoding preserved from zerx 3.
- Exact integer bounds MUST NOT be rounded through floats.
- Bare-negative-zero loss and unchecked noncanonical integer lexemes from upstream AP Numbers MUST remain documented limitations.
- Export MUST merge kind contributions, validator contributions, modifier annotations and nonreserved metadata in that precedence order.
- Repeated bound contributions MUST retain the strictest bound.
- A validator/kind-owned format MUST outrank a differing annotation-only modifier; conflicting checked fragments MUST retain conservative fail-closed export.
- Export metadata MUST NOT override reserved assertions or existing contributions.
- Import MUST validate keyword grammar and reconstruct every consumed assertion, prove it vacuous for the declared type, or refuse it.
- Unsupported applicators MUST remain refused even beside refs; assertions MUST NOT become metadata.
- Root id annotations MAY survive; nested ids and external references MUST be refused rather than rebased.
- Local references MUST resolve in the original definition namespace with single-pass JSON Pointer escaping.
- Document graphs MAY remain unresolved at import; compile MUST reject invalid references and non-progress cycles before execution.
- Nullable Any/Json MUST retain the exported null-alternative wrapper; document-storage shortcuts MUST NOT discard annotations or intrinsic kind markers.
- Bare-ref-plus-null anyOf MUST retain its source union representation so diagnostic paths and native fixpoints remain source-faithful.
- Explicit imported required membership MUST remain required even with a default.
- Defaulted builder fields MUST be omitted from required without needing optional.
- Invalid defaults MUST survive import and compilation and fail only when inserted by parse.
- Properties MUST coexist with schema-valued extras; prefixItems MUST coexist with typed/open/closed rest.
- Without prefixItems, absent items MUST admit domain-valid array elements.
- With prefixItems present, including an empty prefix, absent items MUST leave the rest open.
- Both imports of prefixItems with items:false MUST use exact tuple length when minItems is absent or at most the prefix length and maxItems is absent or at least the prefix length.
- The export of a built closed prefix array that accepts shorter values MUST stay faithful to JSON Schema; its narrowing to an exact tuple on re-import is an accepted limit, outside the roundtrip promise.
- Closed arrays without a prefix MUST export explicit items:false.
- Open array rest MUST export as an empty schema.
- All examples and supported annotations MUST reconstruct without dropping entries.
- Import MUST guard raw document depth before cloning/walking, including unused definitions and embedded payloads.
- Raw document depth MUST be limited to 400 levels; schema/reference traversal and payload depth MUST retain their separate guards.

### Vocabulary and formats

- Vocabulary MUST be an immutable owned value carried by import options and compiled arenas, without global registries.
- Restrictions MUST intersect permissions for types, keywords and formats without redefining their semantics.
- Default vocabulary MUST retain unknown annotation keywords and formats without introducing assertions.
- Explicit caller vocabulary restrictions MAY refuse types, keywords or formats.
- Supported and unknown annotations MUST preserve zerx 3 import/export handling; recognized unsupported assertion keywords MUST remain refused.
- Property names and literal payload keys MUST NOT be interpreted as schema keywords.
- Vocabulary checks MUST scan every schema position, including unused definitions.
- Admitted-domain checks MUST cover descendants even under Any and implicit open extras/items.
- Restricted-domain checks MUST bound caller-built container nesting without native recursion and return fatal `PARSE_DEPTH_EXCEEDED` on exhaustion.
- Registered format predicates MUST be pure Send+Sync checks bound to strings or bytes; existing meanings MUST NOT be replaced.
- Special-type format markers MUST retain zerx 3 meaning; the float format modifier MUST remain an annotation rather than a numeric class.
- Caller strip disposition MUST remain nonserialized, affect parse only for closed extras and be supplied anew on import.
- Forbidden schema keywords MUST remain refused even with strip disposition enabled.

### Fail-closed export boundary

- Nonexpressible runtime-empty constraints such as rejecting nonfinite bounds MUST export false (or nullable null-only) and MUST remain outside the representable-document fixpoint.
- Representable contradictory constraints such as minimum above maximum MUST export faithfully and remain importable; no satisfiability canonicalization is required.
- Colliding checked pattern/format fragments MUST export conservative false (or nullable null-only) even when runtime values can satisfy them; this narrowing MUST NOT be described as runtime unsatisfiability.
- A false root MUST remain bare false without attached definitions or dialect annotation; false import MUST remain refused.
- Vacuous infinite bounds retained by native export MUST roundtrip exactly; JSON export MUST refuse their nonfinite payload rather than silently omit it.

### Profile identity

- The historical zerx-json-schema-import profile 3.3.0 MUST continue to identify the released 3.3.0 rules only.
- Compiled/native semantics MUST NOT be advertised as unchanged profile 3.3.0 semantics.

## Related Decisions

- `D-import-caller-disposition`
- `D-import-fail-closed`
- `D-result-only-lossless-export`
- `D-zerx3-schema-behavior`
