// ZerxError is intentionally structured (144 B) for rich diagnostics; boxing
// it everywhere would worsen ergonomics for callers that always handle the Ok path.
#![allow(clippy::result_large_err)]

//! Native implementations for standard Rust types. Numeric conversions reuse
//! the exact B2 conversion helpers in `value_de` so serde and native paths
//! share one numeric rule and error catalogue.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use crate::native::convert::{
    conversion_error, conversion_type_error, duplicate_item_error, prepend_path, Bytes, FromZerx,
    IntoZerx, ToZerx,
};
use crate::native::describe::{
    any_schema, array_schema, boolean_schema, bytes_schema, char_schema, const_argument,
    fixed_array_schema, integer_schema, map_schema, null_schema, nullable_schema, number_schema,
    string_schema, unique_array_schema, ArgumentIdentity, Describe, DescribeContext,
    SchemaIdentity,
};
use crate::value_de;
use crate::{Map, ZerxError, ZerxValue};

// ---------------------------------------------------------------------------
// Numeric primitives
// ---------------------------------------------------------------------------

macro_rules! impl_signed_int {
    ($($ty:ty => $variant:ident),+ $(,)?) => {
        $(
            impl Describe for $ty {
                fn describe(_context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
                    Ok(integer_schema(
                        ZerxValue::I64(<$ty>::MIN as i64),
                        ZerxValue::I64(<$ty>::MAX as i64),
                    ))
                }

                fn schema_identity() -> SchemaIdentity {
                    SchemaIdentity::builtin(stringify!($ty))
                }
            }

            impl IntoZerx for $ty {
                fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
                    Ok(ZerxValue::I64(self as i64))
                }
            }

            impl ToZerx for $ty {
                fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
                    Ok(ZerxValue::I64(*self as i64))
                }
            }

            impl FromZerx for $ty {
                fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
                    value_de::numeric_to_signed::<$ty>(&value, stringify!($ty))
                }
            }
        )+
    };
}

impl_signed_int!(i8 => I64, i16 => I64, i32 => I64, i64 => I64, isize => I64);

impl Describe for i128 {
    fn describe(_context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        Ok(integer_schema(
            ZerxValue::I128(i128::MIN),
            ZerxValue::I128(i128::MAX),
        ))
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin("i128")
    }
}

impl IntoZerx for i128 {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::I128(self))
    }
}

impl ToZerx for i128 {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::I128(*self))
    }
}

impl FromZerx for i128 {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        value_de::numeric_to_signed::<i128>(&value, "i128")
    }
}

macro_rules! impl_unsigned_int {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl Describe for $ty {
                fn describe(_context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
                    Ok(integer_schema(
                        ZerxValue::U64(0),
                        ZerxValue::U64(<$ty>::MAX as u64),
                    ))
                }

                fn schema_identity() -> SchemaIdentity {
                    SchemaIdentity::builtin(stringify!($ty))
                }
            }

            impl IntoZerx for $ty {
                fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
                    Ok(ZerxValue::U64(self as u64))
                }
            }

            impl ToZerx for $ty {
                fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
                    Ok(ZerxValue::U64(*self as u64))
                }
            }

            impl FromZerx for $ty {
                fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
                    value_de::numeric_to_unsigned::<$ty>(&value, stringify!($ty))
                }
            }
        )+
    };
}

impl_unsigned_int!(u8, u16, u32, u64, usize);

impl Describe for u128 {
    fn describe(_context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        Ok(integer_schema(
            ZerxValue::U128(0),
            ZerxValue::U128(u128::MAX),
        ))
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin("u128")
    }
}

impl IntoZerx for u128 {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::U128(self))
    }
}

impl ToZerx for u128 {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::U128(*self))
    }
}

impl FromZerx for u128 {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        value_de::numeric_to_unsigned::<u128>(&value, "u128")
    }
}

// Float schemas admit numbers (integers plus finite floats); exact conversion
// gaps remain in the conversion direction and are tested explicitly.
impl Describe for f32 {
    fn describe(_context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        Ok(number_schema())
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin("f32")
    }
}

