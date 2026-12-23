# Zerx 4 judges like zerx 3

## Context & Goal

Owner Martin, relayed by supervising DevLead on 2026-12-23, replaced the entire
JSON Schema conformance commission: all deviations already present in zerx 3 stay.
This standalone plan implements that replacement on main at 7024073. The earlier
CONCEPT_json_schema_conformance is abandoned; its working documents were never
committed/pushed and have been removed from the working tree.

The behavior oracle is zerx 3 at a8d824ca82f98c65e56db32530ab84bbd90ef3e8.
For every schema accepted there, built or imported, match validation verdict,
validated output, error code/path/message/expected/received and JSON export. Apply this to parse, validate
and validate_lua using the old validate/validate_lua entry points as the oracle.
Preserve the explicitly retained zerx 4 APIs, performance and safety fixes.

Schemas refused by 3 but representable by 4 remain supported with 2020-12 meaning,
except absent additionalProperties remains closed. Specifically retain properties
beside schema-valued additionalProperties, required plus default, open/typed prefix
rest and large exact integer bounds. Absent items after prefixItems is open.
Everything refused by 3 that 4 cannot represent stays refused. No new standard
keywords, conformance claim, extension dialect or bytes spelling is commissioned.

check is a zerx 4 operation: borrowed, no copy, insertion or stripping. A missing
field with a builder default is accepted and omitted from export required.
Refinements see the original input in check and transformed input in parse;
they may disagree when defaults/strip matter. Extras under strip fail check.
Elsewhere check and parse verdicts agree. No virtual default view is permitted.

Initial measurement is observational, not final acceptance: 1882 official-suite
instances plus seven targeted imports ran against both versions. Old accepts 909
records; current refuses 48 (44 vocabulary violations, four compile-invalid).
Of jointly loaded records, 33 verdicts, one error code/path and 108 exports differ;
zero successful outputs differ. Counts overlap and are not exhaustive builder/Lua
coverage. Temporary evidence currently resides under target/compat; the implementing
fixture below must reproduce and extend it without relying on ignored files.

## Breaking Changes

Yes, behavioral restoration against unreleased 4.0.0:
- number().int accepts integral F64; schema membership/uniqueness and discriminator
  dispatch regain zerx 3 comparison without changing Rust PartialEq/Hash.
- Default import retains unknown keywords/formats and prior marker meanings.
- Builder default fields are filled and not required even without optional.
- Invalid defaults do not invalidate import/compile/check; insertion validates and
  returns the old field error. Depth/malformed payload safety is retained.
- Imported prefixItems with items:false regains old exact-length/export/errors.
- Open arrays export items:{}; integral bounds export integer numbers as in 3.
- Special builders/import/export and matching error codes restore the old contract.

No API growth. Keep compile/CompiledSchema, explicit definitions/reference, views,
Send+Sync, native document import/export, conversion/derive/Bytes/Ignored, Map and
current ZerxValue PartialEq/Hash. Existing vocabulary/restriction/registered-format
APIs remain explicit caller options, permissive default restored. No migration of
stored data, release or change in another project is required. Consumers continue
their existing 4 API move. Version remains unreleased 4.0.0.

## Dependencies

No new third-party packages. Differential testing uses existing serde/serde_json
and both zerx versions, test-only in an isolated fixture outside the published
crate (publish=false). Pin the full old commit above, not branch HEAD. Prepare its read-only
checkout under .worktrees/zerx3-oracle (root already ignores /.worktrees/), verifying
HEAD before each differential run. The old branch and checkout source must never
be edited or committed. If absent, the fixture preparation script creates a
detached worktree from that exact local commit. Missing git objects are a setup
error, not a skipped/passed test. Do not fetch through personal credentials.

Use fixtures/zerx3-compatibility with its own workspace/lockfile and old-version path
dependency into that verified worktree; root zerx is the other dependency. Rename the dependencies zerx3 and zerx4
with package="zerx", as proven by target/compat/runner. Run
from scripts/verify as a dedicated gate. Set its Cargo target beneath the root
resolved target directory to retain caches and avoid untracked nested build output.
Both local revisions and their dependencies are already available.

