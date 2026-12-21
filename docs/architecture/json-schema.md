# Concern: JSON Schema

## Purpose

- This concern owns bidirectional JSON Schema (Draft 2020-12): export from `Schema` and import back to `Schema`.
- This concern owns the format markers (`buffer`, `record`, `json`, `jsonschema`, `uri`, `url`) that carry non-JSON types through pure-JSON tools.
- This concern owns `$defs`/`$ref` tracking for shared/recursive subschemas and the memoised lazy placeholders that let progressing cycles survive the roundtrip.

## Non-Goals

- This concern does NOT own the import policy pipeline for external sources — see `policy`.
- This concern does NOT define the types it serialises — see `types`.

## Consumes from

- `schema-core`: `Schema` (schema value that export reads and import reconstructs)
- `types`: validator `json_schema()` fragment contributions (per-validator JSON Schema keyword maps merged during export)
- `types`: type constructors (the builder/constructor surface import reconstructs)
- `errors`: `ZerxError` (structured import failure)
- `value-model`: `ZerxValue` (literal, default and annotation values)
- `types`: `kind payloads and literal equality` (read by export and import)

## Provides to

- `policy`: `from_json_schema_inner` (core import walk the pipeline wraps, carrying the caller's unknown-property disposition)
- `policy`: `import document depth bound` (raw-document bound applied to transform inputs and outputs)

## External Contracts

- `Schema::to_json_schema()` — infallible export producing a Draft 2020-12 JSON Schema document (`serde_json::Value`).
- `Schema::to_json_schema_with(opts: &ExportOptions)` — same, with optional `$schema` dialect URI injection.
- `from_json_schema(&serde_json::Value) -> Result<Schema, ZerxError>` — fallible import of a Draft 2020-12 JSON Schema document back into a `Schema`.
- The JSON Schema import profile `zerx-json-schema-import`, defined under *Constraints* in *Profile `zerx-json-schema-import`*, is the named dialect external specifications cite.

## External Services

- (none)

## Architecturally Significant Dependencies

- `serde_json` — the JSON value model used by all exported documents and validator fragment contributions.

## Constraints

### Profile `zerx-json-schema-import`

- The profile `zerx-json-schema-import`, version `3.2.7`, MUST mean the import rules of this file as released in zerx 3.2.7, applied by `from_json_schema` with no policy and no strip disposition.
- The unreleased working tree MUST additionally apply the non-progress cycle rejection below; released profile 3.2.7 accepted those cycles. This stricter rule MUST take profile effect only in the later release that names it.
- The profile identifier is a citation name and MUST NOT be used as a `$schema` URI.
- A profile version MUST be the zerx release whose rules it names; a later release MUST NOT be assumed to implement a profile version until this section names that release.
- A schema document conforms to the profile only when that release's `from_json_schema` imports it without error; a document that release's import refuses is outside the profile, not partially supported.
- An assertion keyword MUST be consumed, vacuous or refused under *Assertion keyword coverage*; the refused applicators are listed under *Import fallibility and error codes*.
- A keyword that is neither an assertion nor a reconstructed annotation MUST be carried as `meta` and MUST NOT affect validation.
- The format markers MUST select kinds as stated under *Format-marker kind mapping*; `buffer` denotes raw bytes, a meaning generic JSON Schema validators do not share.
- An absent `additionalProperties` on a regular object MUST mean strict, as stated under *`additionalProperties` import shapes*.
- Integer and number bounds MUST follow the `minimum`/`maximum` rules under *Assertion keyword coverage*; these limit schema bounds, not payload values.
- An exported document MUST NOT be assumed to re-import as an equal schema: *Fail-closed export* nodes export as `false` or null-only, and refinements and caller-side modes are not exported.
- An import through a policy (`policy`) or with a strip disposition MUST NOT be described as this profile, because it changes what a document means.

### Export pipeline order

- The export of a `Schema` node MUST follow this fixed merge order: (1) base kind keywords, (2) validator fragment keywords, (3) modifier annotation keywords, (4) `meta` extension keys.
- A validator fragment MAY refine a base keyword, such as `type: integer` over `type: number`.
- The `format` modifier MUST NOT overwrite a semantically meaningful `format` key produced in step (1) or (2) (kind markers and validator-contributed formats take precedence).
- `meta` entries MUST be skipped when the key is export-reserved or already present in the output map.
- Repeated bound fragments of one node MUST export the tightest value: the largest `minLength`/`minItems`/`minimum` and the smallest `maxLength`/`maxItems`/`maximum`, because the runtime enforces every validator.
- On a `type: integer` node, an integral float `minimum`/`maximum` within the `i64`/`u64` range MUST export as the equal JSON integer, so the export re-imports (the import refuses float literals of magnitude 2^53 or more on integer nodes); bounds outside that range keep their strict-side float, and `type: number` nodes and fractional bounds export unchanged.

### Fail-closed export

- A node whose runtime accepts no value JSON Schema keywords can express MUST export as `false`, or as `{"type":"null"}` when it carries `nullable`, which the runtime accepts before any other check. The import refuses `false`, so such a node does not round-trip (`D-import-fail-closed`).
- This applies to a validator that accepts nothing (a NaN bound, a `+∞` minimum, a `-∞` maximum), a `Literal` whose constant JSON cannot hold, a `DiscriminatedUnion` in the `Invalid` state, a node carrying a builder-value defect (`schema-core`), and two different `pattern` or `format` fragments on one node, which one keyword cannot carry.
- A non-finite bound that forbids nothing (`-∞` minimum, `+∞` maximum) MUST export no keyword.

### Per-kind base schemas and format markers

- `Any` → `{}` (no keywords).
- `String` → `{"type":"string"}`.
- `Number` → `{"type":"number"}`.
- `Boolean` → `{"type":"boolean"}`.
- `Null` → `{"type":"null"}`.
- `Enum(set)` → `{"enum":[…]}`.
- `Literal(c)` → `{"const":<value>}` when JSON can hold `c` (finite floats, integers within the `i64`/`u64` range, no bytes); otherwise the fail-closed export applies.
- `Object(body)` → `{"type":"object","properties":{…},"required":[…],"additionalProperties":<mode>}`, with `required` omitted when no field is required.
- `Array(item)` → `{"type":"array","items":<exported item>}`.
- `Record(value)` → `{"type":"object","format":"record","properties":{},"additionalProperties":<value or true>}`.
- `Tuple(items)` → `{"type":"array","prefixItems":[…],"items":false,"minItems":n,"maxItems":n}`.
- `Union(variants)` → `{"anyOf":[…]}`.
- `DiscriminatedUnion(body)` → `{"oneOf":[…],"discriminator":{"propertyName":<key>}}` while its discriminator state is valid; an `Invalid` state takes the fail-closed export.
- `OneOf(variants)` (crate-internal, built only by import) → `{"oneOf":[…]}`.
- `Buffer` → `{"type":"string","format":"buffer"}` (`contentMediaType` added by `mime` modifier).
- `Uri` → `{"type":"string","format":"uri"}`.
- `Url` → `{"type":"string","format":"url"}`.
- `Json` → `{"format":"json"}`.
- `JsonSchema` → `{"type":"object","format":"jsonschema"}`.

### `required` rule

- A field MUST be included in `required` if and only if the object is not partial, the field is not `optional`, and the field has no `default`.
- A partial object (`partial()`), or one with no required field, MUST omit the `required` key.

### Object mode → `additionalProperties` mapping

- `Strict` → `additionalProperties: false`.
- `Strip` → `additionalProperties: false`; strip runtime behaviour is not representable in JSON Schema, so a `strip` schema re-imports as `strict`.
- An import-time strip disposition is not encoded in the exported document and MUST be re-supplied on every import.
- `Passthrough` → `additionalProperties: true`.

### `record(any())` shorthand

- When the record value schema is a plain `Any` (no modifiers, no validators), the export MUST emit `additionalProperties: true`; otherwise the exported value schema is used.

### `nullable` representation

- A schema with `nullable` set MUST export as `{"anyOf":[<core schema>,{"type":"null"}]}`.
- The `<core schema>` carries all base, validator, and modifier keywords of the node; the nullable wrap is the outermost node.

### `example` modifier

- The singular `example` modifier MUST export as the Draft 2020-12 `"examples"` array with one element.

### `$defs`/`$ref` and lazy identity

- Every `Lazy` schema that does not take the fail-closed export MUST be exported as `{"$ref":"#/$defs/<id>"}` at its usage site and as a top-level `$defs` entry.
- `$defs` ids MUST be assigned in encounter order; all clones of the same `lazy` share one id.
- The placeholder-first registration protocol MUST be used: insert an empty object `{}` into `$defs` before resolving the thunk, so cyclic schemas terminate rather than recurse infinitely.
- A `lazy` whose resolution fails MUST export its `$defs` entry as `false`, because it rejects every value at runtime and the `{}` placeholder would accept everything.
- Modifier annotations and the nullable wrap MUST still be applied to the outer `$ref` node (a `lazy` may carry its own modifiers).

### Infallibility

- `to_json_schema` and `to_json_schema_with` MUST be infallible and MUST return `serde_json::Value` directly (no `Result`).
- An annotation value (`default`, `examples`, `meta`) that JSON cannot hold MUST export as `null` instead of failing, to preserve infallibility.
- A `const` MUST NOT be exported through that fallback; a constant JSON cannot hold takes the fail-closed export, because a stand-in value would be accepted where the literal rejects it.

### Export-reserved keyword set

- The `meta` step MUST NOT write any keyword the export itself writes, `$defs` or `$schema`.
- Every assertion keyword of the import coverage table MUST also be export-reserved, so `meta` can never emit an assertion.
- `$id` is not reserved: a root `$id` round-trips as `meta`.

### Import pipeline order

- Every node MUST first pass, in this order: (1) boolean schema, (2) non-object guard, keyword-value grammar check, nested-`$id` refusal and `type` parsing, then (4) the `allOf`/`not` refusal, which also applies to a `$ref` node.
- The base MUST then come from the first matching step: (3) `$ref`, (5) nullable `anyOf` collapse, (6) union or discriminated union, (7) `enum`/`const`, (8) format-marker kinds, (9) `type` dispatch, object reconstruction included.
- Every node MUST finish with the `[T, "null"]` `.nullable()`, (10) annotation/modifier reconstruction, (11) the assertion coverage check, then `meta` routing of the remaining keys.
- A node with `$ref` MUST skip steps 5–9 and proceed to step 10.
- `type` parsing MUST run on every object node, `$ref` nodes included, so a malformed `type` is never skipped.

### `type` import

- An absent `type` MUST impose no type restriction; a node with no other base-producing keyword and no unconsumed assertion keyword imports as `any()`.
- A single string naming one of the seven Draft 2020-12 types MUST import as that type; `integer` imports as `number().int()`.
- A `type: "array"` node without `items` or `prefixItems` MUST import as `array(any())`, which admits exactly the elements the source admits; its sibling array keywords are enforced or refused as on any array node.
- An array of exactly two distinct type names, one of them `"null"`, in either order, MUST import as the non-null type with `.nullable()` applied, keeping that type's sibling constraints.
- `.nullable()` from a type array MUST be applied only to a base built by format-marker or `type` dispatch; a base from `$ref`, `anyOf`/`oneOf` or `enum`/`const` MUST NOT receive it, so `null` passes there only where the members admit it.
- An unknown type name, an empty array, an array holding a non-string or a duplicate, and any `type` that is neither a string nor an array MUST raise `IMPORT_MALFORMED`.
- Every other well-formed type array (one element, two non-null names, three or more names) MUST raise `IMPORT_UNSUPPORTED`; only a single type name or `[T, "null"]` is accepted, even where zerx could represent the form.
- `integer` MUST be treated as a subset of `number` wherever type sets are compared.

### Assertion keyword coverage

- The assertion keywords are the Draft 2020-12 core, applicator and validation keywords that constrain instances. Each MUST be classified by the instance types it applies to: any type (`type`, `enum`, `const`, `allOf`, `anyOf`, `oneOf`, `not`, `if`, `then`, `else`, `$ref`, `$dynamicRef`), string, number (integer included), array, or object.
- Every assertion keyword on an imported node MUST be consumed by the branch that reconstructs the node, vacuous, or refused with `IMPORT_UNSUPPORTED`; an assertion keyword MUST NOT reach `meta` (`D-import-fail-closed`).
- A keyword MUST count as vacuous only when the node declares a `type` that admits none of the instance types the keyword applies to; an untyped node has no vacuous keywords.
- The unsupported applicators MUST stay refused even where they would be vacuous.
- Each reconstruction branch MUST consume exactly the keywords it rebuilds into the schema; a keyword the branch reads but does not enforce MUST NOT count as consumed.
- An object node MUST refuse a `required` name that is not a key of `properties`, because the reconstructed object would not require an undeclared key.
- A tuple node MUST refuse `minItems` above, or `maxItems` below, the number of `prefixItems`; bracketing values are consumed.
- On an `items` array node, `uniqueItems: true` MUST import as `unique_items()` and `uniqueItems: false` MUST be consumed as a no-op.
- On a `prefixItems` tuple node, `uniqueItems: true` MUST raise `IMPORT_UNSUPPORTED`, because zerx has no unique tuple; `uniqueItems: false` is consumed.
- A tuple MAY import narrower than its source: `prefixItems` with `items:false` reconstructs a fixed-length tuple, although the source also accepts shorter arrays. This is a named narrowing under `D-import-fail-closed`.
- An imported `pattern` MAY accept less than ECMA-262 does where the ECMA and `regex` crate dialects disagree (`\D`, `\W`, `\s`, `\S`, `\b`, `\B`): it matches only what both accept (`types`). This is a named narrowing under `D-import-fail-closed`.
- A consumed keyword whose value violates the Draft 2020-12 grammar MUST raise `IMPORT_MALFORMED`; an integral float counts as an integer.
- Annotation keywords the import reconstructs count as consumed: a malformed annotation value (a non-string `description`/`title`/`format`/`contentMediaType`, a non-array `examples`, a non-boolean `deprecated`/`readOnly`/`writeOnly`, a non-object `discriminator`) MUST raise `IMPORT_MALFORMED` instead of being dropped.
- An empty `anyOf`/`oneOf` MUST raise `IMPORT_UNSUPPORTED`, because this representation of a never-satisfiable schema is not supported.
- `$id` on any node other than the root MUST raise `IMPORT_UNSUPPORTED`; a nested `$id` would re-base the `$ref`s inside it. A root `$id` imports as `meta`.
- A `pattern` on a string, `uri` or `url` node that is invalid ECMA-262 MUST raise `IMPORT_MALFORMED`, and one that is valid but outside the translated subset MUST raise `IMPORT_UNSUPPORTED`; it would otherwise reject every string at validation time.
- On a `type: integer` node, an integer `minimum`/`maximum` literal MUST import as an exact integer bound at any `i64`/`u64` magnitude; a float literal of magnitude 2^53 or more MUST raise `IMPORT_UNSUPPORTED`, because the parsed value may already be a rounded form of its source.
- On a `type: number` node, a `minimum`/`maximum` of magnitude 2^53 or more, integer literals included, MUST raise `IMPORT_UNSUPPORTED` (`D-import-fail-closed`).
- Import nesting, `$ref` resolution included, MUST be bounded by the parse-depth limit; a deeper document MUST raise `IMPORT_UNSUPPORTED`. A flat `$defs` chain nests once per link although the document stays shallow, so the JSON parser's own nesting limit does not bound it.
- The bound MUST take effect before the import exhausts a 2 MB thread stack, in debug as well as release builds.
- Every import entry MUST refuse a raw document nested deeper than a fixed multiple of the parse-depth limit (400 JSON levels) with `IMPORT_UNSUPPORTED` before cloning, comparing or walking it, because a programmatically built `serde_json::Value` is not bounded by the JSON parser.
- The import document depth bound MUST lie above the depth of every document the import walk and the value bound admit.
- Embedded JSON numbers MUST use the same integer classes in both feature graphs: representable non-negative integers map to unsigned values, negative integers to signed values; fractions, exponents and wider integers MUST map to floating values, preserving retained negative zero.
- Feature-off native JSON floats MUST retain their bits; arbitrary-precision retained float lexemes MUST satisfy JSON number grammar and decode through std parsing to correctly rounded finite `f64`, preserving `Number::from_f64` input bits.
- Floating JSON text parsed through zerx's `serde_json` dependency MUST decode to correctly rounded `f64` bits in both feature graphs via `float_roundtrip`; importer and payload conversion MUST agree.
- This text-parsing guarantee MUST NOT cover Values a caller built or misparsed before zerx received them, or the documented bare `-0` limitation.
- Under the upstream bare-negative-zero limitation, a bare JSON `-0` parsed by serde_json with `arbitrary_precision` MUST import as `U64(0)`: its lexeme is already `0` before import. Without that feature it MUST import as `F64(-0.0)`; retained negative-zero lexemes MUST preserve the sign.

### Import keyword→modifier mapping (inverse of export)

- Every annotation keyword the export writes MUST be reconstructed as its modifier: `description`→`describe`, `title`→`title`, `default`→`default`, `examples[0]`→`example`, `deprecated:true`→`deprecated`, `readOnly:true`→`read_only`, `writeOnly:true`→`write_only`, `contentMediaType`→`mime_format`.
- A `format` value that is not a kind marker (`buffer`, `record`, `json`, `jsonschema`, `uri`, `url`) and not a validator format (`email`, `uuid`) MUST be applied as the `format` modifier.
- A kind-marker or validator `format` on a node it does not match MUST NOT be applied as the `format` modifier.
- Annotation keywords MUST NOT be routed into `meta`; they are export-reserved and would be silently dropped on re-export.

### `additionalProperties` import shapes (regular object)

- `false` → strict mode (constructor default; no call needed).
- Absent → strict mode (fail-closed; `D-strict-by-default`).
- `true` → `passthrough()`.
- `{}` → `passthrough()`.
- Any other schema object MUST raise `IMPORT_UNSUPPORTED`; zerx does not model a per-extra-key value schema on a plain object, and `record` covers that case through its marker.
- When the caller-supplied unknown-property disposition is strip, the `false` and absent cases MUST reconstruct as `strip` mode instead of `strict`; the `true` and `{}` cases remain `passthrough()`, unaffected by the disposition.

### `required` / `optional` / default import rule

- A property listed in `required` MUST import as non-optional.
- A property listed in `required` whose imported schema carries a `default`, a default inside a nullable `anyOf` member included, MUST raise `IMPORT_UNSUPPORTED`; the default would fill the missing key before the required check.
- A property not in `required` and with no `default` keyword on its node MUST import as `.optional()`.
- A property not in `required` but with a `default` keyword MUST import as non-optional (default supplies the missing value at parse time, matching the runtime invariant).

### Nullable collapse

- An `anyOf` of exactly two members where at least one is a bare null schema (`{"type":"null"}` with no other structural keyword) MUST import as the other member with `.nullable()` applied.
- The bare null member MUST be held to every import rule, unsupported applicators and a nested `$id` included, although it is not part of the reconstruction.
- A `type` sibling of a nullable collapse MUST be honoured by the `anyOf`/`oneOf` `type` rule below; the bare null member counts as a member of type `null`.

### `oneOf` / `anyOf` / discriminator import

- `oneOf` with a `discriminator.propertyName` where all variants reconstruct to valid discriminated-union objects (per the discriminated-union invariant of `types`) MUST import as `discriminated_union(key, variants)`.
- `oneOf` without a `discriminator`, or whose discriminator invariant fails, MUST import as the crate-internal `OneOf` kind, which accepts a value only when exactly one variant accepts it.
- An `anyOf` carrying `x-oneOf: true` MUST import as `union(variants)` with that `meta` key, as its JSON Schema meaning is `anyOf`.
- Any other `anyOf` MUST import as `union(variants)`; a `discriminator` alongside `anyOf` is honoured as on `oneOf`, and when its invariant fails the node imports as `union(variants)`.
- A `type` sibling of `anyOf`/`oneOf` MUST be honoured only when every member is an object declaring its own `type` within the outer type set; otherwise the node MUST raise `IMPORT_UNSUPPORTED`. Under that condition the union equals the intersection, so no extra `.nullable()` is applied.

### `allOf` / `not` import

- `allOf` MUST raise `IMPORT_UNSUPPORTED` with a message naming the keyword and suggesting `extend()`.
- `not` MUST raise `IMPORT_UNSUPPORTED` with a message naming the keyword and suggesting `union()`.

### Format-marker kind mapping

- `format:"json"` without `type` → `json()`; `format:"json"` with any `type` MUST raise `IMPORT_UNSUPPORTED`, because `json()` accepts every value.
- `type:"object"` + `format:"record"` → `record(import(additionalProperties))` where `true`/absent maps to `any()` and `false` raises `IMPORT_MALFORMED`.
- `type:"object"` + `format:"jsonschema"` → `jsonschema()`.
- `type:"string"` + `format:"buffer"` → `buffer()` (`contentMediaType` applied as `.mime_format()` in step 10).
- `type:"string"` + `format:"uri"` → `uri()`.
- `type:"string"` + `format:"url"` → `url()`.
- The markers MUST match on the non-null type name of a `[T, "null"]` type array, with `.nullable()` applied to the marker kind.
- `type:"string"` + `format:"uri"`/`"url"` MUST consume `minLength`, `maxLength` and `pattern` as string validators enforced together with the marker check, so a string carrying those validators and a `uri`/`url` format round-trips.
- The `buffer` marker MUST NOT consume `minLength`, `maxLength` or `pattern`; string validators do not apply to bytes, so the import refuses them (`D-import-fail-closed`).
- A string node whose `format` modifier names `uri`/`url` re-imports as that marker with its string validators.
- A string node whose `format` modifier names `buffer` re-imports as `buffer()` and is refused when string validators are present.
- A string node whose `format` modifier names `json` is refused because a `type` is present; one naming `record`/`jsonschema` imports as a string and the `format` annotation is dropped.

### `enum` / `const` import

- `enum` of all strings → `enumerate(strings)`.
- `enum` containing any non-string → `union([literal(v), …])`.
- `const` → `literal(<value>)`.
- `enum`/`const` MUST be dispatched before `type` so `{"type":"string","enum":[…]}` reconstructs the enum.
- With a `type` present, every `enum` member and the `const` value MUST be an instance of the declared type set; otherwise the node MUST raise `IMPORT_UNSUPPORTED`. A member is never filtered out silently.
- A `[T, "null"]` type array MUST NOT add `null` to an `enum`/`const`; `null` passes only if it is a member.
- A sibling assertion keyword of `enum`/`const` MUST be evaluated statically against every member it applies to: when every applicable member satisfies it the keyword is consumed, and when a member violates it the node MUST raise `IMPORT_UNSUPPORTED`.
- Static evaluation MUST use the runtime semantics of the matching validator, such as character counting for string lengths and the ECMA-262 translation for `pattern`; a `pattern` that is invalid ECMA-262 MUST raise `IMPORT_MALFORMED`, and one outside the translated subset MUST raise `IMPORT_UNSUPPORTED`.
- A sibling keyword that applies to a member but cannot be evaluated statically, such as a sub-schema keyword, MUST raise `IMPORT_UNSUPPORTED`.
- A node carrying both `enum` and `const` MUST import as `literal(const)` when the `const` equals an `enum` member, and MUST raise `IMPORT_UNSUPPORTED` otherwise.

### Boolean schema import

- `true` → `any()`.
- `false` → `IMPORT_UNSUPPORTED` (this representation of a never-satisfiable schema is not supported).

### `$ref` import with memoised lazy

- A `$ref` value MUST start with `#/$defs/`; any other form MUST raise `IMPORT_MALFORMED`.
- The rest of the `$ref` MUST be decoded as one JSON Pointer segment (RFC 6901, `~1`→`/` then `~0`→`~`) naming a `$defs` key; a further `/` or a `%` MUST raise `IMPORT_UNSUPPORTED`, and a `~` not followed by `0` or `1` MUST raise `IMPORT_MALFORMED`.
- Every assertion sibling of `$ref`, `type` and the unsupported applicators included, MUST raise `IMPORT_UNSUPPORTED`; the `$ref` path reconstructs only the reference and annotations.
- All `$ref`s to the same `$defs` id MUST share one `lazy` instance (clones share one resolution cell), so re-export emits a single `$defs` entry per id.
- Structural errors in a referenced `$defs` entry MUST be surfaced during the import, before `from_json_schema` returns; the thunk MUST only clone an already-resolved schema and MUST NOT fail.
- A self- or mutual-reference detected during resolution MUST return the existing placeholder and NOT recurse; the completed import MUST still pass the cycle check below.
- In the unreleased working tree, every reachable cycle of same-input edges alone MUST raise `IMPORT_UNSUPPORTED` before import returns, with a diagnostic identifying the cycle and failing schema path.
- `$ref`, `anyOf`, `oneOf` and nullable wrappers MUST count as same-input edges; consumed object fields (optional included), array/tuple elements and record values MUST count as sub-value descent.
- Every cycle MUST contain sub-value descent; a progressing alternative or descent above an inner same-input cycle MUST NOT exempt that cycle.
- Only schema child positions consumed by the import MUST contribute edges; unused definitions and annotation, default and example payloads MUST NOT contribute edges.
- Progressing recursive definitions MUST retain memoised placeholder resolution and the existing depth limits.

### Import fallibility and error codes

- `from_json_schema` MUST return `Result<Schema, ZerxError>`; every error MUST carry the failing node's `path`.
- `IMPORT_UNSUPPORTED` — well-formed JSON Schema feature outside zerx's model (`allOf`, `not`, `false` schema, unsupported applicators, non-canonical `type` arrays, `type` not honourable at its site, unconsumed assertion keywords, other).
- `IMPORT_MALFORMED` — structurally invalid input (non-object/bool node, record with `additionalProperties:false`, `$ref` to missing or non-local target, `type` or another consumed keyword outside the Draft 2020-12 grammar).
- Unsupported applicators that are NOT `allOf`/`not` (`if`, `then`, `else`, `contains`, `minContains`, `maxContains`, `patternProperties`, `propertyNames`, `dependentSchemas`, `dependentRequired`, `unevaluatedProperties`, `unevaluatedItems`, `$dynamicRef`) MUST raise `IMPORT_UNSUPPORTED` rather than being silently routed to `meta`, on `$ref` nodes too.

### `x-ui-multiline`

- `x-ui-multiline` MUST import as the `meta` entry `multiline()` writes, so the round-trip is exact.

## Splitting Rationale

- Export and import stay one concern: they are inverse mappings of the single JSON Schema boundary, and each import rule is checked against the export rule it inverts.
- The import constraints (pipeline order through error codes, the document depth bound included) are the first extraction candidate, as a `json-schema-import` concern; they move once export and import can no longer each be held as one rule per bullet within this file's ceiling.

## Related Decisions

- `D-import-unknown-caller-policy`
- `D-import-fail-closed`
