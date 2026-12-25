// ZerxError is intentionally structured (144 B) for rich diagnostics; boxing
// it everywhere would worsen ergonomics for callers who always handle the Ok path.
#![allow(clippy::result_large_err)]

use serde::ser::{
    SerializeMap, SerializeSeq, SerializeStruct, SerializeStructVariant, SerializeTuple,
    SerializeTupleStruct, SerializeTupleVariant,
};
use serde::{Serialize, Serializer};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::{cell::Cell, rc::Rc};

use crate::schema::MAX_PARSE_DEPTH;
use crate::{ErrorCode, ZerxError};

// Transparent wrappers (`Option`, newtype structs) add no value level, only a
// serializer stack frame. `3 * MAX_PARSE_DEPTH` lets ordinary data of the full
// depth carry two nested `Option`s per level (exactly 300 calls) while a chain
// made only of wrappers is still bounded.
const MAX_SERIALIZER_FRAMES: usize = 3 * MAX_PARSE_DEPTH;

fn input_depth_error() -> ZerxError {
    ZerxError::new(
        ErrorCode::PARSE_DEPTH_EXCEEDED,
        format!("input value nesting exceeds maximum depth of {MAX_PARSE_DEPTH}"),
    )
}

// ---------------------------------------------------------------------------
// Open error-code catalogue entry for this module (no edit to error.rs)
// ---------------------------------------------------------------------------

impl ErrorCode {
    pub const SERIALIZATION_FAILED: ErrorCode = ErrorCode::new("serialization_failed");
    pub const DUPLICATE_KEY: ErrorCode = ErrorCode::new("duplicate_key");
}

// ---------------------------------------------------------------------------
// serde::ser::Error for ZerxError
// ---------------------------------------------------------------------------

impl serde::ser::Error for ZerxError {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        ZerxError::new(ErrorCode::SERIALIZATION_FAILED, msg.to_string())
    }
}

// ---------------------------------------------------------------------------
// Map — ordered object map (insertion-order preserved, last-write-wins)
// ---------------------------------------------------------------------------

/// Ordered key-value map used for `ZerxValue::Object`. Preserves insertion
/// order; duplicate keys are overwritten in place (last-write-wins, order of
/// first occurrence kept).
///
/// `index` is a secondary lookup index: every live entry has exactly one
/// matching key/position pair, and every index position names the entry at that
/// Vec position. The index duplicates key storage so lookup is one hash probe
/// plus one Vec access instead of a scan; ordered removals repair every shifted
/// position. Keys in `entries` are unique. The index is boxed so `Map` stays
/// small inside recursive value/schema types whose existing stack budget is
/// measured in debug builds.
// Boxing the index trades one pointer dereference for a much smaller `Map`
// inline footprint, keeping recursive schema import within its 2 MiB debug
// stack budget; the hot lookup operation is still one HashMap probe and one
// Vec access.
#[allow(clippy::box_collection)]
#[derive(Clone, Default)]
pub struct Map {
    entries: Vec<(String, ZerxValue)>,
    index: Box<HashMap<String, usize>>,
}

impl std::fmt::Debug for Map {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Map").field(&self.entries).finish()
    }
}

impl Map {
    pub fn new() -> Self {
        Map::default()
    }

    pub fn insert(&mut self, key: impl Into<String>, value: ZerxValue) {
        let key = key.into();
        if let Some(&idx) = self.index.get(key.as_str()) {
            self.entries[idx].1 = value;
        } else {
            let idx = self.entries.len();
            self.index.insert(key.clone(), idx);
            self.entries.push((key, value));
        }
    }

    /// Insert only an absent key, returning the rejected value intact so the
    /// caller does not lose ownership. An existing key leaves the map — value
    /// and order alike — untouched.
    pub fn try_insert(
        &mut self,
        key: impl Into<String>,
        value: ZerxValue,
    ) -> Result<(), (ZerxError, ZerxValue)> {
        let key = key.into();
        if self.index.contains_key(key.as_str()) {
            return Err((
                ZerxError::new(
                    ErrorCode::DUPLICATE_KEY,
                    format!("object key {key:?} is already present"),
                )
                .at(vec![key]),
                value,
            ));
        }
        let idx = self.entries.len();
        self.index.insert(key.clone(), idx);
        self.entries.push((key, value));
        Ok(())
    }

    /// Remove the matching entry, keeping the relative order of the rest.
    /// An absent key is a lookup miss, not an error.
    pub fn remove(&mut self, key: &str) -> Option<ZerxValue> {
        let idx = self.index.remove(key)?;
        let (_, value) = self.entries.remove(idx);
        for (offset, (shifted_key, _)) in self.entries[idx..].iter().enumerate() {
            let position = self
                .index
                .get_mut(shifted_key.as_str())
                .expect("live entry must have an index position");
            *position = idx + offset;
        }
        Some(value)
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut ZerxValue> {
        let idx = *self.index.get(key)?;
        Some(&mut self.entries[idx].1)
    }

    pub fn get(&self, key: &str) -> Option<&ZerxValue> {
        let idx = *self.index.get(key)?;
        Some(&self.entries[idx].1)
    }

    /// The value of a key together with its position in insertion order.
    pub(crate) fn get_with_position(&self, key: &str) -> Option<(usize, &ZerxValue)> {
        let idx = *self.index.get(key)?;
        Some((idx, &self.entries[idx].1))
    }

    /// Borrowed key/value pairs in insertion order; the pair's references point
    /// into the map's stored entries, never into temporary copies.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &ZerxValue)> {
        self.entries
            .iter()
            .map(|(key, value)| (key.as_str(), value))
    }

    /// Borrowed keys in insertion order, pointing into stored entries.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(key, _)| key.as_str())
    }

    /// Borrowed values in insertion order, pointing into stored entries.
    pub fn values(&self) -> impl Iterator<Item = &ZerxValue> {
        self.entries.iter().map(|(_, value)| value)
    }

    /// Private positional borrowed access for the deserializer's `MapAccess`.
    /// It avoids copying entries or relying on a contiguous public entry slice.
    pub(crate) fn get_entry(&self, index: usize) -> Option<(&str, &ZerxValue)> {
        self.entries
            .get(index)
            .map(|(key, value)| (key.as_str(), value))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Owned entries, for callers that must tear a value down iteratively.
    pub(crate) fn into_entries(self) -> Vec<(std::string::String, ZerxValue)> {
        let Map { entries, .. } = self;
        entries
    }
}

impl FromIterator<(String, ZerxValue)> for Map {
    fn from_iter<I: IntoIterator<Item = (String, ZerxValue)>>(iter: I) -> Self {
        let mut map = Map::new();
        for (k, v) in iter {
            map.insert(k, v);
        }
        map
    }
}

// ---------------------------------------------------------------------------
// ZerxValue
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub enum ZerxValue {
    Null,
    Bool(bool),
    I64(i64),
    U64(u64),
    I128(i128),
    U128(u128),
    F64(f64),
    String(std::string::String),
    /// First-class buffer variant. The serde-in bridge produces it only from `serialize_bytes`.
    Bytes(Vec<u8>),
    Array(Vec<ZerxValue>),
    Object(Map),
}

/// Test-only payload copy probes. The counters are thread-local so parallel
/// tests cannot contaminate each other's zero-copy measurements.
#[cfg(test)]
pub(crate) mod clone_probe {
    use std::cell::Cell;

    thread_local! {
        static STRING_CLONES: Cell<usize> = const { Cell::new(0) };
        static BYTES_CLONES: Cell<usize> = const { Cell::new(0) };
    }

    pub(crate) fn note_string() {
        let _ = STRING_CLONES.try_with(|c| c.set(c.get() + 1));
    }

    pub(crate) fn note_bytes() {
        let _ = BYTES_CLONES.try_with(|c| c.set(c.get() + 1));
    }

    pub(crate) fn reset() {
        let _ = STRING_CLONES.try_with(|c| c.set(0));
        let _ = BYTES_CLONES.try_with(|c| c.set(0));
    }

    pub(crate) fn counts() -> (usize, usize) {
        let strings = STRING_CLONES.try_with(|c| c.get()).unwrap_or(0);
        let bytes = BYTES_CLONES.try_with(|c| c.get()).unwrap_or(0);
        (strings, bytes)
    }
}

impl Clone for ZerxValue {
    fn clone(&self) -> Self {
        match self {
            ZerxValue::Null => ZerxValue::Null,
            ZerxValue::Bool(v) => ZerxValue::Bool(*v),
            ZerxValue::I64(v) => ZerxValue::I64(*v),
            ZerxValue::U64(v) => ZerxValue::U64(*v),
            ZerxValue::I128(v) => ZerxValue::I128(*v),
            ZerxValue::U128(v) => ZerxValue::U128(*v),
            ZerxValue::F64(v) => ZerxValue::F64(*v),
            ZerxValue::String(s) => {
                #[cfg(test)]
                clone_probe::note_string();
                ZerxValue::String(s.clone())
            }
            ZerxValue::Bytes(b) => {
                #[cfg(test)]
                clone_probe::note_bytes();
                ZerxValue::Bytes(b.clone())
            }
            ZerxValue::Array(items) => ZerxValue::Array(items.clone()),
            ZerxValue::Object(map) => ZerxValue::Object(map.clone()),
        }
    }
}

// ---------------------------------------------------------------------------
// Semantic equality, representation identity and hashing
// ---------------------------------------------------------------------------

// Integer variants compare in one mathematical class; floats form another.
// `(negative, magnitude)` represents every integer variant losslessly, including
// `i128::MIN` and `u128::MAX` (both fit a sign plus a u128 magnitude).
fn integer_parts(value: &ZerxValue) -> Option<(bool, u128)> {
    match value {
        ZerxValue::I64(n) => Some((*n < 0, u128::from(n.unsigned_abs()))),
        ZerxValue::I128(n) => Some((*n < 0, n.unsigned_abs())),
        ZerxValue::U64(n) => Some((false, u128::from(*n))),
        ZerxValue::U128(n) => Some((false, *n)),
        _ => None,
    }
}

fn eq_pairs(mut stack: Vec<(&ZerxValue, &ZerxValue)>) -> bool {
    while let Some((a, b)) = stack.pop() {
        match (a, b) {
            (ZerxValue::Null, ZerxValue::Null) => {}
            (ZerxValue::Bool(x), ZerxValue::Bool(y)) => {
                if x != y {
                    return false;
                }
            }
            (
                ZerxValue::I64(_) | ZerxValue::U64(_) | ZerxValue::I128(_) | ZerxValue::U128(_),
                ZerxValue::I64(_) | ZerxValue::U64(_) | ZerxValue::I128(_) | ZerxValue::U128(_),
            ) => {
                if integer_parts(a) != integer_parts(b) {
                    return false;
                }
            }
            // Ordinary floating equality: signed zeros are equal and NaN is
            // never equal, which is why `ZerxValue` cannot implement `Eq`.
            (ZerxValue::F64(x), ZerxValue::F64(y)) => {
                if x != y {
                    return false;
                }
            }
            (ZerxValue::String(x), ZerxValue::String(y)) => {
                if x != y {
                    return false;
                }
            }
            (ZerxValue::Bytes(x), ZerxValue::Bytes(y)) => {
                if x != y {
                    return false;
                }
            }
            (ZerxValue::Array(x), ZerxValue::Array(y)) => {
                if x.len() != y.len() {
                    return false;
                }
                for (xe, ye) in x.iter().zip(y.iter()) {
                    stack.push((xe, ye));
                }
            }
            (ZerxValue::Object(x), ZerxValue::Object(y)) => {
                if x.len() != y.len() {
                    return false;
                }
                for (key, xv) in x.iter() {
                    match y.get(key) {
                        Some(yv) => stack.push((xv, yv)),
                        None => return false,
                    }
                }
            }
            _ => return false,
        }
    }
    true
}

/// Semantic value equality: kind-strict for null/bool/string/bytes, one
/// exact mathematical class for all integer widths, a separate float class,
/// positional arrays and order-independent objects. Iterative, so externally
/// constructed deep trees cannot overflow the stack before depth checks run.
pub(crate) fn value_eq(a: &ZerxValue, b: &ZerxValue) -> bool {
    eq_pairs(vec![(a, b)])
}

impl PartialEq for Map {
    fn eq(&self, other: &Map) -> bool {
        if self.len() != other.len() {
            return false;
        }
        let mut stack: Vec<(&ZerxValue, &ZerxValue)> = Vec::with_capacity(self.len());
        for (key, value) in self.iter() {
            match other.get(key) {
                Some(other_value) => stack.push((value, other_value)),
                None => return false,
            }
        }
        eq_pairs(stack)
    }
}

impl PartialEq for ZerxValue {
    fn eq(&self, other: &ZerxValue) -> bool {
        value_eq(self, other)
    }
}

fn identity_pairs(mut stack: Vec<(&ZerxValue, &ZerxValue)>) -> bool {
    while let Some((a, b)) = stack.pop() {
        match (a, b) {
            (ZerxValue::Null, ZerxValue::Null) => {}
            (ZerxValue::Bool(x), ZerxValue::Bool(y)) => {
                if x != y {
                    return false;
                }
            }
            (ZerxValue::I64(x), ZerxValue::I64(y)) => {
                if x != y {
                    return false;
                }
            }
            (ZerxValue::U64(x), ZerxValue::U64(y)) => {
                if x != y {
                    return false;
                }
            }
            (ZerxValue::I128(x), ZerxValue::I128(y)) => {
                if x != y {
                    return false;
                }
            }
            (ZerxValue::U128(x), ZerxValue::U128(y)) => {
                if x != y {
                    return false;
                }
            }
            (ZerxValue::F64(x), ZerxValue::F64(y)) => {
                if x.to_bits() != y.to_bits() {
                    return false;
                }
            }
            (ZerxValue::String(x), ZerxValue::String(y)) => {
                if x != y {
                    return false;
                }
            }
            (ZerxValue::Bytes(x), ZerxValue::Bytes(y)) => {
                if x != y {
                    return false;
                }
            }
            (ZerxValue::Array(x), ZerxValue::Array(y)) => {
                if x.len() != y.len() {
                    return false;
                }
                for (xe, ye) in x.iter().zip(y.iter()) {
                    stack.push((xe, ye));
                }
            }
            (ZerxValue::Object(x), ZerxValue::Object(y)) => {
                if x.len() != y.len() {
                    return false;
                }
                for ((xk, xv), (yk, yv)) in x.iter().zip(y.iter()) {
                    if xk != yk {
                        return false;
                    }
                    stack.push((xv, yv));
                }
            }
            _ => return false,
        }
    }
    true
}

impl ZerxValue {
    /// Representation identity: exact variant, exact float bits, and ordered
    /// object entries. Unlike `PartialEq`, same-bit NaNs are identical and
    /// `+0.0` differs from `-0.0`. Iterative, so deep caller trees stay safe.
    pub fn is_identical(&self, other: &ZerxValue) -> bool {
        identity_pairs(vec![(self, other)])
    }
}

