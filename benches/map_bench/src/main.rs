// Benchmark harness for the zerx 4 ordered-object Map candidate selection.
//
// Fixed protocol (see docs/PLAN_Z4_values.md "Benchmark protocol"):
// - release Darwin, one toolchain/build configuration for every candidate;
// - candidates: current Vec baseline, Vec + std HashMap<String, usize> index,
//   direct IndexMap<String, ZerxValue>;
// - fixed 16-byte keys, identical U64 values, deterministic seeded permutations;
// - two warmups and seven measured samples per cell, rotated candidate order,
//   rerunning a noisy cell once with fifteen samples;
// - separate untimed memory invocation with a std allocator wrapper.
//
// Commands:
//   cargo run --release --manifest-path benches/map_bench/Cargo.toml -- --mode time --output <json>
//   cargo run --release --manifest-path benches/map_bench/Cargo.toml -- --mode memory --output <json>

#![allow(clippy::result_large_err)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use zerx::{Map as ProductionMap, ZerxValue};

// ---------------------------------------------------------------------------
// Heap accounting (live requested bytes, not RSS)
// ---------------------------------------------------------------------------

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static TRACKING: AtomicBool = AtomicBool::new(false);

struct CountingAllocator;

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = System.alloc(layout);
        if !ptr.is_null() && TRACKING.load(Ordering::Relaxed) {
            let new_live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(new_live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = System.alloc_zeroed(layout);
        if !ptr.is_null() && TRACKING.load(Ordering::Relaxed) {
            let new_live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
            PEAK.fetch_max(new_live, Ordering::Relaxed);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if TRACKING.load(Ordering::Relaxed) {
            LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        }
        System.dealloc(ptr, layout)
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_ptr = System.realloc(ptr, layout, new_size);
        if !new_ptr.is_null() && TRACKING.load(Ordering::Relaxed) {
            if new_size >= layout.size() {
                let delta = new_size - layout.size();
                let new_live = LIVE.fetch_add(delta, Ordering::Relaxed) + delta;
                PEAK.fetch_max(new_live, Ordering::Relaxed);
            } else {
                LIVE.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
            }
        }
        new_ptr
    }
}

#[global_allocator]
static GLOBAL: CountingAllocator = CountingAllocator;

// ---------------------------------------------------------------------------
// Candidates
// ---------------------------------------------------------------------------

trait CandidateMap: Sized + Clone {
    fn new() -> Self;
    fn insert(&mut self, key: String, value: ZerxValue);
    fn get(&self, key: &str) -> Option<&ZerxValue>;
    fn remove(&mut self, key: &str) -> bool;
    fn len(&self) -> usize;
    fn iter_ref(&self) -> impl Iterator<Item = (&str, &ZerxValue)>;

    fn collect_ordered(&self) -> Vec<(String, ZerxValue)> {
        self.iter_ref()
            .map(|(k, v)| (k.to_owned(), v.clone()))
            .collect()
    }
}

/// Today's production Map: Vec of ordered entries with linear scans.
#[derive(Clone)]
struct VecBaseline(ProductionMap);

impl CandidateMap for VecBaseline {
    fn new() -> Self {
        VecBaseline(ProductionMap::new())
    }

    fn insert(&mut self, key: String, value: ZerxValue) {
        self.0.insert(key, value);
    }

    fn get(&self, key: &str) -> Option<&ZerxValue> {
        self.0.get(key)
    }

    fn remove(&mut self, key: &str) -> bool {
        self.0.remove(key).is_some()
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn iter_ref(&self) -> impl Iterator<Item = (&str, &ZerxValue)> {
        self.0.iter()
    }
}

/// Candidate A: ordered Vec entries plus a std HashMap<String, usize> index.
#[derive(Clone)]
struct OwnIndex {
    entries: Vec<(String, ZerxValue)>,
    index: HashMap<String, usize>,
}

impl CandidateMap for OwnIndex {
    fn new() -> Self {
        OwnIndex {
            entries: Vec::new(),
            index: HashMap::new(),
        }
    }

    fn insert(&mut self, key: String, value: ZerxValue) {
        if let Some(&idx) = self.index.get(key.as_str()) {
            self.entries[idx].1 = value;
        } else {
            let idx = self.entries.len();
            self.index.insert(key.clone(), idx);
            self.entries.push((key, value));
        }
    }

    fn get(&self, key: &str) -> Option<&ZerxValue> {
        let idx = *self.index.get(key)?;
        Some(&self.entries[idx].1)
    }

    fn remove(&mut self, key: &str) -> bool {
        let Some(idx) = self.index.remove(key) else {
            return false;
        };
        self.entries.remove(idx);
        for (i, (k, _)) in self.entries.iter().enumerate().skip(idx) {
            if let Some(slot) = self.index.get_mut(k.as_str()) {
                *slot = i;
            }
        }
        true
    }

    fn len(&self) -> usize {
        self.entries.len()
    }

    fn iter_ref(&self) -> impl Iterator<Item = (&str, &ZerxValue)> {
        self.entries.iter().map(|(k, v)| (k.as_str(), v))
    }
}

/// Candidate B: direct IndexMap<String, ZerxValue> (no duplicate key storage).
#[derive(Clone)]
struct IndexMapCandidate(indexmap::IndexMap<String, ZerxValue>);

impl CandidateMap for IndexMapCandidate {
    fn new() -> Self {
        IndexMapCandidate(indexmap::IndexMap::new())
    }

    fn insert(&mut self, key: String, value: ZerxValue) {
        self.0.insert(key, value);
    }

    fn get(&self, key: &str) -> Option<&ZerxValue> {
        self.0.get(key)
    }

    fn remove(&mut self, key: &str) -> bool {
        self.0.shift_remove(key).is_some()
    }

    fn len(&self) -> usize {
        self.0.len()
    }

    fn iter_ref(&self) -> impl Iterator<Item = (&str, &ZerxValue)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Vec,
    OwnIndex,
    IndexMap,
}

const KINDS: [Kind; 3] = [Kind::Vec, Kind::OwnIndex, Kind::IndexMap];

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Vec => "vec_baseline",
        Kind::OwnIndex => "vec_hashmap_index",
        Kind::IndexMap => "indexmap_direct",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Workload {
    Build,
    Lookup,
    Insert,
    Overwrite,
    Remove,
    Iterate,
}

const WORKLOADS: [Workload; 6] = [
    Workload::Build,
    Workload::Lookup,
    Workload::Insert,
    Workload::Overwrite,
    Workload::Remove,
    Workload::Iterate,
];

fn workload_name(workload: Workload) -> &'static str {
    match workload {
        Workload::Build => "build",
        Workload::Lookup => "lookup",
        Workload::Insert => "insert",
        Workload::Overwrite => "overwrite",
        Workload::Remove => "remove",
        Workload::Iterate => "iterate",
    }
}

// ---------------------------------------------------------------------------
// Fixed fixtures and repetition counts (selected before outcome data)
// ---------------------------------------------------------------------------

const SIZES: [usize; 4] = [10, 1_000, 10_000, 100_000];
const KEY_BYTES: usize = 16;
const LOOKUP_SEED: u64 = 0x5EED_0F_1A_2B_3C;
const EDIT_BATCH_CAP: usize = 1_000;

/// 16 ASCII hex characters of the little-endian-ordered index value, so nearby
/// keys differ in their leading bytes and string comparison is not artificially
/// dominated by a shared prefix.
fn fixture_key(index: usize) -> String {
    format!("{:016x}", (index as u64).swap_bytes())
}

fn seeded_permutation(n: usize, seed: u64) -> Vec<usize> {
    let mut perm: Vec<usize> = (0..n).collect();
    let mut state = seed;
    for i in (1..n).rev() {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        let j = (z as usize) % (i + 1);
        perm.swap(i, j);
    }
    perm
}

/// Operation count targeted by one measured sample per (size, workload),
/// chosen as a fixed protocol table before the measured run. The 100k cells
/// keep their natural units (one build/full sweep/iteration; two 1k edit
/// batches) because multiplying them to fill 20 ms for the indexed candidates
/// would multiply the quadratic baseline's 8-23 s samples and is not feasible.
fn target_ops(n: usize, workload: Workload) -> usize {
    match (n, workload) {
        (10, Workload::Build) => 1_000_000,
        (10, Workload::Lookup) => 3_000_000,
        (10, Workload::Insert) => 1_000_000,
        (10, Workload::Overwrite) => 1_500_000,
        (10, Workload::Remove) => 2_000_000,
        (10, Workload::Iterate) => 50_000_000,
        (1_000, Workload::Build) => 800_000,
        (1_000, Workload::Lookup) => 2_500_000,
        (1_000, Workload::Insert) => 800_000,
        (1_000, Workload::Overwrite) => 1_000_000,
        (1_000, Workload::Remove) => 200_000,
        (1_000, Workload::Iterate) => 50_000_000,
        (10_000, Workload::Build) => 700_000,
        (10_000, Workload::Lookup) => 1_500_000,
        (10_000, Workload::Insert) => 900_000,
        (10_000, Workload::Overwrite) => 700_000,
        (10_000, Workload::Remove) => 40_000,
        (10_000, Workload::Iterate) => 30_000_000,
        (100_000, Workload::Build | Workload::Lookup | Workload::Insert
            | Workload::Overwrite | Workload::Remove | Workload::Iterate) => 2_000,
        _ => unreachable!("fixed benchmark size/workload table"),
    }
}

struct Fixture {
    n: usize,
    keys: Vec<String>,
    perm: Vec<usize>,
    miss_keys: Vec<String>,
    absent_batch: Vec<String>,
    overwrite_keys: Vec<String>,
    remove_keys: Vec<String>,
    expected_survivors: Vec<String>,
    batch: usize,
}

impl Fixture {
    fn new(n: usize) -> Self {
        let keys: Vec<String> = (0..n).map(fixture_key).collect();
        let miss_keys: Vec<String> = (n..2 * n).map(fixture_key).collect();
        let batch = n.min(EDIT_BATCH_CAP);
        let absent_batch: Vec<String> = (2 * n..2 * n + batch).map(fixture_key).collect();
        let perm = seeded_permutation(n, LOOKUP_SEED ^ (n as u64));
        let overwrite_keys: Vec<String> =
            perm.iter().take(batch).map(|&i| keys[i].clone()).collect();

        let mut survivors = keys.clone();
        let mut remove_keys = Vec::with_capacity(batch);
        for step in 0..batch {
            let len = survivors.len();
            let pos = match step % 3 {
                0 => 0,
                1 => len / 2,
                _ => len - 1,
            };
            remove_keys.push(survivors.remove(pos));
        }
        let expected_survivors = survivors;

        Fixture {
            n,
            keys,
            perm,
            miss_keys,
            absent_batch,
            overwrite_keys,
            remove_keys,
            expected_survivors,
            batch,
        }
    }

    fn keys_unique(&self) -> bool {
        let mut all: Vec<&str> = self
            .keys
            .iter()
            .chain(self.miss_keys.iter())
            .chain(self.absent_batch.iter())
            .map(|s| s.as_str())
            .collect();
        all.sort_unstable();
        all.windows(2).all(|w| w[0] != w[1])
    }

    fn unit_ops(&self, workload: Workload) -> usize {
        match workload {
            Workload::Build | Workload::Iterate => self.n,
            Workload::Lookup => 2 * self.n,
            Workload::Insert | Workload::Overwrite | Workload::Remove => self.batch,
        }
    }

    fn reps(&self, workload: Workload) -> usize {
        let unit = self.unit_ops(workload);
        let target = target_ops(self.n, workload);
        target.div_ceil(unit).max(1)
    }
}

fn value_u64(value: u64) -> ZerxValue {
    ZerxValue::U64(value)
}

// ---------------------------------------------------------------------------
// Sample measurement
// ---------------------------------------------------------------------------

struct Sample {
    seconds: f64,
    ops: u64,
}

fn measure<M: CandidateMap>(fixture: &Fixture, base: &M, workload: Workload) -> Sample {
    let reps = fixture.reps(workload);
    match workload {
        Workload::Build => {
            let mut elapsed = Duration::ZERO;
            for _ in 0..reps {
                let mut map = M::new();
                let start = Instant::now();
                for key in &fixture.keys {
                    map.insert(key.clone(), value_u64(1));
                }
                elapsed += start.elapsed();
                black_box(&mut map);
            }
            Sample {
                seconds: elapsed.as_secs_f64(),
                ops: (reps * fixture.n) as u64,
            }
        }
        Workload::Lookup => {
            let map = base.clone();
            let mut checksum = 0usize;
            let start = Instant::now();
            for _ in 0..reps {
                for &idx in &fixture.perm {
                    if black_box(map.get(fixture.keys[idx].as_str())).is_some() {
                        checksum += 1;
                    }
                }
                for key in &fixture.miss_keys {
                    if black_box(map.get(key.as_str())).is_some() {
                        checksum += 1;
                    }
                }
            }
            let elapsed = start.elapsed();
            black_box(checksum);
            black_box(&map);
            Sample {
                seconds: elapsed.as_secs_f64(),
                ops: (reps * 2 * fixture.n) as u64,
            }
        }
        Workload::Insert => {
            let mut elapsed = Duration::ZERO;
            for _ in 0..reps {
                let mut map = base.clone();
                let start = Instant::now();
                for key in &fixture.absent_batch {
                    map.insert(key.clone(), value_u64(1));
                }
                elapsed += start.elapsed();
                black_box(&mut map);
            }
            Sample {
                seconds: elapsed.as_secs_f64(),
                ops: (reps * fixture.batch) as u64,
            }
        }
        Workload::Overwrite => {
            let mut elapsed = Duration::ZERO;
            for _ in 0..reps {
                let mut map = base.clone();
                let start = Instant::now();
                for key in &fixture.overwrite_keys {
                    map.insert(key.clone(), value_u64(2));
                }
                elapsed += start.elapsed();
                black_box(&mut map);
            }
            Sample {
                seconds: elapsed.as_secs_f64(),
                ops: (reps * fixture.batch) as u64,
            }
        }
        Workload::Remove => {
            let mut elapsed = Duration::ZERO;
            for _ in 0..reps {
                let mut map = base.clone();
                let start = Instant::now();
                for key in &fixture.remove_keys {
                    black_box(map.remove(key.as_str()));
                }
                elapsed += start.elapsed();
                black_box(&mut map);
            }
            Sample {
                seconds: elapsed.as_secs_f64(),
                ops: (reps * fixture.batch) as u64,
            }
        }
        Workload::Iterate => {
            let map = base.clone();
            let mut checksum = 0u64;
            let start = Instant::now();
            for _ in 0..reps {
                for (key, value) in map.iter_ref() {
                    checksum = checksum
                        .wrapping_add(key.as_bytes()[KEY_BYTES - 1] as u64)
                        .wrapping_add(value.as_u64().unwrap_or(0));
                }
            }
            let elapsed = start.elapsed();
            black_box(checksum);
            Sample {
                seconds: elapsed.as_secs_f64(),
                ops: (reps * fixture.n) as u64,
            }
        }
    }
}

fn run_workload(kind: Kind, fixture: &Fixture, bases: &Bases, workload: Workload) -> Sample {
    match kind {
        Kind::Vec => measure(fixture, bases.vec.as_ref().expect("vec base"), workload),
        Kind::OwnIndex => measure(fixture, bases.own.as_ref().expect("own base"), workload),
        Kind::IndexMap => measure(
            fixture,
            bases.indexmap.as_ref().expect("indexmap base"),
            workload,
        ),
    }
}

struct Bases {
    vec: Option<VecBaseline>,
    own: Option<OwnIndex>,
    indexmap: Option<IndexMapCandidate>,
}

fn build_base<M: CandidateMap>(fixture: &Fixture) -> M {
    let mut map = M::new();
    for key in &fixture.keys {
        map.insert(key.clone(), value_u64(1));
    }
    map
}

// ---------------------------------------------------------------------------
// Workload equivalence validation against one ordered reference model
// ---------------------------------------------------------------------------

fn assert_entries_equal<M: CandidateMap>(
    candidate: M,
    expected: &[(String, ZerxValue)],
    context: &str,
) {
    let actual = candidate.collect_ordered();
    assert_eq!(actual.len(), expected.len(), "{context}: length");
    for (i, (a, e)) in actual.iter().zip(expected.iter()).enumerate() {
        assert_eq!(a.0, e.0, "{context}: key at {i}");
        assert!(
            a.1.is_identical(&e.1),
            "{context}: value at {i}: {:?} vs {:?}",
            a.1,
            e.1
        );
    }
}

fn base_expected(fixture: &Fixture) -> Vec<(String, ZerxValue)> {
    fixture
        .keys
        .iter()
        .map(|k| (k.clone(), value_u64(1)))
        .collect()
}

fn validate_candidate<M: CandidateMap>(fixture: &Fixture, base: &M, name: &str) {
    let base_expected = base_expected(fixture);
    assert_eq!(base.len(), fixture.n, "{name}: build length");
    assert_entries_equal(base.clone(), &base_expected, &format!("{name} build"));

    // Full lookup sweep: every hit resolves and every miss is absent.
    for key in &fixture.keys {
        let value = base.get(key.as_str()).unwrap_or_else(|| {
            panic!("{name}: built key missing");
        });
        assert!(
            value.is_identical(&value_u64(1)),
            "{name}: built value representation"
        );
    }
    for key in &fixture.miss_keys {
        assert!(base.get(key.as_str()).is_none(), "{name}: absent key hit");
    }
    assert!(base.get("zzzz-not-a-key").is_none(), "{name}: miss");

    // Iteration reference pairs match the ordered model.
    let walked: Vec<(String, ZerxValue)> = base.collect_ordered();
    assert_eq!(walked, base_expected, "{name}: iteration order/content");
    assert_eq!(
        base.iter_ref().count(),
        fixture.n,
        "{name}: iteration pair count"
    );

    // Overwrite keeps first position and replaces only values.
    let mut overwritten = base.clone();
    for key in &fixture.overwrite_keys {
        overwritten.insert(key.clone(), value_u64(2));
    }
    let expected_overwrite: Vec<(String, ZerxValue)> = fixture
        .keys
        .iter()
        .map(|k| {
            let value = if fixture.overwrite_keys.iter().any(|o| o == k) {
                2
            } else {
                1
            };
            (k.clone(), value_u64(value))
        })
        .collect();
    assert_entries_equal(
        overwritten.clone(),
        &expected_overwrite,
        &format!("{name} overwrite"),
    );
    for key in &fixture.overwrite_keys {
        assert!(overwritten
            .get(key.as_str())
            .expect("overwritten key")
            .is_identical(&value_u64(2)));
    }

    // Insert appends absent keys in order.
    let mut inserted = base.clone();
    for key in &fixture.absent_batch {
        inserted.insert(key.clone(), value_u64(1));
    }
    let mut expected_insert = base_expected.clone();
    for key in &fixture.absent_batch {
        expected_insert.push((key.clone(), value_u64(1)));
    }
    assert_entries_equal(inserted.clone(), &expected_insert, &format!("{name} insert"));
    for key in &fixture.absent_batch {
        assert!(inserted.get(key.as_str()).is_some());
    }

    // Ordered remove first/middle/last leaves the exact survivor sequence.
    let mut removed = base.clone();
    for key in &fixture.remove_keys {
        assert!(removed.remove(key.as_str()), "{name}: remove returned false");
    }
    let expected_removed: Vec<(String, ZerxValue)> = fixture
        .expected_survivors
        .iter()
        .map(|k| (k.clone(), value_u64(1)))
        .collect();
    assert_entries_equal(removed.clone(), &expected_removed, &format!("{name} remove"));
    for key in fixture.keys.iter().filter(|k| {
        !fixture
            .expected_survivors
            .iter()
            .any(|s| s == k.as_str())
    }) {
        assert!(removed.get(key.as_str()).is_none(), "{name}: removed key hit");
    }
    for key in &fixture.expected_survivors {
        assert!(removed.get(key.as_str()).is_some(), "{name}: survivor miss");
    }
    assert!(
        !removed.remove("zzzz-not-a-key"),
        "{name}: absent remove returned true"
    );
}

fn validate_fixture(fixture: &Fixture) {
    assert!(fixture.keys_unique(), "fixture keys must be distinct");
    assert_eq!(fixture.keys[0].len(), KEY_BYTES, "key width");
    assert_eq!(fixture.expected_survivors.len(), fixture.n - fixture.batch);
}

fn build_and_validate_bases(fixture: &Fixture) -> Bases {
    validate_fixture(fixture);
    let vec = build_base::<VecBaseline>(fixture);
    let own = build_base::<OwnIndex>(fixture);
    let indexmap = build_base::<IndexMapCandidate>(fixture);
    validate_candidate(fixture, &vec, "vec_baseline");
    validate_candidate(fixture, &own, "vec_hashmap_index");
    validate_candidate(fixture, &indexmap, "indexmap_direct");
    Bases {
        vec: Some(vec),
        own: Some(own),
        indexmap: Some(indexmap),
    }
}

// ---------------------------------------------------------------------------
// Statistics and cell runs
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct CandidateStats {
    med_ns: f64,
    mad_ns: f64,
    med_seconds_per_op: f64,
    mad_seconds_per_op: f64,
    ops_per_sample: u64,
    samples_ns: Vec<f64>,
}

#[derive(Clone)]
struct CellRun {
    samples: usize,
    stats: Vec<CandidateStats>, // in KINDS order
}

fn median(values: &mut [f64]) -> f64 {
    values.sort_by(|a, b| a.partial_cmp(b).expect("finite timing"));
    let mid = values.len() / 2;
    if values.len() % 2 == 1 {
        values[mid]
    } else {
        (values[mid - 1] + values[mid]) / 2.0
    }
}

fn compute_stats(samples: &[(f64, u64)]) -> CandidateStats {
    let mut per_op: Vec<f64> = samples.iter().map(|(s, o)| s / (*o as f64)).collect();
    let med = median(&mut per_op);
    let mut deviations: Vec<f64> = per_op.iter().map(|v| (v - med).abs()).collect();
    let mad = median(&mut deviations);
    let ops_per_sample = samples[0].1;
    CandidateStats {
        med_ns: med * 1e9,
        mad_ns: mad * 1e9,
        med_seconds_per_op: med,
        mad_seconds_per_op: mad,
        ops_per_sample,
        samples_ns: per_op.iter().map(|v| v * 1e9).collect(),
    }
}

fn noisy(stats: &[CandidateStats]) -> bool {
    stats.iter().any(|s| {
        if s.med_ns > 0.0 {
            s.mad_ns / s.med_ns > 0.10
        } else {
            false
        }
    })
}

fn run_cell_samples(
    fixture: &Fixture,
    bases: &Bases,
    workload: Workload,
    samples: usize,
) -> CellRun {
    // Two warmups, rotated candidate order.
    for w in 0..2 {
        for offset in 0..KINDS.len() {
            let kind = KINDS[(w + offset) % KINDS.len()];
            let sample = run_workload(kind, fixture, bases, workload);
            black_box(sample.seconds);
        }
    }
    let mut recorded: Vec<Vec<(f64, u64)>> = vec![Vec::with_capacity(samples); KINDS.len()];
    for s in 0..samples {
        for offset in 0..KINDS.len() {
            let idx = (s + offset) % KINDS.len();
            let kind = KINDS[idx];
            let sample = run_workload(kind, fixture, bases, workload);
            recorded[idx].push((sample.seconds, sample.ops));
        }
    }
    CellRun {
        samples,
        stats: recorded.iter().map(|r| compute_stats(r)).collect(),
    }
}

// ---------------------------------------------------------------------------
// Memory measurement
// ---------------------------------------------------------------------------

struct MemoryResult {
    steady_bytes: usize,
    peak_build_bytes: usize,
    peak_bytes: usize,
}

fn measure_memory<M: CandidateMap>(fixture: &Fixture) -> MemoryResult {
    let baseline = LIVE.load(Ordering::Relaxed);
    PEAK.store(baseline, Ordering::Relaxed);
    TRACKING.store(true, Ordering::Relaxed);

    let mut map = M::new();
    for key in &fixture.keys {
        map.insert(key.clone(), value_u64(1));
    }
    let steady_bytes = LIVE.load(Ordering::Relaxed) - baseline;
    let peak_build_bytes = PEAK.load(Ordering::Relaxed) - baseline;

    // Edit workload phase for the peak.
    for key in &fixture.absent_batch {
        map.insert(key.clone(), value_u64(1));
    }
    for key in &fixture.overwrite_keys {
        map.insert(key.clone(), value_u64(2));
    }
    for key in &fixture.remove_keys {
        black_box(map.remove(key.as_str()));
    }
    let peak_bytes = PEAK.load(Ordering::Relaxed) - baseline;
    black_box(&map);
    drop(map);
    TRACKING.store(false, Ordering::Relaxed);

    assert_eq!(
        LIVE.load(Ordering::Relaxed),
        baseline,
        "allocator accounting must return to baseline"
    );
    MemoryResult {
        steady_bytes,
        peak_build_bytes,
        peak_bytes,
    }
}

// ---------------------------------------------------------------------------
// JSON output (written by hand; no extra dependency)
// ---------------------------------------------------------------------------

struct Json {
    out: String,
}

impl Json {
    fn new() -> Self {
        Json { out: String::new() }
    }
    fn raw(&mut self, s: &str) {
        self.out.push_str(s);
    }
    fn string(&mut self, s: &str) {
        self.out.push('"');
        for ch in s.chars() {
            match ch {
                '"' => self.out.push_str("\\\""),
                '\\' => self.out.push_str("\\\\"),
                '\n' => self.out.push_str("\\n"),
                other => self.out.push(other),
            }
        }
        self.out.push('"');
    }
    fn key(&mut self, key: &str, first: &mut bool) {
        if !*first {
            self.out.push(',');
        }
        *first = false;
        self.string(key);
        self.out.push(':');
    }
    fn field_str(&mut self, key: &str, value: &str, first: &mut bool) {
        self.key(key, first);
        self.string(value);
    }
    fn field_usize(&mut self, key: &str, value: usize, first: &mut bool) {
        self.key(key, first);
        let _ = write!(self.out, "{value}");
    }
    fn field_u64(&mut self, key: &str, value: u64, first: &mut bool) {
        self.key(key, first);
        let _ = write!(self.out, "{value}");
    }
    fn field_bool(&mut self, key: &str, value: bool, first: &mut bool) {
        self.key(key, first);
        self.out.push_str(if value { "true" } else { "false" });
    }
    fn field_f64(&mut self, key: &str, value: f64, first: &mut bool) {
        self.key(key, first);
        let _ = write!(self.out, "{value:.12e}");
    }
    fn field_f64_vec(&mut self, key: &str, values: &[f64], first: &mut bool) {
        self.key(key, first);
        self.out.push('[');
        for (i, v) in values.iter().enumerate() {
            if i > 0 {
                self.out.push(',');
            }
            let _ = write!(self.out, "{v:.12e}");
        }
        self.out.push(']');
    }
    fn finish(self) -> String {
        self.out
    }
}

fn write_cell_json(j: &mut Json, run: &CellRun) {
    let mut first = true;
    j.raw("{");
    j.field_usize("samples", run.samples, &mut first);
    j.key("candidates", &mut first);
    j.raw("{");
    let mut cfirst = true;
    for (idx, kind) in KINDS.iter().enumerate() {
        let stats = &run.stats[idx];
        if !cfirst {
            j.raw(",");
        }
        cfirst = false;
        j.string(kind_name(*kind));
        j.raw(":{");
        let mut f = true;
        j.field_f64("median_ns_per_op", stats.med_ns, &mut f);
        j.field_f64("mad_ns_per_op", stats.mad_ns, &mut f);
        j.field_f64("median_seconds_per_op", stats.med_seconds_per_op, &mut f);
        j.field_f64("mad_seconds_per_op", stats.mad_seconds_per_op, &mut f);
        j.field_u64("ops_per_sample", stats.ops_per_sample, &mut f);
        j.field_f64_vec("samples_ns_per_op", &stats.samples_ns, &mut f);
        j.raw("}");
    }
    j.raw("}}");
}

// ---------------------------------------------------------------------------
// Modes
// ---------------------------------------------------------------------------

fn run_timing(out_path: &str) {
    let mut j = Json::new();
    j.raw("{\n");
    let mut top = true;
    j.field_str("mode", "time", &mut top);
    j.field_str(
        "key_definition",
        "format!(\"{:016x}\", (index as u64).swap_bytes()); 16 ASCII bytes",
        &mut top,
    );
    j.field_str(
        "value_definition",
        "ZerxValue::U64(1) for build/insert/iteration, U64(2) for overwrite",
        &mut top,
    );
    j.field_str(
        "candidate_definitions",
        "vec_baseline = current zerx::Map (ordered Vec, linear scans); vec_hashmap_index = Vec<(String,ZerxValue)> + std HashMap<String,usize> (duplicated key strings, linear reindex on remove); indexmap_direct = indexmap::IndexMap<String,ZerxValue>",
        &mut top,
    );
    j.key("sizes", &mut top);
    j.raw("[");
    for (i, n) in SIZES.iter().enumerate() {
        if i > 0 {
            j.raw(",");
        }
        let _ = write!(j.out, "{n}");
    }
    j.raw("]");
    j.field_usize("edit_batch_cap", EDIT_BATCH_CAP, &mut top);
    j.key("cells", &mut top);
    j.raw("[\n");

    let mut first_cell = true;
    for &n in &SIZES {
        let fixture = Fixture::new(n);
        let bases = build_and_validate_bases(&fixture);
        for workload in WORKLOADS {
            let run1 = run_cell_samples(&fixture, &bases, workload, 7);
            let mut final_run = run1.clone();
            let mut noise_rerun = false;
            let mut run2: Option<CellRun> = None;
            if noisy(&final_run.stats) {
                noise_rerun = true;
                let rerun = run_cell_samples(&fixture, &bases, workload, 15);
                run2 = Some(rerun.clone());
                final_run = rerun;
            }

            // Tolerance: default 10%; if the final run is still noisy, expand to
            // max(10%, 3*MAD/median) for either indexed candidate.
            let indexed = [1usize, 2usize];
            let max_noise = indexed
                .iter()
                .filter_map(|&i| {
                    let s = &final_run.stats[i];
                    if s.med_ns > 0.0 {
                        Some(s.mad_ns / s.med_ns)
                    } else {
                        None
                    }
                })
                .fold(0.0f64, f64::max);
            let final_noisy = noisy(&final_run.stats);
            let tolerance = if final_noisy {
                (3.0 * max_noise).max(0.10)
            } else {
                0.10
            };

            let own_med = final_run.stats[1].med_ns;
            let im_med = final_run.stats[2].med_ns;
            let baseline_med = final_run.stats[0].med_ns;
            let ratio_im_to_own = im_med / own_med;
            let regressed = im_med > own_med * (1.0 + tolerance);
            let ratio_im_to_baseline = im_med / baseline_med;
            let ratio_own_to_baseline = own_med / baseline_med;

            if !first_cell {
                j.raw(",\n");
            }
            first_cell = false;
            j.raw("{");
            let mut f = true;
            j.field_usize("size", n, &mut f);
            j.field_str("workload", workload_name(workload), &mut f);
            j.field_usize(
                "ops_per_sample",
                final_run.stats[0].ops_per_sample as usize,
                &mut f,
            );
            j.field_usize("reps_per_sample", fixture.reps(workload), &mut f);
            j.field_bool("noise_rerun", noise_rerun, &mut f);
            j.field_bool("final_noisy", final_noisy, &mut f);
            j.field_f64("max_indexed_mad_ratio", max_noise, &mut f);
            j.field_f64("equivalence_tolerance", tolerance, &mut f);
            j.field_f64("ratio_indexmap_to_own", ratio_im_to_own, &mut f);
            j.field_f64("ratio_indexmap_to_baseline", ratio_im_to_baseline, &mut f);
            j.field_f64("ratio_own_to_baseline", ratio_own_to_baseline, &mut f);
            j.field_bool(
                "indexmap_regresses_beyond_tolerance",
                regressed,
                &mut f,
            );
            j.key("first_run", &mut f);
            write_cell_json(&mut j, &run1);
            if let Some(r2) = &run2 {
                j.key("second_run", &mut f);
                write_cell_json(&mut j, r2);
            }
            j.key("final_run", &mut f);
            write_cell_json(&mut j, &final_run);
            j.raw("}");
        }
    }
    j.raw("\n]\n}\n");
    std::fs::write(out_path, j.finish()).expect("write timing artifact");
}

fn run_memory(out_path: &str) {
    let mut j = Json::new();
    j.raw("{\n");
    let mut top = true;
    j.field_str("mode", "memory", &mut top);
    j.field_str(
        "accounting_scope",
        "live requested heap bytes via std GlobalAlloc wrapper (not RSS); fixture keys/permutations generated before accounting; allocator counters are static storage; separate untimed invocation; builds include key/value/capacity/index allocations; edit phase inserts absent batch, overwrites batch, removes ordered batch; drop must return live bytes to baseline",
        &mut top,
    );
    j.key("sizes", &mut top);
    j.raw("[");
    for (i, n) in SIZES.iter().enumerate() {
        if i > 0 {
            j.raw(",");
        }
        let _ = write!(j.out, "{n}");
    }
    j.raw("]");
    j.key("cells", &mut top);
    j.raw("[\n");
    let mut first_cell = true;
    for &n in &SIZES {
        let fixture = Fixture::new(n);
        validate_fixture(&fixture);
        for kind in KINDS {
            let result = match kind {
                Kind::Vec => measure_memory::<VecBaseline>(&fixture),
                Kind::OwnIndex => measure_memory::<OwnIndex>(&fixture),
                Kind::IndexMap => measure_memory::<IndexMapCandidate>(&fixture),
            };
            if !first_cell {
                j.raw(",\n");
            }
            first_cell = false;
            j.raw("{");
            let mut f = true;
            j.field_usize("size", n, &mut f);
            j.field_str("candidate", kind_name(kind), &mut f);
            j.field_usize("steady_bytes", result.steady_bytes, &mut f);
            j.field_usize("peak_build_bytes", result.peak_build_bytes, &mut f);
            j.field_usize("peak_bytes", result.peak_bytes, &mut f);
            j.raw("}");
        }
    }
    j.raw("\n]\n}\n");
    std::fs::write(out_path, j.finish()).expect("write memory artifact");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut mode = String::from("time");
    let mut output = String::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--mode" => {
                i += 1;
                mode = args.get(i).cloned().unwrap_or_default();
            }
            "--output" => {
                i += 1;
                output = args.get(i).cloned().unwrap_or_default();
            }
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(64);
            }
        }
        i += 1;
    }
    if output.is_empty() {
        eprintln!("usage: zerx-map-bench --mode <time|memory> --output <path>");
        std::process::exit(64);
    }
    match mode.as_str() {
        "time" => run_timing(&output),
        "memory" => run_memory(&output),
        other => {
            eprintln!("unknown mode {other}");
            std::process::exit(64);
        }
    }
}
