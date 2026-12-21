# backlog

id: zrx9backlog0board000001
template: backlog

Pending work and ideas for Zerx. The `Someday` column parks speculative items
that probably won't be implemented, so the committed columns stay honest.

## Someday

id: zrx9backlog0col0someday1

Ideas you might pursue, but probably will not. A holding area for
thoughts that deserve to exist somewhere without committing to
delivery.

### Zero-copy Lua input via a borrowing `LuaSource` trait

id: {new}
priority: none

v1 ships `validate_lua` over an owned `zerx::lua::LuaValue` (D-lua-schema-directed,
KISS). A borrowing `LuaSource` trait would let a consumer validate its native Lua
value in place without first building an owned `lua::LuaValue`. Only worth it if a
consumer shows the conversion copy is a measured bottleneck.

### Async / streaming validation

id: {new}
priority: none

Explicitly out of scope for the foundation (CONCEPT scope boundary). Parked here
as a speculative direction; no consumer demand yet.

### CI wiring

id: {new}
priority: none

There is no `.github/workflows/`. `scripts/verify all` is the natural single CI
step if the project ever wants CI.
Binding constraint (Martin, 2026-11-19): any non-Darwin build or test (Windows,
Linux, other) runs only on Martin's own runner, never on GitHub-hosted runners. If
that runner is unavailable, the build or test does not happen, and its absence is
not a blocker. No repo or org secrets and no personal credentials in CI.

## Open

id: zrx9backlog0col0backlog1

Ideas that have been considered and are ready to be picked up.

### OpenAPI schema ingestion

id: {new}
priority: none

Deferred from CONCEPT_zerx_foundation. The former policy registry and built-in SQL
transform were removed in zerx 4. This remains an ingestion idea, with no global
policy hook or implementation promised; a future design must use the current
native-document and restrictive-vocabulary boundaries.

### Enforce `exclusiveMinimum`/`exclusiveMaximum`/`multipleOf`/`minProperties`/`maxProperties`

id: {new}
priority: none

PLAN_J5_import_assertions_fail_closed refuses these keywords at import (`D-import-fail-closed`).
Real validators on the builders, exported as their keywords, would let such schemas import
instead. Common in generated schemas (e.g. `exclusiveMinimum` for "greater than").

### Public `one_of` builder

id: {new}
priority: none

PLAN_J5 added a crate-internal `OneOf` kind with exactly-one semantics, built only by JSON
Schema import. A public builder would let callers construct it programmatically.

### Exact vacuity for untyped nodes with trivially-true subschemas

id: {new}
priority: none

Under `D-import-fail-closed` an untyped node such as `{"properties":{"m":{}}}` is refused,
although its only assertion constrains nothing (`{}` accepts every value). Recognising such
trivially-true subschemas as vacuous would be an exact refinement. Deferred by the supervisor
when commissioning PLAN_J6_marker_string_validators.

### Marker-name `format` collisions on re-import

id: {new}
priority: none

A user `format` modifier naming a marker that the node's kind is not does not round-trip:
`string().min(1).format("buffer")` and `string().format("json")` are refused on re-import, and
`format("record")`/`format("jsonschema")` on a string loses the annotation. Two fixes, each
changing a documented contract: (1) export does not emit such a `format` value; (2) import reads
a marker node carrying assertions the marker cannot enforce as a plain string with a `format`
annotation (JSON Schema's own reading). Reported to the supervisor with PLAN_J6.

### Import preserves object field order

id: {new}
priority: none

Import rebuilds `properties` (and so `required`) in `serde_json`'s sorted key order, so a
native object declared in non-alphabetical field order does not re-export byte-identically
after import. Behaviour is unaffected; matters only if exact text round-trip is wanted.
Found during PLAN_T7_unique_items.

### Remove unused native integer macro variant annotations

id: {new}
priority: none

`impl_signed_int!` in `src/native/builtins.rs` accepts an unused `$variant` metavariable and `=> I64` annotations. The implementation is correct; remove the redundant annotations in a future cleanup. Reported as a non-blocking validation quality note.

## In Progress

id: zrx9backlog0col0inprog01

Being actively worked on.

## Done

id: zrx9backlog0col0done0001

Completed and shipped.

### Migrate `backlog.kanban.md`/`bug.kanban.md` to the current three-heading format

id: {new}
priority: none

Surfaced during V1 plan review (PLAN_V1_verification_gates): the boards predate the
`markdown-kanban` template (no `###` cards, no `template:`/`priority` fields, no
embedded self-description, divergent column set). Cosmetic today, but it blocks any
tooling that parses the template block.

<!-- markdown-kanban
# Writers use id: {new} for new boards, columns, and cards.
# Processing systems replace {new} with generated IDs on parse.
name: backlog
description: |
  Tracks ideas and pending work through four stages: from rough
  wishlist (Someday), through deliberate intent (Open), to active
  work (In Progress), to delivery (Done). Cards move left to right
  as commitment grows. The Someday column is the only column whose
  cards are not expected to advance — most stay there indefinitely
  or get deleted when no longer relevant.
columnsLocked: false
columns:
  - key: someday
    title: Someday
    description: |
      Ideas that probably will not happen, but deserve to be written
      down. Cards here are not failures — they are honestly-marked
      wishlist items.
  - key: open
    title: Open
    description: Considered, scoped enough, ready to be picked up.
  - key: inprogress
    title: In Progress
    description: Being actively worked on.
  - key: done
    title: Done
    description: Completed and shipped.
cardFields:
  - key: priority
    type: select
    options: [none, low, medium, high]
    description: |
      How important the card is, independent of which column it sits in.
      Required on every card — pick "none" if you have not yet decided,
      so unknown priority is an explicit statement rather than a missing
      field.

      none — not yet decided. Default for fresh cards. Triage later.
      low — nice to have, low impact if delayed
      medium — meaningful, should not sit indefinitely
      high — important, work on this before lower-priority items
-->