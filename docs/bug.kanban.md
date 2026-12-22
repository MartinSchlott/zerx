# bug

id: zrx9bug0board0tracking0001
template: bug

Issue and bug tracking for Zerx. Cards with `severity: accepted` document
conscious deviations from the target vision (the "won't fix" bucket).

## Open

id: zrx9bug0col0open00000001

Reported but not yet being worked on.

### Upstream bare negative zero loses its sign under arbitrary_precision

id: {new}
severity: minor

serde_json with `arbitrary_precision` normalises a parsed bare JSON `-0` to lexeme `0` before zerx sees the Value. Importer and payload therefore return `U64(0)`; feature-off parsing returns `F64(-0.0)`. Zerx cannot reconstruct the lost sign. Retained `-0`, `-0.0` and `-0e0` preserve negative floating zero. The isolated fixture pins this upstream limitation; it remains open after 3.2.6.

### Importer accepts unchecked noncanonical integer lexemes

id: {new}
severity: minor

Programmatic serde_json Numbers constructed with AP-only `Number::from_string_unchecked` can carry `+1`, `007` or `-007`. The importer's existing integer-classification path accepts them as `U64(1)`, `U64(7)` and `I64(-7)` before its strict float grammar gate. The payload protocol rejects these lexemes. This pre-existing importer leniency is preserved and pinned in the 3.2.6 AP fixture; correcting it is outside the payload fix.

### Colliding `pattern`/`format` validators export only the last

id: {new}
severity: accepted

`string().regex("^a").regex("b$")` and `string().email().uuid()` carry two `pattern`/`format` fragments, which one keyword cannot hold. Since 7ebe628 such a node exports as `false` (fail closed), so it does not round-trip. Exporting the extra fragments under `allOf`, with an `allOf` import of pure string-validator fragments, was deferred by the Product Owner (Martin); the fail-closed export stays.

### Non-ASCII group names in patterns are refused

id: {new}
severity: accepted

The pattern translator accepts only ASCII group names (`[A-Za-z_$][A-Za-z0-9_$]*`). ECMA's GroupName grammar uses Unicode ID_Start / ID_Continue, which std does not expose, and `char::is_alphabetic()` / `is_alphanumeric()` are no safe stand-in: in 3.0.0 they let through names ECMA rejects, such as U+0345 (Other_Alphabetic, not ID_Start) and '²' (No, not ID_Continue). Since 3.0.1, any non-ASCII group name is `Unsupported`: `IMPORT_UNSUPPORTED` on import, `PATTERN_INVALID` on a builder pattern. ECMA-valid non-ASCII names such as `ünï` or `Ⅻ` are therefore refused as well. Exact handling would need Unicode ID tables or a dependency.

### Caller-held deep `ZerxValue`/`LuaValue` clone and drop recurse per nesting level

id: {new}
severity: accepted

`ZerxValue`'s and `LuaValue`'s `Clone`, `Drop`, `Debug` and serialization recurse once per nesting level; `LuaValue`'s derived `PartialEq` also remains recursive. `ZerxValue` semantic equality and representation identity are iterative, and its hashing is depth-bounded. The remaining recursive operations on a value a few thousand levels deep overflow a 2 MB debug stack (clone/eq/Debug ~5 000, drop ~20 000, as `serde_json::Value`). Since 3.2.1 zerx never builds or keeps such a value: serde input, Lua input, `replace` results and builder values (`default`/`meta`/`example`/`literal`) are bounded at `MAX_PARSE_DEPTH` (PLAN_VM1_value_depth_bound). Still outside that guarantee: a caller's own clone/drop/`Debug`/`Serialize` of a deep value it built itself, or `LuaValue` equality, and deep values captured in the caller's `refine` closures or custom `Validator`s. An iterative `impl Drop` on the public enum would break by-value variant destructuring (E0509) and needs a major version. Decided by the supervisor (DevLead, 2026-11-21): no `impl Drop` and no major version for this; revisit only if a consumer needs it.

### Derive consumer gate summary reports the empty library target

id: {new}
severity: minor

`scripts/verify` extracts the first libtest result for its summary. The derive-consumer fixture has an empty library target before its integration target, so the summary prints zero tests although the log records four integration tests passing. Gate exit status is correct; this is a display defect. Observed during native Rust type validation.

### Building without Lua emits an unused root_id warning

id: {new}
severity: minor