impl IntoZerx for f32 {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        if self.is_finite() {
            Ok(ZerxValue::F64(self as f64))
        } else {
            Err(value_de::non_finite_error(self as f64))
        }
    }
}

impl ToZerx for f32 {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        (*self).into_zerx()
    }
}

impl FromZerx for f32 {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        value_de::value_to_f32(&value)
    }
}

impl Describe for f64 {
    fn describe(_context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        Ok(number_schema())
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin("f64")
    }
}

impl IntoZerx for f64 {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        if self.is_finite() {
            Ok(ZerxValue::F64(self))
        } else {
            Err(value_de::non_finite_error(self))
        }
    }
}

impl ToZerx for f64 {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        (*self).into_zerx()
    }
}

impl FromZerx for f64 {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        value_de::value_to_f64(&value)
    }
}

// ---------------------------------------------------------------------------
// bool, char, unit, strings and buffers
// ---------------------------------------------------------------------------

impl Describe for bool {
    fn describe(_context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        Ok(boolean_schema())
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin("bool")
    }
}

impl IntoZerx for bool {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::Bool(self))
    }
}

impl ToZerx for bool {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::Bool(*self))
    }
}

impl FromZerx for bool {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        match value {
            ZerxValue::Bool(inner) => Ok(inner),
            other => Err(conversion_type_error(&other, "boolean")),
        }
    }
}

impl Describe for char {
    fn describe(_context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        Ok(char_schema())
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin("char")
    }
}

impl IntoZerx for char {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::String(self.to_string()))
    }
}

impl ToZerx for char {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::String(self.to_string()))
    }
}

impl FromZerx for char {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        match value {
            ZerxValue::String(text) => {
                let mut chars = text.chars();
                match (chars.next(), chars.next()) {
                    (Some(single), None) => Ok(single),
                    _ => Err(conversion_error(
                        "expected a string containing exactly one Unicode scalar value",
                    )
                    .expected("one Unicode scalar")
                    .received(format!("string of {} chars", text.chars().count()))),
                }
            }
            other => Err(conversion_type_error(&other, "string (one Unicode scalar)")),
        }
    }
}

impl Describe for () {
    fn describe(_context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        Ok(null_schema())
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin("unit")
    }
}

impl IntoZerx for () {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::Null)
    }
}

impl ToZerx for () {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::Null)
    }
}

impl FromZerx for () {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        match value {
            ZerxValue::Null => Ok(()),
            other => Err(conversion_type_error(&other, "null")),
        }
    }
}

impl Describe for String {
    fn describe(_context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        Ok(string_schema())
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin("string")
    }
}

impl Describe for str {
    fn describe(_context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        Ok(string_schema())
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin("str")
    }
}

impl Describe for Cow<'_, str> {
    fn describe(_context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        Ok(string_schema())
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin("cow_str")
    }
}

impl IntoZerx for String {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::String(self))
    }
}

impl ToZerx for String {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::String(self.clone()))
    }
}

impl ToZerx for str {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::String(self.to_owned()))
    }
}

impl FromZerx for String {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        match value {
            ZerxValue::String(text) => Ok(text),
            other => Err(conversion_type_error(&other, "string")),
        }
    }
}

impl IntoZerx for Cow<'_, str> {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        match self {
            Cow::Owned(text) => Ok(ZerxValue::String(text)),
            Cow::Borrowed(text) => Ok(ZerxValue::String(text.to_owned())),
        }
    }
}

impl ToZerx for Cow<'_, str> {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::String(self.as_ref().to_owned()))
    }
}

impl FromZerx for Cow<'_, str> {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        match value {
            ZerxValue::String(text) => Ok(Cow::Owned(text)),
            other => Err(conversion_type_error(&other, "string")),
        }
    }
}

impl Describe for Bytes {
    fn describe(_context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        Ok(bytes_schema())
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin("bytes")
    }
}

impl IntoZerx for Bytes {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::Bytes(self.into_vec()))
    }
}

impl ToZerx for Bytes {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        Ok(ZerxValue::Bytes(self.as_slice().to_vec()))
    }
}

impl FromZerx for Bytes {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        match value {
            ZerxValue::Bytes(bytes) => Ok(Bytes::from_vec(bytes)),
            other => Err(conversion_type_error(&other, "bytes")),
        }
    }
}

