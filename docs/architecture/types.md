# Concern: Types

## Purpose

- This concern MUST own typed constructors, scalar/container constraints and validator contributions.

## Non-Goals

- Graph resolution and operation orchestration MUST remain owned by `schema-core`.

## Consumes from

- `schema-core`: `Schema` (typed builders and shared modifiers)
- `errors`: `ZerxError` (type and constraint failures)
- `value-model`: `ZerxValue` (literal and validated values)

## Provides to

- `schema-core`: `type constraints` (scalar and container validation)
- `json-schema`: `validator contributions` (native and legacy fragments)
- `lua`: `object and discriminant helpers` (structural gating and selection)

## External Contracts

- Typed constructors MUST retain negative compile guarantees for inappropriate inherent methods.

## External Services

None.

## Architecturally Significant Dependencies

- `regex` defines the supported arbitrary-pattern engine and structural URL check.

## Constraints

### Scalar constraints

- String MUST accept only strings; length constraints MUST count Unicode scalars.
- Patterns MUST use the supported ECMA-262 Unicode translation subset and preserve original sources for export.
- Invalid patterns MUST be deferred by infallible builders and diagnosed at compile; malformed imported patterns MUST be refused.
- Dialect differences MUST narrow conservatively; unsupported constructs and non-ASCII group names MUST remain refused.
- Email, UUID, URI and URL checks MUST retain their structural validation semantics.
- Multiline MUST remain metadata without validation effects.
- Number MUST accept integer variants and finite floats; integer MUST also accept finite integral F64 and reject fractional numbers with the integer-specific diagnostic.
- The float format modifier MUST remain an annotation without excluding integer values.
- Numeric bounds MUST compare exact mathematical values with shared numeric helpers, without coercing integer bounds through f64.
- Boolean and null MUST accept only their own classes; string enums MUST reject nonmembers with structured errors.
- Literal, const, enum and uniqueness MUST share exact mathematical numeric equality, including integral floats.
- Schema comparison and its uniqueness hash MUST remain independent of Rust value equality and hashing.
- Buffers MUST accept bytes only, without coercing integer arrays or strings.
- JSON convenience kind MUST remain unconstrained inside the admitted domain; JSON-schema kind MUST require an object.

### Containers

- Object MUST combine declared properties with closed, open or schema-valued extras.
- Default extras MUST be closed; record MUST be shorthand for typed extras without declared properties.
- Duplicate declared properties MUST overwrite in place while preserving first declaration position.
- Object parse MUST emit declared fields and inserted defaults in declaration order, followed by retained extras in input order.
- Partial MUST make fields optional without skipping checks on present values.
- Extend MUST replace duplicate property schemas without moving their declaration position.
- Omit MUST change shape; strip helpers MUST remain caller-side parse transformations and MUST NOT change check/export validity.
- Read-only/write-only hints MUST influence only explicitly selected omit/strip helpers.
- Array MUST combine a prefix with closed, open or schema-valued rest.
- Absent items without prefixItems MUST leave array elements open within the vocabulary domain.
- Present prefixItems MUST leave the rest open when items is absent.
- Imported JSON prefixItems with items:false MUST retain exact tuple length for the shapes accepted by zerx 3.
- Other represented prefix arrays MUST permit shorter values unless minimum length forbids them.
- Tuple MUST set equal minimum and maximum lengths to its prefix length.
- Array length gates MUST precede element processing.
- Unique-items MUST cover every array kind and compare the original effective input before child transforms.
- Uniqueness MUST bucket by semantic hash and confirm collisions with equality, retaining earliest-duplicate error selection.
- oneOf MUST enforce exactly one successful branch under the current operation and preserve the zerx 3 match-count diagnostic.
- Discriminated unions MUST diagnose invalid structure at compile and dispatch integer literals across widths and exact integral floating inputs.
- Container errors MUST prepend field keys or decimal indices; received/expected MUST remain compact descriptors.
- Concrete validators MUST provide native contributions for exact values; legacy JSON fragment contributions MUST NOT silently narrow payloads.

## Related Decisions

- `D-compiled-schema-execution`
- `D-operation-specific-strictness`
- `D-buffer-fidelity`
- `D-zerx3-schema-behavior`