Official input snapshot: JSON-Schema-Test-Suite commit
3fd78f0414f164251f040e7aa9c0b386ebc06971. Vendor only draft2020-12 tests needed for
the accepted-old corpus, license and provenance, with no runtime dependency.
The previously measured dataset is available under target/abandoned-conformance/
json-schema-suite or can be retrieved at that immutable upstream commit.
This is differential coverage, not a standards-conformance gate.

## Reference Patterns

- src/compiled.rs: immutable arena, borrowed check/owned parse, fatal propagation.
- src/document.rs: native document import/export and JSON adapter.
- src/numeric.rs: exact numeric helpers; do not compare large integers through f64.
- docs/archive/PLAN_Z4_values.md: explicit old equality/discriminator test changes.
- docs/archive/PLAN_Z4_compiled_schemas_inventory.md: original test-by-test mapping,
  including intentionally changed semantics; use as an index, not as the oracle.
- .worktrees/zerx3-oracle/src: actual old source, test expressions, error ordering
  and export behavior. All paths in deliverables remain repository-relative.

## Steps

1. Build the differential fixture first. Inventory every old builder, modifier and
   imported-schema behavior from old source/tests, not just migration prose.
   Common adapters use old Schema::validate and current compile then validate/parse.
   Compare verdict, successful output with representation-preserving tags where
   JSON would lose bytes/width/signed zero/order, error code, path, message, expected
   and received, and JSON export structure/numeric representation. Restore old
   wording for old cases; new wording is permitted for cases absent from 3. List
   each deliberately retained wording difference with its concrete reason.
   Failed imports/compiles are separate from validation errors and never count as
   valid:false. Exercise validate_lua with matching old/new Lua trees.

   Corpus must cover string/number/int/boolean/null/enumerate, any, literal, object,
   record, array, tuple, union/discriminated_union, buffer/json/jsonschema/uri/url;
   every public modifier and existing built-in validator (email/uuid/pattern,
   numeric/size bounds, unique, optional/nullable/default, refine, metadata,
   strip/passthrough/prestrip/omit/partial/extend), references via equivalent old
   lazy graphs, and compositions of them. Include byte values and format markers
   inside union/oneOf/properties/items. Restore the old import corpus from its
   tests as explicit fixture data/cases; retain per-original-test identification.
   Official-suite cases accepted by old import are additional input, including
   old-invalid instances; their expected oracle result is old behavior, not the
   suite validity flag. Add deterministic generated boundary/nested values,
   integer/F64 pairs, signed zero, numeric extrema, missing/null/default fields,
   duplicate arrays, invalid strings, key permutations and strip/refine scenarios.
   No random seed-dependent acceptance or silently omitted old-accepted case.

   Named communis acceptance cases:
   - buffer_object_field_export_roundtrip: the buffer field exports exactly
     {"type":"string","format":"buffer"}, reimports, and built/imported schemas
     both accept native Bytes and reject a string. Inspect the field fragment
     exactly; enclosing object required/closure behavior follows the old oracle.
   - unique_integer_float_duplicate: 1 and 1.0 duplicate, with array_not_unique
     at the repeated element; compare all requested diagnostic fields.
   - unique_adjacent_large_integers: adjacent integers above 2^53 stay distinct;
     include a true repeated large integer to prove duplicate detection still runs.
   - input_depth_100_accept and input_depth_101_refuse: count input containers
     independently of reference/applicator transitions; compare old/new behavior.
   - enum_diagnostic_wording: invalid_enum_value has the old message
     "value is not an allowed enum value", with matching expected/received/path.
   Exercise native bytes through a bytes-aware serializer or direct native adapters,
   never turn them into JSON arrays before validation.

2. Create a plain behavioral inventory (plan appendix/fixture report) listing each
   observed difference: old result, current result, origin (standard, technical
   necessity, Lattice or prior team choice), required action (restore/keep/escalate).
   Origin must cite source/archived decision evidence, not speculate about intent.
   Explicitly identify the old-test cases previously marked intentional semantic
   change and restore their original assertions where this commission requires.
   Retain safety assertions in those tests rather than deleting whole tests.
   Report the short final allowed-difference list to the Planner for DevLead.
   Do not produce a new standards concept or alter bytes design.