CompiledSchema::root_id in src/compiled.rs is used only by the Lua path, but the method itself is not feature-gated. Builds without the lua feature emit a dead_code warning; observed in the derive-consumer fixture log on Rust 1.98.1. All verification gates pass. Gate or remove the unused helper in a separate cleanup; no validation behavior defect was observed.

## In Progress

id: zrx9bug0col0inprogress01

Being actively worked on.

## Done

id: zrx9bug0col0done00000001

Resolved and verified.

### Restricted open-domain validation recurses on caller-built deep values

id: {new}
severity: major

Resolved on zerx-4 by d77b2d2 under DevLead's explicit 2026-12-22 ad hoc authorization beside the validation-fixes plan. Restricted Any/Json and open-position domain checks now walk iteratively and return PARSE_DEPTH_EXCEEDED beyond the container bound, preserving source-order error selection and paths. Check, parse and SchemaView boundaries and fatal variant propagation passed on a 2 MiB debug stack; borrowed checks also safely refuse 10,000-container inputs. The variant assertions require the accompanying engine fatal-propagation fix; verification covers the combined state. Caller-owned recursive operations remain covered by their separate accepted card.

### Missing lazy field ignores the inner schema's optional/default

id: {new}
severity: accepted

Resolved by removal of lazy thunks in zerx 4 development. Explicit definitions/references compile before use; requiredness and defaults follow the compiled field position. Required fields remain required even with defaults. Compiler/default, recursive-reference, nullable and replacement regression matrices passed validation; there is no lazy missing-field runtime path remaining.

### Upstream feature-off JSON text parser can round to a neighboring float

id: {new}
severity: minor

Fixed in 3.2.7 by enabling `serde_json/float_roundtrip` in both dependency graphs. Hard JSON text lexemes, including `2.291712365432881e-9`, now match correctly rounded std parsing through embedded import and payload validation. Constructed float bits remain preserved. Caller-built or previously misparsed Values and the upstream bare-negative-zero limitation remain outside the text-parsing guarantee.

### serde_json `arbitrary_precision` payload numbers validate as objects

id: {new}
severity: major

Fixed in 3.2.6: `ZerxValue::from_serialize` recognizes serde_json's exact reserved number struct, so numeric `serde_json::Value` payloads validate against numeric, nullable, const, enum and default schemas. Ordinary maps and nonmatching structs retain their semantics; malformed confirmed protocols fail explicitly. Numeric wrappers do not consume container depth.

The importer half was fixed in 3.2.5. Importer and payload now share correctly rounded retained-lexeme conversion. Both feature graphs, constructed float bits and depth boundaries pass the canonical verification gate. The upstream bare-negative-zero limitation remains open above; the feature-off text-parser limitation was resolved in 3.2.7.

<!-- markdown-kanban
# Writers use id: {new} for new boards, columns, and cards.
# Processing systems replace {new} with generated IDs on parse.
name: bug
description: |
  Tracks bugs through triage, active work, and resolution.
  Cards move left to right as the bug progresses from report to fix.
  Cards with severity: accepted document conscious deviations that
  will not be fixed — they remain in Open as known properties of the
  system, not as pending work. Automated bug-fixing agents should
  skip cards with severity: accepted unless explicitly instructed
  otherwise by the user.
columnsLocked: false
columns:
  - key: open
    title: Open
    description: Reported but not yet being worked on.
  - key: inprogress
    title: In Progress
    description: Being actively worked on.
  - key: done
    title: Done
    description: Resolved and verified.
cardFields:
  - key: severity
    type: select
    options: [minor, major, blocker, accepted]
    description: |
      minor — cosmetic or edge-case issues, low user impact
      major — functional problems affecting many users or workflows
      blocker — prevents release or causes data loss, must fix immediately
      accepted — known issue that will not be fixed; documented as a
        conscious deviation, not as pending work. Often structural,
        with fix consequences disproportionate to the impact.
  - key: triage
    type: select
    options: [fix, needs-decision, needs-info, needs-plan, needs-concept]
    description: |
      Set by a bug sweep; absent means not yet triaged. The card's
      "#### Triage" section gives the reason.
      fix — fixable on the sweep's own authority, not yet done
      needs-decision — the fix needs a weighing by the Product Owner
      needs-info — cause or intended behaviour unclear
      needs-plan — needs a plan line
      needs-concept — spans several plans or moves a boundary
  - key: covered_by
    type: text
    description: |
      The card id, docs/PLAN_*.md or docs/CONCEPT_*.md whose work
      resolves this card too. Handled there is not fixed: the card
      stays open until its own defect is verified fixed.
-->
