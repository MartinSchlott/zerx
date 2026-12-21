# B1: Additive map and value access

## Context & Goal

Main is the compatible 3.x line consumed by unpinned git callers. DevLead's owner-approved commission adds ordered-map editing and RFC 6901 value access. Release 3.3.0 is already tagged; this work remains unreleased. B2 deserialization is a separate subsequent plan.

## Breaking Changes

No. Preserve every existing signature, PartialEq, Map::iter, insert, serialization and validate semantics. Keep the internal Vec. No version bump, tag or publication.

## Dependencies

No new dependencies.

## Steps

1. In src/value.rs add ErrorCode::DUPLICATE_KEY ("duplicate_key") and these approved public methods:
   - Map::try_insert(&mut self, key: impl Into<String>, value: ZerxValue) -> Result<(), (ZerxError, ZerxValue)>. Reject an existing key with DUPLICATE_KEY, path containing that key, and return the supplied value without cloning or discarding it. Leave existing content and order unchanged. Insert absent keys at the end.
   - Map::remove(&mut self, key: &str) -> Option<ZerxValue>. Remove the matching entry and preserve the relative order of remaining entries; absent keys return None without mutation.
   - Map::get_mut(&mut self, key: &str) -> Option<&mut ZerxValue>.
2. Reuse src/delta.rs parse_pointer and parse_index by making them crate-visible (or moving them to one private shared module with all existing callers using it). Preserve existing delta behaviour and diagnostics. Do not duplicate escape/index parsing.
3. Add ZerxValue::pointer(&self, path: &str) -> Result<&ZerxValue, ZerxError> and pointer_mut(&mut self, path: &str) -> Result<&mut ZerxValue, ZerxError>. Parse the entire pointer before walking. Empty pointer returns root. Walk objects by decoded key and arrays by shared strict index parser; object keys that look numeric remain literal. Missing object keys use MISSING_PARENT, out-of-bounds arrays INDEX_OUT_OF_RANGE, scalar descent INVALID_PATH; malformed syntax/index uses INVALID_POINTER. Use existing delta error-path conventions: invalid index carries consumed parent path, missing/out-of-range/scalar descent includes failing segment. No tree mutation during navigation, including failure. Prefer iterative walks so caller-built deep values add no recursion risk. For missing object keys mirror delta descriptors: expected("existing parent key") and received(the decoded segment). Other pointer failures carry no expected/received descriptors, matching delta. No new public items beyond listed methods and DUPLICATE_KEY.
4. Extend existing in-module value tests for successful/rejected insertion with ownership recovery, order after deletion/reinsertion, absent lookup/removal, mutation through get_mut and pointer_mut, root and empty-key pointers, escaped slash/tilde and ~01 decode order, Unicode keys, numeric-looking object keys, nested arrays/objects, malformed escapes and absent slash, invalid indices (leading zero, sign, dash, whitespace, non-ASCII digits, overflow), out-of-range and scalar descent. Assert precise error codes/paths and unchanged tree after failed pointer_mut. Retain regression coverage for delta parsing and Map::insert/iter behaviour.

## Documentation

After verification, add a `Dynamic value access` Features entry in docs/definition.md covering ordered map editing and RFC 6901 read/mutable access. Basis: the owner explicitly commissioned these public value-access capabilities. Update README.md to document the additions explicitly as unreleased, signatures, recovery of rejected values and pointer errors. Update docs/architecture/value-model.md with ordered deletion, duplicate rejection and shared RFC 6901 pointer semantics, including no mutation on navigation failure. Basis: owner-approved additive access contracts and compatibility requirement. Update docs/architecture/schema-core.md and its value-model counterpart edge if needed to identify the shared pointer service, preserving all Delta/Replace rules; basis: owner requires both interfaces to share the same parsing semantics. Update docs/architecture/errors.md only as needed for its shared value-model error description/counterpart edge; basis: the structured-error interface now also serves value navigation and duplicate rejection.

Supersede D-result-only-api in docs/decisions.md with D-result-only-api-with-insert-recovery, preserving its requirements except the narrow Map::try_insert Result<(), (ZerxError, ZerxValue)> exception needed to recover rejected input. Clarify in the replacement that absence from get/get_mut/remove is a lookup result, not a fallible-operation error. Basis: DevLead explicitly approved this durable exception on behalf of the owner. Move the original to Superseded, point it at its replacement, and update all Related Decisions and textual references throughout docs/architecture that refer to the old slug. This reference change does not authorize altering any other contract. Update docs/tests.md's value inventory in place to include ordered map editing, pointer navigation and RFC conformance. Archive this plan at completion. B2 remains an explicitly commissioned subsequent independent plan dispatched by this conductor after B1 completion; it is not deferred backlog and needs no card. No other product scope changes.

## Verification

Run scripts/verify all on local Darwin only; all gates must pass. Existing gate coverage includes root both feature configurations, isolated arbitrary_precision fixture, clippy, fmt and API doctests. New tests extend the existing unit boundary with failure, order, mutation and RFC conformance perspectives; no new suite or dependency. Review diff for unchanged existing public signatures/PartialEq/Map::iter/validate semantics, no dependency change and no unrelated files. Planner checks changed documentation against permanent-doc-consistency-check, commits only this plan's files and pushes main; exclude untracked .claude/. No release/version increment for B1.