// Hashing descends at most `VALUE_HASH_DEPTH` container levels; beyond that a
// container contributes only its tag and length. Equal values therefore always
// hash equally, while full semantic equality resolves any bounded-depth
// collision. The bound keeps hashing safe on arbitrarily deep caller trees.
const VALUE_HASH_DEPTH: usize = 32;

fn hash_map_bounded<H: Hasher>(map: &Map, depth: usize, h: &mut H) {
    7u8.hash(h);
    map.len().hash(h);
    if depth < VALUE_HASH_DEPTH {
        let mut combined = 0u64;
        for (key, value) in map.iter() {
            let mut entry = std::collections::hash_map::DefaultHasher::new();
            key.hash(&mut entry);
            hash_value_bounded(value, depth + 1, &mut entry);
            combined = combined.wrapping_add(entry.finish());
        }
        combined.hash(h);
    }
}

/// Bounded-depth value hashing consistent with `value_eq`: equal integers of
/// every width normalize to one sign/magnitude pair, floating zeros normalize
/// to one bit pattern, integer and float classes use distinct tags, arrays keep
/// order, and object entry hashes combine commutatively. Never recurses without
/// a bound; collisions are always resolved by semantic equality.
pub(crate) fn hash_value_bounded<H: Hasher>(value: &ZerxValue, depth: usize, h: &mut H) {
    match value {
        ZerxValue::Null => 0u8.hash(h),
        ZerxValue::Bool(b) => {
            1u8.hash(h);
            b.hash(h);
        }
        ZerxValue::I64(_) | ZerxValue::U64(_) | ZerxValue::I128(_) | ZerxValue::U128(_) => {
            2u8.hash(h);
            let (negative, magnitude) = integer_parts(value).expect("integer variant");
            negative.hash(h);
            magnitude.hash(h);
        }
        ZerxValue::F64(f) => {
            3u8.hash(h);
            // `-0.0 == 0.0`, so both zeros must hash as one value. NaN hashes its
            // own bits; it never equals another value, so consistency is moot.
            let bits = if *f == 0.0 {
                0.0f64.to_bits()
            } else {
                f.to_bits()
            };
            bits.hash(h);
        }
        ZerxValue::String(s) => {
            4u8.hash(h);
            s.hash(h);
        }
        ZerxValue::Bytes(b) => {
            5u8.hash(h);
            b.hash(h);
        }
        ZerxValue::Array(a) => {
            6u8.hash(h);
            a.len().hash(h);
            if depth < VALUE_HASH_DEPTH {
                for item in a {
                    hash_value_bounded(item, depth + 1, h);
                }
            }
        }
        ZerxValue::Object(map) => hash_map_bounded(map, depth, h),
    }
}

impl Hash for Map {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_map_bounded(self, 0, state);
    }
}

impl Hash for ZerxValue {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_value_bounded(self, 0, state);
    }
}

// ---------------------------------------------------------------------------
// Accessors
// ---------------------------------------------------------------------------

impl ZerxValue {
    pub fn is_null(&self) -> bool {
        matches!(self, ZerxValue::Null)
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            ZerxValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            ZerxValue::I64(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            ZerxValue::U64(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_i128(&self) -> Option<i128> {
        match self {
            ZerxValue::I128(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_u128(&self) -> Option<u128> {
        match self {
            ZerxValue::U128(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            ZerxValue::F64(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            ZerxValue::String(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            ZerxValue::Bytes(b) => Some(b.as_slice()),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[ZerxValue]> {
        match self {
            ZerxValue::Array(a) => Some(a.as_slice()),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&Map> {
        match self {
            ZerxValue::Object(m) => Some(m),
            _ => None,
        }
    }

    /// Object key lookup. Returns `None` for non-objects.
    pub fn get(&self, key: &str) -> Option<&ZerxValue> {
        self.as_object()?.get(key)
    }

    /// Array index lookup. Returns `None` for non-arrays or out-of-range.
    pub fn get_index(&self, index: usize) -> Option<&ZerxValue> {
        self.as_array()?.get(index)
    }

    /// Resolve an RFC 6901 JSON Pointer against this value. The empty pointer
    /// addresses the root. The pointer is parsed in full before any navigation,
    /// so malformed syntax fails without inspecting the tree.
    pub fn pointer(&self, path: &str) -> Result<&ZerxValue, ZerxError> {
        let segments = parse_pointer(path)?;
        walk_pointer(self, &segments)
    }

    /// Resolve an RFC 6901 JSON Pointer to a mutable position. Navigation never
    /// mutates; a failing pointer leaves the tree exactly as it was.
    pub fn pointer_mut(&mut self, path: &str) -> Result<&mut ZerxValue, ZerxError> {
        let segments = parse_pointer(path)?;
        walk_pointer_mut(self, &segments)
    }
}

impl ErrorCode {
    pub const INVALID_POINTER: ErrorCode = ErrorCode::new("invalid_pointer");
    pub const INDEX_OUT_OF_RANGE: ErrorCode = ErrorCode::new("index_out_of_range");
    pub const MISSING_PARENT: ErrorCode = ErrorCode::new("missing_parent");
}

/// RFC 6901 JSON Pointer parser shared by value access. Errors use the
/// value-pointer code catalogue, separate from schema navigation paths.
pub(crate) fn parse_pointer(path: &str) -> Result<Vec<String>, ZerxError> {
    if path.is_empty() {
        return Ok(vec![]);
    }
    if !path.starts_with('/') {
        return Err(ZerxError::new(
            ErrorCode::INVALID_POINTER,
            format!("JSON Pointer must be empty or start with '/'; got {path:?}"),
        ));
    }
    let mut segments = Vec::new();
    for seg in path[1..].split('/') {
        let mut chars = seg.chars();
        while let Some(c) = chars.next() {
            if c == '~' && !matches!(chars.next(), Some('0') | Some('1')) {
                return Err(ZerxError::new(
                    ErrorCode::INVALID_POINTER,
                    format!("JSON Pointer segment has an invalid '~' escape; got {seg:?}"),
                ));
            }
        }
        segments.push(seg.replace("~1", "/").replace("~0", "~"));
    }
    Ok(segments)
}

pub(crate) fn parse_index(seg: &str, consumed: &[String]) -> Result<usize, ZerxError> {
    if seg.is_empty()
        || !seg.bytes().all(|b| b.is_ascii_digit())
        || (seg.len() > 1 && seg.starts_with('0'))
    {
        return Err(ZerxError::new(
            ErrorCode::INVALID_POINTER,
            format!("array/tuple index must be a non-negative decimal integer; got {seg:?}"),
        )
        .at(consumed.to_vec()));
    }
    seg.parse::<usize>().map_err(|_| {
        ZerxError::new(
            ErrorCode::INVALID_POINTER,
            format!("array/tuple index is out of representable range: {seg:?}"),
        )
        .at(consumed.to_vec())
    })
}

// Path of a failed navigation step: every segment already consumed plus the
// failing one.
fn error_path_at(consumed: &[std::string::String], seg: &str) -> Vec<std::string::String> {
    let mut path = consumed.to_vec();
    path.push(seg.to_owned());
    path
}

// Iterative pointer navigation. Iteration (rather than recursion) keeps
// caller-built deep values from adding stack risk; read and mutable access
// need no rebuild pass. Errors carry the failing path and value descriptor.
fn walk_pointer<'a>(
    root: &'a ZerxValue,
    segments: &[std::string::String],
) -> Result<&'a ZerxValue, ZerxError> {
    let mut current = root;
    let mut consumed: Vec<std::string::String> = Vec::with_capacity(segments.len());
    for seg in segments {
        current = match current {
            // Numeric-looking keys on objects stay literal: only arrays parse
            // their segment as an index.
            ZerxValue::Object(map) => match map.get(seg) {
                Some(child) => child,
                None => {
                    return Err(ZerxError::new(
                        ErrorCode::MISSING_PARENT,
                        format!("object key {seg:?} is absent from the instance"),
                    )
                    .at(error_path_at(&consumed, seg))
                    .expected("existing parent key")
                    .received(seg.clone()))
                }
            },
            ZerxValue::Array(items) => {
                let idx = parse_index(seg, &consumed)?;
                if idx >= items.len() {
                    return Err(ZerxError::new(
                        ErrorCode::INDEX_OUT_OF_RANGE,
                        format!("array index {idx} is out of range (length {})", items.len()),
                    )
                    .at(error_path_at(&consumed, seg)));
                }
                &items[idx]
            }
            // Closed match — no `_` arm so a future ZerxValue variant is a compile error here.
            ZerxValue::Null
            | ZerxValue::Bool(_)
            | ZerxValue::I64(_)
            | ZerxValue::U64(_)
            | ZerxValue::I128(_)
            | ZerxValue::U128(_)
            | ZerxValue::F64(_)
            | ZerxValue::String(_)
            | ZerxValue::Bytes(_) => {
                return Err(ZerxError::new(
                    ErrorCode::INVALID_PATH,
                    "cannot descend into a non-container value",
                )
                .at(error_path_at(&consumed, seg)))
            }
        };
        consumed.push(seg.clone());
    }
    Ok(current)
}

fn walk_pointer_mut<'a>(
    root: &'a mut ZerxValue,
    segments: &[std::string::String],
) -> Result<&'a mut ZerxValue, ZerxError> {
    let mut current = root;
    let mut consumed: Vec<std::string::String> = Vec::with_capacity(segments.len());
    for seg in segments {
        current = match current {
            ZerxValue::Object(map) => match map.get_mut(seg) {
                Some(child) => child,
                None => {
                    return Err(ZerxError::new(
                        ErrorCode::MISSING_PARENT,
                        format!("object key {seg:?} is absent from the instance"),
                    )
                    .at(error_path_at(&consumed, seg))
                    .expected("existing parent key")
                    .received(seg.clone()))
                }
            },
            ZerxValue::Array(items) => {
                let idx = parse_index(seg, &consumed)?;
                if idx >= items.len() {
                    return Err(ZerxError::new(
                        ErrorCode::INDEX_OUT_OF_RANGE,
                        format!("array index {idx} is out of range (length {})", items.len()),
                    )
                    .at(error_path_at(&consumed, seg)));
                }
                &mut items[idx]
            }
            // Closed match — no `_` arm so a future ZerxValue variant is a compile error here.
            ZerxValue::Null
            | ZerxValue::Bool(_)
            | ZerxValue::I64(_)
            | ZerxValue::U64(_)
            | ZerxValue::I128(_)
            | ZerxValue::U128(_)
            | ZerxValue::F64(_)
            | ZerxValue::String(_)
            | ZerxValue::Bytes(_) => {
                return Err(ZerxError::new(
                    ErrorCode::INVALID_PATH,
                    "cannot descend into a non-container value",
                )
                .at(error_path_at(&consumed, seg)))
            }
        };
        consumed.push(seg.clone());
    }
    Ok(current)
}

// ---------------------------------------------------------------------------
// From impls (ergonomic construction; no From<Vec<u8>>, so bytes are never ambiguous with a number array)
// ---------------------------------------------------------------------------

impl From<bool> for ZerxValue {
    fn from(v: bool) -> Self {
        ZerxValue::Bool(v)
    }
}
impl From<i64> for ZerxValue {
    fn from(v: i64) -> Self {
        ZerxValue::I64(v)
    }
}
impl From<u64> for ZerxValue {
    fn from(v: u64) -> Self {
        ZerxValue::U64(v)
    }
}
impl From<i128> for ZerxValue {
    fn from(v: i128) -> Self {
        ZerxValue::I128(v)
    }
}
impl From<u128> for ZerxValue {
    fn from(v: u128) -> Self {
        ZerxValue::U128(v)
    }
}
impl From<f64> for ZerxValue {
    fn from(v: f64) -> Self {
        ZerxValue::F64(v)
    }
}
impl From<std::string::String> for ZerxValue {
    fn from(v: std::string::String) -> Self {
        ZerxValue::String(v)
    }
}
impl From<&str> for ZerxValue {
    fn from(v: &str) -> Self {
        ZerxValue::String(v.to_owned())
    }
}

// ---------------------------------------------------------------------------
// Iterative depth measurement and disposal
// ---------------------------------------------------------------------------

/// Number of nested containers in `value`; scalars add no level. Iterative so
/// it stays safe on values deeper than the stack could recurse.
pub(crate) fn value_depth(value: &ZerxValue) -> usize {
    let mut max = 0;
    let mut stack: Vec<(&ZerxValue, usize)> = vec![(value, 0)];
    while let Some((v, depth)) = stack.pop() {
        match v {
            ZerxValue::Array(items) => {
                let child = depth + 1;
                max = max.max(child);
                for item in items {
                    stack.push((item, child));
                }
            }
            ZerxValue::Object(map) => {
                let child = depth + 1;
                max = max.max(child);
                for (_, entry) in map.iter() {
                    stack.push((entry, child));
                }
            }
            _ => {}
        }
    }
    max
}

/// Tear a value down without recursing per nesting level. Each popped node is
/// shallow once its children are moved onto the stack; `ZerxValue` has no
/// `Drop`, so that move is a plain field move.
pub(crate) fn dispose(value: ZerxValue) {
    let mut stack = vec![value];
    while let Some(v) = stack.pop() {
        match v {
            ZerxValue::Array(items) => stack.extend(items),
            ZerxValue::Object(map) => {
                for (_, entry) in map.into_entries() {
                    stack.push(entry);
                }
            }
            _ => {}
        }
    }
}

// ---------------------------------------------------------------------------
// Serialize for ZerxValue (serde out)
// ---------------------------------------------------------------------------

impl Serialize for ZerxValue {
    fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        match self {
            ZerxValue::Null => ser.serialize_unit(),
            ZerxValue::Bool(b) => ser.serialize_bool(*b),
            ZerxValue::I64(n) => ser.serialize_i64(*n),
            ZerxValue::U64(n) => ser.serialize_u64(*n),
            ZerxValue::I128(n) => ser.serialize_i128(*n),
            ZerxValue::U128(n) => ser.serialize_u128(*n),
            ZerxValue::F64(n) => ser.serialize_f64(*n),
            ZerxValue::String(s) => ser.serialize_str(s),
            // Preserves bytes on byte-aware formats; degrades to number array on JSON.
            ZerxValue::Bytes(b) => ser.serialize_bytes(b),
            ZerxValue::Array(arr) => {
                let mut seq = ser.serialize_seq(Some(arr.len()))?;
                for item in arr {
                    seq.serialize_element(item)?;
                }
                seq.end()
            }
            ZerxValue::Object(map) => {
                let mut m = ser.serialize_map(Some(map.len()))?;
                for (k, v) in map.iter() {
                    m.serialize_entry(k, v)?;
                }
                m.end()
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Serde-in bridge: ZerxValue::from_serialize
// ---------------------------------------------------------------------------

impl ZerxValue {
    pub fn from_serialize<T: serde::Serialize + ?Sized>(value: &T) -> Result<ZerxValue, ZerxError> {
        value.serialize(ValueSerializer::root())
    }
}

// --- map key serializer (mirrors serde_json MapKeySerializer) ---

#[derive(Clone, Copy)]
struct MapKeySerializer {
    frame: usize,
}

impl MapKeySerializer {
    /// Re-enter for a nested (newtype) key, charging one serializer frame.
    fn nested(self) -> Result<Self, ZerxError> {
        let frame = self.frame + 1;
        if frame > MAX_SERIALIZER_FRAMES {
            return Err(input_depth_error());
        }
        Ok(MapKeySerializer { frame })
    }
}

impl Serializer for MapKeySerializer {
    type Ok = std::string::String;
    type Error = ZerxError;

    type SerializeSeq = serde::ser::Impossible<std::string::String, ZerxError>;
    type SerializeTuple = serde::ser::Impossible<std::string::String, ZerxError>;
    type SerializeTupleStruct = serde::ser::Impossible<std::string::String, ZerxError>;
    type SerializeTupleVariant = serde::ser::Impossible<std::string::String, ZerxError>;
    type SerializeMap = serde::ser::Impossible<std::string::String, ZerxError>;
    type SerializeStruct = serde::ser::Impossible<std::string::String, ZerxError>;
    type SerializeStructVariant = serde::ser::Impossible<std::string::String, ZerxError>;

    fn serialize_str(self, v: &str) -> Result<std::string::String, ZerxError> {
        Ok(v.to_owned())
    }
    fn serialize_bool(self, v: bool) -> Result<std::string::String, ZerxError> {
        Ok(v.to_string())
    }
    fn serialize_i8(self, v: i8) -> Result<std::string::String, ZerxError> {
        Ok(v.to_string())
    }
    fn serialize_i16(self, v: i16) -> Result<std::string::String, ZerxError> {
        Ok(v.to_string())
    }
    fn serialize_i32(self, v: i32) -> Result<std::string::String, ZerxError> {
        Ok(v.to_string())
    }
    fn serialize_i64(self, v: i64) -> Result<std::string::String, ZerxError> {
        Ok(v.to_string())
    }
    fn serialize_i128(self, v: i128) -> Result<std::string::String, ZerxError> {
        Ok(v.to_string())
    }
    fn serialize_u8(self, v: u8) -> Result<std::string::String, ZerxError> {
        Ok(v.to_string())
    }
    fn serialize_u16(self, v: u16) -> Result<std::string::String, ZerxError> {
        Ok(v.to_string())
    }
    fn serialize_u32(self, v: u32) -> Result<std::string::String, ZerxError> {
        Ok(v.to_string())
    }
    fn serialize_u64(self, v: u64) -> Result<std::string::String, ZerxError> {
        Ok(v.to_string())
    }
    fn serialize_u128(self, v: u128) -> Result<std::string::String, ZerxError> {
        Ok(v.to_string())
    }
    fn serialize_f32(self, v: f32) -> Result<std::string::String, ZerxError> {
        Ok(v.to_string())
    }
    fn serialize_f64(self, v: f64) -> Result<std::string::String, ZerxError> {
        Ok(v.to_string())
    }
    fn serialize_char(self, v: char) -> Result<std::string::String, ZerxError> {
        Ok(v.to_string())
    }
    fn serialize_unit(self) -> Result<std::string::String, ZerxError> {
        Err(serde::ser::Error::custom("unit cannot be a map key"))
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<std::string::String, ZerxError> {
        Err(serde::ser::Error::custom("unit struct cannot be a map key"))
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<std::string::String, ZerxError> {
        Ok(variant.to_owned())
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<std::string::String, ZerxError> {
        value.serialize(self.nested()?)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _variant_index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<std::string::String, ZerxError> {
        Err(serde::ser::Error::custom(
            "newtype variant cannot be a map key",
        ))
    }
    fn serialize_none(self) -> Result<std::string::String, ZerxError> {
        Err(serde::ser::Error::custom("None cannot be a map key"))
    }
    fn serialize_some<T: Serialize + ?Sized>(
        self,
        _value: &T,
    ) -> Result<std::string::String, ZerxError> {
        Err(serde::ser::Error::custom("Some cannot be a map key"))
    }
    fn serialize_bytes(self, _v: &[u8]) -> Result<std::string::String, ZerxError> {
        Err(serde::ser::Error::custom("bytes cannot be a map key"))
    }
    fn serialize_seq(self, _len: Option<usize>) -> Result<Self::SerializeSeq, ZerxError> {
        Err(serde::ser::Error::custom("sequence cannot be a map key"))
    }
    fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple, ZerxError> {
        Err(serde::ser::Error::custom("tuple cannot be a map key"))
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleStruct, ZerxError> {
        Err(serde::ser::Error::custom(
            "tuple struct cannot be a map key",
        ))
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant, ZerxError> {
        Err(serde::ser::Error::custom(
            "tuple variant cannot be a map key",
        ))
    }
    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap, ZerxError> {
        Err(serde::ser::Error::custom("map cannot be a map key"))
    }
    fn serialize_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStruct, ZerxError> {
        Err(serde::ser::Error::custom("struct cannot be a map key"))
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant, ZerxError> {
        Err(serde::ser::Error::custom(
            "struct variant cannot be a map key",
        ))
    }
}

// --- main Serializer ---

#[derive(Clone)]
struct ValueSerializer {
    /// Container levels already open on the path to this value.
    depth: usize,
    /// Nested serializer calls of any kind on this path, including wrappers.
    frame: usize,
    /// Maximum serializer depth inside a deferred ordinary-struct candidate.
    max_depth: Option<Rc<Cell<usize>>>,
}

impl ValueSerializer {
    fn root() -> Self {
        ValueSerializer {
            depth: 0,
            frame: 0,
            max_depth: None,
        }
    }

    /// Open one container level and produce the template serializer for its
    /// children. Struct and tuple variants count as one level even though they
    /// emit two containers, so their inner children keep this depth.
    fn open_container(self) -> Result<Self, ZerxError> {
        let depth = self.depth + 1;
        if depth > MAX_PARSE_DEPTH {
            return Err(input_depth_error());
        }
        let frame = self.frame + 1;
        if frame > MAX_SERIALIZER_FRAMES {
            return Err(input_depth_error());
        }
        if let Some(max) = &self.max_depth {
            max.set(max.get().max(depth));
        }
        Ok(ValueSerializer {
            depth,
            frame,
            max_depth: self.max_depth,
        })
    }

    /// Re-enter for a transparent wrapper: same value level, one more frame.
    fn nested(self) -> Result<Self, ZerxError> {
        let frame = self.frame + 1;
        if frame > MAX_SERIALIZER_FRAMES {
            return Err(input_depth_error());
        }
        Ok(ValueSerializer {
            depth: self.depth,
            frame,
            max_depth: self.max_depth,
        })
    }
}

impl Serializer for ValueSerializer {
    type Ok = ZerxValue;
    type Error = ZerxError;

    type SerializeSeq = SeqBuilder;
    type SerializeTuple = SeqBuilder;
    type SerializeTupleStruct = SeqBuilder;
    type SerializeTupleVariant = TupleVariantBuilder;
    type SerializeMap = MapBuilder;
    type SerializeStruct = StructBuilder;
    type SerializeStructVariant = StructVariantBuilder;

    fn serialize_bool(self, v: bool) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::Bool(v))
    }
    fn serialize_i8(self, v: i8) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::I64(v as i64))
    }
    fn serialize_i16(self, v: i16) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::I64(v as i64))
    }
    fn serialize_i32(self, v: i32) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::I64(v as i64))
    }
    fn serialize_i64(self, v: i64) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::I64(v))
    }
    fn serialize_i128(self, v: i128) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::I128(v))
    }
    fn serialize_u8(self, v: u8) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::U64(v as u64))
    }
    fn serialize_u16(self, v: u16) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::U64(v as u64))
    }
    fn serialize_u32(self, v: u32) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::U64(v as u64))
    }
    fn serialize_u64(self, v: u64) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::U64(v))
    }
    fn serialize_u128(self, v: u128) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::U128(v))
    }
    fn serialize_f32(self, v: f32) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::F64(v as f64))
    }
    fn serialize_f64(self, v: f64) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::F64(v))
    }
    fn serialize_char(self, v: char) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::String(v.to_string()))
    }
    fn serialize_str(self, v: &str) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::String(v.to_owned()))
    }
    // Native serialize_bytes → first-class Bytes variant.
    fn serialize_bytes(self, v: &[u8]) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::Bytes(v.to_vec()))
    }
    fn serialize_unit(self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::Null)
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::Null)
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
    ) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::String(variant.to_owned()))
    }
    fn serialize_none(self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::Null)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<ZerxValue, ZerxError> {
        value.serialize(self.nested()?)
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<ZerxValue, ZerxError> {
        value.serialize(self.nested()?)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<ZerxValue, ZerxError> {
        let inner = value.serialize(self.open_container()?)?;
        let mut map = Map::new();
        map.insert(variant, inner);
        Ok(ZerxValue::Object(map))
    }
    fn serialize_seq(self, _len: Option<usize>) -> Result<Self::SerializeSeq, ZerxError> {
        Ok(SeqBuilder {
            items: Vec::new(),
            field: self.open_container()?,
        })
    }
    fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple, ZerxError> {
        Ok(SeqBuilder {
            items: Vec::new(),
            field: self.open_container()?,
        })
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleStruct, ZerxError> {
        Ok(SeqBuilder {
            items: Vec::new(),
            field: self.open_container()?,
        })
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant, ZerxError> {
        Ok(TupleVariantBuilder {
            variant: variant.to_owned(),
            items: Vec::new(),
            field: self.open_container()?,
        })
    }
    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap, ZerxError> {
        Ok(MapBuilder {
            map: Map::new(),
            next_key: None,
            field: self.open_container()?,
        })
    }
    fn serialize_struct(
        self,
        name: &'static str,
        len: usize,
    ) -> Result<Self::SerializeStruct, ZerxError> {
        if name == RESERVED_NUMBER_STRUCT && len == 1 {
            // A confirmed reserved-number wrapper is a scalar value, so it
            // charges a serializer frame but no container level. The late
            // fallback in `CandidateStruct::end` restores the container charge
            // when the emitted shape turns out to be an ordinary struct.
            let mut field = self.clone().nested()?;
            field.max_depth = Some(Rc::new(Cell::new(self.depth)));
            return Ok(StructBuilder::Candidate(CandidateStruct {
                parent_depth: self.depth,
                map: Map::new(),
                field,
                parent_max_depth: self.max_depth,
                emitted: 0,
                first_key_matches: false,
                first_payload_direct_str: false,
            }));
        }
        Ok(StructBuilder::Ordinary(MapBuilder {
            map: Map::new(),
            next_key: None,
            field: self.open_container()?,
        }))
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _variant_index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant, ZerxError> {
        Ok(StructVariantBuilder {
            variant: variant.to_owned(),
            map: Map::new(),
            field: self.open_container()?,
        })
    }
}

// --- sequence helper ---

struct SeqBuilder {
    items: Vec<ZerxValue>,
    field: ValueSerializer,
}

impl SerializeSeq for SeqBuilder {
    type Ok = ZerxValue;
    type Error = ZerxError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), ZerxError> {
        self.items.push(value.serialize(self.field.clone())?);
        Ok(())
    }
    fn end(self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::Array(self.items))
    }
}

impl SerializeTuple for SeqBuilder {
    type Ok = ZerxValue;
    type Error = ZerxError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), ZerxError> {
        self.items.push(value.serialize(self.field.clone())?);
        Ok(())
    }
    fn end(self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::Array(self.items))
    }
}

