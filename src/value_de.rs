// ZerxError is intentionally structured (144 B) for rich diagnostics; boxing
// it everywhere would worsen ergonomics for callers that always handle the Ok path.
#![allow(clippy::result_large_err)]

//! Borrowed serde deserialization from `&ZerxValue`.
//!
//! The public surface is the `Deserializer` impl on `&'de ZerxValue`. Every
//! recursive step below it goes through the private `ValueRef`, which carries
//! the container depth and frame counters; the public reference type itself has
//! no place to keep that state, so each entry creates a fresh root context.
//!
//! Error paths are relative to the value being deserialized. A failure below an
//! array element or object value carries only the segments from that value
//! downwards, and each adapter prepends its own segment while the error travels
//! outwards. An error returned by a public entry point is therefore
//! root-relative and no segment is added twice.

use serde::de::value::BorrowedStrDeserializer;
use serde::de::{
    self, DeserializeSeed, EnumAccess, Expected, MapAccess, SeqAccess, Unexpected, VariantAccess,
    Visitor,
};
use serde::Deserializer;
use std::cell::Cell;
use std::fmt;

use crate::schema::MAX_PARSE_DEPTH;
use crate::value::{Map, ZerxValue};
use crate::{ErrorCode, ZerxError};

// Transparent wrappers (`Option`, newtype structs) add no value level, only a
// deserializer stack frame. The budget mirrors the serializer's, so ordinary
// data of the full container depth can still carry two nested `Option`s per
// level while a chain made only of wrappers is bounded.
const MAX_DESERIALIZER_FRAMES: usize = 3 * MAX_PARSE_DEPTH;

/// Container levels and nested deserializer calls already entered on the path
/// to the current value. Mirrors the serializer's accounting so that a value
/// produced by `from_serialize` at the accepted boundary also deserializes
/// within the same boundary.
#[derive(Clone, Copy)]
struct Context {
    depth: usize,
    frame: usize,
}

impl Context {
    const ROOT: Context = Context { depth: 0, frame: 0 };

    /// Open one container level. Struct and tuple enum variants count as one
    /// level even though the stored value holds two nested containers, so their
    /// payload children reuse the variant's charged context.
    fn enter_container(self) -> Result<Context, ZerxError> {
        let depth = self.depth + 1;
        if depth > MAX_PARSE_DEPTH {
            return Err(depth_error());
        }
        let frame = self.frame + 1;
        if frame > MAX_DESERIALIZER_FRAMES {
            return Err(depth_error());
        }
        Ok(Context { depth, frame })
    }

    /// Re-enter for a transparent wrapper: same value level, one more frame.
    fn enter_wrapper(self) -> Result<Context, ZerxError> {
        let frame = self.frame + 1;
        if frame > MAX_DESERIALIZER_FRAMES {
            return Err(depth_error());
        }
        Ok(Context {
            depth: self.depth,
            frame,
        })
    }
}

fn depth_error() -> ZerxError {
    ZerxError::new(
        ErrorCode::PARSE_DEPTH_EXCEEDED,
        format!("input value nesting exceeds maximum depth of {MAX_PARSE_DEPTH}"),
    )
}

// ---------------------------------------------------------------------------
// Open error-code catalogue entry for this module (no edit to error.rs)
// ---------------------------------------------------------------------------

impl ErrorCode {
    pub const DESERIALIZATION_FAILED: ErrorCode = ErrorCode::new("deserialization_failed");
}

// ---------------------------------------------------------------------------
// serde::de::Error for ZerxError
// ---------------------------------------------------------------------------

impl de::Error for ZerxError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        ZerxError::new(ErrorCode::DESERIALIZATION_FAILED, msg.to_string())
    }
}

// ---------------------------------------------------------------------------
// Error helpers
// ---------------------------------------------------------------------------

pub(crate) fn deserialization_error(message: impl Into<String>) -> ZerxError {
    ZerxError::new(ErrorCode::DESERIALIZATION_FAILED, message.into())
}

pub(crate) fn non_finite_error(value: f64) -> ZerxError {
    deserialization_error(format!("non-finite float `{value}` cannot be deserialized"))
}

/// Prepend one path segment. Errors start relative to the failing value, so
/// prepending at each boundary yields a root-relative path with every segment
/// exactly once.
fn prepend_segment(mut error: ZerxError, segment: std::string::String) -> ZerxError {
    error.path.insert(0, segment);
    error
}

fn unexpected(value: &ZerxValue) -> Unexpected<'_> {
    match value {
        ZerxValue::Null => Unexpected::Unit,
        ZerxValue::Bool(value) => Unexpected::Bool(*value),
        ZerxValue::I64(value) => Unexpected::Signed(*value),
        ZerxValue::U64(value) => Unexpected::Unsigned(*value),
        // `Unexpected` has no 128-bit variant; the rendered descriptor names
        // the stored kind instead of narrowing the value.
        ZerxValue::I128(_) => Unexpected::Other("i128"),
        ZerxValue::U128(_) => Unexpected::Other("u128"),
        ZerxValue::F64(value) => Unexpected::Float(*value),
        ZerxValue::String(value) => Unexpected::Str(value.as_str()),
        ZerxValue::Bytes(value) => Unexpected::Bytes(value.as_slice()),
        ZerxValue::Array(_) => Unexpected::Seq,
        ZerxValue::Object(_) => Unexpected::Map,
    }
}

fn invalid_type(value: &ZerxValue, expected: &str) -> ZerxError {
    de::Error::invalid_type(unexpected(value), &expected)
}

fn invalid_type_expected(value: &ZerxValue, expected: &dyn Expected) -> ZerxError {
    de::Error::invalid_type(unexpected(value), expected)
}

/// Describes a numeric value that is a numeric variant but not exactly
/// representable in the requested target.
fn not_exact(value: &ZerxValue, expected: &str) -> ZerxError {
    match value {
        ZerxValue::I128(value) => {
            let described = format!("i128 `{value}`");
            de::Error::invalid_value(Unexpected::Other(&described), &expected)
        }
        ZerxValue::U128(value) => {
            let described = format!("u128 `{value}`");
            de::Error::invalid_value(Unexpected::Other(&described), &expected)
        }
        _ => de::Error::invalid_value(unexpected(value), &expected),
    }
}

/// A dynamic `Expected` description for messages that depend on the requested
/// struct, tuple length or enum payload shape.
struct ExpectedText(std::string::String);

impl Expected for ExpectedText {
    fn fmt(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

fn expected_text(text: impl Into<std::string::String>) -> ExpectedText {
    ExpectedText(text.into())
}

// ---------------------------------------------------------------------------
// Exact numeric conversions
// ---------------------------------------------------------------------------

// 2^127 and 2^128 are exact f64 values. Using them as exclusive upper bounds
// avoids the rounding of `MAX as f64`: `i64::MAX as f64` rounds up to 2^63, so
// a range written in terms of the target's MAX would wrongly accept 2^63.
const I128_LOWER: f64 = -170141183460469231731687303715884105728.0;
const I128_UPPER: f64 = 170141183460469231731687303715884105728.0;
const U128_UPPER: f64 = 340282366920938463463374607431768211456.0;

/// Exact integral float to i128. A finite float converts only when it is
/// integral and lies in the inclusive-lower / exclusive-upper interval; the
/// cast then yields exactly that integer. `-0.0` converts to zero.
fn float_to_i128(value: f64) -> Option<i128> {
    if !value.is_finite() || value.fract() != 0.0 || !(I128_LOWER..I128_UPPER).contains(&value) {
        return None;
    }
    Some(value as i128)
}

/// Exact integral float to u128. `-0.0` compares equal to `0.0` here and
/// converts to integer zero, as the signed path does.
fn float_to_u128(value: f64) -> Option<u128> {
    if !value.is_finite() || value.fract() != 0.0 || !(0.0..U128_UPPER).contains(&value) {
        return None;
    }
    Some(value as u128)
}

/// Exact widening of an i128 to f64. A saturating cast-back alone is not
/// enough: `i128::MAX as f64` rounds to 2^127, which saturates back to
/// `i128::MAX` and would look exact. Comparing the exact integer value of the
/// rounded float (`float_to_i128`) rejects it and every other rounded value.
fn i128_to_f64_exact(value: i128) -> Option<f64> {
    let converted = value as f64;
    if float_to_i128(converted) == Some(value) {
        Some(converted)
    } else {
        None
    }
}

/// Exact widening of a u128 to f64. `u128::MAX as f64` rounds to 2^128, which
/// the exclusive upper bound rejects instead of saturating back to `u128::MAX`.
fn u128_to_f64_exact(value: u128) -> Option<f64> {
    let converted = value as f64;
    if float_to_u128(converted) == Some(value) {
        Some(converted)
    } else {
        None
    }
}

/// Exact widening of an i128 to f32. The f32 value widens to an exact f64, so
/// the same exact-integer comparison decides representability; overflow to
/// infinity is rejected by the finiteness check.
fn i128_to_f32_exact(value: i128) -> Option<f32> {
    let converted = value as f32;
    if converted.is_finite() && float_to_i128(converted as f64) == Some(value) {
        Some(converted)
    } else {
        None
    }
}

fn u128_to_f32_exact(value: u128) -> Option<f32> {
    let converted = value as f32;
    if converted.is_finite() && float_to_u128(converted as f64) == Some(value) {
        Some(converted)
    } else {
        None
    }
}

/// Exact narrowing of a finite f64 to f32: the f32 value widened back must
/// equal the original bit-for-bit numerically, which rejects rounding,
/// underflow, overflow and saturation alike. Signed zero survives because the
/// widened `-0.0f32` is numerically equal to `-0.0f64`.
fn f64_to_f32_exact(value: f64) -> Option<f32> {
    let converted = value as f32;
    if converted.is_finite() && converted as f64 == value {
        Some(converted)
    } else {
        None
    }
}

/// Exact conversion to a signed integer target from any numeric variant.
pub(crate) fn numeric_to_signed<T: TryFrom<i128>>(
    value: &ZerxValue,
    expected: &str,
) -> Result<T, ZerxError> {
    match value {
        ZerxValue::F64(float) => {
            if !float.is_finite() {
                return Err(non_finite_error(*float));
            }
            float_to_i128(*float)
                .and_then(|wide| T::try_from(wide).ok())
                .ok_or_else(|| not_exact(value, expected))
        }
        ZerxValue::I64(number) => {
            T::try_from(*number as i128).map_err(|_| not_exact(value, expected))
        }
        ZerxValue::U64(number) => {
            T::try_from(*number as i128).map_err(|_| not_exact(value, expected))
        }
        ZerxValue::I128(number) => T::try_from(*number).map_err(|_| not_exact(value, expected)),
        ZerxValue::U128(number) => i128::try_from(*number)
            .ok()
            .and_then(|wide| T::try_from(wide).ok())
            .ok_or_else(|| not_exact(value, expected)),
        _ => Err(invalid_type(value, expected)),
    }
}

/// Exact conversion to an unsigned integer target from any numeric variant.
pub(crate) fn numeric_to_unsigned<T: TryFrom<u128>>(
    value: &ZerxValue,
    expected: &str,
) -> Result<T, ZerxError> {
    match value {
        ZerxValue::F64(float) => {
            if !float.is_finite() {
                return Err(non_finite_error(*float));
            }
            float_to_u128(*float)
                .and_then(|wide| T::try_from(wide).ok())
                .ok_or_else(|| not_exact(value, expected))
        }
        ZerxValue::I64(number) => u128::try_from(*number)
            .ok()
            .and_then(|wide| T::try_from(wide).ok())
            .ok_or_else(|| not_exact(value, expected)),
        ZerxValue::U64(number) => {
            T::try_from(*number as u128).map_err(|_| not_exact(value, expected))
        }
        ZerxValue::I128(number) => u128::try_from(*number)
            .ok()
            .and_then(|wide| T::try_from(wide).ok())
            .ok_or_else(|| not_exact(value, expected)),
        ZerxValue::U128(number) => T::try_from(*number).map_err(|_| not_exact(value, expected)),
        _ => Err(invalid_type(value, expected)),
    }
}

pub(crate) fn value_to_f64(value: &ZerxValue) -> Result<f64, ZerxError> {
    match value {
        ZerxValue::F64(float) => {
            if float.is_finite() {
                Ok(*float)
            } else {
                Err(non_finite_error(*float))
            }
        }
        ZerxValue::I64(number) => {
            i128_to_f64_exact(*number as i128).ok_or_else(|| not_exact(value, "f64"))
        }
        ZerxValue::U64(number) => {
            u128_to_f64_exact(*number as u128).ok_or_else(|| not_exact(value, "f64"))
        }
        ZerxValue::I128(number) => {
            i128_to_f64_exact(*number).ok_or_else(|| not_exact(value, "f64"))
        }
        ZerxValue::U128(number) => {
            u128_to_f64_exact(*number).ok_or_else(|| not_exact(value, "f64"))
        }
        _ => Err(invalid_type(value, "f64")),
    }
}

pub(crate) fn value_to_f32(value: &ZerxValue) -> Result<f32, ZerxError> {
    match value {
        ZerxValue::F64(float) => {
            if !float.is_finite() {
                return Err(non_finite_error(*float));
            }
            f64_to_f32_exact(*float).ok_or_else(|| not_exact(value, "f32"))
        }
        ZerxValue::I64(number) => {
            i128_to_f32_exact(*number as i128).ok_or_else(|| not_exact(value, "f32"))
        }
        ZerxValue::U64(number) => {
            u128_to_f32_exact(*number as u128).ok_or_else(|| not_exact(value, "f32"))
        }
        ZerxValue::I128(number) => {
            i128_to_f32_exact(*number).ok_or_else(|| not_exact(value, "f32"))
        }
        ZerxValue::U128(number) => {
            u128_to_f32_exact(*number).ok_or_else(|| not_exact(value, "f32"))
        }
        _ => Err(invalid_type(value, "f32")),
    }
}

// ---------------------------------------------------------------------------
// Value deserializer
// ---------------------------------------------------------------------------

/// Private borrowed deserializer carrying the traversal context. Each
/// recursive visit goes through a fresh `ValueRef` with the context charged
/// for the container or wrapper just entered.
#[derive(Clone, Copy)]
struct ValueRef<'de> {
    value: &'de ZerxValue,
    ctx: Context,
}

impl<'de> Deserializer<'de> for &'de ZerxValue {
    type Error = ZerxError;

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_any(visitor)
    }

    fn deserialize_bool<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_bool(visitor)
    }

    fn deserialize_i8<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_i8(visitor)
    }

    fn deserialize_i16<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_i16(visitor)
    }

    fn deserialize_i32<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_i32(visitor)
    }

    fn deserialize_i64<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_i64(visitor)
    }

    fn deserialize_i128<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_i128(visitor)
    }

    fn deserialize_u8<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_u8(visitor)
    }

    fn deserialize_u16<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_u16(visitor)
    }

    fn deserialize_u32<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_u32(visitor)
    }

    fn deserialize_u64<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_u64(visitor)
    }

    fn deserialize_u128<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_u128(visitor)
    }

    fn deserialize_f32<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_f32(visitor)
    }

    fn deserialize_f64<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_f64(visitor)
    }

    fn deserialize_char<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_char(visitor)
    }

    fn deserialize_str<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_str(visitor)
    }

    fn deserialize_string<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_string(visitor)
    }

    fn deserialize_bytes<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_bytes(visitor)
    }

    fn deserialize_byte_buf<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_byte_buf(visitor)
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_option(visitor)
    }

    fn deserialize_unit<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_unit(visitor)
    }

    fn deserialize_unit_struct<V>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_unit_struct(name, visitor)
    }

    fn deserialize_newtype_struct<V>(
        self,
        name: &'static str,
        visitor: V,
    ) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_newtype_struct(name, visitor)
    }

    fn deserialize_seq<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_seq(visitor)
    }

    fn deserialize_tuple<V>(self, len: usize, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_tuple(len, visitor)
    }

    fn deserialize_tuple_struct<V>(
        self,
        name: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_tuple_struct(name, len, visitor)
    }

    fn deserialize_map<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_map(visitor)
    }

    fn deserialize_struct<V>(
        self,
        name: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_struct(name, fields, visitor)
    }

    fn deserialize_enum<V>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_enum(name, variants, visitor)
    }

    fn deserialize_identifier<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_identifier(visitor)
    }

    fn deserialize_ignored_any<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        root(self).deserialize_ignored_any(visitor)
    }
}