// ---------------------------------------------------------------------------
// ZerxValue passthrough
// ---------------------------------------------------------------------------

impl Describe for ZerxValue {
    fn describe(_context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        Ok(any_schema())
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin("zerx_value")
    }
}

impl IntoZerx for ZerxValue {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        Ok(self)
    }
}

impl ToZerx for ZerxValue {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        Ok(self.clone())
    }
}

impl FromZerx for ZerxValue {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        Ok(value)
    }
}

// ---------------------------------------------------------------------------
// Vec, slices, fixed arrays
// ---------------------------------------------------------------------------

impl<T: Describe> Describe for Vec<T> {
    fn describe(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        let item = context.describe::<T>()?;
        Ok(array_schema(item))
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin_applied("vec", [ArgumentIdentity::Type(T::schema_identity())])
    }
}

impl<T: Describe> Describe for [T] {
    fn describe(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        let item = context.describe::<T>()?;
        Ok(array_schema(item))
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin_applied("slice", [ArgumentIdentity::Type(T::schema_identity())])
    }
}

impl<T: IntoZerx> IntoZerx for Vec<T> {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        let mut items = Vec::with_capacity(self.len());
        for (index, item) in self.into_iter().enumerate() {
            items.push(
                item.into_zerx()
                    .map_err(|e| prepend_path(e, index.to_string()))?,
            );
        }
        Ok(ZerxValue::Array(items))
    }
}

impl<T: ToZerx> ToZerx for Vec<T> {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        let mut items = Vec::with_capacity(self.len());
        for (index, item) in self.iter().enumerate() {
            items.push(
                item.to_zerx()
                    .map_err(|e| prepend_path(e, index.to_string()))?,
            );
        }
        Ok(ZerxValue::Array(items))
    }
}

impl<T: ToZerx> ToZerx for [T] {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        let mut items = Vec::with_capacity(self.len());
        for (index, item) in self.iter().enumerate() {
            items.push(
                item.to_zerx()
                    .map_err(|e| prepend_path(e, index.to_string()))?,
            );
        }
        Ok(ZerxValue::Array(items))
    }
}

impl<T: FromZerx> FromZerx for Vec<T> {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        let items = match value {
            ZerxValue::Array(items) => items,
            other => return Err(conversion_type_error(&other, "array")),
        };
        let mut output = Vec::with_capacity(items.len());
        for (index, item) in items.into_iter().enumerate() {
            output.push(T::from_zerx(item).map_err(|e| prepend_path(e, index.to_string()))?);
        }
        Ok(output)
    }
}

impl<T: Describe, const N: usize> Describe for [T; N] {
    fn describe(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        let mut items = Vec::with_capacity(N);
        for _ in 0..N {
            items.push(context.describe::<T>()?);
        }
        Ok(fixed_array_schema(items))
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin_applied(
            "array",
            [
                ArgumentIdentity::Type(T::schema_identity()),
                const_argument(format!("usize:{N}")),
            ],
        )
    }
}

impl<T: IntoZerx, const N: usize> IntoZerx for [T; N] {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        let mut items = Vec::with_capacity(N);
        for (index, item) in self.into_iter().enumerate() {
            items.push(
                item.into_zerx()
                    .map_err(|e| prepend_path(e, index.to_string()))?,
            );
        }
        Ok(ZerxValue::Array(items))
    }
}

impl<T: ToZerx, const N: usize> ToZerx for [T; N] {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        let mut items = Vec::with_capacity(N);
        for (index, item) in self.iter().enumerate() {
            items.push(
                item.to_zerx()
                    .map_err(|e| prepend_path(e, index.to_string()))?,
            );
        }
        Ok(ZerxValue::Array(items))
    }
}

