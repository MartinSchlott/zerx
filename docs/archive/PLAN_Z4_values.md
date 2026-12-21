# PLAN_Z4_values

## Context & Goal

Implement P1 of docs/CONCEPT_zerx_4.md: one semantic value equality, consistent public Hash without Eq, representation identity, and a benchmark-selected indexed insertion-ordered Map. Work exclusively at the project root on branch zerx-4, including inspection, measurements, tests and validation. No main integration, push, release, tag, publication, other-project writes, .claude commits, or version increment (Concept closeout owns 4.0.0). Navigation and the Concept file are outside this plan.

## Breaking Changes

Yes. PartialEq becomes semantic: integer widths/signs compare by exact mathematical value, integers differ from floats, object insertion order does not affect equality. Literal/const/enum/uniqueItems stop equating integer and float classes. Consumers checking representation must use the new is_identical method. Integral F64 discriminator inputs now fail directly with INVALID_DISCRIMINANT instead of dispatching to an integer-literal branch; float literals remain non-keyable. No migration adapter or data reset is required; recovery is to keep using 3.x until consumers update assertions. Preserve borrowed public signatures and no-copy access for as_str/as_bytes/as_array/as_object/get/get_index/pointer and Map get. Under supervisor decision devlead-1797881625075, change Map::iter to impl Iterator<Item = (&str, &ZerxValue)> with optional convenience methods keys() -> impl Iterator<Item = &str> and values() -> impl Iterator<Item = &ZerxValue>; these methods are neither requirements nor blockers (supervisor correction devlead-1797881644395). Consumers must migrate tuple-reference patterns to reference pairs; all returned data remains borrowed without copies. Direct IndexMap storage must not duplicate keys to preserve the old iterator shape. Landing this public signature is authorized: ARC-1 relayed owner confirmation devlead-1797883000420 that Martin with the Lattice lead approves Map::iter Item=(&str, &ZerxValue); keys()/values() may be included. The temporary landing hold is lifted. Stage A preserves the current production public signature until its verified handoff; Stage B lands the authorized migration with migration notes.

## Dependencies

IndexMap 2.x is authorized for benchmark comparison and, if selected by the criteria below, production use. Use std and existing packages for all other measurement and test facilities. Mirror any selected production dependency in fixtures/json-schema-arbitrary-precision/Cargo.toml and synchronize both lockfiles. No other new dependency. Benchmark-only candidate dependency may use a separate package under benches/ with its own workspace and lockfile, avoiding a lasting production dependency when not selected.

## Execution sequencing and resolved landing gate

ARC-1 relayed owner confirmation devlead-1797883000420: Martin with the Lattice lead approves the iterator signature and the temporary hold is lifted (Concept recording c572680). This supersedes the earlier experiment-only restriction in devlead-1797881644395; no outside acknowledgment remains required. keys()/values() remain optional and non-blocking.

Preserve the approved staged handoff. Stage A consists of Steps 1–3, the independent benchmark harness and candidate measurements in Step 4, and all equality-affected existing test migrations plus new equality tests from Step 6, driven by the Compatibility inventory below (including the chosen direct INVALID_DISCRIMINANT outcome), all preserving the existing production Map API surface. Stage A must end with scripts/verify all green on its complete functional state, plus the experimental benchmark measurements and compatibility inventory reported to Planner. This is the staged resting-state gate; Stage B reruns the final gate after its relevant functional changes. No red-test resting state is allowed. Coder reports and returns rather than silently starting Stage B or claiming implementation_ready for the entire plan. Reviewer inspects Stage A artifacts/protocol and Planner resolves any findings before Stage B integration.

Stage B (production map integration, borrowed iterator migration, remaining tests and final validation) is authorized under supervisor decision devlead-1797884777813, subject to fresh Concept reconciliation approval relayed by ARC-1, the Stage A handoff/inventory review and Reviewer consultation on the acceptance amendment below. No affected execution resumes before that reconciliation approval. No further owner wait. Full implementation_ready and plan_completed still require the complete plan, normal validation and finalization; Stage A alone does not satisfy them. No plan-2/navigation work belongs to this line.

## Steps

