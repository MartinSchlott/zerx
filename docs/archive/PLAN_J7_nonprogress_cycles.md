# Reject non-progressing imported reference cycles

## Context & Goal

The owner, through DevLead, commissions import-time rejection of every reachable cycle that can traverse only same-input edges. Currently a root self-reference imports and validating `1` reaches `parse_depth_exceeded`. Keep memoised lazy placeholders and all existing document, import-walk and validation depth bounds. All options and entry points converge on `from_json_schema_inner` in `src/json_schema.rs`; verify the policy/options call graph as part of implementation.

## Breaking Changes

Yes: formerly accepted non-progressing recursive schemas are refused at import. Authors must introduce actual sub-value descent on every recursive cycle or remove that cycle. Valid recursive structures continue to work. No data migration. No public API extension, dependency, release or version bump. Reuse `ErrorCode::IMPORT_UNSUPPORTED` with a meaningful message identifying the reference cycle and a failing schema path; do not introduce a new error code.

## Dependencies

None. Lattice is a read-only reference, never a build/test dependency.

## Steps

1. Inspect the importer dispatch and every consumed child position, including nullable collapse, unions, object properties, arrays/tuples and record values, and all public/policy/options import entries. Implement detection at the shared import boundary, using the actual consumed schema-child graph rather than scanning arbitrary JSON keys. `$ref`, `anyOf`, `oneOf`, nullable wrappers and other same-value wrappers are non-progress edges; object fields (including optional), array/tuple elements and record values are progress edges. Detect any cycle in the reachable non-progress subgraph, including cycles reached after descent. Merely finding one descent in a whole SCC is insufficient. Shared completed definitions must not conceal edges. Unused definitions and annotation/default/example payloads do not introduce traversable schema edges. Retain placeholder resolution, memoisation, depth bounds and existing malformed-reference handling. An iterative graph check is suitable; avoid unbounded new recursion. Document the invariant with a focused explanatory comment.
2. Mirror the eight reference cases as repository-owned tests: recursion-self, recursion-mutual, recursion-oneOf, recursion-anyOf, recursion-mixed rejected; recursion-mutual-field, recursion-shared, tree accepted with valid and invalid payload checks. Read their concrete schemas and values from the read-only sibling repository `../lattice/spec/vectors/schema.json` and prose in `../lattice/spec/schema.md` under local definitions/references, but embed the cases locally. Exercise default and explicit options, policy/resolver paths as applicable, and shared implementation via the existing isolated arbitrary_precision fixture. Add regressions for a descent above an inner self-cycle, optional fields, progressing arrays/tuples/records, nullable wrappers, escaped reference ids, shared DAG references, and cycle-looking annotations/defaults/examples/unused definitions. Assert rejection is at import with meaningful diagnostic and existing error code, not validation depth exhaustion.
3. Run the required verification gate and report the changed files, results and any incidental defects to the Planner. Do not edit documentation, publish, bump versions, commit or push.

## Documentation

After verification, update `docs/architecture/json-schema.md`, including the named `zerx-json-schema-import` profile and reference-resolution rules, to state the non-progress cycle rejection and retained support for progressing recursion. Basis: the owner's explicit durable import semantics require rejection on every same-input cycle while preserving real sub-value recursion. Update `README.md`'s import profile/recursive-support description and `docs/architecture/policy.md` if needed to clarify that all option/policy paths share this rule (same owner-mandated boundary invariant). Explicitly distinguish current working-tree behaviour from released behaviour: the rejection takes profile/release effect only in the later release that names it. Profile version 3.2.7 continues to name its released rules, which accepted these cycles; do not present rejection as released 3.2.7 behaviour. No crate or profile version bump and no release claim; leave README's status line untouched. No register supersession or new decision entry. Update `docs/tests.md` only if its existing inventory needs a boundary coverage correction. Archive this plan at completion.

## Verification

`scripts/verify all` is the required final gate per `docs/tests.md`: formatting, lint, all-feature tests, feature-off tests, isolated arbitrary_precision import tests and API doctests. New regressions run within these gates; targeted tests are diagnostic only. Reuse valid gate results unless relevant functional inputs change. Run locally on Darwin; never GitHub-hosted CI. Review docs for consistency and run `git diff --check` after documentation finalization. Commit only this plan's files and push main after acceptance; leave `.claude/` and any unrelated files untouched. No version bump (explicit owner instruction).
