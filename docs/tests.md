# Verification

`scripts/verify` resolves its output root through `cargo metadata` (the Cargo target directory; a
local Cargo configuration may redirect it). Below, `<target>` stands for that directory. The runner
needs `cargo` and `python3` on `PATH`.

`scripts/verify` is zerx's canonical verification entrypoint. `scripts/verify all` is the
pre-commit / final-validation gate — run it before considering any change done.

## Usage

```
scripts/verify all                  # every gate below
scripts/verify fmt
scripts/verify lint
scripts/verify test [FILTER]        # lua + derive
scripts/verify test core [FILTER]   # neither feature
scripts/verify test lua [FILTER]    # lua only
scripts/verify test derive [FILTER] # derive only
scripts/verify import-ap            # isolated AP, lua + derive
scripts/verify import-ap-derive-off # isolated AP, lua only
scripts/verify api [FILTER]
scripts/verify derive-macro
scripts/verify derive-consumer
scripts/verify derive-compile-fail
scripts/verify zerx3-compatibility
scripts/verify --help
```

`FILTER` is passed through as the libtest name filter, e.g. `scripts/verify test strip_unknown`.

## Exit statuses

| Status | Meaning |
|---|---|
| `0` | every requested gate passed, or `--help` was printed |
| `1` | the Cargo target directory could not be resolved (`cargo metadata` or `python3` failed); nothing was executed |
| `2` | `BUSY` — another verification run holds the lock; nothing was executed |
| `64` | usage error; nothing was executed |
| `70` | the runner could not establish process-group ownership of one of its owned subprocess groups; the lock is retained |
| `71` | the owned process group survived `TERM` **and** `KILL`; the lock is deliberately retained |
| `124` | a gate exceeded its timeout (300s) |
| `129` / `130` / `143` | the runner was interrupted by `HUP` / `INT` / `TERM` and cleaned up its owned process groups |
| other | the failing gate's child exit status, passed through verbatim (cargo typically `101`) |

## If a lock was left behind

`scripts/verify` serialises runs through `<target>/verify/.lock`. Four distinct situations can
leave that lock in place, and they are **not** interchangeable — each needs a different check
before removal.

- **`BUSY — stale lock from dead pid <n>`** — the recorded owner is provably dead, so nothing
  is holding the build directory. Safe to clear directly: `rm -rf <target>/verify/.lock`.
- **`BUSY — verification lock present with incomplete metadata`** — the runner cannot tell an
  abandoned lock from a healthy runner two instructions into its own startup. Check first
  whether a `scripts/verify` is actually running; clear the lock only if none is.
- **exit `71`** — retained deliberately, because something this run started survived `TERM`
  and `KILL`. **Not** a bare `rm -rf` case. The `FATAL` line names which target survived, and
  they carry different urgency:
  - *gate process group* — identifier also in `<target>/verify/logs/<gate>.pgid`. These are
    cargo/rustc processes that **do** hold this run's `CARGO_TARGET_DIR`. Clearing the lock
    while they live lets the next run share the build directory with them.
  - *watchdog process group* — identifier in `<target>/verify/logs/<gate>.wpgid`, a different
    file. Its members are a shell and a `sleep`; they do **not** hold `CARGO_TARGET_DIR`. The
    lock is still retained because the runner cannot prove what it cannot kill, but the
    remediation is a stuck `sleep`, not a build hazard.
  - *bare child* — a PID rather than a PGID, on the path where the group was never read.

  Recovery in all three cases: inspect the survivors with `pgrep -g <pgid> .` (the trailing
  pattern is required on macOS) or `ps -p <pid>`, remediate by hand, confirm independently
  that `kill -0 -<pgid>` — or `kill -0 <pid>` — now fails, and only then remove the lock.
- **exit `70`** — the runner could not establish process-group ownership of one of its two
  owned subprocess groups and aborted. Which one is named in the `FATAL` line:
  - *gate child* — the direct cargo child was reaped, but any rustc descendants it had already
    forked could not be enumerated or killed; they are re-parented and no longer reachable
    from the runner.
  - *watchdog* — the gate group was swept normally, but the watchdog's `sleep` child could not
    be reached. Harmless to the build directory, but still unproven.

  This is the least safe case to clear casually: unlike exit `71` there is no group identifier
  to re-check. Recovery: verify nothing is still writing under `<target>/verify/` — inspect
  candidates by hand (`ps`/`lsof +D <target>/verify`) rather than trusting a bare
  `pgrep -f 'rustc|cargo'`, which also matches unrelated developer and agent processes —
  terminate what belongs to the aborted run, and only then remove the lock. Exit `70` also
  signals a host-environment problem worth reporting, not just a lock to clear.

## Gates