impl<T: FromZerx, const N: usize> FromZerx for [T; N] {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        let items = match value {
            ZerxValue::Array(items) => items,
            other => return Err(conversion_type_error(&other, "array")),
        };
        if items.len() != N {
            return Err(conversion_error(format!(
                "expected array of length {N}, got length {}",
                items.len()
            ))
            .expected(format!("array of length {N}"))
            .received(format!("array of length {}", items.len())));
        }
        let mut output = Vec::with_capacity(N);
        for (index, item) in items.into_iter().enumerate() {
            output.push(T::from_zerx(item).map_err(|e| prepend_path(e, index.to_string()))?);
        }
        output
            .try_into()
            .map_err(|_| conversion_error(format!("expected array of length {N} after conversion")))
    }
}

// ---------------------------------------------------------------------------
// Tuples arity 1..=12
// ---------------------------------------------------------------------------

macro_rules! tuple_impl {
    ($(($ty:ident, $var:ident, $idx:literal))+) => {
        impl<$($ty: Describe),+> Describe for ($($ty,)+) {
            fn describe(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
                let items = vec![$(context.describe::<$ty>()?),+];
                Ok(fixed_array_schema(items))
            }

            fn schema_identity() -> SchemaIdentity {
                SchemaIdentity::builtin_applied(
                    "tuple",
                    [$(ArgumentIdentity::Type($ty::schema_identity())),+],
                )
            }
        }

        impl<$($ty: IntoZerx),+> IntoZerx for ($($ty,)+) {
            fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
                let ($($var,)+) = self;
                let items = vec![$($var.into_zerx().map_err(|e| prepend_path(e, $idx))?),+];
                Ok(ZerxValue::Array(items))
            }
        }

        impl<$($ty: ToZerx),+> ToZerx for ($($ty,)+) {
            fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
                let ($($var,)+) = self;
                let items = vec![$($var.to_zerx().map_err(|e| prepend_path(e, $idx))?),+];
                Ok(ZerxValue::Array(items))
            }
        }

        impl<$($ty: FromZerx),+> FromZerx for ($($ty,)+) {
            fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
                let items = match value {
                    ZerxValue::Array(items) => items,
                    other => return Err(conversion_type_error(&other, "tuple array")),
                };
                let expected = 0usize $(+ { let _ = stringify!($ty); 1usize })+;
                if items.len() != expected {
                    return Err(conversion_error(format!(
                        "expected tuple array of length {expected}, got length {}",
                        items.len()
                    ))
                    .expected(format!("array of length {expected}"))
                    .received(format!("array of length {}", items.len())));
                }
                let mut iter = items.into_iter();
                $(
                    let $var = iter.next().ok_or_else(|| {
                        conversion_error(format!("missing tuple element {}", $idx))
                    })?;
                    let $var = $ty::from_zerx($var).map_err(|e| prepend_path(e, $idx))?;
                )+
                Ok(($($var,)+))
            }
        }
    };
}

tuple_impl!((T0, v0, "0"));
tuple_impl!((T0, v0, "0")(T1, v1, "1"));
tuple_impl!((T0, v0, "0")(T1, v1, "1")(T2, v2, "2"));
tuple_impl!((T0, v0, "0")(T1, v1, "1")(T2, v2, "2")(T3, v3, "3"));
tuple_impl!((T0, v0, "0")(T1, v1, "1")(T2, v2, "2")(T3, v3, "3")(
    T4, v4, "4"
));
tuple_impl!((T0, v0, "0")(T1, v1, "1")(T2, v2, "2")(T3, v3, "3")(
    T4, v4, "4"
)(T5, v5, "5"));
tuple_impl!((T0, v0, "0")(T1, v1, "1")(T2, v2, "2")(T3, v3, "3")(
    T4, v4, "4"
)(T5, v5, "5")(T6, v6, "6"));
tuple_impl!((T0, v0, "0")(T1, v1, "1")(T2, v2, "2")(T3, v3, "3")(
    T4, v4, "4"
)(T5, v5, "5")(T6, v6, "6")(T7, v7, "7"));
tuple_impl!((T0, v0, "0")(T1, v1, "1")(T2, v2, "2")(T3, v3, "3")(
    T4, v4, "4"
)(T5, v5, "5")(T6, v6, "6")(T7, v7, "7")(T8, v8, "8"));
tuple_impl!((T0, v0, "0")(T1, v1, "1")(T2, v2, "2")(T3, v3, "3")(
    T4, v4, "4"
)(T5, v5, "5")(T6, v6, "6")(T7, v7, "7")(T8, v8, "8")(
    T9, v9, "9"
));
tuple_impl!((T0, v0, "0")(T1, v1, "1")(T2, v2, "2")(T3, v3, "3")(
    T4, v4, "4"
)(T5, v5, "5")(T6, v6, "6")(T7, v7, "7")(T8, v8, "8")(
    T9, v9, "9"
)(T10, v10, "10"));
tuple_impl!((T0, v0, "0")(T1, v1, "1")(T2, v2, "2")(T3, v3, "3")(
    T4, v4, "4"
)(T5, v5, "5")(T6, v6, "6")(T7, v7, "7")(T8, v8, "8")(
    T9, v9, "9"
)(T10, v10, "10")(T11, v11, "11"));

