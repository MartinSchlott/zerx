// ZerxError is intentionally structured for rich diagnostics; boxing it
// everywhere would worsen ergonomics for callers who always handle the Ok path.
#![allow(clippy::result_large_err)]

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;

use crate::schema::{
    ArrayBody, ArrayRest, BuilderInner, DiscriminantKey, DiscriminatedUnionBody,
    DiscriminatorState, Extras, ObjectBody, Schema, SchemaKind, Validator, MAX_PARSE_DEPTH,
};
use crate::value::{dispose, value_depth};
use crate::{ErrorCode, ZerxError, ZerxValue};

// ---------------------------------------------------------------------------
// Open error-code catalogue (no edit to error.rs)
// ---------------------------------------------------------------------------

impl ErrorCode {
    pub const STRING_TOO_SHORT: ErrorCode = ErrorCode::new("string_too_short");
    pub const STRING_TOO_LONG: ErrorCode = ErrorCode::new("string_too_long");
    pub const PATTERN_MISMATCH: ErrorCode = ErrorCode::new("pattern_mismatch");
    pub const PATTERN_INVALID: ErrorCode = ErrorCode::new("pattern_invalid");
    pub const INVALID_EMAIL: ErrorCode = ErrorCode::new("invalid_email");
    pub const INVALID_UUID: ErrorCode = ErrorCode::new("invalid_uuid");
    pub const NUMBER_TOO_SMALL: ErrorCode = ErrorCode::new("number_too_small");
    pub const NUMBER_TOO_LARGE: ErrorCode = ErrorCode::new("number_too_large");
    pub const NOT_INTEGER: ErrorCode = ErrorCode::new("not_integer");
    pub const INVALID_ENUM_VALUE: ErrorCode = ErrorCode::new("invalid_enum_value");
    pub const UNKNOWN_PROPERTY: ErrorCode = ErrorCode::new("unknown_property");
    pub const ARRAY_TOO_SHORT: ErrorCode = ErrorCode::new("array_too_short");
    pub const ARRAY_TOO_LONG: ErrorCode = ErrorCode::new("array_too_long");
    pub const ARRAY_NOT_UNIQUE: ErrorCode = ErrorCode::new("array_not_unique");
    pub const TUPLE_LENGTH_MISMATCH: ErrorCode = ErrorCode::new("tuple_length_mismatch");
    pub const INVALID_LITERAL: ErrorCode = ErrorCode::new("invalid_literal");
    pub const INVALID_DISCRIMINANT: ErrorCode = ErrorCode::new("invalid_discriminant");
    pub const INVALID_DISCRIMINATED_UNION: ErrorCode =
        ErrorCode::new("invalid_discriminated_union");
    pub const ONE_OF_AMBIGUOUS: ErrorCode = ErrorCode::new("one_of_ambiguous");
    pub const INVALID_URI: ErrorCode = ErrorCode::new("invalid_uri");
    pub const INVALID_URL: ErrorCode = ErrorCode::new("invalid_url");
}

// ---------------------------------------------------------------------------
// Shared type diagnostics
// ---------------------------------------------------------------------------

pub(crate) fn type_tag(value: &ZerxValue) -> &'static str {
    match value {
        ZerxValue::Null => "null",
        ZerxValue::Bool(_) => "boolean",
        ZerxValue::I64(_)
        | ZerxValue::U64(_)
        | ZerxValue::I128(_)
        | ZerxValue::U128(_)
        | ZerxValue::F64(_) => "number",
        ZerxValue::String(_) => "string",
        ZerxValue::Bytes(_) => "bytes",
        ZerxValue::Array(_) => "array",
        ZerxValue::Object(_) => "object",
    }
}

fn numeric_as_f64(value: &ZerxValue) -> Option<f64> {
    match value {
        ZerxValue::I64(n) => Some(*n as f64),
        ZerxValue::U64(n) => Some(*n as f64),
        ZerxValue::I128(n) => Some(*n as f64),
        ZerxValue::U128(n) => Some(*n as f64),
        ZerxValue::F64(n) => Some(*n),
        _ => None,
    }
}

fn type_mismatch(expected: &str, value: &ZerxValue) -> ZerxError {
    ZerxError::new(ErrorCode::TYPE_MISMATCH, format!("expected {expected}"))
        .expected(expected)
        .received(type_tag(value))
}

// ---------------------------------------------------------------------------
// Public built-in validators (Send + Sync, Arc-backed in compiled nodes)
// ---------------------------------------------------------------------------

pub(crate) struct MinLength(pub usize);
pub(crate) struct MaxLength(pub usize);

impl Validator for MinLength {
    fn validate(&self, value: &ZerxValue) -> Result<(), ZerxError> {
        if let ZerxValue::String(s) = value {
            if s.chars().count() < self.0 {
                return Err(ZerxError::new(
                    ErrorCode::STRING_TOO_SHORT,
                    format!("string length is less than minimum {}", self.0),
                ));
            }
        }
        Ok(())
    }

    fn json_schema(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        m.insert("minLength".to_owned(), serde_json::Value::from(self.0));
        m
    }

    fn native_schema(&self) -> Option<ZerxValue> {
        let mut m = crate::Map::new();
        m.insert("minLength", ZerxValue::U64(self.0 as u64));
        Some(ZerxValue::Object(m))
    }
}

impl Validator for MaxLength {
    fn validate(&self, value: &ZerxValue) -> Result<(), ZerxError> {
        if let ZerxValue::String(s) = value {
            if s.chars().count() > self.0 {
                return Err(ZerxError::new(
                    ErrorCode::STRING_TOO_LONG,
                    format!("string length exceeds maximum {}", self.0),
                ));
            }
        }
        Ok(())
    }

    fn json_schema(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        m.insert("maxLength".to_owned(), serde_json::Value::from(self.0));
        m
    }

    fn native_schema(&self) -> Option<ZerxValue> {
        let mut m = crate::Map::new();
        m.insert("maxLength", ZerxValue::U64(self.0 as u64));
        Some(ZerxValue::Object(m))
    }
}

enum PatternState {
    Ok(regex::Regex),
    Invalid(String),
}

pub(crate) struct Pattern {
    source: String,
    compiled: PatternState,
}

impl Pattern {
    fn new(source: impl Into<String>) -> Self {
        let source = source.into();
        let compiled = match crate::ecma_regex::compile(&source) {
            Ok(re) => PatternState::Ok(re),
            Err(e) => PatternState::Invalid(e.to_string()),
        };
        Pattern { source, compiled }
    }
}

