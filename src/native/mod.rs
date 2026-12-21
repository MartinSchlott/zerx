// ZerxError is intentionally structured (144 B) for rich diagnostics; boxing
// it everywhere would worsen ergonomics for callers that always handle the Ok path.
#![allow(clippy::result_large_err)]

//! Native Rust schema description and owned/borrowed conversion.
//!
//! Kept separate from the runtime typed builders: `Describe` produces a
//! deterministic native schema *document* (a `ZerxValue`), which callers then
//! import and compile explicitly. Conversion traits talk directly to
//! `ZerxValue` without a serde intermediary, except for explicit foreign-field
//! adapters.

mod builtins;
mod convert;
#[cfg(all(test, feature = "derive"))]
mod derive_tests;
mod describe;
#[cfg(test)]
mod tests;

pub use convert::{
    consistency_check, consistency_check_value, conversion_error, conversion_type_error,
    duplicate_item_error, map_into_entries, missing_field_error, prepend_path,
    serde_adapter_from_zerx, serde_adapter_to_zerx, unknown_field_error, Bytes, ConsistencyError,
    ConsistencyStage, FromZerx, Ignored, IntoZerx, ToZerx,
};
pub use describe::{
    any_schema, array_schema, boolean_schema, bytes_schema, char_schema, const_argument,
    const_string_schema, escape_pointer_token, fixed_array_schema, integer_schema, map_schema,
    null_schema, nullable_schema, number_schema, object_schema, schema_for, string_enum_schema,
    string_schema, union_schema, unique_array_schema, ArgumentIdentity, Describe, DescribeContext,
    SchemaIdentity, Zerx,
};

#[cfg(feature = "derive")]
pub use zerx_derive::Zerx;