// ---------------------------------------------------------------------------
// Option
// ---------------------------------------------------------------------------

impl<T: Describe> Describe for Option<T> {
    fn describe(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        let inner = context.describe::<T>()?;
        Ok(nullable_schema(inner))
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin_applied("option", [ArgumentIdentity::Type(T::schema_identity())])
    }

    fn field_required() -> bool {
        false
    }

    fn field_schema(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        context.describe::<T>()
    }
}

impl<T: IntoZerx> IntoZerx for Option<T> {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        match self {
            None => Ok(ZerxValue::Null),
            Some(value) => value.into_zerx(),
        }
    }

    fn to_field(self) -> Result<Option<ZerxValue>, ZerxError> {
        match self {
            None => Ok(None),
            Some(value) => value.into_zerx().map(Some),
        }
    }
}

impl<T: ToZerx> ToZerx for Option<T> {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        match self {
            None => Ok(ZerxValue::Null),
            Some(value) => value.to_zerx(),
        }
    }

    fn to_field(&self) -> Result<Option<ZerxValue>, ZerxError> {
        match self {
            None => Ok(None),
            Some(value) => value.to_zerx().map(Some),
        }
    }
}

impl<T: FromZerx> FromZerx for Option<T> {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        match value {
            ZerxValue::Null => Ok(None),
            other => T::from_zerx(other).map(Some),
        }
    }

    fn from_absent() -> Result<Self, ZerxError> {
        Ok(None)
    }

    fn from_field(value: ZerxValue) -> Result<Self, ZerxError> {
        T::from_zerx(value).map(Some)
    }
}

// ---------------------------------------------------------------------------
// Maps (String-keyed HashMap / BTreeMap)
// ---------------------------------------------------------------------------

impl<T: Describe> Describe for HashMap<String, T> {
    fn describe(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        Ok(map_schema(context.describe::<T>()?))
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin_applied("hashmap", [ArgumentIdentity::Type(T::schema_identity())])
    }
}

impl<T: Describe> Describe for BTreeMap<String, T> {
    fn describe(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        Ok(map_schema(context.describe::<T>()?))
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin_applied("btreemap", [ArgumentIdentity::Type(T::schema_identity())])
    }
}

impl<T: IntoZerx> IntoZerx for HashMap<String, T> {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        let mut map = Map::new();
        for (key, value) in self {
            let converted = value
                .into_zerx()
                .map_err(|e| prepend_path(e, key.clone()))?;
            map.insert(key, converted);
        }
        Ok(ZerxValue::Object(map))
    }
}

impl<T: IntoZerx> IntoZerx for BTreeMap<String, T> {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        let mut map = Map::new();
        for (key, value) in self {
            let converted = value
                .into_zerx()
                .map_err(|e| prepend_path(e, key.clone()))?;
            map.insert(key, converted);
        }
        Ok(ZerxValue::Object(map))
    }
}

impl<T: ToZerx> ToZerx for HashMap<String, T> {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        let mut map = Map::new();
        for (key, value) in self {
            let converted = value.to_zerx().map_err(|e| prepend_path(e, key.clone()))?;
            map.insert(key.clone(), converted);
        }
        Ok(ZerxValue::Object(map))
    }
}