fn root(value: &ZerxValue) -> ValueRef<'_> {
    ValueRef {
        value,
        ctx: Context::ROOT,
    }
}

impl<'de> Deserializer<'de> for ValueRef<'de> {
    type Error = ZerxError;

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        match self.value {
            ZerxValue::Null => visitor.visit_unit(),
            ZerxValue::Bool(value) => visitor.visit_bool(*value),
            ZerxValue::I64(value) => visitor.visit_i64(*value),
            ZerxValue::U64(value) => visitor.visit_u64(*value),
            ZerxValue::I128(value) => visitor.visit_i128(*value),
            ZerxValue::U128(value) => visitor.visit_u128(*value),
            ZerxValue::F64(value) => {
                // Dispatch the stored variant, never a coerced kind; NaN and
                // infinities are refused instead of inventing a numeric
                // equality for them.
                if value.is_finite() {
                    visitor.visit_f64(*value)
                } else {
                    Err(non_finite_error(*value))
                }
            }
            ZerxValue::String(value) => visitor.visit_borrowed_str(value.as_str()),
            ZerxValue::Bytes(value) => visitor.visit_borrowed_bytes(value.as_slice()),
            ZerxValue::Array(items) => {
                let ctx = self.ctx.enter_container()?;
                visit_array(items.as_slice(), ctx, visitor)
            }
            ZerxValue::Object(map) => {
                let ctx = self.ctx.enter_container()?;
                visit_object(map, ctx, visitor)
            }
        }
    }

    fn deserialize_bool<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        match self.value {
            ZerxValue::Bool(value) => visitor.visit_bool(*value),
            other => Err(invalid_type(other, "a boolean")),
        }
    }

    fn deserialize_i8<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_i8(numeric_to_signed::<i8>(self.value, "i8")?)
    }

    fn deserialize_i16<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_i16(numeric_to_signed::<i16>(self.value, "i16")?)
    }

    fn deserialize_i32<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_i32(numeric_to_signed::<i32>(self.value, "i32")?)
    }

    fn deserialize_i64<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_i64(numeric_to_signed::<i64>(self.value, "i64")?)
    }

    fn deserialize_i128<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_i128(numeric_to_signed::<i128>(self.value, "i128")?)
    }

    fn deserialize_u8<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_u8(numeric_to_unsigned::<u8>(self.value, "u8")?)
    }

    fn deserialize_u16<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_u16(numeric_to_unsigned::<u16>(self.value, "u16")?)
    }

    fn deserialize_u32<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_u32(numeric_to_unsigned::<u32>(self.value, "u32")?)
    }

    fn deserialize_u64<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_u64(numeric_to_unsigned::<u64>(self.value, "u64")?)
    }

    fn deserialize_u128<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_u128(numeric_to_unsigned::<u128>(self.value, "u128")?)
    }

    fn deserialize_f32<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_f32(value_to_f32(self.value)?)
    }

    fn deserialize_f64<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_f64(value_to_f64(self.value)?)
    }

    fn deserialize_char<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        match self.value {
            ZerxValue::String(value) => {
                let mut chars = value.chars();
                match (chars.next(), chars.next()) {
                    (Some(character), None) => visitor.visit_char(character),
                    _ => Err(de::Error::invalid_value(
                        Unexpected::Str(value.as_str()),
                        &"a single character",
                    )),
                }
            }
            other => Err(invalid_type(other, "a char")),
        }
    }

    fn deserialize_str<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        match self.value {
            ZerxValue::String(value) => visitor.visit_borrowed_str(value.as_str()),
            other => Err(invalid_type(other, "a string")),
        }
    }

    fn deserialize_string<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        self.deserialize_str(visitor)
    }

    fn deserialize_bytes<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        match self.value {
            ZerxValue::Bytes(value) => visitor.visit_borrowed_bytes(value.as_slice()),
            other => Err(invalid_type(other, "bytes")),
        }
    }

    fn deserialize_byte_buf<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        self.deserialize_bytes(visitor)
    }

    fn deserialize_option<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        match self.value {
            // The 3.x serialization convention maps None to Null and drops the
            // Some wrapper; Null is therefore None and every other value Some.
            ZerxValue::Null => visitor.visit_none(),
            _ => {
                let ctx = self.ctx.enter_wrapper()?;
                visitor.visit_some(ValueRef {
                    value: self.value,
                    ctx,
                })
            }
        }
    }

    fn deserialize_unit<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        match self.value {
            ZerxValue::Null => visitor.visit_unit(),
            other => Err(invalid_type(other, "unit")),
        }
    }

    fn deserialize_unit_struct<V>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        self.deserialize_unit(visitor)
    }

    fn deserialize_newtype_struct<V>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        let ctx = self.ctx.enter_wrapper()?;
        visitor.visit_newtype_struct(ValueRef {
            value: self.value,
            ctx,
        })
    }

    fn deserialize_seq<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        match self.value {
            ZerxValue::Array(items) => {
                let ctx = self.ctx.enter_container()?;
                visit_array(items.as_slice(), ctx, visitor)
            }
            other => Err(invalid_type(other, "a sequence")),
        }
    }

    fn deserialize_tuple<V>(self, len: usize, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        match self.value {
            ZerxValue::Array(items) => {
                if items.len() != len {
                    return Err(de::Error::invalid_length(
                        items.len(),
                        &expected_text(format!("a tuple of length {len}")),
                    ));
                }
                let ctx = self.ctx.enter_container()?;
                visit_array(items.as_slice(), ctx, visitor)
            }
            other => Err(invalid_type(other, "a tuple")),
        }
    }

    fn deserialize_tuple_struct<V>(
        self,
        name: &'static str,
        len: usize,
        visitor: V,
    ) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        match self.value {
            ZerxValue::Array(items) => {
                if items.len() != len {
                    return Err(de::Error::invalid_length(
                        items.len(),
                        &expected_text(format!("tuple struct {name} with {len} elements")),
                    ));
                }
                let ctx = self.ctx.enter_container()?;
                visit_array(items.as_slice(), ctx, visitor)
            }
            other => Err(invalid_type_expected(
                other,
                &expected_text(format!("tuple struct {name}")),
            )),
        }
    }

    fn deserialize_map<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        match self.value {
            ZerxValue::Object(map) => {
                let ctx = self.ctx.enter_container()?;
                visit_object(map, ctx, visitor)
            }
            other => Err(invalid_type(other, "a map")),
        }
    }

    fn deserialize_struct<V>(
        self,
        name: &'static str,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        match self.value {
            ZerxValue::Object(map) => {
                let ctx = self.ctx.enter_container()?;
                visit_object(map, ctx, visitor)
            }
            other => Err(invalid_type_expected(
                other,
                &expected_text(format!("struct {name}")),
            )),
        }
    }

    fn deserialize_enum<V>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        match self.value {
            // Unit variant: the serializer emits the variant name, which adds
            // no container level.
            ZerxValue::String(variant) => visitor.visit_enum(EnumAccessImpl {
                variant: variant.as_str(),
                payload: EnumPayload::Unit,
                ctx: self.ctx,
            }),
            // Newtype, tuple and struct variants are exactly one-key objects:
            // the key is the variant name and the value its payload. The
            // object is the variant's single container level.
            ZerxValue::Object(map) => {
                if map.len() != 1 {
                    return Err(de::Error::invalid_length(
                        map.len(),
                        &expected_text("an enum variant object with exactly one entry"),
                    ));
                }
                let (variant, payload) = map
                    .get_entry(0)
                    .expect("one-entry object must have positional access");
                let ctx = self.ctx.enter_container()?;
                visitor.visit_enum(EnumAccessImpl {
                    variant,
                    payload: EnumPayload::Value(payload),
                    ctx,
                })
            }
            other => Err(invalid_type(other, "an enum")),
        }
    }

    fn deserialize_identifier<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        match self.value {
            ZerxValue::String(value) => visitor.visit_borrowed_str(value.as_str()),
            other => Err(invalid_type(other, "a string identifier")),
        }
    }

    fn deserialize_ignored_any<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        // Ignored values are accepted whatever the variant holds, without
        // inspecting or traversing children (and without rejecting non-finite
        // floats, which only typed numeric requests judge).
        visitor.visit_unit()
    }
}

// ---------------------------------------------------------------------------
// Sequence and map adapters
// ---------------------------------------------------------------------------

/// Deserializes an array's elements, then rejects any element left unconsumed
/// when the visitor returned success early.
fn visit_array<'de, V>(
    items: &'de [ZerxValue],
    ctx: Context,
    visitor: V,
) -> Result<V::Value, ZerxError>
where
    V: Visitor<'de>,
{
    let next = Cell::new(0);
    let result = visitor.visit_seq(SeqAccessImpl {
        items,
        next: &next,
        ctx,
    })?;
    let consumed = next.get();
    if consumed < items.len() {
        return Err(prepend_segment(
            deserialization_error(format!(
                "sequence has {} unconsumed element(s)",
                items.len() - consumed
            )),
            consumed.to_string(),
        ));
    }
    Ok(result)
}

struct SeqAccessImpl<'de, 'a> {
    items: &'de [ZerxValue],
    next: &'a Cell<usize>,
    ctx: Context,
}

impl<'de> SeqAccess<'de> for SeqAccessImpl<'de, '_> {
    type Error = ZerxError;

    fn next_element_seed<T>(&mut self, seed: T) -> Result<Option<T::Value>, ZerxError>
    where
        T: DeserializeSeed<'de>,
    {
        let index = self.next.get();
        let Some(item) = self.items.get(index) else {
            return Ok(None);
        };
        self.next.set(index + 1);
        let child = ValueRef {
            value: item,
            ctx: self.ctx,
        };
        match seed.deserialize(child) {
            Ok(value) => Ok(Some(value)),
            Err(error) => Err(prepend_segment(error, index.to_string())),
        }
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.items.len() - self.next.get())
    }
}

/// Deserializes an object's entries, then rejects entries left unconsumed when
/// the visitor returned success early.
fn visit_object<'de, V>(map: &'de Map, ctx: Context, visitor: V) -> Result<V::Value, ZerxError>
where
    V: Visitor<'de>,
{
    let state = MapState::default();
    let result = visitor.visit_map(MapAccessImpl {
        map,
        state: &state,
        ctx,
    })?;
    if let Some(index) = state.pending.get() {
        let (key, _) = map
            .get_entry(index)
            .expect("pending map key must name a live entry");
        return Err(prepend_segment(
            deserialization_error(format!(
                "map key {key:?} was yielded without consuming its value"
            )),
            key.to_owned(),
        ));
    }
    let next = state.next.get();
    if next < map.len() {
        let (key, _) = map
            .get_entry(next)
            .expect("unconsumed map key must name a live entry");
        return Err(prepend_segment(
            deserialization_error(format!(
                "map has {} unconsumed entry/entries",
                map.len() - next
            )),
            key.to_owned(),
        ));
    }
    Ok(result)
}

#[derive(Default)]
struct MapState {
    next: Cell<usize>,
    pending: Cell<Option<usize>>,
}

struct MapAccessImpl<'de, 'a> {
    map: &'de Map,
    state: &'a MapState,
    ctx: Context,
}

impl<'de> MapAccess<'de> for MapAccessImpl<'de, '_> {
    type Error = ZerxError;

    fn next_key_seed<K>(&mut self, seed: K) -> Result<Option<K::Value>, ZerxError>
    where
        K: DeserializeSeed<'de>,
    {
        if self.state.pending.get().is_some() {
            return Err(deserialization_error(
                "map value must be deserialized before the next key is requested",
            ));
        }
        let index = self.state.next.get();
        let Some((key, _)) = self.map.get_entry(index) else {
            return Ok(None);
        };
        self.state.next.set(index + 1);
        self.state.pending.set(Some(index));
        match seed.deserialize(KeyDeserializer {
            key,
            frame: self.ctx.frame,
        }) {
            Ok(value) => Ok(Some(value)),
            Err(error) => Err(prepend_segment(error, key.to_owned())),
        }
    }

    fn next_value_seed<V>(&mut self, seed: V) -> Result<V::Value, ZerxError>
    where
        V: DeserializeSeed<'de>,
    {
        let index = self
            .state
            .pending
            .take()
            .ok_or_else(|| deserialization_error("map value requested before its key"))?;
        let (key, value) = self
            .map
            .get_entry(index)
            .expect("pending map value must name a live entry");
        let child = ValueRef {
            value,
            ctx: self.ctx,
        };
        seed.deserialize(child)
            .map_err(|error| prepend_segment(error, key.to_owned()))
    }

    fn size_hint(&self) -> Option<usize> {
        let remaining = self.map.len() - self.state.next.get();
        Some(remaining + usize::from(self.state.pending.get().is_some()))
    }
}

// ---------------------------------------------------------------------------
// Enum adapters
// ---------------------------------------------------------------------------

enum EnumPayload<'de> {
    /// A unit variant stored as its bare variant name.
    Unit,
    /// The payload value of a one-key variant object.
    Value(&'de ZerxValue),
}

struct EnumAccessImpl<'de> {
    variant: &'de str,
    payload: EnumPayload<'de>,
    ctx: Context,
}

impl<'de> EnumAccess<'de> for EnumAccessImpl<'de> {
    type Error = ZerxError;
    type Variant = VariantAccessImpl<'de>;

    fn variant_seed<V>(self, seed: V) -> Result<(V::Value, Self::Variant), ZerxError>
    where
        V: DeserializeSeed<'de>,
    {
        let variant = self.variant;
        let identifier = BorrowedStrDeserializer::<ZerxError>::new(variant);
        let value = match seed.deserialize(identifier) {
            Ok(value) => value,
            Err(error) => return Err(prepend_segment(error, variant.to_owned())),
        };
        Ok((
            value,
            VariantAccessImpl {
                variant,
                payload: self.payload,
                ctx: self.ctx,
            },
        ))
    }
}

struct VariantAccessImpl<'de> {
    variant: &'de str,
    payload: EnumPayload<'de>,
    ctx: Context,
}