1. Inspect src/value.rs, src/value_de.rs, src/types.rs, src/numeric.rs and src/json_schema.rs equality callers and representation-sensitive tests throughout src/. Preserve exact numeric conversion and bounds helpers; P1 changes equality, not conversion or range comparisons. Record any unrelated defect for the Planner, without repairing it.
2. Implement iterative semantic comparison in the value concern. Null/bool/string/bytes remain kind-strict; integer variants compare losslessly by sign and magnitude, including i128::MIN and u128::MAX; F64 compares only F64 with ordinary floating equality (zero signs equal, NaN never equal, infinities compare normally). Arrays compare positionally; objects compare by key/value regardless of insertion order. Implement PartialEq for ZerxValue and Map using this shared logic. Route literal_eq and const/enum/intersection/uniqueItems consumers to that logic; avoid recursive PartialEq fallback. Remove input-side F64 discriminator keying: integral and fractional float discriminator inputs fail directly with INVALID_DISCRIMINANT at the existing discriminator path; integer inputs across widths continue dispatching by lossless integer keys, and F64 literal discriminators remain invalid. Remove float_discriminant_key only if no remaining caller needs it; do not change unrelated numeric helpers. Implement iterative is_identical on ZerxValue comparing exact variant, float bits and recursively ordered object entries. Do not implement Eq or use an Eq wrapper for values containing NaN.
3. Implement Hash for ZerxValue (and Map consistently if exposed), normalizing equal integers and floating zeros, separating integer/float classes, preserving array order and combining object entry hashes independently of order. Reuse shared hashing for uniqueness buckets; every candidate collision is checked with semantic equality. Bounded-depth hashing is acceptable if consistent and documented at its code site, with full equality resolving collisions. Equality and identity must remain safe for arbitrarily deep externally constructed trees before parse-depth checks; hashing must not recurse without a bound. Keep first_duplicate's earliest-later/earliest-earlier error index rule.
4. Before measurements, implement the benchmark protocol below and validate all candidate workloads against the same ordered reference behavior. Compare current Vec baseline, Vec plus std HashMap<String, usize> index, and DIRECT IndexMap<String, ZerxValue>. IndexMap as a secondary index or duplicated-key tuple layout is excluded. Each candidate exposes reference pairs for equivalent benchmark access. Stage A measures candidates without changing production Map; Stage B integrates after the verified Stage A handoff; the landing gate is now resolved by devlead-1797883000420. Preserve entry/value borrowing and private deserializer access without materializing copied entry lists. Send measurements and selection to Planner; Planner records them in this plan after gates, not the Coder. No new owner approval is required for a selection within authorized candidates.
5. Implement the selected Map representation. Large construction and lookup must avoid quadratic scans. Overwrite retains first position; remove preserves survivor order (O(n) permitted); get_mut can mutate values only. Every live key has exactly one entry and matching index location. Successful insert/try_insert adds one entry; rejected try_insert retains its owned value and changes neither entries nor index. Preserve serde order, FromIterator last-write/first-position behavior, cloning, mutable navigation and borrowed deserialization. Implement iter reference pairs consistently for either selected representation in Stage B; keys()/values() are optional conveniences and must never block acceptance. Adapt src/value_de.rs positional access privately through representation-neutral borrowed indexing/iteration, without copying values or materializing an entry list; a private contiguous entry slice is not required. Keep existing error codes and paths. No unrelated schema or engine redesign.
6. Extend existing in-module value/types/json_schema tests, including the shared fixture compilation. Migrate representation assertions to is_identical only when exact representation is the purpose; do not weaken semantic assertions merely to pass. Add seeded generated matrices and edit sequences using std, as specified under Verification. Run targeted diagnostics during implementation and the final gate after all functional changes. Deliver a compatibility inventory mapping every existing test (grouped by module/name pattern when unchanged) to unchanged or intentionally changed behavior and its owning requirement, with explicit rows for the affected cases listed below. Hand inventory, results and incidental findings to Planner after Reviewer acceptance; do not edit docs or commit.

## Benchmark protocol (fixed before running)

