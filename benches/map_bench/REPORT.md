# Z4 map benchmark artifact — Stage A

## Environment and commands

- Host: Apple M4 (arm64), 10 logical CPUs, 24 GiB RAM (`hw.memsize=25769803776`), macOS 27.2.1 (build 26B131), Darwin 27.2.0 (`RELEASE_ARM64_T8132`).
- Compiler: `rustc 1.97.0 (2d8144b78 2026-07-07)`, `cargo 1.97.0 (c980f4866 2026-06-30)`.
- Build configuration: release profile, offline dependencies, benchmark-only package `benches/map_bench` in its own cargo workspace with `Cargo.lock`; production crate is depended on by path and production `Cargo.toml`/`Cargo.lock` are untouched. Benchmark build artifacts were placed outside tracked files in `target/map-bench`.
- Commands (run from project root unless noted):
  - `CARGO_TARGET_DIR=target/map-bench cargo build --manifest-path benches/map_bench/Cargo.toml --release --offline`
  - `CARGO_TARGET_DIR=target/map-bench target/map-bench/release/zerx-map-bench --mode memory --output benches/map_bench/memory_raw.json`
  - `CARGO_TARGET_DIR=target/map-bench target/map-bench/release/zerx-map-bench --mode time --output benches/map_bench/timing_raw.json`
- Raw artifacts: `benches/map_bench/timing_raw.json` (all cells, repeated samples, first/second/final runs) and `benches/map_bench/memory_raw.json` (separate untimed run). Harness source: `benches/map_bench/src/main.rs`; package: `benches/map_bench/Cargo.toml` + `Cargo.lock`.
- No external benchmark library. Std allocator wrapper lives in the same benchmark binary; memory mode is a separate process invocation so accounting instrumentation cannot bias timings.

## Historical measurement boundary

The raw measurements were collected in Stage A, before production Map integration. The measured own-index candidate used an inline HashMap; the final production Map boxes that index to preserve the existing recursive debug-stack budget. No production-boxed layout measurements are claimed. The harness's VecBaseline delegates to production Map; after Stage B its iterator adapter was updated for compile compatibility, but it no longer represents the measured historical Vec baseline. No post-integration benchmark run is authorized. The retained raw artifacts, rather than a new run of this evolving harness, are the evidence for the recorded selection.

## Candidate definitions

| Candidate | Storage |
|---|---|
| `vec_baseline` | Stage-A production `zerx::Map`: `Vec<(String, ZerxValue)>`, linear scans for get/insert/remove. |
| `vec_hashmap_index` | `Vec<(String, ZerxValue)>` plus `std::collections::HashMap<String, usize>`; duplicate key strings in the index; ordered remove shifts entries and repairs later index positions. |
| `indexmap_direct` | `indexmap::IndexMap<String, ZerxValue>` 2.15.0 directly; no duplicated key storage; `shift_remove` preserves order. |

Each candidate exposes borrowed `(&str, &ZerxValue)` pairs through `iter_ref`; all build from empty with ordinary incremental growth (`new`, no unequal pre-reservation). Every candidate workload is validated before measurement against the same ordered `Vec` reference model: build order/values, full hit/miss lookup sweep, overwrite order/value replacement, absent insert append, first/middle/last ordered remove survivors, every-entry iteration, and absent remove. Validation ran for all four sizes for all three candidates in the timing process before its cells.

## Workload, fixtures, and sampling

- Keys: 16 ASCII bytes, `format!("{:016x}", (index as u64).swap_bytes())`; miss keys use indices `n..2n`; absent insert keys use `2n..2n+batch`; fixture keys are distinct and generated before timing. Values: `ZerxValue::U64(1)` for build/insert/iterate and `ZerxValue::U64(2)` for overwrite. Lookup permutation is a deterministic seeded Fisher-Yates permutation using SplitMix64 (seed `0x5EED_0F_1A_2B_3C ^ n`). Key allocation is charged equally: each timed insert/overwrite clones the key `String`; remove takes `&str`. Edit batches are capped at 1000 keys; before each repetition the base map is restored by cloning outside the measured window; build starts from a fresh empty map. Setup and drop are outside timing except build operations themselves.
- Target operation table was fixed before the measured run (per size/workload); actual repetitions are `max(1, ceil(target_ops / unit_ops))`. Cells at 100k use their natural units (one build, one full lookup sweep, one iteration, two 1000-key edit batches) because increasing repetitions to fill 20 ms for indexed candidates would multiply the quadratic baseline samples (8–24 s each) beyond feasibility; the fast 100k indexed samples are therefore below 20 ms. Some 10k cells landed at 18–21 ms for the indexed candidates.
- Table below reports the final run used for selection. `ops/sample` is identical across candidates within a cell. `own ms/sample` is `ops_per_sample * median_ns_per_op(vec_hashmap_index) / 1e6` for scale.