| Gate | Command | Covers | Excludes | When |
|---|---|---|---|---|
| `fmt` | `scripts/verify fmt` | rustfmt for root, macro, AP, consumer and negative-fixture harness | runtime behavior; isolated negative-case sources | `all`; invalidated by Rust edits |
| `lint` | `scripts/verify lint` | clippy root/AP all features and all targets, macro/consumer/harness, warnings denied | intentionally invalid negative-case crates | `all` |
| `test` | `scripts/verify test` | root library, Lua and derive enabled | doctests and downstream fixtures | `all` |
| `test core` | `scripts/verify test core` | root library, both optional features disabled | optional implementations | `all` |
| `test lua` | `scripts/verify test lua` | root library, Lua enabled and derive disabled | derive implementations | `all` |
| `test derive` | `scripts/verify test derive` | root library, derive enabled and Lua disabled | Lua implementations | `all` |
| `import-ap` | `scripts/verify import-ap` | isolated AP library and feature integration with Lua and derive | root doctests | `all` |
| `import-ap derive-off` | `scripts/verify import-ap-derive-off` | isolated AP library and feature integration with Lua, derive disabled | derive implementations | `all` |
| `api` | `scripts/verify api` | negative builder compile-fail doctests, all features | runtime behavior and diagnostic classification | `all` |
| `derive macro` | `scripts/verify derive-macro` | proc-macro unit tests | consumer compilation | `all` |
| `derive consumer` | `scripts/verify derive-consumer` | downstream feature wiring and expanded derivations | negative diagnostics | `all` |
| `derive compile-fail` | `scripts/verify derive-compile-fail` | isolated negative Cargo fixtures with required diagnostic substrings and metadata preflight | runtime behavior | `all` |
| `zerx3 compatibility` | `scripts/verify zerx3-compatibility` | pinned zerx 3 differential builders/imports, generated values, Lua, diagnostics, output and export; fixture fmt/clippy run in their gates | standards conformance; removed 3 APIs | `all` |
| *(all)* | `scripts/verify all` | every row above once, same build configuration per gate | — | pre-commit, final validation |

Gate caches are retained across runs. Costs depend on feature/configuration caches; no clean build is required without a concrete reason. The consumer fixture has an empty library target before integration tests: inspect its integration result in the log rather than interpreting the summary's first result as the whole suite.

`fmt` builds nothing, but like every gate it resolves the target directory, takes the lock and
writes its log; on failure it lists the files rustfmt would change. Apply formatting with `cargo fmt --all` as its own change, not mixed into a functional
diff.

Root/AP lint runs all features; the root runtime matrix proves all Lua × derive combinations compile and pass. Intentionally invalid compile-fail cases are checked by the diagnostic harness rather than clippy.

## Test inventory by area

zerx keeps tests in-module (`#[cfg(test)] mod tests`) inside the file they test. The isolated
`fixtures/json-schema-arbitrary-precision` package compiles the same production `src/lib.rs`
as its library target, so shared tests can inspect private stored variants without adding a
public API or production feature. Its own `[workspace]`
and lockfile keep `arbitrary_precision` out of the root dependency graph; both lockfiles pin the
same dependency versions. The fixture runs the full library suite, including generic payload
serialization and validation, plus its feature integration tests. These confirm actual feature
activation, numeric payload conversion, overflow/invalid float refusal, retained `-0`, upstream
bare-`-0` sign loss and the preserved unchecked importer integer-grammar limitation. The shared `import_embedded_number_feature_graph_contract` test asserts that the default
dependency graph MUST NOT enable `arbitrary_precision`, and that the isolated fixture MUST
enable it. It runs in every root runtime configuration and both AP configurations. Both AP gates use a separate
`<target>/verify/import-ap` build cache.

Shared tests compare integer variants and bit-identical correctly rounded floats in both graphs.
Both dependency graphs enable `serde_json/float_roundtrip`; hard JSON text lexemes match std
parsing through default, const and enum import and payload validation. Constructed floats
preserve input bits in both graphs. Reserved-struct fallback tests count serializer levels,
including tuple and struct enum variants, at the accepted/refused depth boundary. Importer
cases cover signed zero, defaults, const, enum, examples and meta at root and nested schema/value
positions. They also cover enum intersection, uniqueness, value-depth/error-path boundaries and
the imported counterpart of the existing Lua missing-default case.