impl<T: ToZerx> ToZerx for BTreeMap<String, T> {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        let mut map = Map::new();
        for (key, value) in self {
            let converted = value.to_zerx().map_err(|e| prepend_path(e, key.clone()))?;
            map.insert(key.clone(), converted);
        }
        Ok(ZerxValue::Object(map))
    }
}

impl<T: FromZerx> FromZerx for HashMap<String, T> {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        let map = match value {
            ZerxValue::Object(map) => map,
            other => return Err(conversion_type_error(&other, "object")),
        };
        let mut output = HashMap::with_capacity(map.len());
        for (key, item) in map.into_entries() {
            let converted = T::from_zerx(item).map_err(|e| prepend_path(e, key.clone()))?;
            output.insert(key, converted);
        }
        Ok(output)
    }
}

impl<T: FromZerx> FromZerx for BTreeMap<String, T> {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        let map = match value {
            ZerxValue::Object(map) => map,
            other => return Err(conversion_type_error(&other, "object")),
        };
        let mut output = BTreeMap::new();
        for (key, item) in map.into_entries() {
            let converted = T::from_zerx(item).map_err(|e| prepend_path(e, key.clone()))?;
            output.insert(key, converted);
        }
        Ok(output)
    }
}

// ---------------------------------------------------------------------------
// Sets with Zerx-equality output collision detection and Rust-equality input
// duplicate refusal
// ---------------------------------------------------------------------------

impl<T: Describe> Describe for HashSet<T> {
    fn describe(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        Ok(unique_array_schema(context.describe::<T>()?))
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin_applied("hashset", [ArgumentIdentity::Type(T::schema_identity())])
    }
}

impl<T: Describe> Describe for BTreeSet<T> {
    fn describe(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        Ok(unique_array_schema(context.describe::<T>()?))
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin_applied("btreeset", [ArgumentIdentity::Type(T::schema_identity())])
    }
}

fn push_unique(nums: &mut Vec<ZerxValue>, item: ZerxValue) -> Result<(), ZerxError> {
    if nums.iter().any(|existing| existing == &item) {
        return Err(duplicate_item_error(
            "set output contains two items equal under Zerx semantic equality",
        ));
    }
    nums.push(item);
    Ok(())
}

impl<T: Eq + std::hash::Hash + IntoZerx> IntoZerx for HashSet<T> {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        let mut items = Vec::with_capacity(self.len());
        for (index, item) in self.into_iter().enumerate() {
            let converted = item
                .into_zerx()
                .map_err(|e| prepend_path(e, index.to_string()))?;
            push_unique(&mut items, converted)?;
        }
        Ok(ZerxValue::Array(items))
    }
}

impl<T: Ord + IntoZerx> IntoZerx for BTreeSet<T> {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        let mut items = Vec::with_capacity(self.len());
        for (index, item) in self.into_iter().enumerate() {
            let converted = item
                .into_zerx()
                .map_err(|e| prepend_path(e, index.to_string()))?;
            push_unique(&mut items, converted)?;
        }
        Ok(ZerxValue::Array(items))
    }
}

impl<T: Eq + std::hash::Hash + ToZerx> ToZerx for HashSet<T> {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        let mut items = Vec::with_capacity(self.len());
        for (index, item) in self.iter().enumerate() {
            let converted = item
                .to_zerx()
                .map_err(|e| prepend_path(e, index.to_string()))?;
            push_unique(&mut items, converted)?;
        }
        Ok(ZerxValue::Array(items))
    }
}

impl<T: Ord + ToZerx> ToZerx for BTreeSet<T> {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        let mut items = Vec::with_capacity(self.len());
        for (index, item) in self.iter().enumerate() {
            let converted = item
                .to_zerx()
                .map_err(|e| prepend_path(e, index.to_string()))?;
            push_unique(&mut items, converted)?;
        }
        Ok(ZerxValue::Array(items))
    }
}

impl<T: Eq + std::hash::Hash + FromZerx> FromZerx for HashSet<T> {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        let items = match value {
            ZerxValue::Array(items) => items,
            other => return Err(conversion_type_error(&other, "array")),
        };
        let mut output = HashSet::with_capacity(items.len());
        for (index, item) in items.into_iter().enumerate() {
            let converted = T::from_zerx(item).map_err(|e| prepend_path(e, index.to_string()))?;
            if !output.insert(converted) {
                return Err(duplicate_item_error(
                    "set input contains two distinct items that are equal under target Rust equality",
                )
                .at(vec![index.to_string()]));
            }
        }
        Ok(output)
    }
}