impl SerializeTupleStruct for SeqBuilder {
    type Ok = ZerxValue;
    type Error = ZerxError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), ZerxError> {
        self.items.push(value.serialize(self.field.clone())?);
        Ok(())
    }
    fn end(self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::Array(self.items))
    }
}

// --- tuple variant helper ---

struct TupleVariantBuilder {
    variant: std::string::String,
    items: Vec<ZerxValue>,
    field: ValueSerializer,
}

impl SerializeTupleVariant for TupleVariantBuilder {
    type Ok = ZerxValue;
    type Error = ZerxError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), ZerxError> {
        self.items.push(value.serialize(self.field.clone())?);
        Ok(())
    }
    fn end(self) -> Result<ZerxValue, ZerxError> {
        let mut map = Map::new();
        map.insert(self.variant, ZerxValue::Array(self.items));
        Ok(ZerxValue::Object(map))
    }
}

// --- map/struct helper ---

struct MapBuilder {
    map: Map,
    next_key: Option<std::string::String>,
    field: ValueSerializer,
}

impl SerializeMap for MapBuilder {
    type Ok = ZerxValue;
    type Error = ZerxError;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), ZerxError> {
        self.next_key = Some(key.serialize(MapKeySerializer {
            frame: self.field.frame,
        })?);
        Ok(())
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), ZerxError> {
        let key = self
            .next_key
            .take()
            .ok_or_else(|| serde::ser::Error::custom("map value without preceding key"))?;
        self.map.insert(key, value.serialize(self.field.clone())?);
        Ok(())
    }
    fn end(self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::Object(self.map))
    }
}

impl SerializeStruct for MapBuilder {
    type Ok = ZerxValue;
    type Error = ZerxError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), ZerxError> {
        self.map.insert(key, value.serialize(self.field.clone())?);
        Ok(())
    }
    fn end(self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::Object(self.map))
    }
}

// --- struct builder with reserved serde_json number protocol recognition ---

const RESERVED_NUMBER_STRUCT: &str = "$serde_json::private::Number";

struct CandidateStruct {
    /// Container depth before the struct itself; the late ordinary fallback
    /// adds the struct's own container charge here.
    parent_depth: usize,
    map: Map,
    field: ValueSerializer,
    emitted: usize,
    first_key_matches: bool,
    first_payload_direct_str: bool,
    parent_max_depth: Option<Rc<Cell<usize>>>,
}

enum StructBuilder {
    Ordinary(MapBuilder),
    Candidate(CandidateStruct),
}

impl SerializeStruct for StructBuilder {
    type Ok = ZerxValue;
    type Error = ZerxError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), ZerxError> {
        match self {
            StructBuilder::Ordinary(builder) => {
                SerializeStruct::serialize_field(builder, key, value)
            }
            StructBuilder::Candidate(candidate) => {
                // Probe the single candidate field in one pass: the ordinary
                // fallback reuses exactly this value, errors included.
                let probing = value.serialize(ProbeSerializer {
                    inner: candidate.field.clone(),
                })?;
                if candidate.emitted == 0 {
                    candidate.first_key_matches = key == RESERVED_NUMBER_STRUCT;
                    candidate.first_payload_direct_str = probing.direct_str;
                }
                candidate.map.insert(key, probing.value);
                candidate.emitted += 1;
                Ok(())
            }
        }
    }

    fn end(self) -> Result<ZerxValue, ZerxError> {
        match self {
            StructBuilder::Ordinary(builder) => SerializeStruct::end(builder),
            StructBuilder::Candidate(candidate) => candidate.end(),
        }
    }
}

