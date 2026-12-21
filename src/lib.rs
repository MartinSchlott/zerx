//! zerx — compiled structural schema validation for Rust.

mod compiled;
mod document;
mod ecma_regex;
mod error;
mod json_schema;
#[cfg(feature = "lua")]
pub mod lua;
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
