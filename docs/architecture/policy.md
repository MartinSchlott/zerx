# Concern: Policy

## Purpose

- This concern owns the composable import pipeline: schema transforms (pre-parse, on the input JSON Schema `Value`) and type transforms (post-parse, on the produced `Schema` values).
- This concern owns the built-in `sql` policy (PostgreSQL-focused) and the policy registry (`register_policy`).
- This concern owns the deref hook for external `$ref` resolution.

## Non-Goals

- This concern does NOT own the base JSON Schema walk it wraps — see `json-schema`.
- This concern does NOT define the types the transforms produce — see `types`.
- This concern does NOT add new `SchemaKind` variants or parse-flow logic.

## Consumes from

- `json-schema`: `from_json_schema_inner` (core import walk the pipeline wraps, carrying the caller's unknown-property disposition)
- `json-schema`: `import document depth bound` (raw-document bound applied to transform inputs and outputs)
- `schema-core`: `Schema` (the value the pipeline produces and type transforms receive)
- `schema-core`: `MAX_PARSE_DEPTH` (bound on external ref nesting)
- `errors`: `ZerxError` (structured pipeline failure)

## Provides to

(None — public API surface exposed through `lib.rs`.)

## External Contracts

- `register_policy` — register a named policy (overwrite-safe, infallible).
- `from_json_schema_with` — fallible import of a JSON Schema value with policy and transform options; the primary entry point for policy-driven import. The options carry the caller's unknown-property disposition for the import.
- `apply_type_transforms` — apply an ordered sequence of type transforms to a root `Schema` (non-recursive root-only fold).

## External Services

(None.)

## Architecturally Significant Dependencies

- `serde_json` — the JSON `Value` schema transforms operate on; removing or replacing it would require redesigning the schema-transform contract.

## Constraints

### Pipeline order

- `from_json_schema_with` MUST apply transforms in this fixed order: (1) deref transform (if a resolver is provided), (2) policy schema transforms, (3) caller schema transforms, (4) core import walk (`from_json_schema_inner`, carrying the unknown-property disposition), (5) policy type transforms, (6) caller type transforms.
- The deref transform MUST be applied before policy and caller schema transforms.
- Every options, policy and resolver path MUST apply the core import's cycle rejection to its transformed document, as specified by profile 3.3.0 in `json-schema`; caller options MUST NOT bypass it.

### Schema transform ordering

- Schema transforms MUST be applied sequentially, threading the output of each as the input to the next.
- The ordering within the schema-transform list is: deref → policy → caller.

### Type transform ordering

- `apply_type_transforms` MUST fold type transforms in list order over the root `Schema`.
- The ordering within the type-transform list is: policy → caller.
- `apply_type_transforms` MUST NOT itself recurse the `Schema` tree; any tree recursion is the caller-supplied transform's own responsibility.

### Unknown policy

- An unknown policy name passed to `from_json_schema_with` MUST return `Err(POLICY_UNKNOWN)` naming the unknown name. Unknown policy names MUST NOT silently no-op.

### Registry

- The global registry MUST be seeded with the built-in `sql` policy on first access; `from_json_schema_with` with `policy: "sql"` MUST work without any prior `register_policy` call.
- `register_policy` MUST be infallible; it MUST overwrite any existing entry under the same name.
- A poisoned registry lock MUST be recovered (`into_inner` on the poison error) rather than panicking the caller.

### `deep_map_schema` recursion

- `deep_map_schema` MUST apply the mapper to each node before recursing into the mapped result.
- `deep_map_schema` MUST recurse into every position the core importer reads as a child schema: `properties` (object values), `$defs` (object values), `items` (schema or array of schemas), `prefixItems` (array of schemas), `additionalProperties` (when it is a schema object, not a boolean), and `anyOf`/`oneOf`/`allOf` arrays.

### Deref hook

- The deref transform MUST act only on nodes whose `$ref` string does not start with `#`; it MUST NOT pass a document-local ref to the resolver.
- Every document-local ref (`#/$defs/…`, `#`, `#anchor` and other `#` forms) MUST be left untouched for the core importer, which resolves `#/$defs/…` and refuses the rest.
- On a non-local `$ref` node the deref transform MUST replace the node with the resolver's result, merging every sibling keyword (every key except `$ref`) onto the resolved object, with the sibling keys taking precedence over the resolved object's keys.
- An external ref met again while its own resolved content is walked MUST raise `IMPORT_UNSUPPORTED`; inlining cannot represent a recursive external schema.
- External ref nesting beyond the parse-depth limit MUST raise `IMPORT_UNSUPPORTED`.
- `from_json_schema_with` MUST hold the caller's document, every schema-transform output and every deref resolver result to the import document depth bound of `json-schema`, refusing beyond it with `IMPORT_UNSUPPORTED` before cloning or walking the value.
- The deref walk MUST count its JSON position depth against the same bound, because inlining resolver results can make the document deeper than the caller's input.
- Resolved content that carries `$defs` or a `$ref` starting with `#` MUST raise `IMPORT_UNSUPPORTED`; such refs are relative to the external document and would bind to the importing document's `$defs` (`D-import-fail-closed`).

### Built-in `sql` policy schema transforms (pre-parse, in order)

- Nullable normalisation, type array: a node whose `type` is an array of exactly two strings, one `"null"` and one other name, and that carries none of `enum`, `const`, `anyOf`, `oneOf`, `allOf`, `not`, `$ref`, `$dynamicRef`, `if`, `then`, `else`, MUST be rewritten to `anyOf:[{…node…, type:T}, {type:"null"}]`; the split is exact only when no keyword constrains `null` itself.
- The nullable rewrite MUST keep `$defs` and `$schema` on the outer node and MUST drop no keyword.
- At the root, the nullable rewrite MUST also keep `$id` on the outer node, because the importer accepts `$id` only at the root and resolves the document's refs against it; a nested `$id` stays in the core member.
- A type-array node that does not meet that condition MUST be left unchanged, so the core import honours or refuses its `type`.
- The built-in `sql` policy MUST NOT rewrite `oneOf` to `anyOf`; under exactly-one `oneOf` semantics the rewrite is wider whenever a member admits `null`.
- Array `items` fallback: a `{"type":"array"}` node without `items` MUST have `"items": {}` added (imports as `array(any())`).
- pg-type substitution: nodes carrying PostgreSQL type signals MUST be rewritten as follows, with the signal keyword removed:
  - `{"type":"string","format":"bytea"}` (case-insensitive) or `{"type":"string","x-pg-type":"bytea"}` → `{"type":"string","format":"buffer"}`.
  - `{"x-pg-type":"json"}` or `{"x-pg-type":"jsonb"}` → `{"format":"json"}` (type removed).
  - `{"type":"string","format":"timestamp without time zone"|"timestamp with time zone"|"timestamptz"}` → format set to `"date-time"`.
  - `{"type":"number","format":"int64"}` or `{"type":"number","x-pg-type":"int8"}` → `{"type":"string"}`.
  - `{"type":"number","format":"numeric"|"decimal"}` or `{"type":"number","x-pg-type":"numeric"}` → `{"type":"string"}`.
- A number node matching an int64/int8 or numeric/decimal rewrite that carries `minimum`, `maximum`, `exclusiveMinimum`, `exclusiveMaximum` or `multipleOf` MUST raise `IMPORT_UNSUPPORTED`; the string rewrite cannot enforce numeric bounds, and the core import would drop them as vacuous (`D-import-fail-closed`).

### Built-in `sql` policy type transforms

- The built-in `sql` policy MUST carry an empty `type_transforms` vector; it performs all substitutions as pre-parse schema transforms.

### Type transform reach

- Caller-supplied type transforms receive only the root `Schema` and MAY rebuild it using the public constructor/builder surface; zerx exposes no public `Schema` introspection for reading kind or children, so such transforms are limited to whole-`Schema` rewrites.

### Unknown-property disposition on import

- The caller-supplied disposition MUST apply to every object node the import walk reconstructs, not only the root.
- A node importing as `passthrough` (`additionalProperties: true` or `{}`) MUST NOT be affected; the disposition reinterprets only the strict outcome.
- `additionalProperties: false` and an absent `additionalProperties` MUST be treated identically.
- The disposition MUST default to rejection; the default import behaviour MUST be unchanged.
- The disposition MUST NOT be encoded into the exported document; it MUST be re-supplied on every import.
- Union variants are matched first-match-wins; under the strip disposition a variant that strict mode would reject for an extra key MAY match.

## Related Decisions

- `D-strict-by-default`
- `D-result-only-api-with-insert-recovery`
- `D-import-unknown-caller-policy`
- `D-import-fail-closed`