3. Restore schema validation comparison independently of Rust equality. Literal,
   imported const/enum/intersection, uniqueItems and discriminator lookup use old
   mathematical rules, including integral floats and integer widths without
   rounding large numbers. Hashing used for schema uniqueness must agree with
   this comparison; confirm collisions with equality. Preserve current public
   PartialEq/Hash/is_identical and native conversion exactness. Lua discriminants
   regain old integral-float behavior. A nonintegral number under int emits
   not_integer, not a generic type mismatch. Match error paths/precedence.

4. Restore defaults and operation distinctions. Builder field with default but no
   optional is omittable, absent from required, inserted/validated on parse and
   accepted untouched by check. Preserve explicit required imported fields with
   defaults (new 4 capability): absence remains required. Store that distinction
   internally, without adding API or confusing imported optional/default fields.
   Invalid defaults survive import and compile; check ignores absent defaults,
   while parse validates only a default it actually inserts and returns the old
   error/path. Preserve raw depth/defective serialized payload protection.
   Keep default/strip/refine order and output key order as in old validate.
   Do not add a blanket final recheck changing old refinement/transform behavior.

5. Restore standard-default vocabulary permissiveness to old import behavior:
   unknown annotations/formats retained, float/other legacy markers behave
   exactly as old source, no new enforcement. Explicit Vocabulary restrictions
   and registered checks remain caller choices and retain their current API.
   Do not demote recognized unsupported assertions to annotations.
   Restore buffer/email/uuid/uri/url/record/json/jsonschema builders, imports,
   checks and exports exactly; no silent builder-check removal, false projection,
   custom dialect or new format-mode API. Cover conflicting format fragments and
   supported metadata precedence using the actual old export oracle.

6. Restore old accepted arrays/exports while retaining new representations.
   Imported prefixItems+items:false retains exact old length and
   tuple_length_mismatch; items absent/true/schema, refused by old prefix import,
   follows supported 4 standard semantics, with absent items open. Plain open
   arrays export items:{}; preserve closed builder tuples/fixed arrays explicitly.
   Numeric bounds emitted as integers when the old exporter did so; retain exact
   large integer bounds and lossless native values. Inspect all own output for
   implicit object closure. Preserve the existing explicit additionalProperties:false
   emitted by derive and object_schema struct descriptions; preserve intentional
   schema-valued/open extras. Do not accidentally close map descriptions.

7. Preserve every commissioned 4 feature and actual correctness fix. Retain
   immutable non-owning recursion/Send+Sync, borrowed allocation/copy guarantees,
   explicit refs and compile diagnostics, conservative SchemaView/possible_types,
   exact conversion/derive/Map, and public equality/hash. Retain independent
   container/reference depth accounting, fatal resource propagation across
   unions/oneOf/default insertion/views/Lua, stack safety at 2 MiB, no total
   input-size cap, iterative restricted-domain checks and leak-free arena teardown.
   Compare ordinary old behavior below limits; old defects at resource boundaries
   must remain named expected differences, not reintroduced to match a bad oracle.
   Compile-time invalid schema structure remains a 4 API distinction; invalid
   defaults specifically do not become such a defect. A genuine conflict with an
   explicitly retained feature is infeasibility: stop and message the Planner.

8. Run targeted corrections then the complete gates. Differential gate must
   succeed with only explicit short allowed differences, keyed to concrete
   cases/categories and reasons; a new mismatch fails it. Do not use wildcard
   ignores for validation/export errors. Additional schemas old refuses are
   tested against the Context newer-representable-schema rule (2020-12 meaning
   except absent additionalProperties remains closed), never asserted equal to
   old refusal. Required+default, properties+schema extras, exact large bounds and
   open/typed prefix tails all have acceptance/refusal/export tests.
   check/parse agreement is tested without transforms; explicitly test/document
   refinement seeing original versus filled/stripped input and strip rejection.
   Submit implementation for normal validation. No permanent doc edits by Coder.