## Timing results (final run)

All values are per operation. Median and MAD are in nanoseconds/op; `reps` is repetitions per sample; `rerun` says whether the cell was re-measured with 15 samples after a first-run MAD/median > 10%. Tolerance is the cell equivalence tolerance applied to `im/own`.

| size | workload | ops/sample | reps | own ms/sample | baseline median | baseline MAD | own median | own MAD | IndexMap median | IndexMap MAD | rerun | final noisy | tol | im/own | im regresses? |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---|---:|---:|---|
| 10 | build | 1000000 | 100000 | 58.90 | 23.85 | 0.11 | 58.90 | 0.37 | 39.14 | 0.26 | false | false | 0.100 | 0.6645 | false |
| 10 | lookup | 3000000 | 150000 | 25.28 | 14.00 | 0.05 | 8.43 | 0.08 | 9.33 | 0.04 | false | false | 0.100 | 1.1070 | true |
| 10 | insert | 1000000 | 100000 | 54.79 | 38.87 | 0.15 | 54.79 | 0.03 | 35.53 | 0.60 | false | false | 0.100 | 0.6485 | false |
| 10 | overwrite | 1500000 | 150000 | 32.16 | 22.22 | 0.05 | 21.44 | 0.15 | 22.40 | 0.17 | false | false | 0.100 | 1.0448 | false |
| 10 | remove | 2000000 | 200000 | 106.51 | 14.44 | 0.23 | 53.26 | 0.57 | 26.00 | 0.06 | false | false | 0.100 | 0.4883 | false |
| 10 | iterate | 50000000 | 5000000 | 25.77 | 0.51 | 0.01 | 0.52 | 0.01 | 0.52 | 0.00 | false | false | 0.100 | 1.0024 | false |
| 1000 | build | 800000 | 800 | 43.41 | 783.85 | 0.37 | 54.26 | 0.19 | 31.54 | 0.06 | false | false | 0.100 | 0.5813 | false |
| 1000 | lookup | 2500000 | 1250 | 23.22 | 1171.56 | 2.57 | 9.29 | 0.15 | 10.87 | 0.19 | false | false | 0.100 | 1.1698 | true |
| 1000 | insert | 800000 | 800 | 43.68 | 2338.83 | 8.45 | 54.60 | 0.35 | 30.70 | 0.63 | false | false | 0.100 | 0.5622 | false |
| 1000 | overwrite | 1000000 | 1000 | 21.90 | 791.68 | 0.74 | 21.90 | 0.29 | 22.57 | 0.17 | false | false | 0.100 | 1.0309 | false |
| 1000 | remove | 200000 | 200 | 487.73 | 534.16 | 0.28 | 2438.64 | 5.44 | 393.01 | 0.53 | false | false | 0.100 | 0.1612 | false |
| 1000 | iterate | 50000000 | 50000 | 25.11 | 0.50 | 0.00 | 0.50 | 0.00 | 0.50 | 0.00 | false | false | 0.100 | 0.9996 | false |
| 10000 | build | 700000 | 70 | 36.38 | 7833.79 | 14.96 | 51.98 | 0.13 | 29.55 | 0.12 | false | false | 0.100 | 0.5685 | false |
| 10000 | lookup | 1500000 | 75 | 18.43 | 11691.49 | 60.65 | 12.29 | 0.22 | 14.14 | 0.25 | false | false | 0.100 | 1.1506 | true |
| 10000 | insert | 900000 | 900 | 39.45 | 16431.34 | 69.75 | 43.83 | 0.35 | 21.60 | 0.10 | false | false | 0.100 | 0.4927 | false |
| 10000 | overwrite | 700000 | 700 | 18.23 | 7987.54 | 67.48 | 26.05 | 0.59 | 28.99 | 0.32 | false | false | 0.100 | 1.1129 | true |
| 10000 | remove | 40000 | 40 | 2507.88 | 11728.19 | 246.51 | 62696.96 | 1391.22 | 9513.26 | 105.59 | false | false | 0.100 | 0.1517 | false |
| 10000 | iterate | 30000000 | 3000 | 20.95 | 0.70 | 0.00 | 0.70 | 0.01 | 0.71 | 0.01 | false | false | 0.100 | 1.0125 | false |
| 100000 | build | 100000 | 1 | 5.63 | 81135.56 | 400.87 | 56.29 | 1.88 | 38.12 | 0.84 | false | false | 0.100 | 0.6771 | false |
| 100000 | lookup | 200000 | 1 | 5.88 | 120745.01 | 372.20 | 29.41 | 1.25 | 37.15 | 2.20 | false | false | 0.100 | 1.2630 | true |
| 100000 | insert | 2000 | 2 | 0.15 | 164033.02 | 1041.27 | 77.44 | 4.69 | 49.17 | 1.27 | false | false | 0.100 | 0.6349 | false |
| 100000 | overwrite | 2000 | 2 | 0.18 | 82834.02 | 1636.94 | 89.44 | 2.02 | 92.33 | 7.19 | true | false | 0.100 | 1.0324 | false |
| 100000 | remove | 2000 | 2 | 1715.60 | 124760.08 | 2829.31 | 857800.23 | 25655.56 | 117578.04 | 1536.92 | false | false | 0.100 | 0.1371 | false |
| 100000 | iterate | 100000 | 1 | 0.12 | 1.13 | 0.07 | 1.24 | 0.07 | 1.11 | 0.04 | false | false | 0.100 | 0.8994 | false |