Release Darwin, identical toolchain/build configuration for all candidates, sequential runs on this host. Record hardware, OS, compiler, commands, candidate definitions and raw results in a tracked benchmark artifact under benches/; no external benchmark library. Consume outputs using black_box/checksums. Use fixed 16-byte distinct keys, identical U64 values and deterministic seeded permutations. Include hit and miss lookup; overwrite existing keys; insert absent keys; remove first/middle/last positions with survivor order checks; iterate every entry. Build from empty with ordinary incremental growth for every candidate (no unequal pre-reservation). Clone/setup/reset are outside measured operation windows except build; charge key allocation equally. For edit workloads, use fixed-size batches and restore equivalent initial maps outside timing. At sizes 10, 1,000, 10,000 and 100,000 measure build, full lookup sweep, insert, overwrite, ordered remove and iteration separately. The baseline's expensive 100k case must still run; select repetition counts before looking at candidate outcomes.

Use two warmups and seven measured samples per cell, rotating candidate order by sample; each sample batches enough identical operations to last at least 20ms when feasible. Report median and median absolute deviation (MAD), with per-operation units and counts; do not include setup in operation times. A noisy cell has MAD/median > 10%; rerun that entire cell for all candidates once with 15 samples and report both runs, using the second result. Remaining noise expands the equivalence tolerance to max(10%, 3*MAD/median for either indexed candidate). Otherwise tolerance is 10%. No outcome-dependent exclusion of cells.

Measure steady and peak live allocated bytes with a std allocator wrapper in the benchmark process: start accounting before each candidate's construction, include keys, values, capacity and index allocations, sample steady after build and peak over build plus edit workloads, drop and verify accounting returns to baseline. Exclude fixture generation and allocator counter storage consistently, document accounting scope (live heap bytes, not RSS). Use separate untimed memory runs so instrumentation overhead cannot bias timings. Report memory bytes and ratio for each size.

Compare IndexMap to the own std-index candidate: IndexMap is at least equivalent if no timing or memory cell regresses beyond its cell tolerance. A tie within noise prefers IndexMap because it is proven and reduces maintained code. Otherwise choose the own index. Baseline is contextual and proves improvement/scaling, not a veto in favor of quadratic construction. For the selected production Map, acceptance is structurally expected linear total work under supervisor decision devlead-1797884777813 (DevLead authorized option B, partner agrees), superseding this plan's hardened timing gate. With fixed-length keys, each lookup performs exactly one std HashMap::get and one Vec index/key access, expected O(1), not a worst-case guarantee; incremental construction performs expected O(1) work per entry. Reviewer inspects the final production implementation for these properties and absence of scans in construction/lookup. Ordered removal may remain O(n).

Retain the original <20 timing target as MISSED, not passed or erased: measured own-index total lookup 23.9398x, direct IndexMap 26.2781x, own build 10.8306x passes the original target. Own lookup per-op rose approximately 12 to 29 ns; cache effects are a plausible hypothesis only, not a proven cause. Baseline 100k lookup was approximately 120745 ns/op. These retained measurements and the original selection arithmetic remain authoritative evidence. No reruns (including the previously proposed dedicated scaling mode), no raw edits, no candidate switch or selection-rule change. Production selection is own Vec plus std HashMap index. This acceptance amendment requires no functional retest by itself; Stage B functional integration still requires its final gates.


## Documentation

After successful verification, Planner updates docs/architecture/value-model.md with semantic equality/Hash/identity contracts, borrowed access (including the iter reference-pair migration and any optional keys/values methods actually delivered) and Map edit/index invariants, plus the selected map's dependency role, duplicated key storage, expected (not worst-case) lookup complexity and a concise measured comparison explicitly retaining IndexMap's memory and ordered-removal advantage linking to this archived plan and benchmark artifact. Basis: approved P1's durable equality semantics, no-copy interface and large-object complexity requirements. Measurements remain descriptive, not normative thresholds in permanent architecture.

Update docs/architecture/types.md to replace variant-strict PartialEq and cross-class literal rules with the shared integer-class-sensitive comparison, including uniqueness; replace the integral-float discriminator argument rule with direct INVALID_DISCRIMINANT refusal for every F64 argument, retaining integer-width keying and non-keyable F64 literals. Basis: approved P1 requires consistent semantic equality in validation consumers. Preserve non-equality validation order and all unaffected constraints. Update corresponding value-model/types inventory perspectives in docs/tests.md for identity, generated equality/hash conformance and indexed-map edit invariants. No new suite is needed: these extend existing unit boundary perspectives. Record benchmark methodology/results/choice in this plan and retain reproducible measurement artifacts under benches/. Update the existing accepted deep caller-held value clone/drop card in docs/bug.kanban.md to remove derived PartialEq recursion from its remaining defect scope; clone/drop/Debug/Serialize limitations remain accepted and are not repaired. Check the json-schema concern enum/const intersection wording against shared equality without editing it if still accurate. Card incidental findings in docs/bug.kanban.md or docs/backlog.kanban.md only as applicable, without scope expansion. No register supersession or new decisions entry: Concept C1 promotion belongs to Architect closeout. No definition, overview, Concept or other concern edits authorized.

