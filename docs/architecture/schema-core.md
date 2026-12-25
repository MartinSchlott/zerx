# Concern: Schema Core

## Purpose

- This concern MUST own builder assembly, explicit compilation, immutable graph execution and conservative schema views.

## Non-Goals

- Individual type constraints MUST remain owned by `types`; document interpretation MUST remain owned by `json-schema`.

## Consumes from

- `errors`: `ErrorCode` (open module-owned code catalogue)

- `errors`: `ZerxError` (structured validation failures)
- `value-model`: `ZerxValue` (borrowed input and owned output)
- `value-model`: `Map` (ordered object values)
- `value-model`: `JSON Pointer parsing` (shared decoded value paths)
- `types`: `type constraints` (scalar and container validation)
- `json-schema`: `Vocabulary` (admitted domain and owned format meanings)

## Provides to

- `types`: `Schema` (typed builders and shared modifiers)
- `json-schema`: `compiled graph` (native document import/export substrate)
- `lua`: `compiled graph` (schema-directed disambiguation and execution)
- `value-model`: `MAX_PARSE_DEPTH` (shared value nesting bound)

- `rust-types`: `compiled graph` (consistency checking of described values)
- `rust-types`: `MAX_PARSE_DEPTH` (bounded structural description)

## External Contracts

- Builders MUST compile explicitly before execution.
- Compiled handles and views MUST support Send+Sync sharing.

## External Services

None.

## Architecturally Significant Dependencies

- `serde` defines the generic serialization boundary.
- `serde_json` defines the legacy validator-fragment interface.

## Constraints

### Compilation and ownership

- Typed builders MUST remain cheap, infallible and immutable under chaining.
- Universal modifiers MUST preserve the builder type; type-specific methods MUST remain inherent.
- Compilation MUST freeze an immutable root and node-id arena; recursive edges MUST NOT own graph ancestors.
- Definitions and references MUST be explicit; lazy thunks MUST NOT resolve on validation paths.
- Nested definitions MUST merge into the root namespace and refuse conflicting names.
- Compilation MUST diagnose unresolved/duplicate definitions, defective payloads, invalid patterns and discriminants.
- Every same-input cycle MUST be rejected even beside a progressing alternative; object fields and array elements MUST count as progress.
- Semantic default invalidity MUST NOT fail import, compilation or borrowed checks of absent fields.
- Owned parsing MUST validate a default when inserting it at its resolved field position.
- Builder payloads exceeding the value-depth bound MUST be discarded safely and recorded as compile-time defects.
- Shared callbacks MUST be pure Send+Sync predicates; arena ownership MUST release recursive graphs without owner cycles.
- Borrowed-handle validation traversal MUST perform no locks, atomic updates, thunk execution or per-node Arc cloning.
- Value, document and reference-walk guards MUST refuse excessive input before stack exhaustion, including on a debug small stack.

### Operations

- Borrowed check MUST preserve the original tree and copy no value, string or buffer payload.
- Owned parse MUST move retained payload storage and reconstruct object fields in declaration order before retained extras.
- The serde convenience MUST serialize once and invoke owned parse on an explicitly compiled handle.
- The engine MUST apply depth/type/structural gates, scalar/container constraints, child processing and effective-value refinements in that order.
- Check MUST test an object's fields that admit only fixed values, including the absence of required ones, before all its other members, so that the sender's member order cannot make variants with a distinguishing constant exponential; their errors MAY therefore precede those of other members.
- Nullable null MUST short-circuit local constraints inside the admitted vocabulary domain.
- Check MUST enforce closed extras even when parse stripping was selected.
- Parse MUST apply prestrip/strip before required/default processing and closed-extra rejection.
- Explicitly required imported fields MUST fail when absent even with a default.
- Builder fields with defaults MUST be omittable without optional; check MUST accept absence without insertion.
- Parse MUST validate an inserted default; explicit null MUST NOT mean absence.
- Refine MUST observe original input in check and transformed children/defaults/stripping in parse.
- Check and parse MAY disagree when refinements depend on inserted defaults or stripping; check MUST NOT construct a transformed copy.
- Container nesting MUST be counted independently of same-value schema transitions.
- The container bound MUST hold for every position the engine walks; borrowed check MAY accept open positions under the unrestricted vocabulary unwalked, so acceptance there is no guarantee about the depth of a caller-built value. A restricted vocabulary MUST walk them with the bound.
- Same-value traversal MUST have stack-safe bounds that restart per value position without accumulating across siblings.
- Validation MUST NOT reject valid values solely for input size through a fixed total-work cap.
- Resource exhaustion MUST propagate as its own error through variants, default insertion and SchemaView alternatives.
- Union branches MUST have isolated state; anyOf MUST choose the first success.
- oneOf MUST return a unique transformed output only after exclusivity is established and preserve the full match-count diagnostic.
- Failed edits MUST NOT roll back caller mutation; transactional callers MUST stage or clone explicitly before root validation.

### Navigation

- Views MUST share arena ownership and vocabulary with canonical deduplicated entry sets; plain virtual Any MUST remain domain-restricted.
- Navigation MUST expand refs/variants only while descending; terminal nodes MUST retain their own oneOf/refine constraints.
- Empty-path view check MUST equal root check; alternatives of parents left during descent MUST merge as anyOf.
- Parent requiredness, defaults, size/uniqueness constraints and sibling conditions MUST NOT become child constraints.
- Existing subvalues of valid whole values MUST pass projected checks; projected success MUST NOT authorize whole-value mutation.
- Views MUST expose navigation, check and possible-types only, without parsing, defaults, export, mutation or recompilation.
- Excluded MUST mean structurally unreachable under the conservative walk, not a satisfiability proof.
- Open positions MUST carry a usable domain-restricted view; Excluded MUST remain absorbing after pointer syntax validation.
- Object segments MUST be literal decoded keys; array indices MUST use canonical unsigned decimal grammar.
- Canonical overflowing indices MUST be Excluded for arrays while remaining literal object keys.
- Mixed alternatives MUST retain viable object/open interpretations of array-invalid segments.
- Scalars and closed missing children MUST yield Excluded; all-array invalid grammar MUST yield InvalidPath.
- Navigation MUST use bounded iterative deduplicated worklists and fail distinctly on depth/work/entry exhaustion, never return a partial view.
- possible-types MUST combine conservative classes without executing predicates or proving satisfiability.
- Queries MUST allocate scratch only on demand; nonusers MUST incur no navigation node storage, startup traversal or per-check branch.

## Related Decisions

- `D-compiled-schema-execution`
- `D-operation-specific-strictness`
- `D-zerx3-schema-behavior`
- `D-result-only-lossless-export`
- `D-graph-sharing-schema-views`
- `D-conservative-schema-projection`
