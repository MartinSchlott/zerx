//! zerx — compiled structural schema validation for Rust.

extern crate self as zerx;

mod compiled;
mod document;
mod ecma_regex;
mod error;
mod json_schema;
#[cfg(feature = "lua")]
pub mod lua;
mod native;
mod numeric;
mod schema;
mod types;
mod value;
mod value_de;
mod vocabulary;
#[cfg(test)]
mod z4_tests;

pub use compiled::{
    CompiledSchema, Position, PossibleTypes, SchemaView, ValueType, MAX_NAVIGATION_ENTRIES,
    MAX_NAVIGATION_WORK,
};
pub use document::{
    from_value_schema, from_value_schema_with, ExportOptions, ImportOptions, DRAFT_2020_12,
};
pub use error::{ErrorCode, ZerxError};
pub use json_schema::{from_json_schema, from_json_schema_with};
pub use native::{
    any_schema, array_schema, boolean_schema, bytes_schema, char_schema, consistency_check,
    consistency_check_value, const_argument, const_string_schema, conversion_error,
    conversion_type_error, duplicate_item_error, escape_pointer_token, fixed_array_schema,
    integer_schema, map_into_entries, map_schema, missing_field_error, null_schema,
    nullable_schema, number_schema, object_schema, prepend_path, schema_for,
    serde_adapter_from_zerx, serde_adapter_to_zerx, string_enum_schema, string_schema,
    union_schema, unique_array_schema, unknown_field_error, ArgumentIdentity, Bytes,
    ConsistencyError, ConsistencyStage, Describe, DescribeContext, FromZerx, Ignored, IntoZerx,
    SchemaIdentity, ToZerx, Zerx,
};

/// Implementation details re-exported for the optional derive macro. Not a
/// stable public API surface for callers.
#[doc(hidden)]
pub mod __private {
    pub use serde;
}
#[cfg(feature = "lua")]
pub use lua::{LuaTable, LuaValue};
pub use schema::{reference, Modify, Schema, Validator, MAX_PARSE_DEPTH};
pub use types::{
    any, array, discriminated_union, literal, object, record, tuple, union, AnySchema, ArraySchema,
    DiscriminatedUnionSchema, LiteralSchema, ObjectSchema, RecordSchema, TupleSchema, UnionSchema,
};
pub use types::{
    boolean, enumerate, null, number, string, BooleanSchema, EnumSchema, NullSchema, NumberBound,
    NumberSchema, StringSchema,
};
pub use types::{
    buffer, json, jsonschema, uri, url, BufferSchema, JsonSchema, JsonschemaSchema, UriSchema,
    UrlSchema,
};
pub use value::{Map, ZerxValue};
pub use vocabulary::{FormatBinding, Vocabulary};