impl<T: Ord + FromZerx> FromZerx for BTreeSet<T> {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        let items = match value {
            ZerxValue::Array(items) => items,
            other => return Err(conversion_type_error(&other, "array")),
        };
        let mut output = BTreeSet::new();
        for (index, item) in items.into_iter().enumerate() {
            let converted = T::from_zerx(item).map_err(|e| prepend_path(e, index.to_string()))?;
            if !output.insert(converted) {
                return Err(duplicate_item_error(
                    "set input contains two distinct items that are equal under target Rust equality",
                )
                .at(vec![index.to_string()]));
            }
        }
        Ok(output)
    }
}

// ---------------------------------------------------------------------------
// Smart pointers
// ---------------------------------------------------------------------------

impl<T: Describe + ?Sized> Describe for Box<T> {
    fn describe(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        context.describe::<T>()
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin_applied("box", [ArgumentIdentity::Type(T::schema_identity())])
    }

    fn field_required() -> bool {
        T::field_required()
    }

    fn field_schema(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        T::field_schema(context)
    }
}

impl<T: IntoZerx> IntoZerx for Box<T> {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        (*self).into_zerx()
    }
}

impl<T: ToZerx + ?Sized> ToZerx for Box<T> {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        (**self).to_zerx()
    }
}

impl<T: FromZerx> FromZerx for Box<T> {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        T::from_zerx(value).map(Box::new)
    }

    fn from_absent() -> Result<Self, ZerxError> {
        T::from_absent().map(Box::new)
    }

    fn from_field(value: ZerxValue) -> Result<Self, ZerxError> {
        T::from_field(value).map(Box::new)
    }
}

impl<T: Describe + ?Sized> Describe for Rc<T> {
    fn describe(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        context.describe::<T>()
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin_applied("rc", [ArgumentIdentity::Type(T::schema_identity())])
    }

    fn field_required() -> bool {
        T::field_required()
    }

    fn field_schema(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        T::field_schema(context)
    }
}

impl<T: IntoZerx + ToZerx> IntoZerx for Rc<T> {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        match Rc::try_unwrap(self) {
            Ok(owned) => owned.into_zerx(),
            Err(shared) => shared.as_ref().to_zerx(),
        }
    }
}

impl<T: ToZerx + ?Sized> ToZerx for Rc<T> {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        (**self).to_zerx()
    }
}

impl<T: FromZerx> FromZerx for Rc<T> {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        T::from_zerx(value).map(Rc::new)
    }

    fn from_absent() -> Result<Self, ZerxError> {
        T::from_absent().map(Rc::new)
    }

    fn from_field(value: ZerxValue) -> Result<Self, ZerxError> {
        T::from_field(value).map(Rc::new)
    }
}

impl<T: Describe + ?Sized> Describe for Arc<T> {
    fn describe(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        context.describe::<T>()
    }

    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin_applied("arc", [ArgumentIdentity::Type(T::schema_identity())])
    }

    fn field_required() -> bool {
        T::field_required()
    }

    fn field_schema(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        T::field_schema(context)
    }
}

impl<T: IntoZerx + ToZerx> IntoZerx for Arc<T> {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        match Arc::try_unwrap(self) {
            Ok(owned) => owned.into_zerx(),
            Err(shared) => shared.as_ref().to_zerx(),
        }
    }
}

impl<T: ToZerx + ?Sized> ToZerx for Arc<T> {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        (**self).to_zerx()
    }
}

impl<T: FromZerx> FromZerx for Arc<T> {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        T::from_zerx(value).map(Arc::new)
    }

    fn from_absent() -> Result<Self, ZerxError> {
        T::from_absent().map(Arc::new)
    }

    fn from_field(value: ZerxValue) -> Result<Self, ZerxError> {
        T::from_field(value).map(Arc::new)
    }
}