impl Validator for Pattern {
    fn validate(&self, value: &ZerxValue) -> Result<(), ZerxError> {
        if let ZerxValue::String(s) = value {
            match &self.compiled {
                PatternState::Invalid(err) => {
                    return Err(ZerxError::new(
                        ErrorCode::PATTERN_INVALID,
                        format!("pattern is invalid: {err}"),
                    ));
                }
                PatternState::Ok(re) => {
                    if !re.is_match(s) {
                        return Err(ZerxError::new(
                            ErrorCode::PATTERN_MISMATCH,
                            "string does not match pattern",
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn json_schema(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        m.insert(
            "pattern".to_owned(),
            serde_json::Value::String(self.source.clone()),
        );
        m
    }

    fn native_schema(&self) -> Option<ZerxValue> {
        let mut m = crate::Map::new();
        m.insert("pattern", ZerxValue::String(self.source.clone()));
        Some(ZerxValue::Object(m))
    }
}

pub(crate) struct Email;

pub(crate) fn is_valid_email(s: &str) -> bool {
    let at = match s.find('@') {
        Some(i) => i,
        None => return false,
    };
    let local = &s[..at];
    let rest = &s[at + 1..];
    if local.is_empty() || local.contains('@') || local.contains(char::is_whitespace) {
        return false;
    }
    let dot = match rest.rfind('.') {
        Some(i) => i,
        None => return false,
    };
    let domain = &rest[..dot];
    let tld = &rest[dot + 1..];
    !domain.is_empty()
        && !tld.is_empty()
        && !domain.contains('@')
        && !domain.contains(char::is_whitespace)
        && !tld.contains('@')
        && !tld.contains(char::is_whitespace)
}

impl Validator for Email {
    fn validate(&self, value: &ZerxValue) -> Result<(), ZerxError> {
        if let ZerxValue::String(s) = value {
            if !is_valid_email(s) {
                return Err(ZerxError::new(
                    ErrorCode::INVALID_EMAIL,
                    "string is not a valid email address",
                ));
            }
        }
        Ok(())
    }

    fn json_schema(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        m.insert(
            "format".to_owned(),
            serde_json::Value::String("email".to_owned()),
        );
        m
    }

    fn native_schema(&self) -> Option<ZerxValue> {
        let mut m = crate::Map::new();
        m.insert("format", ZerxValue::String("email".to_owned()));
        Some(ZerxValue::Object(m))
    }
}

pub(crate) struct Uuid;

pub(crate) fn is_valid_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 36 {
        return false;
    }
    for (i, &byte) in b.iter().enumerate() {
        if i == 8 || i == 13 || i == 18 || i == 23 {
            if byte != b'-' {
                return false;
            }
        } else if !byte.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

impl Validator for Uuid {
    fn validate(&self, value: &ZerxValue) -> Result<(), ZerxError> {
        if let ZerxValue::String(s) = value {
            if !is_valid_uuid(s) {
                return Err(ZerxError::new(
                    ErrorCode::INVALID_UUID,
                    "string is not a valid UUID",
                ));
            }
        }
        Ok(())
    }

    fn json_schema(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        m.insert(
            "format".to_owned(),
            serde_json::Value::String("uuid".to_owned()),
        );
        m
    }

    fn native_schema(&self) -> Option<ZerxValue> {
        let mut m = crate::Map::new();
        m.insert("format", ZerxValue::String("uuid".to_owned()));
        Some(ZerxValue::Object(m))
    }
}

// ---------------------------------------------------------------------------
// Exact numeric bounds
// ---------------------------------------------------------------------------

/// A `minimum`/`maximum` bound. Integer bounds are held and compared exactly
/// against every numeric value, with no rounding through `f64`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NumberBound(pub(crate) BoundRepr);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum BoundRepr {
    Int { neg: bool, mag: u128 },
    Float(f64),
}

impl NumberBound {
    pub(crate) fn int(neg: bool, mag: u128) -> Self {
        NumberBound(BoundRepr::Int {
            neg: neg && mag != 0,
            mag,
        })
    }

    pub(crate) fn to_zerx(self) -> ZerxValue {
        match self.0 {
            BoundRepr::Int { neg, mag } => {
                if neg {
                    if mag == i128::MIN.unsigned_abs() {
                        ZerxValue::I128(i128::MIN)
                    } else {
                        ZerxValue::I128(-(mag as i128))
                    }
                } else if mag <= i128::MAX as u128 {
                    ZerxValue::I128(mag as i128)
                } else {
                    ZerxValue::U128(mag)
                }
            }
            BoundRepr::Float(x) => ZerxValue::F64(x),
        }
    }

    pub(crate) fn from_zerx(value: &ZerxValue) -> Option<Self> {
        match *value {
            ZerxValue::I64(n) => Some(NumberBound::int(n < 0, (n as i128).unsigned_abs())),
            ZerxValue::U64(n) => Some(NumberBound::int(false, n as u128)),
            ZerxValue::I128(n) => Some(NumberBound::int(n < 0, n.unsigned_abs())),
            ZerxValue::U128(n) => Some(NumberBound::int(false, n)),
            ZerxValue::F64(x) => Some(NumberBound(BoundRepr::Float(x))),
            _ => None,
        }
    }
}

macro_rules! bound_from_signed {
    ($($t:ty),*) => {$(
        impl From<$t> for NumberBound {
            fn from(n: $t) -> Self {
                NumberBound::int(n < 0, (n as i128).unsigned_abs())
            }
        }
    )*};
}
macro_rules! bound_from_unsigned {
    ($($t:ty),*) => {$(
        impl From<$t> for NumberBound {
            fn from(n: $t) -> Self {
                NumberBound::int(false, n as u128)
            }
        }
    )*};
}
bound_from_signed!(i8, i16, i32, i64, i128, isize);
bound_from_unsigned!(u8, u16, u32, u64, u128, usize);

impl From<f64> for NumberBound {
    fn from(n: f64) -> Self {
        NumberBound(BoundRepr::Float(n))
    }
}

impl From<f32> for NumberBound {
    fn from(n: f32) -> Self {
        NumberBound(BoundRepr::Float(n as f64))
    }
}

impl std::fmt::Display for NumberBound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            BoundRepr::Int { neg, mag } => write!(f, "{}{mag}", if neg { "-" } else { "" }),
            BoundRepr::Float(x) => write!(f, "{x}"),
        }
    }
}

fn cmp_int((an, am): (bool, u128), (bn, bm): (bool, u128)) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (an, bn) {
        (false, false) => am.cmp(&bm),
        (true, true) => bm.cmp(&am),
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
    }
}

fn cmp_float_int(f: f64, b: (bool, u128)) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    if f.is_nan() {
        return None;
    }
    let fl = f.floor();
    const TWO_128: f64 = 340_282_366_920_938_463_463_374_607_431_768_211_456.0;
    if fl >= TWO_128 {
        return Some(Ordering::Greater);
    }
    if fl <= -TWO_128 {
        return Some(Ordering::Less);
    }
    let mag = fl.abs() as u128;
    let ord = cmp_int((fl < 0.0 && mag != 0, mag), b);
    if f == fl {
        Some(ord)
    } else if ord == Ordering::Less {
        Some(Ordering::Less)
    } else {
        Some(Ordering::Greater)
    }
}

pub(crate) fn value_int_form(value: &ZerxValue) -> Option<(bool, u128)> {
    let (neg, mag) = match *value {
        ZerxValue::I64(n) => (n < 0, (n as i128).unsigned_abs()),
        ZerxValue::U64(n) => (false, n as u128),
        ZerxValue::I128(n) => (n < 0, n.unsigned_abs()),
        ZerxValue::U128(n) => (false, n),
        _ => return None,
    };
    Some((neg && mag != 0, mag))
}

pub(crate) fn cmp_to_bound(value: &ZerxValue, bound: &BoundRepr) -> Option<std::cmp::Ordering> {
    match (value_int_form(value), value, *bound) {
        (Some(v), _, BoundRepr::Int { neg, mag }) => Some(cmp_int(v, (neg, mag))),
        (Some(v), _, BoundRepr::Float(b)) => cmp_float_int(b, v).map(|o| o.reverse()),
        (None, ZerxValue::F64(f), BoundRepr::Int { neg, mag }) => cmp_float_int(*f, (neg, mag)),
        (None, ZerxValue::F64(f), BoundRepr::Float(b)) => f.partial_cmp(&b),
        _ => None,
    }
}

/// Exact numeric comparison of two schema numeric values for export bound
/// tightening. Returns None if either is not a finite number.
pub(crate) fn compare_numeric(a: &ZerxValue, b: &ZerxValue) -> Option<std::cmp::Ordering> {
    let bound = NumberBound::from_zerx(b)?;
    if let ZerxValue::F64(x) = b {
        if !x.is_finite() {
            return None;
        }
    }
    if let ZerxValue::F64(x) = a {
        if !x.is_finite() {
            return None;
        }
    }
    cmp_to_bound(a, &bound.0)
}

pub(crate) struct MinValue(pub(crate) NumberBound);
pub(crate) struct MaxValue(pub(crate) NumberBound);
pub(crate) struct IntValidator;

impl Validator for MinValue {
    fn validate(&self, value: &ZerxValue) -> Result<(), ZerxError> {
        if numeric_as_f64(value).is_some()
            && !matches!(
                cmp_to_bound(value, &self.0 .0),
                Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
            )
        {
            return Err(ZerxError::new(
                ErrorCode::NUMBER_TOO_SMALL,
                format!("number is less than minimum {}", self.0),
            ));
        }
        Ok(())
    }

    fn json_schema(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        if let Some(n) = bound_json(&self.0 .0, true) {
            m.insert("minimum".to_owned(), serde_json::Value::Number(n));
        }
        m
    }

    fn native_schema(&self) -> Option<ZerxValue> {
        let mut m = crate::Map::new();
        m.insert("minimum", self.0.to_zerx());
        Some(ZerxValue::Object(m))
    }

    fn accepts_nothing(&self) -> bool {
        matches!(self.0 .0, BoundRepr::Float(x) if x.is_nan() || x == f64::INFINITY)
    }
}

impl Validator for MaxValue {
    fn validate(&self, value: &ZerxValue) -> Result<(), ZerxError> {
        if numeric_as_f64(value).is_some()
            && !matches!(
                cmp_to_bound(value, &self.0 .0),
                Some(std::cmp::Ordering::Less | std::cmp::Ordering::Equal)
            )
        {
            return Err(ZerxError::new(
                ErrorCode::NUMBER_TOO_LARGE,
                format!("number exceeds maximum {}", self.0),
            ));
        }
        Ok(())
    }

    fn json_schema(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        if let Some(n) = bound_json(&self.0 .0, false) {
            m.insert("maximum".to_owned(), serde_json::Value::Number(n));
        }
        m
    }

    fn native_schema(&self) -> Option<ZerxValue> {
        let mut m = crate::Map::new();
        m.insert("maximum", self.0.to_zerx());
        Some(ZerxValue::Object(m))
    }

    fn accepts_nothing(&self) -> bool {
        matches!(self.0 .0, BoundRepr::Float(x) if x.is_nan() || x == f64::NEG_INFINITY)
    }
}

impl Validator for IntValidator {
    fn validate(&self, value: &ZerxValue) -> Result<(), ZerxError> {
        match value {
            ZerxValue::I64(_) | ZerxValue::U64(_) | ZerxValue::I128(_) | ZerxValue::U128(_) => {
                Ok(())
            }
            ZerxValue::F64(n) => {
                if n.fract() == 0.0 {
                    Ok(())
                } else {
                    Err(ZerxError::new(
                        ErrorCode::NOT_INTEGER,
                        "number is not an integer",
                    ))
                }
            }
            // The number type gate runs first; a non-number never reaches this
            // validator in normal validation.
            _ => Ok(()),
        }
    }

    fn json_schema(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        m.insert(
            "type".to_owned(),
            serde_json::Value::String("integer".to_owned()),
        );
        m
    }

    fn native_schema(&self) -> Option<ZerxValue> {
        let mut m = crate::Map::new();
        m.insert("type", ZerxValue::String("integer".to_owned()));
        Some(ZerxValue::Object(m))
    }
}

fn bound_json(bound: &BoundRepr, toward_larger: bool) -> Option<serde_json::Number> {
    match *bound {
        BoundRepr::Float(x) => serde_json::Number::from_f64(x),
        BoundRepr::Int { neg: false, mag } => match u64::try_from(mag) {
            Ok(u) => Some(u.into()),
            Err(_) => strict_float(false, mag, toward_larger),
        },
        BoundRepr::Int { neg: true, mag } if mag <= i64::MIN.unsigned_abs() as u128 => {
            Some(((-(mag as i128)) as i64).into())
        }
        BoundRepr::Int { neg: true, mag } => strict_float(true, mag, toward_larger),
    }
}

fn strict_float(neg: bool, mag: u128, toward_larger: bool) -> Option<serde_json::Number> {
    use std::cmp::Ordering;
    let mut f = mag as f64;
    if neg {
        f = -f;
    }
    loop {
        match cmp_float_int(f, (neg, mag))? {
            Ordering::Less if toward_larger => f = f.next_up(),
            Ordering::Greater if !toward_larger => f = f.next_down(),
            _ => break,
        }
    }
    serde_json::Number::from_f64(f)
}

pub(crate) struct ArrayMinLength(pub usize);
pub(crate) struct ArrayMaxLength(pub usize);
pub(crate) struct UniqueItems;

impl Validator for ArrayMinLength {
    fn validate(&self, value: &ZerxValue) -> Result<(), ZerxError> {
        if let ZerxValue::Array(a) = value {
            if a.len() < self.0 {
                return Err(ZerxError::new(
                    ErrorCode::ARRAY_TOO_SHORT,
                    format!("array length {} is less than minimum {}", a.len(), self.0),
                ));
            }
        }
        Ok(())
    }

    fn json_schema(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        m.insert("minItems".to_owned(), serde_json::Value::from(self.0));
        m
    }

    fn native_schema(&self) -> Option<ZerxValue> {
        let mut m = crate::Map::new();
        m.insert("minItems", ZerxValue::U64(self.0 as u64));
        Some(ZerxValue::Object(m))
    }
}

impl Validator for ArrayMaxLength {
    fn validate(&self, value: &ZerxValue) -> Result<(), ZerxError> {
        if let ZerxValue::Array(a) = value {
            if a.len() > self.0 {
                return Err(ZerxError::new(
                    ErrorCode::ARRAY_TOO_LONG,
                    format!("array length {} exceeds maximum {}", a.len(), self.0),
                ));
            }
        }
        Ok(())
    }

    fn json_schema(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        m.insert("maxItems".to_owned(), serde_json::Value::from(self.0));
        m
    }

    fn native_schema(&self) -> Option<ZerxValue> {
        let mut m = crate::Map::new();
        m.insert("maxItems", ZerxValue::U64(self.0 as u64));
        Some(ZerxValue::Object(m))
    }
}

impl Validator for UniqueItems {
    fn validate(&self, value: &ZerxValue) -> Result<(), ZerxError> {
        let items = match value {
            ZerxValue::Array(a) => a,
            _ => return Ok(()),
        };
        match first_duplicate(items) {
            Some((i, j)) => Err(ZerxError::new(
                ErrorCode::ARRAY_NOT_UNIQUE,
                format!("array items at index {i} and {j} are equal"),
            )
            .at(vec![j.to_string()])),
            None => Ok(()),
        }
    }

    fn json_schema(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        m.insert("uniqueItems".to_owned(), serde_json::Value::Bool(true));
        m
    }

    fn native_schema(&self) -> Option<ZerxValue> {
        let mut m = crate::Map::new();
        m.insert("uniqueItems", ZerxValue::Bool(true));
        Some(ZerxValue::Object(m))
    }
}

// ---------------------------------------------------------------------------
// Builder newtypes and conversions
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub struct AnySchema(Schema);
#[derive(Clone)]
pub struct StringSchema(Schema);
#[derive(Clone)]
pub struct NumberSchema(Schema);
/// Builder for `boolean` schemas.
///
/// ```compile_fail
/// use zerx::boolean;
/// let _ = boolean().min(3);   // ERROR: no method `min` on BooleanSchema
/// ```
#[derive(Clone)]
pub struct BooleanSchema(Schema);
#[derive(Clone)]
pub struct EnumSchema(Schema);
#[derive(Clone)]
pub struct NullSchema(Schema);
#[derive(Clone)]
pub struct ObjectSchema(Schema);
#[derive(Clone)]
pub struct ArraySchema(Schema);
#[derive(Clone)]
pub struct RecordSchema(Schema);
#[derive(Clone)]
pub struct TupleSchema(Schema);
#[derive(Clone)]
pub struct UnionSchema(Schema);
#[derive(Clone)]
pub struct DiscriminatedUnionSchema(Schema);
#[derive(Clone)]
pub struct LiteralSchema(Schema);
/// Builder for `buffer` schemas. Accepts only `ZerxValue::Bytes` (no coercion).
///
/// ```compile_fail
/// use zerx::buffer;
/// let _ = buffer().min(3);   // ERROR: no method `min` on BufferSchema
/// ```
#[derive(Clone)]
pub struct BufferSchema(Schema);
/// Builder for `uri` schemas. Validates the RFC 3986 scheme/path structure.
///
/// ```compile_fail
/// use zerx::uri;
/// let _ = uri().min(3);   // ERROR: no method `min` on UriSchema
/// ```
#[derive(Clone)]
pub struct UriSchema(Schema);
/// Builder for `url` schemas. Validates HTTP/HTTPS URL structure.
///
/// ```compile_fail
/// use zerx::url;
/// let _ = url().min(3);   // ERROR: no method `min` on UrlSchema
/// ```
#[derive(Clone)]
pub struct UrlSchema(Schema);
/// Builder for `json` schemas. Accepts any serde-bridgeable value; identity parse.
///
/// ```compile_fail
/// use zerx::json;
/// let _ = json().min(3);   // ERROR: no method `min` on JsonSchema
/// ```
#[derive(Clone)]
pub struct JsonSchema(Schema);
/// Builder for `jsonschema` schemas. Accepts only `ZerxValue::Object`; any other
/// variant fails with `TYPE_MISMATCH` (`expected` = `object`). Identity parse.
///
/// ```compile_fail
/// use zerx::jsonschema;
/// let _ = jsonschema().min(3);   // ERROR: no method `min` on JsonschemaSchema
/// ```
#[derive(Clone)]
pub struct JsonschemaSchema(Schema);

macro_rules! builder_impls {
    ($($ty:ident),* $(,)?) => {$(
        impl BuilderInner for $ty {
            fn schema_mut(&mut self) -> &mut Schema { &mut self.0 }
        }
        impl From<$ty> for Schema {
            fn from(b: $ty) -> Schema { b.0 }
        }
    )*};
}
builder_impls!(
    AnySchema,
    StringSchema,
    NumberSchema,
    BooleanSchema,
    EnumSchema,
    NullSchema,
    ObjectSchema,
    ArraySchema,
    RecordSchema,
    TupleSchema,
    UnionSchema,
    DiscriminatedUnionSchema,
    LiteralSchema,
    BufferSchema,
    UriSchema,
    UrlSchema,
    JsonSchema,
    JsonschemaSchema,
);

// ---------------------------------------------------------------------------
// Inherent methods
// ---------------------------------------------------------------------------

impl StringSchema {
    pub fn min(mut self, n: usize) -> Self {
        self.0.validators.push(Arc::new(MinLength(n)));
        self
    }

    pub fn max(mut self, n: usize) -> Self {
        self.0.validators.push(Arc::new(MaxLength(n)));
        self
    }

    pub fn regex(mut self, pattern: impl Into<String>) -> Self {
        self.0.validators.push(Arc::new(Pattern::new(pattern)));
        self
    }

    pub fn pattern(self, p: impl Into<String>) -> Self {
        self.regex(p)
    }

    pub fn email(mut self) -> Self {
        self.0.validators.push(Arc::new(Email));
        self
    }

    pub fn uuid(mut self) -> Self {
        self.0.validators.push(Arc::new(Uuid));
        self
    }

    pub fn multiline(mut self, lines: u32) -> Self {
        self.0
            .modifiers
            .meta
            .insert("x-ui-multiline", ZerxValue::U64(lines as u64));
        self
    }
}

impl NumberSchema {
    pub fn min(self, n: impl Into<f64>) -> Self {
        self.min_bound(n.into())
    }

    pub fn min_bound(mut self, n: impl Into<NumberBound>) -> Self {
        self.0.validators.push(Arc::new(MinValue(n.into())));
        self
    }

    pub fn max(self, n: impl Into<f64>) -> Self {
        self.max_bound(n.into())
    }

    pub fn max_bound(mut self, n: impl Into<NumberBound>) -> Self {
        self.0.validators.push(Arc::new(MaxValue(n.into())));
        self
    }

    /// Require an integer value: integer variants and integral `f64` values.
    pub fn int(mut self) -> Self {
        if let SchemaKind::Number { integer } = &mut self.0.kind {
            *integer = true;
        }
        // The validator runs in builder call order, as in zerx 3, so a bound
        // added before `.int()` keeps its old precedence.
        self.0.validators.push(Arc::new(IntValidator));
        self
    }
}

impl ObjectSchema {
    /// Closed extras without parse-time stripping: check and parse both reject
    /// unknown keys.
    pub fn strict(mut self) -> Self {
        if let SchemaKind::Object(ref mut body) = self.0.kind {
            body.extras = Extras::Closed;
            body.strip = false;
        }
        self
    }

    /// Open extras; any extra value is retained and checked within the
    /// vocabulary domain.
    pub fn passthrough(mut self) -> Self {
        if let SchemaKind::Object(ref mut body) = self.0.kind {
            body.extras = Extras::Open;
            body.strip = false;
        }
        self
    }

    /// Closed extras with parse-time stripping. Check still rejects unknown
    /// keys because it never observes the parse-time choice.
    pub fn strip(mut self) -> Self {
        if let SchemaKind::Object(ref mut body) = self.0.kind {
            body.extras = Extras::Closed;
            body.strip = true;
        }
        self
    }

    /// Validate and retain extra properties against the supplied schema.
    pub fn additional_properties(mut self, schema: impl Into<Schema>) -> Self {
        if let SchemaKind::Object(ref mut body) = self.0.kind {
            body.extras = Extras::Schema(Box::new(schema.into()));
            body.strip = false;
        }
        self
    }

    pub fn partial(mut self) -> Self {
        if let SchemaKind::Object(ref mut body) = self.0.kind {
            body.all_optional = true;
        }
        self
    }

    pub fn extend<I, K>(mut self, fields: I) -> Self
    where
        I: IntoIterator<Item = (K, Schema)>,
        K: Into<String>,
    {
        if let SchemaKind::Object(ref mut body) = self.0.kind {
            for (k, v) in fields.into_iter().map(|(k, v)| (k.into(), v)) {
                if let Some(entry) = body.shape.iter_mut().find(|(key, _)| key == &k) {
                    entry.1 = v;
                } else {
                    body.shape.push((k, v));
                }
            }
        }
        self
    }

    pub fn omit<I, K>(mut self, keys: I) -> Self
    where
        I: IntoIterator<Item = K>,
        K: Into<String>,
    {
        if let SchemaKind::Object(ref mut body) = self.0.kind {
            let drop: Vec<String> = keys.into_iter().map(|k| k.into()).collect();
            body.shape.retain(|(k, _)| !drop.contains(k));
        }
        self
    }

    pub fn omit_read_only(mut self) -> Self {
        if let SchemaKind::Object(ref mut body) = self.0.kind {
            body.shape.retain(|(_, fs)| !fs.modifiers.read_only);
        }
        self
    }

    pub fn omit_write_only(mut self) -> Self {
        if let SchemaKind::Object(ref mut body) = self.0.kind {
            body.shape.retain(|(_, fs)| !fs.modifiers.write_only);
        }
        self
    }

    pub fn strip_only<I, K>(mut self, keys: I) -> Self
    where
        I: IntoIterator<Item = K>,
        K: Into<String>,
    {
        if let SchemaKind::Object(ref mut body) = self.0.kind {
            for k in keys.into_iter().map(|k| k.into()) {
                if !body.prestrip_keys.contains(&k) {
                    body.prestrip_keys.push(k);
                }
            }
        }
        self
    }

    pub fn strip_read_only(mut self) -> Self {
        if let SchemaKind::Object(ref mut body) = self.0.kind {
            body.prestrip_read_only = true;
        }
        self
    }

    pub fn strip_write_only(mut self) -> Self {
        if let SchemaKind::Object(ref mut body) = self.0.kind {
            body.prestrip_write_only = true;
        }
        self
    }
}

impl ArraySchema {
    pub fn min(mut self, n: usize) -> Self {
        self.0.validators.push(Arc::new(ArrayMinLength(n)));
        self
    }

    pub fn max(mut self, n: usize) -> Self {
        self.0.validators.push(Arc::new(ArrayMaxLength(n)));
        self
    }

    pub fn unique_items(mut self) -> Self {
        self.0.validators.push(Arc::new(UniqueItems));
        self
    }

    pub fn prefix_items<I: IntoIterator<Item = Schema>>(mut self, prefix: I) -> Self {
        if let SchemaKind::Array(ref mut body) = self.0.kind {
            body.prefix = prefix.into_iter().collect();
        }
        self
    }

    /// Closes the array after its prefix; shorter arrays stay valid.
    ///
    /// zerx reads the exported schema of such an array back as an exact tuple.
    /// For a schema that keeps its meaning through export and import, set `min`
    /// and `max` both to the prefix length, or use [`tuple()`].
    pub fn closed_items(mut self) -> Self {
        if let SchemaKind::Array(ref mut body) = self.0.kind {
            body.rest = ArrayRest::Closed;
        }
        self
    }

    pub fn open_items(mut self) -> Self {
        if let SchemaKind::Array(ref mut body) = self.0.kind {
            body.rest = ArrayRest::Open;
        }
        self
    }
}

impl TupleSchema {
    pub fn unique_items(mut self) -> Self {
        self.0.validators.push(Arc::new(UniqueItems));
        self
    }
}

// ---------------------------------------------------------------------------
// Constructors
// ---------------------------------------------------------------------------

pub fn any() -> AnySchema {
    AnySchema(Schema::new(SchemaKind::Any))
}

pub fn string() -> StringSchema {
    StringSchema(Schema::new(SchemaKind::String))
}

pub fn number() -> NumberSchema {
    NumberSchema(Schema::new(SchemaKind::Number { integer: false }))
}

pub fn boolean() -> BooleanSchema {
    BooleanSchema(Schema::new(SchemaKind::Boolean))
}

pub fn enumerate<I, S>(values: I) -> EnumSchema
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let set: Vec<String> = values.into_iter().map(Into::into).collect();
    EnumSchema(Schema::new(SchemaKind::Enum(set)))
}

pub fn null() -> NullSchema {
    NullSchema(Schema::new(SchemaKind::Null))
}

pub fn object<I, K>(fields: I) -> ObjectSchema
where
    I: IntoIterator<Item = (K, Schema)>,
    K: Into<String>,
{
    let mut shape: Vec<(String, Schema)> = Vec::new();
    for (k, v) in fields.into_iter().map(|(k, v)| (k.into(), v)) {
        if let Some(entry) = shape.iter_mut().find(|(key, _)| key == &k) {
            entry.1 = v;
        } else {
            shape.push((k, v));
        }
    }
    let body = ObjectBody {
        shape,
        extras: Extras::Closed,
        strip: false,
        all_optional: false,
        prestrip_keys: Vec::new(),
        prestrip_read_only: false,
        prestrip_write_only: false,
    };
    ObjectSchema(Schema::new(SchemaKind::Object(body)))
}

pub fn array(item: impl Into<Schema>) -> ArraySchema {
    ArraySchema(Schema::new(SchemaKind::Array(ArrayBody {
        prefix: Vec::new(),
        rest: ArrayRest::Schema(Box::new(item.into())),
    })))
}

pub(crate) fn array_closed() -> ArraySchema {
    ArraySchema(Schema::new(SchemaKind::Array(ArrayBody {
        prefix: Vec::new(),
        rest: ArrayRest::Closed,
    })))
}

pub(crate) fn array_open() -> ArraySchema {
    ArraySchema(Schema::new(SchemaKind::Array(ArrayBody {
        prefix: Vec::new(),
        rest: ArrayRest::Open,
    })))
}

pub fn record(value: impl Into<Schema>) -> RecordSchema {
    RecordSchema(Schema::new(SchemaKind::Record(Box::new(value.into()))))
}

pub fn tuple<I>(items: I) -> TupleSchema
where
    I: IntoIterator<Item = Schema>,
{
    TupleSchema(Schema::new(SchemaKind::Tuple(items.into_iter().collect())))
}

pub fn union<I>(variants: I) -> UnionSchema
where
    I: IntoIterator<Item = Schema>,
{
    UnionSchema(Schema::new(SchemaKind::Union(
        variants.into_iter().collect(),
    )))
}

pub(crate) fn one_of<I>(variants: I) -> Schema
where
    I: IntoIterator<Item = Schema>,
{
    Schema::new(SchemaKind::OneOf(variants.into_iter().collect()))
}

pub fn discriminated_union<K, I>(key: K, variants: I) -> DiscriminatedUnionSchema
where
    K: Into<String>,
    I: IntoIterator<Item = Schema>,
{
    let key: String = key.into();
    let variants: Vec<Schema> = variants.into_iter().collect();
    let state = build_discriminator_state(&key, &variants);
    DiscriminatedUnionSchema(Schema::new(SchemaKind::DiscriminatedUnion(
        DiscriminatedUnionBody {
            key,
            variants,
            state,
        },
    )))
}

pub(crate) fn build_discriminator_state(key: &str, variants: &[Schema]) -> DiscriminatorState {
    let mut map = std::collections::HashMap::new();
    let mut allowed = Vec::new();

    for (index, variant) in variants.iter().enumerate() {
        let body = match &variant.kind {
            SchemaKind::Object(b) => b,
            _ => {
                return DiscriminatorState::Invalid(format!(
                    "variant {} is not an object schema",
                    index
                ));
            }
        };
        let field_schema = match body.shape.iter().find(|(k, _)| k == key) {
            Some((_, s)) => s,
            None => {
                return DiscriminatorState::Invalid(format!(
                    "variant {} is missing discriminator field '{}'",
                    index, key
                ));
            }
        };
        let constant = match &field_schema.kind {
            SchemaKind::Literal(c) => c,
            _ => {
                return DiscriminatorState::Invalid(format!(
                    "variant {}: discriminator field '{}' is not a literal",
                    index, key
                ));
            }
        };
        if field_schema.modifiers.optional {
            return DiscriminatorState::Invalid(format!(
                "variant {}: discriminator field '{}' must not be optional",
                index, key
            ));
        }
        if field_schema.modifiers.default.is_some() {
            return DiscriminatorState::Invalid(format!(
                "variant {}: discriminator field '{}' must not have a default",
                index, key
            ));
        }
        if field_schema.modifiers.nullable {
            return DiscriminatorState::Invalid(format!(
                "variant {}: discriminator field '{}' must not be nullable",
                index, key
            ));
        }
        let disc_key = match discriminant_key(constant) {
            Some(k) => k,
            None => {
                return DiscriminatorState::Invalid(format!(
                    "variant {}: discriminator literal is not a keyable type",
                    index
                ));
            }
        };
        let display = literal_descriptor(constant);
        if map.contains_key(&disc_key) {
            return DiscriminatorState::Invalid(format!(
                "duplicate discriminator value '{}' in variant {}",
                display, index
            ));
        }
        map.insert(disc_key, index);
        allowed.push(display);
    }
    DiscriminatorState::Ok { map, allowed }
}

pub fn literal(value: impl Into<ZerxValue>) -> LiteralSchema {
    let value = value.into();
    let mut schema = Schema::new(SchemaKind::Literal(ZerxValue::Null));
    if value_depth(&value) > MAX_PARSE_DEPTH {
        dispose(value);
        schema.modifiers.defective = true;
    } else {
        schema.kind = SchemaKind::Literal(value);
    }
    LiteralSchema(schema)
}

pub fn buffer() -> BufferSchema {
    BufferSchema(Schema::new(SchemaKind::Buffer))
}

pub fn uri() -> UriSchema {
    UriSchema(Schema::new(SchemaKind::Uri))
}

pub fn url() -> UrlSchema {
    UrlSchema(Schema::new(SchemaKind::Url))
}

pub fn json() -> JsonSchema {
    JsonSchema(Schema::new(SchemaKind::Json))
}

pub fn jsonschema() -> JsonschemaSchema {
    JsonschemaSchema(Schema::new(SchemaKind::JsonSchema))
}

impl BufferSchema {
    pub fn mime(mut self, mime_type: impl Into<String>) -> Self {
        self.0.modifiers.mime = Some(mime_type.into());
        self
    }
}

// ---------------------------------------------------------------------------
// Shared structural helpers (used by the compiled engine and Lua adapter)
// ---------------------------------------------------------------------------

pub(crate) fn discriminant_key(value: &ZerxValue) -> Option<DiscriminantKey> {
    match value {
        ZerxValue::Bool(b) => Some(DiscriminantKey::Bool(*b)),
        ZerxValue::String(s) => Some(DiscriminantKey::Str(s.clone())),
        ZerxValue::I64(n) => Some(DiscriminantKey::Int(*n as i128)),
        ZerxValue::U64(n) => Some(DiscriminantKey::Int(i128::from(*n))),
        ZerxValue::I128(n) => Some(DiscriminantKey::Int(*n)),
        ZerxValue::U128(n) => i128::try_from(*n).ok().map(DiscriminantKey::Int),
        _ => None,
    }
}

// An argument-side integral float keys as its integer; schema-side float
// literals stay non-keyable, matching zerx 3's key space.
pub(crate) fn float_discriminant_key(value: f64) -> Option<DiscriminantKey> {
    const TWO_POW_127: f64 = 170141183460469231731687303715884105728.0;
    if value.is_finite() && value.fract() == 0.0 && (-TWO_POW_127..TWO_POW_127).contains(&value) {
        Some(DiscriminantKey::Int(value as i128))
    } else {
        None
    }
}

fn exact_integer_form(value: &ZerxValue) -> Option<(bool, u128)> {
    match value {
        ZerxValue::I64(n) => Some((*n < 0, u128::from(n.unsigned_abs()))),
        ZerxValue::I128(n) => Some((*n < 0, n.unsigned_abs())),
        ZerxValue::U64(n) => Some((false, u128::from(*n))),
        ZerxValue::U128(n) => Some((false, *n)),
        ZerxValue::F64(f) => {
            const TWO_POW_128: f64 = 340282366920938463463374607431768211456.0;
            if f.is_finite() && f.fract() == 0.0 && f.abs() < TWO_POW_128 {
                Some((*f < 0.0, f.abs() as u128))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Schema literal equality: JSON Schema numbers compare by exact mathematical
/// value across integer widths and integral floats. Rust `ZerxValue`
/// `PartialEq`/`Hash` is a separate public contract and is not changed here.
pub(crate) fn literal_eq(value: &ZerxValue, constant: &ZerxValue) -> bool {
    let mut stack: Vec<(&ZerxValue, &ZerxValue)> = vec![(value, constant)];
    while let Some((a, b)) = stack.pop() {
        match (a, b) {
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
            (ZerxValue::F64(x), ZerxValue::F64(y)) => {
                if x != y {
                    return false;
                }
            }
            _ => match (exact_integer_form(a), exact_integer_form(b)) {
                (Some(x), Some(y)) => {
                    if x != y {
                        return false;
                    }
                }
                _ => {
                    if a != b {
                        return false;
                    }
                }
            },
        }
    }
    true
}

// Elements are bucketed by a hash consistent with literal_eq: values it calls
// equal hash equally. The hash descends at most UNIQUE_HASH_DEPTH levels so it
// stays bounded even on deeply nested arbitrary inputs.
const UNIQUE_HASH_DEPTH: usize = 32;

fn unique_hash(
    value: &ZerxValue,
    depth: usize,
    state: &std::collections::hash_map::RandomState,
) -> u64 {
    let mut h = state.build_hasher();
    hash_value(value, depth, state, &mut h);
    h.finish()
}

fn hash_value(
    value: &ZerxValue,
    depth: usize,
    state: &std::collections::hash_map::RandomState,
    h: &mut impl Hasher,
) {
    use std::hash::Hash;
    match value {
        ZerxValue::Null => 0u8.hash(h),
        ZerxValue::Bool(b) => {
            1u8.hash(h);
            b.hash(h);
        }
        ZerxValue::I64(_)
        | ZerxValue::U64(_)
        | ZerxValue::I128(_)
        | ZerxValue::U128(_)
        | ZerxValue::F64(_) => {
            2u8.hash(h);
            match exact_integer_form(value) {
                Some((negative, magnitude)) => {
                    negative.hash(h);
                    magnitude.hash(h);
                }
                None => {
                    if let ZerxValue::F64(f) = value {
                        f.to_bits().hash(h);
                    }
                }
            }
        }
        ZerxValue::String(s) => {
            3u8.hash(h);
            s.hash(h);
        }
        ZerxValue::Bytes(b) => {
            4u8.hash(h);
            b.hash(h);
        }
        ZerxValue::Array(a) => {
            5u8.hash(h);
            a.len().hash(h);
            if depth < UNIQUE_HASH_DEPTH {
                for item in a {
                    unique_hash(item, depth + 1, state).hash(h);
                }
            }
        }
        ZerxValue::Object(map) => {
            6u8.hash(h);
            map.len().hash(h);
            if depth < UNIQUE_HASH_DEPTH {
                let mut combined = 0u64;
                for (key, val) in map.iter() {
                    let mut entry = state.build_hasher();
                    key.hash(&mut entry);
                    unique_hash(val, depth + 1, state).hash(&mut entry);
                    combined = combined.wrapping_add(entry.finish());
                }
                combined.hash(h);
            }
        }
    }
}

pub(crate) fn first_duplicate(items: &[ZerxValue]) -> Option<(usize, usize)> {
    let state = std::collections::hash_map::RandomState::new();
    first_duplicate_with(items, |item| unique_hash(item, 0, &state))
}

fn first_duplicate_with<F: Fn(&ZerxValue) -> u64>(
    items: &[ZerxValue],
    hash: F,
) -> Option<(usize, usize)> {
    let mut buckets: HashMap<u64, Vec<usize>> = HashMap::new();
    for (j, item) in items.iter().enumerate() {
        let bucket = buckets.entry(hash(item)).or_default();
        for &i in bucket.iter() {
            if literal_eq(&items[i], item) {
                return Some((i, j));
            }
        }
        bucket.push(j);
    }
    None
}

fn literal_descriptor(value: &ZerxValue) -> String {
    match value {
        ZerxValue::Bool(b) => b.to_string(),
        ZerxValue::String(s) => format!("\"{}\"", s),
        ZerxValue::I64(n) => n.to_string(),
        ZerxValue::U64(n) => n.to_string(),
        ZerxValue::I128(n) => n.to_string(),
        ZerxValue::U128(n) => n.to_string(),
        ZerxValue::F64(n) => n.to_string(),
        _ => type_tag(value).to_string(),
    }
}

pub(crate) fn effective_prestrip(body: &ObjectBody) -> Vec<String> {
    let mut keys = body.prestrip_keys.clone();
    if body.prestrip_read_only {
        for (k, fs) in &body.shape {
            if fs.modifiers.read_only {
                keys.push(k.clone());
            }
        }
    }
    if body.prestrip_write_only {
        for (k, fs) in &body.shape {
            if fs.modifiers.write_only {
                keys.push(k.clone());
            }
        }
    }
    keys
}

pub(crate) fn one_of_ambiguous_error(matched: usize) -> ZerxError {
    ZerxError::new(
        ErrorCode::ONE_OF_AMBIGUOUS,
        format!("value matched {matched} oneOf variants; exactly one is required"),
    )
    .expected("exactly one oneOf variant")
}

// ---------------------------------------------------------------------------
// Structural type gates
// ---------------------------------------------------------------------------

pub(crate) fn check_string(value: &ZerxValue) -> Result<(), ZerxError> {
    if matches!(value, ZerxValue::String(_)) {
        Ok(())
    } else {
        Err(type_mismatch("string", value))
    }
}

pub(crate) fn check_number(value: &ZerxValue) -> Result<(), ZerxError> {
    match value {
        ZerxValue::I64(_) | ZerxValue::U64(_) | ZerxValue::I128(_) | ZerxValue::U128(_) => Ok(()),
        ZerxValue::F64(n) if n.is_finite() => Ok(()),
        ZerxValue::F64(_) => Err(ZerxError::new(
            ErrorCode::TYPE_MISMATCH,
            "expected finite number",
        )
        .expected("number")
        .received(type_tag(value))),
        _ => Err(type_mismatch("number", value)),
    }
}

pub(crate) fn check_boolean(value: &ZerxValue) -> Result<(), ZerxError> {
    if matches!(value, ZerxValue::Bool(_)) {
        Ok(())
    } else {
        Err(type_mismatch("boolean", value))
    }
}

pub(crate) fn check_enum(value: &ZerxValue, set: &[String]) -> Result<(), ZerxError> {
    match value {
        ZerxValue::String(s) => {
            if set.iter().any(|v| v == s) {
                Ok(())
            } else {
                Err(ZerxError::new(
                    ErrorCode::INVALID_ENUM_VALUE,
                    "value is not an allowed enum value",
                )
                .expected(set.join(", "))
                .received(type_tag(value)))
            }
        }
        _ => Err(
            ZerxError::new(ErrorCode::TYPE_MISMATCH, "expected string (enum)")
                .expected("string (enum)")
                .received(type_tag(value)),
        ),
    }
}

pub(crate) fn check_null(value: &ZerxValue) -> Result<(), ZerxError> {
    if matches!(value, ZerxValue::Null) {
        Ok(())
    } else {
        Err(type_mismatch("null", value))
    }
}

pub(crate) fn check_object(value: &ZerxValue) -> Result<(), ZerxError> {
    if matches!(value, ZerxValue::Object(_)) {
        Ok(())
    } else {
        Err(type_mismatch("object", value))
    }
}

pub(crate) fn check_array(value: &ZerxValue) -> Result<(), ZerxError> {
    if matches!(value, ZerxValue::Array(_)) {
        Ok(())
    } else {
        Err(type_mismatch("array", value))
    }
}

pub(crate) fn check_literal(value: &ZerxValue, constant: &ZerxValue) -> Result<(), ZerxError> {
    if literal_eq(value, constant) {
        Ok(())
    } else {
        Err(ZerxError::new(
            ErrorCode::INVALID_LITERAL,
            "value does not match literal constant",
        )
        .expected(literal_descriptor(constant))
        .received(type_tag(value)))
    }
}

// ---------------------------------------------------------------------------
// Special types
// ---------------------------------------------------------------------------

pub(crate) fn is_valid_uri(s: &str) -> bool {
    let colon = match s.find(':') {
        Some(i) => i,
        None => return false,
    };
    let scheme = &s[..colon];
    let rest = &s[colon + 1..];
    if scheme.is_empty() || rest.is_empty() {
        return false;
    }
    let mut chars = scheme.chars();
    if !chars.next().unwrap().is_ascii_alphabetic() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
}

fn url_regex() -> &'static regex::Regex {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    RE.get_or_init(|| {
        regex::Regex::new(
            r"(?i)^https?://(?:[-\w.])+(?::[0-9]+)?(?:/(?:[\w/_.-])*)?(?:\?(?:[\w&=%.~!$'()*+,;:@/-])*)?(?:#(?:[\w.~!$'()*+,;:@/-])*)?$"
        ).expect("url regex is valid")
    })
}

pub(crate) fn is_valid_url(s: &str) -> bool {
    if !url_regex().is_match(s) {
        return false;
    }
    let after_scheme = &s[s.find("://").unwrap() + 3..];
    let host_port_end = after_scheme
        .find(|c: char| c == '/' || c == '?' || c == '#' || c.is_whitespace())
        .unwrap_or(after_scheme.len());
    let host_port = &after_scheme[..host_port_end];
    if host_port.is_empty() {
        return false;
    }
    let (hostname, port_opt) = if let Some(colon_pos) = host_port.rfind(':') {
        let candidate = &host_port[colon_pos + 1..];
        if !candidate.is_empty() && candidate.bytes().all(|b| b.is_ascii_digit()) {
            (&host_port[..colon_pos], Some(candidate))
        } else {
            (host_port, None)
        }
    } else {
        (host_port, None)
    };
    if hostname.is_empty() {
        return false;
    }
    if hostname.contains("..") || hostname.starts_with('.') || hostname.ends_with('.') {
        return false;
    }
    if !hostname.contains('.') && hostname != "localhost" {
        return false;
    }
    if let Some(p) = port_opt {
        match p.parse::<u32>() {
            Ok(n) if (1..=65535).contains(&n) => {}
            _ => return false,
        }
    }
    true
}

pub(crate) fn check_buffer(value: &ZerxValue) -> Result<(), ZerxError> {
    if matches!(value, ZerxValue::Bytes(_)) {
        Ok(())
    } else {
        Err(type_mismatch("buffer", value))
    }
}

pub(crate) fn check_uri(value: &ZerxValue) -> Result<(), ZerxError> {
    match value {
        ZerxValue::String(s) if is_valid_uri(s) => Ok(()),
        ZerxValue::String(_) => {
            Err(ZerxError::new(ErrorCode::INVALID_URI, "string is not a valid URI").expected("uri"))
        }
        _ => Err(type_mismatch("uri", value)),
    }
}

pub(crate) fn check_url(value: &ZerxValue) -> Result<(), ZerxError> {
    match value {
        ZerxValue::String(s) if is_valid_url(s) => Ok(()),
        ZerxValue::String(_) => {
            Err(ZerxError::new(ErrorCode::INVALID_URL, "string is not a valid URL").expected("url"))
        }
        _ => Err(type_mismatch("url", value)),
    }
}

pub(crate) fn check_jsonschema(value: &ZerxValue) -> Result<(), ZerxError> {
    check_object(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Modify;
    use serde_json::json;

    fn s<B: Into<Schema>>(builder: B) -> Schema {
        builder.into()
    }

    fn compile<B: Into<Schema>>(builder: B) -> crate::CompiledSchema {
        s(builder).compile().expect("schema compiles")
    }

    fn val<B: Into<Schema>>(
        builder: B,
        value: &(impl serde::Serialize + ?Sized),
    ) -> Result<ZerxValue, ZerxError> {
        compile(builder).validate(value)
    }

    #[test]
    fn string_min_max() {
        assert!(val(string().min(2), "hi").is_ok());
        assert!(val(string().min(2), "ab").is_ok());
        assert_eq!(
            val(string().min(2), "h").unwrap_err().code,
            ErrorCode::STRING_TOO_SHORT
        );

        assert!(val(string().max(3), "hey").is_ok());
        assert_eq!(
            val(string().max(3), "heyy").unwrap_err().code,
            ErrorCode::STRING_TOO_LONG
        );

        let frag = compile(string().min(2).max(3)).to_json_schema().unwrap();
        assert_eq!(frag["minLength"], json!(2));
        assert_eq!(frag["maxLength"], json!(3));
    }

    #[test]
    fn string_regex_and_pattern() {
        let re_schema = string().regex(r"^\d{5}$");
        assert!(val(string().regex(r"^\d{5}$"), "12345").is_ok());
        assert_eq!(
            val(string().regex(r"^\d{5}$"), "abc").unwrap_err().code,
            ErrorCode::PATTERN_MISMATCH
        );

        // `pattern` is the alias with identical matching and error behavior.
        assert!(val(string().pattern(r"^\d{5}$"), "12345").is_ok());
        assert_eq!(
            val(string().pattern(r"^\d{5}$"), "abc").unwrap_err().code,
            ErrorCode::PATTERN_MISMATCH
        );

        // Invalid patterns are diagnosed during compilation, before execution.
        let err = s(string().regex("(")).compile().unwrap_err();
        assert_eq!(err.code, ErrorCode::PATTERN_INVALID);
        assert_eq!(err.path, vec!["pattern"]);

        let frag = compile(re_schema).to_json_schema().unwrap();
        assert_eq!(frag["pattern"], json!(r"^\d{5}$"));
    }

    #[test]
    fn string_pattern_uses_ecma_semantics() {
        // `\d` is ASCII digits only, not every Unicode decimal digit.
        assert_eq!(
            val(string().regex(r"^\d+$"), "١٢٣").unwrap_err().code,
            ErrorCode::PATTERN_MISMATCH
        );
        // A Rust-only inline flag is invalid ECMA, so compilation refuses it.
        assert_eq!(
            s(string().regex("(?i)a")).compile().unwrap_err().code,
            ErrorCode::PATTERN_INVALID
        );
    }

    #[test]
    fn string_email_uuid() {
        assert!(val(string().email(), "a@b.co").is_ok());
        assert_eq!(
            val(string().email(), "a@b").unwrap_err().code,
            ErrorCode::INVALID_EMAIL
        );
        assert_eq!(
            val(string().email(), "a b@c.d").unwrap_err().code,
            ErrorCode::INVALID_EMAIL
        );
        assert_eq!(
            compile(string().email()).to_json_schema().unwrap()["format"],
            json!("email")
        );

        let uuid_ok = "550e8400-e29b-41d4-a716-446655440000";
        let uuid_upper = "550E8400-E29B-41D4-A716-446655440000";
        assert!(val(string().uuid(), uuid_ok).is_ok());
        assert!(val(string().uuid(), uuid_upper).is_ok());
        assert_eq!(
            val(string().uuid(), "too-short").unwrap_err().code,
            ErrorCode::INVALID_UUID
        );
        assert_eq!(
            val(string().uuid(), "550e8400-e29b-41d4-a716-44665544000X")
                .unwrap_err()
                .code,
            ErrorCode::INVALID_UUID
        );
        assert_eq!(
            compile(string().uuid()).to_json_schema().unwrap()["format"],
            json!("uuid")
        );
    }

    #[test]
    fn uri_happy_and_sad() {
        assert!(val(uri(), "https://example.com").is_ok());
        assert!(val(uri(), "mailto:a@b.co").is_ok());
        assert!(val(uri(), "urn:isbn:123").is_ok());

        for bad in ["not a uri", "://nohost", ":path"] {
            let err = val(uri(), bad).unwrap_err();
            assert_eq!(err.code, ErrorCode::INVALID_URI, "{bad}");
            assert_eq!(err.expected.as_deref(), Some("uri"));
        }

        let err_num = val(uri(), &7i32).unwrap_err();
        assert_eq!(err_num.code, ErrorCode::TYPE_MISMATCH);
        assert_eq!(err_num.expected.as_deref(), Some("uri"));
    }

    #[test]
    fn url_happy_and_sad() {
        assert!(val(url(), "http://example.com").is_ok());
        assert!(val(url(), "https://example.com:8080/path?q=1#frag").is_ok());
        assert!(val(url(), "http://localhost").is_ok());

        for bad in [
            "ftp://example.com",
            "http://exa..mple.com",
            "http://nodot",
            "http://example.com:99999",
        ] {
            let err = val(url(), bad).unwrap_err();
            assert_eq!(err.code, ErrorCode::INVALID_URL, "{bad}");
            assert_eq!(err.expected.as_deref(), Some("url"));
        }

        let err_bool = val(url(), &true).unwrap_err();
        assert_eq!(err_bool.code, ErrorCode::TYPE_MISMATCH);
        assert_eq!(err_bool.expected.as_deref(), Some("url"));
    }

    #[test]
    fn number_type_check() {
        assert!(val(number(), &7i32).is_ok());
        assert!(val(number(), &7u64).is_ok());
        assert!(val(number(), &i128::MAX).is_ok());
        assert!(val(number(), &u128::MAX).is_ok());
        assert!(val(number(), &2.5f64).is_ok());

        let err = val(number(), "hi").unwrap_err();
        assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
        assert_eq!(err.expected.as_deref(), Some("number"));

        let err2 = val(number(), &true).unwrap_err();
        assert_eq!(err2.code, ErrorCode::TYPE_MISMATCH);

        let compiled = compile(number());
        for non_finite in [f64::NAN, f64::INFINITY] {
            assert_eq!(
                compiled
                    .check(&ZerxValue::F64(non_finite))
                    .unwrap_err()
                    .code,
                ErrorCode::TYPE_MISMATCH
            );
        }
    }

    #[test]
    fn number_min_max() {
        assert!(val(number().min(0), &0i32).is_ok());
        assert!(val(number().min(0), &5i32).is_ok());
        assert_eq!(
            val(number().min(0), &-1i32).unwrap_err().code,
            ErrorCode::NUMBER_TOO_SMALL
        );

        assert!(val(number().max(9), &9i32).is_ok());
        assert_eq!(
            val(number().max(9), &10i32).unwrap_err().code,
            ErrorCode::NUMBER_TOO_LARGE
        );

        // The float-bound path is retained for decimal bounds.
        assert_eq!(
            val(number().min(1.5), &1.25f64).unwrap_err().code,
            ErrorCode::NUMBER_TOO_SMALL
        );
        assert_eq!(
            val(number().max(1.5), &1.75f64).unwrap_err().code,
            ErrorCode::NUMBER_TOO_LARGE
        );

        let frag = compile(number().min(0).max(9)).to_json_schema().unwrap();
        assert_eq!(frag["minimum"], json!(0.0));
        assert_eq!(frag["maximum"], json!(9.0));
    }

    #[test]
    fn enumerate_check() {
        let e = enumerate(["user", "assistant", "system"]);
        assert!(val(enumerate(["user", "assistant", "system"]), "assistant").is_ok());

        let err = val(enumerate(["user", "assistant", "system"]), "other").unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_ENUM_VALUE);
        let exp = err.expected.as_deref().unwrap_or("");
        assert!(exp.contains("user"));
        assert!(exp.contains("assistant"));
        assert_eq!(err.received.as_deref(), Some("string"));

        let err2 = val(enumerate(["user"]), &7i32).unwrap_err();
        assert_eq!(err2.code, ErrorCode::TYPE_MISMATCH);
        assert!(val(e, "user").is_ok());
    }

    #[test]
    fn array_min_max() {
        assert!(val(array(number()).min(2), &vec![1i64, 2]).is_ok());
        assert_eq!(
            val(array(number()).min(2), &vec![1i64]).unwrap_err().code,
            ErrorCode::ARRAY_TOO_SHORT
        );

        assert!(val(array(number()).max(2), &vec![1i64, 2]).is_ok());
        assert_eq!(
            val(array(number()).max(2), &vec![1i64, 2, 3])
                .unwrap_err()
                .code,
            ErrorCode::ARRAY_TOO_LONG
        );

        let frag = compile(array(number()).min(2).max(2))
            .to_json_schema()
            .unwrap();
        assert_eq!(frag["minItems"], json!(2));
        assert_eq!(frag["maxItems"], json!(2));
    }

    #[test]
    fn literal_matching() {
        assert!(val(literal("human"), "human").is_ok());
        assert_eq!(
            val(literal("human"), "tool").unwrap_err().code,
            ErrorCode::INVALID_LITERAL
        );
        assert_eq!(
            val(literal("human"), &7i32).unwrap_err().code,
            ErrorCode::INVALID_LITERAL
        );

        assert!(val(literal(true), &true).is_ok());
        assert_eq!(
            val(literal(true), &false).unwrap_err().code,
            ErrorCode::INVALID_LITERAL
        );

        // Numeric literals compare semantically across compatible integer widths.
        let compiled = compile(literal(5i64));
        assert!(compiled.check(&ZerxValue::I64(5)).is_ok());
        assert!(compiled.check(&ZerxValue::U64(5)).is_ok());
        assert_eq!(
            compiled.check(&ZerxValue::U64(6)).unwrap_err().code,
            ErrorCode::INVALID_LITERAL
        );
    }

    #[test]
    fn object_field_error_path() {
        #[derive(serde::Serialize)]
        struct AgeInput {
            age: &'static str,
        }

        let o = object([("age", s(number()))]);
        let err = val(o, &AgeInput { age: "x" }).unwrap_err();
        assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
        assert_eq!(err.path, vec!["age"]);

        #[derive(serde::Serialize)]
        struct Nested {
            user: AgeInput,
        }
        let nested = object([("user", s(object([("age", s(number()))])))]);
        let err2 = val(
            nested,
            &Nested {
                user: AgeInput { age: "x" },
            },
        )
        .unwrap_err();
        assert_eq!(err2.path, vec!["user", "age"]);
    }

    #[test]
    fn partial_makes_required_optional() {
        let s = object([("a", s(number())), ("b", s(string()))]).partial();
        let ok = val(s.clone(), &json!({})).unwrap();
        assert!(ok.as_object().unwrap().is_empty());
        let ok2 = val(s, &json!({"a": 1})).unwrap();
        let m = ok2.as_object().unwrap();
        assert!(m.get("a").is_some());
        assert!(m.get("b").is_none());
    }

    #[test]
    fn partial_validates_present_fields() {
        let s = object([("a", s(number())), ("b", s(string()))]).partial();
        let err = val(s, &json!({"a": "x"})).unwrap_err();
        assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
        assert_eq!(err.path, vec!["a"]);
    }

    #[test]
    fn partial_preserves_default_precedence() {
        let s = object([("a", s(number().default(5i64))), ("b", s(number()))]).partial();
        let ok = val(s, &json!({})).unwrap();
        let m = ok.as_object().unwrap();
        assert_eq!(m.get("a").and_then(|v| v.as_i64()), Some(5));
        assert!(m.get("b").is_none());
    }

    #[test]
    fn extend_adds_required_field() {
        let s = object([("a", s(number()))]).extend([("b", s(string()))]);
        let err = val(s.clone(), &json!({"a": 1})).unwrap_err();
        assert_eq!(err.code, ErrorCode::REQUIRED);
        assert_eq!(err.path, vec!["b"]);
        let ok = val(s, &json!({"a": 1, "b": "x"})).unwrap();
        let m = ok.as_object().unwrap();
        assert!(m.get("a").is_some());
        assert!(m.get("b").is_some());
    }

    #[test]
    fn extend_overwrites_duplicate_key() {
        let s = object([("a", s(number()))]).extend([("a", s(string()))]);
        assert!(val(s.clone(), &json!({"a": "x"})).is_ok());
        let err = val(s, &json!({"a": 1})).unwrap_err();
        assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
        assert_eq!(err.path, vec!["a"]);
    }

    #[test]
    fn extend_preserves_mode() {
        let s = object([("a", s(number()))])
            .strip()
            .extend([("b", s(string()))]);
        let ok = val(s, &json!({"a": 1, "b": "x", "extra": 9})).unwrap();
        let m = ok.as_object().unwrap();
        assert!(m.get("extra").is_none());
        assert!(m.get("a").is_some());
        assert!(m.get("b").is_some());
    }

    #[test]
    fn omit_removes_field() {
        let s = object([("a", s(number())), ("id", s(string()))]).omit(["id"]);
        let ok = val(s.clone(), &json!({"a": 1})).unwrap();
        assert!(ok.as_object().unwrap().get("a").is_some());
        let err = val(s.clone(), &json!({"a": 1, "id": "x"})).unwrap_err();
        assert_eq!(err.code, ErrorCode::UNKNOWN_PROPERTY);
        assert_eq!(err.path, vec!["id"]);
        let s2 = s.omit(["nope"]);
        assert!(val(s2, &json!({"a": 1})).is_ok());
    }

    #[test]
    fn omit_read_only_write_only() {
        let s_ro = object([("a", s(number())), ("ro", s(string().read_only()))]).omit_read_only();
        assert!(val(s_ro.clone(), &json!({"a": 1})).is_ok());
        let err = val(s_ro, &json!({"a": 1, "ro": "x"})).unwrap_err();
        assert_eq!(err.code, ErrorCode::UNKNOWN_PROPERTY);
        assert_eq!(err.path, vec!["ro"]);

        let s_wo = object([("a", s(number())), ("wo", s(string().write_only()))]).omit_write_only();
        assert!(val(s_wo.clone(), &json!({"a": 1})).is_ok());
        let err2 = val(s_wo, &json!({"a": 1, "wo": "x"})).unwrap_err();
        assert_eq!(err2.code, ErrorCode::UNKNOWN_PROPERTY);
        assert_eq!(err2.path, vec!["wo"]);
    }

    #[test]
    fn strip_read_only_write_only() {
        let s_ro = object([
            ("a", s(number())),
            ("ro", s(string().read_only().optional())),
        ])
        .strip_read_only();
        let ok = val(s_ro, &json!({"a": 1, "ro": "x"})).unwrap();
        let m = ok.as_object().unwrap();
        assert!(m.get("ro").is_none());
        assert!(m.get("a").is_some());

        let s_wo = object([
            ("a", s(number())),
            ("wo", s(string().write_only().optional())),
        ])
        .strip_write_only();
        let ok2 = val(s_wo, &json!({"a": 1, "wo": "x"})).unwrap();
        let m2 = ok2.as_object().unwrap();
        assert!(m2.get("wo").is_none());
        assert!(m2.get("a").is_some());
    }

    #[test]
    fn omit_read_only_then_strip_read_only_no_auto_strip() {
        let schema = object([("a", s(number())), ("ro", s(string().read_only()))])
            .omit_read_only()
            .strip_read_only();
        let err = val(schema, &json!({"a": 1, "ro": "x"})).unwrap_err();
        assert_eq!(err.code, ErrorCode::UNKNOWN_PROPERTY);
        assert_eq!(err.path, vec!["ro"]);

        let s2 = object([("a", s(number())), ("ro", s(string().read_only()))])
            .omit_read_only()
            .strip_only(["ro"]);
        let ok = val(s2, &json!({"a": 1, "ro": "x"})).unwrap();
        assert!(ok.as_object().unwrap().get("ro").is_none());
        assert!(ok.as_object().unwrap().get("a").is_some());
    }

    #[test]
    fn object_utility_composition() {
        let schema = object([("a", s(number())), ("id", s(string()))])
            .omit(["id"])
            .extend([("b", s(string()))])
            .strip();
        let ok = val(
            schema,
            &json!({"a": 1, "b": "x", "id": "ignored", "extra": 7}),
        )
        .unwrap();
        let m = ok.as_object().unwrap();
        assert!(m.get("a").is_some());
        assert!(m.get("b").is_some());
        assert!(m.get("id").is_none());
        assert!(m.get("extra").is_none());

        let s2 = object([("inner", s(object([("n", s(number()))])))]).partial();
        let err = val(s2, &json!({"inner": {"n": "x"}})).unwrap_err();
        assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
        assert_eq!(err.path, vec!["inner", "n"]);
    }

    // -----------------------------------------------------------------------
    // H1/H2/H3/H4/R5 restored validator, builder, unique and discriminator
    // matrix rows
    // -----------------------------------------------------------------------

    fn obj(entries: Vec<(&str, ZerxValue)>) -> ZerxValue {
        let mut map = crate::Map::new();
        for (k, v) in entries {
            map.insert(k, v);
        }
        ZerxValue::Object(map)
    }

    fn uniq(items: Vec<ZerxValue>) -> Result<(), ZerxError> {
        compile(array(crate::any()).unique_items()).check(&ZerxValue::Array(items))
    }

    fn deep_value(depth: usize, leaf: ZerxValue) -> ZerxValue {
        let mut value = leaf;
        for _ in 0..depth {
            value = ZerxValue::Array(vec![value]);
        }
        value
    }

    #[test]
    fn object_duplicate_key_semantics() {
        // A repeated builder key replaces the earlier schema at the first
        // occurrence's position.
        let schema: Schema =
            object([("a", s(string())), ("b", s(number())), ("a", s(number()))]).into();
        assert!(compile(schema.clone())
            .validate(&json!({"a": 1, "b": 2}))
            .is_ok());
        let ok = compile(schema).validate(&json!({"a": 1, "b": 2})).unwrap();
        let keys: Vec<&str> = ok.as_object().unwrap().iter().map(|(k, _)| k).collect();
        assert_eq!(keys, vec!["a", "b"]);
        let native = compile(object([
            ("a", s(string())),
            ("b", s(number())),
            ("a", s(number())),
        ]))
        .to_json_schema()
        .unwrap();
        let props = native["properties"].as_object().unwrap();
        assert_eq!(props.len(), 2);
        assert_eq!(
            props.get("a").unwrap().get("type").unwrap().as_str(),
            Some("number")
        );
    }

    #[test]
    fn clone_immutability_with_validators() {
        let base = string().min(1);
        let s2: Schema = base.clone().max(5).into();
        let s1: Schema = base.into();
        assert_eq!(s1.validators.len(), 1);
        assert_eq!(s2.validators.len(), 2);
        assert!(compile(s1).check(&ZerxValue::String("abc".into())).is_ok());
        assert!(compile(s2)
            .check(&ZerxValue::String("abcdef".into()))
            .is_err());
    }

    #[test]
    fn clone_immutability_object_mode() {
        let base = object([("a", s(number()))]);
        let passthrough: Schema = base.clone().passthrough().into();
        let strict: Schema = base.clone().strict().into();
        let with_extra = obj(vec![("a", ZerxValue::I64(1)), ("x", ZerxValue::I64(2))]);
        assert!(compile(passthrough).check(&with_extra).is_ok());
        assert_eq!(
            compile(strict).check(&with_extra).unwrap_err().code,
            ErrorCode::UNKNOWN_PROPERTY
        );
        assert_eq!(
            compile(base).to_json_schema().unwrap()["additionalProperties"],
            json!(false)
        );
    }

    #[test]
    fn clone_immutability_partial() {
        let base = object([("a", s(number()))]);
        assert!(compile(base.clone().partial()).validate(&json!({})).is_ok());
        assert_eq!(
            compile(base).validate(&json!({})).unwrap_err().code,
            ErrorCode::REQUIRED
        );
    }

    #[test]
    fn special_types_buffer_json_jsonschema_and_markers() {
        // Buffer accepts only serialized bytes and keeps its MIME annotation.
        struct Blob(Vec<u8>);
        impl serde::Serialize for Blob {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_bytes(&self.0)
            }
        }
        let bytes = compile(buffer()).validate(&Blob(vec![1, 2, 3])).unwrap();
        assert!(bytes.is_identical(&ZerxValue::Bytes(vec![1, 2, 3])));
        for bad in [json!([1, 2, 3]), json!("hi"), json!(7)] {
            let err = compile(buffer()).validate(&bad).unwrap_err();
            assert_eq!(err.code, ErrorCode::TYPE_MISMATCH, "{bad}");
            assert_eq!(err.expected.as_deref(), Some("buffer"));
        }
        let mime: Schema = buffer().mime("image/png").into();
        let mime_native = compile(mime).to_json_schema().unwrap();
        assert_eq!(mime_native["format"], json!("buffer"));
        assert_eq!(mime_native["contentMediaType"], json!("image/png"));
        let base = buffer();
        let with_mime: Schema = base.clone().mime("image/png").into();
        let without: Schema = base.into();
        assert_eq!(
            compile(with_mime).to_json_schema().unwrap()["contentMediaType"],
            json!("image/png")
        );
        assert!(compile(without)
            .to_json_schema()
            .unwrap()
            .get("contentMediaType")
            .is_none());

        // JSON accepts every value, including bytes, and preserves identity.
        for value in [
            ZerxValue::I64(7),
            ZerxValue::String("hi".into()),
            ZerxValue::Null,
        ] {
            assert!(compile(crate::json()).check(&value).is_ok());
        }
        assert!(compile(crate::json()).validate(&Blob(vec![9, 8])).is_ok());

        // JSON Schema accepts any object and rejects every other type.
        assert!(compile(crate::jsonschema())
            .validate(&json!({"type": "string"}))
            .is_ok());
        for bad in [json!(5), json!("x"), json!([]), json!(true)] {
            assert_eq!(
                compile(crate::jsonschema())
                    .validate(&bad)
                    .unwrap_err()
                    .code,
                ErrorCode::TYPE_MISMATCH
            );
        }

        // Multiline is only a meta hint; it adds no validator.
        let b = string().multiline(3);
        assert_eq!(
            b.0.modifiers.meta.get("x-ui-multiline"),
            Some(&ZerxValue::U64(3))
        );
        assert_eq!(b.0.validators.len(), 0);
        assert!(compile(b).validate(&json!("x")).is_ok());

        // Special-kind composition: optional buffer, URL, record(json).
        let schema: Schema = object([
            ("avatar", s(buffer().mime("image/png").optional())),
            ("home", s(crate::url())),
            ("meta", s(record(crate::json()))),
        ])
        .into();
        let ok = compile(schema.clone())
            .validate(&json!({"home": "http://example.com", "meta": {"k": 1}}))
            .unwrap();
        assert!(ok.as_object().unwrap().get("avatar").is_none());
        let err = compile(schema)
            .validate(&json!({"home": "ftp://bad", "meta": {}}))
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_URL);
        assert_eq!(err.path, vec!["home"]);
    }