## Verification

Required final gate: scripts/verify all on final functional state, covering formatting, lint, Lua on/off, isolated arbitrary_precision fixture and API doctests. Do not duplicate its subsets as additional final gates. Use existing build caches. Non-Darwin execution is outside this plan.

Extend in-module unit conformance tests with generated bounded values and pair/triple matrices: reflexivity except nested NaNs, symmetry/transitivity where applicable, equal implies equal hash, integers through all width/sign extremes, 2^53 neighbors, integers vs integral/fractional floats, signed floating zero, infinities, distinct/same NaN bits, nested array/object order permutations, bytes vs arrays/strings. For each admitted pair compare PartialEq with literal/const, imported enum membership and uniqueness outcomes (account for NaN non-reflexivity and existing schema-domain restrictions explicitly). Test representation identity distinguishes variants/zero bits/object order and accepts same-bit NaNs recursively. Deep value tests on bounded small thread stacks must cover semantic comparison, identity and hashing without recursive teardown masking the result. Include forced hash collisions to prove duplicate decisions still use equality, never hash alone. Preserve earliest duplicate paths and check the new class-sensitive const/enum intersections. Add end-to-end discriminated-union cases proving integral and fractional F64 input refusal is INVALID_DISCRIMINANT before branch literal validation, integer-width variants still dispatch, and float-literal variants remain invalid.

Use deterministic mixed Map edit sequences compared after each step against a simple Vec reference model: insert/overwrite/try_insert rejection/remove absent and present/get_mut/clone/reinsert, checking content, iteration order and every key lookup plus private index consistency. Include empty, duplicate keys, 100k keys and serde roundtrips. Borrowed accessor and deserializer tests must verify references point into original storage for strings/bytes/arrays/objects and entries; successful and failed navigation cannot clone or mutate the input. Assert the new iter reference-pair borrowed item type and backing-storage identity in Stage B; if optional keys/values methods are delivered, check their borrowing likewise; Stage A retains the old production signature.

Additional acceptance outside the functional gate: report the completed full release benchmark protocol and retained scaling/memory evidence above; no further measurement runs are authorized. Inspect the final selected production Map for the structurally expected linear acceptance defined above. Reviewer inspects raw results, candidate workload equivalence and selection arithmetic. A change to representation, hashing, allocator instrumentation, workload, compiler or relevant build configuration invalidates affected measurements; unrelated docs or explanatory comments do not. At finalization inspect changed permanent docs and counterpart edges using permanent-doc-consistency-check; functional tests are reused unless relevant functional inputs changed.

## Compatibility inventory (final report deliverable)

Coder supplies a complete inventory of existing tests, grouped by module/name pattern for unchanged cases, with explicit exceptions below. Planner records the final inventory here after verification. Unchanged groups retain their assertions; intentionally changed cases cite P1 semantic equality or representation identity, not merely a passing result.

