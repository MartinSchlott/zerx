# Concern: Lua

## Purpose

- This concern owns the zerx-owned Lua input value type (`lua::LuaValue` + `LuaTable`) and the schema-directed `validate_lua` path that disambiguates Lua data against a `CompiledSchema` and produces a serde-bridgeable `ZerxValue`.

## Non-Goals

- This concern does NOT own the Lua runtime (VM, host commands, CBOR) — that is the consumer's (endymion).
- This concern does NOT add an external Lua dependency.
- This concern does NOT exist in the default build — it is gated behind the `lua` Cargo feature.

## Consumes from

- `schema-core`: `compiled graph` (schema-directed disambiguation and execution)
- `value-model`: `ZerxValue` (the output of `validate_lua`)
- `errors`: `ZerxError` (structured validation failure returned by `validate_lua`)
- `types`: `object and discriminant helpers` (prestrip, object mode and discriminant keying)

## Provides to

(None — `validate_lua` is an external contract, not an internal concern-to-concern edge.)

## External Contracts

- `CompiledSchema::validate_lua` — schema-directed Lua validation entry point.
- `lua::LuaValue` and `lua::LuaTable` — the public Lua input value types; re-exported from the crate root under the `lua` feature.

## External Services

(None.)

## Architecturally Significant Dependencies

(None — the `lua` feature adds no external crate dependency; `LuaValue`/`LuaTable` are zerx-owned types.)

## Constraints

- The `lua` feature MUST add no external crate dependency; `LuaValue` and `LuaTable` MUST be zerx-owned types mirroring endymion's value shape exactly.
- `validate_lua` MUST execute two independent passes: a schema-directed transform pass (`lua_transform`) that resolves Lua ambiguity into a `ZerxValue`, followed by the owned parse engine that performs full schema validation.
- The transform pass MUST resolve exactly two Lua ambiguities: `Bytes` → `String` or `Bytes(raw)` depending on the directing schema kind; `Table` → `Array` or `Object` depending on the directing schema kind.
- A `Bytes` value under a string-family schema (`string`, `enumerate`, `uri`, `url`, `literal(<String>)`) MUST be decoded as UTF-8 to produce `ZerxValue::String`; non-UTF-8 bytes MUST produce `ZerxValue::Bytes`, which the parse pass rejects with that schema's own error (`TYPE_MISMATCH`, or `INVALID_LITERAL` under `literal`), with no Lua-specific error code.
- A `Bytes` value under `buffer` MUST be kept raw as `ZerxValue::Bytes` without any decode attempt.
- Under a free conversion (`any`, `json`, `jsonschema`, an unknown passthrough key), a `Bytes` value MUST decode to `ZerxValue::String` when it is valid UTF-8 and stay `ZerxValue::Bytes` otherwise.
- The transform pass MUST bound same-value schema steps independently of table nesting, restarting per child position and returning fatal `PARSE_DEPTH_EXCEEDED` on exhaustion.
- Lua validation MUST NOT impose a fixed total-work cap based on input size.
- The transform pass MUST refuse a table tree nested more than `MAX_PARSE_DEPTH` tables deep with `PARSE_DEPTH_EXCEEDED`, counting each table on the path once, whether a schema step unpacks it or it is freely converted, and counting it apart from the schema steps, so that `validate_lua` accepts exactly the value nesting `validate` accepts.
- Schema-directed and free table traversal MUST remain stack-safe on the supported debug stack.
- Candidate selection and fallback probes MUST propagate resource exhaustion without treating it as a nonmatching variant.
- No data-value cycle guard is required; the producer (endymion) guarantees acyclic, finite trees.
- The transform pass MUST be gate-aware: container gates (unknown-key gate for strict object, length gate for tuple, discriminator gate for discriminated union) MUST be applied before any field/element value is converted, to preserve the error-precedence contract.
- `LUA_INVALID_KEY` MUST be raised when a hash key that becomes an object key (under `object`, `record` or a free conversion) is not a UTF-8 byte string.
- `LUA_SHAPE_MISMATCH` MUST be raised when a table's populated parts do not match the directing schema kind: a non-empty hash part under `array`/`tuple`, a non-empty array part under `object`/`record`, or a mixed table under a free conversion.
- Representability errors (`LUA_INVALID_KEY`, `LUA_SHAPE_MISMATCH`) MUST be raised only by the transform pass, never by the parse pass.
- Schema-semantic errors (`TYPE_MISMATCH`, `UNKNOWN_PROPERTY`, `REQUIRED`, `TUPLE_LENGTH_MISMATCH`, `INVALID_DISCRIMINANT`, validator errors, `REFINEMENT_FAILED`) MUST be raised only by the parse pass.
- `union` and `OneOf` variant selection MAY validate each transformed candidate inside the transform pass, but a failed selection (`UNION_MISMATCH` / `ONE_OF_AMBIGUOUS`) MUST be raised by the parse pass at the node's own position, so a sibling earlier in shape order keeps its native precedence.
- When a failed selection is deferred to the parse pass, the value handed over MUST be one the node's parse rejects; where no such value exists the transform pass MUST raise the selection error itself, so the deferral never accepts an input the selection rejected.
- Non-string hash keys and mixed tables MUST be rejected with representability errors even under free-conversion schemas (`any`, `json`, `jsonschema`) — no silent data loss.
- An empty Lua table under a free-conversion schema MUST produce an empty `ZerxValue::Array` (the documented disambiguation bias).
- The discriminator value in a `discriminated_union` MUST be mapped to an infallible scalar placeholder (`Bool`/`I64`/`String`/`Null`) before the Miss/non-keyable path builds its output object; a `Table`-valued discriminator MUST produce the `Null` placeholder, never a recursive table conversion.
- Every `Float` discriminator MUST remain non-keyable and use a `Null` placeholder; only Lua integer values MAY select integer literal branches.
- The crate-internal `OneOf` kind MUST transform and parse a Lua value against variants until the second success and return the transformed value only when exactly one variant succeeds; zero successes MUST yield the union error and several MUST yield `ONE_OF_AMBIGUOUS`.

## Related Decisions

- `D-lua-schema-directed`