## Documentation

After verification, Planner updates README.md, docs/migration-zerx-4.md (shorten to
API migration plus allowed semantic/diagnostic differences), docs/tests.md and permanent docs
below. The independent admission basis for every changed constraint and register
entry is Martin's explicit 2026-12-23 preservation rule and explicit list of retained
zerx 4 APIs/fixes, as relayed by supervising DevLead.

- docs/definition.md: defaults and permissive default imported annotations; keep
  closed objects, native types and Rust APIs; no full standard-conformance claim.
- docs/decisions.md: retain D-semantic-value-equality for Rust API but explicitly
  remove its schema membership/uniqueness scope; create a separately justified
  D-zerx3-schema-behavior entry for oracle compatibility. Amend
  D-operation-specific-strictness's default/required implications and
  D-import-fail-closed's permitted narrowings to the restored old contract plus
  retained 4 capability rule. Preserve D-import-caller-disposition,
  D-result-only-lossless-export and historical supersession links. Do not revive
  removed global policies/lazy APIs.
- docs/architecture/types.md: integer/schema equality/discriminator rules,
  exact closed import tuple versus supported open rest, defaults and marker checks.
- docs/architecture/schema-core.md: required/default distinction, deferred default
  validation, original-versus-transformed refinement behavior; retain safety/arena.
- README.md and docs/migration-zerx-4.md: buffer() itself exports a marker schema;
  JSON export refusal of bytes concerns payload bytes inside literals, defaults
  and examples, not the buffer() schema.
- docs/architecture/json-schema.md: permissive annotations/default vocab,
  unchanged legacy marker spelling, open rest, items:{} and integral export;
  old accepted export behavior versus retained lossless native export extension.
- docs/architecture/value-model.md: retain public equality/hash, explicitly
  distinguish schema membership; no new public equality.
- docs/architecture/lua.md: old integral-float discriminator and restored semantics.
- docs/architecture/rust-types.md: explicit closed structs, exact conversion kept.
- docs/architecture/errors.md: restore old validation code/path/message/expected/received
  outcomes, list retained wording differences with keyed reasons, and retain distinct
  new compilation/navigation/resource errors. Preserve the existing contract that
  messages are informative and consumers branch on code/path.
Update related-decision references only where the changed scope requires it.
docs/architecture/_overview.md only if a seam description is made inaccurate.
Card incidental findings in docs/bug.kanban.md, with required markdown-kanban skill.
No other project's docs or .claude content is edited. Archive this plan and its
final compatibility report after final validation; fixture coverage stays executable.

## Verification

Required final gate: scripts/verify all on Rust 1.98.1, local macOS only.
Add the differential fixture gate to all exactly once; it is a distinct
cross-version boundary, not a duplicate subset of existing unit tests.
The verification runner currently allows 300 seconds per gate; if a measured cold
differential build exceeds it, adjust only that gate timeout with a concrete bound
and retain process-group cleanup/lock behavior. Do not silently skip a timed-out run.
Use the normal root/AP feature matrix, macro/consumer/negative fixtures and API
checks already in docs/tests.md. Differential fixture enables Lua for both versions;
its corpus covers core behavior independently of derive. Derive and native changes
are covered by existing feature gates plus explicit closed-description cases.
Keep separate dependency graphs so the old version never enters the published
root runtime/lock dependency graph; validate with cargo metadata and package list.

Inspect final diffs for unintended semantic additions, unchanged Rust equality,
absence of abandoned conformance documents, no edits in the old worktree/branch,
no other-project edits and no .claude staged paths. Reuse valid gate evidence after
documentation-only edits; check permanent-document consistency on affected docs.
No clean/cache reset without a concrete reason.

Finalization: keep 4.0.0 unchanged (unreleased); one attributed completion commit
including docs, archive and fixtures. Push main only after implementation validation,
all required checks and doc consistency pass. Use existing Git transport; never
extract credentials. No release, tag, crates.io, hosted CI or branch-3.x change.
Report final commit/push, gates, old/new versions (both 4.0.0), API impact and the
short explicit remaining-difference list to DevLead.
