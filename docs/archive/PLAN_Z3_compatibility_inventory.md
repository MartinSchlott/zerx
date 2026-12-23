# Zerx 3 compatibility inventory

Baseline: a8d824ca82f98c65e56db32530ab84bbd90ef3e8 (zerx 3).
Implementation starts at 7024073988a88e46beb9f736101da0591d2f8795 (unreleased zerx 4).
Owner direction: preserve old accepted schema behavior, retain named newer APIs,
representable-schema extensions and correctness fixes. No general conformance
expansion or bytes representation change was implemented.

Evidence is the executable fixtures/zerx3-compatibility corpus and the old source,
not migration-guide inference. The fixture labels 135 original cases by test
identity, adds the accepted-old official-schema corpus, deterministic generated
values, Lua, byte-aware inputs, refusal parity and retained-newer capability tests.
Both revisions share the isolated fixture dependency graph; its compatible
dependency versions differ from the root lockfile. The root runtime graph is unchanged.

## Behavioral changes from initial main

Origin describes the recorded prior design choice or technical boundary, not
an inference about a consumer's motivation. The archived zerx-4 concept,
values plan and compiled-schema inventory record the intentional changes.

| Behavior | Zerx 3 | Initial main | Origin / evidence | Final action |
|---|---|---|---|---|
| Integer schema / integral float | Accept 1.0; fractional numbers report not_integer | Reject integral floats as type mismatch | Prior team choice; docs/archive/PLAN_Z4_compiled_schemas_inventory.md, old IntValidator | Restore |
| Literal/const/enum membership | Mathematical numeric equality | Integer and float classes distinct | Prior team choice; docs/archive/PLAN_Z4_values.md | Restore schema comparison only |
| uniqueItems | 1 and 1.0 duplicate; exact adjacent large integers distinct | Cross-class values distinct | Prior team choice; values plan and old uniqueness cases | Restore schema hash/equality and repeated-index errors |
| Discriminator input | Integral float can select integer literal branch | Float discriminators rejected | Prior team choice; values plan, old Rust/Lua discriminator cases | Restore |
| Public Rust equality/hash | Historical value relation | Class-sensitive semantic equality plus representation identity | Explicitly retained Rust API; values plan | Keep current PartialEq/Hash/is_identical |
| Defaulted builder field | Omittable and filled without optional | Required unless optional | Prior team choice; compiled-schema inventory and old field tests | Restore omission, insertion and export required |
| Invalid default | Import succeeds; insertion validates and errors at field | Compile rejects semantic invalidity | Prior compile/default choice; old default cases | Restore deferred insertion validation |
| Object output order | Declared fields first, then extras | Input order retained, defaults appended | Prior execution choice; old object output tests | Restore declaration order while moving payloads |
| Unknown keyword/format | Kept under old annotation handling | Default vocabulary rejects | Prior restrictive vocabulary choice; compiled-schema inventory | Restore permissive default; keep explicit caller restrictions |
| Float format modifier | Annotation | Imposes float-only class | Prior strict-number choice; old marker cases | Restore |
| Other special builders/markers | Checked buffer/email/uuid/uri/url/record/json/jsonschema | Changed format reconstruction/precedence at some positions | Prior importer/compiler changes; old special-type corpus | Restore old checking and export handling |
| Imported closed prefix tuple | Exact length, tuple_length_mismatch | Short prefixes allowed without minItems | Prior array representation choice; old tuple import cases | Restore old accepted JSON shapes |
| Absent items after prefix | Old importer refuses open prefix tail | Implicitly closed | New representational capability with prior narrowing | Keep support; apply standard open rest |
| Open array export | items:{} | items:true | Prior export representation choice; old array exports | Restore |
| Integer-bound JSON export | Integral integer-schema bounds encoded as integers | Integral float representation retained | Prior native/JSON fidelity choice; old numeric export tests | Restore JSON encoding; keep exact native representation |
| Definition export names | Referenced definitions numbered S1, S2 by encounter | Compiled definitions use supplied names | Explicit-reference architecture change | Restore exported numbering; keep explicit references and Describe identity |
| Nullable reference export | Old null wrapper shape | Different reconstruction at some positions | Prior import representation choice; old nullable refs | Restore JSON shape; retain cycle diagnostics |
| Required diagnostic | Old message/expected/received | Reworded required message and descriptors | Prior execution rewrite | Restore full diagnostics |
| oneOf ambiguity diagnostic | Full successful-branch count | Second-success cutoff | Prior optimization choice | Restore count and output |
| Explicit required plus default import | Refused | Represented as required | New representational capability | Keep supported and required |
| Properties plus schema extras | Refused | Represented | New representational capability | Keep standard behavior |
| Open/typed/empty prefix tails | Refused | Represented | New array capability | Keep standard behavior |
| Exact large integer bounds | Some shapes refused | Exact full-range native bounds | New numeric capability | Keep without rounding through f64 |
| check | No equivalent old borrowed API | Borrowed no-copy/no-transform operation | New execution API, explicitly retained | Keep; absent default fields accepted without insertion |
| Compile/arena/views/native types/Map | Old execution/API model | Explicit compiled graph, navigation and native Rust conversion | Technical architecture/API changes, explicitly retained | Keep |
| Struct description closure | No derive API | Explicit additionalProperties:false | New native description API | Preserve explicit closure; maps stay typed/open |
| Input/resource safety | Reference transitions consume depth; historical defects | Independent container/same-value guards, fatal propagation | Correctness fixes; docs/archive/PLAN_Z4_validation_fixes.md and later safety work | Keep corrected guards and leak-free ownership |

