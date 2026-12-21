// ZerxError is intentionally structured (144 B) for rich diagnostics; boxing
// it everywhere would worsen ergonomics for callers that always handle the Ok path.
#![allow(clippy::result_large_err)]

//! Native owned/borrowed conversion contracts, the `Bytes` buffer wrapper,
//! the `Ignored` sink type and the schema-consistency helper.

use std::fmt;
use std::ops::Deref;

use crate::native::describe::{schema_for, Describe};
use crate::{ErrorCode, ZerxError, ZerxValue};

impl ErrorCode {
    pub const DUPLICATE_ITEM: ErrorCode = ErrorCode::new("duplicate_item");
}

/// Prepend one structural path segment to a conversion error. Each boundary
/// prepends its own segment while the error travels outward, yielding a
/// root-relative path with no duplicated segment.
pub fn prepend_path(mut error: ZerxError, segment: impl Into<String>) -> ZerxError {
    error.path.insert(0, segment.into());
    error
}

pub fn conversion_error(message: impl Into<String>) -> ZerxError {
    ZerxError::new(ErrorCode::DESERIALIZATION_FAILED, message.into())
}

pub fn conversion_type_error(value: &ZerxValue, expected: &str) -> ZerxError {
    conversion_error(format!(
        "expected {expected}, got {}",
        crate::types::type_tag(value)
    ))
    .received(crate::types::type_tag(value))
    .expected(expected)
}

pub fn duplicate_item_error(message: impl Into<String>) -> ZerxError {
    ZerxError::new(ErrorCode::DUPLICATE_ITEM, message.into())
}

/// Missing required field error used by derived named-field conversion.
pub fn missing_field_error(name: &str) -> ZerxError {
    ZerxError::new(
        ErrorCode::REQUIRED,
        format!("required property '{name}' is missing"),
    )
    .at(vec![name.to_owned()])
    .expected(name.to_owned())
}

/// Unknown input field error used by derived closed-object conversion.
pub fn unknown_field_error(name: &str) -> ZerxError {
    ZerxError::new(
        ErrorCode::UNKNOWN_PROPERTY,
        format!("unknown property '{name}'"),
    )
    .at(vec![name.to_owned()])
    .expected("property not in schema")
}

/// Consume a value and produce its native `ZerxValue`.
///
/// Ownership is taken so owned strings, buffers and nested fields can move
/// their allocations into the resulting value instead of cloning them.
pub trait IntoZerx {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError>;

    /// Field-level conversion hook. Default is a required field carrying the
    /// standalone value; `Option<T>` overrides it to omit `None`.
    fn to_field(self) -> Result<Option<ZerxValue>, ZerxError>
    where
        Self: Sized,
    {
        self.into_zerx().map(Some)
    }
}

/// Borrowing conversion helper. Implementations build owned `ZerxValue`
/// output from borrowed input; actual allocation reuse belongs to owned
/// `IntoZerx`, which consumes the source.
pub trait ToZerx {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError>;

    /// Field-level borrowing hook mirroring `IntoZerx::to_field`.
    fn to_field(&self) -> Result<Option<ZerxValue>, ZerxError> {
        self.to_zerx().map(Some)
    }
}

/// Owned `FromZerx` conversion. Input is consumed so retained string and
/// buffer allocations can move into the destination.
pub trait FromZerx: Sized {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError>;

    /// Conversion of an absent named field. Default refuses as missing
    /// required; `Option<T>` overrides it to return `None`.
    fn from_absent() -> Result<Self, ZerxError> {
        Err(ZerxError::new(
            ErrorCode::REQUIRED,
            "required field is absent and the type has no absent representation",
        ))
    }

    /// Conversion of a present named field. Default applies standalone
    /// conversion; `Option<T>` converts the present value through `T` so an
    /// explicit null is accepted only when the inner type accepts it.
    fn from_field(value: ZerxValue) -> Result<Self, ZerxError> {
        Self::from_zerx(value)
    }
}

/// One blanket reference conversion: `&T` converts by delegating to the
/// borrowing helper, never by implementing owned conversion for references.
impl<T: ToZerx + ?Sized> IntoZerx for &T {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        T::to_zerx(self)
    }

    fn to_field(self) -> Result<Option<ZerxValue>, ZerxError> {
        T::to_field(self)
    }
}

/// `&T` itself borrows through `T`.
impl<T: ToZerx + ?Sized> ToZerx for &T {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        T::to_zerx(*self)
    }

    fn to_field(&self) -> Result<Option<ZerxValue>, ZerxError> {
        T::to_field(*self)
    }
}

impl<T: Describe + ?Sized> Describe for &T {
    fn describe(context: &mut crate::native::DescribeContext) -> Result<ZerxValue, ZerxError> {
        T::describe(context)
    }

    fn schema_identity() -> crate::native::SchemaIdentity {
        T::schema_identity()
    }

    fn field_required() -> bool {
        T::field_required()
    }

    fn field_schema(context: &mut crate::native::DescribeContext) -> Result<ZerxValue, ZerxError> {
        T::field_schema(context)
    }
}

// ---------------------------------------------------------------------------
// Bytes wrapper
// ---------------------------------------------------------------------------

/// First-class byte buffer for native conversion. It maps to `ZerxValue::Bytes`
/// and to the native buffer schema, distinct from `Vec<u8>`'s bounded integer
/// array.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Bytes(Vec<u8>);

