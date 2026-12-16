# PLAN_VM3: Reserved serde_json Number protocol

## Context & Goal

Patch 3.2.6 fixes the remaining payload half of the arbitrary_precision bug in
`docs/bug.kanban.md`. Feature unification changes serde_json Number serialization
into a reserved struct; `ZerxValue::from_serialize` currently treats it as an
Object, breaking numeric `Schema::validate(&serde_json::Value)` inputs.

The external supervisor approved one standalone plan, a shared private numeric
helper, strict protocol recognition, bounded candidate buffering and no public
API expansion. The importer fix from 3.2.5 remains the numeric baseline.

## Breaking Changes

No public API change. Exact reserved protocol structs acquire numeric meaning,
including custom Rust types deliberately emitting that protocol. This unavoidable
collision is part of the authorized fix. Ordinary structs and maps keep their
existing serialization behavior and errors.

## Dependencies

No new dependencies. Use existing serde, serde_json and the isolated fixture
`fixtures/json-schema-arbitrary-precision` with its independent feature graph.

## Assumptions & Risks

### Explicit floating-point contract

The supervisor explicitly chose std str::parse::<f64> for retained lexemes in
both importer and payload, superseding 3.2.5's typed-parser rounding rule.
Feature-off native Number floats keep their bits. Constructed Number::from_f64
values MUST preserve exact input bits in both graphs. Integer classes remain
the same across graphs. Retained AP lexemes decode to correctly rounded f64.
There is no source-independent bit-parity promise: serde_json's default
feature-off text parser can already hold a neighboring float before zerx sees it.

Concrete diagnostic with serde_json 1.0.150: native bits `0x3e23af875e8f644c`
serialize to `2.291712365432881e-9`; serde_json's typed parser yields
`0x3e23af875e8f644d`, whereas std parsing yields the original bits. The feature-off
JSON-text parser also needs the typed result. Identical AP lexemes cannot reveal
which source produced them. A deterministic 10,000-bit-pattern diagnostic found
2,931 typed-parser roundtrip differences among finite inputs and zero std-parser
differences. This evidence was reported to the supervisor before planning.

Resolution, explicitly directed by the supervisor after the diagnostic report:
use std parsing for retained lexemes and correct the 3.2.5 parity wording in both
concern files. The same text lexeme above yields ...644d feature-off and ...644c
under AP; pin that divergence. Do not enable serde_json float_roundtrip, add a
public feature switch or iterate on provenance heuristics. Constructed-float
roundtrip fidelity takes precedence over the old JSON-text parity claim.

Bare JSON `-0` parsed under AP already becomes `0` upstream: it remains U64(0).
Feature-off parsed bare `-0` and retained negative-zero lexemes preserve negative
floating zero. This upstream limitation remains open.

## Steps

1. Extract the private numeric conversion and cached feature probe from
   `src/json_schema.rs` into a shared private helper module registered in
   `src/lib.rs`. Keep the importer's direct JSON-tree converter. Preserve native
   feature-off float bits, i64/u64 classification, floating fallback for wider
   integers, correctly rounded std parsing for retained lexemes and negative-zero bits.
   Add one strict JSON numeric lexeme gate shared by BOTH the payload protocol
   and the importer's retained-lexeme float fallback before std float parsing:
   exclude whitespace, leading plus/zero, NaN, infinity and trailing data. The
   payload applies this gate before any integer classification too. Preserve
   the existing importer integer classification; its pre-existing acceptance
   of unchecked noncanonical integer strings is outside this fix and must be
   reported for a bug card. Reject non-finite/unrepresentable results explicitly
   on both paths. In particular std parsing must not newly admit invalid JSON
   float strings through the importer.

2. In `src/value.rs`, give SerializeStruct its own builder. Recognize only the
   exact reserved struct name `$serde_json::private::Number`, exactly one actual
   field of that identical name, and a payload that emits serialize_str directly.
   Check declared/emitted counts; a map with that key is always an Object.
   Wrong struct names, field keys or field counts keep ordinary struct semantics.
   Once the exact reserved field shape is established, a non-str or invalid
   numeric payload returns SERIALIZATION_FAILED with an explicit reserved-number-
   protocol diagnostic; it must not silently fall back to Object.

3. Candidate probing must preserve ordinary serialization. Never reject a field
   merely because it fails the numeric probe before the whole shape is known.
   Preserve original Serialize events, field ordering, duplicate-field behavior,
   errors and direct-str identity; do not invoke user Serialize a second time to
   recover from probing. Buffer candidate state within existing depth/frame
   bounds and avoid an unbounded generic serde event tree. A nonmatching struct
   must produce the same result/error as the ordinary path. If these guarantees
   cannot be met with the proposed builder, report the concrete conflict to the
   Planner before relaxing any invariant.

4. Only a confirmed numeric wrapper gets the scalar depth exemption. Do not call
   open_container for that wrapper; count its serializer reentry as a frame under
   the existing 3*MAX_PARSE_DEPTH frame limit. Every ordinary struct retains its
   normal container charge, including late shape mismatches. Neither candidate
   buffering nor conversion may bypass container/frame bounds. Preserve bounded
   rejection and disposal behavior for deep/cyclic user serialization.

