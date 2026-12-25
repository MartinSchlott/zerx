# Concern: Errors

## Purpose

- This concern owns `ZerxError`: the structured, machine-readable validation failure that every fallible zerx operation returns.
- This concern owns error serialisation: `ZerxError` implements `Serialize` and exposes `to_json`.
- This concern owns union-failure aggregation: collecting per-variant errors into a single combined `ZerxError`.

## Non-Goals

- This concern does NOT own when errors are raised — that is the parse flow in `schema-core`.
- This concern does NOT localise error messages; messages are English-only.

## Consumes from

(None. This concern is foundational and has no zerx-internal dependencies.)

## Provides to

- `schema-core`: `ZerxError` (structured validation failure returned by the parse flow)
- `value-model`: `ZerxError` (structured serialization/deserialization, map-editing and value-navigation failures)
- `json-schema`: `ZerxError` (structured import failure)
- `lua`: `ZerxError` (structured validation failure returned by `validate_lua`)
- `types`: `ZerxError` (validator and union failures)
- `schema-core`: `ErrorCode` (open catalogue extended by this concern)

## External Contracts

(None. This concern is a library; it exposes no network, hook, or event-stream interface.)

## External Services

(None.)

## Architecturally Significant Dependencies

- `serde` — `ZerxError` derives `Serialize`; all fields MUST be `Serialize` to guarantee `to_json` is infallible; removing `serde` would require redesigning the serialisation contract.
- `serde_json` — `to_json` returns `serde_json::Value`; the return type of the public API is bound to this crate.

## Constraints

- `ZerxError` MUST carry exactly these fields: `path` (list of path segments), `code` (`ErrorCode`), `message` (English string), `received` (optional descriptor), `expected` (optional descriptor), `inner_errors` (list of nested errors).
- `received` and `expected` MUST be plain serialisable descriptor strings, not embedded `ZerxValue`.
- `received` describes what arrived — a compact type tag, or the offending key or length where the type alone does not explain the failure; `expected` describes the schema's requirement.
- `message` MUST be English and informative only; consumers MUST branch on `code` and `path`, which are the stable contract.
- `to_json` MUST be infallible and MUST return `serde_json::Value` directly, not `Result`.
- `received`, `expected`, and `inner_errors` MUST be omitted from serialised output when `None` or empty.
- `ZerxError` MUST implement `Serialize` and MUST NOT implement `Deserialize`; errors flow outward only.
- `ZerxError` MUST implement `std::error::Error`.
- Serde custom deserialization errors MUST become `DESERIALIZATION_FAILED` through the deserialization error trait; this MUST NOT add data deserialization of `ZerxError` itself.
- The `ErrorCode` catalogue is open: each module MUST declare the codes it introduces in its own `impl ErrorCode` block, and no central exhaustive enum of all codes exists.
- Any module MAY raise any declared code; this concern declares only the seed codes `UNKNOWN_ERROR`, `TYPE_MISMATCH` and `UNION_MISMATCH`.
- The union-failure aggregation constructor is owned by this concern; which errors to pass and any variant-selection heuristic belong to the union type in `types`.

### Compile, navigation and document failures

- Compile failures MUST distinguish defective payloads, duplicate definitions, unresolved references and non-progress cycles with structured schema paths.
- Existing validation cases MUST preserve zerx 3 code, path, message, expected and received diagnostics except explicitly retained correctness distinctions. This binds parse, validate and validate_lua; check has no zerx 3 counterpart and orders errors by its own rule in `schema-core`.
- Invalid defaults MUST produce validation errors when inserted, not semantic compile failures.
- Import/export MUST distinguish malformed grammar, unsupported assertions and lossless-export refusal.
- Navigation MUST distinguish malformed paths from resource/depth exhaustion; Excluded MUST remain an outcome rather than an error.
- Value-pointer syntax/index/missing-parent/scalar errors MUST retain their existing code strings and paths; their declaring homes MUST remain value-model for syntax/index/missing-parent and schema-core for the shared INVALID_PATH code.
- The shared INVALID_PATH code MAY also be raised by schema navigation; it MUST NOT create a second conflicting declaration.

## Related Decisions

- `D-result-only-lossless-export`