| Existing case | Intended disposition | Owning requirement |
|---|---|---|
| types literal_eq_boundaries | Change integer/float comparisons to unequal; retain integer extremes, zero-sign float equality and NaN rules | P1 integer-class-sensitive equality |
| types reordered-object assert_ne in literal equality tests | Semantic equality becomes true; use is_identical to retain representation-order distinction | P1 semantic equality versus identity |
| types unique_items_numeric_equality_is_exact | Integer 1 and F64 1.0 are distinct; equal integer widths remain duplicates | P1 shared uniqueness equality |
| json_schema enum [1, 2.0] with I64(2) | Reject integer input against float-only matching member | P1 enum equality |
| json_schema enum [1.0,2] intersect const 1e0 | Retain float-member intersection acceptance; distinguish integer member from float const | P1 enum/const equality |
| json_schema enum [1,2] intersect const 1.0 | Refuse incompatible intersection with IMPORT_UNSUPPORTED | P1 enum/const equality |
| types float_literal_discriminator_stays_invalid | Unchanged | P1 retains kind-strict discriminator literals |
| types float_discriminant_key_boundaries | Remove with float_discriminant_key if the helper has no remaining caller; end-to-end discriminator refusal tests replace its obsolete conversion contract | P1 removal of input-side float discriminator keying |
| Existing integral-float discriminator input acceptance | Change to direct INVALID_DISCRIMINANT; integer arguments unchanged | P1 class-sensitive dispatch consistency |
| Representation-sensitive serde/import/numeric tests throughout src | Use is_identical where exact variants, float bits or order are asserted; retain expected representations | P1 representation identity |
| All remaining existing tests | Unchanged unless individually justified in final inventory | Existing contracts preserved outside P1 |

## Results

Acceptance amendment: devlead-1797884777813 authorizes structurally expected linear total work, not the hardened <20 timing gate. Own Vec plus std HashMap index is selected under the unchanged fixed comparison rule. Original timing target MISSED for own total lookup 23.9398x and IndexMap total lookup 26.2781x; own build 10.8306x passes. Own lookup approximately 12→29 ns/op; cache is a plausible hypothesis only. Baseline 100k lookup approximately 120745 ns/op. Own index duplicates key storage; IndexMap has lower measured memory and faster ordered removal. Original raw samples remain unchanged and no reruns are authorized.

Stage B completed and accepted by REV-4 with no blocking findings. Production storage is an ordered entry Vec and boxed standard HashMap index; the box keeps recursive inline storage small enough for the existing debug-stack gate. The measured candidate had an inline HashMap, so the retained candidate measurements are not a benchmark of the final boxed layout. Lookup/get_mut use one HashMap::get and one Vec access; insert/overwrite do not scan. Removal shifts and repairs indices in linear time. Index consistency, rejection ownership and borrowed storage identity are tested.

Final functional verification: scripts/verify all PASS (fmt, lint, test 511, test core 445, import-ap 511, api 6). Bench workspace release/offline cargo check PASS after its iterator adapter migration; no measurements rerun. Stage A gate was also green (507/441/507/6). These Coder results and Reviewer acceptance were reused at finalization; only documentation changed afterward. Version remains 3.3.0; combined 4.0.0 increment belongs to Concept closeout.

Measurements: benches/map_bench/REPORT.md, timing_raw.json and memory_raw.json retain environment (release Darwin, Apple M4, rustc 1.97.0), workloads, per-sample raw data, medians/MAD and noise arithmetic. All 24 timing cells and 12 memory cells passed workload-equivalence checks. Only 100k overwrite triggered the prescribed 7→15 sample whole-cell rerun; both runs are retained, final tolerances are 10%. Five IndexMap timing cells exceeded 1.100 versus own index (lookup at all four sizes, overwrite at 10k). The other 19 timing cells and every memory comparison passed. Thus the fixed no-regression rule selects own index; the noise-tie preference does not apply. This is unchanged by the authorized acceptance amendment.

The quadratic 100k baseline took about 8.11s/build and 24.15s/full lookup sweep (about 73s and 217s over warmups/samples respectively); whole timing invocation about 15min. Fast indexed 100k samples were below 20ms under the shared-repetition feasibility clause; Reviewer accepted this documented limit. No process variation or extra scaling invocation ran. The historical harness baseline delegates to production Map, whose layout changed in Stage B, so the current harness is compile-compatible but must not be rerun as if it still represented the measured Vec baseline. Original raw files remain the evidence.

Consumer migration: semantic PartialEq now equates integer widths and reordered objects, but separates integers from floats. Use is_identical for exact variants, float bits and order. Float discriminators fail directly with INVALID_DISCRIMINANT (also Lua Float); integer-width dispatch remains. Map::iter now returns borrowed (&str, &ZerxValue) pairs instead of references to owned tuples. Ordinary destructuring loops still work; replace key.as_str() with key or keys(), and use key.to_owned() when an owned String is needed (key.clone() only copies the &str reference). Borrowed keys()/values() were delivered. Other borrowed accessor signatures remain unchanged. The private deserializer uses positional borrowed get_entry access without materialized entry lists or value copies.