5. Add shared production-source unit tests, executed in both feature graphs:
   - Valid exact protocol structs; invalid strings and non-string payloads;
     chars/newtypes that become strings but are not direct serialize_str.
   - Ordinary maps with the reserved key; other struct names/keys/counts;
     duplicate/extra/missing fields and inconsistent declared/emitted counts.
     Specifically test an early nonnumeric or non-str field followed by a field
     making the struct ordinary: probing must not alter results or original errors.
   - i64/u64 extremes, wider integer fallback, -0, -0.0, fractions and exponents,
     rounding-sensitive values and non-finite overflow rejection. In the AP
     fixture also inject unchecked importer Numbers with invalid float lexemes
     such as .5, 1., +1.0, NaN and inf; assert SERIALIZATION_FAILED. Distinguish
     pre-existing integer-path leniency (+1 or leading zeros) from new float
     fallback acceptance: preserve and report the former, prevent the latter.
   - Numeric leaves in 100 nested arrays and objects succeed; 101 fail with
     PARSE_DEPTH_EXCEEDED. Ordinary near-miss reserved structs receive normal
     container charges; keep wrapper/frame recursion coverage. Late fallback
     depth checks must include every emitted field value, including duplicate
     fields later overwritten, using iterative value_depth where appropriate;
     frame charging remains live and identical for both paths.
   - validate(&serde_json::Value) through number, integer, nullable [integer,null],
     const, enum and object-field default schemas, with positive and negative
     cases. Defaults must exercise missing fields and numeric supplied fields.
   - Number::from_f64 corpus: signed zero, subnormals including boundaries,
     smallest normal, maximum finite, adjacent hard-rounding values and concrete
     differing values above. Assert exact input bits in both graphs for every constructed float,
     through importer and payload alike. Add JSON-text cases for the same
     counterexample lexemes to pin feature-off ...644d versus AP ...644c and
     importer/payload equality within each graph. Update existing importer
     expected float bits where the authorized std-parser rule changes them;
     retain all behavior coverage rather than removing difficult cases.

6. Extend the existing isolated fixture gate in `scripts/verify` to execute all
   applicable generic payload unit suites under AP, rather than only the current
   import_embedded filter. Run its feature-specific integration tests too. Replace
   the fixture assertion deliberately expecting the old payload Object bug.
   Keep retained -0, parsed bare -0 and AP overflow coverage. Resolve failures
   caused by this fix; do not hide regressions with broad exclusions. Report
   unrelated pre-existing defects to the Planner for cards.

7. Run the required verification and report results, numeric-contract caveat,
   documentation requirements and any incidental defects to the Planner. Do not
   modify permanent docs, cards or versions as Coder.

## Documentation

After successful verification, the Planner updates:

- `docs/architecture/value-model.md`: exact reserved protocol, malformed errors,
  ordinary map/struct preservation, unavoidable deliberate custom-type collision,
  scalar depth/frame accounting, numeric conversion and both floating limitations.
  Basis: the authorized serde input contract and existing bounded-input product
  goal require correct numeric meaning without weakening ordinary data fidelity.
- `docs/architecture/json-schema.md`: correct the 3.2.5 broad numeric parity statement:
  feature-off native bits are unchanged, integer classes agree, AP retained
  lexemes use correctly rounded f64, and the feature-off text parser may already
  hold a neighboring float, so no source-independent bit parity is promised.
  Retain the bare -0 limitation consistently. Bump the
  zerx-json-schema-import profile version to 3.2.6 and both matching
  "as released in zerx 3.2.5" citations to 3.2.6, since this release changes
  the profile's numeric conversion rules.
  Basis: the load-bearing importer numeric interface must state its actual
  precision guarantee, including the upstream feature-off text-parser limitation.
- `docs/bug.kanban.md`: close the payload defect, preserve the named upstream
  bare-negative-zero limitation as open, and record the discovered upstream
  constructed-float provenance/rounding limitation without implying it was fixed.
  Add a separate pre-existing importer unchecked-integer grammar-leniency card
  (+1/leading-zero lexemes via Number::from_string_unchecked); do not change that
  integer behavior within this plan.
- `docs/tests.md`: update the existing fixture gate description and inventory to
  reflect importer plus generic payload coverage and replace the old blanket
  "captured feature-off float bits" phrasing with graph-specific correctly
  rounded AP expectations/native feature-off bits, without test counts or plan IDs.

No decisions register changes or supersessions. Archive this plan at completion.
The Planner synchronizes existing shipped version metadata from 3.2.5 to 3.2.6
once, checks consistency, commits the scoped change and pushes to main as directly
authorized by the supervisor. Do not publish to crates.io.

## Verification

The sole required final functional gate is `scripts/verify all`, covering fmt,
lint, both root test variants, the broadened isolated AP fixture and API doctests.
The behavior tests above must be included in that gate; targeted diagnostic runs
are optional during development, not extra final gates. Report gates actually
run and reuse valid results under `docs/tests.md` and the role verification rules.

At finalization inspect the scoped diff, check changed docs and their mechanical
consistency under permanent-doc-consistency-check, and verify synchronized version
metadata. Documentation or version metadata alone does not invalidate successful
functional gates. Verify the commit and remote main state after the authorized
push. No outside team's tests, release or human-only action is a prerequisite.

## Completion

- Plan review and implementation validation accepted by REV-2; no blocking
  findings remain. No functional changes followed validation acceptance.
- `scripts/verify all` passed: fmt, lint, test (444), test core (378), import-ap
  (444 library tests and 5 feature integration tests), api (6 passed doctests).
- Shared retained lexemes use std parsing as explicitly directed by the
  supervisor. No deviations from the final approved design, public API additions,
  dependency additions or serde_json float_roundtrip feature.
- Documentation finalized after verification. Mechanical consistency checks:
  0 FAIL, 1 WARN (existing large JSON Schema concern with splitting rationale),
  13 PASS. The concern remains within its ceiling at 292 lines.
- Payload defect closed; upstream bare-negative-zero/text-parser limitations and
  pre-existing unchecked importer integer leniency remain separately open.
- Shipped package, lockfile, README and import profile synchronized to 3.2.6.
  Functional verification reused after documentation/release metadata edits.