impl CandidateStruct {
    fn end(self) -> Result<ZerxValue, ZerxError> {
        if self.emitted == 1 && self.first_key_matches {
            if !self.first_payload_direct_str {
                return Err(crate::numeric::reserved_number_non_string_error());
            }
            let mut entries = self.map.into_entries();
            let (key, value) = entries
                .pop()
                .expect("candidate emitted one field and stored it");
            debug_assert_eq!(key, RESERVED_NUMBER_STRUCT);
            let ZerxValue::String(lexeme) = value else {
                return Err(crate::numeric::reserved_number_non_string_error());
            };
            return crate::numeric::reserved_number_from_lexeme(&lexeme);
        }
        // Any other emitted shape is an ordinary struct: charge its container
        // and verify every emitted field value, including one later overwritten
        // by a duplicate key, against the normal depth bound.
        // Enum variants charge one serializer level even when they emit two
        // containers. Nested fallbacks propagate their deferred charges here.
        let depth = self.field.max_depth.as_ref().unwrap().get() + 1;
        debug_assert!(depth > self.parent_depth);
        if depth > MAX_PARSE_DEPTH {
            return Err(input_depth_error());
        }
        if let Some(max) = self.parent_max_depth {
            max.set(max.get().max(depth));
        }
        Ok(ZerxValue::Object(self.map))
    }
}

// --- direct-serialize_str probe for a candidate struct field ---

struct ProbingValue {
    value: ZerxValue,
    direct_str: bool,
}

impl ProbingValue {
    fn indirect(value: ZerxValue) -> Self {
        ProbingValue {
            value,
            direct_str: false,
        }
    }
}

#[derive(Clone)]
struct ProbeSerializer {
    inner: ValueSerializer,
}

struct SeqProbe {
    inner: SeqBuilder,
}

impl SerializeSeq for SeqProbe {
    type Ok = ProbingValue;
    type Error = ZerxError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), ZerxError> {
        SerializeSeq::serialize_element(&mut self.inner, value)
    }
    fn end(self) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(SerializeSeq::end(self.inner)?))
    }
}

impl SerializeTuple for SeqProbe {
    type Ok = ProbingValue;
    type Error = ZerxError;

    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), ZerxError> {
        SerializeTuple::serialize_element(&mut self.inner, value)
    }
    fn end(self) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(SerializeTuple::end(self.inner)?))
    }
}

impl SerializeTupleStruct for SeqProbe {
    type Ok = ProbingValue;
    type Error = ZerxError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), ZerxError> {
        SerializeTupleStruct::serialize_field(&mut self.inner, value)
    }
    fn end(self) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(SerializeTupleStruct::end(
            self.inner,
        )?))
    }
}

struct TupleVariantProbe {
    inner: TupleVariantBuilder,
}

impl SerializeTupleVariant for TupleVariantProbe {
    type Ok = ProbingValue;
    type Error = ZerxError;

    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), ZerxError> {
        self.inner.serialize_field(value)
    }
    fn end(self) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.end()?))
    }
}

struct MapProbe {
    inner: MapBuilder,
}

impl SerializeMap for MapProbe {
    type Ok = ProbingValue;
    type Error = ZerxError;

    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result<(), ZerxError> {
        self.inner.serialize_key(key)
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<(), ZerxError> {
        self.inner.serialize_value(value)
    }
    fn end(self) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(SerializeMap::end(self.inner)?))
    }
}

struct StructProbe {
    inner: StructBuilder,
}

impl SerializeStruct for StructProbe {
    type Ok = ProbingValue;
    type Error = ZerxError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), ZerxError> {
        SerializeStruct::serialize_field(&mut self.inner, key, value)
    }
    fn end(self) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(SerializeStruct::end(self.inner)?))
    }
}

struct StructVariantProbe {
    inner: StructVariantBuilder,
}

impl SerializeStructVariant for StructVariantProbe {
    type Ok = ProbingValue;
    type Error = ZerxError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), ZerxError> {
        self.inner.serialize_field(key, value)
    }
    fn end(self) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.end()?))
    }
}

impl Serializer for ProbeSerializer {
    type Ok = ProbingValue;
    type Error = ZerxError;

    type SerializeSeq = SeqProbe;
    type SerializeTuple = SeqProbe;
    type SerializeTupleStruct = SeqProbe;
    type SerializeTupleVariant = TupleVariantProbe;
    type SerializeMap = MapProbe;
    type SerializeStruct = StructProbe;
    type SerializeStructVariant = StructVariantProbe;