No Lattice-only choice is asserted without evidence. The owner explicitly retained
Vocabulary, registered formats and restrictions as caller choices; none were removed.

## Final keyed differences

Only these three differential allowances remain; the fixture also independently
tests their required new behavior.

1. literal_bytes_json_export_refusal — old::types::literal_matching_bytes, export:
   old false projection becomes export_unsupported at const, retaining lossless
   export. Native export still preserves the bytes payload.
2. old_invalid_builder_compile_distinction —
   old::json_schema::invalid_discriminated_union_exports_false, compile:
   old false export becomes invalid_discriminated_union at discriminator, retaining
   explicit compile diagnostics for structurally invalid builders.
3. old_reference_depth_boundary — input_depth_100_accept and input_depth_101_refuse,
   validate: old schema-step exhaustion differs from corrected container accounting.
   The 100-container reference case passes; 101 input containers fail. Plain nested
   arrays agree with the oracle exactly and are not covered by this exception.

No ordinary diagnostic wording exception remains. Errors compare code, path,
message, expected and received; examples include the original enum wording.
There is no general wildcard allowance and no expected-failure standard expansion.

## Acceptance

COD-17 reported and REV-16 independently verified one successful sequential local
macOS Rust 1.98.1 scripts/verify all run: fmt, lint, test, test core, test lua,
test derive, import-ap, import-ap-derive-off, api, derive-macro, derive-consumer,
derive-compile-fail and zerx3-compatibility. The final differential log reports
1017 old-accepted schema-case records, 1017 comparisons and three allowed
differences. Counts identify the fixture's reported units, not unique schemas or
a proof of exhaustive JSON Schema conformance.

Required tests include native buffer field exact marker/export/import checks,
1/1.0 uniqueness with a true large-integer duplicate control, exact >2^53 neighbors,
depth 100/101, complete diagnostics, old imports/builders, native payload adapters,
Lua, deferred defaults, strip and refinement boundaries, retained newer schemas,
resource propagation and ownership. No functional source changed after the verified
snapshot during Planner finalization; only declared documentation and archive changed.

Root package listing excludes the differential fixture and oracle checkout.
The oracle remains clean and detached at its pinned revision. Version remains
4.0.0; no release, tag, publication or branch-3.x change is part of this work.