No new production dependency, lockfile change, incidental source defect or version increment. IndexMap is confined to the benchmark workspace. The json-schema concern's enum/const intersection wording remains accurate under shared equality, so that concern was not edited. The accepted deep-value card retains caller clone/drop/Debug/serialization and Lua equality limitations; ZerxValue equality/identity/hash are no longer in that defect scope.

### Final compatibility inventory

The seeded inventory above was implemented and reviewed; the following completes the test dispositions. Every existing test not in an intentionally changed group retains its prior contract.

| File / tests | Final disposition and owning requirement |
|---|---|
| src/types.rs literal_eq_boundaries | Integer/float unequal; integer extremes, float zeros/NaN/infinities retained; P1 shared equality |
| src/types.rs zerx_value_partial_eq_stays_variant_strict | Renamed zerx_value_partial_eq_is_semantic; semantic variant/order comparisons plus is_identical; P1 identity/equality |
| src/types.rs unique_items_numeric_equality_is_exact | Integer/F64 distinct, cross-width integer and float-zero duplicates, NaN distinct, exact neighbors retained; P1 uniqueness |
| src/types.rs float_literal_discriminator_stays_invalid | Unchanged; non-keyable float literals |
| src/types.rs float_discriminant_key_boundaries | Removed with caller-less float helper; replaced by discriminator_integer_widths_dispatch_and_float_inputs_refuse; P1 direct INVALID_DISCRIMINANT |
| src/types.rs unique_items deep/large-array/object-order/array-order/bytes cases | Existing contracts unchanged; shared equality reused |
| src/lua.rs unique_items_rejects_integer_and_float_duplicates | Renamed unique_items_separates_integer_and_float_classes; integer/float distinct and same-class duplicates; P1 uniqueness |
| src/lua.rs discriminated_union_integral_float_discriminator | Renamed discriminated_union_float_discriminator_is_invalid; integer dispatch retained, floats refuse; P1 class-sensitive dispatch |
| src/json_schema.rs import_enum_const_type_membership | Integer enum member accepts cross-width integers, float-only member rejects integers; P1 enum equality |
| src/json_schema.rs import_enum_const_equality_is_class_sensitive | New explicit enum/const/intersection/unique cases including retained float intersection and refused cross-class intersection; P1 shared equality |
| src/json_schema.rs import_embedded_number_enum_intersection_and_unique_items | Retain float intersection, refuse cross-class intersection, distinct mixed-class unique items, refuse same-class duplicates; P1 feature-graph equality |
| src/json_schema.rs import_literal_accepts_equal_numeric_values | Renamed import_literal_numeric_equality_is_class_sensitive; P1 literal/enum equality |
| src/json_schema.rs import_literal_nested_value_equality / import_literal_preserves_input_form | Nested class distinctions and exact input identity assertions; P1 equality/identity |
| src/json_schema.rs import_discriminated_union_accepts_integral_float_discriminant | Renamed import_discriminated_union_integer_discriminant_dispatch_and_float_refusal; P1 dispatch |
| src/json_schema.rs import_discriminated_union_float_literals_fall_back_to_one_of | Integer inputs reject float-only alternatives, float inputs accept through oneOf; float literal discriminator remains invalid; P1 dispatch/equality |
| src/value.rs, src/types.rs, src/json_schema.rs, src/lua.rs, src/schema.rs, src/delta.rs representation assertions | Respectively 56/18/17/30/13/26 Stage-A sites migrated to is_identical to retain exact expected representations; P1 identity, not weakened equality |
| src/types.rs new conformance/recursive-identity/forced-collision tests | Generated matrix checks shared equality, hash implication, symmetry/transitivity/NaN exclusions; collisions check earliest duplicate pair; P1 equality/hash |
| src/value.rs deep_values_compare_identify_and_hash_without_stack_overflow | New small-stack deep equality/identity/hash case with iterative teardown; P1 depth safety |
| src/value.rs map_mixed_edits_match_reference_and_index_invariants | New 500-edit seeded reference-model/index-invariant sequence including clone/rejection/serde; P1 indexed-map invariants |
| src/value.rs map_100k_keys_edits_and_index_invariants | New large-map lookups/edits/removal-repair/order case; P1 large-object behavior |
| src/value.rs map_iter_keys_values_and_accessors_borrow_backing_storage | New item-type/storage identity checks for iteration/accessors/navigation; P1 borrowed API |
| src/value_de.rs borrowed_map_entries_point_into_original_storage | New borrowed field/key pointer checks and failed-deserialization input identity; P1 copy-free deserializer |
| src/value.rs map_semantics | Extended FromIterator last-write/first-position and private index invariants; P1 map editing |
| Stage-B iterator-only migrations in src/value.rs object_order_preserved/map_semantics/keys_of, src/types.rs object_duplicate_key_semantics/object_passthrough/zerx_to_json, src/json_schema.rs import_literal_preserves_input_form, src/lua.rs literal_object_accepts_reordered_lua_table, src/delta.rs replace_object_leaf | Item type follows borrowed reference-pair API, behavior otherwise unchanged; P1 migration |
| src/value_de.rs remaining tests, src/policy.rs and every other existing test | Numeric conversion/bounds/keys/roundtrips/depth and all non-P1 contracts unchanged; no Stage-B removal/rename |

