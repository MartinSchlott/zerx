# Native Rust type acceptance and compatibility inventory

Companion to `docs/archive/PLAN_Z4_rust_types.md`. Baseline: 21f2b1c (P2 implementation c7ff1149fb40793f4eab08f135a079cc448624de). This ledger records assertions and dispositions, not inference from grouped counts.

## Existing behavior disposition

All existing test functions and assertions in `src/{value,value_de,types,schema,compiled,document,json_schema,vocabulary,lua,error,ecma_regex,z4_tests,numeric}.rs` and the AP integration fixture remain unchanged. No baseline test was removed, renamed or consolidated. The only `src/value_de.rs` production changes expose existing exact numeric functions crate-internally; the original mirrored consumer test and all its cases remain verbatim. Existing negative builder doctests remain verbatim. Runtime source other than root module wiring and those helper visibility annotations is unchanged.

P1 equality/map proof and compatibility ledger remain in `docs/archive/PLAN_Z4_values.md`; the complete P2 individual hardening and baseline ledger remains in `docs/archive/PLAN_Z4_compiled_schemas_inventory.md` (353 baseline rows). Neither is replaced by this document. Signed zero, reserved-number protocol, AP/off-on, refusal grammar/paths, depth/small-stack and cycle assertions remain in their accepted P2 owning functions. No benchmark was rerun; historical inline-index selection and timing MISS remain historical, while the final boxed index has expected-linear construction.

## Native trait and built-in acceptance

Functions below live in `src/native/tests.rs`; each row names concrete assertions in the accepted tests.

| Test | Accepted assertion / requirement |
|---|---|
| primitive_schemas_and_kinds_compile_and_convert | bool, string, char, unit primitives describe/import/compile and check their native kind; wrong-kind refusals |
| every_integer_width_has_exact_bounds_and_accepts_extremes | each signed/unsigned width including pointer widths and i128/u128 has exact bounds, accepts extrema, excludes outside values |
| integer_signedness_and_overflow_refusals_match_b2 | checked sign/range refusal and exact integral-float conversion agree with shared B2 helpers |
| float_exactness_narrowing_subnormals_and_signed_zero_match_b2 | integer representability, f32 narrowing, subnormals, signed zero, nonfinite refusal and schema-valid numeric gaps |
| lattice_convert_vectors_are_mirrored_through_native_conversion | all 18 existing consumer vectors re-driven through native FromZerx with exact expected outcomes/codes; no external dependency |
| containers_tuples_maps_sets_and_pointers_convert | arrays/Vec/tuples, string-keyed ordered/hash maps, sets and Box conversions, shapes and error paths |
| option_standalone_and_field_hooks_are_contextual | standalone null, field requiredness/schema, omit/absent/present hooks and nested Option ambiguity without syntax detection |
| vec_u8_and_bytes_are_distinct_and_bytes_moves_storage | integer byte array versus buffer, actual String/Bytes pointer and capacity preservation in both owned directions |
| sets_refuse_zerx_and_rust_equality_collisions | HashSet/BTreeSet output collisions under Zerx equality and target-equality input duplicates fail rather than merge |
| vec_payload_moves_and_cow_and_borrowing | Vec string payload storage moves; Cow and borrowed source remain correct without outer-allocation promises |
| rc_arc_unique_moves_and_shared_copies | unique shared wrappers recover ownership; shared wrappers preserve other owners while copying |
| borrowed_serde_deserialization_stays_borrow_preserving | native addition does not replace existing borrowed string/byte serde access |
| manual_named_registration_supports_recursion_and_schema_for | reservation before descending produces recursive refs and executable descriptions |
| distinct_origins_with_same_public_name_report_both_and_emitted_name | different manual declarations, including equal layouts, fail collision with origins/name |
| expanding_nonrepeating_recursion_fails_with_depth_error | bounded structural description refuses nonrepeating expansion |
| identity_encoding_is_length_delimited_and_pointer_escaped_once | distinct ordered/nested type and const tuples have unambiguous identity; slash/tilde refs escape once |
| consistency_helper_reports_structured_stages | conversion/check/input failures carry stage and structured underlying error |
| consistency_helper_reports_describe_import_and_compile_stages | invalid descriptions/import/compiler failures carry distinct stages |
| consistency_helper_bounded_generated_matrix_and_exclusions | bounded primitive/container matrices verify described output and input, with explicit gap counterexamples |
| tuple_arities_one_through_twelve_and_empty_containers | all supported tuple arities and empty containers compile/convert |
| zerx_value_describes_any_and_preserves_every_variant | dynamic variant passthrough/identity with nonfinite output refusal |

## Derive acceptance

Functions below live in `src/native/derive_tests.rs`.

| Test | Accepted assertion / requirement |
|---|---|
| struct_shapes_describe_and_roundtrip | unit/null, transparent newtype, fixed tuple and closed named structs |
| option_fields_aliases_context_and_skipped_fields | aliases/qualified Option hooks, omission/absence, present nested null, skipped Default data |
| adapter_fields_use_serde_bridge_with_explicit_schema_and_paths | explicit foreign schema, successful serde bridge, schema mismatch and nested conversion paths |
| unit_only_enum_is_a_string_enum | unit-only strings and refusal of nonmember/wrong kinds |
| external_tagged_enum_covers_unit_and_all_data_shapes | unit string, single-key newtype/tuple/named data and malformed shapes |
| internally_tagged_enum_is_closed_and_rejects_unknown_extras | tag selection with unit/named payloads, required fields and closed extras |
| generic_const_and_where_types_have_stable_distinct_identities | type arguments, const Fixed instantiations and where predicates retain distinct stable names and reuse |
| derived_recursive_and_mutually_recursive_types_terminate_and_roundtrip | concrete/mutual/recursive generic registration terminates and values roundtrip |
| derived_module_collision_names_both_origins_and_explicit_name_disambiguates | equal-layout module collisions and nested generic-origin collisions; explicit names resolve ambiguity |
| named_identity_manual_override_and_custom_schema_explicit_name | manual identities and explicit custom schema names cooperate |
| derived_owned_fields_move_allocations_and_borrowed_sources_stay_usable | nested derived String/Bytes pointer/capacity preservation and borrowed output check |
| traversal_order_does_not_change_named_definition_keys_or_documents | named definition keys/documents independent of traversal order |
| skipped_tuple_fields_are_absent_and_defaulted | skipped positional data absent from schema/output and read via Default |
| derived_composite_bounded_consistency_matrix | bounded composite instances pass all consistency stages |

