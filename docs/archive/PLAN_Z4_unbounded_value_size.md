# Remove size-dependent validation work rejection

## Context & Goal

DevLead rejected the fixed total execution cap introduced by the preceding validation fixes. On zerx-4 at 082ada9 valid flat arrays fail after one million schema evaluations, earlier with anyOf items. Lattice treats million-element arrays as ordinary values. Remove this regression from every validation path without replacing it with another size cap. Work, commit and push on zerx-4 only; no merge, release, tag, hosted CI or other-project changes.

## Breaking Changes

No additional breaking change. Restore admission of valid large inputs. Keep public nesting bound, per-position same-value limit, error taxonomy and accepted navigation budgets.

## Dependencies

None. Keep pinned Rust 1.98.1 with existing components. Version remains unreleased 4.0.0.

## Steps

1. Remove MAX_EXECUTION_WORK, work_limit_error and ExecutionWork bookkeeping/parameters from compiled check/parse and their helpers. Remove Lua TransformCtx total-work state/charging. Remove stale comments describing a total validation cap. Do not retain no-op accounting or introduce a replacement evaluation cap. MAX_NAVIGATION_WORK and navigation accounting remain unchanged.
2. Preserve 1024 same-value step guard, per-container nesting guards, heap frames and fatal propagation of all remaining resource errors. Inspect and confirm same-value step count resets for each child/value position and is not cumulative across siblings, across check, parse, views/defaults and Lua candidates. Preserve all gate ordering, defaults, stripping, first-success anyOf, exact-one oneOf and error paths.
3. Extend existing unit suites with large flat-array and object regressions using plain integer schemas and anyOf[string,integer] schemas. Each case must exceed the removed one-million-evaluation threshold by a clear margin; cover check and parse, including SchemaView checks and compile-default admission through the shared engine. Use inexpensive repeated primitives and normal existing suites, no new dependencies. Include suitable large Lua table validation. Demonstrate that many siblings each with short same-value chains pass while overlong same-value chains still fail fatally; existing tests may provide the latter. Avoid unnecessary retained large payload copies or timing assertions. Inspect all execution-cap references to confirm removal while retaining navigation limits; report the search result as acceptance evidence, not a source-text unit test.
4. Run targeted diagnostics, then scripts/verify all on 1.98.1. Send final implementation to Reviewer and close to Planner only after acceptance. No docs or commits by Coder; no wholesale restore/checkout of shared files.

## Documentation

After verification update README.md, docs/migration-zerx-4.md, docs/architecture/schema-core.md and docs/architecture/lua.md to remove total-work cap claims. State validation does not reject values solely for their size; retain same-value/nesting limits and separate navigation budgets. Basis: DevLead's explicit correction and Lattice's authorized ordinary million-element input requirement. No decision supersession. Tests stay in existing suites, so docs/tests.md inventory needs no change. Archive this plan with final results. Historical archived plan remains an accurate record of the earlier implementation.

## Verification

Required final gate: scripts/verify all, every gate from docs/tests.md, on Rust 1.98.1. Reuse unchanged results only under the existing verification contract. Large regression cases are behavioral unit/boundary checks in existing suites; no benchmark threshold or new suite. Inspect final diff for no changes to navigation limits; search for removed execution-cap names and messages. Finalize only after independent validation, permanent-doc mechanical consistency checks and clean diff checks. Commit authorized source/tests/docs and push zerx-4. Report commit and confirmation that same-value steps restart per value position.


## Completion

Removed the compiled and Lua total-work cap without replacement. Same-value steps remain bounded at 1024 and restart for each child/value position across check, parse, views/defaults and Lua. Navigation code and limits are unchanged. Existing stack-safety and fatal-limit tests remain green.

New cases pass: plain arrays and objects with 1,100,000 values; anyOf[string,integer] arrays and objects with 400,000 values (1.2M evaluations), check/parse and projected views; large compile-time defaults and parse insertion; equivalent Lua tables; 2,048 siblings each using a 32-ref chain. Final scripts/verify all on 1.98.1 passed: fmt, lint, test 323, core 242, lua 309, derive 256, AP 323/309, api 6, derive macro 7, derive consumer (4 integration tests in log), derive compile-fail 23. REV-5 accepted the last implementation; no functional edits followed acceptance.

The removal search over src found no MAX_EXECUTION_WORK, work_limit_error, ExecutionWork or charge_work references. Navigation lines are unchanged in the source diff. The pre-existing non-Lua unused root_id warning is carded separately in docs/bug.kanban.md. No version increment: unreleased 4.0.0 remains 4.0.0.