| Area | Boundary | Concern | Perspectives |
|---|---|---|---|
| `value`, `value_de` | unit | `value-model` | indexed ordered map editing against a reference model, index invariants after mixed edits and large-object construction, borrowed iterator/accessor storage identity, semantic equality/hash conformance and representation identity, borrowed map-deserializer storage identity, pointer navigation and RFC conformance, exact numeric conversion, strict kinds, typed roundtrip and borrowed deserialization conformance, serde bridge round-trip, type mapping, reserved number protocol and ordinary-struct fidelity, numeric rounding, serialization failures, nesting and serializer-call bounds |
| `compiled`, `schema`, shared acceptance | unit / concurrency / allocation | `schema-core` | explicit resolution and compiler defects, check/owned parse, deferred defaults/strip/refine, depth and small-stack boundaries, thread sharing and arena release, payload move/copy instrumentation, bounded navigation/type projection and root equivalence |
| `types` | unit | `types` | per-type happy & sad paths, validator boundaries (incl. mathematical schema `unique_items`, forced hash collisions and shared literal/const/enum equality), integer-only discriminator dispatch, special-type composition, builder-value depth bound |
| `ecma_regex` | unit | `types` | ECMA-262 dialect conformance, intersection semantics, refusal classification, nesting bound |
| `document`, JSON adapter, shared acceptance | unit / conformance | `json-schema` | exact native fixpoint, fallible JSON export, numeric/annotation fidelity, vocabulary/domain restrictions, format ownership/precedence, per-case refusal grammar/paths, progressing/non-progress cycles across import entries, classified mirrored consumer vectors |
| numeric feature fixture | integration / feature contract | `json-schema`, `value-model` | actual `arbitrary_precision` activation, numeric payloads, malformed/overflow refusal, upstream negative-zero and unchecked integer limitations |
| `native` | unit / ownership / conformance | `rust-types` | built-in kinds and bounds, exact numeric reuse and mirrored consumer cases, owned payload identity, borrowed output, contextual field hooks, recursive registration and name collisions, deterministic documents, set duplicate refusal and consistency stages/gaps |
| native derive expansion | unit / generated conformance | `rust-types` | shapes, enums, generic/const bounds and recursive identities, adapter schema agreement, field paths, skipped data and nested ownership |
| derive macro and fixtures | unit / consumer compilation / diagnostic conformance | `rust-types` | attribute parsing, downstream feature wiring, positive expansion, expected failure diagnostics and unavailable trait directions |
| `error` | unit | `errors` | code taxonomy, path aggregation, JSON shape, `std::error::Error` propagation |
| `lua` (feature-gated) | unit | `lua` | schema-directed validation, error precedence, feature contract |
| zerx 3 compatibility fixture | differential / consumer contract | `types`, `json-schema`, `schema-core`, `lua` | old per-test corpus, accepted official schemas, deterministic generated values, representation-preserving output, complete diagnostics, JSON export, exact keyed retained differences, newer-only schema capabilities |
| doctests | compile-time | public API surface | boolean and buffer/URI/URL/JSON/JSON-schema builders reject foreign type-specific methods |

The macro, positive consumer and diagnostic harness use isolated manifests and lockfiles. The std-only negative harness preflights offline metadata, rejects unexpected compilation success and rejects resolution/toolchain failures as evidence of a source diagnostic. Its cases are separate Cargo packages; no new external testing library is used.

## Rule for new tests

Name the boundary (unit / compile-time) and the perspective (happy path, failure mode,
boundary, round-trip, conformance, feature contract) the new test covers. If both are already
covered for that area, extend the existing `mod tests` block in the owning module; otherwise
state in the plan why a new suite is needed. Duplicating an already-covered boundary+perspective
combination is a Reviewer quality finding, not rigor. The root package has no `tests/` directory;
a new integration suite needs a distinct boundary or perspective, as the isolated importer
feature fixture does.

## Targeted runs and logs

`scripts/verify test <filter>` (and the `test core`/`api` equivalents) runs a libtest name
filter for diagnosis. Each gate's full output lands in `<target>/verify/logs/<gate>.log`,
truncated and overwritten on the next run of that gate. A filtered run, or a raw `cargo`
invocation run by hand, is a diagnostic aid — it does not satisfy a required gate; the
unfiltered gate still has to run.


## Differential oracle

The isolated fixtures/zerx3-compatibility package compares both revisions in one
test-only dependency graph. Its preparation script creates a clean detached
.worktrees/zerx3-oracle at the exact pinned local commit and never fetches or edits
the old source. Missing objects or dirty/wrong oracle state are setup failures.
The fixture is excluded from publication and absent from the root runtime graph.
Its compatible dependency versions may differ from the root lockfile; both compared
revisions use the same fixture graph.

The vendored official JSON Schema cases are a schema corpus: only cases accepted
by the old importer enter equality comparison, and the oracle's output replaces
the suite's standard-validity flag as the expectation. This is not a JSON Schema
conformance claim. Separate cases cover old refusals and retained newer schemas.
Exact case/field allowances cover lossless bytes-literal JSON export, structurally
invalid builder compile diagnostics and corrected reference-depth accounting.
Any other mismatch fails. Diagnostic comparison includes message, expected and
received as well as code/path. Native output tagging retains bytes, numeric
representation and key order.