    fn serialize_bool(self, v: bool) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_bool(v)?))
    }
    fn serialize_i8(self, v: i8) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_i8(v)?))
    }
    fn serialize_i16(self, v: i16) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_i16(v)?))
    }
    fn serialize_i32(self, v: i32) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_i32(v)?))
    }
    fn serialize_i64(self, v: i64) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_i64(v)?))
    }
    fn serialize_i128(self, v: i128) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_i128(v)?))
    }
    fn serialize_u8(self, v: u8) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_u8(v)?))
    }
    fn serialize_u16(self, v: u16) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_u16(v)?))
    }
    fn serialize_u32(self, v: u32) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_u32(v)?))
    }
    fn serialize_u64(self, v: u64) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_u64(v)?))
    }
    fn serialize_u128(self, v: u128) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_u128(v)?))
    }
    fn serialize_f32(self, v: f32) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_f32(v)?))
    }
    fn serialize_f64(self, v: f64) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_f64(v)?))
    }
    fn serialize_char(self, v: char) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_char(v)?))
    }
    fn serialize_str(self, v: &str) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue {
            value: self.inner.serialize_str(v)?,
            direct_str: true,
        })
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_bytes(v)?))
    }
    fn serialize_none(self) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_none()?))
    }
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_some(value)?))
    }
    fn serialize_unit(self) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_unit()?))
    }
    fn serialize_unit_struct(self, name: &'static str) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(
            self.inner.serialize_unit_struct(name)?,
        ))
    }
    fn serialize_unit_variant(
        self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
    ) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(self.inner.serialize_unit_variant(
            name,
            variant_index,
            variant,
        )?))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        value: &T,
    ) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(
            self.inner.serialize_newtype_struct(name, value)?,
        ))
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<ProbingValue, ZerxError> {
        Ok(ProbingValue::indirect(
            self.inner
                .serialize_newtype_variant(name, variant_index, variant, value)?,
        ))
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<SeqProbe, ZerxError> {
        Ok(SeqProbe {
            inner: self.inner.serialize_seq(len)?,
        })
    }
    fn serialize_tuple(self, len: usize) -> Result<SeqProbe, ZerxError> {
        Ok(SeqProbe {
            inner: self.inner.serialize_tuple(len)?,
        })
    }
    fn serialize_tuple_struct(self, name: &'static str, len: usize) -> Result<SeqProbe, ZerxError> {
        Ok(SeqProbe {
            inner: self.inner.serialize_tuple_struct(name, len)?,
        })
    }
    fn serialize_tuple_variant(
        self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<TupleVariantProbe, ZerxError> {
        Ok(TupleVariantProbe {
            inner: self
                .inner
                .serialize_tuple_variant(name, variant_index, variant, len)?,
        })
    }
    fn serialize_map(self, len: Option<usize>) -> Result<MapProbe, ZerxError> {
        Ok(MapProbe {
            inner: self.inner.serialize_map(len)?,
        })
    }
    fn serialize_struct(self, name: &'static str, len: usize) -> Result<StructProbe, ZerxError> {
        Ok(StructProbe {
            inner: self.inner.serialize_struct(name, len)?,
        })
    }
    fn serialize_struct_variant(
        self,
        name: &'static str,
        variant_index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<StructVariantProbe, ZerxError> {
        Ok(StructVariantProbe {
            inner: self
                .inner
                .serialize_struct_variant(name, variant_index, variant, len)?,
        })
    }
}

// --- struct variant helper ---

struct StructVariantBuilder {
    variant: std::string::String,
    map: Map,
    field: ValueSerializer,
}

impl SerializeStructVariant for StructVariantBuilder {
    type Ok = ZerxValue;
    type Error = ZerxError;

    fn serialize_field<T: Serialize + ?Sized>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<(), ZerxError> {
        self.map.insert(key, value.serialize(self.field.clone())?);
        Ok(())
    }
    fn end(self) -> Result<ZerxValue, ZerxError> {
        let mut outer = Map::new();
        outer.insert(self.variant, ZerxValue::Object(self.map));
        Ok(ZerxValue::Object(outer))
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Serialize;

    // Test-only blob type whose Serialize calls serialize_bytes (no serde_bytes dep).
    struct Blob(Vec<u8>);
    impl Serialize for Blob {
        fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
            ser.serialize_bytes(&self.0)
        }
    }

    // Test-only type whose Serialize always returns a custom error.
    struct Bad;
    impl Serialize for Bad {
        fn serialize<S: Serializer>(&self, _ser: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("boom"))
        }
    }

    #[derive(Serialize)]
    struct S {
        a: i64,
        b: i64,
        c: i64,
    }

    #[derive(Serialize)]
    enum E {
        Unit,
        Newtype(i64),
    }

    // 1. Scalars in
    #[test]
    fn scalars_in() {
        assert!(
            ZerxValue::from_serialize(&true)
                .unwrap()
                .is_identical(&ZerxValue::Bool(true)),
            "expected identical representation"
        );
        assert!(
            ZerxValue::from_serialize(&7i32)
                .unwrap()
                .is_identical(&ZerxValue::I64(7)),
            "expected identical representation"
        );
        assert!(
            ZerxValue::from_serialize(&7u8)
                .unwrap()
                .is_identical(&ZerxValue::U64(7)),
            "expected identical representation"
        );
        assert!(
            ZerxValue::from_serialize(&2.5f64)
                .unwrap()
                .is_identical(&ZerxValue::F64(2.5)),
            "expected identical representation"
        );
        assert!(
            ZerxValue::from_serialize(&'x')
                .unwrap()
                .is_identical(&ZerxValue::String("x".into())),
            "expected identical representation"
        );
        assert!(
            ZerxValue::from_serialize("hi")
                .unwrap()
                .is_identical(&ZerxValue::String("hi".into())),
            "expected identical representation"
        );
        assert!(
            ZerxValue::from_serialize(&())
                .unwrap()
                .is_identical(&ZerxValue::Null),
            "expected identical representation"
        );
        assert!(
            ZerxValue::from_serialize(&None::<i32>)
                .unwrap()
                .is_identical(&ZerxValue::Null),
            "expected identical representation"
        );
        assert!(
            ZerxValue::from_serialize(&Some(5i64))
                .unwrap()
                .is_identical(&ZerxValue::I64(5)),
            "expected identical representation"
        );
    }

    // 1b. 128-bit integers
    #[test]
    fn ints_128bit() {
        let i = i128::MAX;
        let u = u128::MAX;
        assert!(
            ZerxValue::from_serialize(&i)
                .unwrap()
                .is_identical(&ZerxValue::I128(i128::MAX)),
            "expected identical representation"
        );
        assert!(
            ZerxValue::from_serialize(&u)
                .unwrap()
                .is_identical(&ZerxValue::U128(u128::MAX)),
            "expected identical representation"
        );
        // Self-roundtrip via serialize out → in
        assert!(
            ZerxValue::from_serialize(&ZerxValue::I128(i128::MAX))
                .unwrap()
                .is_identical(&ZerxValue::I128(i128::MAX)),
            "expected identical representation"
        );
        assert!(
            ZerxValue::from_serialize(&ZerxValue::U128(u128::MAX))
                .unwrap()
                .is_identical(&ZerxValue::U128(u128::MAX)),
            "expected identical representation"
        );
    }

    // 2. Bytes fidelity — buffer side
    #[test]
    fn bytes_fidelity_buffer() {
        let v = ZerxValue::from_serialize(&Blob(vec![1, 2, 3])).unwrap();
        assert!(
            v.is_identical(&ZerxValue::Bytes(vec![1, 2, 3])),
            "expected identical representation"
        );
    }

    // 3. Bytes footgun — array side
    #[test]
    fn bytes_footgun_array() {
        let v = ZerxValue::from_serialize(&vec![1u8, 2, 3]).unwrap();
        assert!(
            v.is_identical(&ZerxValue::Array(vec![
                ZerxValue::U64(1),
                ZerxValue::U64(2),
                ZerxValue::U64(3)
            ])),
            "expected identical representation"
        );
    }

    // 4. Object order preserved
    #[test]
    fn object_order_preserved() {
        let v = ZerxValue::from_serialize(&S { a: 1, b: 2, c: 3 }).unwrap();
        let keys: Vec<&str> = v.as_object().unwrap().iter().map(|(k, _)| k).collect();
        assert_eq!(keys, vec!["a", "b", "c"]);
    }

    // 5. Externally-tagged enum
    #[test]
    fn externally_tagged_enum() {
        let unit = ZerxValue::from_serialize(&E::Unit).unwrap();
        assert!(
            unit.is_identical(&ZerxValue::String("Unit".into())),
            "expected identical representation"
        );

        let newtype = ZerxValue::from_serialize(&E::Newtype(42)).unwrap();
        let obj = newtype.as_object().unwrap();
        assert_eq!(obj.len(), 1);
        assert!(
            obj.get("Newtype")
                .unwrap()
                .is_identical(&ZerxValue::I64(42)),
            "expected identical representation"
        );
    }

    // 6. Serialize out → serde_json
    #[test]
    fn serialize_out_to_json() {
        let mut map = Map::new();
        map.insert("k", ZerxValue::Bool(true));
        let v = serde_json::to_value(ZerxValue::Object(map)).unwrap();
        assert_eq!(v["k"], serde_json::json!(true));

        assert_eq!(
            serde_json::to_value(ZerxValue::I64(7)).unwrap(),
            serde_json::json!(7)
        );
        assert_eq!(
            serde_json::to_value(ZerxValue::String("hi".into())).unwrap(),
            serde_json::json!("hi")
        );
        assert_eq!(
            serde_json::to_value(ZerxValue::Bool(false)).unwrap(),
            serde_json::json!(false)
        );
        assert_eq!(
            serde_json::to_value(ZerxValue::Array(vec![ZerxValue::U64(1)])).unwrap(),
            serde_json::json!([1])
        );
        // Bytes degrade to number array on JSON (documented degradation)
        assert_eq!(
            serde_json::to_value(ZerxValue::Bytes(vec![1, 2, 3])).unwrap(),
            serde_json::json!([1, 2, 3])
        );
    }

    // 7. Bytes self-roundtrip (out → in)
    #[test]
    fn bytes_self_roundtrip() {
        let original = ZerxValue::Bytes(vec![9, 8, 7]);
        let roundtripped = ZerxValue::from_serialize(&original).unwrap();
        assert!(
            roundtripped.is_identical(&ZerxValue::Bytes(vec![9, 8, 7])),
            "expected identical representation"
        );
    }

    // 8. Accessors
    #[test]
    fn accessors() {
        assert!(ZerxValue::Null.is_null());
        assert!(!ZerxValue::Bool(true).is_null());

        assert_eq!(ZerxValue::Bool(true).as_bool(), Some(true));
        assert_eq!(ZerxValue::I64(1).as_bool(), None);

        assert_eq!(ZerxValue::I64(-1).as_i64(), Some(-1));
        assert_eq!(ZerxValue::U64(1).as_i64(), None);

        assert_eq!(ZerxValue::U64(5).as_u64(), Some(5));
        assert_eq!(ZerxValue::I64(5).as_u64(), None);

        assert_eq!(ZerxValue::F64(1.5).as_f64(), Some(1.5));
        assert_eq!(ZerxValue::I64(1).as_f64(), None);

        assert_eq!(ZerxValue::String("s".into()).as_str(), Some("s"));
        assert_eq!(ZerxValue::I64(1).as_str(), None);

        assert_eq!(ZerxValue::Bytes(vec![0]).as_bytes(), Some([0u8].as_slice()));
        assert_eq!(ZerxValue::I64(1).as_bytes(), None);

        let arr = ZerxValue::Array(vec![ZerxValue::Null]);
        assert!(arr.as_array().is_some());
        assert_eq!(ZerxValue::Null.as_array(), None);

        let mut m = Map::new();
        m.insert("k", ZerxValue::Bool(true));
        let obj = ZerxValue::Object(m);
        assert!(obj.as_object().is_some());
        assert_eq!(ZerxValue::Null.as_object(), None);

        assert!(
            obj.get("k").unwrap().is_identical(&ZerxValue::Bool(true)),
            "expected identical representation"
        );
        assert_eq!(obj.get("x"), None);
        assert_eq!(ZerxValue::Null.get("k"), None);

        let arr2 = ZerxValue::Array(vec![ZerxValue::I64(10), ZerxValue::I64(20)]);
        assert!(
            arr2.get_index(0).unwrap().is_identical(&ZerxValue::I64(10)),
            "expected identical representation"
        );
        assert_eq!(arr2.get_index(5), None);
        assert_eq!(ZerxValue::Null.get_index(0), None);
    }

    // 9. Map semantics
    #[test]
    fn map_semantics() {
        let mut m = Map::new();
        m.insert("x", ZerxValue::I64(1));
        m.insert("y", ZerxValue::I64(2));
        m.insert("x", ZerxValue::I64(99)); // overwrite in place
        assert_eq!(m.len(), 2);
        assert!(
            m.get("x").unwrap().is_identical(&ZerxValue::I64(99)),
            "expected identical representation"
        );
        // Order of first occurrence preserved: x then y
        let keys: Vec<&str> = m.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, vec!["x", "y"]);
        assert_eq!(m.get("absent"), None);

        // FromIterator keeps first position and the last reached value.
        let collected: Map = vec![
            (String::from("dup"), ZerxValue::I64(1)),
            (String::from("second"), ZerxValue::I64(2)),
            (String::from("dup"), ZerxValue::I64(3)),
        ]
        .into_iter()
        .collect();
        assert_eq!(collected.len(), 2);
        assert!(collected
            .get("dup")
            .unwrap()
            .is_identical(&ZerxValue::I64(3)));
        assert_eq!(keys_of(&collected), vec!["dup", "second"]);
        assert_index_invariants(&collected);
    }

    // 10. Serialisation error → ZerxError
    #[test]
    fn serialization_error() {
        let result = ZerxValue::from_serialize(&Bad);
        let err = result.unwrap_err();
        assert_eq!(err.code, ErrorCode::SERIALIZATION_FAILED);
        assert!(err.message.contains("boom"));
    }

    // ------------------------------------------------------------------
    // Depth bound at the serde input boundary
    // ------------------------------------------------------------------

    use crate::schema::MAX_PARSE_DEPTH;

    fn on_2mb_thread<F: FnOnce() + Send + 'static>(f: F) {
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(f)
            .expect("spawn deep-test thread")
            .join()
            .expect("deep-test thread panicked");
    }

    fn json_arrays(depth: usize) -> serde_json::Value {
        let mut v = serde_json::json!(0);
        for _ in 0..depth {
            v = serde_json::Value::Array(vec![v]);
        }
        v
    }

    fn json_objects(depth: usize) -> serde_json::Value {
        let mut v = serde_json::json!(0);
        for _ in 0..depth {
            let mut m = serde_json::Map::new();
            m.insert("k".to_string(), v);
            v = serde_json::Value::Object(m);
        }
        v
    }

    fn zerx_arrays(depth: usize) -> ZerxValue {
        let mut v = ZerxValue::I64(0);
        for _ in 0..depth {
            v = ZerxValue::Array(vec![v]);
        }
        v
    }

    #[test]
    fn depth_boundary_arrays_and_objects() {
        assert!(ZerxValue::from_serialize(&json_arrays(MAX_PARSE_DEPTH)).is_ok());
        let err = ZerxValue::from_serialize(&json_arrays(MAX_PARSE_DEPTH + 1)).unwrap_err();
        assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);

        assert!(ZerxValue::from_serialize(&json_objects(MAX_PARSE_DEPTH)).is_ok());
        let err = ZerxValue::from_serialize(&json_objects(MAX_PARSE_DEPTH + 1)).unwrap_err();
        assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
    }

    #[test]
    fn depth_boundary_zerx_source() {
        assert!(ZerxValue::from_serialize(&zerx_arrays(MAX_PARSE_DEPTH)).is_ok());
        let err = ZerxValue::from_serialize(&zerx_arrays(MAX_PARSE_DEPTH + 1)).unwrap_err();
        assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
    }

    // A recursive user struct: one input level per struct.
    #[derive(Serialize)]
    struct Node {
        next: Option<Box<Node>>,
    }

    fn nodes(depth: usize) -> Node {
        let mut node = Node { next: None };
        for _ in 0..depth {
            node = Node {
                next: Some(Box::new(node)),
            };
        }
        node
    }

    #[test]
    fn depth_extreme_json_zerx_and_struct() {
        on_2mb_thread(|| {
            let jv = json_arrays(100_000);
            let err = ZerxValue::from_serialize(&jv).unwrap_err();
            assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            std::mem::forget(jv);

            let jv = json_objects(100_000);
            let err = ZerxValue::from_serialize(&jv).unwrap_err();
            assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            std::mem::forget(jv);

            let zv = zerx_arrays(100_000);
            let err = ZerxValue::from_serialize(&zv).unwrap_err();
            assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            std::mem::forget(zv);

            let n = nodes(100_000);
            let err = ZerxValue::from_serialize(&n).unwrap_err();
            assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            std::mem::forget(n);
        });
    }

    // A pure wrapper chain: no container level, but every link is a frame.
    #[derive(Serialize)]
    struct W(Option<Box<W>>);

    fn wrappers(depth: usize) -> W {
        let mut w = W(None);
        for _ in 0..depth {
            w = W(Some(Box::new(w)));
        }
        w
    }

    #[test]
    fn depth_extreme_newtype_chain() {
        on_2mb_thread(|| {
            let w = wrappers(100_000);
            let err = ZerxValue::from_serialize(&w).unwrap_err();
            assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            std::mem::forget(w);
        });
    }

    // 100 level-1 containers, each carrying two nested `Option`s: exactly 300
    // nested serializer calls, which stays within the wrapper budget.
    #[derive(Serialize)]
    struct Opt2 {
        next: Option<Option<Box<Opt2>>>,
    }

    fn opt2(depth: usize) -> Opt2 {
        let mut v = Opt2 { next: None };
        for _ in 0..depth.saturating_sub(1) {
            v = Opt2 {
                next: Some(Some(Box::new(v))),
            };
        }
        v
    }

    #[derive(Serialize)]
    struct Opt3 {
        next: Option<Option<Option<Box<Opt3>>>>,
    }

    fn opt3(depth: usize) -> Opt3 {
        let mut v = Opt3 { next: None };
        for _ in 0..depth.saturating_sub(1) {
            v = Opt3 {
                next: Some(Some(Some(Box::new(v)))),
            };
        }
        v
    }

    #[test]
    fn wrapper_budget_boundary() {
        let two = opt2(MAX_PARSE_DEPTH);
        assert!(ZerxValue::from_serialize(&two).is_ok());
        drop(two);

        let three = opt3(MAX_PARSE_DEPTH);
        let err = ZerxValue::from_serialize(&three).unwrap_err();
        assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
        drop(three);
    }

    // Map key as a newtype chain: the key serializer must charge frames too.
    struct DeepKey(usize);

    impl Serialize for DeepKey {
        fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
            if self.0 == 0 {
                ser.serialize_str("k")
            } else {
                ser.serialize_newtype_struct("K", &DeepKey(self.0 - 1))
            }
        }
    }

    struct KeyedMap(DeepKey);

    impl Serialize for KeyedMap {
        fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
            use serde::ser::SerializeMap;
            let mut m = ser.serialize_map(Some(1))?;
            m.serialize_entry(&self.0, &1i64)?;
            m.end()
        }
    }

    #[test]
    fn map_key_newtype_chain_is_bounded() {
        on_2mb_thread(|| {
            let m = KeyedMap(DeepKey(100_000));
            let err = ZerxValue::from_serialize(&m).unwrap_err();
            assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
        });
    }

    #[test]
    fn map_key_few_newtypes_convert() {
        let v = ZerxValue::from_serialize(&KeyedMap(DeepKey(5))).unwrap();
        assert!(
            v.get("k").unwrap().is_identical(&ZerxValue::I64(1)),
            "expected identical representation"
        );
    }

    // Struct variants count as one level although they emit two containers.
    #[derive(Serialize)]
    enum VariantNode {
        B { child: Box<VariantNode> },
        L,
    }

    fn variant_nodes(depth: usize) -> VariantNode {
        let mut n = VariantNode::L;
        for _ in 0..depth {
            n = VariantNode::B { child: Box::new(n) };
        }
        n
    }

    #[test]
    fn struct_variant_counts_one_level() {
        assert!(ZerxValue::from_serialize(&variant_nodes(60)).is_ok());
        let err = ZerxValue::from_serialize(&variant_nodes(MAX_PARSE_DEPTH + 1)).unwrap_err();
        assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
    }

    // Compiles only while `ZerxValue` has no `Drop`: moving a payload out of a
    // variant is E0509 under an `impl Drop` on the enum.
    #[test]
    fn variant_payloads_move_out() {
        fn take(v: ZerxValue) {
            match v {
                ZerxValue::Null => {}
                ZerxValue::Bool(_) => {}
                ZerxValue::I64(_) => {}
                ZerxValue::U64(_) => {}
                ZerxValue::I128(_) => {}
                ZerxValue::U128(_) => {}
                ZerxValue::F64(_) => {}
                ZerxValue::String(s) => {
                    let _owned: std::string::String = s;
                }
                ZerxValue::Bytes(b) => {
                    let _owned: Vec<u8> = b;
                }
                ZerxValue::Array(items) => {
                    let _owned: Vec<ZerxValue> = items;
                }
                ZerxValue::Object(map) => {
                    let _owned: Map = map;
                }
            }
        }

        let mut m = Map::new();
        m.insert("k", ZerxValue::Null);
        take(ZerxValue::Null);
        take(ZerxValue::Bool(true));
        take(ZerxValue::I64(1));
        take(ZerxValue::U64(1));
        take(ZerxValue::I128(1));
        take(ZerxValue::U128(1));
        take(ZerxValue::F64(1.0));
        take(ZerxValue::String("s".into()));
        take(ZerxValue::Bytes(vec![1]));
        take(ZerxValue::Array(vec![ZerxValue::Null]));
        take(ZerxValue::Object(m));
    }

    // ------------------------------------------------------------------
    // Reserved serde_json Number protocol and numeric conversion
    // ------------------------------------------------------------------

    const RESERVED_NUMBER_KEY: &str = "$serde_json::private::Number";

    #[derive(Clone)]
    enum FieldValue {
        Str(&'static str),
        Char(char),
        Int(i64),
        Bool(bool),
        NewtypeStr(&'static str),
        Array(Vec<FieldValue>),
        Map(Vec<(&'static str, FieldValue)>),
        Bad,
    }

    impl Serialize for FieldValue {
        fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
            match self {
                FieldValue::Str(s) => ser.serialize_str(s),
                FieldValue::Char(c) => ser.serialize_char(*c),
                FieldValue::Int(i) => ser.serialize_i64(*i),
                FieldValue::Bool(b) => ser.serialize_bool(*b),
                FieldValue::NewtypeStr(s) => ser.serialize_newtype_struct("Wrapped", s),
                FieldValue::Array(items) => {
                    use serde::ser::SerializeSeq;
                    let mut seq = ser.serialize_seq(Some(items.len()))?;
                    for item in items {
                        seq.serialize_element(item)?;
                    }
                    seq.end()
                }
                FieldValue::Map(entries) => {
                    use serde::ser::SerializeMap;
                    let mut map = ser.serialize_map(Some(entries.len()))?;
                    for (key, value) in entries {
                        map.serialize_entry(key, value)?;
                    }
                    map.end()
                }
                FieldValue::Bad => Err(serde::ser::Error::custom("boom")),
            }
        }
    }

    struct RawStruct {
        name: &'static str,
        declared: usize,
        fields: Vec<(&'static str, FieldValue)>,
    }

    impl Serialize for RawStruct {
        fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
            use serde::ser::SerializeStruct;
            let mut state = ser.serialize_struct(self.name, self.declared)?;
            for (key, value) in &self.fields {
                state.serialize_field(key, value)?;
            }
            state.end()
        }
    }

    fn reserved(lexeme: &'static str) -> RawStruct {
        RawStruct {
            name: RESERVED_NUMBER_KEY,
            declared: 1,
            fields: vec![(RESERVED_NUMBER_KEY, FieldValue::Str(lexeme))],
        }
    }

    fn reserved_payload(payload: FieldValue) -> RawStruct {
        RawStruct {
            name: RESERVED_NUMBER_KEY,
            declared: 1,
            fields: vec![(RESERVED_NUMBER_KEY, payload)],
        }
    }

    fn object_of(entries: &[(&str, ZerxValue)]) -> ZerxValue {
        let mut map = Map::new();
        for (key, value) in entries {
            map.insert(*key, value.clone());
        }
        ZerxValue::Object(map)
    }

    fn assert_value_bits(actual: &ZerxValue, expected: &ZerxValue) {
        match (actual, expected) {
            (ZerxValue::F64(a), ZerxValue::F64(b)) => {
                assert_eq!(a.to_bits(), b.to_bits(), "float bits differ: {actual:?}")
            }
            _ => assert_eq!(actual, expected),
        }
    }

    fn assert_reserved_error(result: Result<ZerxValue, ZerxError>, context: &str) {
        let error = result.expect_err(context);
        assert_eq!(error.code, ErrorCode::SERIALIZATION_FAILED, "{context}");
        assert!(
            error.message.contains("reserved number protocol")
                && error.message.contains(RESERVED_NUMBER_KEY),
            "{context}: {}",
            error.message
        );
    }

    #[test]
    fn reserved_number_protocol_converts_valid_lexemes() {
        let cases: Vec<(&'static str, ZerxValue)> = vec![
            ("0", ZerxValue::U64(0)),
            ("1", ZerxValue::U64(1)),
            ("-1", ZerxValue::I64(-1)),
            ("18446744073709551615", ZerxValue::U64(u64::MAX)),
            ("-9223372036854775808", ZerxValue::I64(i64::MIN)),
            (
                "18446744073709551616",
                ZerxValue::F64(f64::from_bits(0x43f0000000000000)),
            ),
            (
                "-9223372036854775809",
                ZerxValue::F64(f64::from_bits(0xc3e0000000000000)),
            ),
            ("-0", ZerxValue::F64(f64::from_bits(0x8000000000000000))),
            ("-0.0", ZerxValue::F64(f64::from_bits(0x8000000000000000))),
            ("0.5", ZerxValue::F64(0.5)),
            ("1e2", ZerxValue::F64(100.0)),
            ("1E+2", ZerxValue::F64(100.0)),
            (
                "2.291712365432881e-9",
                ZerxValue::F64(f64::from_bits(0x3e23af875e8f644c)),
            ),
            (
                "1.2345678901234567",
                ZerxValue::F64(f64::from_bits(0x3ff3c0ca428c59fb)),
            ),
            (
                "1.2345678901234568",
                ZerxValue::F64(f64::from_bits(0x3ff3c0ca428c59fb)),
            ),
            ("5e-324", ZerxValue::F64(f64::from_bits(1))),
            (
                "1.7976931348623157e308",
                ZerxValue::F64(f64::from_bits(0x7fefffffffffffff)),
            ),
            ("1e-400", ZerxValue::F64(0.0)),
        ];
        for (lexeme, expected) in cases {
            let actual = ZerxValue::from_serialize(&reserved(lexeme))
                .unwrap_or_else(|e| panic!("{lexeme}: {e:?}"));
            assert_value_bits(&actual, &expected);
        }
    }

    #[test]
    fn reserved_number_protocol_rejects_invalid_lexemes_and_payloads() {
        for lexeme in [
            "", " ", " 1", "1 ", "\t1", "1\n", "abc", "+1", "+1.0", "01", "00", "-01", ".5", "1.",
            "1e", "1e+", "1e-", "-", "--1", "NaN", "nan", "inf", "Infinity", "-inf", "1_000",
            "0x1", "1e400", "-1e400", "1e309", "1.5.2", "1 2", "1,2",
        ] {
            assert_reserved_error(
                ZerxValue::from_serialize(&reserved(lexeme)),
                &format!("lexeme {lexeme:?}"),
            );
        }

        for payload in [
            FieldValue::Char('1'),
            FieldValue::Int(123),
            FieldValue::Bool(true),
            FieldValue::NewtypeStr("123"),
            FieldValue::Array(vec![FieldValue::Str("1")]),
            FieldValue::Map(vec![("k", FieldValue::Str("1"))]),
        ] {
            assert_reserved_error(
                ZerxValue::from_serialize(&reserved_payload(payload)),
                "non-string payload",
            );
        }
    }

    #[test]
    fn reserved_protocol_shapes_that_are_not_exact_keep_ordinary_semantics() {
        // A map with the reserved key is always an object.
        let map: std::collections::BTreeMap<&str, &str> =
            [(RESERVED_NUMBER_KEY, "123")].into_iter().collect();
        assert!(
            ZerxValue::from_serialize(&map)
                .unwrap()
                .is_identical(&object_of(&[(
                    RESERVED_NUMBER_KEY,
                    ZerxValue::String("123".into())
                )])),
            "expected identical representation"
        );

        // Wrong struct name.
        let wrong_name = RawStruct {
            name: "$serde_json::private::NumberX",
            declared: 1,
            fields: vec![(RESERVED_NUMBER_KEY, FieldValue::Str("123"))],
        };
        assert!(
            ZerxValue::from_serialize(&wrong_name)
                .unwrap()
                .is_identical(&object_of(&[(
                    RESERVED_NUMBER_KEY,
                    ZerxValue::String("123".into())
                )])),
            "expected identical representation"
        );

        // Wrong field key.
        let wrong_key = RawStruct {
            name: RESERVED_NUMBER_KEY,
            declared: 1,
            fields: vec![("other", FieldValue::Str("123"))],
        };
        assert!(
            ZerxValue::from_serialize(&wrong_key)
                .unwrap()
                .is_identical(&object_of(&[("other", ZerxValue::String("123".into()))])),
            "expected identical representation"
        );

        // Declared count two, one emitted field: ordinary object, not numeric.
        let declared_two = RawStruct {
            name: RESERVED_NUMBER_KEY,
            declared: 2,
            fields: vec![(RESERVED_NUMBER_KEY, FieldValue::Str("123"))],
        };
        assert!(
            ZerxValue::from_serialize(&declared_two)
                .unwrap()
                .is_identical(&object_of(&[(
                    RESERVED_NUMBER_KEY,
                    ZerxValue::String("123".into())
                )])),
            "expected identical representation"
        );

        // Declared one, no emitted field.
        let missing = RawStruct {
            name: RESERVED_NUMBER_KEY,
            declared: 1,
            fields: Vec::new(),
        };
        assert!(
            ZerxValue::from_serialize(&missing)
                .unwrap()
                .is_identical(&object_of(&[])),
            "expected identical representation"
        );

        // Declared two, two emitted fields.
        let two_fields = RawStruct {
            name: RESERVED_NUMBER_KEY,
            declared: 2,
            fields: vec![
                (RESERVED_NUMBER_KEY, FieldValue::Str("123")),
                ("x", FieldValue::Int(2)),
            ],
        };
        assert!(
            ZerxValue::from_serialize(&two_fields)
                .unwrap()
                .is_identical(&object_of(&[
                    (RESERVED_NUMBER_KEY, ZerxValue::String("123".into())),
                    ("x", ZerxValue::I64(2)),
                ])),
            "expected identical representation"
        );

        // Declared one, duplicate reserved fields: ordinary last-write-wins map.
        let duplicate = RawStruct {
            name: RESERVED_NUMBER_KEY,
            declared: 1,
            fields: vec![
                (RESERVED_NUMBER_KEY, FieldValue::Str("123")),
                (RESERVED_NUMBER_KEY, FieldValue::Str("456")),
            ],
        };
        let actual = ZerxValue::from_serialize(&duplicate).unwrap();
        assert!(
            actual.is_identical(&object_of(&[(
                RESERVED_NUMBER_KEY,
                ZerxValue::String("456".into())
            )])),
            "expected identical representation"
        );

        // An extra field makes a candidate ordinary even after an early
        // non-numeric or non-str value: probing must not reject or rewrite it.
        let early_non_str = RawStruct {
            name: RESERVED_NUMBER_KEY,
            declared: 1,
            fields: vec![
                (RESERVED_NUMBER_KEY, FieldValue::Int(123)),
                ("x", FieldValue::Str("y")),
            ],
        };
        assert!(
            ZerxValue::from_serialize(&early_non_str)
                .unwrap()
                .is_identical(&object_of(&[
                    (RESERVED_NUMBER_KEY, ZerxValue::I64(123)),
                    ("x", ZerxValue::String("y".into())),
                ])),
            "expected identical representation"
        );

        let early_nonnumeric = RawStruct {
            name: RESERVED_NUMBER_KEY,
            declared: 1,
            fields: vec![
                (RESERVED_NUMBER_KEY, FieldValue::Str("not-a-number")),
                ("x", FieldValue::Str("y")),
            ],
        };
        assert!(
            ZerxValue::from_serialize(&early_nonnumeric)
                .unwrap()
                .is_identical(&object_of(&[
                    (
                        RESERVED_NUMBER_KEY,
                        ZerxValue::String("not-a-number".into())
                    ),
                    ("x", ZerxValue::String("y".into())),
                ])),
            "expected identical representation"
        );

        // Original field errors survive the fallback unchanged.
        for fields in [
            vec![
                (RESERVED_NUMBER_KEY, FieldValue::Str("123")),
                ("x", FieldValue::Bad),
            ],
            vec![
                (RESERVED_NUMBER_KEY, FieldValue::Int(42)),
                ("x", FieldValue::Bad),
            ],
            vec![(RESERVED_NUMBER_KEY, FieldValue::Bad)],
        ] {
            let raw = RawStruct {
                name: RESERVED_NUMBER_KEY,
                declared: 1,
                fields,
            };
            let error = ZerxValue::from_serialize(&raw).unwrap_err();
            assert_eq!(error.code, ErrorCode::SERIALIZATION_FAILED);
            assert!(error.message.contains("boom"), "{}", error.message);
            assert!(!error.message.contains("reserved number protocol"));
        }
    }

    enum Nest {
        ProtocolNumber(&'static str),
        Array(Box<Nest>),
        Object(Box<Nest>),
        NearMiss(Box<Nest>),
    }

    impl Serialize for Nest {
        fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
            match self {
                Nest::ProtocolNumber(lexeme) => reserved(lexeme).serialize(ser),
                Nest::Array(inner) => {
                    use serde::ser::SerializeSeq;
                    let mut seq = ser.serialize_seq(Some(1))?;
                    seq.serialize_element(inner)?;
                    seq.end()
                }
                Nest::Object(inner) => {
                    use serde::ser::SerializeStruct;
                    let mut state = ser.serialize_struct("Wrapper", 1)?;
                    state.serialize_field("k", inner)?;
                    state.end()
                }
                Nest::NearMiss(inner) => {
                    use serde::ser::SerializeStruct;
                    let mut state = ser.serialize_struct(RESERVED_NUMBER_KEY, 1)?;
                    state.serialize_field("k", inner)?;
                    state.end()
                }
            }
        }
    }

    fn nest_arrays(depth: usize, leaf: Nest) -> Nest {
        let mut value = leaf;
        for _ in 0..depth {
            value = Nest::Array(Box::new(value));
        }
        value
    }

    fn nest_objects(depth: usize, leaf: Nest) -> Nest {
        let mut value = leaf;
        for _ in 0..depth {
            value = Nest::Object(Box::new(value));
        }
        value
    }

    fn deep_field_array(depth: usize, leaf: FieldValue) -> FieldValue {
        let mut value = leaf;
        for _ in 0..depth {
            value = FieldValue::Array(vec![value]);
        }
        value
    }

    #[test]
    fn reserved_protocol_numeric_leaves_respect_container_depth() {
        let arrays = nest_arrays(MAX_PARSE_DEPTH, Nest::ProtocolNumber("1"));
        let value = ZerxValue::from_serialize(&arrays).unwrap();
        assert_eq!(value_depth(&value), MAX_PARSE_DEPTH);

        let arrays = nest_arrays(MAX_PARSE_DEPTH + 1, Nest::ProtocolNumber("1"));
        let error = ZerxValue::from_serialize(&arrays).unwrap_err();
        assert_eq!(error.code, ErrorCode::PARSE_DEPTH_EXCEEDED);

        let objects = nest_objects(MAX_PARSE_DEPTH, Nest::ProtocolNumber("1"));
        let value = ZerxValue::from_serialize(&objects).unwrap();
        assert_eq!(value_depth(&value), MAX_PARSE_DEPTH);

        let objects = nest_objects(MAX_PARSE_DEPTH + 1, Nest::ProtocolNumber("1"));
        let error = ZerxValue::from_serialize(&objects).unwrap_err();
        assert_eq!(error.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
    }

    #[test]
    fn reserved_protocol_near_miss_structs_keep_normal_depth_charges() {
        // Near-miss reserved struct below 99 arrays: 100 containers total.
        let ok = nest_arrays(
            MAX_PARSE_DEPTH - 1,
            Nest::NearMiss(Box::new(Nest::ProtocolNumber("1"))),
        );
        let value = ZerxValue::from_serialize(&ok).unwrap();
        assert_eq!(value_depth(&value), MAX_PARSE_DEPTH);

        let fail = nest_arrays(
            MAX_PARSE_DEPTH,
            Nest::NearMiss(Box::new(Nest::ProtocolNumber("1"))),
        );
        let error = ZerxValue::from_serialize(&fail).unwrap_err();
        assert_eq!(error.code, ErrorCode::PARSE_DEPTH_EXCEEDED);

        // A near-miss struct's emitted field value receives its normal charge.
        let ok = Nest::NearMiss(Box::new(nest_arrays(
            MAX_PARSE_DEPTH - 1,
            Nest::ProtocolNumber("1"),
        )));
        let value = ZerxValue::from_serialize(&ok).unwrap();
        assert_eq!(value_depth(&value), MAX_PARSE_DEPTH);

        let fail = Nest::NearMiss(Box::new(nest_arrays(
            MAX_PARSE_DEPTH,
            Nest::ProtocolNumber("1"),
        )));
        let error = ZerxValue::from_serialize(&fail).unwrap_err();
        assert_eq!(error.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
    }

    #[test]
    fn reserved_protocol_fallback_counts_enum_serializer_depth() {
        #[derive(Serialize)]
        enum Variant {
            Tuple(Nest, bool),
            Struct { value: Nest },
        }
        struct NearMiss(Variant);
        impl Serialize for NearMiss {
            fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
                let mut state = ser.serialize_struct(RESERVED_NUMBER_KEY, 1)?;
                state.serialize_field("wrong", &self.0)?;
                state.end()
            }
        }
        for arrays in [98, 99] {
            for variant in [
                Variant::Tuple(nest_arrays(arrays, Nest::ProtocolNumber("1")), false),
                Variant::Struct {
                    value: nest_arrays(arrays, Nest::ProtocolNumber("1")),
                },
            ] {
                let result = ZerxValue::from_serialize(&NearMiss(variant));
                if arrays == 98 {
                    // Struct + enum + arrays = 100 serializer levels, but the
                    // enum contributes two containers to the output tree.
                    assert_eq!(value_depth(&result.unwrap()), 101);
                } else {
                    assert_eq!(result.unwrap_err().code, ErrorCode::PARSE_DEPTH_EXCEEDED);
                }
            }
        }
        // Deferred charges must also propagate through nested candidates.
        let nested = Nest::NearMiss(Box::new(Nest::NearMiss(Box::new(nest_arrays(
            98,
            Nest::ProtocolNumber("1"),
        )))));
        assert!(ZerxValue::from_serialize(&nested).is_ok());
        let too_deep = Nest::NearMiss(Box::new(nested));
        assert_eq!(
            ZerxValue::from_serialize(&too_deep).unwrap_err().code,
            ErrorCode::PARSE_DEPTH_EXCEEDED
        );
    }

    #[test]
    fn reserved_protocol_late_fallback_checks_overwritten_field_values() {
        for second_key in [RESERVED_NUMBER_KEY, "x"] {
            let fail = RawStruct {
                name: RESERVED_NUMBER_KEY,
                declared: 1,
                fields: vec![
                    (
                        RESERVED_NUMBER_KEY,
                        deep_field_array(MAX_PARSE_DEPTH, FieldValue::Int(0)),
                    ),
                    (second_key, FieldValue::Str("1")),
                ],
            };
            let error = ZerxValue::from_serialize(&fail).unwrap_err();
            assert_eq!(error.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
        }

        let ok = RawStruct {
            name: RESERVED_NUMBER_KEY,
            declared: 1,
            fields: vec![
                (
                    RESERVED_NUMBER_KEY,
                    deep_field_array(MAX_PARSE_DEPTH - 1, FieldValue::Int(0)),
                ),
                (RESERVED_NUMBER_KEY, FieldValue::Str("1")),
            ],
        };
        assert!(
            ZerxValue::from_serialize(&ok)
                .unwrap()
                .is_identical(&object_of(&[(
                    RESERVED_NUMBER_KEY,
                    ZerxValue::String("1".into())
                )])),
            "expected identical representation"
        );
    }

    struct ProtoWrap(usize);

    impl Serialize for ProtoWrap {
        fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
            if self.0 == 0 {
                reserved("1").serialize(ser)
            } else {
                ser.serialize_some(&ProtoWrap(self.0 - 1))
            }
        }
    }

    struct NearMissWrap(usize);

    impl Serialize for NearMissWrap {
        fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
            if self.0 == 0 {
                RawStruct {
                    name: RESERVED_NUMBER_KEY,
                    declared: 1,
                    fields: vec![("k", FieldValue::Str("1"))],
                }
                .serialize(ser)
            } else {
                ser.serialize_some(&NearMissWrap(self.0 - 1))
            }
        }
    }

    #[test]
    fn reserved_protocol_wrapper_frame_budget_matches_ordinary_struct() {
        let ok = ZerxValue::from_serialize(&ProtoWrap(MAX_SERIALIZER_FRAMES - 1)).unwrap();
        assert!(
            ok.is_identical(&ZerxValue::U64(1)),
            "expected identical representation"
        );
        let error = ZerxValue::from_serialize(&ProtoWrap(MAX_SERIALIZER_FRAMES)).unwrap_err();
        assert_eq!(error.code, ErrorCode::PARSE_DEPTH_EXCEEDED);

        let ok = ZerxValue::from_serialize(&NearMissWrap(MAX_SERIALIZER_FRAMES - 1)).unwrap();
        assert!(
            ok.is_identical(&object_of(&[("k", ZerxValue::String("1".into()))])),
            "expected identical representation"
        );
        let error = ZerxValue::from_serialize(&NearMissWrap(MAX_SERIALIZER_FRAMES)).unwrap_err();
        assert_eq!(error.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
    }

    // ------------------------------------------------------------------
    // Ordered map editing: try_insert, remove, get_mut
    // ------------------------------------------------------------------

    fn keys_of(map: &Map) -> Vec<&str> {
        map.iter().map(|(k, _)| k).collect()
    }

    #[test]
    fn map_try_insert_accepts_absent_and_recovers_rejected_value() {
        let mut m = Map::new();
        assert!(m.try_insert("a", ZerxValue::I64(1)).is_ok());
        assert!(m.try_insert(String::from("b"), ZerxValue::I64(2)).is_ok());
        assert_eq!(keys_of(&m), vec!["a", "b"]);

        // Rejection hands the caller its value back and leaves the map intact.
        let (err, recovered) = m.try_insert("a", ZerxValue::I64(99)).unwrap_err();
        assert_eq!(err.code, ErrorCode::DUPLICATE_KEY);
        assert_eq!(err.code.as_str(), "duplicate_key");
        assert_eq!(err.path, vec!["a".to_string()]);
        assert!(
            recovered.is_identical(&ZerxValue::I64(99)),
            "expected identical representation"
        );
        assert_eq!(m.len(), 2);
        assert!(
            m.get("a").unwrap().is_identical(&ZerxValue::I64(1)),
            "expected identical representation"
        );
        assert_eq!(keys_of(&m), vec!["a", "b"]);

        // A later absent key still lands at the end.
        assert!(m.try_insert("c", ZerxValue::I64(3)).is_ok());
        assert_eq!(keys_of(&m), vec!["a", "b", "c"]);
    }

    #[test]
    fn map_remove_preserves_order_and_absent_lookup_is_none() {
        let mut m = Map::new();
        m.insert("a", ZerxValue::I64(1));
        m.insert("b", ZerxValue::I64(2));
        m.insert("c", ZerxValue::I64(3));

        assert!(
            m.remove("b").unwrap().is_identical(&ZerxValue::I64(2)),
            "expected identical representation"
        );
        assert_eq!(keys_of(&m), vec!["a", "c"]);

        let before = m.clone();
        assert_eq!(m.remove("absent"), None);
        assert_eq!(m, before);

        // Reinsertion of a deleted key appends at the end.
        assert!(
            m.remove("a").unwrap().is_identical(&ZerxValue::I64(1)),
            "expected identical representation"
        );
        m.insert("a", ZerxValue::I64(10));
        assert_eq!(keys_of(&m), vec!["c", "a"]);

        let mut empty = Map::new();
        assert_eq!(empty.remove("x"), None);
        assert_eq!(empty.get("x"), None);
    }

    #[test]
    fn map_get_mut_mutates_value_in_place() {
        let mut m = Map::new();
        m.insert("a", ZerxValue::I64(1));
        m.insert("b", ZerxValue::I64(2));

        *m.get_mut("b").unwrap() = ZerxValue::String("two".into());
        assert!(
            m.get("b")
                .unwrap()
                .is_identical(&ZerxValue::String("two".into())),
            "expected identical representation"
        );
        assert_eq!(keys_of(&m), vec!["a", "b"]);

        assert!(m.get_mut("absent").is_none());
        let mut empty = Map::new();
        assert!(empty.get_mut("a").is_none());
    }

    // ------------------------------------------------------------------
    // Indexed map invariants, mixed edits and borrowed access
    // ------------------------------------------------------------------

    fn assert_index_invariants(map: &Map) {
        assert_eq!(map.entries.len(), map.index.len());
        assert_eq!(map.len(), map.entries.len());
        assert_eq!(map.is_empty(), map.entries.is_empty());
        assert_eq!(map.iter().count(), map.entries.len());
        assert_eq!(map.keys().count(), map.entries.len());
        assert_eq!(map.values().count(), map.entries.len());
        for (position, (key, value)) in map.entries.iter().enumerate() {
            assert_eq!(map.index.get(key.as_str()), Some(&position));
            let looked_up = map.get(key.as_str()).expect("live key must be found");
            assert!(std::ptr::eq(looked_up, value));
        }
        for (key, &position) in map.index.iter() {
            let (entry_key, _) = map
                .entries
                .get(position)
                .expect("index position must name a live entry");
            assert_eq!(entry_key, key);
        }
    }

    fn assert_map_matches_reference(map: &Map, reference: &[(String, ZerxValue)]) {
        assert_index_invariants(map);
        assert_eq!(map.len(), reference.len());
        let mut iter = map.iter();
        let mut keys = map.keys();
        let mut values = map.values();
        for (ref_key, ref_value) in reference {
            let (key, value) = iter.next().expect("reference has no extra entry");
            assert_eq!(key, ref_key.as_str());
            assert!(value.is_identical(ref_value));
            assert_eq!(keys.next(), Some(ref_key.as_str()));
            let next_value = values.next().expect("reference has no extra value");
            assert!(next_value.is_identical(ref_value));
            let looked_up = map.get(ref_key.as_str()).expect("live key must be found");
            assert!(std::ptr::eq(looked_up, value));
        }
        assert!(iter.next().is_none());
        assert!(keys.next().is_none());
        assert!(values.next().is_none());
        for probe in ["__absent_a__", "__absent_b__", ""] {
            if !reference.iter().any(|(key, _)| key == probe) {
                assert!(map.get(probe).is_none());
            }
        }
    }

    fn mixed_edit_value(step: usize, random: u64) -> ZerxValue {
        match step % 4 {
            0 => ZerxValue::I64((random % 2001) as i64 - 1000),
            1 => ZerxValue::U64(random % 10_000),
            2 => ZerxValue::String(format!("value-{step}-{}", random % 97)),
            _ => ZerxValue::F64((random % 1024) as f64 / 16.0),
        }
    }

    #[test]
    fn map_mixed_edits_match_reference_and_index_invariants() {
        let mut map = Map::new();
        let mut reference: Vec<(String, ZerxValue)> = Vec::new();
        assert_map_matches_reference(&map, &reference);

        let keys: Vec<String> = (0..37).map(|i| format!("key-{i:02}")).collect();
        let mut state = 0x5EED_0F1A_2B3C_4D5Eu64;
        let mut next = || {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            state
        };

        for step in 0..500 {
            let key = keys[(next() as usize) % keys.len()].clone();
            let random = next();
            let value = mixed_edit_value(step, random);
            match (next() >> 32) % 8 {
                0 => {
                    map.insert(key.clone(), value.clone());
                    if let Some(position) = reference.iter().position(|(k, _)| k == &key) {
                        reference[position].1 = value;
                    } else {
                        reference.push((key, value));
                    }
                }
                1 => {
                    if reference.iter().any(|(k, _)| k == &key) {
                        let (err, returned) =
                            map.try_insert(key.clone(), value.clone()).unwrap_err();
                        assert_eq!(err.code, ErrorCode::DUPLICATE_KEY);
                        assert_eq!(err.path, vec![key.clone()]);
                        assert!(returned.is_identical(&value));
                    } else {
                        map.try_insert(key.clone(), value.clone()).unwrap();
                        reference.push((key, value));
                    }
                }
                2 => {
                    let target = if reference.is_empty() {
                        key
                    } else {
                        match next() % 5 {
                            0 => reference[0].0.clone(),
                            1 => reference[reference.len() - 1].0.clone(),
                            2 => reference[reference.len() / 2].0.clone(),
                            _ => key,
                        }
                    };
                    let expected = reference
                        .iter()
                        .position(|(k, _)| k == &target)
                        .map(|position| reference.remove(position).1);
                    let actual = map.remove(&target);
                    match (actual, expected) {
                        (Some(actual), Some(expected)) => {
                            assert!(actual.is_identical(&expected));
                        }
                        (None, None) => {}
                        _ => panic!("remove result diverged from the reference model"),
                    }
                }
                3 => {
                    if let Some(position) = reference.iter().position(|(k, _)| k == &key) {
                        reference[position].1 = value.clone();
                        *map.get_mut(&key).expect("live key must be mutable") = value;
                    } else {
                        assert!(map.get_mut(&key).is_none());
                    }
                }
                4 => {
                    let mut cloned = map.clone();
                    assert_map_matches_reference(&cloned, &reference);
                    let extra = format!("clone-only-{step}");
                    cloned.insert(extra.clone(), ZerxValue::U64(step as u64));
                    assert!(map.get(&extra).is_none());
                }
                5 => {
                    let expected = reference
                        .iter()
                        .position(|(k, _)| k == &key)
                        .map(|position| reference.remove(position).1);
                    if let Some(expected) = expected {
                        let actual = map.remove(&key).expect("live key must be removed");
                        assert!(actual.is_identical(&expected));
                        let replacement = value.clone();
                        map.insert(key.clone(), replacement.clone());
                        reference.push((key, replacement));
                    } else {
                        map.insert(key.clone(), value.clone());
                        reference.push((key, value));
                    }
                }
                6 => {
                    let object_value = ZerxValue::Object(map.clone());
                    let roundtrip = ZerxValue::from_serialize(&object_value).unwrap();
                    assert!(roundtrip.is_identical(&object_value));
                }
                _ => {
                    let absent = format!("absent-{step}");
                    assert!(map.get(&absent).is_none());
                    assert!(map.remove(&absent).is_none());
                }
            }
            assert_map_matches_reference(&map, &reference);
        }
        assert!(!map.is_empty());
    }

    #[test]
    fn map_100k_keys_edits_and_index_invariants() {
        const N: usize = 100_000;
        let keys: Vec<String> = (0..N).map(|i| format!("{i:016x}")).collect();
        let mut map = Map::new();
        for (i, key) in keys.iter().enumerate() {
            map.insert(key.clone(), ZerxValue::U64(i as u64));
        }
        assert_eq!(map.len(), N);
        assert_index_invariants(&map);
        for (i, key) in keys.iter().enumerate() {
            let got = map.get(key).expect("live key must be found");
            assert!(got.is_identical(&ZerxValue::U64(i as u64)));
        }
        for i in N..N + 64 {
            let absent = format!("{i:016x}");
            assert!(map.get(&absent).is_none());
        }

        let removed_indices = [0usize, 1, 12_345, 54_321, N / 2, N - 2, N - 1];
        for &index in &removed_indices {
            let removed = map.remove(&keys[index]).expect("present key must remove");
            assert!(removed.is_identical(&ZerxValue::U64(index as u64)));
            assert!(map.get(&keys[index]).is_none());
            assert_index_invariants(&map);
        }
        assert_eq!(map.len(), N - removed_indices.len());

        let mut survivors = keys
            .iter()
            .enumerate()
            .filter(|(i, _)| !removed_indices.contains(i))
            .map(|(i, key)| (key.as_str(), i as u64));
        for (key, value) in map.iter() {
            let (expected_key, expected_value) = survivors.next().expect("extra survivor");
            assert_eq!(key, expected_key);
            assert!(value.is_identical(&ZerxValue::U64(expected_value)));
        }
        assert!(survivors.next().is_none());

        for (i, key) in keys.iter().enumerate() {
            if removed_indices.contains(&i) {
                assert!(map.get(key).is_none());
            } else {
                let got = map.get(key).expect("surviving key must be found");
                assert!(got.is_identical(&ZerxValue::U64(i as u64)));
            }
        }
        for (key, &position) in map.index.iter() {
            assert_eq!(map.entries[position].0, *key);
            assert!(std::ptr::eq(
                map.get(key).expect("indexed key must be found"),
                &map.entries[position].1
            ));
        }
        assert_eq!(map.index.len(), map.entries.len());
        assert!(map.remove(&keys[0]).is_none());
        let absent = format!("{N:016x}");
        assert!(map.remove(&absent).is_none());
        assert_index_invariants(&map);
    }

    #[test]
    fn map_iter_keys_values_and_accessors_borrow_backing_storage() {
        let mut nested = Map::new();
        nested.insert("inner", ZerxValue::I64(7));
        let mut map = Map::new();
        map.insert("text", ZerxValue::String("owned-text".into()));
        map.insert("blob", ZerxValue::Bytes(vec![1, 2, 3]));
        map.insert(
            "items",
            ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::I64(2)]),
        );
        map.insert("nested", ZerxValue::Object(nested));

        let mut root = ZerxValue::Object(map);
        let before = root.clone();
        {
            let object = root.as_object().unwrap();
            let items: Vec<(&str, &ZerxValue)> = object.iter().collect();
            let keys: Vec<&str> = object.keys().collect();
            let values: Vec<&ZerxValue> = object.values().collect();
            assert_eq!(items.len(), object.len());
            assert_eq!(keys.len(), object.len());
            assert_eq!(values.len(), object.len());
            for (i, &(key, value)) in items.iter().enumerate() {
                let _: &str = key;
                let _: &ZerxValue = value;
                assert!(std::ptr::eq(key.as_ptr(), keys[i].as_ptr()));
                assert!(std::ptr::eq(value, values[i]));
                assert!(std::ptr::eq(value, object.get(key).unwrap()));
                assert!(std::ptr::eq(
                    key.as_ptr(),
                    object
                        .keys()
                        .find(|candidate| *candidate == key)
                        .unwrap()
                        .as_ptr()
                ));
            }

            let text = object.get("text").unwrap();
            let text_ptr = text.as_str().unwrap().as_ptr();
            assert!(std::ptr::eq(
                root.pointer("/text").unwrap().as_str().unwrap().as_ptr(),
                text_ptr
            ));

            let blob = object.get("blob").unwrap();
            let blob_ptr = blob.as_bytes().unwrap().as_ptr();
            assert!(std::ptr::eq(
                root.pointer("/blob").unwrap().as_bytes().unwrap().as_ptr(),
                blob_ptr
            ));

            let items = object.get("items").unwrap();
            let items_ptr = items.as_array().unwrap().as_ptr();
            assert!(std::ptr::eq(
                root.pointer("/items").unwrap().as_array().unwrap().as_ptr(),
                items_ptr
            ));

            let nested = object.get("nested").unwrap();
            let nested_map_ptr = nested.as_object().unwrap() as *const Map;
            assert!(std::ptr::eq(
                root.pointer("/nested").unwrap().as_object().unwrap(),
                nested.as_object().unwrap()
            ));
            assert_eq!(
                root.pointer("/nested").unwrap().as_object().unwrap() as *const Map,
                nested_map_ptr
            );
            assert_eq!(
                nested.as_object().unwrap().get("inner").unwrap().as_i64(),
                Some(7)
            );
        }

        let err = root.pointer("/missing").unwrap_err();
        assert_eq!(err.code, ErrorCode::MISSING_PARENT);
        assert!(root.is_identical(&before));
        let err = root.pointer("/items/99").unwrap_err();
        assert_eq!(err.code, ErrorCode::INDEX_OUT_OF_RANGE);
        assert!(root.is_identical(&before));
        assert!(root.pointer_mut("/missing").is_err());
        assert!(root.is_identical(&before));
        assert!(root.pointer_mut("/items/99").is_err());
        assert!(root.is_identical(&before));

        let mut mutable = Map::new();
        mutable.insert("k", ZerxValue::String("v".into()));
        let entry_ptr = mutable.get("k").unwrap() as *const ZerxValue;
        *mutable.get_mut("k").unwrap() = ZerxValue::String("changed".into());
        assert!(std::ptr::eq(entry_ptr, mutable.get("k").unwrap()));
        assert_eq!(mutable.get("k").unwrap().as_str(), Some("changed"));
    }

    // ------------------------------------------------------------------
    // RFC 6901 value access: pointer / pointer_mut
    // ------------------------------------------------------------------

    #[test]
    fn pointer_root_and_empty_key() {
        let root = object_of(&[("", ZerxValue::I64(0)), ("a", ZerxValue::I64(1))]);
        assert_eq!(root.pointer("").unwrap(), &root);
        assert!(
            root.pointer("/").unwrap().is_identical(&ZerxValue::I64(0)),
            "expected identical representation"
        );
        assert!(
            root.pointer("/a").unwrap().is_identical(&ZerxValue::I64(1)),
            "expected identical representation"
        );

        let nested = object_of(&[("", object_of(&[("", ZerxValue::Bool(true))]))]);
        assert!(
            nested
                .pointer("//")
                .unwrap()
                .is_identical(&ZerxValue::Bool(true)),
            "expected identical representation"
        );

        // An empty segment is not a valid array index.
        let arr = ZerxValue::Array(vec![ZerxValue::I64(1)]);
        let err = arr.pointer("/").unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_POINTER);
        assert!(err.path.is_empty());
    }

    #[test]
    fn pointer_decodes_escapes_in_rfc_order_and_unicode_keys() {
        let v = object_of(&[
            ("a/b", ZerxValue::I64(1)),
            ("m~n", ZerxValue::I64(2)),
            ("~1", ZerxValue::I64(3)),
            ("ü/键", ZerxValue::I64(4)),
            ("a~1b", ZerxValue::I64(5)),
        ]);
        assert!(
            v.pointer("/a~1b").unwrap().is_identical(&ZerxValue::I64(1)),
            "expected identical representation"
        );
        assert!(
            v.pointer("/m~0n").unwrap().is_identical(&ZerxValue::I64(2)),
            "expected identical representation"
        );
        // "~01" decodes ~1 first (no match) then ~0→~ giving "~1", not "/".
        assert!(
            v.pointer("/~01").unwrap().is_identical(&ZerxValue::I64(3)),
            "expected identical representation"
        );
        assert!(
            v.pointer("/ü~1键")
                .unwrap()
                .is_identical(&ZerxValue::I64(4)),
            "expected identical representation"
        );
        // The escaped-for-itself key "a~1b" is addressed by escaping the tilde.
        assert!(
            v.pointer("/a~01b")
                .unwrap()
                .is_identical(&ZerxValue::I64(5)),
            "expected identical representation"
        );
    }

    #[test]
    fn pointer_object_keys_stay_literal_for_numeric_segments() {
        let v = object_of(&[
            ("0", ZerxValue::String("zero".into())),
            ("01", ZerxValue::String("leading".into())),
            ("-1", ZerxValue::String("negative".into())),
        ]);
        assert!(
            v.pointer("/0")
                .unwrap()
                .is_identical(&ZerxValue::String("zero".into())),
            "expected identical representation"
        );
        assert!(
            v.pointer("/01")
                .unwrap()
                .is_identical(&ZerxValue::String("leading".into())),
            "expected identical representation"
        );
        assert!(
            v.pointer("/-1")
                .unwrap()
                .is_identical(&ZerxValue::String("negative".into())),
            "expected identical representation"
        );
    }

    #[test]
    fn pointer_navigates_nested_arrays_and_objects() {
        let item = |name: &str| object_of(&[("name", ZerxValue::String(name.into()))]);
        let v = ZerxValue::Object({
            let mut m = Map::new();
            m.insert("items", ZerxValue::Array(vec![item("a"), item("b")]));
            m.insert(
                "matrix",
                ZerxValue::Array(vec![
                    ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::I64(2)]),
                    ZerxValue::Array(vec![ZerxValue::I64(3), ZerxValue::I64(4)]),
                ]),
            );
            m
        });
        assert!(
            v.pointer("/items/1/name")
                .unwrap()
                .is_identical(&ZerxValue::String("b".into())),
            "expected identical representation"
        );
        assert!(
            v.pointer("/matrix/1/0")
                .unwrap()
                .is_identical(&ZerxValue::I64(3)),
            "expected identical representation"
        );
    }

    #[test]
    fn pointer_rejects_malformed_syntax_before_walking() {
        let v = object_of(&[("a", ZerxValue::I64(1))]);
        for bad in ["a/b", "/a~2b", "/a~", "/~", "/a/b~x"] {
            let err = v.pointer(bad).unwrap_err();
            assert_eq!(err.code, ErrorCode::INVALID_POINTER, "{bad}");
            assert!(err.expected.is_none(), "{bad}");
            assert!(err.received.is_none(), "{bad}");
            let mut v2 = v.clone();
            let err = v2.pointer_mut(bad).unwrap_err();
            assert_eq!(err.code, ErrorCode::INVALID_POINTER, "{bad}");
        }
        // The whole pointer is parsed first: a malformed later segment wins
        // over a missing earlier key.
        let err = v.pointer("/missing/~2").unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_POINTER);
        assert!(err.path.is_empty());
    }

    #[test]
    fn pointer_rejects_invalid_array_indices_at_consumed_path() {
        let v = ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::I64(2)]);
        let bad = [
            "01",
            "00",
            "+1",
            "-1",
            "1 ",
            " 1",
            "\t1",
            "\u{0661}",
            "\u{00B2}",
            "x",
            "99999999999999999999999999999999999999",
        ];
        for seg in bad {
            let path = format!("/{seg}");
            let err = v.pointer(&path).unwrap_err();
            assert_eq!(err.code, ErrorCode::INVALID_POINTER, "{seg:?}");
            assert!(err.path.is_empty(), "{seg:?}");
            assert!(err.expected.is_none(), "{seg:?}");
            assert!(err.received.is_none(), "{seg:?}");
        }
        // A malformed index inside a container carries the consumed parent path.
        let nested = object_of(&[("a", ZerxValue::Array(vec![ZerxValue::I64(1)]))]);
        let err = nested.pointer("/a/01").unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_POINTER);
        assert_eq!(err.path, vec!["a".to_string()]);
    }

    #[test]
    fn pointer_reports_out_of_range_missing_key_and_scalar_descent() {
        let v = object_of(&[
            ("arr", ZerxValue::Array(vec![ZerxValue::I64(1)])),
            ("s", ZerxValue::String("x".into())),
            ("inner", object_of(&[("b", ZerxValue::I64(2))])),
        ]);

        let err = v.pointer("/arr/1").unwrap_err();
        assert_eq!(err.code, ErrorCode::INDEX_OUT_OF_RANGE);
        assert_eq!(err.path, vec!["arr".to_string(), "1".to_string()]);
        assert!(err.expected.is_none());
        assert!(err.received.is_none());

        let err = v.pointer("/missing").unwrap_err();
        assert_eq!(err.code, ErrorCode::MISSING_PARENT);
        assert_eq!(err.path, vec!["missing".to_string()]);
        assert_eq!(err.expected.as_deref(), Some("existing parent key"));
        assert_eq!(err.received.as_deref(), Some("missing"));

        let err = v.pointer("/inner/missing").unwrap_err();
        assert_eq!(err.code, ErrorCode::MISSING_PARENT);
        assert_eq!(err.path, vec!["inner".to_string(), "missing".to_string()]);
        assert_eq!(err.expected.as_deref(), Some("existing parent key"));
        assert_eq!(err.received.as_deref(), Some("missing"));

        let err = v.pointer("/s/deeper").unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_PATH);
        assert_eq!(err.path, vec!["s".to_string(), "deeper".to_string()]);
        assert!(err.expected.is_none());
        assert!(err.received.is_none());

        let err = v.pointer("/arr/0/deeper").unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_PATH);
        assert_eq!(
            err.path,
            vec!["arr".to_string(), "0".to_string(), "deeper".to_string()]
        );
    }

    #[test]
    fn pointer_mut_mutates_in_place_and_failure_leaves_tree_unchanged() {
        let mut v = object_of(&[
            (
                "a",
                ZerxValue::Array(vec![object_of(&[("b", ZerxValue::I64(1))])]),
            ),
            ("c", ZerxValue::I64(2)),
        ]);

        *v.pointer_mut("/a/0/b").unwrap() = ZerxValue::I64(9);
        assert!(
            v.pointer("/a/0/b")
                .unwrap()
                .is_identical(&ZerxValue::I64(9)),
            "expected identical representation"
        );
        *v.pointer_mut("").unwrap() = ZerxValue::Bool(true);
        assert!(
            v.is_identical(&ZerxValue::Bool(true)),
            "expected identical representation"
        );

        let mut v = object_of(&[
            (
                "a",
                ZerxValue::Array(vec![object_of(&[("b", ZerxValue::I64(1))])]),
            ),
            ("c", ZerxValue::I64(2)),
        ]);
        let snapshot = v.clone();
        let failures: [(&str, ErrorCode, Vec<&str>); 5] = [
            ("/missing", ErrorCode::MISSING_PARENT, vec!["missing"]),
            ("/a/9", ErrorCode::INDEX_OUT_OF_RANGE, vec!["a", "9"]),
            (
                "/a/0/b/deeper",
                ErrorCode::INVALID_PATH,
                vec!["a", "0", "b", "deeper"],
            ),
            ("/a/01", ErrorCode::INVALID_POINTER, vec!["a"]),
            ("/a/0/b~2", ErrorCode::INVALID_POINTER, vec![]),
        ];
        for (path, code, expected_path) in failures {
            let err = v.pointer_mut(path).unwrap_err();
            assert_eq!(err.code, code, "{path}");
            assert_eq!(
                err.path,
                expected_path
                    .iter()
                    .map(|s| s.to_string())
                    .collect::<Vec<_>>(),
                "{path}"
            );
            assert_eq!(v, snapshot, "{path}");
        }
    }

    fn deep_arrays(depth: usize, leaf: ZerxValue) -> ZerxValue {
        let mut v = leaf;
        for _ in 0..depth {
            v = ZerxValue::Array(vec![v]);
        }
        v
    }

    fn deep_objects(depth: usize, leaf: ZerxValue) -> ZerxValue {
        let mut v = leaf;
        for _ in 0..depth {
            let mut map = Map::new();
            map.insert("k", v);
            v = ZerxValue::Object(map);
        }
        v
    }

    fn test_hash(value: &ZerxValue) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        value.hash(&mut h);
        h.finish()
    }

    #[test]
    fn deep_values_compare_identify_and_hash_without_stack_overflow() {
        on_2mb_thread(|| {
            const DEPTH: usize = 100_000;

            let a = deep_arrays(DEPTH, ZerxValue::Null);
            let b = deep_arrays(DEPTH, ZerxValue::Null);
            assert!(a == b);
            assert!(a.is_identical(&b));
            assert_eq!(test_hash(&a), test_hash(&b));

            let c = deep_arrays(DEPTH, ZerxValue::F64(f64::NAN));
            assert!(a != c);
            assert!(!a.is_identical(&c));
            // Hashing stops descending past its fixed bound, so equality alone
            // decides deep differences; hashing must simply stay safe.
            let _ = test_hash(&c);

            // Iterative teardown so a recursive drop cannot mask the results.
            crate::value::dispose(a);
            crate::value::dispose(b);
            crate::value::dispose(c);

            let d = deep_objects(DEPTH, ZerxValue::I64(1));
            let e = deep_objects(DEPTH, ZerxValue::I64(1));
            assert!(d == e);
            assert!(d.is_identical(&e));
            assert_eq!(test_hash(&d), test_hash(&e));
            let f = deep_objects(DEPTH, ZerxValue::U64(1));
            assert!(d == f);
            assert!(!d.is_identical(&f));
            crate::value::dispose(d);
            crate::value::dispose(e);
            crate::value::dispose(f);
        });
    }

    #[test]
    fn pointer_walks_deep_values_iteratively() {
        on_2mb_thread(|| {
            const DEPTH: usize = 50_000;
            let mut v = ZerxValue::I64(7);
            for _ in 0..DEPTH {
                v = ZerxValue::Array(vec![v]);
            }
            let path = "/0".repeat(DEPTH);
            {
                assert!(
                    v.pointer(&path).unwrap().is_identical(&ZerxValue::I64(7)),
                    "expected identical representation"
                );
                *v.pointer_mut(&path).unwrap() = ZerxValue::I64(8);
                assert!(
                    v.pointer(&path).unwrap().is_identical(&ZerxValue::I64(8)),
                    "expected identical representation"
                );
                let over = format!("{path}/0");
                assert_eq!(v.pointer(&over).unwrap_err().code, ErrorCode::INVALID_PATH);
            }
            crate::value::dispose(v);
        });
    }
}