impl<'de> VariantAccess<'de> for VariantAccessImpl<'de> {
    type Error = ZerxError;

    fn unit_variant(self) -> Result<(), ZerxError> {
        match self.payload {
            EnumPayload::Unit => Ok(()),
            EnumPayload::Value(value) => match value {
                // An externally tagged unit variant written as a one-key
                // object accepts a Null payload, like the unit path itself.
                ZerxValue::Null => Ok(()),
                other => Err(prepend_segment(
                    invalid_type(other, "unit"),
                    self.variant.to_owned(),
                )),
            },
        }
    }

    fn newtype_variant_seed<T>(self, seed: T) -> Result<T::Value, ZerxError>
    where
        T: DeserializeSeed<'de>,
    {
        let variant = self.variant;
        match self.payload {
            EnumPayload::Unit => Err(prepend_segment(
                deserialization_error(format!(
                    "variant {variant:?} is a unit variant without a newtype payload"
                )),
                variant.to_owned(),
            )),
            EnumPayload::Value(value) => {
                let child = ValueRef {
                    value,
                    ctx: self.ctx,
                };
                seed.deserialize(child)
                    .map_err(|error| prepend_segment(error, variant.to_owned()))
            }
        }
    }

    fn tuple_variant<V>(self, len: usize, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        let variant = self.variant;
        match self.payload {
            EnumPayload::Unit => Err(prepend_segment(
                deserialization_error(format!(
                    "variant {variant:?} is a unit variant without a tuple payload"
                )),
                variant.to_owned(),
            )),
            EnumPayload::Value(value) => {
                let ZerxValue::Array(items) = value else {
                    return Err(prepend_segment(
                        invalid_type(value, "a tuple variant payload"),
                        variant.to_owned(),
                    ));
                };
                if items.len() != len {
                    return Err(prepend_segment(
                        de::Error::invalid_length(
                            items.len(),
                            &expected_text(format!("a tuple variant of length {len}")),
                        ),
                        variant.to_owned(),
                    ));
                }
                visit_array(items.as_slice(), self.ctx, visitor)
                    .map_err(|error| prepend_segment(error, variant.to_owned()))
            }
        }
    }

    fn struct_variant<V>(
        self,
        _fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        let variant = self.variant;
        match self.payload {
            EnumPayload::Unit => Err(prepend_segment(
                deserialization_error(format!(
                    "variant {variant:?} is a unit variant without a struct payload"
                )),
                variant.to_owned(),
            )),
            EnumPayload::Value(value) => {
                let ZerxValue::Object(map) = value else {
                    return Err(prepend_segment(
                        invalid_type(value, "a struct variant payload"),
                        variant.to_owned(),
                    ));
                };
                visit_object(map, self.ctx, visitor)
                    .map_err(|error| prepend_segment(error, variant.to_owned()))
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Textual map key deserializer
// ---------------------------------------------------------------------------

/// Map keys are stored as strings. This adapter is the only place where the
/// textual spellings `MapKeySerializer` emits for bool, integer, float, char,
/// unit-enum and newtype keys may be decoded back into typed keys: bool is
/// exactly `true`/`false`, integers are parsed with checked range and must
/// equal the canonical decimal `to_string` spelling the serializer emits (no
/// `+`, no redundant leading zeros, no `-0`), floats are parsed and must be
/// finite and equal the shortest round-trip `to_string` spelling of the parsed
/// value (so rounding and underflow are refused, and non-finite lexemes such
/// as `NaN` or `inf` are refused although the serializer can emit them), and
/// char is exactly one Unicode scalar. Compound keys the serializer refuses
/// stay unsupported. Ordinary `ZerxValue::String` values are never consulted
/// here, so `"42"` cannot deserialize as an integer value.
///
/// Identity that serialization shares or loses (a key spelled `"2"` could have
/// been a `u8`, `u64`, a `char` or a `String`) cannot be recovered from the
/// stored text; the caller's requested key type decides the decoding.
struct KeyDeserializer<'de> {
    key: &'de str,
    frame: usize,
}

impl<'de> KeyDeserializer<'de> {
    fn nested(self) -> Result<Self, ZerxError> {
        let frame = self.frame + 1;
        if frame > MAX_DESERIALIZER_FRAMES {
            return Err(depth_error());
        }
        Ok(KeyDeserializer {
            key: self.key,
            frame,
        })
    }

    fn parse_text<T: std::str::FromStr>(&self, expected: &str) -> Result<T, ZerxError> {
        self.key
            .parse::<T>()
            .map_err(|_| de::Error::invalid_value(Unexpected::Str(self.key), &expected))
    }

    /// Integer keys accept only the canonical decimal spelling the serializer
    /// emits, so alternate forms such as `+5`, `007` or `-0` are refused even
    /// though `str::parse` would read them.
    fn parse_integer_key<T>(&self, expected: &str) -> Result<T, ZerxError>
    where
        T: std::str::FromStr + fmt::Display,
    {
        let parsed = self.parse_text::<T>(expected)?;
        if parsed.to_string() != self.key {
            return Err(de::Error::invalid_value(
                Unexpected::Str(self.key),
                &expected,
            ));
        }
        Ok(parsed)
    }

    fn parse_f64_key(&self) -> Result<f64, ZerxError> {
        let value = self.parse_text::<f64>("f64")?;
        if !value.is_finite() {
            return Err(deserialization_error(format!(
                "non-finite float key {:?} is not accepted",
                self.key
            )));
        }
        // The serializer emits `f64::to_string`; accepting only its shortest
        // round-trip spelling rejects rounded, overflowing and underflowing
        // lexemes that no serializer output could have produced.
        if value.to_string() != self.key {
            return Err(de::Error::invalid_value(
                Unexpected::Str(self.key),
                &"a shortest round-trip f64 key",
            ));
        }
        Ok(value)
    }

    fn parse_f32_key(&self) -> Result<f32, ZerxError> {
        let value = self.parse_text::<f32>("f32")?;
        if !value.is_finite() {
            return Err(deserialization_error(format!(
                "non-finite float key {:?} is not accepted",
                self.key
            )));
        }
        if value.to_string() != self.key {
            return Err(de::Error::invalid_value(
                Unexpected::Str(self.key),
                &"a shortest round-trip f32 key",
            ));
        }
        Ok(value)
    }

    fn unsupported(&self, kind: &str) -> ZerxError {
        deserialization_error(format!(
            "map key {:?} cannot be deserialized as {kind}: only textual scalar, char, unit-enum and newtype keys are supported",
            self.key
        ))
    }
}

impl<'de> Deserializer<'de> for KeyDeserializer<'de> {
    type Error = ZerxError;

    fn deserialize_any<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_borrowed_str(self.key)
    }

    fn deserialize_bool<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        match self.key {
            "true" => visitor.visit_bool(true),
            "false" => visitor.visit_bool(false),
            other => Err(de::Error::invalid_value(
                Unexpected::Str(other),
                &"a boolean key",
            )),
        }
    }

    fn deserialize_i8<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_i8(self.parse_integer_key::<i8>("i8")?)
    }

    fn deserialize_i16<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_i16(self.parse_integer_key::<i16>("i16")?)
    }

    fn deserialize_i32<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_i32(self.parse_integer_key::<i32>("i32")?)
    }

    fn deserialize_i64<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_i64(self.parse_integer_key::<i64>("i64")?)
    }

    fn deserialize_i128<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_i128(self.parse_integer_key::<i128>("i128")?)
    }

    fn deserialize_u8<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_u8(self.parse_integer_key::<u8>("u8")?)
    }

    fn deserialize_u16<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_u16(self.parse_integer_key::<u16>("u16")?)
    }

    fn deserialize_u32<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_u32(self.parse_integer_key::<u32>("u32")?)
    }

    fn deserialize_u64<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_u64(self.parse_integer_key::<u64>("u64")?)
    }

    fn deserialize_u128<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_u128(self.parse_integer_key::<u128>("u128")?)
    }

    fn deserialize_f32<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_f32(self.parse_f32_key()?)
    }

    fn deserialize_f64<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_f64(self.parse_f64_key()?)
    }

    fn deserialize_char<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        let mut chars = self.key.chars();
        match (chars.next(), chars.next()) {
            (Some(character), None) => visitor.visit_char(character),
            _ => Err(de::Error::invalid_value(
                Unexpected::Str(self.key),
                &"a single character key",
            )),
        }
    }

    fn deserialize_str<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_borrowed_str(self.key)
    }

    fn deserialize_string<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        self.deserialize_str(visitor)
    }

    fn deserialize_bytes<V>(self, _visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        Err(self.unsupported("bytes"))
    }

    fn deserialize_byte_buf<V>(self, _visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        Err(self.unsupported("a byte buffer"))
    }

    fn deserialize_option<V>(self, _visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        Err(self.unsupported("an option"))
    }

    fn deserialize_unit<V>(self, _visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        Err(self.unsupported("unit"))
    }

    fn deserialize_unit_struct<V>(
        self,
        _name: &'static str,
        _visitor: V,
    ) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        Err(self.unsupported("a unit struct"))
    }

    fn deserialize_newtype_struct<V>(
        self,
        _name: &'static str,
        visitor: V,
    ) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        let nested = self.nested()?;
        visitor.visit_newtype_struct(nested)
    }

    fn deserialize_seq<V>(self, _visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        Err(self.unsupported("a sequence"))
    }

    fn deserialize_tuple<V>(self, _len: usize, _visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        Err(self.unsupported("a tuple"))
    }

    fn deserialize_tuple_struct<V>(
        self,
        _name: &'static str,
        _len: usize,
        _visitor: V,
    ) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        Err(self.unsupported("a tuple struct"))
    }

    fn deserialize_map<V>(self, _visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        Err(self.unsupported("a map"))
    }

    fn deserialize_struct<V>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        _visitor: V,
    ) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        Err(self.unsupported("a struct"))
    }

    fn deserialize_enum<V>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        // Unit-variant enum keys: the shared string deserializer provides the
        // identifier and a unit-only variant access. Newtype variant keys are
        // refused by `MapKeySerializer`, so no other variant form is reachable.
        BorrowedStrDeserializer::<ZerxError>::new(self.key)
            .deserialize_enum(name, variants, visitor)
    }

    fn deserialize_identifier<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_borrowed_str(self.key)
    }

    fn deserialize_ignored_any<V>(self, visitor: V) -> Result<V::Value, ZerxError>
    where
        V: Visitor<'de>,
    {
        visitor.visit_unit()
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

// These tests live with the private deserialization module rather than in the
// existing `value` module's unit tests: they exercise the borrowed
// `Deserializer` implementation, its adapters and its error-path wrapping, and
// place the value-deserialization boundary next to the code that owns it.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::value::Map;
    use serde::de::IgnoredAny;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::collections::BTreeMap;
    use std::fmt;

    // --- helpers ---------------------------------------------------------

    fn object(entries: &[(&str, ZerxValue)]) -> ZerxValue {
        let mut map = Map::new();
        for (key, value) in entries {
            map.insert(*key, value.clone());
        }
        ZerxValue::Object(map)
    }

    fn decode<T: serde::de::DeserializeOwned>(value: &ZerxValue) -> Result<T, ZerxError> {
        T::deserialize(value)
    }

    fn accept<T: serde::de::DeserializeOwned + PartialEq + fmt::Debug>(
        value: &ZerxValue,
        expected: T,
    ) {
        assert_eq!(decode::<T>(value).unwrap(), expected, "value {value:?}");
    }

    fn assert_failed<T: fmt::Debug>(result: Result<T, ZerxError>, context: &str) -> ZerxError {
        match result {
            Ok(value) => panic!("{context}: expected failure, got {value:?}"),
            Err(error) => {
                assert_eq!(
                    error.code,
                    ErrorCode::DESERIALIZATION_FAILED,
                    "{context}: {error:?}"
                );
                error
            }
        }
    }

    fn reject<T: serde::de::DeserializeOwned + fmt::Debug>(value: &ZerxValue) -> ZerxError {
        assert_failed(decode::<T>(value), &format!("{value:?}"))
    }

    fn assert_depth_failed<T: fmt::Debug>(
        result: Result<T, ZerxError>,
        context: &str,
    ) -> ZerxError {
        match result {
            Ok(value) => panic!("{context}: expected depth refusal, got {value:?}"),
            Err(error) => {
                assert_eq!(
                    error.code,
                    ErrorCode::PARSE_DEPTH_EXCEEDED,
                    "{context}: {error:?}"
                );
                error
            }
        }
    }

    fn assert_non_finite<T: fmt::Debug>(result: Result<T, ZerxError>, context: &str) {
        let error = assert_failed(result, context);
        assert!(
            error.message.contains("non-finite"),
            "{context}: {}",
            error.message
        );
    }

    fn roundtrip<T>(original: T)
    where
        T: Serialize + serde::de::DeserializeOwned + PartialEq + fmt::Debug,
    {
        let value = ZerxValue::from_serialize(&original).expect("serialize to ZerxValue");
        let decoded = T::deserialize(&value).expect("deserialize from ZerxValue");
        assert_eq!(decoded, original);
    }

    fn on_2mb_thread<F: FnOnce() + Send + 'static>(f: F) {
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(f)
            .expect("spawn deep-test thread")
            .join()
            .expect("deep-test thread panicked");
    }

    fn zerx_arrays(depth: usize, leaf: ZerxValue) -> ZerxValue {
        let mut value = leaf;
        for _ in 0..depth {
            value = ZerxValue::Array(vec![value]);
        }
        value
    }

    fn zerx_objects(depth: usize, leaf: ZerxValue) -> ZerxValue {
        let mut value = leaf;
        for _ in 0..depth {
            let mut map = Map::new();
            map.insert("k", value);
            value = ZerxValue::Object(map);
        }
        value
    }

    // --- shared test types -----------------------------------------------

    /// Native bytes path: serialize via `serialize_bytes`, deserialize via
    /// `deserialize_bytes` (no serde_bytes dependency).
    #[derive(Debug, PartialEq, Clone)]
    struct Blob(Vec<u8>);

    impl Serialize for Blob {
        fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
            ser.serialize_bytes(&self.0)
        }
    }

    impl<'de> Deserialize<'de> for Blob {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Blob, D::Error> {
            struct BlobVisitor;
            impl<'de> Visitor<'de> for BlobVisitor {
                type Value = Blob;
                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("bytes")
                }
                fn visit_bytes<E: de::Error>(self, value: &[u8]) -> Result<Blob, E> {
                    Ok(Blob(value.to_vec()))
                }
                fn visit_borrowed_bytes<E: de::Error>(self, value: &'de [u8]) -> Result<Blob, E> {
                    Ok(Blob(value.to_vec()))
                }
                fn visit_byte_buf<E: de::Error>(self, value: Vec<u8>) -> Result<Blob, E> {
                    Ok(Blob(value))
                }
            }
            deserializer.deserialize_bytes(BlobVisitor)
        }
    }

    /// Byte-buffer path: deserializes through `deserialize_byte_buf`.
    #[derive(Debug, PartialEq)]
    struct ByteBuf(Vec<u8>);

    impl<'de> Deserialize<'de> for ByteBuf {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<ByteBuf, D::Error> {
            struct ByteBufVisitor;
            impl<'de> Visitor<'de> for ByteBufVisitor {
                type Value = ByteBuf;
                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("a byte buffer")
                }
                fn visit_bytes<E: de::Error>(self, value: &[u8]) -> Result<ByteBuf, E> {
                    Ok(ByteBuf(value.to_vec()))
                }
                fn visit_borrowed_bytes<E: de::Error>(
                    self,
                    value: &'de [u8],
                ) -> Result<ByteBuf, E> {
                    Ok(ByteBuf(value.to_vec()))
                }
                fn visit_byte_buf<E: de::Error>(self, value: Vec<u8>) -> Result<ByteBuf, E> {
                    Ok(ByteBuf(value))
                }
            }
            deserializer.deserialize_byte_buf(ByteBufVisitor)
        }
    }

    #[derive(Serialize, Deserialize, PartialEq, Debug, Clone, Copy)]
    struct Wrapper(i64);

    #[derive(Serialize, Deserialize, PartialEq, Debug, Clone, Copy)]
    struct PairT(i16, bool);

    #[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Debug, Clone, Copy)]
    enum KeyKind {
        Alpha,
        Beta,
    }

    #[derive(Serialize, Deserialize, PartialEq, Debug, Clone)]
    enum Shape {
        Unit,
        New(i64),
        Tup(i64, bool),
        Struc { a: i64, b: String },
    }

    #[derive(Serialize, Deserialize, PartialEq, Debug, Clone)]
    struct Inner {
        a: i32,
        b: Option<String>,
        pair: PairT,
        wrapped: Wrapper,
    }

    #[derive(Serialize, Deserialize, PartialEq, Debug, Clone)]
    struct Record {
        flag: bool,
        tiny: i8,
        small: u8,
        signed: i64,
        unsigned: u64,
        wide_signed: i128,
        wide_unsigned: u128,
        float32: f32,
        float64: f64,
        text: String,
        letter: char,
        maybe_u32: Option<u32>,
        maybe_text: Option<String>,
        tuple: (i16, u8),
        pair: PairT,
        wrapper: Wrapper,
        list: Vec<i64>,
        keyed_text: BTreeMap<String, i64>,
        keyed_int: BTreeMap<i64, String>,
        keyed_unit: BTreeMap<KeyKind, i64>,
        keyed_bool: BTreeMap<bool, i64>,
        keyed_char: BTreeMap<char, i64>,
        shape: Shape,
        shapes: Vec<Shape>,
        blob: Blob,
        inner: Inner,
    }

    // --- full trait dispatch and error shape -----------------------------

    #[test]
    fn deserialization_failed_code_and_root_path() {
        assert_eq!(
            ErrorCode::DESERIALIZATION_FAILED.as_str(),
            "deserialization_failed"
        );
        let error = assert_failed(decode::<i64>(&ZerxValue::String("42".into())), "string 42");
        assert!(error.path.is_empty());
        assert!(error.message.contains("invalid type"));
        assert_eq!(
            error.to_json()["code"],
            serde_json::json!("deserialization_failed")
        );
    }

    #[test]
    fn scalar_roundtrips_through_from_serialize() {
        roundtrip(true);
        roundtrip(false);
        roundtrip(i8::MIN);
        roundtrip(i8::MAX);
        roundtrip(i16::MIN);
        roundtrip(i16::MAX);
        roundtrip(i32::MIN);
        roundtrip(i32::MAX);
        roundtrip(i64::MIN);
        roundtrip(i64::MAX);
        roundtrip(i128::MIN);
        roundtrip(i128::MAX);
        roundtrip(u8::MAX);
        roundtrip(u16::MAX);
        roundtrip(u32::MAX);
        roundtrip(u64::MAX);
        roundtrip(u128::MAX);
        roundtrip(0.0f32);
        roundtrip(-0.0f32);
        roundtrip(f32::MAX);
        roundtrip(f32::MIN_POSITIVE);
        roundtrip(1.5f32);
        roundtrip(0.0f64);
        roundtrip(-0.0f64);
        roundtrip(f64::MAX);
        roundtrip(f64::MIN_POSITIVE);
        roundtrip(1.5f64);
        roundtrip(String::new());
        roundtrip("text ✓ 😀".to_string());
        roundtrip('é');
        roundtrip('😀');
        roundtrip(());
        roundtrip(Wrapper(-7));
        roundtrip(PairT(-7, true));
        roundtrip((1i64, true));
        roundtrip(Option::<i64>::None);
        roundtrip(Some(5i64));
        roundtrip(Some(String::new()));
        roundtrip(Vec::<i64>::new());
        roundtrip(vec![1i64, 2, 3]);
        roundtrip(Blob(vec![]));
        roundtrip(Blob(vec![0, 1, 2, 255]));
        roundtrip(Shape::Unit);
        roundtrip(Shape::New(-9));
        roundtrip(Shape::Tup(7, true));
        roundtrip(Shape::Struc {
            a: 1,
            b: "x".into(),
        });
    }

    // --- numeric boundary matrix -----------------------------------------

    #[test]
    fn signed_integer_targets_use_checked_bounds_across_widths() {
        accept(&ZerxValue::I64(-128), -128i8);
        accept(&ZerxValue::I64(127), 127i8);
        reject::<i8>(&ZerxValue::I64(-129));
        reject::<i8>(&ZerxValue::I64(128));
        accept(&ZerxValue::U64(127), 127i8);
        reject::<i8>(&ZerxValue::U64(128));
        accept(&ZerxValue::I128(-128), -128i8);
        accept(&ZerxValue::U128(127), 127i8);
        reject::<i8>(&ZerxValue::U128(128));
        reject::<i8>(&ZerxValue::U128(u128::MAX));

        accept(&ZerxValue::I64(i16::MIN as i64), i16::MIN);
        accept(&ZerxValue::I64(i16::MAX as i64), i16::MAX);
        reject::<i16>(&ZerxValue::I64(i16::MIN as i64 - 1));
        reject::<i16>(&ZerxValue::I64(i16::MAX as i64 + 1));

        accept(&ZerxValue::I64(i32::MIN as i64), i32::MIN);
        accept(&ZerxValue::I64(i32::MAX as i64), i32::MAX);
        reject::<i32>(&ZerxValue::I64(i32::MIN as i64 - 1));
        reject::<i32>(&ZerxValue::I64(i32::MAX as i64 + 1));
        accept(&ZerxValue::U64(i32::MAX as u64), i32::MAX);
        reject::<i32>(&ZerxValue::U64(i32::MAX as u64 + 1));

        accept(&ZerxValue::I64(i64::MIN), i64::MIN);
        accept(&ZerxValue::I64(i64::MAX), i64::MAX);
        accept(&ZerxValue::U64(i64::MAX as u64), i64::MAX);
        reject::<i64>(&ZerxValue::U64(1 << 63));
        reject::<i64>(&ZerxValue::U64((1 << 63) | 1));
        accept(&ZerxValue::I128(i64::MIN as i128), i64::MIN);
        accept(&ZerxValue::I128(i64::MAX as i128), i64::MAX);
        reject::<i64>(&ZerxValue::I128(i64::MAX as i128 + 1));
        reject::<i64>(&ZerxValue::I128(i128::MAX));
        accept(&ZerxValue::U128(i64::MAX as u128), i64::MAX);
        reject::<i64>(&ZerxValue::U128(i64::MAX as u128 + 1));
        reject::<i64>(&ZerxValue::U128(u128::MAX));

        accept(&ZerxValue::I128(i128::MIN), i128::MIN);
        accept(&ZerxValue::I128(i128::MAX), i128::MAX);
        accept(&ZerxValue::I64(i64::MIN), i64::MIN as i128);
        accept(&ZerxValue::U64(u64::MAX), u64::MAX as i128);
        accept(&ZerxValue::U128(i128::MAX as u128), i128::MAX);
        reject::<i128>(&ZerxValue::U128(i128::MAX as u128 + 1));
        reject::<i128>(&ZerxValue::U128(u128::MAX));
    }

    #[test]
    fn unsigned_integer_targets_use_checked_bounds_across_widths() {
        accept(&ZerxValue::U64(0), 0u8);
        accept(&ZerxValue::U64(255), 255u8);
        reject::<u8>(&ZerxValue::U64(256));
        accept(&ZerxValue::I64(0), 0u8);
        accept(&ZerxValue::I64(255), 255u8);
        reject::<u8>(&ZerxValue::I64(-1));
        reject::<u8>(&ZerxValue::I64(256));
        accept(&ZerxValue::I128(255), 255u8);
        reject::<u8>(&ZerxValue::I128(-1));
        accept(&ZerxValue::U128(255), 255u8);
        reject::<u8>(&ZerxValue::U128(256));
        reject::<u8>(&ZerxValue::U128(u128::MAX));

        accept(&ZerxValue::U64(u16::MAX as u64), u16::MAX);
        reject::<u16>(&ZerxValue::U64(u16::MAX as u64 + 1));
        accept(&ZerxValue::U64(u32::MAX as u64), u32::MAX);
        reject::<u32>(&ZerxValue::U64(u32::MAX as u64 + 1));
        reject::<u32>(&ZerxValue::I64(-1));

        accept(&ZerxValue::U64(u64::MAX), u64::MAX);
        accept(&ZerxValue::U128(u64::MAX as u128), u64::MAX);
        reject::<u64>(&ZerxValue::U128(u64::MAX as u128 + 1));
        reject::<u64>(&ZerxValue::I64(-1));
        reject::<u64>(&ZerxValue::I64(i64::MIN));
        reject::<u64>(&ZerxValue::I128(-1));

        accept(&ZerxValue::U128(u128::MAX), u128::MAX);
        accept(&ZerxValue::U128(1 << 127), 1u128 << 127);
        accept(&ZerxValue::I128(i128::MAX), i128::MAX as u128);
        accept(&ZerxValue::I64(5), 5u128);
        accept(&ZerxValue::U64(u64::MAX), u64::MAX as u128);
        reject::<u128>(&ZerxValue::I64(-1));
        reject::<u128>(&ZerxValue::I128(i128::MIN));
        reject::<u128>(&ZerxValue::I128(-1));
    }

    #[test]
    fn integer_to_float_requires_exact_significant_bits() {
        let exact_f64 = [
            (ZerxValue::I64(0), 0.0f64),
            (ZerxValue::I64(1), 1.0),
            (ZerxValue::I64(-1), -1.0),
            (ZerxValue::I64(22), 22.0),
            (ZerxValue::U64(1), 1.0),
            (ZerxValue::U64(22), 22.0),
            (ZerxValue::U64(1 << 53), 9007199254740992.0),
            (ZerxValue::U64((1 << 53) + 2), 9007199254740994.0),
            (ZerxValue::U64(1 << 63), (1u128 << 63) as f64),
            (ZerxValue::I64(i64::MIN), -9223372036854775808.0),
            (ZerxValue::U128(1 << 100), (1u128 << 100) as f64),
            (ZerxValue::I128(i128::MIN), -((1u128 << 127) as f64)),
        ];
        for (value, expected) in exact_f64 {
            accept::<f64>(&value, expected);
        }

        let inexact_f64 = [
            ZerxValue::U64((1 << 53) + 1),
            ZerxValue::U64(u64::MAX),
            ZerxValue::I64((1 << 53) + 1),
            ZerxValue::I64(i64::MAX),
            ZerxValue::I128(i128::MAX),
            ZerxValue::I128(i128::MIN + 1),
            ZerxValue::I128((1 << 100) + 1),
            ZerxValue::U128(u128::MAX),
            ZerxValue::U128((1 << 100) + 1),
        ];
        for value in &inexact_f64 {
            reject::<f64>(value);
        }

        accept::<f32>(&ZerxValue::U64(1 << 24), 16777216.0f32);
        accept::<f32>(&ZerxValue::U64((1 << 24) + 2), 16777218.0f32);
        reject::<f32>(&ZerxValue::U64((1 << 24) + 1));
        accept::<f32>(&ZerxValue::I64(i32::MIN as i64), i32::MIN as f32);
        reject::<f32>(&ZerxValue::I64(i32::MAX as i64));
        accept::<f32>(&ZerxValue::U128(1 << 127), (1u128 << 127) as f32);
        reject::<f32>(&ZerxValue::U128((1 << 127) + 1));
        accept::<f32>(&ZerxValue::I128(i128::MIN), i128::MIN as f32);
        reject::<f32>(&ZerxValue::I128(i128::MAX));
        reject::<f32>(&ZerxValue::U64(u64::MAX));
        reject::<f32>(&ZerxValue::U128(u128::MAX));
    }

    #[test]
    fn float_to_integer_uses_exact_intervals() {
        accept::<i64>(&ZerxValue::F64(1.0), 1);
        accept::<i64>(&ZerxValue::F64(-1.0), -1);
        accept::<i64>(&ZerxValue::F64(-0.0), 0);
        accept::<u64>(&ZerxValue::F64(-0.0), 0);
        accept::<u8>(&ZerxValue::F64(255.0), 255);
        reject::<u8>(&ZerxValue::F64(256.0));
        reject::<i64>(&ZerxValue::F64(1.5));
        reject::<i64>(&ZerxValue::F64(-1.5));
        reject::<u64>(&ZerxValue::F64(-1.0));
        reject::<u64>(&ZerxValue::F64(-0.5));
        reject::<u32>(&ZerxValue::F64(5.0e9));

        let two_63 = (1u128 << 63) as f64;
        let two_64 = (1u128 << 64) as f64;
        let two_127 = (1u128 << 127) as f64;
        let two_128 = two_127 * 2.0;

        accept::<i64>(&ZerxValue::F64(-two_63), i64::MIN);
        reject::<i64>(&ZerxValue::F64(two_63));
        accept::<u64>(&ZerxValue::F64(two_64 - 2048.0), u64::MAX - 2047);
        reject::<u64>(&ZerxValue::F64(two_64));
        accept::<u64>(&ZerxValue::F64(two_63), 1u64 << 63);
        reject::<i64>(&ZerxValue::F64(f64::MAX));
        reject::<i128>(&ZerxValue::F64(1.0e300));
        reject::<i128>(&ZerxValue::F64(f64::MAX));
        reject::<u128>(&ZerxValue::F64(-1.0));

        accept::<i128>(&ZerxValue::F64(-two_127), i128::MIN);
        reject::<i128>(&ZerxValue::F64(two_127));
        accept::<u128>(&ZerxValue::F64(two_127), 1u128 << 127);
        reject::<u128>(&ZerxValue::F64(two_128));

        let below_two_127 = ((1u128 << 127) - (1u128 << 74)) as f64;
        accept::<i128>(
            &ZerxValue::F64(below_two_127),
            i128::MAX - ((1i128 << 74) - 1),
        );
    }

    #[test]
    fn float_narrowing_and_signed_zero() {
        let neg_zero = ZerxValue::F64(-0.0);
        let decoded: f64 = decode(&neg_zero).unwrap();
        assert_eq!(decoded.to_bits(), (-0.0f64).to_bits());
        let decoded: f32 = decode(&neg_zero).unwrap();
        assert_eq!(decoded.to_bits(), (-0.0f32).to_bits());

        let pos_zero = ZerxValue::F64(0.0);
        let decoded: f64 = decode(&pos_zero).unwrap();
        assert_eq!(decoded.to_bits(), 0.0f64.to_bits());

        // Every exactly representable f32 value narrows back bit-identically.
        for source in [
            f32::MAX,
            f32::MIN,
            f32::MIN_POSITIVE,
            f32::from_bits(1),
            f32::from_bits(0x8000_0001),
            f32::from_bits(3),
            1.5f32,
            -2.25f32,
        ] {
            let value = ZerxValue::F64(source as f64);
            let decoded: f32 = decode(&value).unwrap();
            assert_eq!(decoded.to_bits(), source.to_bits());
        }

        // Rounding, overflow and underflow refuse instead of saturating.
        for source in [
            0.1f64,
            f64::MAX,
            f64::MIN_POSITIVE,
            1.0 + f64::EPSILON,
            2f64.powi(-150),
            (f32::MAX as f64) * 2.0,
            1.0e-45,
            16777217.0,
        ] {
            reject::<f32>(&ZerxValue::F64(source));
        }
        accept::<f32>(&ZerxValue::F64(2f64.powi(-149)), f32::from_bits(1));
        accept::<f32>(&ZerxValue::F64(f32::MAX as f64), f32::MAX);
    }

    #[test]
    fn non_finite_numeric_inputs_are_refused_on_every_numeric_path() {
        for float in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let value = ZerxValue::F64(float);
            assert_non_finite(decode::<f64>(&value), "f64");
            assert_non_finite(decode::<f32>(&value), "f32");
            assert_non_finite(decode::<i8>(&value), "i8");
            assert_non_finite(decode::<i16>(&value), "i16");
            assert_non_finite(decode::<i32>(&value), "i32");
            assert_non_finite(decode::<i64>(&value), "i64");
            assert_non_finite(decode::<i128>(&value), "i128");
            assert_non_finite(decode::<u8>(&value), "u8");
            assert_non_finite(decode::<u16>(&value), "u16");
            assert_non_finite(decode::<u32>(&value), "u32");
            assert_non_finite(decode::<u64>(&value), "u64");
            assert_non_finite(decode::<u128>(&value), "u128");
            assert_non_finite(Any::deserialize(&value), "any");
        }
    }

    #[test]
    fn typed_numeric_requests_accept_only_numeric_variants() {
        let mut empty_object = Map::new();
        empty_object.insert("k", ZerxValue::I64(1));
        let non_numeric = [
            ZerxValue::Null,
            ZerxValue::Bool(true),
            ZerxValue::String("42".into()),
            ZerxValue::Bytes(vec![1]),
            ZerxValue::Array(vec![ZerxValue::I64(1)]),
            ZerxValue::Object(empty_object),
        ];
        for value in &non_numeric {
            reject::<i8>(value);
            reject::<i16>(value);
            reject::<i32>(value);
            reject::<i64>(value);
            reject::<i128>(value);
            reject::<u8>(value);
            reject::<u16>(value);
            reject::<u32>(value);
            reject::<u64>(value);
            reject::<u128>(value);
            reject::<f32>(value);
            reject::<f64>(value);
        }
    }

    // --- strict kinds ----------------------------------------------------

    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    struct UnitStruct;

    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    struct Point {
        x: i64,
        y: i64,
    }

    #[test]
    fn strict_kinds_refuse_cross_kind_conversions() {
        accept::<bool>(&ZerxValue::Bool(true), true);
        accept::<bool>(&ZerxValue::Bool(false), false);
        reject::<bool>(&ZerxValue::I64(1));
        reject::<bool>(&ZerxValue::U64(1));
        reject::<bool>(&ZerxValue::String("true".into()));
        reject::<bool>(&ZerxValue::Null);

        accept::<String>(&ZerxValue::String("hi".into()), "hi".to_string());
        reject::<String>(&ZerxValue::I64(42));
        reject::<String>(&ZerxValue::Bytes(vec![b'h']));
        reject::<i64>(&ZerxValue::String("42".into()));
        reject::<u64>(&ZerxValue::String("42".into()));
        reject::<f64>(&ZerxValue::String("1.5".into()));
        reject::<i64>(&ZerxValue::Bool(true));

        accept::<char>(&ZerxValue::String("é".into()), 'é');
        accept::<char>(&ZerxValue::String("😀".into()), '😀');
        reject::<char>(&ZerxValue::String(String::new()));
        reject::<char>(&ZerxValue::String("ab".into()));
        reject::<char>(&ZerxValue::I64(97));

        accept::<()>(&ZerxValue::Null, ());
        accept::<UnitStruct>(&ZerxValue::Null, UnitStruct);
        reject::<()>(&ZerxValue::Bool(false));
        reject::<UnitStruct>(&ZerxValue::I64(0));

        accept::<Blob>(&ZerxValue::Bytes(vec![1, 2]), Blob(vec![1, 2]));
        accept::<Vec<u8>>(
            &ZerxValue::Array(vec![ZerxValue::U64(1), ZerxValue::U64(2)]),
            vec![1, 2],
        );
        reject::<Blob>(&ZerxValue::Array(vec![ZerxValue::U64(1)]));
        reject::<Blob>(&ZerxValue::String("abc".into()));
        reject::<Vec<u8>>(&ZerxValue::Bytes(vec![1, 2]));
        accept::<ByteBuf>(&ZerxValue::Bytes(vec![3, 4]), ByteBuf(vec![3, 4]));
        reject::<ByteBuf>(&ZerxValue::Array(vec![ZerxValue::U64(3)]));

        accept::<(i64, bool)>(
            &ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::Bool(true)]),
            (1, true),
        );
        reject::<(i64, bool)>(&ZerxValue::Array(vec![ZerxValue::I64(1)]));
        reject::<(i64, bool)>(&ZerxValue::Array(vec![
            ZerxValue::I64(1),
            ZerxValue::Bool(true),
            ZerxValue::I64(2),
        ]));
        reject::<(i64, bool)>(&ZerxValue::String("x".into()));
        accept::<PairT>(
            &ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::Bool(true)]),
            PairT(1, true),
        );
        reject::<PairT>(&ZerxValue::Array(vec![ZerxValue::I64(1)]));
        reject::<PairT>(&ZerxValue::Array(vec![
            ZerxValue::I64(1),
            ZerxValue::Bool(true),
            ZerxValue::I64(2),
        ]));
        reject::<PairT>(&ZerxValue::I64(1));

        accept::<Point>(
            &object(&[("x", ZerxValue::I64(1)), ("y", ZerxValue::I64(2))]),
            Point { x: 1, y: 2 },
        );
        reject::<Point>(&ZerxValue::Array(vec![]));
        reject::<Point>(&ZerxValue::String("{}".into()));
        accept::<BTreeMap<String, i64>>(
            &object(&[("k", ZerxValue::I64(1))]),
            BTreeMap::from([("k".to_string(), 1)]),
        );
        reject::<BTreeMap<String, i64>>(&ZerxValue::Array(vec![]));

        accept::<Wrapper>(&ZerxValue::I64(7), Wrapper(7));
        accept::<Wrapper>(&ZerxValue::U64(7), Wrapper(7));
        accept::<Wrapper>(&ZerxValue::F64(7.0), Wrapper(7));
        reject::<Wrapper>(&ZerxValue::String("7".into()));
    }

    #[derive(Debug, PartialEq)]
    struct Identifier(String);

    impl<'de> Deserialize<'de> for Identifier {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct IdentifierVisitor;
            impl<'de> Visitor<'de> for IdentifierVisitor {
                type Value = Identifier;
                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("a string identifier")
                }
                fn visit_str<E: de::Error>(self, value: &str) -> Result<Identifier, E> {
                    Ok(Identifier(value.to_owned()))
                }
                fn visit_borrowed_str<E: de::Error>(
                    self,
                    value: &'de str,
                ) -> Result<Identifier, E> {
                    Ok(Identifier(value.to_owned()))
                }
            }
            deserializer.deserialize_identifier(IdentifierVisitor)
        }
    }

    #[test]
    fn identifier_accepts_only_strings() {
        accept::<Identifier>(
            &ZerxValue::String("field".into()),
            Identifier("field".into()),
        );
        reject::<Identifier>(&ZerxValue::I64(1));
        reject::<Identifier>(&ZerxValue::Bool(true));
    }

    // --- Option, unit, newtype and ignored_any --------------------------

    #[test]
    fn option_maps_null_to_none_and_other_values_to_some() {
        accept::<Option<i64>>(&ZerxValue::Null, None);
        accept::<Option<i64>>(&ZerxValue::I64(5), Some(5));
        accept::<Option<String>>(&ZerxValue::String(String::new()), Some(String::new()));
        reject::<Option<i64>>(&ZerxValue::String("x".into()));
        reject::<Option<i64>>(&ZerxValue::Bool(true));
        // The Null convention makes Some(Null) unrepresentable: Null is None.
        accept::<Option<()>>(&ZerxValue::Null, None);
    }

    #[test]
    fn ignored_any_accepts_every_variant_without_traversal() {
        for value in [
            ZerxValue::Null,
            ZerxValue::Bool(true),
            ZerxValue::I64(-1),
            ZerxValue::U64(1),
            ZerxValue::I128(-1),
            ZerxValue::U128(1),
            ZerxValue::F64(1.5),
            ZerxValue::F64(f64::NAN),
            ZerxValue::F64(f64::INFINITY),
            ZerxValue::String("text".into()),
            ZerxValue::Bytes(vec![1, 2]),
            ZerxValue::Array(vec![ZerxValue::I64(1)]),
            object(&[("k", ZerxValue::I64(1))]),
        ] {
            assert!(IgnoredAny::deserialize(&value).is_ok(), "value {value:?}");
        }
    }

    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    struct Known {
        a: i64,
    }

    #[test]
    fn ignored_unknown_field_skips_non_finite_and_deep_data() {
        let value = object(&[
            ("a", ZerxValue::I64(1)),
            ("nan", ZerxValue::F64(f64::NAN)),
            ("inf", ZerxValue::F64(f64::INFINITY)),
        ]);
        accept::<Known>(&value, Known { a: 1 });

        on_2mb_thread(|| {
            let mut map = Map::new();
            map.insert("a", ZerxValue::I64(1));
            map.insert("deep", zerx_arrays(100_000, ZerxValue::I64(0)));
            let value = ZerxValue::Object(map);
            let decoded = Known::deserialize(&value).unwrap();
            assert_eq!(decoded, Known { a: 1 });
            // The leaked tree is never recursively dropped.
            std::mem::forget(value);
        });
    }

    // --- borrowed strings and bytes --------------------------------------

    #[derive(Deserialize, PartialEq, Debug)]
    struct BorrowedFields<'a> {
        name: &'a str,
        data: &'a [u8],
    }

    #[test]
    fn borrowed_strings_and_bytes_point_into_the_value() {
        let text = ZerxValue::String("borrowed text".into());
        let borrowed: &str = Deserialize::deserialize(&text).unwrap();
        assert_eq!(borrowed, "borrowed text");
        assert!(std::ptr::eq(
            borrowed.as_ptr(),
            text.as_str().unwrap().as_ptr()
        ));

        let bytes = ZerxValue::Bytes(vec![1, 2, 3, 4]);
        let borrowed: &[u8] = Deserialize::deserialize(&bytes).unwrap();
        assert_eq!(borrowed, &[1, 2, 3, 4]);
        assert!(std::ptr::eq(
            borrowed.as_ptr(),
            bytes.as_bytes().unwrap().as_ptr()
        ));

        let value = object(&[
            ("name", ZerxValue::String("n".into())),
            ("data", ZerxValue::Bytes(vec![7, 8])),
        ]);
        let fields: BorrowedFields = Deserialize::deserialize(&value).unwrap();
        assert_eq!(
            fields,
            BorrowedFields {
                name: "n",
                data: &[7, 8]
            }
        );

        let map_value = object(&[("key", ZerxValue::I64(1))]);
        let map: BTreeMap<&str, i64> = Deserialize::deserialize(&map_value).unwrap();
        assert_eq!(map.get("key"), Some(&1));
    }

    #[test]
    fn borrowed_map_entries_point_into_original_storage() {
        let value = object(&[
            ("name", ZerxValue::String("borrowed name".into())),
            ("data", ZerxValue::Bytes(vec![9, 8, 7])),
        ]);
        let value_object = value.as_object().unwrap();
        let fields: BorrowedFields = Deserialize::deserialize(&value).unwrap();
        assert_eq!(fields.name, "borrowed name");
        assert_eq!(fields.data, &[9, 8, 7]);
        let original_name = value_object.get("name").unwrap().as_str().unwrap();
        let original_data = value_object.get("data").unwrap().as_bytes().unwrap();
        assert!(std::ptr::eq(fields.name.as_ptr(), original_name.as_ptr()));
        assert!(std::ptr::eq(fields.data.as_ptr(), original_data.as_ptr()));

        let map_value = object(&[("key", ZerxValue::I64(3))]);
        let map_object = map_value.as_object().unwrap();
        let borrowed_map: BTreeMap<&str, i64> = Deserialize::deserialize(&map_value).unwrap();
        let borrowed_key = borrowed_map.get_key_value("key").unwrap().0;
        let stored_key = map_object
            .keys()
            .find(|candidate| *candidate == "key")
            .unwrap();
        assert!(std::ptr::eq(borrowed_key.as_ptr(), stored_key.as_ptr()));
        assert_eq!(borrowed_map.get("key"), Some(&3));

        let incomplete = object(&[("name", ZerxValue::String("only-name".into()))]);
        let snapshot = incomplete.clone();
        let error = BorrowedFields::deserialize(&incomplete).unwrap_err();
        assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
        assert!(incomplete.is_identical(&snapshot));
    }

    // --- deserialize_any dispatch ----------------------------------------

    #[derive(Debug, PartialEq)]
    enum Seen {
        Unit,
        Bool(bool),
        I64(i64),
        U64(u64),
        I128(i128),
        U128(u128),
        F64(f64),
        Str(String),
        Bytes(Vec<u8>),
        Seq(usize),
        Map(usize),
    }

    struct SeenVisitor;

    impl<'de> Visitor<'de> for SeenVisitor {
        type Value = Seen;
        fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
            formatter.write_str("any ZerxValue variant")
        }
        fn visit_unit<E: de::Error>(self) -> Result<Seen, E> {
            Ok(Seen::Unit)
        }
        fn visit_bool<E: de::Error>(self, value: bool) -> Result<Seen, E> {
            Ok(Seen::Bool(value))
        }
        fn visit_i64<E: de::Error>(self, value: i64) -> Result<Seen, E> {
            Ok(Seen::I64(value))
        }
        fn visit_u64<E: de::Error>(self, value: u64) -> Result<Seen, E> {
            Ok(Seen::U64(value))
        }
        fn visit_i128<E: de::Error>(self, value: i128) -> Result<Seen, E> {
            Ok(Seen::I128(value))
        }
        fn visit_u128<E: de::Error>(self, value: u128) -> Result<Seen, E> {
            Ok(Seen::U128(value))
        }
        fn visit_f64<E: de::Error>(self, value: f64) -> Result<Seen, E> {
            Ok(Seen::F64(value))
        }
        fn visit_str<E: de::Error>(self, value: &str) -> Result<Seen, E> {
            Ok(Seen::Str(value.to_owned()))
        }
        fn visit_borrowed_str<E: de::Error>(self, value: &'de str) -> Result<Seen, E> {
            Ok(Seen::Str(value.to_owned()))
        }
        fn visit_bytes<E: de::Error>(self, value: &[u8]) -> Result<Seen, E> {
            Ok(Seen::Bytes(value.to_vec()))
        }
        fn visit_borrowed_bytes<E: de::Error>(self, value: &'de [u8]) -> Result<Seen, E> {
            Ok(Seen::Bytes(value.to_vec()))
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Seen, A::Error> {
            let mut count = 0;
            while seq.next_element::<IgnoredAny>()?.is_some() {
                count += 1;
            }
            Ok(Seen::Seq(count))
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Seen, A::Error> {
            let mut count = 0;
            while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {
                count += 1;
            }
            Ok(Seen::Map(count))
        }
    }

    #[derive(Debug)]
    struct Any(Seen);

    impl<'de> Deserialize<'de> for Any {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            deserializer.deserialize_any(SeenVisitor).map(Any)
        }
    }

    #[test]
    fn deserialize_any_dispatches_the_stored_variant() {
        assert_eq!(Any::deserialize(&ZerxValue::Null).unwrap().0, Seen::Unit);
        assert_eq!(
            Any::deserialize(&ZerxValue::Bool(true)).unwrap().0,
            Seen::Bool(true)
        );
        assert_eq!(
            Any::deserialize(&ZerxValue::I64(-1)).unwrap().0,
            Seen::I64(-1)
        );
        assert_eq!(
            Any::deserialize(&ZerxValue::U64(u64::MAX)).unwrap().0,
            Seen::U64(u64::MAX)
        );
        assert_eq!(
            Any::deserialize(&ZerxValue::I128(i128::MIN)).unwrap().0,
            Seen::I128(i128::MIN)
        );
        assert_eq!(
            Any::deserialize(&ZerxValue::U128(u128::MAX)).unwrap().0,
            Seen::U128(u128::MAX)
        );
        match Any::deserialize(&ZerxValue::F64(-0.0)).unwrap().0 {
            Seen::F64(value) => assert_eq!(value.to_bits(), (-0.0f64).to_bits()),
            other => panic!("expected visit_f64, got {other:?}"),
        }
        assert_eq!(
            Any::deserialize(&ZerxValue::String("hi".into())).unwrap().0,
            Seen::Str("hi".into())
        );
        assert_eq!(
            Any::deserialize(&ZerxValue::Bytes(vec![1, 2])).unwrap().0,
            Seen::Bytes(vec![1, 2])
        );
        assert_eq!(
            Any::deserialize(&ZerxValue::Array(vec![
                ZerxValue::I64(1),
                ZerxValue::I64(2)
            ]))
            .unwrap()
            .0,
            Seen::Seq(2)
        );
        assert_eq!(
            Any::deserialize(&object(&[("k", ZerxValue::I64(1))]))
                .unwrap()
                .0,
            Seen::Map(1)
        );
    }

    // --- map keys --------------------------------------------------------

    #[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Debug, Clone)]
    struct NewtypeKey(String);

    #[derive(Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Debug, Clone)]
    struct NewtypeIntKey(i64);

    #[test]
    fn scalar_enum_and_newtype_map_keys_roundtrip() {
        roundtrip(BTreeMap::from([
            (String::new(), 1i64),
            ("a/b".to_string(), 2),
            ("42".to_string(), 3),
        ]));
        roundtrip(BTreeMap::from([
            (i64::MIN, 1i64),
            (-5, 2),
            (0, 3),
            (i64::MAX, 4),
        ]));
        roundtrip(BTreeMap::from([(i128::MIN, 1i64), (i128::MAX, 2)]));
        roundtrip(BTreeMap::from([(0u64, 1i64), (u64::MAX, 2)]));
        roundtrip(BTreeMap::from([(0u8, 1i64), (255, 2)]));
        roundtrip(BTreeMap::from([(false, 1i64), (true, 2)]));
        roundtrip(BTreeMap::from([('a', 1i64), ('é', 2), ('😀', 3)]));
        roundtrip(BTreeMap::from([(KeyKind::Alpha, 1i64), (KeyKind::Beta, 2)]));
        roundtrip(BTreeMap::from([
            (NewtypeKey("one".into()), 1i64),
            (NewtypeKey("two".into()), 2),
        ]));
        roundtrip(BTreeMap::from([
            (NewtypeIntKey(-9), 1i64),
            (NewtypeIntKey(9), 2),
        ]));
    }

    #[test]
    fn key_text_decoding_is_checked_and_lossy_free() {
        let entry = |key: &str| object(&[(key, ZerxValue::I64(1))]);

        accept::<BTreeMap<u8, i64>>(&entry("255"), BTreeMap::from([(255u8, 1)]));
        accept::<BTreeMap<i128, i64>>(
            &entry("170141183460469231731687303715884105727"),
            BTreeMap::from([(i128::MAX, 1)]),
        );
        accept::<BTreeMap<u128, i64>>(
            &entry("340282366920938463463374607431768211455"),
            BTreeMap::from([(u128::MAX, 1)]),
        );
        accept::<BTreeMap<bool, i64>>(&entry("false"), BTreeMap::from([(false, 1)]));

        let out_of_range = assert_failed(
            decode::<BTreeMap<u8, i64>>(&entry("256")),
            "u8 key out of range",
        );
        assert_eq!(out_of_range.path, vec!["256".to_string()]);

        for (key, message) in [
            ("-1", "negative u64 key"),
            ("1.5", "fractional i64 key"),
            ("1e3", "exponent i64 key"),
            (" 1", "leading space key"),
            ("1 ", "trailing space key"),
            ("", "empty i64 key"),
            ("+", "bare sign key"),
        ] {
            let error = assert_failed(decode::<BTreeMap<u64, i64>>(&entry(key)), message);
            assert_eq!(error.path, vec![key.to_string()], "{message}");
        }
        for (key, message) in [("TRUE", "uppercase bool"), ("1", "numeric bool")] {
            let error = assert_failed(decode::<BTreeMap<bool, i64>>(&entry(key)), message);
            assert_eq!(error.path, vec![key.to_string()], "{message}");
        }
        for (key, message) in [("ab", "two-char key"), ("", "empty char key")] {
            let error = assert_failed(decode::<BTreeMap<char, i64>>(&entry(key)), message);
            assert_eq!(error.path, vec![key.to_string()], "{message}");
        }
        for (key, message) in [
            ("007", "redundant leading zeros"),
            ("+5", "leading plus sign"),
            ("-0", "negative zero integer spelling"),
        ] {
            let error = assert_failed(decode::<BTreeMap<i64, i64>>(&entry(key)), message);
            assert_eq!(error.path, vec![key.to_string()], "{message}");
        }
        for (key, message) in [
            ("1e3", "exponent float key spelling"),
            ("0.0", "non-canonical float key spelling"),
            ("1e-400", "underflowing float key"),
            ("2.50", "trailing zero float key spelling"),
        ] {
            let error = assert_failed(FloatKeyMap::deserialize(&entry(key)), message);
            assert_eq!(error.path, vec![key.to_string()], "{message}");
        }
        let too_wide = assert_failed(
            decode::<BTreeMap<i128, i64>>(&entry("170141183460469231731687303715884105728")),
            "i128 key one above max",
        );
        assert_eq!(
            too_wide.path,
            vec!["170141183460469231731687303715884105728".to_string()]
        );

        // Ordinary string values stay strict: only the key adapter decodes
        // textual spellings, never a String value.
        let value = object(&[("k", ZerxValue::String("42".into()))]);
        let error = assert_failed(
            decode::<BTreeMap<String, i64>>(&value),
            "string value as integer",
        );
        assert_eq!(error.path, vec!["k".to_string()]);
    }

    #[test]
    fn shared_key_spellings_decode_by_requested_key_type_only() {
        // Serialization stores typed keys as text, so the spelling "2" no
        // longer identifies its original type; the requested key type decides.
        let value = object(&[("2", ZerxValue::I64(7))]);
        accept::<BTreeMap<u8, i64>>(&value, BTreeMap::from([(2u8, 7)]));
        accept::<BTreeMap<i128, i64>>(&value, BTreeMap::from([(2i128, 7)]));
        accept::<BTreeMap<char, i64>>(&value, BTreeMap::from([('2', 7)]));
        accept::<BTreeMap<String, i64>>(&value, BTreeMap::from([("2".to_string(), 7)]));
    }

    #[derive(Debug, PartialEq)]
    struct FloatKeyMap(Vec<(f64, i64)>);

    impl Serialize for FloatKeyMap {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            use serde::ser::SerializeMap;
            let mut map = serializer.serialize_map(Some(self.0.len()))?;
            for (key, value) in &self.0 {
                map.serialize_entry(key, value)?;
            }
            map.end()
        }
    }

    impl<'de> Deserialize<'de> for FloatKeyMap {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<FloatKeyMap, D::Error> {
            struct FloatKeyMapVisitor;
            impl<'de> Visitor<'de> for FloatKeyMapVisitor {
                type Value = FloatKeyMap;
                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("a map with float keys")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<FloatKeyMap, A::Error> {
                    let mut entries = Vec::new();
                    while let Some((key, value)) = map.next_entry::<f64, i64>()? {
                        entries.push((key, value));
                    }
                    Ok(FloatKeyMap(entries))
                }
            }
            deserializer.deserialize_map(FloatKeyMapVisitor)
        }
    }

    #[derive(Debug, PartialEq)]
    struct Float32KeyMap(Vec<(f32, i64)>);

    impl Serialize for Float32KeyMap {
        fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
            use serde::ser::SerializeMap;
            let mut map = serializer.serialize_map(Some(self.0.len()))?;
            for (key, value) in &self.0 {
                map.serialize_entry(key, value)?;
            }
            map.end()
        }
    }

    impl<'de> Deserialize<'de> for Float32KeyMap {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Float32KeyMap, D::Error> {
            struct Float32KeyMapVisitor;
            impl<'de> Visitor<'de> for Float32KeyMapVisitor {
                type Value = Float32KeyMap;
                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("a map with f32 keys")
                }
                fn visit_map<A: MapAccess<'de>>(
                    self,
                    mut map: A,
                ) -> Result<Float32KeyMap, A::Error> {
                    let mut entries = Vec::new();
                    while let Some((key, value)) = map.next_entry::<f32, i64>()? {
                        entries.push((key, value));
                    }
                    Ok(Float32KeyMap(entries))
                }
            }
            deserializer.deserialize_map(Float32KeyMapVisitor)
        }
    }

    #[test]
    fn finite_float_keys_roundtrip_exactly() {
        let f64_keys = [
            0.0f64,
            -0.0,
            1.0,
            1.5,
            -2.5,
            0.1,
            f64::MIN_POSITIVE,
            f64::from_bits(1),
            f64::MAX,
            f64::MIN,
        ];
        let original = FloatKeyMap(
            f64_keys
                .iter()
                .enumerate()
                .map(|(index, key)| (*key, index as i64))
                .collect(),
        );
        let value = ZerxValue::from_serialize(&original).unwrap();
        let decoded = FloatKeyMap::deserialize(&value).unwrap();
        assert_eq!(decoded.0.len(), original.0.len());
        for ((decoded_key, decoded_value), (key, expected_value)) in
            decoded.0.iter().zip(original.0.iter())
        {
            assert_eq!(decoded_key.to_bits(), key.to_bits());
            assert_eq!(decoded_value, expected_value);
        }

        let f32_keys = [
            0.0f32,
            -0.0,
            1.5,
            -3.25,
            0.1,
            f32::MAX,
            f32::MIN_POSITIVE,
            f32::from_bits(1),
        ];
        let original = Float32KeyMap(
            f32_keys
                .iter()
                .enumerate()
                .map(|(index, key)| (*key, index as i64))
                .collect(),
        );
        let value = ZerxValue::from_serialize(&original).unwrap();
        let decoded = Float32KeyMap::deserialize(&value).unwrap();
        assert_eq!(decoded.0.len(), original.0.len());
        for ((decoded_key, decoded_value), (key, expected_value)) in
            decoded.0.iter().zip(original.0.iter())
        {
            assert_eq!(decoded_key.to_bits(), key.to_bits());
            assert_eq!(decoded_value, expected_value);
        }
    }

    #[test]
    fn key_adapter_accepts_finite_float_lexemes_and_refuses_non_finite_ones() {
        let decoded = decode::<FloatKeyMap>(&object(&[("2", ZerxValue::I64(1))])).unwrap();
        assert_eq!(decoded, FloatKeyMap(vec![(2.0, 1)]));
        let decoded = decode::<FloatKeyMap>(&object(&[("1.5", ZerxValue::I64(1))])).unwrap();
        assert_eq!(decoded, FloatKeyMap(vec![(1.5, 1)]));

        for lexeme in ["NaN", "inf", "-inf", "1e999", "-1e999"] {
            let value = object(&[(lexeme, ZerxValue::I64(1))]);
            let error = assert_failed(FloatKeyMap::deserialize(&value), lexeme);
            assert_eq!(error.path, vec![lexeme.to_string()]);
            let error = assert_failed(Float32KeyMap::deserialize(&value), lexeme);
            assert_eq!(error.path, vec![lexeme.to_string()]);
        }
        for lexeme in ["not-a-float", "", "1.5x"] {
            let value = object(&[(lexeme, ZerxValue::I64(1))]);
            let error = assert_failed(FloatKeyMap::deserialize(&value), lexeme);
            assert_eq!(error.path, vec![lexeme.to_string()]);
        }
    }

    #[allow(dead_code)]
    #[derive(Deserialize, Debug, PartialEq, Eq, PartialOrd, Ord)]
    struct StructKey {
        a: i64,
    }

    #[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
    struct BytesKey(Vec<u8>);

    impl<'de> Deserialize<'de> for BytesKey {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct BytesKeyVisitor;
            impl<'de> Visitor<'de> for BytesKeyVisitor {
                type Value = BytesKey;
                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("a bytes key")
                }
                fn visit_bytes<E: de::Error>(self, value: &[u8]) -> Result<BytesKey, E> {
                    Ok(BytesKey(value.to_vec()))
                }
                fn visit_borrowed_bytes<E: de::Error>(
                    self,
                    value: &'de [u8],
                ) -> Result<BytesKey, E> {
                    Ok(BytesKey(value.to_vec()))
                }
            }
            deserializer.deserialize_bytes(BytesKeyVisitor)
        }
    }

    #[test]
    fn compound_keys_remain_unsupported() {
        let value = object(&[("k", ZerxValue::I64(1))]);

        let error = assert_failed(decode::<BTreeMap<Vec<i64>, i64>>(&value), "sequence key");
        assert_eq!(error.path, vec!["k".to_string()]);

        let error = assert_failed(decode::<BTreeMap<(i64, i64), i64>>(&value), "tuple key");
        assert_eq!(error.path, vec!["k".to_string()]);

        let error = assert_failed(decode::<BTreeMap<Option<i64>, i64>>(&value), "option key");
        assert_eq!(error.path, vec!["k".to_string()]);

        let error = assert_failed(decode::<BTreeMap<(), i64>>(&value), "unit key");
        assert_eq!(error.path, vec!["k".to_string()]);

        let error = assert_failed(decode::<BTreeMap<StructKey, i64>>(&value), "struct key");
        assert_eq!(error.path, vec!["k".to_string()]);

        let error = assert_failed(
            decode::<BTreeMap<BTreeMap<String, String>, i64>>(&value),
            "map key",
        );
        assert_eq!(error.path, vec!["k".to_string()]);

        let error = assert_failed(decode::<BTreeMap<BytesKey, i64>>(&value), "bytes key");
        assert_eq!(error.path, vec!["k".to_string()]);
    }

    // --- enums -----------------------------------------------------------

    #[derive(Debug)]
    enum WantNewtype {
        Unit,
    }

    impl<'de> Deserialize<'de> for WantNewtype {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct WantNewtypeVisitor;
            impl<'de> Visitor<'de> for WantNewtypeVisitor {
                type Value = WantNewtype;
                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("WantNewtype")
                }
                fn visit_enum<A: EnumAccess<'de>>(self, data: A) -> Result<WantNewtype, A::Error> {
                    let (variant, access) = data.variant::<String>()?;
                    let _ = variant;
                    access.newtype_variant::<i64>()?;
                    Ok(WantNewtype::Unit)
                }
            }
            deserializer.deserialize_enum("WantNewtype", &["Unit"], WantNewtypeVisitor)
        }
    }

    #[test]
    fn enum_shapes_accept_exactly_the_serializer_shapes() {
        accept::<Shape>(&ZerxValue::String("Unit".into()), Shape::Unit);
        // Externally tagged unit payloads may be Null, like the unit path.
        accept::<Shape>(&object(&[("Unit", ZerxValue::Null)]), Shape::Unit);
        accept::<Shape>(&object(&[("New", ZerxValue::I64(5))]), Shape::New(5));
        accept::<Shape>(
            &object(&[(
                "Tup",
                ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::Bool(true)]),
            )]),
            Shape::Tup(1, true),
        );
        accept::<Shape>(
            &object(&[(
                "Struc",
                object(&[
                    ("a", ZerxValue::I64(1)),
                    ("b", ZerxValue::String("x".into())),
                ]),
            )]),
            Shape::Struc {
                a: 1,
                b: "x".into(),
            },
        );

        let unknown = assert_failed(
            decode::<Shape>(&ZerxValue::String("Nope".into())),
            "unknown unit variant",
        );
        assert_eq!(unknown.path, vec!["Nope".to_string()]);
        assert!(unknown.message.contains("unknown variant"));

        let unknown = assert_failed(
            decode::<Shape>(&object(&[("Nope", ZerxValue::I64(1))])),
            "unknown object variant",
        );
        assert_eq!(unknown.path, vec!["Nope".to_string()]);

        let empty = assert_failed(
            decode::<Shape>(&ZerxValue::Object(Map::new())),
            "empty variant object",
        );
        assert!(empty.path.is_empty());

        let multi = assert_failed(
            decode::<Shape>(&object(&[
                ("Unit", ZerxValue::Null),
                ("New", ZerxValue::I64(1)),
            ])),
            "multi-key variant object",
        );
        assert!(multi.path.is_empty());

        let unit_payload = assert_failed(
            decode::<Shape>(&object(&[("Unit", ZerxValue::I64(1))])),
            "unit payload not Null",
        );
        assert_eq!(unit_payload.path, vec!["Unit".to_string()]);

        let newtype_payload = assert_failed(
            decode::<Shape>(&object(&[("New", ZerxValue::String("x".into()))])),
            "newtype payload type",
        );
        assert_eq!(newtype_payload.path, vec!["New".to_string()]);

        let tuple_length = assert_failed(
            decode::<Shape>(&object(&[(
                "Tup",
                ZerxValue::Array(vec![ZerxValue::I64(1)]),
            )])),
            "tuple variant length",
        );
        assert_eq!(tuple_length.path, vec!["Tup".to_string()]);

        let tuple_kind = assert_failed(
            decode::<Shape>(&object(&[("Tup", ZerxValue::I64(1))])),
            "tuple variant payload kind",
        );
        assert_eq!(tuple_kind.path, vec!["Tup".to_string()]);

        let struct_kind = assert_failed(
            decode::<Shape>(&object(&[("Struc", ZerxValue::Array(vec![]))])),
            "struct variant payload kind",
        );
        assert_eq!(struct_kind.path, vec!["Struc".to_string()]);

        let struct_field = assert_failed(
            decode::<Shape>(&object(&[(
                "Struc",
                object(&[("a", ZerxValue::I64(1)), ("b", ZerxValue::I64(2))]),
            )])),
            "struct variant field type",
        );
        assert_eq!(
            struct_field.path,
            vec!["Struc".to_string(), "b".to_string()]
        );

        // A unit variant string carries no payload for any other variant form.
        let unit_only = assert_failed(
            WantNewtype::deserialize(&ZerxValue::String("Unit".into())),
            "unit variant string asked for a newtype payload",
        );
        assert_eq!(unit_only.path, vec!["Unit".to_string()]);
        assert!(unit_only
            .message
            .contains("unit variant without a newtype payload"));

        reject::<Shape>(&ZerxValue::I64(1));
        reject::<Shape>(&ZerxValue::Null);
        reject::<Shape>(&ZerxValue::Array(vec![]));
    }

    #[allow(dead_code)]
    #[derive(Deserialize, Debug)]
    struct ShapeHolder {
        shape: Shape,
    }

    #[test]
    fn nested_enum_payload_errors_carry_the_field_and_variant_segments() {
        let value = object(&[(
            "shape",
            object(&[("New", ZerxValue::String("not a number".into()))]),
        )]);
        let error = assert_failed(decode::<ShapeHolder>(&value), "nested enum payload");
        assert_eq!(error.path, vec!["shape".to_string(), "New".to_string()]);
    }

    // --- paths, missing fields and custom visitor errors ------------------

    #[allow(dead_code)]
    #[derive(Deserialize, Debug)]
    struct Item {
        id: i64,
        tags: Vec<i64>,
    }

    #[allow(dead_code)]
    #[derive(Deserialize, Debug)]
    struct OuterDoc {
        items: Vec<Item>,
        by_key: BTreeMap<String, Item>,
    }

    #[test]
    fn nested_error_paths_are_root_relative_without_duplicated_prefixes() {
        let bad = object(&[
            (
                "items",
                ZerxValue::Array(vec![
                    object(&[
                        ("id", ZerxValue::I64(1)),
                        (
                            "tags",
                            ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::I64(2)]),
                        ),
                    ]),
                    object(&[
                        ("id", ZerxValue::I64(2)),
                        (
                            "tags",
                            ZerxValue::Array(vec![
                                ZerxValue::I64(1),
                                ZerxValue::String("x".into()),
                            ]),
                        ),
                    ]),
                ]),
            ),
            ("by_key", ZerxValue::Object(Map::new())),
        ]);
        let error = assert_failed(decode::<OuterDoc>(&bad), "nested array item");
        assert_eq!(error.path, vec!["items", "1", "tags", "1"]);

        let bad_map = object(&[
            ("items", ZerxValue::Array(vec![])),
            (
                "by_key",
                object(&[(
                    "entry",
                    object(&[
                        ("id", ZerxValue::I64(1)),
                        (
                            "tags",
                            ZerxValue::Array(vec![ZerxValue::String("x".into())]),
                        ),
                    ]),
                )]),
            ),
        ]);
        let error = assert_failed(decode::<OuterDoc>(&bad_map), "nested map value");
        assert_eq!(error.path, vec!["by_key", "entry", "tags", "0"]);

        let bad_key = object(&[
            ("items", ZerxValue::Array(vec![])),
            (
                "by_key",
                object(&[(
                    "entry",
                    object(&[
                        ("id", ZerxValue::String("x".into())),
                        ("tags", ZerxValue::Array(vec![])),
                    ]),
                )]),
            ),
        ]);
        let error = assert_failed(decode::<OuterDoc>(&bad_key), "nested missing/typed field");
        assert_eq!(error.path, vec!["by_key", "entry", "id"]);
    }

    #[allow(dead_code)]
    #[derive(Deserialize, Debug)]
    #[serde(deny_unknown_fields)]
    struct Strict {
        a: i64,
        b: i64,
    }

    #[allow(dead_code)]
    #[derive(Deserialize, Debug)]
    struct StrictOuter {
        inner: Strict,
    }

    #[test]
    fn missing_fields_report_the_containing_object_and_unknown_keys_include_the_key() {
        let missing_root = assert_failed(
            decode::<Strict>(&object(&[("a", ZerxValue::I64(1))])),
            "missing field at root",
        );
        assert!(missing_root.path.is_empty());
        assert!(missing_root.message.contains("missing field"));
        assert!(missing_root.message.contains('b'));

        let unknown_root = assert_failed(
            decode::<Strict>(&object(&[
                ("a", ZerxValue::I64(1)),
                ("b", ZerxValue::I64(2)),
                ("zz", ZerxValue::I64(3)),
            ])),
            "unknown field at root",
        );
        assert_eq!(unknown_root.path, vec!["zz".to_string()]);
        assert!(unknown_root.message.contains("zz"));

        let missing_nested = assert_failed(
            decode::<StrictOuter>(&object(&[("inner", object(&[("a", ZerxValue::I64(1))]))])),
            "missing field in nested object",
        );
        assert_eq!(missing_nested.path, vec!["inner".to_string()]);

        let unknown_nested = assert_failed(
            decode::<StrictOuter>(&object(&[(
                "inner",
                object(&[
                    ("a", ZerxValue::I64(1)),
                    ("b", ZerxValue::I64(2)),
                    ("zz", ZerxValue::I64(3)),
                ]),
            )])),
            "unknown field in nested object",
        );
        assert_eq!(
            unknown_nested.path,
            vec!["inner".to_string(), "zz".to_string()]
        );
    }

    #[derive(Debug)]
    struct FailingValue;

    impl<'de> Deserialize<'de> for FailingValue {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct FailingValueVisitor;
            impl<'de> Visitor<'de> for FailingValueVisitor {
                type Value = FailingValue;
                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("any value to reject")
                }
                fn visit_i64<E: de::Error>(self, _value: i64) -> Result<FailingValue, E> {
                    Err(E::custom("visitor rejected the value"))
                }
                fn visit_borrowed_str<E: de::Error>(
                    self,
                    _value: &'de str,
                ) -> Result<FailingValue, E> {
                    Err(E::custom("visitor rejected the value"))
                }
            }
            deserializer.deserialize_any(FailingValueVisitor)
        }
    }

    #[allow(dead_code)]
    #[derive(Deserialize, Debug)]
    struct WithFailing {
        value: FailingValue,
    }

    #[test]
    fn custom_visitor_errors_are_deserialization_failures_with_paths() {
        let root = assert_failed(
            FailingValue::deserialize(&ZerxValue::I64(7)),
            "custom error at root",
        );
        assert!(root.path.is_empty());
        assert!(root.message.contains("visitor rejected the value"));
        assert_eq!(root.code, ErrorCode::DESERIALIZATION_FAILED);

        let nested = assert_failed(
            WithFailing::deserialize(&object(&[("value", ZerxValue::I64(7))])),
            "custom error in field",
        );
        assert_eq!(nested.path, vec!["value".to_string()]);
        assert!(nested.message.contains("visitor rejected the value"));

        let in_array = assert_failed(
            Vec::<FailingValue>::deserialize(&ZerxValue::Array(vec![ZerxValue::String(
                "x".into(),
            )])),
            "custom error in array",
        );
        assert_eq!(in_array.path, vec!["0".to_string()]);
    }

    #[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
    struct FailingKey;

    impl<'de> Deserialize<'de> for FailingKey {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct FailingKeyVisitor;
            impl<'de> Visitor<'de> for FailingKeyVisitor {
                type Value = FailingKey;
                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("a key the visitor rejects")
                }
                fn visit_str<E: de::Error>(self, _value: &str) -> Result<FailingKey, E> {
                    Err(E::custom("key visitor rejected the key"))
                }
                fn visit_borrowed_str<E: de::Error>(
                    self,
                    _value: &'de str,
                ) -> Result<FailingKey, E> {
                    Err(E::custom("key visitor rejected the key"))
                }
            }
            deserializer.deserialize_str(FailingKeyVisitor)
        }
    }

    #[test]
    fn custom_key_visitor_errors_include_the_key() {
        let value = object(&[("bad", ZerxValue::I64(1))]);
        let error = assert_failed(
            decode::<BTreeMap<FailingKey, i64>>(&value),
            "custom key error",
        );
        assert_eq!(error.path, vec!["bad".to_string()]);
        assert!(error.message.contains("key visitor rejected the key"));
    }

    // --- unconsumed entries ----------------------------------------------

    #[derive(Debug)]
    struct FirstElement(i64);

    impl<'de> Deserialize<'de> for FirstElement {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct FirstElementVisitor;
            impl<'de> Visitor<'de> for FirstElementVisitor {
                type Value = FirstElement;
                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("a sequence")
                }
                fn visit_seq<A: SeqAccess<'de>>(
                    self,
                    mut seq: A,
                ) -> Result<FirstElement, A::Error> {
                    let first = seq
                        .next_element::<i64>()?
                        .ok_or_else(|| de::Error::invalid_length(0, &"at least one element"))?;
                    Ok(FirstElement(first))
                }
            }
            deserializer.deserialize_seq(FirstElementVisitor)
        }
    }

    #[derive(Debug)]
    struct FirstEntry(String, i64);

    impl<'de> Deserialize<'de> for FirstEntry {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct FirstEntryVisitor;
            impl<'de> Visitor<'de> for FirstEntryVisitor {
                type Value = FirstEntry;
                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("a map")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<FirstEntry, A::Error> {
                    let (key, value) = map
                        .next_entry::<String, i64>()?
                        .ok_or_else(|| de::Error::invalid_length(0, &"at least one entry"))?;
                    Ok(FirstEntry(key, value))
                }
            }
            deserializer.deserialize_map(FirstEntryVisitor)
        }
    }

    #[allow(dead_code)]
    #[derive(Debug)]
    struct KeyOnly(String);

    impl<'de> Deserialize<'de> for KeyOnly {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct KeyOnlyVisitor;
            impl<'de> Visitor<'de> for KeyOnlyVisitor {
                type Value = KeyOnly;
                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("a map")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<KeyOnly, A::Error> {
                    let key = map
                        .next_key::<String>()?
                        .ok_or_else(|| de::Error::invalid_length(0, &"at least one entry"))?;
                    Ok(KeyOnly(key))
                }
            }
            deserializer.deserialize_map(KeyOnlyVisitor)
        }
    }

    #[test]
    fn unconsumed_sequence_and_map_entries_are_rejected() {
        let single = ZerxValue::Array(vec![ZerxValue::I64(1)]);
        assert_eq!(decode::<FirstElement>(&single).unwrap().0, 1);

        let trailing = ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::I64(2)]);
        let error = assert_failed(decode::<FirstElement>(&trailing), "trailing element");
        assert_eq!(error.path, vec!["1".to_string()]);
        assert!(error.message.contains("unconsumed"));

        let one_entry = object(&[("a", ZerxValue::I64(1))]);
        let decoded = decode::<FirstEntry>(&one_entry).unwrap();
        assert_eq!((decoded.0.as_str(), decoded.1), ("a", 1));

        let two_entries = object(&[("a", ZerxValue::I64(1)), ("b", ZerxValue::I64(2))]);
        let error = assert_failed(decode::<FirstEntry>(&two_entries), "trailing entry");
        assert_eq!(error.path, vec!["b".to_string()]);
        assert!(error.message.contains("unconsumed"));

        let error = assert_failed(decode::<KeyOnly>(&one_entry), "key without value");
        assert_eq!(error.path, vec!["a".to_string()]);
        assert!(error.message.contains("without consuming its value"));
    }

    // --- recursion bounds -------------------------------------------------

    #[derive(Debug, PartialEq)]
    struct Depth(usize);

    impl<'de> Deserialize<'de> for Depth {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct DepthVisitor;
            impl<'de> Visitor<'de> for DepthVisitor {
                type Value = Depth;
                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("nested one-element arrays ending in an integer")
                }
                fn visit_i64<E: de::Error>(self, _value: i64) -> Result<Depth, E> {
                    Ok(Depth(0))
                }
                fn visit_u64<E: de::Error>(self, _value: u64) -> Result<Depth, E> {
                    Ok(Depth(0))
                }
                fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Depth, A::Error> {
                    let inner = seq
                        .next_element::<Depth>()?
                        .ok_or_else(|| de::Error::invalid_length(0, &"at least one element"))?;
                    Ok(Depth(inner.0 + 1))
                }
            }
            // `deserialize_any` reaches both the arrays and the integer leaf.
            deserializer.deserialize_any(DepthVisitor)
        }
    }

    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    struct RecursiveObject {
        k: Option<Box<RecursiveObject>>,
    }

    fn object_depth(node: &RecursiveObject) -> usize {
        match &node.k {
            Some(next) => 1 + object_depth(next),
            None => 1,
        }
    }

    #[test]
    fn container_depth_bound_holds_at_the_declared_limits_on_2mb_stack() {
        on_2mb_thread(|| {
            let at_limit = zerx_arrays(MAX_PARSE_DEPTH, ZerxValue::I64(0));
            assert_eq!(decode::<Depth>(&at_limit).unwrap(), Depth(MAX_PARSE_DEPTH));

            let beyond = zerx_arrays(MAX_PARSE_DEPTH + 1, ZerxValue::I64(0));
            assert_depth_failed(decode::<Depth>(&beyond), "arrays at limit + 1");
            std::mem::forget(beyond);

            let deep = zerx_arrays(100_000, ZerxValue::I64(0));
            assert_depth_failed(decode::<Depth>(&deep), "deep arrays");
            std::mem::forget(deep);

            let objects = zerx_objects(MAX_PARSE_DEPTH, ZerxValue::Null);
            let decoded = RecursiveObject::deserialize(&objects).unwrap();
            assert_eq!(object_depth(&decoded), MAX_PARSE_DEPTH);

            let objects = zerx_objects(MAX_PARSE_DEPTH + 1, ZerxValue::Null);
            assert_depth_failed(
                RecursiveObject::deserialize(&objects),
                "objects at limit + 1",
            );
        });
    }

    #[derive(Serialize, Deserialize, PartialEq, Debug)]
    enum VariantNode {
        B { child: Box<VariantNode> },
        L,
    }

    fn variant_nodes(depth: usize) -> VariantNode {
        let mut node = VariantNode::L;
        for _ in 0..depth {
            node = VariantNode::B {
                child: Box::new(node),
            };
        }
        node
    }

    fn variant_value(depth: usize) -> ZerxValue {
        let mut value = ZerxValue::String("L".into());
        for _ in 0..depth {
            value = object(&[("B", object(&[("child", value)]))]);
        }
        value
    }

    #[test]
    fn struct_variant_nesting_counts_as_one_container_level() {
        // The serializer counts a struct variant's two stored containers as one
        // level; deserialization mirrors that so the accepted boundary round
        // trips and a caller-built value one level deeper is refused.
        let at_limit = variant_nodes(MAX_PARSE_DEPTH);
        let value = ZerxValue::from_serialize(&at_limit).unwrap();
        assert_eq!(VariantNode::deserialize(&value).unwrap(), at_limit);

        let built = variant_value(MAX_PARSE_DEPTH);
        assert_eq!(VariantNode::deserialize(&built).unwrap(), at_limit);
        let beyond = variant_value(MAX_PARSE_DEPTH + 1);
        assert_depth_failed(
            VariantNode::deserialize(&beyond),
            "variant value at depth limit + 1",
        );

        let beyond = variant_nodes(MAX_PARSE_DEPTH + 1);
        assert_eq!(
            ZerxValue::from_serialize(&beyond).unwrap_err().code,
            ErrorCode::PARSE_DEPTH_EXCEEDED
        );
    }

    #[derive(Debug)]
    struct Loop;

    impl<'de> Deserialize<'de> for Loop {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct LoopVisitor;
            impl<'de> Visitor<'de> for LoopVisitor {
                type Value = Loop;
                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("an endless newtype wrapper")
                }
                fn visit_newtype_struct<D: Deserializer<'de>>(
                    self,
                    deserializer: D,
                ) -> Result<Loop, D::Error> {
                    Loop::deserialize(deserializer)
                }
            }
            deserializer.deserialize_newtype_struct("Loop", LoopVisitor)
        }
    }

    #[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
    struct LoopKey;

    impl<'de> Deserialize<'de> for LoopKey {
        fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
            struct LoopKeyVisitor;
            impl<'de> Visitor<'de> for LoopKeyVisitor {
                type Value = LoopKey;
                fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                    formatter.write_str("an endless newtype key")
                }
                fn visit_newtype_struct<D: Deserializer<'de>>(
                    self,
                    deserializer: D,
                ) -> Result<LoopKey, D::Error> {
                    LoopKey::deserialize(deserializer)
                }
            }
            deserializer.deserialize_newtype_struct("LoopKey", LoopKeyVisitor)
        }
    }

    #[test]
    fn recursive_newtypes_and_newtype_keys_are_framed_bound() {
        on_2mb_thread(|| {
            assert_depth_failed(
                Loop::deserialize(&ZerxValue::Null),
                "recursive newtype value",
            );
            let value = object(&[("k", ZerxValue::I64(1))]);
            assert_depth_failed(
                decode::<BTreeMap<LoopKey, i64>>(&value),
                "recursive newtype key",
            );
        });
    }

    #[derive(Serialize, Deserialize, Debug, PartialEq)]
    struct Opt2 {
        next: Option<Option<Box<Opt2>>>,
    }

    fn opt2(depth: usize) -> Opt2 {
        let mut value = Opt2 { next: None };
        for _ in 0..depth.saturating_sub(1) {
            value = Opt2 {
                next: Some(Some(Box::new(value))),
            };
        }
        value
    }

    #[allow(dead_code)]
    #[derive(Deserialize, Debug)]
    struct Opt3 {
        next: Option<Option<Option<Box<Opt3>>>>,
    }

    #[test]
    fn transparent_wrapper_frame_budget_matches_the_serializer() {
        let original = opt2(MAX_PARSE_DEPTH);
        let value = ZerxValue::from_serialize(&original).unwrap();
        assert_eq!(Opt2::deserialize(&value).unwrap(), original);
        // The same 100-container value satisfies the deeper Opt3 shape's
        // containers, but its four wrapper frames per level exceed the frame
        // budget, so it is refused as a depth failure rather than recursing.
        assert_depth_failed(Opt3::deserialize(&value), "Opt3 wrapper frames");
    }

    // --- mirrored lattice convert vectors --------------------------------

    #[derive(Clone, Copy, Debug)]
    enum ConvertTarget {
        I64,
        U64,
        U8,
        F64,
    }

    #[derive(Clone, Copy, Debug)]
    enum Converted {
        I64(i64),
        U64(u64),
        U8(u8),
        F64(f64),
    }

    fn convert(target: ConvertTarget, value: &ZerxValue) -> Result<Converted, ZerxError> {
        match target {
            ConvertTarget::I64 => i64::deserialize(value).map(Converted::I64),
            ConvertTarget::U64 => u64::deserialize(value).map(Converted::U64),
            ConvertTarget::U8 => u8::deserialize(value).map(Converted::U8),
            ConvertTarget::F64 => f64::deserialize(value).map(Converted::F64),
        }
    }

    fn converted_matches(actual: Converted, expected: Converted) -> bool {
        match (actual, expected) {
            (Converted::I64(left), Converted::I64(right)) => left == right,
            (Converted::U64(left), Converted::U64(right)) => left == right,
            (Converted::U8(left), Converted::U8(right)) => left == right,
            (Converted::F64(left), Converted::F64(right)) => left.to_bits() == right.to_bits(),
            _ => false,
        }
    }

    #[test]
    fn lattice_convert_vectors_are_mirrored_exactly() {
        // The 18 entries carrying a `convert` field in the read-only lattice
        // value vectors, copied here so the committed test has no external
        // dependency. Integer strings are built into U64, input floats stay
        // F64 (including 1.0), and float_bits literals use f64::from_bits.
        let cases: [(&str, ZerxValue, ConvertTarget, Option<Converted>); 18] = [
            (
                "convert-float-int",
                ZerxValue::F64(1.0),
                ConvertTarget::I64,
                Some(Converted::I64(1)),
            ),
            (
                "convert-string-int",
                ZerxValue::String("42".into()),
                ConvertTarget::I64,
                None,
            ),
            (
                "convert-u64-i64",
                ZerxValue::U64("9223372036854775808".parse().unwrap()),
                ConvertTarget::I64,
                None,
            ),
            (
                "convert-neg-unsigned",
                ZerxValue::I64(-1),
                ConvertTarget::U64,
                None,
            ),
            (
                "convert-fits",
                ZerxValue::U64(255),
                ConvertTarget::U8,
                Some(Converted::U8(255)),
            ),
            (
                "convert-too-wide",
                ZerxValue::U64(256),
                ConvertTarget::U8,
                None,
            ),
            (
                "convert-fraction",
                ZerxValue::F64(f64::from_bits(0x4036_8000_0000_0000)),
                ConvertTarget::I64,
                None,
            ),
            (
                "convert-negative-float",
                ZerxValue::F64(f64::from_bits(0xbff0_0000_0000_0000)),
                ConvertTarget::U64,
                None,
            ),
            (
                "convert-float-u8",
                ZerxValue::F64(f64::from_bits(0x406f_e000_0000_0000)),
                ConvertTarget::U8,
                Some(Converted::U8(255)),
            ),
            (
                "convert-float-u8-over",
                ZerxValue::F64(f64::from_bits(0x4070_0000_0000_0000)),
                ConvertTarget::U8,
                None,
            ),
            (
                "convert-i64-min",
                ZerxValue::F64(f64::from_bits(0xc3e0_0000_0000_0000)),
                ConvertTarget::I64,
                Some(Converted::I64(i64::MIN)),
            ),
            (
                "convert-i64-over",
                ZerxValue::F64(f64::from_bits(0x43e0_0000_0000_0000)),
                ConvertTarget::I64,
                None,
            ),
            (
                "convert-u64-over",
                ZerxValue::F64(f64::from_bits(0x43f0_0000_0000_0000)),
                ConvertTarget::U64,
                None,
            ),
            (
                "convert-exact",
                ZerxValue::U64("9007199254740992".parse().unwrap()),
                ConvertTarget::F64,
                Some(Converted::F64(9007199254740992.0)),
            ),
            (
                "convert-rounded",
                ZerxValue::U64("9007199254740993".parse().unwrap()),
                ConvertTarget::F64,
                None,
            ),
            (
                "convert-exact-above",
                ZerxValue::U64("9007199254740994".parse().unwrap()),
                ConvertTarget::F64,
                Some(Converted::F64(9007199254740994.0)),
            ),
            (
                "convert-u64-max",
                ZerxValue::U64("18446744073709551615".parse().unwrap()),
                ConvertTarget::F64,
                None,
            ),
            (
                "convert-int-float",
                ZerxValue::U64(1),
                ConvertTarget::F64,
                Some(Converted::F64(1.0)),
            ),
        ];

        for (id, value, target, expected) in cases {
            let actual = convert(target, &value);
            match expected {
                Some(expected) => {
                    let actual = actual.unwrap_or_else(|error| panic!("{id}: {error:?}"));
                    assert!(
                        converted_matches(actual, expected),
                        "{id}: got {actual:?}, expected {expected:?}"
                    );
                }
                None => {
                    let error = assert_failed(actual, id);
                    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED, "{id}");
                }
            }
        }
    }

    #[test]
    fn independent_convert_checks_cover_22_to_f64_and_1_5_to_i64() {
        accept::<f64>(&ZerxValue::U64(22), 22.0);
        accept::<f64>(&ZerxValue::I64(22), 22.0);
        assert_failed(decode::<i64>(&ZerxValue::F64(1.5)), "1.5 to i64");
    }

    // --- deterministic property-style roundtrip ---------------------------

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            self.0 = x;
            x.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn below(&mut self, bound: u64) -> u64 {
            self.next() % bound
        }

        fn coin(&mut self) -> bool {
            self.next() & 1 == 0
        }

        fn i64(&mut self) -> i64 {
            match self.below(10) {
                0 => i64::MIN,
                1 => i64::MAX,
                2 => 0,
                3 => -1,
                4 => 1 << 53,
                5 => (1 << 53) + 1,
                6 => self.next() as i64,
                _ => (self.below(2001) as i64) - 1000,
            }
        }

        fn i128(&mut self) -> i128 {
            match self.below(6) {
                0 => i128::MIN,
                1 => i128::MAX,
                2 => 0,
                3 => self.next() as i128,
                _ => ((self.next() as i128) << 64) | self.next() as i128,
            }
        }

        fn u128(&mut self) -> u128 {
            match self.below(6) {
                0 => u128::MAX,
                1 => 0,
                2 => self.next() as u128,
                _ => ((self.next() as u128) << 64) | self.next() as u128,
            }
        }

        fn finite_f64(&mut self) -> f64 {
            match self.below(8) {
                0 => 0.0,
                1 => -0.0,
                2 => f64::MAX,
                3 => f64::MIN,
                4 => f64::MIN_POSITIVE,
                5 => f64::from_bits(1),
                _ => loop {
                    let candidate = f64::from_bits(self.next());
                    if candidate.is_finite() {
                        return candidate;
                    }
                },
            }
        }

        fn finite_f32(&mut self) -> f32 {
            match self.below(8) {
                0 => 0.0,
                1 => -0.0,
                2 => f32::MAX,
                3 => f32::MIN,
                4 => f32::MIN_POSITIVE,
                5 => f32::from_bits(1),
                _ => loop {
                    let candidate = f32::from_bits(self.next() as u32);
                    if candidate.is_finite() {
                        return candidate;
                    }
                },
            }
        }

        fn char(&mut self) -> char {
            const POOL: [char; 8] = ['a', 'Z', '0', 'é', '中', '😀', '\u{10FFFF}', '\u{0}'];
            if self.coin() {
                POOL[self.below(POOL.len() as u64) as usize]
            } else {
                loop {
                    if let Some(candidate) = char::from_u32(self.below(0x11_0000) as u32) {
                        return candidate;
                    }
                }
            }
        }

        fn string(&mut self) -> String {
            let len = self.below(5) as usize;
            let mut out = String::new();
            for _ in 0..len {
                out.push(self.char());
            }
            out
        }
    }

    fn generate_shape(rng: &mut Rng) -> Shape {
        match rng.below(4) {
            0 => Shape::Unit,
            1 => Shape::New(rng.i64()),
            2 => Shape::Tup(rng.i64(), rng.coin()),
            _ => Shape::Struc {
                a: rng.i64(),
                b: rng.string(),
            },
        }
    }

    fn generate_record(rng: &mut Rng) -> Record {
        Record {
            flag: rng.coin(),
            tiny: rng.next() as i8,
            small: rng.next() as u8,
            signed: rng.i64(),
            unsigned: match rng.below(4) {
                0 => 0,
                1 => u64::MAX,
                2 => 1 << 53,
                _ => rng.next(),
            },
            wide_signed: rng.i128(),
            wide_unsigned: rng.u128(),
            float32: rng.finite_f32(),
            float64: rng.finite_f64(),
            text: rng.string(),
            letter: rng.char(),
            maybe_u32: if rng.coin() {
                Some(rng.next() as u32)
            } else {
                None
            },
            maybe_text: if rng.coin() { Some(rng.string()) } else { None },
            tuple: (rng.next() as i16, rng.next() as u8),
            pair: PairT(rng.next() as i16, rng.coin()),
            wrapper: Wrapper(rng.i64()),
            list: (0..rng.below(4)).map(|_| rng.i64()).collect(),
            keyed_text: {
                let mut map = BTreeMap::new();
                for index in 0..rng.below(4) {
                    map.insert(format!("key-{index}"), rng.i64());
                }
                map
            },
            keyed_int: {
                let mut map = BTreeMap::new();
                for _ in 0..rng.below(4) {
                    map.insert(rng.i64(), rng.string());
                }
                map
            },
            keyed_unit: {
                let mut map = BTreeMap::new();
                for _ in 0..rng.below(3) {
                    let key = if rng.coin() {
                        KeyKind::Alpha
                    } else {
                        KeyKind::Beta
                    };
                    map.insert(key, rng.i64());
                }
                map
            },
            keyed_bool: {
                let mut map = BTreeMap::new();
                for _ in 0..rng.below(3) {
                    map.insert(rng.coin(), rng.i64());
                }
                map
            },
            keyed_char: {
                let mut map = BTreeMap::new();
                for _ in 0..rng.below(3) {
                    map.insert(rng.char(), rng.i64());
                }
                map
            },
            shape: generate_shape(rng),
            shapes: (0..rng.below(4)).map(|_| generate_shape(rng)).collect(),
            blob: Blob((0..rng.below(9)).map(|_| rng.next() as u8).collect()),
            inner: Inner {
                a: rng.next() as i32,
                b: if rng.coin() { Some(rng.string()) } else { None },
                pair: PairT(rng.next() as i16, rng.coin()),
                wrapped: Wrapper(rng.i64()),
            },
        }
    }

    fn shape_mask(shape: &Shape) -> u8 {
        match shape {
            Shape::Unit => 1,
            Shape::New(_) => 2,
            Shape::Tup(_, _) => 4,
            Shape::Struc { .. } => 8,
        }
    }

    #[test]
    fn property_roundtrip_over_information_preserving_shapes() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut shapes_seen = 0u8;
        for iteration in 0..64 {
            let original = generate_record(&mut rng);
            shapes_seen |= shape_mask(&original.shape);
            for shape in &original.shapes {
                shapes_seen |= shape_mask(shape);
            }
            let value = ZerxValue::from_serialize(&original)
                .unwrap_or_else(|error| panic!("iteration {iteration}: {error:?}"));
            let decoded = Record::deserialize(&value)
                .unwrap_or_else(|error| panic!("iteration {iteration}: {error:?}"));
            assert_eq!(decoded, original, "iteration {iteration}");
            // -0.0 compares equal to 0.0, so floats are also compared by bits.
            assert_eq!(
                decoded.float32.to_bits(),
                original.float32.to_bits(),
                "iteration {iteration}: f32 bits"
            );
            assert_eq!(
                decoded.float64.to_bits(),
                original.float64.to_bits(),
                "iteration {iteration}: f64 bits"
            );
        }
        assert_eq!(shapes_seen, 0b1111, "all enum variant forms were covered");
    }
}