Macro unit cases in `zerx-derive/src/lib.rs` cover parsing, supported renaming and invalid placements. `fixtures/derive-consumer/tests/consumer.rs` covers downstream feature wiring, generic/const/recursive/adapter expansion, all enum tagging shapes and From-only Ignored. These supplement native unit assertions; the consumer's first empty-lib result is not its integration-test count.

`fixtures/derive-compile-fail/src/main.rs` drives isolated manifests with offline metadata preflight and expected diagnostic substrings. Accepted cases: borrowed_slice_reference_from, borrowed_reference_from, unknown_option, duplicate_option, empty_option, bad_rename_all, invalid_placement, tag_tuple_variant, tag_newtype_variant, tag_property_collision, post_rename_field_collision, post_rename_variant_collision, adapter_missing_schema, adapter_schema_without_serde, adapter_with_skip, all_skipped_enum, empty_enum, unsupported_union, borrowed_str_from, borrowed_slice_from, ignored_describe, ignored_into, ignored_to. All failed for their required diagnostic; successful compilation, resolver failure or toolchain failure cannot satisfy a case.

## Final verification and feature matrix

COD-11 ran unfiltered `scripts/verify all` on the final functional tree, exit 0. REV-10 accepted that snapshot without blockers. Planner inspected retained gate logs and reused valid results; no functional changes followed submission.

| Gate | Accepted result |
|---|---|
| fmt | PASS root, macro, AP, consumer, harness |
| lint | PASS all declared manifests/targets, warnings denied |
| test | PASS 312, Lua+derive |
| test core | PASS 233, neither feature |
| test lua | PASS 298, Lua only |
| test derive | PASS 247, derive only |
| import-ap | PASS 312 library + 7 integration, isolated AP with Lua+derive |
| import-ap derive-off | PASS 298 library + 7 integration, isolated AP with Lua only |
| api | PASS 6 existing negative cases; pre-existing ignored error doctest |
| derive macro | PASS 7 |
| derive consumer | PASS 4 integration; empty lib target explains summary zero |
| derive compile-fail | PASS 23 diagnostic-checked cases |

Step-2 targeted native checks passed before macro implementation and remain stage evidence only. No non-Darwin execution is claimed; only own runners are allowed there. No P1 benchmark rerun or old P2 revalidation was required absent relevant changes. No construction-zone failure or required acceptance remains pending.

Removal inspection finds no type_name-based public naming, consumer Conversion context or new Lattice dependency. Remaining type_name occurrences are explanatory/test helpers; Lattice mentions identify existing/mirrored read-only vectors. Only syn/quote/proc-macro2 are direct macro dependencies; no new test library. Root/AP feature graphs remain separate.

## Migration and concept completion reconciliation

| Contract / migration topic | Durable evidence / current migration coverage |
|---|---|
| P1 equality, identity, indexed ordered maps, borrowed iteration | P1 archived plan; migration Build/compile section and README map notes |
| P2 compiled graph, required/default, array rest, check/parse/strip/refine | P2 archived plan and individual appendix; migration Build/compile section |
| P2 explicit recursion, leak-free refs and document fidelity | P2 appendix; migration Explicit recursion and Documents/vocabulary/export sections |
| P2 native vocabulary, fail-closed refusals, removed policy/delta and retained Lua | P2 appendix; migration Documents, Navigation, Removed policies sections |
| P6 native traits/borrow helper, Bytes/Ignored, owned/borrowed delegation | native tests above; migration Native Rust types and owned conversion |
| P6 stable generic/const names, recursion and collisions | manual/derive identity tests above; manual migration example and identity discussion |
| P6 field Option, enum shapes, skips, constrained attributes and explicit adapter | derive/negative fixtures above; migration Field hooks section and adapter example |
| P6 numeric/set/nested Option gaps and consistency helpers | numeric/set/consistency tests above; migration Correspondence limits section |
| Compiling examples for current runtime, serde, check/parse, refs, vocabulary, exports, mutation/check and native derive/manual adapter | README and full migration document checked with rustdoc against accepted all-feature build; historical before prose labeled |

Produced values satisfy schemas for accepted inputs; no universal Rust roundtrip promise covers numeric exactness gaps, standalone nested Option, skipped data or unordered collection order. FromZerx numeric acceptance may exceed strict integer schema classes. Adapter schema honesty remains the caller's obligation, observable through consistency failure. Set conversion refuses collisions/duplicates. These are explicit limits, not unimplemented P6 work.

Finalization keeps version 3.3.0 unchanged; Architect owns the combined 4.0.0 closeout and decision promotion. No other project, release, tag, publication, main merge or push belongs to this line. Non-blocking summary-display defect is carded in `docs/bug.kanban.md`; unused integer macro annotations are recorded in `docs/backlog.kanban.md`.
