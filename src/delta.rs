// ZerxError is intentionally structured for rich diagnostics; boxing it
// everywhere would worsen ergonomics for callers who always handle the Ok path.
#![allow(clippy::result_large_err)]

use crate::schema::{ParseContext, SchemaKind, MAX_PARSE_DEPTH};
use crate::value::value_depth;
use crate::{ErrorCode, Schema, ZerxError, ZerxValue};

// ---------------------------------------------------------------------------
// Open error-code catalogue (no edit to error.rs)
// ---------------------------------------------------------------------------

impl ErrorCode {
    pub const INVALID_POINTER: ErrorCode = ErrorCode::new("invalid_pointer");
    pub const INVALID_PATH: ErrorCode = ErrorCode::new("invalid_path");
    pub const INDEX_OUT_OF_RANGE: ErrorCode = ErrorCode::new("index_out_of_range");
    pub const UNION_PATH_REQUIRES_INSTANCE: ErrorCode =
        ErrorCode::new("union_path_requires_instance");
    pub const MISSING_PARENT: ErrorCode = ErrorCode::new("missing_parent");
}

// ---------------------------------------------------------------------------
// JSON Pointer parser (RFC 6901)
// ---------------------------------------------------------------------------

// Shared with value access (`ZerxValue::pointer`/`pointer_mut`) so both
// interfaces decode escapes identically.
pub(crate) fn parse_pointer(path: &str) -> Result<Vec<std::string::String>, ZerxError> {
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
        // RFC 6901 escaped = "~" ( "0" / "1" ); any other use of '~' is malformed.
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

// Accepts only RFC 6901 array indices: "0" or a non-negative decimal integer
// without a leading zero (no sign, no leading-+, no whitespace).
pub(crate) fn parse_index(seg: &str, consumed: &[std::string::String]) -> Result<usize, ZerxError> {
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

// ---------------------------------------------------------------------------
// Schema-only navigation (parse_delta)
// ---------------------------------------------------------------------------

// Unwrap Lazy layers until a non-Lazy kind is reached. A lazy that resolves
// to itself (`{"$ref":"#/$defs/S"}` with `S` = that same `$ref`) or to an
// endless chain of lazies never reaches one, so the walk is bounded by the
// same limit the parse flow uses for nested frames. A node carrying a
// builder-value defect rejects every non-null value under root validation,
// so navigation through it, or through a lazy layer resolving to it, is
// refused: the delta must never be wider than the root schema.
fn resolve_lazy(schema: Schema, consumed: &[std::string::String]) -> Result<Schema, ZerxError> {
    let mut current = schema;
    for _ in 0..=MAX_PARSE_DEPTH {
        if current.modifiers.defective {
            return Err(ZerxError::new(
                ErrorCode::PARSE_DEPTH_EXCEEDED,
                format!("schema value nesting exceeds maximum depth of {MAX_PARSE_DEPTH}"),
            )
            .at(consumed.to_vec()));
        }
        let inner_rc = match &current.kind {
            SchemaKind::Lazy(lzy) => lzy.resolve()?,
            _ => return Ok(current),
        };
        current = (*inner_rc).clone();
    }
    Err(ZerxError::new(
        ErrorCode::PARSE_DEPTH_EXCEEDED,
        format!("lazy resolution exceeded maximum depth of {MAX_PARSE_DEPTH}"),
    )
    .at(consumed.to_vec()))
}

fn navigate_schema(root: &Schema, segments: &[std::string::String]) -> Result<Schema, ZerxError> {
    let mut consumed: Vec<std::string::String> = Vec::new();
    let mut current = root.clone();

    for seg in segments {
        let resolved = resolve_lazy(current, &consumed)?;

        // Closed match — no `_` arm so a future SchemaKind variant is a compile error here.
        let next = match &resolved.kind {
            SchemaKind::Object(body) => match body.shape.iter().find(|(k, _)| k == seg) {
                // Validation drops a prestripped key before field checks, so a
                // value supplied there is never kept; accepting it would be
                // wider than the root schema.
                Some(_) if crate::types::effective_prestrip(body).contains(seg) => {
                    let mut path = consumed;
                    path.push(seg.clone());
                    return Err(ZerxError::new(
                        ErrorCode::INVALID_PATH,
                        format!("property {seg:?} is stripped before validation"),
                    )
                    .at(path));
                }
                Some((_, field)) => {
                    let field = field.clone();
                    consumed.push(seg.clone());
                    field
                }
                // Validation keeps any value at an unknown key of a
                // passthrough object, so the delta validates it as `any()`.
                None if matches!(body.mode, crate::types::ObjectMode::Passthrough) => {
                    consumed.push(seg.clone());
                    crate::any().into()
                }
                None => {
                    let mut path = consumed;
                    path.push(seg.clone());
                    return Err(ZerxError::new(
                        ErrorCode::UNKNOWN_PROPERTY,
                        format!("property {seg:?} is not defined in schema"),
                    )
                    .at(path)
                    .expected("property defined in schema")
                    .received(seg.clone()));
                }
            },
            SchemaKind::Record(vs) => {
                let item = *vs.clone();
                consumed.push(seg.clone());
                item
            }
            SchemaKind::Array(item) => {
                let _idx = parse_index(seg, &consumed)?;
                let item = *item.clone();
                consumed.push(seg.clone());
                item
            }
            SchemaKind::Tuple(items) => {
                let idx = parse_index(seg, &consumed)?;
                if idx >= items.len() {
                    let mut path = consumed;
                    path.push(seg.clone());
                    return Err(ZerxError::new(
                        ErrorCode::INDEX_OUT_OF_RANGE,
                        format!(
                            "tuple index {idx} is out of range (tuple length {})",
                            items.len()
                        ),
                    )
                    .at(path));
                }
                let field = items[idx].clone();
                consumed.push(seg.clone());
                field
            }
            SchemaKind::Union(_) | SchemaKind::OneOf(_) | SchemaKind::DiscriminatedUnion(_) => {
                let mut path = consumed;
                path.push(seg.clone());
                return Err(ZerxError::new(
                    ErrorCode::UNION_PATH_REQUIRES_INSTANCE,
                    "cannot descend into a union without an instance; use replace() instead",
                )
                .at(path));
            }
            SchemaKind::Any
            | SchemaKind::String
            | SchemaKind::Number
            | SchemaKind::Boolean
            | SchemaKind::Enum(_)
            | SchemaKind::Null
            | SchemaKind::Literal(_)
            | SchemaKind::Buffer
            | SchemaKind::Uri
            | SchemaKind::Url
            | SchemaKind::Json
            | SchemaKind::JsonSchema => {
                let mut path = consumed;
                path.push(seg.clone());
                return Err(ZerxError::new(
                    ErrorCode::INVALID_PATH,
                    "cannot descend into a leaf/scalar schema kind",
                )
                .at(path));
            }
            SchemaKind::Lazy(_) => unreachable!("Lazy is resolved before dispatch"),
        };

        current = next;
    }

    Ok(current)
}

// ---------------------------------------------------------------------------
// Instance navigation + immutable rebuild (replace)
// ---------------------------------------------------------------------------

// Closed match — no `_` arm so a future ZerxValue variant is a compile error here.
fn set_at(
    value: &ZerxValue,
    segments: &[std::string::String],
    new: &ZerxValue,
    consumed: &[std::string::String],
) -> Result<ZerxValue, ZerxError> {
    if segments.is_empty() {
        return Ok(new.clone());
    }

    let seg = &segments[0];
    let rest = &segments[1..];

    let mut path_with_seg = consumed.to_vec();
    path_with_seg.push(seg.clone());

    match value {
        ZerxValue::Object(map) => match map.get(seg) {
            None => Err(ZerxError::new(
                ErrorCode::MISSING_PARENT,
                format!("object key {seg:?} is absent from the instance"),
            )
            .at(path_with_seg)
            .expected("existing parent key")
            .received(seg.clone())),
            Some(child) => {
                let child2 = set_at(child, rest, new, &path_with_seg)?;
                let mut new_map = map.clone();
                new_map.insert(seg.clone(), child2);
                Ok(ZerxValue::Object(new_map))
            }
        },
        ZerxValue::Array(items) => {
            let idx = parse_index(seg, consumed)?;
            if idx >= items.len() {
                return Err(ZerxError::new(
                    ErrorCode::INDEX_OUT_OF_RANGE,
                    format!("array index {idx} is out of range (length {})", items.len()),
                )
                .at(path_with_seg));
            }
            let child2 = set_at(&items[idx], rest, new, &path_with_seg)?;
            let mut new_vec = items.clone();
            new_vec[idx] = child2;
            Ok(ZerxValue::Array(new_vec))
        }
        ZerxValue::Null
        | ZerxValue::Bool(_)
        | ZerxValue::I64(_)
        | ZerxValue::U64(_)
        | ZerxValue::I128(_)
        | ZerxValue::U128(_)
        | ZerxValue::F64(_)
        | ZerxValue::String(_)
        | ZerxValue::Bytes(_) => Err(ZerxError::new(
            ErrorCode::INVALID_PATH,
            "cannot descend into a non-container value",
        )
        .at(path_with_seg)),
    }
}

// ---------------------------------------------------------------------------
// Public Schema methods
// ---------------------------------------------------------------------------

impl Schema {
    /// Validate `value` against the sub-schema at the JSON Pointer `path`.
    ///
    /// An empty `path` validates against the whole schema (equivalent to
    /// `validate`). Navigation is schema-only; descending into a
    /// `union`/`oneOf`/`discriminated_union` requires an instance — use `replace`.
    pub fn parse_delta<T: serde::Serialize + ?Sized>(
        &self,
        path: &str,
        value: &T,
    ) -> Result<ZerxValue, ZerxError> {
        let segments = parse_pointer(path)?;
        let target = if segments.is_empty() {
            self.clone()
        } else {
            navigate_schema(self, &segments)?
        };
        let v = ZerxValue::from_serialize(value)?;
        target.parse_present(&v, &mut ParseContext::new())
    }

    /// Produce a new instance with the value at `path` replaced, then run full
    /// root revalidation (incl. `refine` and `default`) via `parse_present`.
    ///
    /// An empty `path` replaces the whole root. Does not mutate the supplied
    /// instance (clone-and-return). Does not insert absent object keys.
    pub fn replace<I, T>(&self, instance: &I, path: &str, value: &T) -> Result<ZerxValue, ZerxError>
    where
        I: serde::Serialize + ?Sized,
        T: serde::Serialize + ?Sized,
    {
        let segments = parse_pointer(path)?;
        let new_value = ZerxValue::from_serialize(value)?;

        if segments.is_empty() {
            return self.parse_present(&new_value, &mut ParseContext::new());
        }

        let current = ZerxValue::from_serialize(instance)?;
        let rebuilt = set_at(&current, &segments, &new_value, &[])?;
        // Instance and replacement are each within the bound, but their
        // combination can nest deeper than either.
        if value_depth(&rebuilt) > MAX_PARSE_DEPTH {
            return Err(ZerxError::new(
                ErrorCode::PARSE_DEPTH_EXCEEDED,
                format!("result value nesting exceeds maximum depth of {MAX_PARSE_DEPTH}"),
            ));
        }
        self.parse_present(&rebuilt, &mut ParseContext::new())
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        any as any_schema, array, discriminated_union, lazy, literal, number, object, record,
        string, tuple, union, Map, Modify, Schema,
    };

    fn make_obj(pairs: &[(&str, ZerxValue)]) -> ZerxValue {
        let mut map = Map::new();
        for (k, v) in pairs {
            map.insert(*k, v.clone());
        }
        ZerxValue::Object(map)
    }

    fn make_arr(items: Vec<ZerxValue>) -> ZerxValue {
        ZerxValue::Array(items)
    }

    fn deep_array(depth: usize) -> ZerxValue {
        let mut v = ZerxValue::Null;
        for _ in 0..depth {
            v = ZerxValue::Array(vec![v]);
        }
        v
    }

    // A node whose builder value was refused rejects every non-null value
    // under root validation, so the delta must not step past it.
    #[test]
    fn parse_delta_refuses_navigation_through_defective_node() {
        let defective = object([("b", string().into())]).default(deep_array(MAX_PARSE_DEPTH + 1));
        let s: Schema = object([
            ("a", defective.into()),
            ("c", object([("d", string().into())]).into()),
        ])
        .into();
        let err = s.parse_delta("/a/b", "x").unwrap_err();
        assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
        assert_eq!(err.path, vec!["a".to_string()]);
        assert!(s.parse_delta("/c/d", "x").is_ok());

        // The same through a lazy that resolves to a defective node.
        let inner = object([("b", string().into())]).default(deep_array(MAX_PARSE_DEPTH + 1));
        let inner: Schema = inner.into();
        let via_lazy: Schema = object([("a", lazy(move || inner.clone()).into())]).into();
        let err = via_lazy.parse_delta("/a/b", "x").unwrap_err();
        assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
    }

    // ==========================================================================
    // Pointer parser
    // ==========================================================================

    #[test]
    fn pointer_root() {
        assert_eq!(
            parse_pointer("").unwrap(),
            Vec::<std::string::String>::new()
        );
    }

    #[test]
    fn pointer_single_segment() {
        assert_eq!(parse_pointer("/a").unwrap(), vec!["a"]);
    }

    #[test]
    fn pointer_multi_segment() {
        assert_eq!(parse_pointer("/a/b/0").unwrap(), vec!["a", "b", "0"]);
    }

    #[test]
    fn pointer_slash_alone() {
        // "/" → single empty-string key (not root)
        assert_eq!(parse_pointer("/").unwrap(), vec![""]);
    }

    #[test]
    fn pointer_trailing_slash() {
        assert_eq!(parse_pointer("/a/").unwrap(), vec!["a", ""]);
    }

    #[test]
    fn pointer_unescape_slash() {
        assert_eq!(parse_pointer("/a~1b").unwrap(), vec!["a/b"]);
    }

    #[test]
    fn pointer_unescape_tilde() {
        assert_eq!(parse_pointer("/m~0n").unwrap(), vec!["m~n"]);
    }

    #[test]
    fn pointer_rejects_invalid_escape() {
        // RFC 6901 allows '~' only as "~0" or "~1".
        for bad in ["/a~2b", "/a~", "/~", "/a/b~x"] {
            let err = parse_pointer(bad).unwrap_err();
            assert_eq!(err.code, ErrorCode::INVALID_POINTER, "{bad}");
        }
    }

    #[test]
    fn index_rejects_leading_zero() {
        // RFC 6901 array-index: "0" or a digit sequence without a leading zero.
        assert_eq!(parse_index("0", &[]).unwrap(), 0);
        assert_eq!(parse_index("10", &[]).unwrap(), 10);
        for bad in ["01", "00", "007"] {
            let err = parse_index(bad, &[]).unwrap_err();
            assert_eq!(err.code, ErrorCode::INVALID_POINTER, "{bad}");
        }
        let schema: Schema = tuple([string().into(), number().into()]).into();
        let err = schema.parse_delta("/01", &1i32).unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_POINTER);
    }

    #[test]
    fn pointer_unescape_order() {
        // "~01": ~1 replacement finds no match (chars are ~,0,1 — not ~,1);
        // then ~0→~ gives "~1", NOT "/"  (order check per RFC 6901)
        assert_eq!(parse_pointer("/~01").unwrap(), vec!["~1"]);
    }

    #[test]
    fn pointer_no_leading_slash() {
        let err = parse_pointer("a/b").unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_POINTER);
    }

    // ==========================================================================
    // parse_delta
    // ==========================================================================

    #[test]
    fn parse_delta_object_field_ok() {
        let schema: Schema = object([("age", number().into())]).into();
        let result = schema.parse_delta("/age", &30i32);
        assert!(
            result.unwrap().is_identical(&ZerxValue::I64(30)),
            "expected identical representation"
        );
    }

    #[test]
    fn parse_delta_object_field_type_mismatch() {
        let schema: Schema = object([("age", number().into())]).into();
        let err = schema.parse_delta("/age", &"x").unwrap_err();
        assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
    }

    #[test]
    fn parse_delta_unknown_key() {
        let schema: Schema = object([("age", number().into())]).into();
        let err = schema.parse_delta("/bogus", &0i32).unwrap_err();
        assert_eq!(err.code, ErrorCode::UNKNOWN_PROPERTY);
        assert_eq!(err.path, vec!["bogus"]);
    }

    #[test]
    fn parse_delta_nested_object() {
        let schema: Schema = object([("a", object([("b", number().into())]).into())]).into();
        let result = schema.parse_delta("/a/b", &42i32);
        assert!(
            result.unwrap().is_identical(&ZerxValue::I64(42)),
            "expected identical representation"
        );
    }

    #[test]
    fn parse_delta_array_item() {
        let schema: Schema = array(number()).into();
        let result = schema.parse_delta("/0", &99i32);
        assert!(
            result.unwrap().is_identical(&ZerxValue::I64(99)),
            "expected identical representation"
        );
    }

    #[test]
    fn parse_delta_array_non_numeric_index() {
        let schema: Schema = array(number()).into();
        let err = schema.parse_delta("/x", &0i32).unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_POINTER);
    }

    #[test]
    fn parse_delta_tuple_ok() {
        let schema: Schema = tuple([string().into(), number().into()]).into();
        let result = schema.parse_delta("/1", &7i32);
        assert!(
            result.unwrap().is_identical(&ZerxValue::I64(7)),
            "expected identical representation"
        );
    }

    #[test]
    fn parse_delta_tuple_out_of_range() {
        let schema: Schema = tuple([string().into(), number().into()]).into();
        let err = schema.parse_delta("/5", &0i32).unwrap_err();
        assert_eq!(err.code, ErrorCode::INDEX_OUT_OF_RANGE);
    }

    #[test]
    fn parse_delta_record_value() {
        let schema: Schema = record(number()).into();
        let result = schema.parse_delta("/anything", &3i32);
        assert!(
            result.unwrap().is_identical(&ZerxValue::I64(3)),
            "expected identical representation"
        );
    }

    #[test]
    fn parse_delta_descend_into_scalar() {
        let schema: Schema = object([("name", string().into())]).into();
        let err = schema.parse_delta("/name/0", &"x").unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_PATH);
    }

    #[test]
    fn parse_delta_empty_pointer_root_ok() {
        let schema: Schema = string().into();
        assert!(
            schema
                .parse_delta("", &"hello")
                .unwrap()
                .is_identical(&ZerxValue::String("hello".to_string())),
            "expected identical representation"
        );
    }

    #[test]
    fn parse_delta_empty_pointer_root_fail() {
        let schema: Schema = string().into();
        let err = schema.parse_delta("", &42i32).unwrap_err();
        assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
    }

    #[test]
    fn parse_delta_union_descent_fails() {
        let schema: Schema = union([string().into(), number().into()]).into();
        let err = schema.parse_delta("/0", &"x").unwrap_err();
        assert_eq!(err.code, ErrorCode::UNION_PATH_REQUIRES_INSTANCE);
    }

    #[test]
    fn parse_delta_one_of_descent_fails() {
        let schema: Schema = crate::types::one_of([string().into(), number().into()]);
        let err = schema.parse_delta("/0", &"x").unwrap_err();
        assert_eq!(err.code, ErrorCode::UNION_PATH_REQUIRES_INSTANCE);
    }

    #[test]
    fn parse_delta_union_target_itself_ok() {
        // Pointer stops on the union node (navigates TO it, not INTO it)
        let outer: Schema =
            object([("u", union([string().into(), number().into()]).into())]).into();
        assert!(outer.parse_delta("/u", &"hello").is_ok());
        assert!(outer.parse_delta("/u", &99i32).is_ok());
    }

    #[test]
    fn parse_delta_discriminated_union_descent_fails() {
        // Two variants with different discriminator literals
        let schema: Schema = discriminated_union(
            "type",
            [
                object([("type", literal("cat").into()), ("name", string().into())]).into(),
                object([("type", literal("dog").into()), ("breed", string().into())]).into(),
            ],
        )
        .into();
        // Descending into the discriminator key fails — no single well-defined sub-schema
        let err = schema.parse_delta("/type", &"cat").unwrap_err();
        assert_eq!(err.code, ErrorCode::UNION_PATH_REQUIRES_INSTANCE);
        // Descending into another key also fails
        let err2 = schema.parse_delta("/name", &"Whiskers").unwrap_err();
        assert_eq!(err2.code, ErrorCode::UNION_PATH_REQUIRES_INSTANCE);
    }

    #[test]
    fn parse_delta_lazy_schema() {
        // Nested lazy wrapping an object — navigated to finite depth
        let schema: Schema = lazy(|| {
            object([
                ("x", number().into()),
                (
                    "child",
                    lazy(|| object([("leaf", string().into())]).into()).into(),
                ),
            ])
            .into()
        })
        .into();
        let result = schema.parse_delta("/child/leaf", &"hello");
        assert!(
            result
                .unwrap()
                .is_identical(&ZerxValue::String("hello".to_string())),
            "expected identical representation"
        );
    }

    #[test]
    fn parse_delta_self_resolving_lazy_errors_instead_of_hanging() {
        // A lazy that resolves only to a clone of itself has no structural node
        // in between; navigation must stop with an error, as validate does. It
        // is built directly because import now refuses such a non-progressing
        // reference cycle.
        let cell: std::rc::Rc<std::cell::RefCell<Option<Schema>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let captured = cell.clone();
        let schema: Schema = lazy(move || {
            captured
                .borrow()
                .clone()
                .unwrap_or_else(|| any_schema().into())
        })
        .into();
        *cell.borrow_mut() = Some(schema.clone());
        let err = schema.parse_delta("/a", &1i32).unwrap_err();
        assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
        assert_eq!(
            schema.validate(&1i32).unwrap_err().code,
            ErrorCode::PARSE_DEPTH_EXCEEDED
        );
        cell.borrow_mut().take();
    }

    #[test]
    fn parse_delta_rejects_prestripped_key() {
        // Full validation treats a prestripped key as absent, so no value
        // supplied at that key can ever survive; the delta must not accept one.
        let schema: Schema = object([("id", string().read_only().into()), ("n", string().into())])
            .strip_read_only()
            .into();
        assert!(schema
            .validate(&make_obj(&[
                ("id", ZerxValue::String("x".into())),
                ("n", ZerxValue::String("y".into())),
            ]))
            .is_err());
        let err = schema.parse_delta("/id", &"x").unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_PATH);
        assert_eq!(err.path, vec!["id"]);
        assert!(schema.parse_delta("/n", &"y").is_ok());
    }

    #[test]
    fn parse_delta_passthrough_unknown_key_is_any() {
        // Validation keeps any value at an unknown key of a passthrough
        // object; the delta agrees. Strict and strip objects keep rejecting.
        let pass: Schema = object([("a", string().into())]).passthrough().into();
        assert!(
            pass.parse_delta("/b", &1i32)
                .unwrap()
                .is_identical(&ZerxValue::I64(1)),
            "expected identical representation"
        );
        assert!(pass.parse_delta("/a", &1i32).is_err());
        // An unknown key's value is `any()`: nothing below it is navigable.
        assert_eq!(
            pass.parse_delta("/b/c", &1i32).unwrap_err().code,
            ErrorCode::INVALID_PATH
        );
        for s in [
            Schema::from(object([("a", string().into())])),
            Schema::from(object([("a", string().into())]).strip()),
        ] {
            assert_eq!(
                s.parse_delta("/b", &1i32).unwrap_err().code,
                ErrorCode::UNKNOWN_PROPERTY
            );
        }
    }

    #[test]
    fn parse_delta_any_schema() {
        // any() accepts any value; navigating INTO it is INVALID_PATH
        let schema: Schema = object([("data", any_schema().into())]).into();
        // Reaching the any node itself is fine
        assert!(schema.parse_delta("/data", &42i32).is_ok());
        // Descending into it is INVALID_PATH
        let err = schema.parse_delta("/data/key", &0i32).unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_PATH);
    }

    // ==========================================================================
    // replace
    // ==========================================================================

    #[test]
    fn replace_object_leaf() {
        let schema: Schema = object([("name", string().into()), ("age", number().into())]).into();
        let instance = make_obj(&[
            ("name", ZerxValue::String("Alice".to_string())),
            ("age", ZerxValue::I64(30)),
        ]);
        let result = schema.replace(&instance, "/age", &31i32).unwrap();
        let obj = result.as_object().unwrap();
        assert!(
            obj.get("age").unwrap().is_identical(&ZerxValue::I64(31)),
            "expected identical representation"
        );
        assert!(
            obj.get("name")
                .unwrap()
                .is_identical(&ZerxValue::String("Alice".to_string())),
            "expected identical representation"
        );
        // order preserved: name first, then age
        let keys: Vec<&str> = obj.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, vec!["name", "age"]);
    }

    #[test]
    fn replace_nested_object() {
        let schema: Schema = object([(
            "profile",
            object([("city", string().into()), ("zip", string().into())]).into(),
        )])
        .into();
        let instance = make_obj(&[(
            "profile",
            make_obj(&[
                ("city", ZerxValue::String("Paris".to_string())),
                ("zip", ZerxValue::String("75000".to_string())),
            ]),
        )]);
        let result = schema
            .replace(&instance, "/profile/city", &"Berlin")
            .unwrap();
        let city = result.get("profile").and_then(|v| v.get("city")).unwrap();
        assert!(
            city.is_identical(&ZerxValue::String("Berlin".to_string())),
            "expected identical representation"
        );
        let zip = result.get("profile").and_then(|v| v.get("zip")).unwrap();
        assert!(
            zip.is_identical(&ZerxValue::String("75000".to_string())),
            "expected identical representation"
        );
    }

    #[test]
    fn replace_array_element() {
        let schema: Schema = array(number()).into();
        let instance = make_arr(vec![
            ZerxValue::I64(1),
            ZerxValue::I64(2),
            ZerxValue::I64(3),
        ]);
        let result = schema.replace(&instance, "/1", &99i32).unwrap();
        let arr = result.as_array().unwrap();
        assert!(
            arr[0].is_identical(&ZerxValue::I64(1)),
            "expected identical representation"
        );
        assert!(
            arr[1].is_identical(&ZerxValue::I64(99)),
            "expected identical representation"
        );
        assert!(
            arr[2].is_identical(&ZerxValue::I64(3)),
            "expected identical representation"
        );
    }

    #[test]
    fn replace_duplicate_under_unique_items_is_rejected() {
        let schema: Schema = array(number()).unique_items().into();
        let instance = make_arr(vec![ZerxValue::I64(1), ZerxValue::I64(2)]);
        let err = schema.replace(&instance, "/1", &1i32).unwrap_err();
        assert_eq!(err.code, ErrorCode::ARRAY_NOT_UNIQUE);
        assert_eq!(err.path, vec!["1"]);
    }

    #[test]
    fn replace_tuple_element() {
        let schema: Schema = tuple([string().into(), number().into()]).into();
        let instance = make_arr(vec![
            ZerxValue::String("hello".to_string()),
            ZerxValue::I64(10),
        ]);
        let result = schema.replace(&instance, "/0", &"world").unwrap();
        let arr = result.as_array().unwrap();
        assert!(
            arr[0].is_identical(&ZerxValue::String("world".to_string())),
            "expected identical representation"
        );
        assert!(
            arr[1].is_identical(&ZerxValue::I64(10)),
            "expected identical representation"
        );
    }

    #[test]
    fn replace_record_value() {
        let schema: Schema = record(number()).into();
        let instance = make_obj(&[("a", ZerxValue::I64(1)), ("b", ZerxValue::I64(2))]);
        let result = schema.replace(&instance, "/a", &99i32).unwrap();
        assert!(
            result.get("a").unwrap().is_identical(&ZerxValue::I64(99)),
            "expected identical representation"
        );
        assert!(
            result.get("b").unwrap().is_identical(&ZerxValue::I64(2)),
            "expected identical representation"
        );
    }

    #[test]
    fn replace_instance_immutable() {
        let schema: Schema = object([("x", number().into())]).into();
        let instance = make_obj(&[("x", ZerxValue::I64(1))]);
        let _result = schema.replace(&instance, "/x", &2i32).unwrap();
        // Original instance is unchanged — reuse it for a second replace
        let result2 = schema.replace(&instance, "/x", &3i32).unwrap();
        assert!(
            result2.get("x").unwrap().is_identical(&ZerxValue::I64(3)),
            "expected identical representation"
        );
        assert!(
            instance.get("x").unwrap().is_identical(&ZerxValue::I64(1)),
            "expected identical representation"
        );
    }

    #[test]
    fn replace_missing_parent_intermediate() {
        let schema: Schema = object([("a", object([("b", number().into())]).into())]).into();
        // "a" is present but has no "b"
        let instance = make_obj(&[("a", make_obj(&[]))]);
        let err = schema.replace(&instance, "/a/b", &42i32).unwrap_err();
        assert_eq!(err.code, ErrorCode::MISSING_PARENT);
    }

    #[test]
    fn replace_missing_parent_final_key() {
        let schema: Schema = object([("c", number().optional().into())]).into();
        // Instance has no "c" even though the schema declares it optional
        let instance = make_obj(&[]);
        let err = schema.replace(&instance, "/c", &10i32).unwrap_err();
        assert_eq!(err.code, ErrorCode::MISSING_PARENT);
        // No silent insertion
        assert!(instance.get("c").is_none());
    }

    #[test]
    fn replace_index_out_of_range() {
        let schema: Schema = array(number()).into();
        let instance = make_arr(vec![ZerxValue::I64(1), ZerxValue::I64(2)]);
        let err = schema.replace(&instance, "/5", &0i32).unwrap_err();
        assert_eq!(err.code, ErrorCode::INDEX_OUT_OF_RANGE);
    }

    #[test]
    fn replace_invalid_pointer_non_numeric_index() {
        let schema: Schema = array(number()).into();
        let instance = make_arr(vec![ZerxValue::I64(1)]);
        let err = schema.replace(&instance, "/abc", &0i32).unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_POINTER);
    }

    #[test]
    fn replace_invalid_path_scalar() {
        let schema: Schema = object([("x", number().into())]).into();
        let instance = make_obj(&[("x", ZerxValue::I64(1))]);
        let err = schema.replace(&instance, "/x/0", &0i32).unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_PATH);
    }

    #[test]
    fn replace_empty_pointer_root_ok() {
        let schema: Schema = number().into();
        let instance = ZerxValue::I64(1);
        let result = schema.replace(&instance, "", &42i32).unwrap();
        assert!(
            result.is_identical(&ZerxValue::I64(42)),
            "expected identical representation"
        );
    }

    #[test]
    fn replace_empty_pointer_root_type_mismatch() {
        let schema: Schema = number().into();
        let instance = ZerxValue::I64(1);
        let err = schema.replace(&instance, "", &"not_a_number").unwrap_err();
        assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
    }

    #[test]
    fn replace_refine_cross_field() {
        // priority < 9 unless role == "system"
        let schema: Schema = object([("priority", number().into()), ("role", string().into())])
            .refine(
                |v| {
                    let Some(obj) = v.as_object() else {
                        return true;
                    };
                    let priority = obj.get("priority").and_then(|v| v.as_i64()).unwrap_or(0);
                    let role = obj.get("role").and_then(|v| v.as_str()).unwrap_or("");
                    priority < 9 || role == "system"
                },
                "priority must be < 9 unless role is system",
            )
            .into();

        let instance = make_obj(&[
            ("priority", ZerxValue::I64(5)),
            ("role", ZerxValue::String("user".to_string())),
        ]);

        // Compliant: priority stays < 9
        let ok = schema.replace(&instance, "/priority", &7i32).unwrap();
        assert!(
            ok.get("priority").unwrap().is_identical(&ZerxValue::I64(7)),
            "expected identical representation"
        );

        // Violating: priority → 10, role == "user" → refine fails
        let err = schema.replace(&instance, "/priority", &10i32).unwrap_err();
        assert_eq!(err.code, ErrorCode::REFINEMENT_FAILED);

        // Compliant via role == "system"
        let instance2 = make_obj(&[
            ("priority", ZerxValue::I64(10)),
            ("role", ZerxValue::String("system".to_string())),
        ]);
        assert!(schema.replace(&instance2, "/priority", &10i32).is_ok());
    }

    #[test]
    fn replace_default_applied_after_replace() {
        // count has a default of 0; missing from instance → applied during revalidation
        let schema: Schema = object([
            ("name", string().into()),
            ("count", number().default(ZerxValue::I64(0)).into()),
        ])
        .into();

        let instance = make_obj(&[("name", ZerxValue::String("Alice".to_string()))]);
        let result = schema.replace(&instance, "/name", &"Bob").unwrap();
        assert!(
            result
                .get("name")
                .unwrap()
                .is_identical(&ZerxValue::String("Bob".to_string())),
            "expected identical representation"
        );
        // Default for count is applied by full root revalidation
        assert!(
            result
                .get("count")
                .unwrap()
                .is_identical(&ZerxValue::I64(0)),
            "expected identical representation"
        );
    }

    #[test]
    fn replace_strict_mode_enforced_after_replace() {
        // Outer object (strict by default) with a nested strict profile object
        let schema: Schema = object([
            ("name", string().into()),
            ("profile", object([("city", string().into())]).into()),
        ])
        .into();

        let instance = make_obj(&[
            ("name", ZerxValue::String("Alice".to_string())),
            (
                "profile",
                make_obj(&[("city", ZerxValue::String("Paris".to_string()))]),
            ),
        ]);

        // Replace profile with extra unknown key → strict rejects it
        let extra_profile = make_obj(&[
            ("city", ZerxValue::String("Berlin".to_string())),
            ("extra", ZerxValue::String("oops".to_string())),
        ]);
        let err = schema
            .replace(&instance, "/profile", &extra_profile)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::UNKNOWN_PROPERTY);
        assert_eq!(err.path, vec!["profile", "extra"]);

        // Compliant replacement (no extra key) succeeds
        let good_profile = make_obj(&[("city", ZerxValue::String("Berlin".to_string()))]);
        let ok = schema
            .replace(&instance, "/profile", &good_profile)
            .unwrap();
        assert!(
            ok.get("profile")
                .and_then(|p| p.get("city"))
                .unwrap()
                .is_identical(&ZerxValue::String("Berlin".to_string())),
            "expected identical representation"
        );

        // Replacing a scalar leaf with a value of the wrong type → TYPE_MISMATCH at the leaf path
        let err2 = schema
            .replace(&instance, "/profile/city", &42i32)
            .unwrap_err();
        assert_eq!(err2.code, ErrorCode::TYPE_MISMATCH);
        assert_eq!(err2.path, vec!["profile", "city"]);
    }

    // ------------------------------------------------------------------
    // Result nesting bound
    // ------------------------------------------------------------------

    fn on_2mb_thread<F: FnOnce() + Send + 'static>(f: F) {
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(f)
            .expect("spawn deep-test thread")
            .join()
            .expect("deep-test thread panicked");
    }

    fn deep_json_arrays(depth: usize) -> serde_json::Value {
        let mut v = serde_json::json!(0);
        for _ in 0..depth {
            v = serde_json::Value::Array(vec![v]);
        }
        v
    }

    #[test]
    fn delta_deep_inputs_refused() {
        on_2mb_thread(|| {
            let schema: Schema = any_schema().into();
            let deep = deep_json_arrays(100_000);
            assert_eq!(
                schema.parse_delta("", &deep).unwrap_err().code,
                ErrorCode::PARSE_DEPTH_EXCEEDED
            );
            assert_eq!(
                schema.replace(&deep, "/0", &1i64).unwrap_err().code,
                ErrorCode::PARSE_DEPTH_EXCEEDED
            );
            std::mem::forget(deep);
        });
    }

    #[test]
    fn replace_combined_result_bound() {
        let schema: Schema = any_schema().into();

        let instance = deep_json_arrays(80);
        let pointer = "/0".repeat(80);
        let value = deep_json_arrays(40);
        let err = schema.replace(&instance, &pointer, &value).unwrap_err();
        assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);

        // 40 + 40 containers stays within the limit.
        let instance = deep_json_arrays(40);
        let pointer = "/0".repeat(40);
        let value = deep_json_arrays(40);
        let out = schema.replace(&instance, &pointer, &value).unwrap();
        assert!(out.as_array().is_some());
    }
}