    #[test]
    fn validator_order_type_before_refine_and_default_precedence() {
        // A wrong type reports the type mismatch before validators/refinements.
        let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen_clone = seen.clone();
        let schema = string().min(3).refine(
            move |_| {
                seen_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                true
            },
            "never",
        );
        assert_eq!(
            compile(schema.clone())
                .validate(&json!(7))
                .unwrap_err()
                .code,
            ErrorCode::TYPE_MISMATCH
        );
        assert_eq!(seen.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(
            compile(schema).validate(&json!("ab")).unwrap_err().code,
            ErrorCode::STRING_TOO_SHORT
        );

        // Refinements aggregate in declaration order; the first failure wins.
        let schema = number()
            .int()
            .refine(|v| v.as_i64().map(|n| n > 0).unwrap_or(false), "positive")
            .refine(|v| v.as_i64().map(|n| n < 10).unwrap_or(false), "small");
        let compiled = compile(schema);
        assert!(compiled.check(&ZerxValue::I64(5)).is_ok());
        assert_eq!(
            compiled.check(&ZerxValue::I64(-1)).unwrap_err().message,
            "positive"
        );
        assert_eq!(
            compiled.check(&ZerxValue::I64(10)).unwrap_err().message,
            "small"
        );

        // Defaults precede optional at parse time; check still sees original.
        let schema = object([(
            "x",
            s(number().optional().default(ZerxValue::I64(4)).min(2)),
        )]);
        let compiled = compile(schema);
        let original = json!({});
        assert!(compiled.validate(&original).is_ok());
        let parsed = compiled
            .parse(crate::ZerxValue::from_serialize(&original).unwrap())
            .unwrap();
        assert_eq!(parsed.get("x"), Some(&ZerxValue::I64(4)));
        assert_eq!(original.get("x"), None);
    }

    #[test]
    fn literal_depth_boundary_and_nullable_defect_compile() {
        // The depth limit counts container edges: MAX nested arrays are
        // accepted and MAX+1 are defective, for literals and nullable nodes.
        let at_limit = deep_value(MAX_PARSE_DEPTH, ZerxValue::Null);
        let ok_literal = s(literal(at_limit));
        assert!(ok_literal.compile().is_ok());
        let over = deep_value(MAX_PARSE_DEPTH + 1, ZerxValue::Null);
        let over_literal = s(literal(over.clone()));
        assert_eq!(
            over_literal.compile().unwrap_err().code,
            ErrorCode::COMPILE_INVALID
        );
        let over_nullable: Schema = literal(over.clone()).nullable().into();
        assert_eq!(
            over_nullable.compile().unwrap_err().code,
            ErrorCode::COMPILE_INVALID
        );
        assert_eq!(
            s(string().nullable().default(over))
                .compile()
                .unwrap_err()
                .code,
            ErrorCode::COMPILE_INVALID
        );
    }

    #[test]
    fn unique_items_scalar_kinds_widths_and_signed_zero() {
        // Nulls, booleans, strings and bytes duplicate within their classes.
        assert_eq!(
            uniq(vec![ZerxValue::Null, ZerxValue::Null])
                .unwrap_err()
                .code,
            ErrorCode::ARRAY_NOT_UNIQUE
        );
        assert!(uniq(vec![ZerxValue::Null, ZerxValue::Bool(false)]).is_ok());
        assert_eq!(
            uniq(vec![ZerxValue::Bool(true), ZerxValue::Bool(true)])
                .unwrap_err()
                .code,
            ErrorCode::ARRAY_NOT_UNIQUE
        );
        assert_eq!(
            uniq(vec![
                ZerxValue::String("a".into()),
                ZerxValue::String("a".into())
            ])
            .unwrap_err()
            .code,
            ErrorCode::ARRAY_NOT_UNIQUE
        );
        assert_eq!(
            uniq(vec![
                ZerxValue::Bytes(vec![1, 2]),
                ZerxValue::Bytes(vec![1, 2])
            ])
            .unwrap_err()
            .code,
            ErrorCode::ARRAY_NOT_UNIQUE
        );
        // Equal integers across widths are duplicates; integer and float
        // classes are distinct even when numerically equal.
        let widths = [
            ZerxValue::I64(7),
            ZerxValue::U64(7),
            ZerxValue::I128(7),
            ZerxValue::U128(7),
        ];
        for pair in widths.windows(2) {
            assert_eq!(
                uniq(pair.to_vec()).unwrap_err().code,
                ErrorCode::ARRAY_NOT_UNIQUE
            );
        }
        assert_eq!(
            uniq(vec![ZerxValue::I64(1), ZerxValue::F64(1.0)])
                .unwrap_err()
                .code,
            ErrorCode::ARRAY_NOT_UNIQUE
        );
        // Signed zeros are equal and duplicate; NaN never equals itself.
        assert_eq!(
            uniq(vec![ZerxValue::F64(-0.0), ZerxValue::F64(0.0)])
                .unwrap_err()
                .code,
            ErrorCode::ARRAY_NOT_UNIQUE
        );
        assert!(uniq(vec![ZerxValue::F64(f64::NAN), ZerxValue::F64(f64::NAN)]).is_ok());
        assert!(uniq(vec![ZerxValue::F64(f64::NAN), ZerxValue::F64(-0.0)]).is_ok());

        // A large array exercises the hash buckets without quadratic scans.
        let large: Vec<ZerxValue> = (0..5_000).map(ZerxValue::I64).collect();
        assert!(uniq(large.clone()).is_ok());
        let mut dup = large;
        dup.push(ZerxValue::I64(1_234));
        let err = uniq(dup).unwrap_err();
        assert_eq!(err.code, ErrorCode::ARRAY_NOT_UNIQUE);
        assert_eq!(err.path, vec!["5000"]);
    }

    #[test]
    fn unique_items_object_order_nested_arrays_paths_and_order() {
        let mut a = crate::Map::new();
        a.insert("a", ZerxValue::I64(1));
        a.insert("b", ZerxValue::I64(2));
        let mut b = crate::Map::new();
        b.insert("b", ZerxValue::I64(2));
        b.insert("a", ZerxValue::I64(1));
        assert_eq!(
            uniq(vec![ZerxValue::Object(a), ZerxValue::Object(b)])
                .unwrap_err()
                .code,
            ErrorCode::ARRAY_NOT_UNIQUE
        );
        let one_two = || ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::I64(2)]);
        assert!(uniq(vec![one_two(), one_two()]).is_err());
        let two_one = ZerxValue::Array(vec![ZerxValue::I64(2), ZerxValue::I64(1)]);
        assert!(uniq(vec![one_two(), two_one]).is_ok());