### Noise reruns

Only `size=100000 workload=overwrite` triggered the first-run noise rule: `vec_hashmap_index` MAD/median was 15.2% > 10%. The entire cell was rerun for all candidates with 15 samples; both runs are retained in `timing_raw.json` and the second run is the final result. Its MAD/median ratios fell below 10%, so the cell tolerance remained 10%.

| cell | run | samples | candidate | median ns/op | MAD ns/op | MAD/median |
|---|---|---:|---|---:|---:|---:|
| 100000 overwrite | first | 7 | vec_baseline | 82686.917 | 732.792 | 0.89% |
| 100000 overwrite | first | 7 | vec_hashmap_index | 107.334 | 16.271 | 15.16% |
| 100000 overwrite | first | 7 | indexmap_direct | 107.396 | 7.583 | 7.06% |
| 100000 overwrite | second | 15 | vec_baseline | 82834.021 | 1636.938 | 1.98% |
| 100000 overwrite | second | 15 | vec_hashmap_index | 89.438 | 2.021 | 2.26% |
| 100000 overwrite | second | 15 | indexmap_direct | 92.334 | 7.188 | 7.78% |

No other cell had any candidate MAD/median above 10% in its first run. No cell was excluded.

### Expected runtime of the quadratic 100k baseline

From the measured baselines: one empty-to-100k build takes about `81135.56 ns/op × 100000 = 8.11 s`; one full hit+miss lookup sweep takes about `120745.01 ns/op × 200000 = 24.15 s`. In the timing protocol this cell therefore spends roughly 9 × 24.15 s ≈ 217 s on baseline lookup alone (plus validation sweep), and roughly 9 × 8.11 s ≈ 73 s on baseline builds; a 2000-op edit sample takes about 0.33 s insert, 0.17 s overwrite and 0.25 s remove for the baseline. The whole timing process completed in about 15 minutes on this host, including validation, warmups, samples and rerun.

## Memory results (separate untimed invocation)