impl Bytes {
    pub fn new() -> Self {
        Bytes(Vec::new())
    }

    pub fn from_vec(bytes: Vec<u8>) -> Self {
        Bytes(bytes)
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.0
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<Vec<u8>> for Bytes {
    fn from(bytes: Vec<u8>) -> Self {
        Bytes(bytes)
    }
}

impl From<Bytes> for Vec<u8> {
    fn from(bytes: Bytes) -> Self {
        bytes.0
    }
}

impl AsRef<[u8]> for Bytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl Deref for Bytes {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

// ---------------------------------------------------------------------------
// Ignored — FromZerx only
// ---------------------------------------------------------------------------

/// Accepts any input value during `FromZerx` and discards it. It deliberately
/// implements no description or output conversion trait; requesting one is a
/// compile error.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Ignored;

impl FromZerx for Ignored {
    fn from_zerx(_value: ZerxValue) -> Result<Self, ZerxError> {
        Ok(Ignored)
    }
}

/// Consume ordered map entries for derive-generated object decoding.
pub fn map_into_entries(map: crate::Map) -> Vec<(String, ZerxValue)> {
    map.into_entries()
}

/// Serialize a foreign adapter field through the existing serde bridge.
pub fn serde_adapter_to_zerx<T: serde::Serialize + ?Sized>(
    value: &T,
) -> Result<ZerxValue, ZerxError> {
    ZerxValue::from_serialize(value)
}

/// Deserialize a foreign adapter field through the existing borrowed serde
/// bridge into an owned value.
pub fn serde_adapter_from_zerx<T: serde::de::DeserializeOwned>(
    value: ZerxValue,
) -> Result<T, ZerxError> {
    <T as serde::Deserialize>::deserialize(&value)
}

// ---------------------------------------------------------------------------
// Schema consistency helper
// ---------------------------------------------------------------------------

/// Stage of the public consistency helper at which a failure occurred.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsistencyStage {
    Describe,
    Import,
    Compile,
    IntoZerx,
    Check,
    FromZerx,
}

impl ConsistencyStage {
    pub fn as_str(self) -> &'static str {
        match self {
            ConsistencyStage::Describe => "describe",
            ConsistencyStage::Import => "import",
            ConsistencyStage::Compile => "compile",
            ConsistencyStage::IntoZerx => "into_zerx",
            ConsistencyStage::Check => "check",
            ConsistencyStage::FromZerx => "from_zerx",
        }
    }
}

impl fmt::Display for ConsistencyStage {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Structured consistency failure naming the stage and the underlying zerx
/// error.
#[derive(Clone, Debug)]
pub struct ConsistencyError {
    pub stage: ConsistencyStage,
    pub error: ZerxError,
}

impl fmt::Display for ConsistencyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "consistency failure at {}: {}",
            self.stage, self.error
        )
    }
}

impl std::error::Error for ConsistencyError {}

fn at_stage(stage: ConsistencyStage, error: ZerxError) -> ConsistencyError {
    ConsistencyError { stage, error }
}

/// Run the full native consistency pipeline for a Rust value:
/// `schema_for<T>` → native document import → explicit compile → owned
/// `IntoZerx` → borrowed root check → owned `FromZerx`.
///
/// This helper proves schema/produced-value agreement for inputs whose
/// conversions preserve the information the schema expresses. It does not
/// promise universal Rust equality: numeric representability gaps, set
/// equality, skipped fields and nested `Option` states remain documented
/// limits.
pub fn consistency_check<T>(value: T) -> Result<T, ConsistencyError>
where
    T: Describe + IntoZerx + FromZerx,
{
    let schema = schema_for::<T>().map_err(|e| at_stage(ConsistencyStage::Describe, e))?;
    let builder =
        crate::from_value_schema(&schema).map_err(|e| at_stage(ConsistencyStage::Import, e))?;
    let compiled = builder
        .compile()
        .map_err(|e| at_stage(ConsistencyStage::Compile, e))?;
    let native = value
        .into_zerx()
        .map_err(|e| at_stage(ConsistencyStage::IntoZerx, e))?;
    compiled
        .check(&native)
        .map_err(|e| at_stage(ConsistencyStage::Check, e))?;
    T::from_zerx(native).map_err(|e| at_stage(ConsistencyStage::FromZerx, e))
}

/// Check an already produced native value against `T`'s described and
/// compiled schema, then convert it back with owned `FromZerx`. Useful for
/// bounded generated matrices that construct `ZerxValue` inputs directly.
pub fn consistency_check_value<T>(native: ZerxValue) -> Result<T, ConsistencyError>
where
    T: Describe + FromZerx,
{
    let schema = schema_for::<T>().map_err(|e| at_stage(ConsistencyStage::Describe, e))?;
    let builder =
        crate::from_value_schema(&schema).map_err(|e| at_stage(ConsistencyStage::Import, e))?;
    let compiled = builder
        .compile()
        .map_err(|e| at_stage(ConsistencyStage::Compile, e))?;
    compiled
        .check(&native)
        .map_err(|e| at_stage(ConsistencyStage::Check, e))?;
    T::from_zerx(native).map_err(|e| at_stage(ConsistencyStage::FromZerx, e))
}