        // The error path points at the later duplicate inside a parent field.
        let schema = object([("tags", s(array(string()).unique_items()))]);
        let err = compile(schema)
            .validate(&json!({"tags": ["a", "a"]}))
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ARRAY_NOT_UNIQUE);
        assert_eq!(err.path, vec!["tags", "1"]);

        // Uniqueness runs on the input before element processing (strip) and
        // before the array's own refinement.
        let stripped = array(s(object([("a", s(number()))]).strip())).unique_items();
        assert!(compile(stripped)
            .validate(&json!([{"a": 1, "x": 1}, {"a": 1, "x": 2}]))
            .is_ok());
        let refined = array(number()).unique_items().refine(|_| false, "never");
        assert_eq!(
            compile(refined).validate(&json!([1, 1])).unwrap_err().code,
            ErrorCode::ARRAY_NOT_UNIQUE
        );

        // Nullable uniqueness short-circuits null and still enforces arrays.
        let schema = array(string()).unique_items().nullable();
        assert!(compile(schema.clone()).validate(&json!(null)).is_ok());
        assert_eq!(
            compile(schema)
                .validate(&json!(["x", "x"]))
                .unwrap_err()
                .code,
            ErrorCode::ARRAY_NOT_UNIQUE
        );

        // A tuple carries the same uniqueness contract at runtime.
        let schema = tuple([s(string()), s(string())]).unique_items();
        assert!(compile(schema.clone()).validate(&json!(["a", "b"])).is_ok());
        assert_eq!(
            compile(schema)
                .validate(&json!(["a", "a"]))
                .unwrap_err()
                .code,
            ErrorCode::ARRAY_NOT_UNIQUE
        );
    }

    #[test]
    fn unique_items_deep_values_are_stack_safe() {
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                const DEPTH: usize = 100_000;
                let a = deep_value(DEPTH, ZerxValue::Null);
                let b = deep_value(DEPTH, ZerxValue::Null);
                assert!(literal_eq(&a, &b));
                let items = vec![a, b];
                assert_eq!(first_duplicate(&items), Some((0, 1)));
                let v = ZerxValue::Array(items);
                assert_eq!(
                    UniqueItems.validate(&v).unwrap_err().code,
                    ErrorCode::ARRAY_NOT_UNIQUE
                );
                crate::value::dispose(v);

                let c = deep_value(DEPTH, ZerxValue::Null);
                let d = deep_value(DEPTH, ZerxValue::Bool(true));
                assert!(!literal_eq(&c, &d));
                let items = vec![c, d];
                assert_eq!(first_duplicate(&items), None);
                let v = ZerxValue::Array(items);
                assert!(UniqueItems.validate(&v).is_ok());
                crate::value::dispose(v);
            })
            .unwrap()
            .join()
            .unwrap();
    }

    #[test]
    fn forbidden_hash_collisions_decide_uniqueness_by_semantic_equality() {
        // Force every candidate into the same hash bucket; only semantic
        // equality may decide a duplicate pair.
        let collide = |items: &[ZerxValue]| first_duplicate_with(items, |_| 0);

        // Integer widths equal mathematically collide semantically.
        let widths = [
            ZerxValue::I64(1),
            ZerxValue::U64(1),
            ZerxValue::I128(1),
            ZerxValue::U128(1),
        ];
        assert_eq!(collide(&widths), Some((0, 1)));
        assert_eq!(collide(&widths[1..]), Some((0, 1)));
        assert_eq!(collide(&widths[2..]), Some((0, 1)));

        // Integral float and integer are mathematically equal.
        assert_eq!(
            collide(&[ZerxValue::I64(1), ZerxValue::F64(1.0)]),
            Some((0, 1))
        );
        assert_eq!(
            collide(&[ZerxValue::F64(1.0), ZerxValue::I64(1), ZerxValue::I64(1)]),
            Some((0, 1))
        );
        assert_eq!(
            collide(&[ZerxValue::F64(-0.0), ZerxValue::I64(1), ZerxValue::F64(0.0)]),
            Some((0, 2))
        );

        // NaN never equals NaN, even with identical forced hashes.
        assert_eq!(
            collide(&[ZerxValue::F64(f64::NAN), ZerxValue::F64(f64::NAN)]),
            None
        );

        // Object insertion order is ignored; nested array order is sensitive.
        let obj = |entries: [(&str, i64); 2]| {
            let mut m = crate::Map::new();
            for (k, v) in entries {
                m.insert(k, ZerxValue::I64(v));
            }
            ZerxValue::Object(m)
        };
        assert_eq!(
            collide(&[obj([("a", 1), ("b", 2)]), obj([("b", 2), ("a", 1)])]),
            Some((0, 1))
        );
        let one_two = || ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::I64(2)]);
        let two_one = ZerxValue::Array(vec![ZerxValue::I64(2), ZerxValue::I64(1)]);
        assert_eq!(collide(&[one_two(), two_one]), None);
        assert_eq!(collide(&[one_two(), one_two()]), Some((0, 1)));

        // Earliest matching index and earliest later item win.
        let items = [
            ZerxValue::I64(1),
            ZerxValue::F64(1.0),
            ZerxValue::U64(1),
            ZerxValue::I128(1),
        ];
        assert_eq!(collide(&items), Some((0, 1)));
        let items = [ZerxValue::F64(1.0), ZerxValue::I64(1), ZerxValue::U64(1)];
        assert_eq!(collide(&items), Some((0, 1)));
        // The public uniqueness validator uses the same collision-safe path.
        let dup = ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::U128(1)]);
        assert_eq!(
            UniqueItems.validate(&dup).unwrap_err().code,
            ErrorCode::ARRAY_NOT_UNIQUE
        );
    }

    #[test]
    fn semantic_value_hash_consistency_matrix() {
        use std::hash::{Hash, Hasher};
        fn hash(value: &ZerxValue) -> u64 {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            value.hash(&mut h);
            h.finish()
        }
        // Equal values across integer widths and signed zeros hash equally.
        let widths = [
            ZerxValue::I64(5),
            ZerxValue::U64(5),
            ZerxValue::I128(5),
            ZerxValue::U128(5),
        ];
        for pair in widths.windows(2) {
            assert_eq!(pair[0], pair[1]);
            assert_eq!(hash(&pair[0]), hash(&pair[1]));
        }
        assert_eq!(ZerxValue::F64(-0.0), ZerxValue::F64(0.0));
        assert_eq!(hash(&ZerxValue::F64(-0.0)), hash(&ZerxValue::F64(0.0)));
        // Integer and float classes are distinct for equality and hashing.
        assert_ne!(ZerxValue::I64(5), ZerxValue::F64(5.0));
        assert_ne!(hash(&ZerxValue::I64(5)), hash(&ZerxValue::F64(5.0)));
        // NaN is never equal to itself.
        assert_ne!(ZerxValue::F64(f64::NAN), ZerxValue::F64(f64::NAN));
        // Object key order hashes commutatively; nested array order does not.
        let mut a = crate::Map::new();
        a.insert("x", ZerxValue::I64(1));
        a.insert("y", ZerxValue::I64(2));
        let mut b = crate::Map::new();
        b.insert("y", ZerxValue::I64(2));
        b.insert("x", ZerxValue::I64(1));
        assert_eq!(hash(&ZerxValue::Object(a)), hash(&ZerxValue::Object(b)));
        let one_two = ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::I64(2)]);
        let two_one = ZerxValue::Array(vec![ZerxValue::I64(2), ZerxValue::I64(1)]);
        assert_ne!(one_two, two_one);
        assert_ne!(hash(&one_two), hash(&two_one));
    }

    #[test]
    fn discriminated_union_happy_path_and_config_errors() {
        let du = discriminated_union(
            "kind",
            [
                s(object([
                    ("kind", s(literal("human"))),
                    ("session", s(string())),
                ])),
                s(object([
                    ("kind", s(literal("tool"))),
                    ("tool", s(string())),
                ])),
            ],
        );
        let compiled = compile(du);
        assert!(compiled
            .validate(&json!({"kind": "human", "session": "s"}))
            .is_ok());
        assert!(compiled
            .validate(&json!({"kind": "tool", "tool": "t"}))
            .is_ok());
        let err = compiled.validate(&json!({"kind": "other"})).unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_DISCRIMINANT);
        let err = compiled.validate(&json!({"session": "s"})).unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_DISCRIMINANT);
        let err = compiled.validate(&json!(7)).unwrap_err();
        assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
        let err = compiled
            .validate(&json!({"kind": "human", "session": 7}))
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
        assert_eq!(err.path, vec!["session"]);

        // Compiled configuration diagnostics cover every malformed variant.
        let one = |field: Schema| s(object([("kind", field)]));
        let bad = [
            discriminated_union("kind", [s(number())]),
            discriminated_union("kind", [one(s(string()))]),
            discriminated_union("kind", [one(s(literal("human").optional()))]),
            discriminated_union("kind", [one(s(literal("human").default("human")))]),
            discriminated_union("kind", [one(s(literal("human").nullable()))]),
            discriminated_union("kind", [one(s(literal("human"))), one(s(literal("human")))]),
            discriminated_union("kind", [one(s(literal(1.0)))]),
        ];
        for schema in bad {
            let real: Schema = schema.into();
            assert_eq!(
                real.compile().unwrap_err().code,
                ErrorCode::INVALID_DISCRIMINATED_UNION
            );
        }
    }

    #[test]
    fn discriminator_integer_widths_dispatch_and_float_inputs_refuse() {
        let du = discriminated_union(
            "k",
            [
                s(object([("k", s(literal(-1i64))), ("payload", s(string()))])),
                s(object([
                    ("k", s(literal(u64::MAX))),
                    ("payload", s(string())),
                ])),
            ],
        );
        let compiled = compile(du);
        let input = |k: ZerxValue| {
            let mut map = crate::Map::new();
            map.insert("k", k);
            map.insert("payload", ZerxValue::String("x".into()));
            ZerxValue::Object(map)
        };
        for k in [
            ZerxValue::I64(-1),
            ZerxValue::I128(-1),
            ZerxValue::U64(u64::MAX),
            ZerxValue::U128(u128::from(u64::MAX)),
        ] {
            assert!(compiled.check(&input(k.clone())).is_ok(), "{k:?}");
            assert!(compiled.parse(input(k)).is_ok());
        }
        // An integral float keys as its integer, matching zerx 3.
        assert!(compiled.check(&input(ZerxValue::F64(-1.0))).is_ok());
        assert!(compiled.parse(input(ZerxValue::F64(-1.0))).is_ok());
        for k in [
            ZerxValue::F64(u64::MAX as f64),
            ZerxValue::F64(1.5),
            ZerxValue::F64(f64::NAN),
        ] {
            let err = compiled.check(&input(k.clone())).unwrap_err();
            assert_eq!(err.code, ErrorCode::INVALID_DISCRIMINANT, "{k:?}");
            assert_eq!(err.path, Vec::<String>::new(), "{k:?}");
            assert_eq!(err.received.as_deref(), Some("number"), "{k:?}");
            let parse_err = compiled.parse(input(k.clone())).unwrap_err();
            assert_eq!(parse_err.code, ErrorCode::INVALID_DISCRIMINANT, "{k:?}");
        }
    }
}