Accounting scope: live requested heap bytes through a `std::alloc::GlobalAlloc` wrapper around `System`, not RSS. Fixture keys/permutations and allocator counter storage are excluded consistently (accounting starts after fixture generation and before candidate construction). Build includes keys, values, Vec/String/HashMap/IndexMap capacities and index allocations; steady is sampled after build and peak over build plus edit workloads; each map is dropped and live bytes must return exactly to baseline (asserted).

| size | baseline steady | baseline peak | own steady | own peak | IndexMap steady | IndexMap peak | im/base steady | im/base peak | own/base steady | own/base peak | im/own steady | im/own peak |
|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 10 | 1184 | 2384 | 1880 | 3768 | 1208 | 2424 | 1.020 | 1.017 | 1.588 | 1.581 | 0.643 | 0.643 |
| 1000 | 81536 | 163088 | 165128 | 391216 | 149128 | 298264 | 1.829 | 1.829 | 2.025 | 2.399 | 0.903 | 0.762 |
| 10000 | 1208576 | 1224592 | 1909256 | 1941272 | 1224968 | 1240984 | 1.014 | 1.013 | 1.580 | 1.585 | 0.642 | 0.639 |
| 100000 | 9988608 | 10004624 | 15913992 | 15946008 | 10119688 | 10135704 | 1.013 | 1.013 | 1.593 | 1.594 | 0.636 | 0.636 |

Memory regressions: none. In every size, IndexMap steady and peak bytes are at or below the own std-index candidate (ratio 0.636–0.903), so no memory cell exceeds the 10% equivalence tolerance. IndexMap is close to the baseline Vec at 10, 10,000 and 100,000 (1.013–1.020 steady) and 1.829× at 1,000 because of table capacity rounding; the own index is 1.58–2.40× baseline depending on size.

## Selection arithmetic

Rule: IndexMap is at least equivalent unless some timing or memory cell for IndexMap regresses beyond its cell tolerance relative to the own std-index candidate; a tie within noise prefers IndexMap, otherwise choose the own index. Timing tolerance is 10% except a still-noisy final run would expand to `max(10%, 3*MAD/median)` for either indexed candidate; the only noisy rerun became non-noisy, so every cell tolerance is 10% (`1 + tolerance = 1.100`). Memory tolerance is 10%.

Timing cells with `IndexMap median / own median > 1.100`:

| size | workload | im/own | threshold |
|---:|---|---:|---:|
| 10 | lookup | 1.1070 | 1.100 |
| 1000 | lookup | 1.1698 | 1.100 |
| 10000 | lookup | 1.1506 | 1.100 |
| 10000 | overwrite | 1.1129 | 1.100 |
| 100000 | lookup | 1.2630 | 1.100 |

All other 19 timing cells satisfy the threshold; memory cells satisfy it too (max im/own steady 0.903, peak 0.762). Because 5 timing cells regress beyond 10%, IndexMap is not at least equivalent; **selection: `vec_hashmap_index` (ordered Vec + std HashMap<String, usize>)**, with direct `IndexMap` rejected by the fixed equivalence rule. Baseline is contextual only and shows the quadratic candidate is far slower at large sizes (e.g. 100k build 81135.56 vs 56.29 ns/op; 100k lookup 120745.01 vs 29.41 ns/op).

### Selected production scaling check (100k/10k)

**Correction record:** The derived artifact initially presented normalized per-operation ratios as a scaling pass. Planner arithmetic review identified the declared criterion as total work for 100k vs 10k incremental construction and complete lookup sweeps, not normalized ns/op. This section and its pass/fail fields are corrected below; `timing_raw.json` and `memory_raw.json` (including all raw samples) are unchanged, and no threshold, candidate, fixture, ordering, or cell selection changed.

A build of `n` entries performs `n` operations. A complete lookup sweep performs `n` hit + `n` miss = `2n` operations. Total time below is the cell median ns/op multiplied by that operation count (median per build or per complete sweep); total 100k/10k ratio = total 100k time / total 10k time. Pass requires total ratio < 20.

Selected `vec_hashmap_index`:

