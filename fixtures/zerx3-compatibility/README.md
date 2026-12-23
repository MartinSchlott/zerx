# zerx3 compatibility differential fixture

Run from the repository root through `scripts/verify` (the `zerx3-compatibility`
gate) or directly with a target beneath the root target directory:

    cargo run --quiet --manifest-path fixtures/zerx3-compatibility/Cargo.toml --target-dir target/fixtures/zerx3-compatibility

The oracle is read-only `.worktrees/zerx3-oracle` pinned to
`a8d824ca82f98c65e56db32530ab84bbd90ef3e8`; `prepare-oracle.sh` creates that
detached worktree from the local commit if absent and fails as a setup error
when the commit is missing. The fixture verifies the exact commit and clean
status itself. `vendor/json-schema-suite` holds the vendored draft2020-12 test
subset, its license and provenance. Official-suite cases are differential
coverage, not a standards-conformance claim: the expected value is the old
oracle behavior.