### Retained measurement summary

Median ns/op; complete timing/edit/iteration/MAD tables remain in benches/map_bench/REPORT.md.

| Keys | Workload | Vec baseline | Own index | IndexMap |
|---:|---|---:|---:|---:|
| 10 | build | 23.85 | 58.90 | 39.14 |
| 10 | lookup | 14.00 | 8.43 | 9.33 |
| 10 | insert | 38.87 | 54.79 | 35.53 |
| 10 | overwrite | 22.22 | 21.44 | 22.40 |
| 10 | remove | 14.44 | 53.26 | 26.00 |
| 10 | iterate | 0.51 | 0.52 | 0.52 |
| 1000 | build | 783.85 | 54.26 | 31.54 |
| 1000 | lookup | 1171.56 | 9.29 | 10.87 |
| 1000 | insert | 2338.83 | 54.60 | 30.70 |
| 1000 | overwrite | 791.68 | 21.90 | 22.57 |
| 1000 | remove | 534.16 | 2438.64 | 393.01 |
| 1000 | iterate | 0.50 | 0.50 | 0.50 |
| 10000 | build | 7833.79 | 51.98 | 29.55 |
| 10000 | lookup | 11691.49 | 12.29 | 14.14 |
| 10000 | insert | 16431.34 | 43.83 | 21.60 |
| 10000 | overwrite | 7987.54 | 26.05 | 28.99 |
| 10000 | remove | 11728.19 | 62696.96 | 9513.26 |
| 10000 | iterate | 0.70 | 0.70 | 0.71 |
| 100000 | build | 81135.56 | 56.29 | 38.12 |
| 100000 | lookup | 120745.01 | 29.41 | 37.15 |
| 100000 | insert | 164033.02 | 77.44 | 49.17 |
| 100000 | overwrite | 82834.02 | 89.44 | 92.33 |
| 100000 | remove | 124760.08 | 857800.23 | 117578.04 |
| 100000 | iterate | 1.13 | 1.24 | 1.11 |

Live allocated bytes (steady / peak), separate untimed run; fixture memory excluded.

| Keys | Vec baseline | Own index | IndexMap |
|---:|---:|---:|---:|
| 10 | 1184 / 2384 | 1880 / 3768 | 1208 / 2424 |
| 1000 | 81536 / 163088 | 165128 / 391216 | 149128 / 298264 |
| 10000 | 1208576 / 1224592 | 1909256 / 1941272 | 1224968 / 1240984 |
| 100000 | 9988608 / 10004624 | 15913992 / 15946008 | 10119688 / 10135704 |

### Final documentation checks

Mechanical consistency over changed concerns and counterpart documents: M1–M7 PASS; M8 WARN (types concern retains its existing splitting rationale within the permitted size); M9–M14 PASS. No caused or pre-existing mechanical FAIL in this scope. The size warning is accepted because the existing catalogue boundary and splitting rationale remain unchanged. Admission checked against authorized P1 contracts and expected-linear amendment; no new register entry or supersession. No unintended documentation contradiction found. Functional source stayed unchanged after Reviewer acceptance; only report/documentation finalization followed.