| workload | 10k ns/op | 10k ops | 10k total per build/sweep | 100k ns/op | 100k ops | 100k total per build/sweep | total 100k/10k ratio | criterion (<20) |
|---|---:|---:|---:|---:|---:|---:|---:|---|
| build | 51.97649 | 10,000 | 0.5197649 ms | 56.29375 | 100,000 | 5.629375 ms | 10.8306 | 10.8306 PASS |
| complete lookup sweep (hit + miss) | 12.286361 | 20,000 | 0.2457272 ms | 29.413335 | 200,000 | 5.882667 ms | 23.9398 | 23.9398 FAIL |

**Selected `vec_hashmap_index` total-work result: build 10.8306 PASS; lookup 23.9398 FAIL. Overall selected production scaling acceptance: FAIL.** To pass, 100k lookup must be below `2 * 12.286361 = 24.572722 ns/op`; the final median is 29.413335 ns/op. Even the earliest (fastest) own sample, 25.68 ns/op, gives total ratio 20.90, and the first-sample IndexMap ratio is 21.56, so drift alone does not explain the failure.

Context candidates (not the selected scaling subject):

| candidate | workload | 10k ns/op | 10k total per build/sweep | 100k ns/op | 100k total per build/sweep | total 100k/10k ratio | criterion (<20) |
|---|---|---:|---:|---:|---:|---:|---|
| `indexmap_direct` | build | 29.548216 | 0.2954822 ms | 38.11791 | 3.811791 ms | 12.9002 | PASS |
| `indexmap_direct` | complete lookup sweep | 14.137222 | 0.2827444 ms | 37.15 | 7.430000 ms | 26.2781 | FAIL |
| `vec_baseline` | build | 7833.789704 | 78.3378970 ms | 81135.56291 | 8113.556291 ms | 103.5713 | FAIL (contextual quadratic) |
| `vec_baseline` | complete lookup sweep | 11691.492167 | 233.8298433 ms | 120745.015 | 24149.003000 ms | 103.2760 | FAIL (contextual quadratic) |

Noise-drift evidence in the 100k lookup cell: own samples rise 25.68 → 41.85 ns/op (+63%) and IndexMap 28.97 → 52.64 (+82%) while baseline rises only 2.4% (119319 → 122209 ns/op); the 10k own samples rise 11.80 → 12.59 (+6.7%). MAD/median was 4.24% (own) and 5.91% (IndexMap), below the protocol's 10% rerun trigger, so no rerun occurred. The long ~200 s cell (interleaved with 24 s baseline sweeps and ~6 ms candidate samples) shows systematic upward drift. Implementation inspection: `OwnIndex::get` is one HashMap probe plus one Vec indexed load (no scan); steady heap is 15.9 MB at 100k vs 1.9 MB at 10k (duplicated key allocations in the HashMap index plus Vec entries), crossing cache. Cache/memory-hierarchy growth is a plausible explanation for the per-operation increase, not a proven one; implementation inspection shows expected O(1) lookup (one `HashMap::get` plus a `Vec` index/key access, not worst-case), but the declared total-work timing criterion remains FAIL.

Status and chronology:
- Original timing acceptance: **FAIL / target MISSED** for the selected own-index lookup on the declared total-work basis (build 10.8306 PASS; lookup 23.9398 FAIL; selected and IndexMap both miss the total lookup <20 target in this raw run). This original evidence and the raw hashes above are retained; selection is unchanged (`vec_hashmap_index`).
- REV-4 initially declined the proposed repeats; later it ruled the dedicated selected-map scaling check admissible under frozen one-invocation conditions. Before any such invocation, supervisor devlead-1797884777813 superseded that path with expected-linear structural acceptance and explicitly **NO RERUNS**. No scaling invocation or repeat was run.
- Concept `275b45c` was reconciled and approved by REV-2. The supervisor authorizes expected-linear structural acceptance for the selected own index (expected lookup one `HashMap::get` plus `Vec` index/key access, not worst-case); REV-4 accepted the final production structural inspection during Stage B validation. This authorized structural acceptance is distinct from the retained original timing-criterion FAIL and does not rewrite it.
- No outside owner decision is outstanding. Stage B completed with Reviewer acceptance and green final functional gates; finalization retains these Stage-A measurements. No threshold relaxation, no retry-until-pass, no further measurement, no source changes, and no functional retest; only this derived REPORT attribution correction was made.
