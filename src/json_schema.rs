// ZerxError is intentionally structured for rich diagnostics; boxing it
// everywhere would worsen ergonomics for callers who always handle the Ok path.
#![allow(clippy::result_large_err)]

use crate::document::{from_value_schema_legacy_with, json_document_to_zerx};
use crate::schema::MAX_IMPORT_DOCUMENT_DEPTH;
use crate::{ErrorCode, ImportOptions, Schema, ZerxError};

fn json_depth_exceeds(value: &serde_json::Value, limit: usize) -> bool {
    let mut stack: Vec<(&serde_json::Value, usize)> = vec![(value, 0)];
    while let Some((node, depth)) = stack.pop() {
        match node {
            serde_json::Value::Array(items) => {
                let child = depth + 1;
                if child > limit {
                    return true;
                }
                for item in items {
                    stack.push((item, child));
                }
            }
            serde_json::Value::Object(map) => {
                let child = depth + 1;
                if child > limit {
                    return true;
                }
                for entry in map.values() {
                    stack.push((entry, child));
                }
            }
            _ => {}
        }
    }
    false
}

/// Import a JSON Schema document through the native document core. The JSON
/// representation is an adapter; semantics live in `from_value_schema_with`.
pub fn from_json_schema(value: &serde_json::Value) -> Result<Schema, ZerxError> {
    from_json_schema_with(value, &ImportOptions::default())
}

pub fn from_json_schema_with(
    value: &serde_json::Value,
    opts: &ImportOptions,
) -> Result<Schema, ZerxError> {
    if json_depth_exceeds(value, MAX_IMPORT_DOCUMENT_DEPTH) {
        return Err(ZerxError::new(
            ErrorCode::IMPORT_UNSUPPORTED,
            format!(
                "schema document nesting exceeds the import document depth limit of {MAX_IMPORT_DOCUMENT_DEPTH}"
            ),
        ));
    }
    let native = json_document_to_zerx(value)?;
    let result = from_value_schema_legacy_with(&native, opts);
    crate::value::dispose(native);
    result
}
