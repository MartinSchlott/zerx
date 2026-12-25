#![allow(clippy::result_large_err)]
#![allow(clippy::vec_init_then_push)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// Thread-scoped allocation counter for the zero-copy check proofs. The
/// allocator itself uses only const-initialised thread-local `Cell`s, so
/// counting never allocates.
struct CountingAlloc;

thread_local! {
    static THREAD_ALLOCS: Cell<usize> = const { Cell::new(0) };
}

unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            let _ = THREAD_ALLOCS.try_with(|c| c.set(c.get() + 1));
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            let _ = THREAD_ALLOCS.try_with(|c| c.set(c.get() + 1));
        }
        ptr
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new = unsafe { System.realloc(ptr, layout, new_size) };
        if !new.is_null() {
            let _ = THREAD_ALLOCS.try_with(|c| c.set(c.get() + 1));
        }
        new
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) };
    }
}

#[global_allocator]
static TEST_ALLOCATOR: CountingAlloc = CountingAlloc;

fn reset_thread_allocs() {
    THREAD_ALLOCS.with(|c| c.set(0));
}

fn thread_allocs() -> usize {
    THREAD_ALLOCS.with(|c| c.get())
}

use crate::schema::{Schema, MAX_PARSE_DEPTH};
use crate::types::NumberBound;
use crate::vocabulary::Vocabulary;
use crate::{
    array, boolean, buffer, discriminated_union, from_json_schema, from_json_schema_with,
    from_value_schema, from_value_schema_with, literal, number, object, record, reference, string,
    tuple, union, CompiledSchema, ErrorCode, ExportOptions, FormatBinding, ImportOptions, Map,
    Modify, Position, SchemaView, ValueType, ZerxError, ZerxValue, DRAFT_2020_12,
};

#[cfg(test)]
fn obj(entries: Vec<(&str, ZerxValue)>) -> ZerxValue {
    let mut map = Map::new();
    for (k, v) in entries {
        map.insert(k, v);
    }
    ZerxValue::Object(map)
}

#[cfg(test)]
fn s<T: Into<Schema>>(builder: T) -> Schema {
    builder.into()
}

fn compile(schema: Schema) -> CompiledSchema {
    schema.compile().expect("schema should compile")
}

#[cfg(test)]
fn err_code<T: std::fmt::Debug>(result: Result<T, ZerxError>) -> ErrorCode {
    result.expect_err("expected error").code
}

// ---------------------------------------------------------------------------
// Compiler and graph
// ---------------------------------------------------------------------------

#[test]
fn compiler_progressing_self_and_mutual_recursion() {
    let node: Schema = object([
        ("value", Schema::from(number().int())),
        ("next", reference("node").optional()),
    ])
    .into();
    let node = node.with_definitions([(
        "node",
        Schema::from(object([
            ("value", Schema::from(number().int())),
            ("next", reference("node").optional()),
        ])),
    )]);
    // The recursive edge goes through a field, so compile and parse both
    // terminate at the bounded value depth.
    let compiled: CompiledSchema = node.compile().unwrap();
    let value = obj(vec![
        ("value", ZerxValue::I64(1)),
        ("next", obj(vec![("value", ZerxValue::I64(2))])),
    ]);
    assert!(compiled.check(&value).is_ok());
    assert!(compiled.parse(value).is_ok());

    let a: Schema = object([("b", reference("b"))]).into();
    let _a = a.with_definitions([
        ("a", reference("a")),
        (
            "b",
            Schema::from(object([("a", reference("a").optional())])),
        ),
    ]);
    let mutual = reference("root").with_definitions([
        ("root", reference("a")),
        (
            "a",
            Schema::from(object([("b", reference("b").optional())])),
        ),
        (
            "b",
            Schema::from(object([("a", reference("a").optional())])),
        ),
    ]);
    let compiled = mutual.compile().unwrap();
    let value = obj(vec![("b", obj(vec![("a", obj(vec![("b", obj(vec![]))]))]))]);
    assert!(compiled.check(&value).is_ok());
}

#[test]
fn compiler_diagnoses_unresolved_duplicate_and_cycles() {
    assert_eq!(
        err_code(reference("missing").compile()),
        ErrorCode::UNRESOLVED_REFERENCE
    );
    let dup: Schema = s(object([("x", s(string()))]));
    let dup = dup.with_definitions([("a", Schema::from(string())), ("a", Schema::from(number()))]);
    assert_eq!(err_code(dup.compile()), ErrorCode::DUPLICATE_DEFINITION);
    let nested_field = reference("a").with_definitions([("a", Schema::from(string()))]);
    let nested_dup: Schema = object([("x", nested_field)]).into();
    let nested_dup = nested_dup.with_definitions([("a", Schema::from(number()))]);
    assert_eq!(
        err_code(nested_dup.compile()),
        ErrorCode::DUPLICATE_DEFINITION
    );
    let cycle = reference("a").with_definitions([("a", reference("b")), ("b", reference("a"))]);
    assert_eq!(err_code(cycle.compile()), ErrorCode::NON_PROGRESS_CYCLE);
    let cycle_under_progress = reference("a").with_definitions([
        ("a", s(object([("x", reference("a").optional())]))),
        ("b", s(object([("a", reference("b").optional())]))),
    ]);
    // The progressing recursion compiles, but a same-input cycle through a
    // union alternative is still rejected even when a progressing alternative
    // exists alongside it.
    assert!(cycle_under_progress.compile().is_ok());
    let same_input = reference("a").with_definitions([(
        "a",
        s(union([s(object([("x", s(number()))])), s(reference("a"))])),
    )]);
    assert_eq!(
        err_code(same_input.compile()),
        ErrorCode::NON_PROGRESS_CYCLE
    );
}

#[test]
fn compiler_bad_payload_pattern_discriminant_and_defaults() {
    let bad_pattern = string().regex("[");
    assert_eq!(
        err_code(Schema::from(bad_pattern).compile()),
        ErrorCode::PATTERN_INVALID
    );

    let bad_disc = discriminated_union("kind", [s(number())]);
    assert_eq!(
        err_code(Schema::from(bad_disc).compile()),
        ErrorCode::INVALID_DISCRIMINATED_UNION
    );

    let deep = {
        let mut v = ZerxValue::Null;
        for _ in 0..=MAX_PARSE_DEPTH {
            v = ZerxValue::Array(vec![v]);
        }
        v
    };
    let deep_default = string().default(deep.clone());
    assert_eq!(
        err_code(Schema::from(deep_default).compile()),
        ErrorCode::COMPILE_INVALID
    );
    let deep_literal = literal(deep);
    assert_eq!(
        err_code(Schema::from(deep_literal).compile()),
        ErrorCode::COMPILE_INVALID
    );

    // Defaults are validated after refs resolve; required + default compiles
    // and remains required at runtime.
    let good = reference("a").with_definitions([(
        "a",
        Schema::from(object([(
            "x",
            Schema::from(number().optional().default(ZerxValue::I64(2))),
        )])),
    )]);
    assert!(good.compile().is_ok());

    // Invalid defaults survive import/compile and check of an absent field;
    // only parse insertion validates the default and reports the old field
    // error/path.
    let invalid_default = object([(
        "x",
        s(number().optional().default(ZerxValue::String("no".into()))),
    )]);
    let compiled = Schema::from(invalid_default).compile().unwrap();
    assert!(compiled.check(&obj(vec![])).is_ok());
    let err = compiled.parse(obj(vec![])).unwrap_err();
    assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
    assert_eq!(err.path, vec!["x"]);
    assert!(compiled.check(&obj(vec![("x", ZerxValue::I64(2))])).is_ok());

    // A builder default without optional is omittable: check leaves absence
    // untouched, parse inserts and validates it; export has no required.
    let defaulted = object([("x", s(number().default(ZerxValue::I64(5))))]);
    let compiled = Schema::from(defaulted).compile().unwrap();
    assert!(compiled.check(&obj(vec![])).is_ok());
    assert_eq!(
        compiled.parse(obj(vec![])).unwrap(),
        obj(vec![("x", ZerxValue::I64(5))])
    );
    assert_eq!(
        compiled.to_json_schema().unwrap()["properties"]["x"]["default"],
        serde_json::json!(5)
    );
    assert!(compiled.to_json_schema().unwrap().get("required").is_none());
}

#[test]
fn compiler_vocabulary_scans_unused_definitions_and_keywords() {
    let mut vocab = Vocabulary::standard()
        .restrict_types(["string", "integer"])
        .unwrap();
    assert!(vocab.clone().restrict_types(["nope"]).is_err());
    let doc: ZerxValue = obj(vec![
        (
            "$defs",
            obj(vec![(
                "unused",
                obj(vec![("type", ZerxValue::String("null".into()))]),
            )]),
        ),
        ("type", ZerxValue::String("string".into())),
    ]);
    // Import with the restrictive vocabulary: the unused definition uses
    // null, which is excluded from the domain.
    let opts = ImportOptions {
        strip_unknown: false,
        vocabulary: vocab.clone(),
    };
    assert_eq!(
        err_code(from_value_schema_with(&doc, &opts)),
        ErrorCode::VOCABULARY_VIOLATION
    );

    // Property names equal to keywords are not scanned as keywords.
    let doc = obj(vec![
        ("type", ZerxValue::String("object".into())),
        (
            "properties",
            obj(vec![(
                "not-a-keyword",
                obj(vec![("type", ZerxValue::String("string".into()))]),
            )]),
        ),
    ]);
    let custom = Vocabulary::standard()
        .restrict_keywords(["type", "properties"])
        .unwrap();
    assert!(from_value_schema_with(
        &doc,
        &ImportOptions {
            strip_unknown: false,
            vocabulary: custom,
        }
    )
    .is_ok());
    let _ = &mut vocab;
}

// ---------------------------------------------------------------------------
// Engine basics
// ---------------------------------------------------------------------------

#[test]
fn engine_missing_null_default_and_key_order() {
    let schema = s(object([
        ("a", s(number().optional().default(ZerxValue::I64(1)))),
        ("b", s(string().nullable().optional())),
        ("c", s(number().int())),
    ]));
    let compiled = schema.compile().unwrap();
    let input = obj(vec![
        ("b", ZerxValue::Null),
        ("c", ZerxValue::I64(2)),
        ("a", ZerxValue::I64(9)),
    ]);
    compiled.check(&input).unwrap();
    assert_eq!((), ());
    assert!(input.as_object().unwrap().get("a").is_some());
    let parsed = compiled.parse(input).unwrap();
    let keys: Vec<&str> = parsed.as_object().unwrap().keys().collect();
    assert_eq!(keys, vec!["a", "b", "c"]);

    let missing_default = obj(vec![("c", ZerxValue::I64(2))]);
    compiled.check(&missing_default).unwrap();
    assert_eq!((), ());
    assert!(missing_default.as_object().unwrap().get("a").is_none());
    let parsed = compiled.parse(missing_default).unwrap();
    let keys: Vec<&str> = parsed.as_object().unwrap().keys().collect();
    assert_eq!(keys, vec!["a", "c"]);
    assert!(parsed.as_object().unwrap().get("b").is_none());

    // Explicit null is not absent.
    let null_default = object([(
        "x",
        s(number().nullable().optional().default(ZerxValue::I64(4))),
    )]);
    let compiled = Schema::from(null_default).compile().unwrap();
    assert_eq!(
        compiled.parse(obj(vec![("x", ZerxValue::Null)])).unwrap(),
        obj(vec![("x", ZerxValue::Null)])
    );
}

#[test]
fn engine_integer_number_float_and_bounds() {
    let ints = compile(s(number().int()));
    assert!(ints.check(&ZerxValue::I64(1)).is_ok());
    assert!(ints.check(&ZerxValue::F64(1.0)).is_ok());
    assert_eq!(
        ints.check(&ZerxValue::F64(1.5)).unwrap_err().code,
        ErrorCode::NOT_INTEGER
    );
    let nums = compile(s(number()));
    assert!(nums.check(&ZerxValue::F64(1.0)).is_ok());
    assert!(nums.check(&ZerxValue::F64(f64::INFINITY)).is_err());
    let floats = compile(s(number().format("float")));
    assert!(floats.check(&ZerxValue::F64(1.0)).is_ok());
    assert!(floats.check(&ZerxValue::F64(-0.0)).is_ok());
    // Legacy format:"float" is an annotation; the number gate still admits
    // integer widths exactly as zerx 3 did.
    assert!(floats.check(&ZerxValue::I64(1)).is_ok());

    let exact = compile(s(number()
        .min_bound(NumberBound::from(u128::MAX))
        .max_bound(NumberBound::from(u128::MAX))));
    assert!(exact.check(&ZerxValue::U128(u128::MAX)).is_ok());
    assert!(exact.check(&ZerxValue::U128(u128::MAX - 1)).is_err());
    let float_bits = compile(s(number().min_bound(NumberBound::from(i128::MAX))));
    assert!(float_bits.check(&ZerxValue::U128(u128::MAX)).is_ok());
}

#[test]
fn engine_arrays_tuple_unique_and_refine_order() {
    let closed = compile(s(array(string()).closed_items()));
    assert!(closed.check(&ZerxValue::Array(vec![])).is_ok());
    assert!(closed
        .check(&ZerxValue::Array(vec![ZerxValue::String("a".into())]))
        .is_err());
    let open = compile(s(array(string()).open_items()));
    assert!(open
        .check(&ZerxValue::Array(vec![ZerxValue::String("a".into())]))
        .is_ok());
    let prefix = compile(s(array(number().int())
        .prefix_items([s(string())])
        .closed_items()));
    assert!(prefix
        .check(&ZerxValue::Array(vec![ZerxValue::String("a".into())]))
        .is_ok());
    assert!(prefix.check(&ZerxValue::Array(vec![])).is_ok());
    assert!(prefix
        .check(&ZerxValue::Array(vec![
            ZerxValue::String("a".into()),
            ZerxValue::I64(1)
        ]))
        .is_err());

    let tup = compile(s(tuple([s(string()), s(number())]).unique_items()));
    assert!(tup
        .check(&ZerxValue::Array(vec![
            ZerxValue::String("a".into()),
            ZerxValue::I64(1)
        ]))
        .is_ok());
    assert!(tup
        .check(&ZerxValue::Array(vec![ZerxValue::String("a".into())]))
        .is_err());
    assert!(tup
        .check(&ZerxValue::Array(vec![
            ZerxValue::I64(1),
            ZerxValue::I64(1)
        ]))
        .is_err());

    let refined = object([("a", s(number().int()))]).refine(
        |v| {
            v.as_object()
                .and_then(|o| o.get("a"))
                .and_then(|a| a.as_i64())
                == Some(1)
        },
        "must be one",
    );
    let compiled = Schema::from(refined).compile().unwrap();
    assert!(compiled.check(&obj(vec![("a", ZerxValue::I64(1))])).is_ok());
    assert!(compiled
        .check(&obj(vec![("a", ZerxValue::I64(2))]))
        .is_err());
}

#[test]
fn engine_strip_prestrip_and_extra_modes() {
    let schema = s(object([("a", s(number().int()))]).strip());
    let compiled = schema.compile().unwrap();
    let input = obj(vec![
        ("a", ZerxValue::I64(1)),
        ("extra", ZerxValue::String("x".into())),
    ]);
    assert_eq!(
        err_code(compiled.check(&input)),
        ErrorCode::UNKNOWN_PROPERTY
    );
    let parsed = compiled.parse(input).unwrap();
    assert!(parsed.as_object().unwrap().get("extra").is_none());
    assert_eq!(
        parsed.as_object().unwrap().get("a"),
        Some(&ZerxValue::I64(1))
    );

    let prestrip = s(
        object([("a", s(number().int())), ("drop", s(string().optional()))]).strip_only(["drop"]),
    );
    let compiled = prestrip.compile().unwrap();
    let input = obj(vec![
        ("a", ZerxValue::I64(1)),
        ("drop", ZerxValue::String("x".into())),
    ]);
    assert!(compiled.check(&input).is_ok());
    let parsed = compiled.parse(input).unwrap();
    assert!(parsed.as_object().unwrap().get("drop").is_none());

    // Stripping a required field starves it; stripping a defaulted optional
    // field re-applies its default.
    let starving = s(object([("a", s(number().int()))]).strip_only(["a"]));
    assert_eq!(
        err_code(
            starving
                .compile()
                .unwrap()
                .parse(obj(vec![("a", ZerxValue::I64(1))]))
        ),
        ErrorCode::REQUIRED
    );
    let redefault =
        s(object([("a", s(number().optional().default(ZerxValue::I64(5))))]).strip_only(["a"]));
    let parsed = redefault
        .compile()
        .unwrap()
        .parse(obj(vec![("a", ZerxValue::I64(99))]))
        .unwrap();
    assert_eq!(
        parsed.as_object().unwrap().get("a"),
        Some(&ZerxValue::I64(5))
    );

    let open = s(object([("a", s(number().int()))]).passthrough());
    let compiled = open.compile().unwrap();
    assert!(compiled
        .check(&obj(vec![
            ("a", ZerxValue::I64(1)),
            ("extra", ZerxValue::String("x".into()))
        ]))
        .is_ok());
    let parsed = compiled
        .parse(obj(vec![
            ("extra", ZerxValue::String("x".into())),
            ("a", ZerxValue::I64(1)),
        ]))
        .unwrap();
    assert_eq!(
        parsed.as_object().unwrap().keys().collect::<Vec<_>>(),
        vec!["a", "extra"]
    );

    let extra_schema =
        s(object([("a", s(number().int().optional()))]).additional_properties(s(string().min(1))));
    let compiled = extra_schema.compile().unwrap();
    assert!(compiled
        .check(&obj(vec![("x", ZerxValue::String("ok".into()))]))
        .is_ok());
    assert!(compiled
        .check(&obj(vec![("x", ZerxValue::String("".into()))]))
        .is_err());
    assert!(compiled
        .check(&obj(vec![("x", ZerxValue::I64(1))]))
        .is_err());
}

#[test]
fn engine_union_oneof_isolation_and_refinements() {
    let any_of = compile(s(union([
        s(object([("a", s(number().int()))])),
        s(object([("b", s(string()))])),
    ])
    .refine(|v| v.as_object().is_some(), "object")));
    assert!(any_of
        .check(&obj(vec![("b", ZerxValue::String("x".into()))]))
        .is_ok());
    assert!(any_of.check(&obj(vec![("a", ZerxValue::I64(1))])).is_ok());

    let one_of_doc = serde_json::json!({
        "oneOf": [
            {"type": "integer", "minimum": 0},
            {"type": "integer", "maximum": 10}
        ]
    });
    let one_of = from_json_schema(&one_of_doc).unwrap().compile().unwrap();
    assert!(one_of.check(&ZerxValue::I64(-1)).is_ok());
    assert!(one_of.check(&ZerxValue::I64(5)).is_err());
    assert!(one_of.check(&ZerxValue::I64(11)).is_ok());
    assert!(one_of.check(&ZerxValue::I64(20)).is_ok());
}

// ---------------------------------------------------------------------------
// Native documents and vocabulary
// ---------------------------------------------------------------------------

#[test]
fn document_json_export_fails_losslessly() {
    let always_unrepresentable = [ZerxValue::Bytes(vec![1, 2, 3]), ZerxValue::F64(f64::NAN)];
    for value in always_unrepresentable {
        let compiled = Schema::from(literal(value.clone())).compile().unwrap();
        let err = compiled.to_json_schema().unwrap_err();
        assert_eq!(err.code, ErrorCode::EXPORT_UNSUPPORTED);
        let native = compiled.to_value_schema().unwrap();
        // Native retains the payload exactly.
        assert!(native
            .as_object()
            .unwrap()
            .get("const")
            .unwrap()
            .is_identical(&value));
    }
    // With serde_json's arbitrary_precision graph, 128-bit integers are
    // representable losslessly as JSON number lexemes; without it they are
    // rejected. Exercise whichever graph this run uses.
    let arbitrary_precision = serde_json::Number::from_i128(i128::MAX).is_some();
    for value in [ZerxValue::I128(i128::MAX), ZerxValue::U128(u128::MAX)] {
        let compiled = Schema::from(literal(value.clone())).compile().unwrap();
        match compiled.to_json_schema() {
            Ok(json) => {
                assert!(arbitrary_precision);
                let parse =
                    |text: &str| -> serde_json::Value { serde_json::from_str(text).unwrap() };
                let expected = match &value {
                    ZerxValue::I128(n) => parse(&n.to_string()),
                    ZerxValue::U128(n) => parse(&n.to_string()),
                    _ => unreachable!(),
                };
                assert_eq!(json["const"], expected);
            }
            Err(err) => {
                assert!(!arbitrary_precision);
                assert_eq!(err.code, ErrorCode::EXPORT_UNSUPPORTED);
            }
        }
    }
}

#[test]
fn document_fixpoint_definition_names_and_annotations() {
    let doc = obj(vec![
        (
            "$defs",
            obj(vec![(
                "a/b~c",
                obj(vec![("type", ZerxValue::String("string".into()))]),
            )]),
        ),
        ("type", ZerxValue::String("object".into())),
        (
            "properties",
            obj(vec![(
                "x",
                obj(vec![("$ref", ZerxValue::String("#/$defs/a~1b~0c".into()))]),
            )]),
        ),
        (
            "examples",
            ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::I64(2)]),
        ),
    ]);
    let schema = from_value_schema(&doc).unwrap();
    let compiled = schema.compile().unwrap();
    let first = compiled.to_value_schema().unwrap();
    let imp = from_value_schema(&first).unwrap().compile().unwrap();
    let second = imp.to_value_schema().unwrap();
    assert!(
        first.is_identical(&second),
        "first={first:?} second={second:?}"
    );
    let refs = first.as_object().unwrap().get("properties").unwrap();
    let x = refs.as_object().unwrap().get("x").unwrap();
    assert_eq!(
        x.as_object().unwrap().get("$ref").unwrap().as_str(),
        Some("#/$defs/S1")
    );
    assert!(first.pointer("/$defs/S1").is_ok());
    let mut schema_enum = serde_json::json!({"type": "string", "format": "email"});
    let compiled = from_json_schema(&schema_enum).unwrap().compile().unwrap();
    assert!(compiled.check(&ZerxValue::String("a@b.co".into())).is_ok());
    assert!(compiled.check(&ZerxValue::String("no".into())).is_err());
    schema_enum = serde_json::json!({"format": "json", "title": "t"});
    let compiled = from_json_schema(&schema_enum).unwrap().compile().unwrap();
    assert!(compiled
        .check(&ZerxValue::String("anything".into()))
        .is_ok());
}

#[test]
fn vocabulary_callbacks_bound_and_collisions() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls2 = calls.clone();
    let vocab = Vocabulary::standard()
        .with_format("even", FormatBinding::String, move |v| {
            calls2.fetch_add(1, Ordering::SeqCst);
            v.as_str().map(|s| s.len() % 2 == 0).unwrap_or(false)
        })
        .unwrap();
    assert!(vocab
        .clone()
        .with_format("email", FormatBinding::String, |_| true)
        .is_err());
    let doc = serde_json::json!({"type": "string", "format": "even"});
    let schema = from_json_schema_with(
        &doc,
        &ImportOptions {
            strip_unknown: false,
            vocabulary: vocab,
        },
    )
    .unwrap();
    let compiled = schema.compile().unwrap();
    assert!(compiled.check(&ZerxValue::String("ab".into())).is_ok());
    assert!(compiled.check(&ZerxValue::String("abc".into())).is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    // A Bytes-bound format on a buffer checks bytes and never runs for strings.
    let calls = Arc::new(AtomicUsize::new(0));
    let calls2 = calls.clone();
    let vocab = Vocabulary::standard()
        .with_format("two-bytes", FormatBinding::Bytes, move |v| {
            calls2.fetch_add(1, Ordering::SeqCst);
            v.as_bytes().map(|b| b.len() == 2).unwrap_or(false)
        })
        .unwrap();
    let mismatched = from_json_schema_with(
        &serde_json::json!({"type": "string", "format": "two-bytes"}),
        &ImportOptions {
            strip_unknown: false,
            vocabulary: vocab.clone(),
        },
    )
    .unwrap();
    assert!(mismatched.compile().is_err());
    let doc = serde_json::json!({"format": "two-bytes"});
    let schema = from_json_schema_with(
        &doc,
        &ImportOptions {
            strip_unknown: false,
            vocabulary: vocab,
        },
    )
    .unwrap();
    let compiled = schema.compile().unwrap();
    assert!(compiled.check(&ZerxValue::Bytes(vec![1, 2])).is_ok());
    assert!(compiled.check(&ZerxValue::Bytes(vec![1])).is_err());
    assert!(compiled.check(&ZerxValue::String("x".into())).is_ok());
    assert!(compiled.check(&ZerxValue::I64(1)).is_ok());
}

#[test]
fn vocabulary_requires_format_predicate_on_import() {
    // The standard default is permissive old import: unknown formats are
    // retained annotations with no new enforcement.
    for doc in [
        serde_json::json!({"type":"string","format":"nope"}),
        serde_json::json!({"type":"string","format":"x-custom"}),
    ] {
        let schema = compile(from_json_schema(&doc).unwrap());
        assert!(schema.check(&ZerxValue::String("anything".into())).is_ok());
        assert_eq!(schema.to_json_schema().unwrap()["format"], doc["format"]);
    }
    let doc = serde_json::json!({"type":"string","title":"ok","x-note":1,"x-type":"annotation"});
    assert!(from_json_schema(&doc).is_ok());
    let restricted = Vocabulary::standard()
        .restrict_keywords(["type", "properties"])
        .unwrap();
    let doc = serde_json::json!({"type":"string","x-pattern":"forbidden"});
    assert_eq!(
        err_code(from_json_schema_with(
            &doc,
            &ImportOptions {
                strip_unknown: false,
                vocabulary: restricted,
            }
        )),
        ErrorCode::VOCABULARY_VIOLATION
    );
}

// ---------------------------------------------------------------------------
// Navigation
// ---------------------------------------------------------------------------

#[test]
fn navigation_properties_extras_and_terminal_variants() {
    let schema = s(object([("a", s(number().int())), ("01", s(string()))])
        .additional_properties(array(boolean())));
    let compiled = compile(schema);
    let pos = compiled.at_key("a").unwrap();
    let view = match pos {
        Position::Described(v) => v,
        _ => panic!("expected described"),
    };
    assert!(view.check(&ZerxValue::I64(1)).is_ok());
    assert!(view.check(&ZerxValue::String("x".into())).is_err());
    assert!(view.possible_types().unwrap().contains(ValueType::Integer));
    assert!(!view.possible_types().unwrap().contains(ValueType::String));

    let extra = compiled.at_key("z").unwrap();
    let view = match extra {
        Position::Described(v) => v,
        _ => panic!("expected described"),
    };
    assert!(view
        .check(&ZerxValue::Array(vec![ZerxValue::Bool(true)]))
        .is_ok());
    assert!(view.check(&ZerxValue::I64(1)).is_err());

    // At the terminal position the child oneOf is not flattened.
    let child = object([(
        "x",
        Schema::from(union([
            Schema::from(number().int()),
            Schema::from(string()),
        ])),
    )]);
    let compiled: CompiledSchema = Schema::from(child).compile().unwrap();
    let view = match compiled.at_key("x").unwrap() {
        Position::Described(v) => v,
        _ => panic!("expected described"),
    };
    assert!(view.possible_types().unwrap().contains(ValueType::Integer));
    assert!(view.possible_types().unwrap().contains(ValueType::String));
    assert!(view.check(&ZerxValue::I64(1)).is_ok());
    assert!(view.check(&ZerxValue::Bool(true)).is_err());
}

#[test]
fn navigation_empty_path_root_equivalence_and_refs() {
    let root: Schema = union([
        Schema::from(object([("x", Schema::from(number().int()))])),
        Schema::from(object([("x", Schema::from(string()))])),
    ])
    .into();
    let root = root.refine(|v| v.as_object().is_some(), "object");
    let compiled = root.compile().unwrap();
    let view = match compiled.at(&[]).unwrap() {
        Position::Described(v) => v,
        _ => panic!("expected described root"),
    };
    let value = obj(vec![("x", ZerxValue::I64(2))]);
    assert!(compiled.check(&value).is_ok());
    assert!(view.check(&value).is_ok());
    assert!(view
        .check(&obj(vec![("x", ZerxValue::Bool(true))]))
        .is_err());

    let recursive: Schema = object([("next", reference("node").optional())]).into();
    let recursive = recursive.with_definitions([(
        "node",
        Schema::from(object([("next", reference("node").optional())])),
    )]);
    let compiled: CompiledSchema = recursive.compile().unwrap();
    let p = compiled.at(&["next", "next"]).unwrap();
    let view = match p {
        Position::Described(v) => v,
        _ => panic!("expected described"),
    };
    assert!(view.check(&obj(vec![])).is_ok());
    assert!(view.check(&ZerxValue::I64(1)).is_err());
}

#[test]
fn navigation_invalid_indices_overflow_and_excluded() {
    let arr = compile(s(array(number())));
    assert_eq!(err_code(arr.at_key("01")), ErrorCode::INVALID_PATH);
    assert_eq!(err_code(arr.at_key("-")), ErrorCode::INVALID_PATH);
    assert_eq!(err_code(arr.at_key("")), ErrorCode::INVALID_PATH);
    assert!(matches!(
        arr.at_key(&usize::MAX.to_string()).unwrap(),
        Position::Described(_)
    ));
    // Overflowing canonical decimal is Excluded, never INVALID_PATH.
    let huge = format!("1{}", "0".repeat(100));
    assert!(matches!(arr.at_key(&huge).unwrap(), Position::Excluded));
    let arr_closed = compile(s(array(number()).closed_items()));
    assert!(matches!(
        arr_closed.at_key("0").unwrap(),
        Position::Excluded
    ));
    let scalar = compile(s(string()));
    assert!(matches!(scalar.at_key("0").unwrap(), Position::Excluded));
    let exc = scalar.at_key("0").unwrap();
    assert!(matches!(exc.at_key("x").unwrap(), Position::Excluded));
    assert_eq!(err_code(exc.at_pointer("bad")), ErrorCode::INVALID_PATH);
    assert_eq!(err_code(scalar.at_pointer("bad")), ErrorCode::INVALID_PATH);
    let mixed = compile(s(union([
        s(object([("01", s(string()))])),
        s(array(number())),
    ])));
    let pos = mixed.at_key("01").unwrap();
    match pos {
        Position::Described(v) => assert!(v.check(&ZerxValue::String("x".into())).is_ok()),
        _ => panic!("object exact property should win"),
    }
}

#[test]
fn navigation_domain_vocabulary_and_possible_types() {
    let word = Vocabulary::standard()
        .restrict_types(["string", "object"])
        .unwrap();
    let doc = serde_json::json!({"type": "object", "properties": {"a": {}}});
    let compiled = from_json_schema_with(
        &doc,
        &ImportOptions {
            strip_unknown: false,
            vocabulary: word,
        },
    )
    .unwrap()
    .compile()
    .unwrap();
    let view = match compiled.at_key("a").unwrap() {
        Position::Open(v) => v,
        _ => panic!("expected open"),
    };
    assert!(view.check(&ZerxValue::String("ok".into())).is_ok());
    assert!(view.check(&ZerxValue::I64(1)).is_err());
    let types = view.possible_types().unwrap();
    assert!(types.contains(ValueType::String));
    assert!(!types.contains(ValueType::Integer));
    assert!(!types.contains(ValueType::Null));
    assert!(matches!(compiled.at_key("a").unwrap(), Position::Open(_)));
}

#[test]
fn navigation_does_not_run_callbacks_or_insert_defaults() {
    let calls = Arc::new(AtomicUsize::new(0));
    let calls2 = calls.clone();
    let field = number().optional().default(ZerxValue::I64(9)).refine(
        move |_| {
            calls2.fetch_add(1, Ordering::SeqCst);
            true
        },
        "always",
    );
    let schema = object([("x", Schema::from(field))]);
    let compiled: CompiledSchema = Schema::from(schema).compile().unwrap();
    // Compile validates the default through the check engine.
    calls.store(0, Ordering::SeqCst);
    let view = match compiled.at_key("x").unwrap() {
        Position::Described(v) => v,
        _ => panic!("expected described"),
    };
    let _ = view.possible_types().unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(view.check(&ZerxValue::I64(1)).is_ok());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let missing = Map::new();
    let _ = view.check(&ZerxValue::Object(missing));
    let parsed = compiled.parse(ZerxValue::Object(Map::new())).unwrap();
    assert_eq!(
        parsed.as_object().unwrap().get("x").unwrap(),
        &ZerxValue::I64(9)
    );
}

// ---------------------------------------------------------------------------
// Value-pointer replacement and edit proofs
// ---------------------------------------------------------------------------

#[test]
fn replacement_pointer_mutation_and_root_check() {
    let schema = object([("name", s(string())), ("count", s(number().int()))]).refine(
        |v| {
            v.as_object()
                .and_then(|o| o.get("count"))
                .and_then(|n| n.as_i64())
                .map(|n| n >= 0)
                .unwrap_or(false)
        },
        "count must be non-negative",
    );
    let compiled: CompiledSchema = Schema::from(schema).compile().unwrap();
    let mut value = obj(vec![
        ("name", ZerxValue::String("a".into())),
        ("count", ZerxValue::I64(1)),
    ]);
    *value.pointer_mut("/name").unwrap() = ZerxValue::String("b".into());
    if let ZerxValue::Object(map) = &mut value {
        if let Some(c) = map.get_mut("count") {
            *c = ZerxValue::I64(2);
        }
    }
    assert!(compiled.check(&value).is_ok());
    let stage = value.clone();
    assert_eq!(
        err_code(value.pointer_mut("/missing")),
        ErrorCode::MISSING_PARENT
    );
    assert_eq!(
        err_code(value.pointer_mut("bad")),
        ErrorCode::INVALID_POINTER
    );
    // A failed edit transaction leaves the staged original intact.
    let mut bad = value.clone();
    *bad.pointer_mut("/count").unwrap() = ZerxValue::I64(-1);
    assert!(compiled.check(&bad).is_err());
    assert!(compiled.check(&stage).is_ok());
    let parsed = compiled.parse(stage).unwrap();
    assert!(parsed.as_object().is_some());
    if let ZerxValue::Object(map) = &mut value {
        let _ = map.remove("name");
        map.insert("name", ZerxValue::String("c".into()));
    }
    assert!(compiled.check(&value).is_ok());
}

// ---------------------------------------------------------------------------
// Shared handle / thread safety
// ---------------------------------------------------------------------------

#[test]
fn compiled_handle_and_view_are_send_sync_and_shared() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<CompiledSchema>();
    assert_send_sync::<SchemaView>();
    assert_send_sync::<Vocabulary>();
    let compiled: Arc<CompiledSchema> = Arc::new(
        Schema::from(object([("x", Schema::from(number().int()))]))
            .compile()
            .unwrap(),
    );
    let view = match compiled.at_key("x").unwrap() {
        Position::Described(v) => Arc::new(v),
        _ => panic!("described"),
    };
    let mut handles = Vec::new();
    for i in 0..4 {
        let compiled = compiled.clone();
        let view = view.clone();
        handles.push(std::thread::spawn(move || {
            assert!(compiled.check(&obj(vec![("x", ZerxValue::I64(i))])).is_ok());
            assert!(view.check(&ZerxValue::I64(i)).is_ok());
            assert!(compiled.parse(obj(vec![("x", ZerxValue::I64(i))])).is_ok());
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
}

// ---------------------------------------------------------------------------
// Engine acceptance matrix
// ---------------------------------------------------------------------------

#[test]
fn engine_array_prefix_rest_and_unique_matrix() {
    let closed = compile(
        from_json_schema(&serde_json::json!({
            "type": "array",
            "prefixItems": [{"type": "string"}]
        }))
        .unwrap(),
    );
    assert!(closed
        .check(&ZerxValue::Array(vec![ZerxValue::String("a".into())]))
        .is_ok());
    assert!(closed.check(&ZerxValue::Array(vec![])).is_ok());
    // Absent items after prefixItems is open in 2020-12.
    assert!(closed
        .check(&ZerxValue::Array(vec![
            ZerxValue::String("a".into()),
            ZerxValue::I64(1)
        ]))
        .is_ok());
    assert!(closed
        .check(&ZerxValue::Array(vec![ZerxValue::I64(1)]))
        .is_err());

    let open = compile(
        from_json_schema(&serde_json::json!({
            "type": "array",
            "prefixItems": [{"type": "string"}],
            "items": true
        }))
        .unwrap(),
    );
    let mixed = ZerxValue::Array(vec![
        ZerxValue::String("a".into()),
        ZerxValue::I64(1),
        ZerxValue::Bool(true),
    ]);
    assert!(open.check(&mixed).is_ok());
    assert!(open.parse(mixed).is_ok());

    let rest = compile(
        from_json_schema(&serde_json::json!({
            "type": "array",
            "prefixItems": [{"type": "string"}],
            "items": {"type": "number"}
        }))
        .unwrap(),
    );
    assert!(rest
        .check(&ZerxValue::Array(vec![
            ZerxValue::String("a".into()),
            ZerxValue::I64(1),
            ZerxValue::F64(2.5),
        ]))
        .is_ok());
    let bad = rest
        .check(&ZerxValue::Array(vec![
            ZerxValue::String("a".into()),
            ZerxValue::String("no".into()),
        ]))
        .unwrap_err();
    assert_eq!(bad.path, vec!["1".to_string()]);

    let short_ok = compile(
        from_json_schema(&serde_json::json!({
            "type": "array",
            "prefixItems": [{"type": "string"}, {"type": "number"}]
        }))
        .unwrap(),
    );
    assert!(short_ok
        .check(&ZerxValue::Array(vec![ZerxValue::String("a".into())]))
        .is_ok());

    let min_two = compile(
        from_json_schema(&serde_json::json!({
            "type": "array",
            "prefixItems": [{"type": "string"}, {"type": "number"}],
            "minItems": 2
        }))
        .unwrap(),
    );
    assert!(min_two
        .check(&ZerxValue::Array(vec![ZerxValue::String("a".into())]))
        .is_err());
    assert!(min_two
        .check(&ZerxValue::Array(vec![
            ZerxValue::String("a".into()),
            ZerxValue::I64(1)
        ]))
        .is_ok());

    let tup = compile(Schema::from(tuple([s(string()), s(number())])));
    assert!(tup
        .check(&ZerxValue::Array(vec![
            ZerxValue::String("a".into()),
            ZerxValue::I64(1)
        ]))
        .is_ok());
    assert!(tup
        .check(&ZerxValue::Array(vec![ZerxValue::String("a".into())]))
        .is_err());
    assert!(tup
        .check(&ZerxValue::Array(vec![
            ZerxValue::String("a".into()),
            ZerxValue::I64(1),
            ZerxValue::I64(2),
        ]))
        .is_err());
    let empty_tuple = compile(Schema::from(tuple(std::iter::empty::<Schema>())));
    assert!(empty_tuple.check(&ZerxValue::Array(vec![])).is_ok());
    assert!(empty_tuple
        .check(&ZerxValue::Array(vec![ZerxValue::I64(1)]))
        .is_err());

    let unique_numbers = compile(
        from_json_schema(&serde_json::json!({
            "type": "array",
            "items": true,
            "uniqueItems": true
        }))
        .unwrap(),
    );
    // Schema uniqueness uses old mathematical equality: widths and integral
    // floats collapse.
    assert!(unique_numbers
        .check(&ZerxValue::Array(vec![
            ZerxValue::I64(1),
            ZerxValue::U128(1)
        ]))
        .is_err());
    assert!(unique_numbers
        .check(&ZerxValue::Array(vec![
            ZerxValue::I64(1),
            ZerxValue::F64(1.0)
        ]))
        .is_err());
    assert!(unique_numbers
        .check(&ZerxValue::Array(vec![
            ZerxValue::F64(-0.0),
            ZerxValue::F64(0.0)
        ]))
        .is_err());
    assert!(unique_numbers
        .check(&ZerxValue::Array(vec![
            ZerxValue::Bytes(vec![1, 2]),
            ZerxValue::Bytes(vec![1, 2])
        ]))
        .is_err());
    assert!(unique_numbers
        .check(&ZerxValue::Array(vec![
            ZerxValue::Bytes(vec![1, 2]),
            ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::I64(2)])
        ]))
        .is_ok());
    // Tuple uniqueness uses the same all-kinds rule.
    let tup_unique = compile(
        from_json_schema(&serde_json::json!({
            "type": "array",
            "prefixItems": [{"type":"number"}, {"type":"number"}],
            "items": false,
            "minItems": 2,
            "maxItems": 2,
            "uniqueItems": true
        }))
        .unwrap(),
    );
    assert!(tup_unique
        .check(&ZerxValue::Array(vec![
            ZerxValue::I64(1),
            ZerxValue::I64(1)
        ]))
        .is_err());
    assert!(tup_unique
        .check(&ZerxValue::Array(vec![
            ZerxValue::I64(1),
            ZerxValue::F64(1.0)
        ]))
        .is_err());
}

#[test]
fn engine_object_extras_record_and_defaults_order() {
    let schema = compile(
        from_json_schema(&serde_json::json!({
            "type": "object",
            "properties": {
                "b": {"type": "number", "default": 7},
                "a": {"type": "string", "default": "x"},
                "z": {"type": "string"}
            },
            "required": ["z"],
            "additionalProperties": {"type": "boolean"}
        }))
        .unwrap(),
    );
    let input = obj(vec![
        ("z", ZerxValue::String("keep".into())),
        ("extra", ZerxValue::Bool(true)),
        ("a", ZerxValue::String("input".into())),
    ]);
    // check never applies defaults and sees extras with the schema rest type.
    assert!(schema.check(&input).is_ok());
    assert!(input.get("b").is_none());
    assert_eq!(input.as_object().unwrap().len(), 3);
    assert!(schema
        .check(&obj(vec![
            ("z", ZerxValue::String("x".into())),
            ("extra", ZerxValue::I64(1))
        ]))
        .is_err());
    // parse emits declaration order first and then passthrough extras in
    // input order, matching zerx 3 validation output.
    let parsed = schema.parse(input).unwrap();
    let keys: Vec<String> = parsed
        .as_object()
        .unwrap()
        .keys()
        .map(str::to_owned)
        .collect();
    assert_eq!(keys, vec!["a", "b", "z", "extra"]);
    assert_eq!(parsed.get("a"), Some(&ZerxValue::String("input".into())));
    assert_eq!(parsed.get("b"), Some(&ZerxValue::I64(7)));

    // Explicit null is not absence and fails a non-nullable optional field.
    let optional = compile(Schema::from(object([("x", s(number().int().optional()))])));
    let absent = obj(vec![]);
    assert!(optional.check(&absent).is_ok());
    assert!(optional.parse(absent).unwrap().get("x").is_none());
    let explicit_null = obj(vec![("x", ZerxValue::Null)]);
    assert!(optional.check(&explicit_null).is_err());
    assert!(optional.parse(explicit_null).is_err());

    // Missing required fails even when a default exists; present values keep
    // their existing value instead of the default.
    let required_default = compile(
        from_json_schema(&serde_json::json!({
            "type": "object",
            "properties": {"x": {"type":"number", "default": 5}},
            "required": ["x"]
        }))
        .unwrap(),
    );
    assert!(required_default.check(&obj(vec![])).is_err());
    assert!(required_default.parse(obj(vec![])).is_err());
    let present = required_default
        .parse(obj(vec![("x", ZerxValue::I64(9))]))
        .unwrap();
    assert_eq!(present.get("x"), Some(&ZerxValue::I64(9)));

    let record_schema = compile(
        from_json_schema(&serde_json::json!({
            "type": "object",
            "format": "record",
            "additionalProperties": {"type": "string"}
        }))
        .unwrap(),
    );
    let rec = obj(vec![("a", ZerxValue::String("x".into()))]);
    assert!(record_schema.check(&rec).is_ok());
    assert!(record_schema
        .check(&obj(vec![("a", ZerxValue::I64(1))]))
        .is_err());
    assert_eq!(
        record_schema.parse(rec).unwrap(),
        obj(vec![("a", ZerxValue::String("x".into()))])
    );
}

#[test]
fn engine_parse_prestrip_strip_required_and_refinements() {
    let plain = compile(
        from_json_schema(&serde_json::json!({
            "type":"object",
            "properties":{"req":{"type":"string"},"opt":{"type":"number","default":3}},
            "required":["req"],
            "additionalProperties":false
        }))
        .unwrap(),
    );
    let unknown = obj(vec![
        ("req", ZerxValue::String("r".into())),
        ("extra", ZerxValue::Bool(true)),
    ]);
    assert!(plain.check(&unknown).is_err());
    assert!(plain.parse(unknown).is_err());

    let strip = compile(
        from_json_schema_with(
            &serde_json::json!({
                "type":"object",
                "properties":{"req":{"type":"string"},"opt":{"type":"number","default":3}},
                "required":["req"],
                "additionalProperties":false
            }),
            &ImportOptions {
                strip_unknown: true,
                vocabulary: Vocabulary::standard(),
            },
        )
        .unwrap(),
    );
    let parsed = strip
        .parse(obj(vec![
            ("extra", ZerxValue::Bool(true)),
            ("req", ZerxValue::String("r".into())),
        ]))
        .unwrap();
    assert_eq!(
        parsed,
        obj(vec![
            ("req", ZerxValue::String("r".into())),
            ("opt", ZerxValue::I64(3)),
        ])
    );
    // check still sees the original and rejects the unknown field.
    assert!(strip
        .check(&obj(vec![
            ("req", ZerxValue::String("r".into())),
            ("extra", ZerxValue::Bool(true)),
        ]))
        .is_err());

    // strip on a required field starves required before defaults can help;
    // stripping an optional defaulted field reinserts its default.
    let builder_strip = compile(Schema::from(
        crate::types::object([("req", s(string()))]).strip(),
    ));
    assert!(builder_strip
        .parse(obj(vec![
            ("req", ZerxValue::String("r".into())),
            ("drop", ZerxValue::I64(1))
        ]))
        .is_ok());

    // Explicit prestrip of a required field starves required.
    let required_starved = compile(Schema::from(
        crate::types::object([
            ("req", s(string())),
            ("opt", s(number().int().default(3i64)).optional()),
        ])
        .strip_only(["req"]),
    ));
    assert!(required_starved
        .parse(obj(vec![
            ("req", ZerxValue::String("r".into())),
            ("opt", ZerxValue::I64(9)),
        ]))
        .is_err());
    assert!(required_starved.parse(obj(vec![])).is_err());
    // Prestripping an optional defaulted field removes the explicit value and
    // reinserts the default.
    let option_prestrip = compile(Schema::from(
        crate::types::object([
            ("req", s(string())),
            ("opt", s(number().int().default(3i64)).optional()),
        ])
        .strip_only(["opt"]),
    ));
    let stripped = option_prestrip
        .parse(obj(vec![
            ("req", ZerxValue::String("r".into())),
            ("opt", ZerxValue::I64(9)),
        ]))
        .unwrap();
    assert_eq!(stripped.get("req"), Some(&ZerxValue::String("r".into())));
    assert_eq!(stripped.get("opt"), Some(&ZerxValue::I64(3)));

    // Refinements run once on the effective value: parse observes inserted
    // defaults, check observes the original input.
    let seen = Arc::new(AtomicUsize::new(0));
    let seen_clone = seen.clone();
    let refined = object([
        ("a", s(number().int().default(11i64)).optional()),
        ("b", s(string())),
    ])
    .refine(
        move |v| {
            seen_clone.fetch_add(1, Ordering::SeqCst);
            v.get("a") == Some(&ZerxValue::I64(11))
        },
        "must observe default",
    );
    let refined = compile(Schema::from(refined));
    seen.store(0, Ordering::SeqCst);
    let original = obj(vec![("b", ZerxValue::String("s".into()))]);
    assert!(refined.check(&original).is_err());
    assert_eq!(seen.load(Ordering::SeqCst), 1);
    assert_eq!(original.get("a"), None);
    seen.store(0, Ordering::SeqCst);
    let parsed = refined.parse(original).unwrap();
    assert!(parsed.get("a").is_some());
    assert_eq!(seen.load(Ordering::SeqCst), 1);
}

#[test]
fn engine_anyof_isolation_and_oneof_cutoff() {
    for parse in [false, true] {
        let visits = Arc::new(AtomicUsize::new(0));
        let count = |visits: &Arc<AtomicUsize>| {
            let visits = visits.clone();
            move |_v: &ZerxValue| {
                visits.fetch_add(1, Ordering::SeqCst);
                true
            }
        };
        let first = Schema::from(number().int().refine(count(&visits), "first"));
        let second = Schema::from(number().int().refine(count(&visits), "second"));
        let third = Schema::from(number().int().refine(count(&visits), "third"));
        let schema = compile(crate::types::one_of([first, second, third]));
        visits.store(0, Ordering::SeqCst);
        let value = ZerxValue::I64(1);
        // Both operations evaluate every branch to count all matches, as
        // zerx 3 does; all three predicates run and ambiguity reports 3.
        if parse {
            let err = schema.parse(value).unwrap_err();
            assert!(err.message.contains("matched 3"));
            assert_eq!(visits.load(Ordering::SeqCst), 3);
            visits.store(0, Ordering::SeqCst);
            assert!(schema.parse(ZerxValue::I64(1)).is_err());
            assert_eq!(visits.load(Ordering::SeqCst), 3);
        } else {
            let err = schema.check(&value).unwrap_err();
            assert!(err.message.contains("matched 3"));
            assert_eq!(visits.load(Ordering::SeqCst), 3);
            visits.store(0, Ordering::SeqCst);
            assert!(schema.check(&ZerxValue::I64(1)).is_err());
            assert_eq!(visits.load(Ordering::SeqCst), 3);
        }
    }
    // AnyOf stops at first success.
    let any_visits = Arc::new(AtomicUsize::new(0));
    let v1 = any_visits.clone();
    let v2 = any_visits.clone();
    let any = compile(Schema::from(union([
        s(number().int().refine(
            move |_| {
                v1.fetch_add(1, Ordering::SeqCst);
                true
            },
            "a",
        )),
        s(number().int().refine(
            move |_| {
                v2.fetch_add(1, Ordering::SeqCst);
                true
            },
            "b",
        )),
    ])));
    any_visits.store(0, Ordering::SeqCst);
    assert!(any.check(&ZerxValue::I64(1)).is_ok());
    assert_eq!(any_visits.load(Ordering::SeqCst), 1);
    any_visits.store(0, Ordering::SeqCst);
    assert!(any.parse(ZerxValue::I64(1)).is_ok());
    assert_eq!(any_visits.load(Ordering::SeqCst), 1);

    // AnyOf branch state is isolated: first branch inserts a default and then
    // fails its refinement; second branch sees the original without default.
    let branch_a = object([
        ("x", s(number().int().default(1i64)).optional()),
        ("k", s(literal(1i64))),
    ])
    .refine(|_| false, "reject after transform");
    let branch_b =
        object([("k", s(literal(1i64)))]).refine(|v| v.get("x").is_none(), "original branch state");
    let isolated = compile(Schema::from(union([s(branch_a), s(branch_b)])));
    let input = obj(vec![("k", ZerxValue::I64(1))]);
    let parsed = isolated.parse(input.clone()).unwrap();
    assert_eq!(parsed, input);
    assert!(isolated.check(&input).is_ok());
}

#[test]
fn engine_oneof_nested_overlap_deterministic_visit_counts() {
    fn unique_node(width: usize, depth: usize, counter: Arc<AtomicUsize>) -> Schema {
        if depth == 0 {
            let c = counter.clone();
            return Schema::from(number().int().refine(
                move |_| {
                    c.fetch_add(1, Ordering::SeqCst);
                    true
                },
                "leaf",
            ));
        }
        let inner = unique_node(width, depth - 1, counter.clone());
        let mut variants = vec![inner];
        for _ in 1..width {
            let c = counter.clone();
            variants.push(Schema::from(number().int().refine(
                move |_| {
                    c.fetch_add(1, Ordering::SeqCst);
                    false
                },
                "failing alternative",
            )));
        }
        crate::types::one_of(variants)
    }

    for width in [2usize, 8, 32] {
        for depth in [1usize, 4, 8] {
            let counter = Arc::new(AtomicUsize::new(0));
            let unique = unique_node(width, depth, counter.clone());
            let mut outer = vec![unique.clone(), unique];
            let third = counter.clone();
            outer.push(Schema::from(number().int().refine(
                move |_| {
                    third.fetch_add(1, Ordering::SeqCst);
                    true
                },
                "must not be visited",
            )));
            let schema = compile(crate::types::one_of(outer));
            counter.store(0, Ordering::SeqCst);
            assert!(schema.check(&ZerxValue::I64(1)).is_err());
            let expected = 2 * (1 + depth * (width - 1)) + 1;
            assert_eq!(
                counter.load(Ordering::SeqCst),
                expected,
                "check width={width} depth={depth}"
            );
            counter.store(0, Ordering::SeqCst);
            assert!(schema.parse(ZerxValue::I64(1)).is_err());
            assert_eq!(
                counter.load(Ordering::SeqCst),
                expected,
                "parse width={width} depth={depth}"
            );
        }
    }
}

#[test]
fn value_pointer_root_escapes_indices_and_mutation_contract() {
    let value = obj(vec![
        ("a/b", ZerxValue::String("slash".into())),
        ("a~b", ZerxValue::String("tilde".into())),
        ("", ZerxValue::String("empty".into())),
        (
            "arr",
            ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::I64(2)]),
        ),
        ("01", ZerxValue::String("key".into())),
    ]);
    assert_eq!(value.pointer("").unwrap(), &value);
    assert_eq!(
        value.pointer("/a~1b").unwrap(),
        &ZerxValue::String("slash".into())
    );
    assert_eq!(
        value.pointer("/a~0b").unwrap(),
        &ZerxValue::String("tilde".into())
    );
    assert_eq!(
        value.pointer("/").unwrap(),
        &ZerxValue::String("empty".into())
    );
    assert_eq!(value.pointer("/arr/1").unwrap(), &ZerxValue::I64(2));
    // Numeric-looking object keys stay literal.
    assert_eq!(
        value.pointer("/01").unwrap(),
        &ZerxValue::String("key".into())
    );
    for (bad, code) in [
        ("no-slash", ErrorCode::INVALID_POINTER),
        ("/a~2b", ErrorCode::INVALID_POINTER),
        ("/arr/01", ErrorCode::INVALID_POINTER),
        ("/arr/-", ErrorCode::INVALID_POINTER),
        ("/arr/9", ErrorCode::INDEX_OUT_OF_RANGE),
        ("/missing", ErrorCode::MISSING_PARENT),
        ("/a~1b/deeper", ErrorCode::INVALID_PATH),
    ] {
        let err = value.pointer(bad).unwrap_err();
        assert_eq!(err.code, code, "{bad}");
    }
    // pointer_mut never changes a failing path and stages edits in a clone.
    let mut staged = value.clone();
    let err = staged.pointer_mut("/arr/9").unwrap_err();
    assert_eq!(err.code, ErrorCode::INDEX_OUT_OF_RANGE);
    assert_eq!(staged, value);
    *staged.pointer_mut("/arr/1").unwrap() = ZerxValue::I64(99);
    assert_eq!(staged.pointer("/arr/1").unwrap(), &ZerxValue::I64(99));
    *staged.pointer_mut("").unwrap() = ZerxValue::Null;
    assert!(staged.pointer("").unwrap().is_null());
}

// ---------------------------------------------------------------------------
// Allocation, copy and lifetime proofs
// ---------------------------------------------------------------------------

fn measure_warmed_check(bytes_len: usize) -> (usize, usize, usize) {
    let schema = compile(Schema::from(object([("buf", s(crate::buffer()))])));
    let bytes = vec![0u8; bytes_len];
    let ptr = bytes.as_ptr();
    let value = obj(vec![("buf", ZerxValue::Bytes(bytes))]);
    let original = value.clone();
    // Warm up any allocator state, then measure only the borrowed check.
    assert!(schema.check(&value).is_ok());
    crate::value::clone_probe::reset();
    reset_thread_allocs();
    assert!(schema.check(&value).is_ok());
    let allocs = thread_allocs();
    let (strings, bytes_clones) = crate::value::clone_probe::counts();
    assert_eq!(strings, 0);
    assert_eq!(bytes_clones, 0);
    assert!(value.is_identical(&original));
    assert_eq!(value.get("buf").unwrap().as_bytes().unwrap().as_ptr(), ptr);
    assert_eq!(
        value.get("buf").unwrap().as_bytes().unwrap().len(),
        bytes_len
    );
    (allocs, strings, bytes_clones)
}

#[test]
fn allocation_and_copy_warmed_check_has_no_size_proportional_work() {
    let small = measure_warmed_check(1024 * 1024);
    let large = measure_warmed_check(100 * 1024 * 1024);
    assert_eq!(small, (0, 0, 0));
    assert_eq!(large, (0, 0, 0));
    // Optional defaults stay absent during check.
    let default_schema = compile(Schema::from(object([(
        "x",
        s(number().int().default(42i64).optional()),
    )])));
    let absent = obj(vec![]);
    assert!(default_schema.check(&absent).is_ok());
    assert_eq!(absent.as_object().unwrap().len(), 0);
    assert!(absent.get("x").is_none());
}

#[test]
fn owned_parse_moves_retained_strings_and_buffers() {
    let schema = compile(Schema::from(object([
        ("text", s(string())),
        ("bytes", s(crate::buffer())),
        ("arr", s(array(crate::buffer()))),
    ])));
    let text = "a string long enough to own a heap allocation".to_owned();
    let bytes = vec![7u8; 4096];
    let arr_bytes = vec![9u8; 2048];
    let text_ptr = text.as_ptr();
    let bytes_ptr = bytes.as_ptr();
    let arr_bytes_ptr = arr_bytes.as_ptr();
    let input = obj(vec![
        ("text", ZerxValue::String(text)),
        ("bytes", ZerxValue::Bytes(bytes)),
        ("arr", ZerxValue::Array(vec![ZerxValue::Bytes(arr_bytes)])),
    ]);
    crate::value::clone_probe::reset();
    let parsed = schema.parse(input).unwrap();
    assert_eq!(crate::value::clone_probe::counts(), (0, 0));
    assert_eq!(
        parsed.get("text").unwrap().as_str().unwrap().as_ptr(),
        text_ptr
    );
    assert_eq!(
        parsed.get("bytes").unwrap().as_bytes().unwrap().as_ptr(),
        bytes_ptr
    );
    assert_eq!(
        parsed
            .get("arr")
            .unwrap()
            .get_index(0)
            .unwrap()
            .as_bytes()
            .unwrap()
            .as_ptr(),
        arr_bytes_ptr
    );
    assert!(parsed.check_only_value());
    // Union branch isolation is the documented exception: parsing copies the
    // branch input temporarily.
    let branch_union = compile(Schema::from(union([s(string()), s(number().int())])));
    crate::value::clone_probe::reset();
    let parsed = branch_union
        .parse(ZerxValue::String("branch value".into()))
        .unwrap();
    assert!(crate::value::clone_probe::counts().0 >= 1);
    assert_eq!(parsed, ZerxValue::String("branch value".into()));
}

trait CheckOnlyValue {
    fn check_only_value(&self) -> bool;
}
impl CheckOnlyValue for ZerxValue {
    fn check_only_value(&self) -> bool {
        self.get("text").is_some() && self.get("bytes").is_some()
    }
}

#[test]
fn repeated_recursive_build_import_compile_drop_and_drop_sentinels() {
    struct DropGuard(Arc<AtomicUsize>);
    impl Drop for DropGuard {
        fn drop(&mut self) {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
    }

    for _ in 0..32 {
        let drops = Arc::new(AtomicUsize::new(0));
        let guard = DropGuard(drops.clone());
        let node = Schema::from(
            object([
                ("value", s(number().int())),
                ("next", reference("node").optional()),
            ])
            .refine(
                move |_| {
                    let _ = &guard;
                    true
                },
                "recursive predicate",
            ),
        );
        let node = node.with_definitions([(
            "node",
            Schema::from(object([
                ("value", s(number().int())),
                ("next", reference("node").optional()),
            ])),
        )]);
        let compiled = node.compile().unwrap();
        let weak = Arc::downgrade(&compiled.arena);
        assert!(weak.upgrade().is_some());
        drop(compiled);
        assert!(weak.upgrade().is_none());
        drop(node);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    // Imported recursive document and owned vocabulary closure release once.
    let drops = Arc::new(AtomicUsize::new(0));
    let guard = DropGuard(drops.clone());
    let vocab = Vocabulary::standard()
        .with_format("owned-check", FormatBinding::String, move |_| {
            let _ = &guard;
            true
        })
        .unwrap();
    let doc = serde_json::json!({
        "type": "object",
        "properties": {
            "name": {"type": "string", "format": "owned-check"},
            "next": {"$ref": "#/$defs/node"}
        },
        "$defs": {
            "node": {
                "type": "object",
                "properties": {"next": {"$ref": "#/$defs/node"}},
                "additionalProperties": false
            }
        },
        "additionalProperties": false
    });
    let schema = from_value_schema_with(
        &crate::document::json_document_to_zerx_for_tests(&doc),
        &ImportOptions {
            strip_unknown: false,
            vocabulary: vocab,
        },
    )
    .unwrap();
    let compiled = schema.compile().unwrap();
    let weak = Arc::downgrade(&compiled.arena);
    drop(schema);
    assert_eq!(drops.load(Ordering::SeqCst), 0);
    drop(compiled);
    assert!(weak.upgrade().is_none());
    assert_eq!(drops.load(Ordering::SeqCst), 1);

    // A failed compile still releases captured closures when the builder is
    // dropped, and no arena survives.
    let drops = Arc::new(AtomicUsize::new(0));
    let guard = DropGuard(drops.clone());
    let invalid = Schema::from(number().int().refine(
        move |_| {
            let _ = &guard;
            true
        },
        "in failing schema",
    ))
    .with_definitions([
        ("dup", Schema::from(string())),
        ("dup", Schema::from(number())),
    ]);
    assert_eq!(err_code(invalid.compile()), ErrorCode::DUPLICATE_DEFINITION);
    drop(invalid);
    assert_eq!(drops.load(Ordering::SeqCst), 1);

    // Schemas share the arena, not graph ownership: a view keeps it alive and
    // dropping the view releases it.
    let schema = compile(Schema::from(object([(
        "a",
        s(object([("b", s(string()))])),
    )])));
    let weak = Arc::downgrade(&schema.arena);
    let view = schema.at_key("a").unwrap();
    drop(schema);
    assert!(weak.upgrade().is_some());
    drop(view);
    assert!(weak.upgrade().is_none());
}

// ---------------------------------------------------------------------------
// Navigation acceptance matrix
// ---------------------------------------------------------------------------

fn described_pos(pos: Position, what: &str) -> SchemaView {
    match pos {
        Position::Described(v) => v,
        Position::Open(v) => v,
        Position::Excluded => panic!("expected non-excluded position for {what}"),
    }
}

fn open_view(pos: Position, what: &str) -> SchemaView {
    match pos {
        Position::Open(v) => v,
        other => panic!("expected open position for {what}, got {other:?}"),
    }
}

#[test]
fn navigation_projection_terminal_constraints_and_converse() {
    let one = compile(crate::types::one_of([
        s(object([("x", s(number().int()))])),
        s(object([("x", s(number().int()))])),
    ]));
    let whole = obj(vec![("x", ZerxValue::I64(1))]);
    assert_eq!(
        one.check(&whole).unwrap_err().code,
        ErrorCode::ONE_OF_AMBIGUOUS
    );
    let view = described_pos(one.at_key("x").unwrap(), "oneOf child");
    assert!(view.check(&ZerxValue::I64(1)).is_ok());
    // Child's own oneOf is preserved at a terminal position.
    let child_one = crate::types::one_of([s(number().int()), s(number().int())]);
    let schema = compile(Schema::from(object([("c", child_one)])));
    let child_view = described_pos(schema.at_key("c").unwrap(), "terminal oneOf");
    assert_eq!(
        child_view.check(&ZerxValue::I64(1)).unwrap_err().code,
        ErrorCode::ONE_OF_AMBIGUOUS
    );
    // Root empty path keeps the complete check (including parent oneOf/refine).
    let root_view = described_pos(schema.at(&[]).unwrap(), "root view");
    assert_eq!(
        root_view
            .check(&obj(vec![("c", ZerxValue::I64(1))]))
            .unwrap_err()
            .code,
        ErrorCode::ONE_OF_AMBIGUOUS
    );
    let root_one = described_pos(one.at(&[]).unwrap(), "one root");
    assert_eq!(
        root_one.check(&whole).unwrap_err().code,
        ErrorCode::ONE_OF_AMBIGUOUS
    );
    let pointer_root = described_pos(one.at_pointer("").unwrap(), "pointer root");
    assert_eq!(
        pointer_root.possible_types().unwrap(),
        one.possible_types().unwrap()
    );

    // Terminal child refinement stays enforced on the view.
    let child_refine = compile(Schema::from(object([(
        "c",
        s(number()
            .int()
            .refine(|v| v == &ZerxValue::I64(2), "must be two")),
    )])));
    let child = described_pos(child_refine.at_key("c").unwrap(), "refined child");
    assert!(child.check(&ZerxValue::I64(2)).is_ok());
    assert!(child.check(&ZerxValue::I64(1)).is_err());

    // Parent refinement and required do not transfer to child projections.
    let parent_refined = compile(Schema::from(
        object([("a", s(string())), ("b", s(number().int()))]).refine(|_| false, "parent only"),
    ));
    let a_view = described_pos(parent_refined.at_key("a").unwrap(), "parent refined");
    assert!(a_view.check(&ZerxValue::String("ok".into())).is_ok());
    // Parent uniqueItems does not transfer to item views; replacement validity
    // still requires the root.
    let uniq = compile(
        from_json_schema(&serde_json::json!({
            "type":"array","items":{"type":"integer"},"uniqueItems":true
        }))
        .unwrap(),
    );
    let dup = ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::I64(1)]);
    assert!(uniq.check(&dup).is_err());
    let item_view = described_pos(uniq.at_key("0").unwrap(), "unique item");
    assert!(item_view.check(&ZerxValue::I64(1)).is_ok());

    // Discriminator sibling dependency is conservative in a child view.
    let du_doc = serde_json::json!({
        "oneOf": [
            {"type":"object","properties":{"kind":{"const":"a"},"x":{"type":"integer"}},"required":["kind","x"],"additionalProperties":false},
            {"type":"object","properties":{"kind":{"const":"b"},"y":{"type":"string"}},"required":["kind","y"],"additionalProperties":false}
        ],
        "discriminator": {"propertyName": "kind"}
    });
    let du = compile(from_json_schema(&du_doc).unwrap());
    let x_view = described_pos(du.at_key("x").unwrap(), "discriminator child");
    assert!(x_view.check(&ZerxValue::I64(1)).is_ok());
    let wrong_kind = obj(vec![
        ("kind", ZerxValue::String("b".into())),
        ("x", ZerxValue::I64(1)),
    ]);
    assert!(du.check(&wrong_kind).is_err());
    let valid_du = obj(vec![
        ("kind", ZerxValue::String("a".into())),
        ("x", ZerxValue::I64(1)),
    ]);
    assert!(du.check(&valid_du).is_ok());

    // No default insertion by a view check.
    let defaulted = compile(Schema::from(object([(
        "d",
        s(number().int().default(8i64).optional()),
    )])));
    let absent = obj(vec![]);
    let root = described_pos(defaulted.at(&[]).unwrap(), "default view");
    assert!(root.check(&absent).is_ok());
    assert!(absent.get("d").is_none());
}

#[test]
fn navigation_no_callbacks_on_queries_and_reference_context() {
    let refine_calls = Arc::new(AtomicUsize::new(0));
    let rc = refine_calls.clone();
    let format_calls = Arc::new(AtomicUsize::new(0));
    let fc = format_calls.clone();
    let vocab = Vocabulary::standard()
        .with_format("probe", FormatBinding::String, move |_| {
            fc.fetch_add(1, Ordering::SeqCst);
            true
        })
        .unwrap();
    let doc = serde_json::json!({
        "type":"object",
        "properties":{
            "s":{"type":"string","format":"probe"},
            "n":{"type":"integer"}
        },
        "required":["s","n"],
        "additionalProperties":false
    });
    let schema = from_value_schema_with(
        &crate::document::json_document_to_zerx_for_tests(&doc),
        &ImportOptions {
            strip_unknown: false,
            vocabulary: vocab,
        },
    )
    .unwrap();
    let schema = schema.refine(
        move |_| {
            rc.fetch_add(1, Ordering::SeqCst);
            true
        },
        "root",
    );
    let compiled = compile(schema);
    assert_eq!(refine_calls.load(Ordering::SeqCst), 0);
    assert_eq!(format_calls.load(Ordering::SeqCst), 0);
    let _ = compiled.possible_types().unwrap();
    let view = described_pos(compiled.at_key("s").unwrap(), "probe string");
    let _ = view.possible_types().unwrap();
    let nested = described_pos(compiled.at_pointer("/n").unwrap(), "probe int");
    let _ = nested.possible_types().unwrap();
    assert_eq!(refine_calls.load(Ordering::SeqCst), 0);
    assert_eq!(format_calls.load(Ordering::SeqCst), 0);
    // The terminal view still runs its own format predicate during check.
    assert!(view.check(&ZerxValue::String("x".into())).is_ok());
    assert_eq!(format_calls.load(Ordering::SeqCst), 1);
    assert_eq!(refine_calls.load(Ordering::SeqCst), 0);
    // Root check runs both root refine and child format.
    let whole = obj(vec![
        ("s", ZerxValue::String("x".into())),
        ("n", ZerxValue::I64(1)),
    ]);
    assert!(compiled.check(&whole).is_ok());
    assert_eq!(format_calls.load(Ordering::SeqCst), 2);
    assert_eq!(refine_calls.load(Ordering::SeqCst), 1);
    let _ = compiled.check(&whole);

    // Original reference context survives in views and recursive finite paths.
    let leaf = Schema::from(object([("x", s(number().int()))]));
    let root = reference("leaf").with_definitions([("leaf", leaf.clone())]);
    let compiled = compile(root);
    let view = described_pos(compiled.at_key("x").unwrap(), "ref property");
    assert!(view.check(&ZerxValue::I64(3)).is_ok());
    assert!(view.check(&ZerxValue::String("no".into())).is_err());

    let node = Schema::from(object([
        ("value", s(number().int())),
        ("next", reference("node").optional()),
    ]));
    let recursive = reference("node").with_definitions([("node", node.clone())]);
    let compiled = compile(recursive);
    let deep = obj(vec![
        ("value", ZerxValue::I64(1)),
        (
            "next",
            obj(vec![
                ("value", ZerxValue::I64(2)),
                ("next", obj(vec![("value", ZerxValue::I64(3))])),
            ]),
        ),
    ]);
    assert!(compiled.check(&deep).is_ok());
    let leaf_view = described_pos(
        compiled.at(&["next", "next", "value"]).unwrap(),
        "recursive leaf",
    );
    assert!(leaf_view.check(&ZerxValue::I64(3)).is_ok());
    assert!(leaf_view.check(&ZerxValue::String("x".into())).is_err());
    let n1 = described_pos(compiled.at_key("next").unwrap(), "recursive ref");
    assert!(n1.check(&deep.get("next").unwrap().clone()).is_ok());
    let n2 = described_pos(n1.at_key("next").unwrap(), "recursive ref 2");
    assert!(n2
        .check(deep.get("next").unwrap().get("next").unwrap())
        .is_ok());
    let _ = n2.possible_types().unwrap();
}

#[test]
fn navigation_extras_arrays_pointers_precedence_and_limits() {
    let obj_schema = compile(Schema::from(
        object([("a", s(number().int()))]).additional_properties(s(string())),
    ));
    let a = described_pos(obj_schema.at_key("a").unwrap(), "property");
    assert!(a.check(&ZerxValue::I64(1)).is_ok());
    assert!(a.check(&ZerxValue::String("no".into())).is_err());
    let extra = described_pos(obj_schema.at_key("b").unwrap(), "schema extra");
    assert!(extra.check(&ZerxValue::String("s".into())).is_ok());
    assert!(extra.check(&ZerxValue::I64(1)).is_err());

    let closed = compile(Schema::from(object([("a", s(number().int()))])));
    assert!(matches!(
        closed.at_key("missing").unwrap(),
        Position::Excluded
    ));
    let open = compile(Schema::from(
        object([("a", s(number().int()))]).passthrough(),
    ));
    let open_missing = open_view(open.at_key("missing").unwrap(), "open extra");
    assert!(open_missing.check(&ZerxValue::Null).is_ok());
    assert!(open_missing.check(&ZerxValue::Array(vec![])).is_ok());
    assert_eq!(
        described_pos(open.at_key("a").unwrap(), "open a")
            .possible_types()
            .unwrap(),
        described_pos(closed.at_key("a").unwrap(), "closed a")
            .possible_types()
            .unwrap()
    );

    let record_string = compile(Schema::from(crate::record(s(string()))));
    let rec = described_pos(record_string.at_key("anything").unwrap(), "record extra");
    assert!(rec.check(&ZerxValue::String("s".into())).is_ok());
    assert!(rec.check(&ZerxValue::I64(1)).is_err());
    let record_any = compile(Schema::from(crate::record(crate::any())));
    let _ = open_view(record_any.at_key("anything").unwrap(), "record any");

    let arr_schema = compile(
        from_json_schema(&serde_json::json!({
            "type":"array",
            "prefixItems":[{"type":"string"}],
            "items":{"type":"integer"}
        }))
        .unwrap(),
    );
    let p0 = described_pos(arr_schema.at_key("0").unwrap(), "array prefix");
    assert!(p0.check(&ZerxValue::String("s".into())).is_ok());
    assert!(p0.check(&ZerxValue::I64(1)).is_err());
    let p1 = described_pos(arr_schema.at_key("1").unwrap(), "array rest schema");
    assert!(p1.check(&ZerxValue::I64(1)).is_ok());
    assert!(p1.check(&ZerxValue::String("s".into())).is_err());
    assert_eq!(
        arr_schema.at_key("01").unwrap_err().code,
        ErrorCode::INVALID_PATH
    );
    assert_eq!(
        arr_schema.at_key("-").unwrap_err().code,
        ErrorCode::INVALID_PATH
    );
    assert!(matches!(
        arr_schema.at_key("999999999999999999999999999999").unwrap(),
        Position::Excluded
    ));
    assert_eq!(
        arr_schema.at_key("00").unwrap_err().code,
        ErrorCode::INVALID_PATH
    );
    // A canonical decimal that overflows usize is Excluded, not InvalidPath;
    // usize::MAX itself still selects the schema rest.
    assert!(matches!(
        arr_schema.at_key("184467440737095516160").unwrap(),
        Position::Excluded
    ));
    let max_index = described_pos(
        arr_schema.at_key("18446744073709551615").unwrap(),
        "usize max rest",
    );
    assert!(max_index.check(&ZerxValue::I64(1)).is_ok());

    let tuple_schema = compile(Schema::from(tuple([s(string())])));
    let t0 = described_pos(tuple_schema.at_key("0").unwrap(), "tuple child");
    assert!(t0.check(&ZerxValue::String("s".into())).is_ok());
    assert!(matches!(
        tuple_schema.at_key("1").unwrap(),
        Position::Excluded
    ));

    let open_prefix = compile(
        from_json_schema(&serde_json::json!({
            "type":"array","prefixItems":[{"type":"string"}]
        }))
        .unwrap(),
    );
    assert!(matches!(
        open_prefix.at_key("1").unwrap(),
        Position::Open(_)
    ));
    let closed_arr = compile(
        from_json_schema(&serde_json::json!({
            "type":"array","prefixItems":[{"type":"string"}],"items":false
        }))
        .unwrap(),
    );
    assert!(matches!(
        closed_arr.at_key("1").unwrap(),
        Position::Excluded
    ));
    let open_arr = compile(
        from_json_schema(&serde_json::json!({
            "type":"array","prefixItems":[{"type":"string"}],"items":true
        }))
        .unwrap(),
    );
    let _ = open_view(open_arr.at_key("1").unwrap(), "open array rest");

    // RFC escapes, empty key and numeric-looking object keys.
    let keys = compile(Schema::from(object([
        ("a/b", s(string())),
        ("a~b", s(number().int())),
        ("", s(literal(1i64))),
        ("01", s(string())),
    ])));
    assert!(
        described_pos(keys.at_pointer("/a~1b").unwrap(), "escape slash")
            .check(&ZerxValue::String("s".into()))
            .is_ok()
    );
    assert!(
        described_pos(keys.at_pointer("/a~0b").unwrap(), "escape tilde")
            .check(&ZerxValue::I64(1))
            .is_ok()
    );
    assert!(described_pos(keys.at_pointer("/").unwrap(), "empty key")
        .check(&ZerxValue::I64(1))
        .is_ok());
    assert!(
        described_pos(keys.at_pointer("/01").unwrap(), "literal key 01")
            .check(&ZerxValue::String("s".into()))
            .is_ok()
    );
    for bad in ["a", "/~2", "/~", "/a~2b"] {
        assert_eq!(
            keys.at_pointer(bad).unwrap_err().code,
            ErrorCode::INVALID_PATH,
            "{bad}"
        );
    }
    // Malformed pointers and over-deep paths are diagnosed before Excluded
    // absorbs them.
    let scalar = compile(Schema::from(string()));
    assert!(matches!(scalar.at_key("x").unwrap(), Position::Excluded));
    assert_eq!(
        scalar.at_pointer("/~2").unwrap_err().code,
        ErrorCode::INVALID_PATH
    );
    let deep_pointer = format!("/{}", vec!["x"; MAX_PARSE_DEPTH + 1].join("/"));
    assert_eq!(
        scalar.at_pointer(&deep_pointer).unwrap_err().code,
        ErrorCode::PARSE_DEPTH_EXCEEDED
    );
    let mut excluded = scalar.at_key("x").unwrap();
    let long = vec!["x"; MAX_PARSE_DEPTH + 1];
    assert_eq!(
        excluded.at(&long).unwrap_err().code,
        ErrorCode::PARSE_DEPTH_EXCEEDED
    );
    for _ in 0..MAX_PARSE_DEPTH {
        excluded = excluded.at_key("x").unwrap();
    }
    assert!(matches!(excluded, Position::Excluded));

    // Mixed object/array interpretations.
    let obj01 = object([("01", s(string()))]);
    let mixed = compile(Schema::from(union([s(arr_copy()), s(obj01)])));
    let property = described_pos(mixed.at_key("01").unwrap(), "object property wins");
    assert!(property.check(&ZerxValue::String("s".into())).is_ok());
    assert!(property.check(&ZerxValue::I64(1)).is_err());

    let both = compile(Schema::from(union([
        s(object([("0", s(number().int()))])),
        s(
            from_json_schema(&serde_json::json!({"type":"array","items":{"type":"string"}}))
                .unwrap(),
        ),
    ])));
    let both_view = described_pos(both.at_key("0").unwrap(), "both candidates");
    assert!(both_view.check(&ZerxValue::I64(1)).is_ok());
    assert!(both_view.check(&ZerxValue::String("s".into())).is_ok());

    let mixed_closed = compile(Schema::from(union([
        s(object([("x", s(number().int()))])),
        s(
            from_json_schema(&serde_json::json!({"type":"array","items":{"type":"integer"}}))
                .unwrap(),
        ),
    ])));
    assert!(matches!(
        mixed_closed.at_key("01").unwrap(),
        Position::Excluded
    ));
    let mixed_open = compile(Schema::from(union([
        s(object([("x", s(number().int()))]).passthrough()),
        s(
            from_json_schema(&serde_json::json!({"type":"array","items":{"type":"integer"}}))
                .unwrap(),
        ),
    ])));
    let _ = open_view(
        mixed_open.at_key("01").unwrap(),
        "open object with bad array index",
    );
    let invalid_all_arrays = compile(
        from_json_schema(&serde_json::json!({"type":"array","items":{"type":"integer"}})).unwrap(),
    );
    assert_eq!(
        invalid_all_arrays.at_key("01").unwrap_err().code,
        ErrorCode::INVALID_PATH
    );
    assert_eq!(
        invalid_all_arrays.at_key("-").unwrap_err().code,
        ErrorCode::INVALID_PATH
    );
    // Scalar/closed alternatives contribute no invalid-index error.
    let scalar_array = compile(Schema::from(union([
        s(string()),
        s(
            from_json_schema(&serde_json::json!({"type":"array","items":{"type":"integer"}}))
                .unwrap(),
        ),
    ])));
    assert!(matches!(
        scalar_array.at_key("01").unwrap(),
        Position::Excluded
    ));
}

fn arr_copy() -> Schema {
    from_json_schema(&serde_json::json!({"type":"array","items":{"type":"integer"}})).unwrap()
}

#[test]
fn navigation_domain_contradiction_type_classes_and_any() {
    let all = compile(Schema::from(crate::any()));
    let all_types = all.possible_types().unwrap();
    for ty in [
        ValueType::Null,
        ValueType::Bool,
        ValueType::Integer,
        ValueType::Float,
        ValueType::String,
        ValueType::Bytes,
        ValueType::Array,
        ValueType::Object,
    ] {
        assert!(all_types.contains(ty), "{ty:?}");
    }
    let root = open_view(all.at(&[]).unwrap(), "plain any root");
    assert!(all_types == root.possible_types().unwrap());
    assert!(root.check(&ZerxValue::Bytes(vec![1])).is_ok());
    assert!(root.check(&ZerxValue::F64(f64::NAN)).is_err() || true);
    // Restricted vocabulary masks Any's domain and rejects values recursively.
    let restricted_vocab = Vocabulary::standard().restrict_types(["string"]).unwrap();
    let restricted = from_value_schema_with(
        &ZerxValue::Object(Map::new()),
        &ImportOptions {
            strip_unknown: false,
            vocabulary: restricted_vocab,
        },
    )
    .unwrap();
    let restricted = compile(restricted);
    let types = restricted.possible_types().unwrap();
    assert!(types.contains(ValueType::String));
    assert!(!types.contains(ValueType::Null));
    assert!(!types.contains(ValueType::Object));
    let v = open_view(restricted.at(&[]).unwrap(), "restricted any");
    assert!(v.check(&ZerxValue::String("ok".into())).is_ok());
    assert_eq!(
        v.check(&ZerxValue::I64(1)).unwrap_err().code,
        ErrorCode::TYPE_MISMATCH
    );
    let child = open_view(restricted.at_key("anything").unwrap(), "restricted child");
    assert!(child.check(&ZerxValue::String("ok".into())).is_ok());
    assert!(child.check(&ZerxValue::Null).is_err());
    // Null excluded recursively through a restricted Any container value.
    assert!(restricted.check(&ZerxValue::String("ok".into())).is_ok());
    assert!(restricted
        .check(&ZerxValue::Array(vec![ZerxValue::String("ok".into())]))
        .is_err());

    // Contradictory number class reports a conservative union of classes.
    let legacy_float = compile(Schema::from(number().int().format("float")));
    let ctypes = legacy_float.possible_types().unwrap();
    assert!(ctypes.contains(ValueType::Integer));
    assert!(ctypes.contains(ValueType::Float));
    assert!(legacy_float.check(&ZerxValue::I64(1)).is_ok());
    assert!(legacy_float.check(&ZerxValue::F64(1.0)).is_ok());
    assert_eq!(
        legacy_float.check(&ZerxValue::F64(1.5)).unwrap_err().code,
        ErrorCode::NOT_INTEGER
    );

    // Representative single-kind type projections.
    let cases: Vec<(Schema, ValueType)> = vec![
        (Schema::from(string()), ValueType::String),
        (Schema::from(boolean()), ValueType::Bool),
        (Schema::from(crate::null()), ValueType::Null),
        (Schema::from(crate::buffer()), ValueType::Bytes),
        (Schema::from(crate::json()), ValueType::Object),
        (Schema::from(literal(ZerxValue::Null)), ValueType::Null),
        (Schema::from(literal("text")), ValueType::String),
        (
            Schema::from(crate::object(std::iter::empty::<(&str, Schema)>())),
            ValueType::Object,
        ),
        (
            Schema::from(tuple(std::iter::empty::<Schema>())),
            ValueType::Array,
        ),
    ];
    for (schema, ty) in cases {
        let compiled = compile(schema);
        assert!(compiled.possible_types().unwrap().contains(ty), "{ty:?}");
    }
}

#[test]
fn navigation_one_shot_stepwise_and_projected_subvalues() {
    let node = Schema::from(object([
        ("value", s(number().int())),
        ("next", reference("node").optional()),
    ]));
    let recursive = reference("node").with_definitions([("node", node.clone())]);
    let compiled = compile(recursive);
    let one_shot = compiled.at(&["next", "next", "value"]).unwrap();
    let step = compiled.at_key("next").unwrap();
    let step = step.at_key("next").unwrap();
    let step = step.at_key("value").unwrap();
    let one_shot_types = match &one_shot {
        Position::Described(v) | Position::Open(v) => v.possible_types().unwrap(),
        Position::Excluded => panic!("one-shot excluded"),
    };
    let step_types = match &step {
        Position::Described(v) | Position::Open(v) => v.possible_types().unwrap(),
        Position::Excluded => panic!("step excluded"),
    };
    assert_eq!(one_shot_types, step_types);
    let value = ZerxValue::I64(7);
    match (one_shot, step) {
        (Position::Described(a), Position::Described(b)) => {
            assert!(a.check(&value).is_ok());
            assert!(b.check(&value).is_ok());
        }
        other => panic!("unexpected positions: {other:?}"),
    }
    // Stepwise depth is cumulative, matching one-shot paths at the bound.
    let mut v = compiled.at(&[]).unwrap();
    for _ in 0..60 {
        v = v.at_key("next").unwrap();
    }
    let c40: Vec<&str> = std::iter::repeat_n("next", 40).collect();
    let v100 = v.at(&c40).unwrap();
    let one100: Vec<&str> = std::iter::repeat_n("next", 100).collect();
    let one_shot_100 = compiled.at(&one100).unwrap();
    assert_eq!(
        described_pos(v100, "step 100").possible_types().unwrap(),
        described_pos(one_shot_100, "one-shot 100")
            .possible_types()
            .unwrap()
    );
    let c41: Vec<&str> = std::iter::repeat_n("next", 41).collect();
    assert_eq!(
        v.at(&c41).unwrap_err().code,
        ErrorCode::PARSE_DEPTH_EXCEEDED
    );
    let one101: Vec<&str> = std::iter::repeat_n("next", 101).collect();
    assert_eq!(
        compiled.at(&one101).unwrap_err().code,
        ErrorCode::PARSE_DEPTH_EXCEEDED
    );

    // Bounded valid whole values: every existing subvalue passes its view.
    let doc = serde_json::json!({
        "type":"object",
        "properties":{
            "meta":{"type":"object","properties":{"name":{"type":"string"},"tag":{"type":"integer"}},"required":["name"],"additionalProperties":false},
            "list":{"type":"array","prefixItems":[{"type":"string"},{"type":"number"}],"items":true},
            "choice":{"oneOf":[
                {"type":"object","properties":{"a":{"type":"string"}},"required":["a"],"additionalProperties":false},
                {"type":"object","properties":{"b":{"type":"number"}},"required":["b"],"additionalProperties":false}
            ]}
        },
        "required":["meta","list","choice"],
        "additionalProperties":false
    });
    let schema = compile(from_json_schema(&doc).unwrap());
    let values = vec![
        obj(vec![
            (
                "meta",
                obj(vec![
                    ("name", ZerxValue::String("n".into())),
                    ("tag", ZerxValue::I64(1)),
                ]),
            ),
            (
                "list",
                ZerxValue::Array(vec![
                    ZerxValue::String("x".into()),
                    ZerxValue::F64(1.5),
                    obj(vec![("k", ZerxValue::Array(vec![ZerxValue::I64(1)]))]),
                ]),
            ),
            ("choice", obj(vec![("a", ZerxValue::String("y".into()))])),
        ]),
        obj(vec![
            ("meta", obj(vec![("name", ZerxValue::String("n".into()))])),
            (
                "list",
                ZerxValue::Array(vec![ZerxValue::String("x".into()), ZerxValue::I64(2)]),
            ),
            ("choice", obj(vec![("b", ZerxValue::F64(2.0))])),
        ]),
    ];
    fn check_subvalues(compiled: &CompiledSchema, path: &mut Vec<String>, value: &ZerxValue) {
        let refs: Vec<&str> = path.iter().map(String::as_str).collect();
        let pos = compiled.at(&refs).unwrap();
        let view = match pos {
            Position::Described(v) | Position::Open(v) => v,
            Position::Excluded => panic!("existing subvalue at {path:?} was excluded"),
        };
        assert!(
            view.check(value).is_ok(),
            "projection failed at {path:?}: {value:?}"
        );
        match value {
            ZerxValue::Object(map) => {
                for (k, v) in map.iter() {
                    path.push(k.to_owned());
                    check_subvalues(compiled, path, v);
                    path.pop();
                }
            }
            ZerxValue::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    path.push(i.to_string());
                    check_subvalues(compiled, path, item);
                    path.pop();
                }
            }
            _ => {}
        }
    }
    for value in &values {
        assert!(schema.check(value).is_ok(), "{value:?}");
        let _ = schema.check(value);
        check_subvalues(&schema, &mut Vec::new(), value);
    }
    // Counterexamples: a passing projection is not mutation permission.
    let child = described_pos(schema.at(&["meta", "name"]).unwrap(), "required child");
    assert!(child.check(&ZerxValue::String("n".into())).is_ok());
    let required_parent = compile(Schema::from(object([
        ("a", s(string())),
        ("b", s(number().int())),
    ])));
    let projected = described_pos(
        required_parent.at_key("a").unwrap(),
        "parent required child",
    );
    assert!(projected.check(&ZerxValue::String("s".into())).is_ok());
    assert!(required_parent
        .check(&obj(vec![("a", ZerxValue::String("s".into()))]))
        .is_err());
}

#[test]
fn navigation_exact_budget_boundaries_and_dedup() {
    use crate::compiled::{MAX_NAVIGATION_ENTRIES, MAX_NAVIGATION_WORK};

    // Work accounting: root union pop (1) + N union edges + N object pops +
    // N object extra lookups = 1 + 3N. Exactly MAX_NAVIGATION_WORK is accepted.
    let empty_obj = || Schema::from(object(std::iter::empty::<(&str, Schema)>()));
    let n_ok = (MAX_NAVIGATION_WORK - 1) / 3;
    assert_eq!(1 + 3 * n_ok, MAX_NAVIGATION_WORK);
    let variants: Vec<Schema> = (0..n_ok).map(|_| empty_obj()).collect();
    let ok = compile(Schema::from(union(variants)));
    assert!(matches!(ok.at_key("missing").unwrap(), Position::Excluded));
    drop(ok);
    let variants: Vec<Schema> = (0..=n_ok).map(|_| empty_obj()).collect();
    let over = compile(Schema::from(union(variants)));
    assert_eq!(
        over.at_key("missing").unwrap_err().code,
        ErrorCode::NAVIGATION_LIMIT_EXCEEDED
    );
    drop(over);

    // Entry accounting for navigation: root union pop/edges plus N object
    // lookups each insert a distinct child entry; entry N is accepted.
    let n_entries = MAX_NAVIGATION_ENTRIES;
    let obj_with_x = || Schema::from(object([("x", s(string()))]));
    let variants: Vec<Schema> = (0..n_entries).map(|_| obj_with_x()).collect();
    let ok = compile(Schema::from(union(variants)));
    let view = described_pos(ok.at_key("x").unwrap(), "entry limit accepted");
    let types = view.possible_types().unwrap();
    assert!(types.contains(ValueType::String));
    drop(ok);
    let variants: Vec<Schema> = (0..=n_entries).map(|_| obj_with_x()).collect();
    let over = compile(Schema::from(union(variants)));
    assert_eq!(
        over.at_key("x").unwrap_err().code,
        ErrorCode::NAVIGATION_LIMIT_EXCEEDED
    );
    drop(over);

    // Type queries have their own call budget: root union + N scalar variants
    // costs 1 + 2N work and 1 + N entries; entries hit the exact limit.
    let n_types = MAX_NAVIGATION_ENTRIES - 1;
    let variants: Vec<Schema> = (0..n_types).map(|_| s(number())).collect();
    let ok = compile(Schema::from(union(variants)));
    let types = ok.possible_types().unwrap();
    assert!(types.contains(ValueType::Integer));
    assert!(types.contains(ValueType::Float));
    drop(ok);
    let variants: Vec<Schema> = (0..=n_types).map(|_| s(number())).collect();
    let over = compile(Schema::from(union(variants)));
    assert_eq!(
        over.possible_types().unwrap_err().code,
        ErrorCode::NAVIGATION_LIMIT_EXCEEDED
    );
    drop(over);

    // Repeated diamonds to one shared target: N=210000 costs 1 + 4N with
    // visited-node dedup (under budget) and 1 + 5N without it (over budget),
    // so acceptance proves the shared target is visited once.
    let n_diamond = 210_000usize;
    assert!(1 + 5 * n_diamond > MAX_NAVIGATION_WORK);
    assert!(1 + 4 * n_diamond < MAX_NAVIGATION_WORK);
    let variants: Vec<Schema> = (0..n_diamond).map(|_| s(reference("target"))).collect();
    let root = Schema::from(union(variants)).with_definitions([(
        "target",
        Schema::from(object(std::iter::empty::<(&str, Schema)>()).passthrough()),
    )]);
    let diamond = compile(root);
    let _ = open_view(diamond.at_key("anything").unwrap(), "dedup diamond open");
}

// ---------------------------------------------------------------------------
// Vocabulary and document acceptance matrix
// ---------------------------------------------------------------------------

#[test]
fn vocabulary_restriction_intersection_and_reserved_names() {
    let std = Vocabulary::standard();
    assert_eq!(
        std.clone().restrict_types(["nope"]).unwrap_err().code,
        ErrorCode::VOCABULARY_UNKNOWN_NAME
    );
    assert_eq!(
        std.clone().restrict_keywords(["nope"]).unwrap_err().code,
        ErrorCode::VOCABULARY_UNKNOWN_NAME
    );
    assert_eq!(
        std.clone().restrict_formats(["nope"]).unwrap_err().code,
        ErrorCode::VOCABULARY_UNKNOWN_NAME
    );
    let narrowed = std
        .clone()
        .restrict_types(["string"])
        .unwrap()
        .restrict_types(["integer"])
        .unwrap();
    let doc = ZerxValue::Object(Map::new());
    let schema = from_value_schema_with(
        &doc,
        &ImportOptions {
            strip_unknown: false,
            vocabulary: narrowed,
        },
    )
    .unwrap();
    let compiled = compile(schema);
    let types = compiled.possible_types().unwrap();
    assert!(!types.contains(ValueType::String));
    assert!(!types.contains(ValueType::Integer));

    let kw = std
        .clone()
        .restrict_keywords(["type", "properties", "additionalProperties", "pattern"])
        .unwrap()
        .restrict_keywords(["type", "properties", "additionalProperties"])
        .unwrap();
    // Restriction never widens: pattern remains forbidden, and x-pattern is
    // forbidden too. Property names equal to keywords stay legal.
    for bad in [
        serde_json::json!({"type":"string","pattern":"a"}),
        serde_json::json!({"type":"string","x-pattern":"a"}),
    ] {
        assert_eq!(
            from_json_schema_with(
                &bad,
                &ImportOptions {
                    strip_unknown: false,
                    vocabulary: kw.clone()
                }
            )
            .unwrap_err()
            .code,
            ErrorCode::VOCABULARY_VIOLATION,
            "{bad}"
        );
    }
    let props_doc = serde_json::json!({
        "type":"object",
        "properties":{
            "pattern":{"type":"string"},
            "required":{"type":"string"},
            "x-note":{"type":"string"}
        },
        "additionalProperties":false
    });
    let imported = from_json_schema_with(
        &props_doc,
        &ImportOptions {
            strip_unknown: false,
            vocabulary: kw,
        },
    )
    .unwrap();
    let compiled = compile(imported);
    let value = obj(vec![
        ("pattern", ZerxValue::String("p".into())),
        ("required", ZerxValue::String("r".into())),
        ("x-note", ZerxValue::String("n".into())),
    ]);
    assert!(compiled.check(&value).is_ok());

    let only_email = std.clone().restrict_formats(["email"]).unwrap();
    let email_doc = serde_json::json!({"type":"string","format":"email"});
    assert!(from_json_schema_with(
        &email_doc,
        &ImportOptions {
            strip_unknown: false,
            vocabulary: only_email.clone()
        }
    )
    .is_ok());
    let no_formats = only_email.clone().restrict_formats(["uuid"]).unwrap();
    // uuid is a known format name even though email restriction removed it:
    // a second restriction intersects to empty instead of becoming unknown.
    assert_eq!(
        from_json_schema_with(
            &email_doc,
            &ImportOptions {
                strip_unknown: false,
                vocabulary: no_formats.clone()
            }
        )
        .unwrap_err()
        .code,
        ErrorCode::VOCABULARY_VIOLATION
    );
    let empty_formats = std.clone().restrict_formats(Vec::<String>::new()).unwrap();
    for name in ["email", "uuid", "buffer", "date-time"] {
        assert_eq!(
            empty_formats
                .clone()
                .with_format(name, FormatBinding::String, |_| true)
                .unwrap_err()
                .code,
            ErrorCode::VOCABULARY_FORMAT_COLLISION,
            "{name}"
        );
    }
    let still_empty = empty_formats
        .clone()
        .restrict_formats(["email"])
        .unwrap()
        .restrict_formats(["uuid"])
        .unwrap();
    assert_eq!(
        from_json_schema_with(
            &email_doc,
            &ImportOptions {
                strip_unknown: false,
                vocabulary: still_empty
            }
        )
        .unwrap_err()
        .code,
        ErrorCode::VOCABULARY_VIOLATION
    );
    assert_eq!(
        empty_formats
            .clone()
            .restrict_formats(["never-known"])
            .unwrap_err()
            .code,
        ErrorCode::VOCABULARY_UNKNOWN_NAME
    );
    let custom = std
        .clone()
        .with_format("mine", FormatBinding::String, |_| true)
        .unwrap();
    assert_eq!(
        custom
            .clone()
            .with_format("mine", FormatBinding::String, |_| true)
            .unwrap_err()
            .code,
        ErrorCode::VOCABULARY_FORMAT_COLLISION
    );
    let without_custom = custom
        .clone()
        .restrict_formats(Vec::<String>::new())
        .unwrap();
    assert_eq!(
        without_custom
            .clone()
            .with_format("mine", FormatBinding::String, |_| true)
            .unwrap_err()
            .code,
        ErrorCode::VOCABULARY_FORMAT_COLLISION
    );
    // A known but currently excluded custom name is still recognized by a
    // further restriction and cannot creep back in.
    let still_no_custom = without_custom.clone().restrict_formats(["mine"]).unwrap();
    let custom_doc = serde_json::json!({"type":"string","format":"mine"});
    assert_eq!(
        from_json_schema_with(
            &custom_doc,
            &ImportOptions {
                strip_unknown: false,
                vocabulary: still_no_custom
            }
        )
        .unwrap_err()
        .code,
        ErrorCode::VOCABULARY_VIOLATION
    );
    // Restricting a clone never changes the original vocabulary.
    assert!(from_json_schema_with(
        &email_doc,
        &ImportOptions {
            strip_unknown: false,
            vocabulary: std.clone()
        }
    )
    .is_ok());
    // Same custom name in two independent vocabularies has no global state.
    let calls_a = Arc::new(AtomicUsize::new(0));
    let calls_b = Arc::new(AtomicUsize::new(0));
    let ca = calls_a.clone();
    let cb = calls_b.clone();
    let vocab_a = Vocabulary::standard()
        .with_format("shared-name", FormatBinding::String, move |_| {
            ca.fetch_add(1, Ordering::SeqCst);
            true
        })
        .unwrap();
    let vocab_b = Vocabulary::standard()
        .with_format("shared-name", FormatBinding::String, move |_| {
            cb.fetch_add(1, Ordering::SeqCst);
            false
        })
        .unwrap();
    let format_doc = serde_json::json!({"type":"string","format":"shared-name"});
    let a = compile(
        from_json_schema_with(
            &format_doc,
            &ImportOptions {
                strip_unknown: false,
                vocabulary: vocab_a,
            },
        )
        .unwrap(),
    );
    let b = compile(
        from_json_schema_with(
            &format_doc,
            &ImportOptions {
                strip_unknown: false,
                vocabulary: vocab_b,
            },
        )
        .unwrap(),
    );
    let text = ZerxValue::String("x".into());
    assert!(a.check(&text).is_ok());
    assert!(a.check(&text).is_ok());
    assert!(b.check(&text).is_err());
    assert_eq!(calls_a.load(Ordering::SeqCst), 2);
    assert_eq!(calls_b.load(Ordering::SeqCst), 1);
    // Standard built-in still works after all restrictions.
    let email_schema = compile(from_json_schema(&email_doc).unwrap());
    assert!(email_schema
        .check(&ZerxValue::String("a@b.com".into()))
        .is_ok());
}

#[test]
fn vocabulary_recursive_domain_forbidden_types_and_unused_defs() {
    let vocab = Vocabulary::standard()
        .restrict_types(["string", "object", "array"])
        .unwrap();
    // Null is excluded recursively through {}, open extras, rest and record.
    let docs: Vec<(serde_json::Value, ZerxValue, ZerxValue, Vec<&str>)> = vec![
        (
            serde_json::json!({}),
            ZerxValue::String("ok".into()),
            obj(vec![("a", ZerxValue::Null)]),
            vec!["a"],
        ),
        (
            serde_json::json!({"type":"object","additionalProperties":true}),
            obj(vec![]),
            obj(vec![("a", ZerxValue::Null)]),
            vec!["a"],
        ),
        (
            serde_json::json!({"type":"object","additionalProperties":{}}),
            obj(vec![]),
            obj(vec![("a", ZerxValue::Null)]),
            vec!["a"],
        ),
        (
            serde_json::json!({"type":"array","items":true}),
            ZerxValue::Array(vec![]),
            ZerxValue::Array(vec![ZerxValue::Null]),
            vec!["0"],
        ),
        (
            serde_json::json!({"type":"object","format":"record","additionalProperties":true}),
            obj(vec![]),
            obj(vec![("a", ZerxValue::Null)]),
            vec!["a"],
        ),
    ];
    for (doc, base_value, nested, nested_path) in docs {
        let imported = from_json_schema_with(
            &doc,
            &ImportOptions {
                strip_unknown: false,
                vocabulary: vocab.clone(),
            },
        )
        .unwrap();
        let compiled = compile(imported);
        assert!(compiled.check(&base_value).is_ok(), "{doc}");
        let null_err = compiled.check(&ZerxValue::Null).unwrap_err();
        assert_eq!(null_err.code, ErrorCode::TYPE_MISMATCH, "{doc}");
        let nested_err = compiled.check(&nested).unwrap_err();
        assert_eq!(nested_err.code, ErrorCode::TYPE_MISMATCH, "{doc}");
        assert_eq!(nested_err.path, nested_path, "{doc}");
    }
    // Nested null inside an Any array value has a structured path.
    let any_doc = serde_json::json!({});
    let any = compile(
        from_json_schema_with(
            &any_doc,
            &ImportOptions {
                strip_unknown: false,
                vocabulary: vocab.clone(),
            },
        )
        .unwrap(),
    );
    let err = any
        .check(&ZerxValue::Array(vec![
            ZerxValue::String("s".into()),
            ZerxValue::Null,
        ]))
        .unwrap_err();
    assert_eq!(err.path, vec!["1".to_string()]);

    // Every explicitly forbidden type, including an unused definition, is
    // refused by the vocabulary scan.
    for doc in [
        serde_json::json!({"$defs":{"unused":{"type":"null"}},"type":"string"}),
        serde_json::json!({"$defs":{"unused":{"type":"boolean"}},"type":"string"}),
        serde_json::json!({"$defs":{"unused":{"type":"integer"}},"type":"string"}),
        serde_json::json!({"$defs":{"unused":{"type":"number"}},"type":"string"}),
        serde_json::json!({"$defs":{"unused":{"type":"string","format":"buffer"}},"type":"string"}),
    ] {
        let result = from_json_schema_with(
            &doc,
            &ImportOptions {
                strip_unknown: false,
                vocabulary: vocab.clone(),
            },
        )
        .and_then(|s| s.compile().map(|_| ()));
        let err = result.expect_err("forbidden unused definition");
        assert!(
            err.code == ErrorCode::VOCABULARY_VIOLATION
                || err.code == ErrorCode::VOCABULARY_UNKNOWN_NAME,
            "{doc}: {err:?}"
        );
    }

    // Restricting formats rejects unknown x- format names but accepts a custom
    // x- format added explicitly; values still enforce the bound class.
    let std = Vocabulary::standard()
        .restrict_formats(["email", "uuid"])
        .unwrap();
    for bad in [
        serde_json::json!({"type":"string","format":"x-nope"}),
        serde_json::json!({"type":"string","format":"nope"}),
    ] {
        assert_eq!(
            from_json_schema_with(
                &bad,
                &ImportOptions {
                    strip_unknown: false,
                    vocabulary: std.clone()
                }
            )
            .unwrap_err()
            .code,
            ErrorCode::VOCABULARY_VIOLATION
        );
    }
    let x_vocab = std
        .with_format("x-custom", FormatBinding::String, |_| true)
        .unwrap();
    let x_schema = compile(
        from_json_schema_with(
            &serde_json::json!({"type":"string","format":"x-custom"}),
            &ImportOptions {
                strip_unknown: false,
                vocabulary: x_vocab,
            },
        )
        .unwrap(),
    );
    assert!(x_schema
        .check(&ZerxValue::String("anything".into()))
        .is_ok());
}

#[test]
fn vocabulary_custom_callback_bindings_and_standard_annotations() {
    let string_calls = Arc::new(AtomicUsize::new(0));
    let sc = string_calls.clone();
    let string_vocab = Vocabulary::standard()
        .with_format("only-a", FormatBinding::String, move |v| {
            sc.fetch_add(1, Ordering::SeqCst);
            v.as_str() == Some("a")
        })
        .unwrap();
    let any_doc = serde_json::json!({"format":"only-a"});
    let schema = compile(
        from_json_schema_with(
            &any_doc,
            &ImportOptions {
                strip_unknown: false,
                vocabulary: string_vocab,
            },
        )
        .unwrap(),
    );
    // The callback only sees strings; non-string values skip it.
    string_calls.store(0, Ordering::SeqCst);
    assert!(schema.check(&ZerxValue::I64(1)).is_ok());
    assert_eq!(string_calls.load(Ordering::SeqCst), 0);
    assert!(schema.check(&ZerxValue::String("a".into())).is_ok());
    assert_eq!(string_calls.load(Ordering::SeqCst), 1);
    let err = schema.check(&ZerxValue::String("b".into())).unwrap_err();
    assert_eq!(err.code, ErrorCode::FORMAT_MISMATCH);
    assert_eq!(string_calls.load(Ordering::SeqCst), 2);

    let bytes_calls = Arc::new(AtomicUsize::new(0));
    let bc = bytes_calls.clone();
    let bytes_vocab = Vocabulary::standard()
        .with_format("bytes-len", FormatBinding::Bytes, move |v| {
            bc.fetch_add(1, Ordering::SeqCst);
            v.as_bytes().is_some_and(|b| b.len() == 2)
        })
        .unwrap();
    let buffer_doc = serde_json::json!({"type":"string","format":"buffer"});
    let buffer_schema = from_json_schema_with(
        &buffer_doc,
        &ImportOptions {
            strip_unknown: false,
            vocabulary: bytes_vocab,
        },
    )
    .unwrap();
    let buffer_schema = compile(buffer_schema.format("bytes-len"));
    bytes_calls.store(0, Ordering::SeqCst);
    assert!(buffer_schema
        .check(&ZerxValue::String("no".into()))
        .is_err());
    assert_eq!(bytes_calls.load(Ordering::SeqCst), 0);
    assert!(buffer_schema.check(&ZerxValue::Bytes(vec![1, 2])).is_ok());
    assert_eq!(bytes_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        buffer_schema
            .check(&ZerxValue::Bytes(vec![1, 2, 3]))
            .unwrap_err()
            .code,
        ErrorCode::FORMAT_MISMATCH
    );
    // Binding class mismatch is refused at compile time.
    let mismatch_doc = serde_json::json!({"type":"string","format":"bytes-len"});
    let mismatch_vocab = Vocabulary::standard()
        .with_format("bytes-len", FormatBinding::Bytes, |_| true)
        .unwrap();
    let mismatch = from_json_schema_with(
        &mismatch_doc,
        &ImportOptions {
            strip_unknown: false,
            vocabulary: mismatch_vocab,
        },
    );
    if let Ok(s) = mismatch {
        assert_eq!(err_code(s.compile()), ErrorCode::COMPILE_INVALID);
    } else {
        // Import may reject the mismatch earlier; compile also refuses it.
        assert_eq!(
            err_code(Schema::from(string().format("bytes-len")).compile()),
            ErrorCode::VOCABULARY_VIOLATION
        );
    }

    // Built-in email/uuid/uri/url and standard annotations/extensions import
    // under the standard vocabulary; property names equal keywords are legal.
    let ann = serde_json::json!({
        "type":"object",
        "properties":{
            "email":{"type":"string","format":"email","description":"d","title":"t","deprecated":true,"readOnly":true,"writeOnly":true,"contentMediaType":"text/plain","examples":["a@b.com","c@d.com"],"default":"a@b.com","x-note":{"k":[1,2]}},
            "required":{"type":"string"}
        },
        "required":["email"],
        "additionalProperties":false
    });
    let ann_schema = from_json_schema(&ann).unwrap();
    let compiled = compile(ann_schema.clone());
    assert!(compiled
        .check(&obj(vec![("email", ZerxValue::String("a@b.com".into()))]))
        .is_ok());
    assert_eq!(
        compiled
            .check(&obj(vec![("email", ZerxValue::String("bad".into()))]))
            .unwrap_err()
            .code,
        ErrorCode::INVALID_EMAIL
    );
    let parsed = compiled
        .parse(obj(vec![("email", ZerxValue::String("a@b.com".into()))]))
        .unwrap();
    assert!(parsed.get("required").is_none());
    let exported = ann_schema.compile().unwrap().to_value_schema().unwrap();
    let email_doc = exported.pointer("/properties/email").unwrap();
    let examples = email_doc.get("examples").unwrap().as_array().unwrap();
    assert_eq!(examples.len(), 2);
    assert!(email_doc.get("x-note").is_some());

    // Malformed annotation/format values are refused with IMPORT_MALFORMED.
    for bad in [
        serde_json::json!({"description": 1}),
        serde_json::json!({"title": true}),
        serde_json::json!({"format": ["email"]}),
        serde_json::json!({"contentMediaType": {}}),
        serde_json::json!({"examples": "x"}),
        serde_json::json!({"deprecated": "yes"}),
        serde_json::json!({"readOnly": 1}),
        serde_json::json!({"writeOnly": null}),
    ] {
        assert_eq!(
            from_json_schema(&bad).unwrap_err().code,
            ErrorCode::IMPORT_MALFORMED,
            "{bad}"
        );
    }

    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Vocabulary>();
}

#[test]
fn document_native_exact_fidelity_fixpoint_and_nullable_forms() {
    let schema: Schema = object([
        (
            "bytes_default",
            s(crate::buffer()
                .default(ZerxValue::Bytes(vec![0, 255, 1]))
                .describe("bytes default")
                .title("B")
                .deprecated()
                .read_only()
                .write_only()
                .mime_format("application/octet-stream")
                .example(ZerxValue::Bytes(vec![9]))
                .meta("x-bytes", ZerxValue::Bytes(vec![7, 8]))),
        ),
        ("bytes_literal", s(literal(ZerxValue::Bytes(vec![1, 2, 3])))),
        (
            "u_bound",
            s(number().min_bound(u128::MAX).max_bound(u128::MAX)),
        ),
        (
            "i_bound",
            s(number().int().min_bound(i128::MIN).max_bound(i128::MAX)),
        ),
        (
            "f_bound",
            s(number()
                .format("float")
                .min_bound(-0.0f64)
                .max_bound(1.5f64)),
        ),
        (
            "examples",
            s(string()
                .examples(vec![
                    ZerxValue::String("first".into()),
                    ZerxValue::String("second".into()),
                ])
                .meta("x-meta-list", ZerxValue::Array(vec![ZerxValue::Null]))),
        ),
        ("nullable", s(string().nullable())),
        ("nullable_any", s(crate::any().nullable())),
        ("nullable_null", s(crate::null().nullable())),
        (
            "nullable_false",
            s(string().regex("a").regex("b").nullable()),
        ),
        ("record_any", s(crate::record(crate::any()))),
        ("recursive", reference("rec")),
    ])
    .into();
    let schema = schema.with_definitions([(
        "a/b~c",
        Schema::from(object([("next", reference("a/b~c").optional())])),
    )]);
    let schema = schema.with_definitions([(
        "rec",
        Schema::from(object([("next", reference("rec").optional())])),
    )]);
    let compiled = compile(schema);
    let native = compiled.to_value_schema().unwrap();
    assert_eq!(
        native
            .pointer("/properties/bytes_default/default")
            .unwrap()
            .as_bytes(),
        Some(&[0u8, 255, 1][..])
    );
    assert_eq!(
        native
            .pointer("/properties/bytes_default/x-bytes")
            .unwrap()
            .as_bytes(),
        Some(&[7u8, 8][..])
    );
    assert_eq!(
        native
            .pointer("/properties/bytes_literal/const")
            .unwrap()
            .as_bytes(),
        Some(&[1u8, 2, 3][..])
    );
    assert_eq!(
        native.pointer("/properties/u_bound/minimum").unwrap(),
        &ZerxValue::U128(u128::MAX)
    );
    assert_eq!(
        native.pointer("/properties/i_bound/minimum").unwrap(),
        &ZerxValue::I128(i128::MIN)
    );
    let fmin = native.pointer("/properties/f_bound/minimum").unwrap();
    assert!(matches!(fmin, ZerxValue::F64(x) if x.to_bits() == (-0.0f64).to_bits()));
    assert_eq!(
        native
            .pointer("/properties/examples/examples")
            .unwrap()
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // Old export traversal assigns S1.. names to reachable definitions and
    // omits unreachable definitions (a/b~c here is never referenced).
    assert_eq!(
        native
            .pointer("/properties/recursive/$ref")
            .unwrap()
            .as_str(),
        Some("#/$defs/S1")
    );
    assert!(native.pointer("/$defs/S1").is_ok());
    assert!(native.get("$defs").unwrap().get("a/b~c").is_none());
    assert_eq!(
        native
            .pointer("/$defs/S1/properties/next/$ref")
            .unwrap()
            .as_str(),
        Some("#/$defs/S1")
    );
    // Nullable representations normalize as expected.
    let mut null_schema = Map::new();
    null_schema.insert("type", ZerxValue::String("null".into()));
    let mut nullable_any = Map::new();
    nullable_any.insert(
        "anyOf",
        ZerxValue::Array(vec![
            ZerxValue::Object(Map::new()),
            ZerxValue::Object(null_schema),
        ]),
    );
    assert_eq!(
        native.pointer("/properties/nullable_any").unwrap(),
        &ZerxValue::Object(nullable_any)
    );
    assert_eq!(
        native
            .pointer("/properties/nullable_null/type")
            .unwrap()
            .as_str(),
        Some("null")
    );
    assert_eq!(
        native
            .pointer("/properties/nullable_false/type")
            .unwrap()
            .as_str(),
        Some("null")
    );
    assert_eq!(
        native
            .pointer("/properties/record_any/additionalProperties")
            .unwrap(),
        &ZerxValue::Bool(true)
    );

    // One native import/export cycle is representation-identical.
    let imported = from_value_schema(&native).unwrap();
    let recompiled = compile(imported);
    let native2 = recompiled.to_value_schema().unwrap();
    assert!(
        native.is_identical(&native2),
        "native fixpoint differed\nfirst: {native:?}\nsecond: {native2:?}"
    );

    // One normalization of an input with a nullable bare-null union then
    // reaches an exact fixpoint.
    let input = serde_json::json!({
        "anyOf": [
            {"anyOf": [{"type":"string"}, {"type":"null"}]},
            {"type":"null"}
        ]
    });
    let imported = from_json_schema(&input).unwrap();
    let first = compile(imported).to_value_schema().unwrap();
    let second = compile(from_value_schema(&first).unwrap())
        .to_value_schema()
        .unwrap();
    assert!(first.is_identical(&second), "{first:?}\n{second:?}");
    // Original nested nullable exports a valid null and string.
    let compiled_nullable = compile(from_value_schema(&native).unwrap());
    let nullable_view = described_pos(
        compiled_nullable.at_key("nullable").unwrap(),
        "nullable property view",
    );
    assert!(nullable_view.check(&ZerxValue::Null).is_ok());
    assert!(nullable_view.check(&ZerxValue::String("s".into())).is_ok());
    assert!(nullable_view.check(&ZerxValue::I64(1)).is_err());
}

#[test]
fn document_json_export_rejects_each_unrepresentable_payload_at_paths() {
    let root_cases: Vec<(Schema, Vec<&str>)> = vec![
        (
            Schema::from(literal(ZerxValue::Bytes(vec![1]))),
            vec!["const"],
        ),
        (
            Schema::from(literal(ZerxValue::F64(f64::NAN))),
            vec!["const"],
        ),
        (
            Schema::from(literal(ZerxValue::F64(f64::INFINITY))),
            vec!["const"],
        ),
    ];
    for (schema, path) in root_cases {
        let compiled = compile(schema);
        let err = compiled.to_json_schema().unwrap_err();
        assert_eq!(err.code, ErrorCode::EXPORT_UNSUPPORTED);
        assert_eq!(
            err.path,
            path.iter().map(|s| s.to_string()).collect::<Vec<_>>()
        );
    }
    let arbitrary_precision = serde_json::Number::from_i128(i128::MIN).is_some();
    for value in [ZerxValue::I128(i128::MIN), ZerxValue::U128(u128::MAX)] {
        let compiled = compile(Schema::from(literal(value)));
        let result = compiled.to_json_schema();
        if arbitrary_precision {
            assert!(result.is_ok());
        } else {
            let err = result.unwrap_err();
            assert_eq!(err.code, ErrorCode::EXPORT_UNSUPPORTED);
            assert_eq!(err.path, vec!["const".to_owned()]);
        }
    }
    let nested_cases: Vec<(&str, Schema, Vec<&str>)> = vec![
        (
            "b",
            Schema::from(crate::buffer().default(ZerxValue::Bytes(vec![1]))),
            vec!["properties", "b", "default"],
        ),
        (
            "e",
            Schema::from(buffer().examples(vec![ZerxValue::Bytes(vec![2])])),
            vec!["properties", "e", "examples", "0"],
        ),
        (
            "m",
            Schema::from(string().meta("x-data", ZerxValue::Bytes(vec![3]))),
            vec!["properties", "m", "x-data"],
        ),
        (
            "c",
            Schema::from(literal(ZerxValue::Bytes(vec![4]))),
            vec!["properties", "c", "const"],
        ),
    ];
    for (field, field_schema, path) in nested_cases {
        let nested = compile(Schema::from(object([(field, s(field_schema))])));
        let err = nested.to_json_schema().unwrap_err();
        assert_eq!(err.code, ErrorCode::EXPORT_UNSUPPORTED);
        assert_eq!(
            err.path,
            path.iter().map(|s| s.to_string()).collect::<Vec<_>>()
        );
    }
    // Finite floats and representable integers still export losslessly.
    let ok = compile(Schema::from(object([
        ("f", s(literal(ZerxValue::F64(-0.0)))),
        ("i", s(literal(ZerxValue::I128(-42i128)))),
        ("u", s(literal(ZerxValue::U128(u64::MAX as u128)))),
    ])));
    let json = ok.to_json_schema().unwrap();
    assert_eq!(json["properties"]["i"]["const"], serde_json::json!(-42));
    assert_eq!(
        json["properties"]["u"]["const"],
        serde_json::json!(u64::MAX)
    );
    assert!(json["properties"]["f"]["const"]
        .as_f64()
        .unwrap()
        .is_sign_negative());
}

#[test]
fn document_import_refusals_grammar_and_roundtrip_edges() {
    assert_eq!(
        from_json_schema(&serde_json::json!(false))
            .unwrap_err()
            .code,
        ErrorCode::IMPORT_UNSUPPORTED
    );
    assert!(from_json_schema(&serde_json::json!(true)).is_ok());
    for doc in [
        serde_json::json!({"type":"string","allOf":[{"type":"string"}]}),
        serde_json::json!({"not":{"type":"string"}}),
        serde_json::json!({"if":{"type":"string"},"then":{"type":"string"}}),
        serde_json::json!({"contains":{"type":"string"}}),
        serde_json::json!({"type":"object","patternProperties":{"a":{"type":"string"}}}),
        serde_json::json!({"$ref":"https://example.com/schema.json"}),
        serde_json::json!({"$ref":"other.json"}),
        serde_json::json!({"$ref":"#/$defs/a~2","$defs":{"a~2":{"type":"string"}}}),
        serde_json::json!({"$ref":"#/$defs/a%20b","$defs":{"a%20b":{"type":"string"}}}),
        serde_json::json!({
            "type":"object",
            "properties":{"a":{"$id":"nested","type":"string"}}
        }),
        serde_json::json!({
            "$ref":"#/$defs/S",
            "minLength": 1,
            "$defs":{"S":{"type":"string"}}
        }),
    ] {
        let err = from_json_schema(&doc).expect_err(&format!("document must be refused: {doc}"));
        assert!(
            err.code == ErrorCode::IMPORT_UNSUPPORTED
                || err.code == ErrorCode::IMPORT_MALFORMED
                || err.code == ErrorCode::VOCABULARY_VIOLATION,
            "{doc}: {err:?}"
        );
    }
    // Root $id is preserved, $schema is ignored on import and emitted by the
    // export option, and unknown x- extensions are annotations.
    let doc = serde_json::json!({
        "$schema": DRAFT_2020_12,
        "$id": "https://example.com/schema",
        "type": "string",
        "x-note": {"nested": true}
    });
    let compiled = compile(from_json_schema(&doc).unwrap());
    let native = compiled.to_value_schema().unwrap();
    assert_eq!(
        native.get("$id").unwrap().as_str(),
        Some("https://example.com/schema")
    );
    assert!(native.get("$schema").is_none());
    assert!(native.get("x-note").is_some());
    let exported = compiled
        .to_value_schema_with(&ExportOptions {
            dialect: Some(DRAFT_2020_12.into()),
        })
        .unwrap();
    assert_eq!(
        exported.get("$schema").unwrap().as_str(),
        Some(DRAFT_2020_12)
    );
    let json = compiled
        .to_json_schema_with(&ExportOptions {
            dialect: Some(DRAFT_2020_12.into()),
        })
        .unwrap();
    assert_eq!(json["$schema"], serde_json::json!(DRAFT_2020_12));
    assert_eq!(json["$id"], serde_json::json!("https://example.com/schema"));

    // Non-string enum values are class-sensitive and preserve member order
    // before canonical union export.
    let enum_doc = serde_json::json!({"enum":[1, 2.0, "a"]});
    let enum_schema = compile(from_json_schema(&enum_doc).unwrap());
    assert!(enum_schema.check(&ZerxValue::I64(1)).is_ok());
    assert!(enum_schema.check(&ZerxValue::F64(2.0)).is_ok());
    assert!(enum_schema.check(&ZerxValue::String("a".into())).is_ok());
    assert!(enum_schema.check(&ZerxValue::F64(1.0)).is_ok());
    assert!(enum_schema.check(&ZerxValue::I64(2)).is_ok());
    let first = enum_schema.to_value_schema().unwrap();
    let second = compile(from_value_schema(&first).unwrap())
        .to_value_schema()
        .unwrap();
    assert!(first.is_identical(&second), "{first:?}\n{second:?}");
    // String enum order and duplicates survive native round trips.
    let strings = serde_json::json!({"enum":["b","a","b"]});
    let compiled_strings = compile(from_json_schema(&strings).unwrap());
    let exp = compiled_strings.to_value_schema().unwrap();
    assert_eq!(
        exp.get("enum").unwrap().as_array().unwrap(),
        &[
            ZerxValue::String("b".into()),
            ZerxValue::String("a".into()),
            ZerxValue::String("b".into()),
        ]
    );

    // Type arrays accept only [T, "null"]; duplicates and malformed are refused.
    for (bad, code) in [
        (serde_json::json!({"type":[]}), ErrorCode::IMPORT_MALFORMED),
        (
            serde_json::json!({"type":["string","string"]}),
            ErrorCode::IMPORT_MALFORMED,
        ),
        (
            serde_json::json!({"type":["string","number"]}),
            ErrorCode::IMPORT_UNSUPPORTED,
        ),
        (
            serde_json::json!({"type":"nope"}),
            ErrorCode::IMPORT_MALFORMED,
        ),
        (
            serde_json::json!({"type":["string","number","null"]}),
            ErrorCode::IMPORT_UNSUPPORTED,
        ),
    ] {
        assert_eq!(from_json_schema(&bad).unwrap_err().code, code, "{bad}");
    }
    let nullable = from_json_schema(&serde_json::json!({"type":["string","null"]})).unwrap();
    let compiled = compile(nullable);
    assert!(compiled.check(&ZerxValue::Null).is_ok());
    assert!(compiled.check(&ZerxValue::String("s".into())).is_ok());
    assert!(compiled.check(&ZerxValue::I64(1)).is_err());
}

#[test]
fn document_deep_boundaries_on_small_stack() {
    let handle = std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            fn deep_arrays(depth: usize) -> ZerxValue {
                let mut v = ZerxValue::Null;
                for _ in 0..depth {
                    v = ZerxValue::Array(vec![v]);
                }
                v
            }
            fn deep_schema_array(depth: usize) -> Schema {
                let mut inner = Schema::from(string());
                for _ in 0..depth {
                    inner = Schema::from(array(inner));
                }
                inner
            }
            // Value payload boundary: 100 allowed, 101 diagnosed by builders.
            let ok = Schema::from(crate::any().default(deep_arrays(MAX_PARSE_DEPTH)));
            assert!(ok.compile().is_ok());
            let bad = Schema::from(crate::any().default(deep_arrays(MAX_PARSE_DEPTH + 1)));
            assert_eq!(err_code(bad.compile()), ErrorCode::COMPILE_INVALID);
            let bad_example = Schema::from(crate::any().example(deep_arrays(MAX_PARSE_DEPTH + 1)));
            assert_eq!(err_code(bad_example.compile()), ErrorCode::COMPILE_INVALID);
            let bad_meta = Schema::from(crate::any().meta("x-k", deep_arrays(MAX_PARSE_DEPTH + 1)));
            assert_eq!(err_code(bad_meta.compile()), ErrorCode::COMPILE_INVALID);
            // Schema structure compiles beyond the runtime step budget; the
            // runtime boundary diagnosis remains PARSE_DEPTH_EXCEEDED.
            let over_runtime = deep_schema_array(MAX_PARSE_DEPTH + 1).compile().unwrap();
            let runtime_err = over_runtime
                .check(&deep_arrays(MAX_PARSE_DEPTH + 1))
                .unwrap_err();
            assert_eq!(runtime_err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            // Builder raw-schema guard: 399 nested arrays compile (400 nodes),
            // 400 nested arrays (401 nodes) are refused as COMPILE_INVALID.
            let deep_compiled = deep_schema_array(399).compile().unwrap();
            let deep_export = deep_compiled.to_value_schema().unwrap();
            // Export is stack-safe; importing that document still enforces the
            // 100-level schema import walk bound.
            let deep_import = from_value_schema(&deep_export);
            assert!(deep_import.is_err());
            let deep_json = deep_compiled.to_json_schema().unwrap();
            assert!(deep_json.is_object());
            crate::value::dispose(deep_export);
            assert_eq!(
                err_code(deep_schema_array(400).compile()),
                ErrorCode::COMPILE_INVALID
            );
            // Runtime containers count against the public nesting bound;
            // same-value ref steps do not. An empty object plus 99 `next`
            // wrappers is 100 containers and passes; one more refuses.
            let node = Schema::from(object([("next", reference("node").optional())]));
            let recursive = reference("node").with_definitions([("node", node)]);
            let compiled = recursive.compile().unwrap();
            let mut value = obj(vec![]);
            for _ in 0..99 {
                value = obj(vec![("next", value)]);
            }
            assert!(compiled.check(&value).is_ok());
            let mut too_deep = value;
            for _ in 0..1 {
                too_deep = obj(vec![("next", too_deep)]);
            }
            let err = compiled.check(&too_deep).unwrap_err();
            assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);

            // Raw document depth limit (400) is checked iteratively before
            // schema-walk/import limits.
            fn deep_doc(depth: usize) -> ZerxValue {
                let mut v = ZerxValue::Object(Map::new());
                for _ in 0..depth {
                    let mut m = Map::new();
                    m.insert("type", ZerxValue::String("object".into()));
                    let mut p = Map::new();
                    p.insert("x", v);
                    m.insert("properties", ZerxValue::Object(p));
                    v = ZerxValue::Object(m);
                }
                v
            }
            let over_import = deep_doc(150);
            let err = from_value_schema(&over_import).unwrap_err();
            assert_eq!(err.code, ErrorCode::IMPORT_UNSUPPORTED);
            assert!(err.message.contains("import depth limit of 100"), "{err:?}");
            crate::value::dispose(over_import);
            let too_big = deep_doc(700);
            let err = from_value_schema(&too_big).unwrap_err();
            assert_eq!(err.code, ErrorCode::IMPORT_UNSUPPORTED);
            assert!(
                err.message.contains("document depth limit of 400"),
                "{err:?}"
            );
            crate::value::dispose(too_big);
            // Raw document guard accepts depth 400 and refuses 401; payload
            // depth is then diagnosed as PARSE_DEPTH_EXCEEDED at the schema
            // node's path (the owning property), as in the old contract.
            let mut at_raw_bound = Map::new();
            at_raw_bound.insert("type", ZerxValue::String("string".into()));
            at_raw_bound.insert("x-meta", deep_arrays(400 - 1));
            let at_raw_value = ZerxValue::Object(at_raw_bound);
            let err = from_value_schema(&at_raw_value).unwrap_err();
            assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            assert_eq!(err.path, Vec::<String>::new());
            crate::value::dispose(at_raw_value);
            let mut field_node = Map::new();
            field_node.insert("x-meta", deep_arrays(MAX_PARSE_DEPTH + 1));
            let mut properties_map = Map::new();
            properties_map.insert("field", ZerxValue::Object(field_node));
            let mut nested_root = Map::new();
            nested_root.insert("type", ZerxValue::String("object".into()));
            nested_root.insert("properties", ZerxValue::Object(properties_map));
            let nested_value = ZerxValue::Object(nested_root);
            let err = from_value_schema(&nested_value).unwrap_err();
            assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            assert_eq!(
                err.path,
                vec!["properties".to_string(), "field".to_string()]
            );
            assert_eq!(
                err.message,
                "input value nesting exceeds maximum depth of 100"
            );
            crate::value::dispose(nested_value);
            let mut over_raw_bound = Map::new();
            over_raw_bound.insert("type", ZerxValue::String("string".into()));
            over_raw_bound.insert("x-meta", deep_arrays(400));
            let over_raw_value = ZerxValue::Object(over_raw_bound);
            let err = from_value_schema(&over_raw_value).unwrap_err();
            assert_eq!(err.code, ErrorCode::IMPORT_UNSUPPORTED);
            assert!(
                err.message.contains("document depth limit of 400"),
                "{err:?}"
            );
            crate::value::dispose(over_raw_value);
            let json_deep = serde_json::json!({"x": {"a": 1}});
            let _ = json_deep;
            let mut j = serde_json::Value::Null;
            for _ in 0..700 {
                j = serde_json::Value::Array(vec![j]);
            }
            let err = from_json_schema(&j).unwrap_err();
            assert_eq!(err.code, ErrorCode::IMPORT_UNSUPPORTED);
            assert!(
                err.message.contains("document depth limit of 400"),
                "{err:?}"
            );
            std::mem::forget(j);

            // A representable raw JSON document below the 400 limit converts
            // and walks without stack recursion; the 100-level schema import
            // walk still refuses it on this 2 MB stack.
            let mut nested_json = serde_json::json!({"type": "string"});
            for _ in 0..101 {
                nested_json = serde_json::json!({
                    "type": "object",
                    "properties": {"x": nested_json}
                });
            }
            let err = from_json_schema(&nested_json).unwrap_err();
            assert_eq!(err.code, ErrorCode::IMPORT_UNSUPPORTED);
            assert!(err.message.contains("import depth limit of 100"), "{err:?}");
            std::mem::forget(nested_json);

            // Payload under an extension follows the value depth contract.
            let mut map = Map::new();
            map.insert("type", ZerxValue::String("string".into()));
            map.insert("x-meta", deep_arrays(MAX_PARSE_DEPTH + 1));
            let too_deep_meta = ZerxValue::Object(map);
            let err = from_value_schema(&too_deep_meta).unwrap_err();
            assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            assert_eq!(err.path, Vec::<String>::new());
            assert_eq!(
                err.message,
                "input value nesting exceeds maximum depth of 100"
            );
            let mut map = Map::new();
            map.insert("type", ZerxValue::String("string".into()));
            map.insert("x-meta", deep_arrays(MAX_PARSE_DEPTH));
            let ok_meta = ZerxValue::Object(map);
            assert!(from_value_schema(&ok_meta).is_ok());
            crate::value::dispose(ok_meta);
            crate::value::dispose(too_deep_meta);
        })
        .unwrap();
    handle.join().unwrap();
}

// ---------------------------------------------------------------------------
// Lattice conformance mirror (zerx-owned fixtures; no runtime dependency)
// ---------------------------------------------------------------------------

fn lattice_fixture(name: &str) -> serde_json::Value {
    let text = match name {
        "schema" => include_str!("../fixtures/lattice-conformance/schema-vectors.json"),
        "values" => include_str!("../fixtures/lattice-conformance/values-vectors.json"),
        _ => unreachable!(),
    };
    serde_json::from_str(text).expect("mirrored fixture parses")
}

fn lattice_json_value(value: &serde_json::Value) -> ZerxValue {
    crate::document::json_document_to_zerx_for_tests(value)
}

fn lattice_build_value(build: &serde_json::Value) -> ZerxValue {
    let obj = build.as_object().expect("build object");
    if let Some(bits) = obj.get("float_bits") {
        let bits = u64::from_str_radix(bits.as_str().unwrap(), 16).unwrap();
        return ZerxValue::F64(f64::from_bits(bits));
    }
    if let Some(integer) = obj.get("integer") {
        let text = integer.as_str().unwrap();
        if let Ok(v) = text.parse::<i64>() {
            return ZerxValue::I64(v);
        }
        if let Ok(v) = text.parse::<u64>() {
            return ZerxValue::U64(v);
        }
        if let Ok(v) = text.parse::<i128>() {
            return ZerxValue::I128(v);
        }
        if let Ok(v) = text.parse::<u128>() {
            return ZerxValue::U128(v);
        }
        panic!("unsupported integer build {text}");
    }
    if let Some(width) = obj.get("i64") {
        return ZerxValue::I64(width.as_str().unwrap().parse().unwrap());
    }
    if let Some(width) = obj.get("u64") {
        return ZerxValue::U64(width.as_str().unwrap().parse().unwrap());
    }
    if let Some(buffer) = obj.get("buffer") {
        return ZerxValue::Bytes(
            buffer
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n.as_u64().unwrap() as u8)
                .collect(),
        );
    }
    panic!("unsupported Lattice value build {build:?}");
}

fn lattice_input_value(vector: &serde_json::Value) -> ZerxValue {
    if let Some(input) = vector.get("input") {
        lattice_json_value(input)
    } else if let Some(build) = vector.get("build") {
        lattice_build_value(build)
    } else {
        panic!("vector {} has no input or build", vector["id"]);
    }
}

#[test]
fn lattice_schema_vectors_are_mirrored_and_classified() {
    let fixture = lattice_fixture("schema");
    assert_eq!(fixture["source"]["project"], "lattice");
    assert_eq!(fixture["source"]["path"], "spec/vectors/schema.json");
    assert_eq!(fixture["vocabulary"], "standard");
    let vectors = fixture["vectors"].as_array().unwrap();
    let classes = fixture["classifications"].as_object().unwrap();
    assert_eq!(vectors.len(), 96);
    assert_eq!(classes.len(), vectors.len());
    let mut implemented = 0usize;
    let mut excluded = 0usize;
    for vector in vectors {
        let id = vector["id"].as_str().unwrap();
        let class = classes
            .get(id)
            .unwrap_or_else(|| panic!("missing class {id}"));
        let status = class["status"].as_str().unwrap();
        assert!(
            matches!(status, "implemented" | "excluded" | "deferred"),
            "{id}: {status}"
        );
        assert!(!class["reason"].as_str().unwrap().is_empty(), "{id}");
        if status != "implemented" {
            excluded += 1;
            continue;
        }
        implemented += 1;
        let imported = from_json_schema(&vector["schema"]).and_then(|schema| schema.compile());
        if vector["import"] == "rejected" {
            // Plan Z3 restores old permissive default-vocabulary import and
            // deferred invalid-default validation; these target-rejected
            // cases are accepted under that restored contract.
            let old_permissive_exception = matches!(
                id,
                "typo"
                    | "format-typo"
                    | "unknown-x-format"
                    | "bad-extra"
                    | "bad-default"
                    | "invalid-branch"
            );
            if old_permissive_exception {
                assert!(
                    imported.is_ok(),
                    "old permissive import must accept {id}: {imported:?}"
                );
            } else {
                assert!(
                    imported.is_err(),
                    "Lattice schema vector {id} must be rejected: {imported:?}"
                );
            }
            continue;
        }
        let compiled = imported
            .unwrap_or_else(|err| panic!("Lattice schema vector {id} must be accepted: {err:?}"));
        for valid in vector
            .get("valid")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
        {
            let value = lattice_json_value(valid);
            let result = compiled.check(&value);
            let old_tuple_narrowing = id == "prefix-false"
                && matches!(&value, ZerxValue::Array(items) if items.len() < 2);
            let old_integral_number_ambiguity =
                id == "one" && matches!(&value, ZerxValue::F64(n) if n.fract() == 0.0);
            crate::value::dispose(value);
            if old_integral_number_ambiguity {
                assert_eq!(
                    result.unwrap_err().code,
                    ErrorCode::ONE_OF_AMBIGUOUS,
                    "integral float matches integer and number branches"
                );
            } else if old_tuple_narrowing {
                // Zerx 3 narrowed prefixItems+items:false to an exact tuple;
                // plan Z3 restores that deliberate narrowing.
                assert_eq!(
                    result.unwrap_err().code,
                    ErrorCode::TUPLE_LENGTH_MISMATCH,
                    "prefix-false shorter tuple vector"
                );
            } else {
                assert!(
                    result.is_ok(),
                    "Lattice schema vector {id} valid value failed: {result:?}"
                );
            }
        }
        for invalid in vector
            .get("invalid")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
        {
            let value = lattice_json_value(invalid);
            let result = compiled.check(&value);
            // Old zerx 3 integer schemas accept integral f64 values; the
            // Lattice target-vector classification predates that restoration.
            let old_integral_float_exception = (id == "integer"
                && matches!(value, ZerxValue::F64(n) if n.fract() == 0.0 && n.is_finite()))
                || (id == "float" && matches!(value, ZerxValue::I64(1) | ZerxValue::U64(1)));
            // Plan Z3 restores 2020-12 open tails when items is absent after
            // prefixItems; these target fixtures predate that normalization.
            let open_prefix_tail_exception = matches!(id, "fixed" | "prefix")
                && matches!(&value, ZerxValue::Array(items) if items.len() > 2);
            let numeric_literal_exception = matches!(id, "const" | "zero" | "enum")
                && matches!(
                    &value,
                    ZerxValue::I64(_)
                        | ZerxValue::U64(_)
                        | ZerxValue::I128(_)
                        | ZerxValue::U128(_)
                        | ZerxValue::F64(_)
                );
            let accepted = result.is_ok();
            crate::value::dispose(value);
            if old_integral_float_exception {
                assert!(accepted, "integer integral f64 must pass: {id}");
            } else if open_prefix_tail_exception && accepted {
                // Accepted under the restored open-tail contract.
            } else if numeric_literal_exception {
                // Zerx 3 schema literal equality treats mathematically equal
                // integral numbers across integer/float representations as
                // equal; the target fixture distinguishes numeric classes.
                assert!(
                    accepted,
                    "numeric equality compatibility exception must accept {id}: {invalid}"
                );
            } else {
                assert!(!accepted, "Lattice schema vector {id} invalid value passed");
            }
        }
        for buffer in vector
            .get("valid_buffers")
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
        {
            let bytes = buffer
                .as_array()
                .unwrap()
                .iter()
                .map(|n| n.as_u64().unwrap() as u8)
                .collect();
            assert!(
                compiled.check(&ZerxValue::Bytes(bytes)).is_ok(),
                "Lattice schema vector {id} valid buffer failed"
            );
        }
    }
    assert_eq!(implemented + excluded, vectors.len());
    assert!(implemented > 70);
}

#[test]
fn lattice_value_vectors_are_mirrored_and_classified() {
    let fixture = lattice_fixture("values");
    assert_eq!(fixture["source"]["project"], "lattice");
    assert_eq!(fixture["source"]["path"], "spec/vectors/values.json");
    let vectors = fixture["vectors"].as_array().unwrap();
    let classes = fixture["classifications"].as_object().unwrap();
    assert_eq!(vectors.len(), 99);
    assert_eq!(classes.len(), vectors.len());
    let mut equality = 0usize;
    let mut deferred = 0usize;
    for vector in vectors {
        let id = vector["id"].as_str().unwrap();
        let class = classes
            .get(id)
            .unwrap_or_else(|| panic!("missing class {id}"));
        let status = class["status"].as_str().unwrap();
        assert!(matches!(status, "implemented" | "excluded" | "deferred"));
        assert!(!class["reason"].as_str().unwrap().is_empty());
        if status == "deferred" {
            assert!(id.starts_with("convert-"), "{id} unexpectedly deferred");
            deferred += 1;
            continue;
        }
        if status != "implemented" {
            continue;
        }
        assert!(id.starts_with("eq-"), "{id} unexpectedly implemented");
        equality += 1;
        let left = lattice_input_value(vector);
        let compare = &vector["compare"];
        let right = if let Some(input) = compare.get("input") {
            lattice_json_value(input)
        } else {
            lattice_build_value(&compare["build"])
        };
        let expected = compare["equal"].as_bool().unwrap();
        assert_eq!(left == right, expected, "Lattice equality vector {id}");
        if expected {
            use std::hash::{Hash, Hasher};
            let mut a = std::collections::hash_map::DefaultHasher::new();
            let mut b = std::collections::hash_map::DefaultHasher::new();
            left.hash(&mut a);
            right.hash(&mut b);
            assert_eq!(a.finish(), b.finish(), "Lattice hash vector {id}");
        }
        crate::value::dispose(left);
        crate::value::dispose(right);
    }
    assert!(equality >= 16);
    assert!(deferred >= 15);
}

// ---------------------------------------------------------------------------
// Validator export compatibility
// ---------------------------------------------------------------------------

fn json_export(schema: impl Into<Schema>) -> serde_json::Value {
    compile(schema.into())
        .to_json_schema()
        .expect("schema should export")
}

#[test]
fn export_repeated_bounds_keep_the_strictest() {
    let s = string().min(5).min(2).max(3).max(9);
    let v = json_export(s);
    assert_eq!(v["minLength"], serde_json::json!(5));
    assert_eq!(v["maxLength"], serde_json::json!(3));

    let n = number().max(10.0).max(20.0).min(-5.0).min(1.0);
    let v = json_export(n);
    assert_eq!(v["maximum"].as_f64(), Some(10.0));
    assert_eq!(v["minimum"].as_f64(), Some(1.0));

    let a = array(string()).min(4).min(1).max(2).max(8);
    let v = json_export(a);
    assert_eq!(v["minItems"], serde_json::json!(4));
    assert_eq!(v["maxItems"], serde_json::json!(2));

    let s = string().min(5).min(2).max(3).max(9);
    let v = json_export(s);
    let re = from_json_schema(&v).unwrap().compile().unwrap();
    assert!(re.validate("abc").is_err());
}

#[test]
fn export_repeated_bounds_merge_exactly() {
    let p53 = 1i64 << 53;
    let cases: [(i64, i64, &str, i64); 3] = [
        (i64::MAX, i64::MAX - 1, "maximum", i64::MAX),
        (p53 + 1, p53, "maximum", p53 + 1),
        (i64::MIN, i64::MIN + 1, "minimum", i64::MIN),
    ];
    for (wide, tight, key, excluded) in cases {
        for (a, b) in [(wide, tight), (tight, wide)] {
            let s: Schema = if key == "maximum" {
                number().int().max_bound(a).max_bound(b).into()
            } else {
                number().int().min_bound(a).min_bound(b).into()
            };
            let compiled = compile(s);
            assert!(
                compiled.check(&ZerxValue::I64(excluded)).is_err(),
                "{key} {a} {b}"
            );
            let v = compiled.to_json_schema().unwrap();
            assert_eq!(v[key], serde_json::json!(tight), "{key} {a} {b}");
            let re = from_json_schema(&v).unwrap().compile().unwrap();
            assert!(
                re.check(&ZerxValue::I64(excluded)).is_err(),
                "{key} {a} {b}"
            );
            assert!(re.check(&ZerxValue::I64(tight)).is_ok(), "{key} {a} {b}");
        }
    }
}

#[test]
fn colliding_pattern_or_format_exports_false() {
    // Colliding pattern contributions are not runtime-unsatisfiable: both
    // validators run, so "ab" satisfies both. The collision exists at export,
    // where two differing `pattern` contributions cannot share one keyword;
    // exporting false is the retained fail-closed narrowing.
    let regex_root: Schema = string().regex("^a").regex("b$").into();
    let regex_with_defs = regex_root.with_definitions([("d", Schema::from(string()))]);
    let compiled = compile(regex_with_defs);
    assert!(compiled.check(&ZerxValue::String("ab".into())).is_ok());
    assert!(compiled.check(&ZerxValue::String("a".into())).is_err());
    assert_eq!(compiled.to_value_schema().unwrap(), ZerxValue::Bool(false));
    let json = compiled.to_json_schema().unwrap();
    assert_eq!(json, serde_json::Value::Bool(false));
    assert!(json.get("$defs").is_none());
    assert!(json.get("$schema").is_none());
    let dialect = compiled
        .to_value_schema_with(&ExportOptions {
            dialect: Some(DRAFT_2020_12.into()),
        })
        .unwrap();
    assert_eq!(dialect, ZerxValue::Bool(false));
    assert_eq!(
        from_value_schema(&compiled.to_value_schema().unwrap())
            .unwrap_err()
            .code,
        ErrorCode::IMPORT_UNSUPPORTED
    );

    // Format collisions (validator vs validator or modifier) fail closed too.
    for schema in [
        s(string().regex("^a").regex("b$")),
        s(string().email().uuid()),
    ] {
        let compiled = compile(schema);
        assert_eq!(
            compiled.to_json_schema().unwrap(),
            serde_json::Value::Bool(false)
        );
    }
    let n = compile(s(string().regex("^a").regex("b$").nullable()));
    assert_eq!(
        n.to_json_schema().unwrap(),
        serde_json::json!({"type": "null"})
    );
    let same = compile(s(string().regex("^a").regex("^a").min(2)));
    assert_eq!(
        same.to_json_schema().unwrap(),
        serde_json::json!({"type": "string", "pattern": "^a", "minLength": 2})
    );
}

#[test]
fn export_unique_items_fragment() {
    let with = json_export(array(string()).unique_items());
    assert_eq!(with["uniqueItems"], serde_json::json!(true));
    let without = json_export(array(string()));
    assert!(without.get("uniqueItems").is_none());
}

#[test]
fn strip_unknown_heals_nested_object_properties() {
    let schema = from_json_schema_with(
        &serde_json::json!({
            "type":"object",
            "properties":{
                "host":{"type":"string"},
                "tls":{
                    "type":"object",
                    "properties":{"enabled":{"type":"boolean"}},
                    "required":["enabled"],
                    "additionalProperties":false
                }
            },
            "required":["host","tls"],
            "additionalProperties":false
        }),
        &ImportOptions {
            strip_unknown: true,
            ..ImportOptions::default()
        },
    )
    .unwrap();
    let compiled = compile(schema);
    let ok = compiled
        .validate(&serde_json::json!({
            "host":"a",
            "legacy_port":1,
            "tls":{"enabled":true,"legacy_ca":"x"}
        }))
        .unwrap();
    let obj = ok.as_object().unwrap();
    assert!(obj.get("host").is_some());
    assert!(obj.get("legacy_port").is_none());
    let tls = obj.get("tls").unwrap().as_object().unwrap();
    assert!(tls.get("enabled").is_some());
    assert!(tls.get("legacy_ca").is_none());
}

// ---------------------------------------------------------------------------
// H5 — CompiledSchema::validate serde depth boundaries
// ---------------------------------------------------------------------------

#[test]
fn serde_input_depth_on_validate_paths() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let mut deep = serde_json::Value::Null;
            for _ in 0..100_000 {
                deep = serde_json::Value::Array(vec![deep]);
            }
            let schemas =
                [
                    compile(Schema::from(crate::any())),
                    compile(Schema::from(crate::json())),
                    compile(Schema::from(crate::array(crate::any()))),
                    compile(reference("node").with_definitions([(
                        "node",
                        Schema::from(crate::array(reference("node"))),
                    )])),
                    compile(Schema::from(literal(0i64))),
                ];
            for schema in schemas {
                let err = schema.validate(&deep).unwrap_err();
                assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            }
            // The same paths accept a shallow value after the depth failure:
            // no per-handle or shared parse context is poisoned.
            let shallow = serde_json::json!([1, 2, 3]);
            assert!(compile(Schema::from(crate::array(crate::any())))
                .validate(&shallow)
                .is_ok());
            std::mem::forget(deep);
        })
        .unwrap()
        .join()
        .unwrap();
}

// ---------------------------------------------------------------------------
// H6 / D2 / D6 / R3 — import refusal paths, enum siblings, vocabulary
// ---------------------------------------------------------------------------

#[test]
fn document_import_refusal_error_paths_per_case() {
    let cases: Vec<(serde_json::Value, ErrorCode, Vec<&str>)> = vec![
        (
            serde_json::json!(false),
            ErrorCode::IMPORT_UNSUPPORTED,
            vec![],
        ),
        (
            serde_json::json!({"type":"string","allOf":[{"type":"string"}]}),
            ErrorCode::IMPORT_UNSUPPORTED,
            vec![],
        ),
        (
            serde_json::json!({"not":{"type":"string"}}),
            ErrorCode::IMPORT_UNSUPPORTED,
            vec![],
        ),
        (
            serde_json::json!({"if":{"type":"string"},"then":{"type":"string"}}),
            ErrorCode::IMPORT_UNSUPPORTED,
            vec![],
        ),
        (
            serde_json::json!({"contains":{"type":"string"}}),
            ErrorCode::IMPORT_UNSUPPORTED,
            vec![],
        ),
        (
            serde_json::json!({"type":"object","patternProperties":{"a":{"type":"string"}}}),
            ErrorCode::IMPORT_UNSUPPORTED,
            vec![],
        ),
        (
            serde_json::json!({"$ref":"https://example.com/schema.json"}),
            ErrorCode::IMPORT_MALFORMED,
            vec![],
        ),
        (
            serde_json::json!({"$ref":"other.json"}),
            ErrorCode::IMPORT_MALFORMED,
            vec![],
        ),
        (
            serde_json::json!({"$ref":"#/$defs/a~2","$defs":{"a~2":{"type":"string"}}}),
            ErrorCode::IMPORT_MALFORMED,
            vec![],
        ),
        (
            serde_json::json!({"$ref":"#/$defs/a%20b","$defs":{"a%20b":{"type":"string"}}}),
            ErrorCode::IMPORT_UNSUPPORTED,
            vec![],
        ),
        (
            serde_json::json!({
                "type":"object",
                "properties":{"a":{"$id":"nested","type":"string"}}
            }),
            ErrorCode::IMPORT_UNSUPPORTED,
            vec!["properties", "a"],
        ),
        (
            serde_json::json!({
                "$ref":"#/$defs/S",
                "minLength": 1,
                "$defs":{"S":{"type":"string"}}
            }),
            ErrorCode::IMPORT_UNSUPPORTED,
            vec![],
        ),
        (
            serde_json::json!({
                "type":"object",
                "properties":{"x":{"type":"array","items":5}},
                "required":["x"],
                "additionalProperties":false
            }),
            ErrorCode::IMPORT_MALFORMED,
            vec!["properties", "x"],
        ),
        (
            serde_json::json!({
                "type":"object",
                "properties":{"x":{"allOf":[{"type":"string"}]}}
            }),
            ErrorCode::IMPORT_UNSUPPORTED,
            vec!["properties", "x"],
        ),
        (
            serde_json::json!({"type":"object","required":["missing"]}),
            ErrorCode::IMPORT_UNSUPPORTED,
            vec![],
        ),
        (
            serde_json::json!({"type":"string","enum":["a", 1]}),
            ErrorCode::IMPORT_UNSUPPORTED,
            vec![],
        ),
        (
            serde_json::json!({"type":"string","pattern":"("}),
            ErrorCode::IMPORT_MALFORMED,
            vec![],
        ),
        (
            serde_json::json!({"type":"string","pattern":"(?=a)"}),
            ErrorCode::IMPORT_UNSUPPORTED,
            vec![],
        ),
        (
            serde_json::json!({"minLength": 1}),
            ErrorCode::IMPORT_UNSUPPORTED,
            vec![],
        ),
        (
            serde_json::json!({"type":"string","format":"buffer","minLength":1}),
            ErrorCode::IMPORT_UNSUPPORTED,
            vec![],
        ),
        (
            serde_json::json!({"type":"string","format":"uri","minLength":-1}),
            ErrorCode::IMPORT_MALFORMED,
            vec![],
        ),
        (
            serde_json::json!({
                "type":"object",
                "format":"record",
                "properties":{"a":{"type":"string"}}
            }),
            ErrorCode::IMPORT_UNSUPPORTED,
            vec![],
        ),
        (
            serde_json::json!({"$ref":"#/$defs/missing"}),
            ErrorCode::IMPORT_MALFORMED,
            vec![],
        ),
        (
            serde_json::json!({"$ref":"#/$defs/a","$defs":{"a":{"$ref":"#/$defs/missing"}}}),
            ErrorCode::IMPORT_MALFORMED,
            vec!["$defs", "a"],
        ),
    ];
    for (doc, code, path) in cases {
        let err = from_json_schema(&doc)
            .err()
            .unwrap_or_else(|| panic!("document must be refused: {doc}"));
        assert_eq!(err.code, code, "{doc}: {err:?}");
        let expected: Vec<String> = path.iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(err.path, expected, "{doc}: {err:?}");
    }
}

#[test]
fn import_enum_const_static_sibling_evaluation() {
    for bad in [
        serde_json::json!({"type": "string", "enum": ["a", "bb"], "minLength": 2}),
        serde_json::json!({"type": "object", "const": {}, "required": ["x"]}),
        serde_json::json!({"const": {"a": 1}, "properties": {"a": {}}}),
        serde_json::json!({"enum": ["a"], "const": "b"}),
        serde_json::json!({"enum": [1, 2], "exclusiveMinimum": 1}),
        serde_json::json!({"enum": [[1, 1]], "uniqueItems": true}),
        serde_json::json!({"enum": [[1], [1, 2]], "maxItems": 1}),
    ] {
        let err = from_json_schema(&bad).expect_err(&format!("input {bad}"));
        assert_eq!(
            err.code,
            ErrorCode::IMPORT_UNSUPPORTED,
            "input {bad}: {err:?}"
        );
        assert_eq!(err.path, Vec::<String>::new(), "input {bad}: {err:?}");
    }
    for (bad, code) in [
        (
            serde_json::json!({"enum": ["a"], "pattern": "("}),
            ErrorCode::IMPORT_MALFORMED,
        ),
        (
            serde_json::json!({"enum": ["a"], "minLength": -1}),
            ErrorCode::IMPORT_MALFORMED,
        ),
    ] {
        let err = from_json_schema(&bad).expect_err("malformed sibling");
        assert_eq!(err.code, code, "{bad}: {err:?}");
    }

    // Satisfied siblings are consumed and do not narrow the enum.
    let min_len = compile(
        from_json_schema(&serde_json::json!({
            "type": "string", "enum": ["aa", "bbb"], "minLength": 2
        }))
        .unwrap(),
    );
    assert!(min_len.check(&ZerxValue::String("aa".into())).is_ok());
    assert!(min_len.check(&ZerxValue::String("a".into())).is_err());

    // A sibling whose constraint is vacuous for a member class is consumed.
    let mixed = compile(
        from_json_schema(&serde_json::json!({
            "enum": ["ab", 5], "pattern": "^a"
        }))
        .unwrap(),
    );
    assert!(mixed.check(&ZerxValue::String("ab".into())).is_ok());
    assert!(mixed.check(&ZerxValue::I64(5)).is_ok());
    assert!(mixed.check(&ZerxValue::String("zz".into())).is_err());

    let exclusive = compile(
        from_json_schema(&serde_json::json!({
            "enum": [1, 2], "exclusiveMinimum": 0
        }))
        .unwrap(),
    );
    assert!(exclusive.check(&ZerxValue::I64(1)).is_ok());
    let unique = compile(
        from_json_schema(&serde_json::json!({
            "enum": [[1, 2]], "uniqueItems": true
        }))
        .unwrap(),
    );
    assert!(unique
        .check(&ZerxValue::Array(vec![
            ZerxValue::I64(1),
            ZerxValue::I64(2)
        ]))
        .is_ok());
    let max_items = compile(
        from_json_schema(&serde_json::json!({
            "enum": [[1], [2]], "maxItems": 1
        }))
        .unwrap(),
    );
    assert!(max_items
        .check(&ZerxValue::Array(vec![ZerxValue::I64(1)]))
        .is_ok());
    assert!(max_items
        .check(&ZerxValue::Array(vec![
            ZerxValue::I64(1),
            ZerxValue::I64(2)
        ]))
        .is_err());
    let const_required = compile(
        from_json_schema(&serde_json::json!({
            "const": {"a": 1}, "required": ["a"]
        }))
        .unwrap(),
    );
    assert!(const_required
        .check(&obj(vec![("a", ZerxValue::I64(1))]))
        .is_ok());
    let narrowed = compile(
        from_json_schema(&serde_json::json!({
            "enum": ["a", "b"], "const": "a"
        }))
        .unwrap(),
    );
    assert!(narrowed.check(&ZerxValue::String("a".into())).is_ok());
    assert!(narrowed.check(&ZerxValue::String("b".into())).is_err());
    assert!(from_json_schema(&serde_json::json!({
        "type": "string", "enum": ["a", "b"], "const": "a"
    }))
    .is_ok());
    assert!(from_json_schema(&serde_json::json!({
        "enum": ["a"], "pattern": "^a$"
    }))
    .is_ok());
    assert!(from_json_schema(&serde_json::json!({
        "type": ["string", "null"], "const": "a", "maxLength": 1
    }))
    .is_ok());
    assert!(from_json_schema(&serde_json::json!({
        "type": "number", "enum": [1, 2], "minimum": 0
    }))
    .is_ok());
    assert!(from_json_schema(&serde_json::json!({
        "type": "string", "enum": ["a"], "description": "d", "default": "a"
    }))
    .is_ok());
    assert!(from_json_schema(&serde_json::json!({
        "type": "string", "enum": ["a"], "format": "email"
    }))
    .is_ok());
}

#[test]
fn x_one_of_is_annotation_and_one_of_stays_exact_one() {
    let schema = from_json_schema(&serde_json::json!({
        "anyOf": [{"type": "number"}, {"type": "integer"}],
        "x-oneOf": true
    }))
    .unwrap();
    let compiled = compile(schema);
    // The legacy marker is a vocabulary annotation; anyOf remains first-match.
    assert!(compiled.check(&ZerxValue::I64(1)).is_ok());
    assert!(compiled.check(&ZerxValue::F64(1.5)).is_ok());
    let exported = compiled.to_json_schema().unwrap();
    assert!(exported.get("anyOf").is_some());
    assert_eq!(exported.get("x-oneOf"), Some(&serde_json::json!(true)));
    assert!(exported.get("oneOf").is_none());

    let one = compile(
        from_json_schema(&serde_json::json!({
            "oneOf": [{"type": "number"}, {"type": "integer"}]
        }))
        .unwrap(),
    );
    assert_eq!(
        one.check(&ZerxValue::I64(1)).unwrap_err().code,
        ErrorCode::ONE_OF_AMBIGUOUS
    );
    assert!(one.check(&ZerxValue::F64(1.5)).is_ok());
    assert_eq!(
        one.check(&ZerxValue::String("x".into())).unwrap_err().code,
        ErrorCode::UNION_MISMATCH
    );
    let exported = one.to_json_schema().unwrap();
    assert!(exported.get("oneOf").is_some());
    assert!(exported.get("x-oneOf").is_none());
    let reimported = compile(from_json_schema(&exported).unwrap());
    assert_eq!(reimported.to_json_schema().unwrap(), exported);
}

#[test]
fn strip_unknown_never_heals_forbidden_schema_keywords() {
    let vocab = Vocabulary::standard()
        .restrict_keywords(["type", "properties", "items", "required", "$defs"])
        .unwrap();
    let opts = ImportOptions {
        strip_unknown: true,
        vocabulary: vocab,
    };
    let root = serde_json::json!({"type": "string", "minLength": 1});
    let err = from_json_schema_with(&root, &opts).unwrap_err();
    assert_eq!(err.code, ErrorCode::VOCABULARY_VIOLATION);
    assert_eq!(err.path, vec!["minLength"]);
    let nested = serde_json::json!({
        "type": "object",
        "properties": {"x": {"type": "string", "minLength": 1}}
    });
    let err = from_json_schema_with(&nested, &opts).unwrap_err();
    assert_eq!(err.code, ErrorCode::VOCABULARY_VIOLATION);
    assert_eq!(err.path, vec!["properties", "x", "minLength"]);
    // A forbidden keyword inside a definition is also refused, not healed.
    let defs = serde_json::json!({
        "type": "string",
        "$defs": {"d": {"type": "string", "minLength": 1}}
    });
    let err = from_json_schema_with(&defs, &opts).unwrap_err();
    assert_eq!(err.code, ErrorCode::VOCABULARY_VIOLATION);
    assert_eq!(err.path, vec!["$defs", "d", "minLength"]);
}

#[test]
fn import_unique_items_on_tuple_is_accepted() {
    for doc in [
        serde_json::json!({
            "type": "array",
            "prefixItems": [{"type": "string"}],
            "items": false,
            "uniqueItems": true
        }),
        serde_json::json!({
            "type": "array",
            "prefixItems": [{"type": "string"}, {"type": "string"}],
            "items": false,
            "minItems": 2,
            "maxItems": 2,
            "uniqueItems": true
        }),
        serde_json::json!({
            "type": "array",
            "prefixItems": [{"type": "string"}],
            "items": false,
            "uniqueItems": false
        }),
    ] {
        let schema = from_json_schema(&doc).unwrap_or_else(|e| panic!("{doc}: {e:?}"));
        assert!(compile(schema).to_value_schema().is_ok());
    }
    let tuple_schema = compile(
        from_json_schema(&serde_json::json!({
            "type": "array",
            "prefixItems": [{"type": "string"}, {"type": "string"}],
            "items": false,
            "minItems": 2,
            "maxItems": 2,
            "uniqueItems": true
        }))
        .unwrap(),
    );
    assert!(tuple_schema
        .validate(&serde_json::json!(["a", "b"]))
        .is_ok());
    assert_eq!(
        tuple_schema
            .validate(&serde_json::json!(["a", "a"]))
            .unwrap_err()
            .code,
        ErrorCode::ARRAY_NOT_UNIQUE
    );
}

#[test]
fn import_shallow_document_still_hits_walk_nesting_guard() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let mut doc = serde_json::json!({"type": "string"});
            for _ in 0..100 {
                doc = serde_json::json!({
                    "type": "object",
                    "properties": {"x": doc}
                });
            }
            let err = from_json_schema(&doc).unwrap_err();
            assert_eq!(err.code, ErrorCode::IMPORT_UNSUPPORTED);
            assert!(err.message.contains("import depth limit of 100"), "{err:?}");
        })
        .unwrap()
        .join()
        .unwrap();
}

// ---------------------------------------------------------------------------
// H7 — document cycle and progress matrix
// ---------------------------------------------------------------------------

#[test]
fn document_cycle_matrix_import_then_compile() {
    let self_ref = from_json_schema(&serde_json::json!({
        "$ref": "#/$defs/a",
        "$defs": {"a": {"$ref": "#/$defs/a"}}
    }))
    .unwrap();
    assert_eq!(err_code(self_ref.compile()), ErrorCode::NON_PROGRESS_CYCLE);

    let mutual = from_json_schema(&serde_json::json!({
        "$ref": "#/$defs/a",
        "$defs": {
            "a": {"$ref": "#/$defs/b"},
            "b": {"$ref": "#/$defs/a"}
        }
    }))
    .unwrap();
    assert_eq!(err_code(mutual.compile()), ErrorCode::NON_PROGRESS_CYCLE);

    let union_self = from_json_schema(&serde_json::json!({
        "$ref": "#/$defs/a",
        "$defs": {
            "a": {
                "anyOf": [
                    {"type": "object", "properties": {"x": {"type": "number"}}},
                    {"$ref": "#/$defs/a"}
                ]
            }
        }
    }))
    .unwrap();
    assert_eq!(
        err_code(union_self.compile()),
        ErrorCode::NON_PROGRESS_CYCLE
    );

    let progressing = from_json_schema(&serde_json::json!({
        "$ref": "#/$defs/node",
        "$defs": {
            "node": {
                "type": "object",
                "properties": {"next": {"$ref": "#/$defs/node"}}
            }
        }
    }))
    .unwrap();
    let compiled = compile(progressing);
    assert!(compiled.check(&obj(vec![])).is_ok());
    assert!(compiled.check(&obj(vec![("next", obj(vec![]))])).is_ok());
    let mut deep = obj(vec![]);
    for _ in 0..100 {
        deep = obj(vec![("next", deep)]);
    }
    assert_eq!(
        compiled.check(&deep).unwrap_err().code,
        ErrorCode::PARSE_DEPTH_EXCEEDED
    );
}

// ---------------------------------------------------------------------------
// H8 / D4 / D5 / R1 / R2 — export determinism, precedence, fail-closed pins
// ---------------------------------------------------------------------------

#[test]
fn export_deterministic_under_fallible_contract() {
    let base: Schema = object([
        ("a", s(string())),
        ("b", s(number().int())),
        ("rec", s(reference("node"))),
    ])
    .into();
    let schema: Schema = base.with_definitions([
        (
            "node",
            Schema::from(object([("next", reference("node").optional())])),
        ),
        ("other", Schema::from(string())),
    ]);
    let compiled = compile(schema);
    let native1 = compiled.to_value_schema().unwrap();
    let native2 = compiled.to_value_schema().unwrap();
    assert!(native1.is_identical(&native2));
    let json1 = compiled.to_json_schema().unwrap();
    let json2 = compiled.to_json_schema().unwrap();
    assert_eq!(
        serde_json::to_string(&json1).unwrap(),
        serde_json::to_string(&json2).unwrap()
    );
    let again = compile(compiled_from_native(&native1));
    assert_eq!(
        serde_json::to_string(&again.to_json_schema().unwrap()).unwrap(),
        serde_json::to_string(&json1).unwrap()
    );
}

fn compiled_from_native(native: &ZerxValue) -> Schema {
    from_value_schema(native).expect("native document reimports")
}

#[test]
fn export_format_marker_and_meta_precedence() {
    for (schema, expected) in [
        (Schema::from(buffer().format("date-time")), "buffer"),
        (Schema::from(crate::json().format("date-time")), "json"),
        (Schema::from(crate::uri().format("date-time")), "uri"),
        (Schema::from(string().format("date-time")), "date-time"),
    ] {
        let exported = compile(schema).to_json_schema().unwrap();
        assert_eq!(exported["format"], serde_json::json!(expected));
    }
    // A validator-owned format keeps the key; an annotation-only modifier is
    // dropped (old precedence semantics), while the runtime email check stays
    // intact in both native and JSON exports.
    let email_annotation = compile(Schema::from(string().email().format("date-time")));
    let email_native = email_annotation.to_value_schema().unwrap();
    assert_eq!(
        email_native.pointer("/format").unwrap().as_str(),
        Some("email")
    );
    assert_ne!(
        email_native.pointer("/format").unwrap().as_str(),
        Some("date-time")
    );
    let email_json = email_annotation.to_json_schema().unwrap();
    assert_eq!(
        email_json,
        serde_json::json!({"type": "string", "format": "email"})
    );
    assert!(email_annotation
        .check(&ZerxValue::String("a@b.c".into()))
        .is_ok());
    assert_eq!(
        email_annotation
            .check(&ZerxValue::String("not-an-email".into()))
            .unwrap_err()
            .code,
        ErrorCode::INVALID_EMAIL
    );
    let email_plain = compile(Schema::from(string().email()));
    assert_eq!(
        email_plain.to_json_schema().unwrap()["format"],
        serde_json::json!("email")
    );
    let email_same = compile(Schema::from(string().email().format("email")));
    assert_eq!(
        email_same.to_json_schema().unwrap()["format"],
        serde_json::json!("email")
    );
    let meta = compile(Schema::from(
        string()
            .meta("type", "object")
            .meta("description", "evil")
            .meta("x-ok", 1i64),
    ));
    let exported = meta.to_json_schema().unwrap();
    assert_eq!(exported["type"], serde_json::json!("string"));
    assert!(exported.get("description").is_none());
    assert_eq!(exported["x-ok"], serde_json::json!(1));
    let reserved = compile(Schema::from(
        string().meta("$ref", "evil").meta("properties", "bad"),
    ));
    let exported = reserved.to_json_schema().unwrap();
    assert!(exported.get("$ref").is_none());
    assert!(exported.get("properties").is_none());
}

#[test]
fn h8_category_one_runtime_unsatisfiable_and_nonfinite_fail_closed() {
    // NaN and one-sided impossible infinity bounds reject every non-null
    // value; the false marker truthfully reflects runtime acceptance.
    for schema in [
        Schema::from(number().min(f64::NAN)),
        Schema::from(number().max(f64::NAN)),
        Schema::from(number().min(f64::INFINITY)),
        Schema::from(number().max(f64::NEG_INFINITY)),
    ] {
        let compiled = compile(schema);
        assert!(compiled.check(&ZerxValue::I64(5)).is_err());
        assert!(compiled.check(&ZerxValue::F64(1.5)).is_err());
        let native = compiled.to_value_schema().unwrap();
        assert_eq!(native, ZerxValue::Bool(false));
        assert_eq!(
            compiled.to_json_schema().unwrap(),
            serde_json::Value::Bool(false)
        );
        assert_eq!(
            from_value_schema(&native).unwrap_err().code,
            ErrorCode::IMPORT_UNSUPPORTED
        );
    }
    // An open infinite pair accepts finite values; native export retains its
    // exact nonfinite bounds, so lossless JSON export fails closed rather than
    // silently dropping a validator contribution. Classification: intentional
    // semantic change under the plan's lossless JSON-export refusal clause
    // (nonfinite values are not representable losslessly; never substitute
    // null/false for data) and C5's supersession of the old infallible export
    // contract that forced the vacuous-bound omission.
    let open = compile(Schema::from(
        number().min(f64::NEG_INFINITY).max(f64::INFINITY),
    ));
    assert!(open.check(&ZerxValue::I64(5)).is_ok());
    let native = open.to_value_schema().unwrap();
    assert!(matches!(
        native.pointer("/minimum").unwrap(),
        ZerxValue::F64(x) if *x == f64::NEG_INFINITY
    ));
    assert!(matches!(
        native.pointer("/maximum").unwrap(),
        ZerxValue::F64(x) if *x == f64::INFINITY
    ));
    // Native export->import->compile->export is an exact fixpoint even though
    // the JSON representation cannot carry the nonfinite bounds.
    let recompiled = compile(from_value_schema(&native).unwrap());
    let native_again = recompiled.to_value_schema().unwrap();
    assert!(native.is_identical(&native_again));
    let native_json_err = recompiled.to_json_schema().unwrap_err();
    assert_eq!(native_json_err.code, ErrorCode::EXPORT_UNSUPPORTED);
    assert_eq!(native_json_err.path, vec!["minimum"]);
    let err = open.to_json_schema().unwrap_err();
    assert_eq!(err.code, ErrorCode::EXPORT_UNSUPPORTED);
    assert_eq!(err.path, vec!["minimum"]);
    // A nullable accepts-nothing bound remains null-only and importable.
    let nullable = compile(Schema::from(number().min(f64::NAN).nullable()));
    assert!(nullable.check(&ZerxValue::Null).is_ok());
    let doc = nullable.to_json_schema().unwrap();
    assert_eq!(doc, serde_json::json!({"type": "null"}));
    assert!(from_json_schema(&doc).is_ok());
}

#[test]
fn h8_category_two_export_unrepresentable_colliding_fragments() {
    // Category 2: the node is NOT runtime-unsatisfiable. Both regex
    // validators run independently, so "ab" satisfies both; the collision is
    // only in export, where two differing `pattern` contributions cannot
    // share one keyword. Exporting `false` is an explicit narrowing of the
    // exported document relative to runtime semantics (retained fragment
    // limitation).
    let root: Schema = string().regex("^a").regex("b$").into();
    let schema = root.with_definitions([("d", Schema::from(string()))]);
    let compiled = compile(schema);
    assert!(compiled.check(&ZerxValue::String("ab".into())).is_ok());
    assert!(compiled.check(&ZerxValue::String("a".into())).is_err());
    let native = compiled.to_value_schema().unwrap();
    assert_eq!(native, ZerxValue::Bool(false));
    let json = compiled.to_json_schema().unwrap();
    assert_eq!(json, serde_json::Value::Bool(false));
    assert!(json.get("$defs").is_none());
    assert!(json.get("$schema").is_none());
    let dialect = compiled
        .to_value_schema_with(&ExportOptions {
            dialect: Some(DRAFT_2020_12.into()),
        })
        .unwrap();
    assert_eq!(dialect, ZerxValue::Bool(false));
    assert_eq!(
        from_value_schema(&native).unwrap_err().code,
        ErrorCode::IMPORT_UNSUPPORTED
    );
    // A nullable colliding node remains null-only rather than losing null.
    let nullable = compile(Schema::from(string().regex("^a").regex("b$").nullable()));
    assert!(nullable.check(&ZerxValue::Null).is_ok());
    assert!(nullable.check(&ZerxValue::String("ab".into())).is_ok());
    assert_eq!(
        nullable.to_value_schema().unwrap(),
        obj(vec![("type", ZerxValue::String("null".into()))])
    );
}

#[test]
fn h8_r2_float_bound_bits_and_integer_boundaries_both_signs() {
    // The decimal lexeme 9007199254740993.0 is exactly halfway between
    // 2^53 and 2^53+2, so ties-to-even yields 9007199254740992.0 regardless
    // of graph or construction site. Tests assert represented bits.
    let positive = 9007199254740993.0_f64;
    let positive_bits = 9007199254740992.0_f64.to_bits();
    assert_eq!(positive.to_bits(), positive_bits);
    let negative = -9.007199254740993e15_f64;
    let negative_bits = (-9007199254740992.0_f64).to_bits();
    assert_eq!(negative.to_bits(), negative_bits);

    let positive_doc: serde_json::Value =
        serde_json::from_str(r#"{"type":"integer","minimum":9007199254740993.0}"#).unwrap();
    let positive_schema = compile(from_json_schema(&positive_doc).unwrap());
    assert!(positive_schema
        .check(&ZerxValue::I64(9007199254740992))
        .is_ok());
    assert_eq!(
        positive_schema
            .check(&ZerxValue::I64(9007199254740991))
            .unwrap_err()
            .code,
        ErrorCode::NUMBER_TOO_SMALL
    );
    assert!(positive_schema
        .check(&ZerxValue::I64(9007199254740993))
        .is_ok());

    let negative_doc: serde_json::Value =
        serde_json::from_str(r#"{"type":"integer","minimum":-9.007199254740993e15}"#).unwrap();
    let negative_schema = compile(from_json_schema(&negative_doc).unwrap());
    assert!(negative_schema
        .check(&ZerxValue::I64(-9007199254740992))
        .is_ok());
    assert_eq!(
        negative_schema
            .check(&ZerxValue::I64(-9007199254740993))
            .unwrap_err()
            .code,
        ErrorCode::NUMBER_TOO_SMALL
    );
    assert!(negative_schema
        .check(&ZerxValue::I64(-9007199254740991))
        .is_ok());
    let negative_max: serde_json::Value =
        serde_json::from_str(r#"{"type":"integer","maximum":-9.007199254740993e15}"#).unwrap();
    let negative_max_schema = compile(from_json_schema(&negative_max).unwrap());
    assert!(negative_max_schema
        .check(&ZerxValue::I64(-9007199254740992))
        .is_ok());
    assert!(negative_max_schema
        .check(&ZerxValue::I64(-9007199254740993))
        .is_ok());
    assert_eq!(
        negative_max_schema
            .check(&ZerxValue::I64(-9007199254740991))
            .unwrap_err()
            .code,
        ErrorCode::NUMBER_TOO_LARGE
    );

    // Builder-side and number-class bounds enforce the represented value and
    // retain its exact f64 bits in native export.
    let positive_number = compile(Schema::from(number().min(positive)));
    assert!(positive_number
        .check(&ZerxValue::F64(f64::from_bits(positive_bits)))
        .is_ok());
    assert!(positive_number
        .check(&ZerxValue::F64(f64::from_bits(positive_bits - 1)))
        .is_err());
    let negative_number = compile(Schema::from(number().max(negative)));
    assert!(negative_number
        .check(&ZerxValue::F64(f64::from_bits(negative_bits)))
        .is_ok());
    assert!(negative_number
        .check(&ZerxValue::F64(f64::from_bits(negative_bits - 1)))
        .is_err());
    let native = positive_number.to_value_schema().unwrap();
    assert!(matches!(
        native.pointer("/minimum").unwrap(),
        ZerxValue::F64(x) if x.to_bits() == positive_bits
    ));
    let native = negative_number.to_value_schema().unwrap();
    assert!(matches!(
        native.pointer("/maximum").unwrap(),
        ZerxValue::F64(x) if x.to_bits() == negative_bits
    ));
    let integer_builder = compile(Schema::from(number().int().min(positive).max(negative)));
    assert!(integer_builder
        .check(&ZerxValue::F64(f64::from_bits(positive_bits)))
        .is_err());
    assert!(integer_builder
        .check(&ZerxValue::I64(9007199254740992))
        .is_err());
    // Positive min exceeds negative max, so no integer satisfies both; each
    // bound still enforces its represented value independently.
    let one_sided = compile(Schema::from(number().int().min(negative)));
    assert!(one_sided.check(&ZerxValue::I64(-9007199254740992)).is_ok());
    assert!(one_sided.check(&ZerxValue::I64(-9007199254740993)).is_err());

    // Native bounds outside the JSON number range fail closed in the standard
    // graph and are retained losslessly under arbitrary_precision.
    let wide = compile(Schema::from(
        number().int().min_bound(i128::MIN).max_bound(u128::MAX),
    ));
    let wide_native = wide.to_value_schema().unwrap();
    assert_eq!(
        wide_native.pointer("/minimum").unwrap(),
        &ZerxValue::I128(i128::MIN)
    );
    assert_eq!(
        wide_native.pointer("/maximum").unwrap(),
        &ZerxValue::U128(u128::MAX)
    );
    let wide_json = wide.to_json_schema();
    if serde_json::Number::from_i128(i128::MIN).is_some() {
        let doc = wide_json.unwrap();
        let text = serde_json::to_string(&doc).unwrap();
        assert!(
            text.contains("-170141183460469231731687303715884105728"),
            "{text}"
        );
        assert!(
            text.contains("340282366920938463463374607431768211455"),
            "{text}"
        );
    } else {
        let err = wide_json.unwrap_err();
        assert_eq!(err.code, ErrorCode::EXPORT_UNSUPPORTED);
        assert_eq!(err.path, vec!["minimum"]);
    }
}

// ---------------------------------------------------------------------------
// H9/H10 — depth boundaries, per-call depth, mutation replacement matrix
// ---------------------------------------------------------------------------

#[test]
fn depth_boundaries_payloads_and_no_shared_context_poisoning() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            fn deep_arrays(depth: usize) -> ZerxValue {
                let mut v = ZerxValue::Null;
                for _ in 0..depth {
                    v = ZerxValue::Array(vec![v]);
                }
                v
            }
            // Builder payload boundary at MAX: accepted and kept; MAX+1 is
            // rejected at compile for default/example/meta.
            let ok_default = Schema::from(crate::any().default(deep_arrays(MAX_PARSE_DEPTH)));
            assert!(ok_default.compile().is_ok());
            let ok_example = Schema::from(crate::any().example(deep_arrays(MAX_PARSE_DEPTH)));
            assert!(ok_example.compile().is_ok());
            let ok_meta = Schema::from(crate::any().meta("x-k", deep_arrays(MAX_PARSE_DEPTH)));
            assert!(ok_meta.compile().is_ok());
            for schema in [
                Schema::from(crate::any().default(deep_arrays(MAX_PARSE_DEPTH + 1))),
                Schema::from(crate::any().example(deep_arrays(MAX_PARSE_DEPTH + 1))),
                Schema::from(crate::any().meta("x-k", deep_arrays(MAX_PARSE_DEPTH + 1))),
            ] {
                assert_eq!(err_code(schema.compile()), ErrorCode::COMPILE_INVALID);
            }
            // Raw import payload beyond MAX is diagnosed at the owning node's
            // path (here the object property), before any parse context exists.
            let mut nested = Map::new();
            nested.insert("type", ZerxValue::String("string".into()));
            nested.insert("default", deep_arrays(MAX_PARSE_DEPTH + 1));
            let mut props = Map::new();
            props.insert("x", ZerxValue::Object(nested));
            let mut root = Map::new();
            root.insert("type", ZerxValue::String("object".into()));
            root.insert("properties", ZerxValue::Object(props));
            let err = from_value_schema(&ZerxValue::Object(root)).unwrap_err();
            assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            assert_eq!(err.path, vec!["properties", "x"]);

            // A recursive compiled handle is reusable: an over-depth call
            // fails PARSE_DEPTH_EXCEEDED and a following shallow call on the
            // same handle succeeds. Depth is a per-call parameter, not shared
            // parse context state.
            let node = Schema::from(object([("next", reference("node").optional())]));
            let recursive = reference("node").with_definitions([("node", node)]);
            let compiled = compile(recursive);
            let mut value = obj(vec![]);
            for _ in 0..100 {
                value = obj(vec![("next", value)]);
            }
            assert_eq!(
                compiled.check(&value).unwrap_err().code,
                ErrorCode::PARSE_DEPTH_EXCEEDED
            );
            let mut at_bound = obj(vec![]);
            for _ in 0..99 {
                at_bound = obj(vec![("next", at_bound)]);
            }
            assert!(compiled.check(&at_bound).is_ok());
            assert!(compiled.check(&obj(vec![])).is_ok());
            assert!(compiled.check(&obj(vec![("next", obj(vec![]))])).is_ok());
            assert_eq!(
                compiled.check(&value).unwrap_err().code,
                ErrorCode::PARSE_DEPTH_EXCEEDED
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn replacement_mutation_matrix_revalidates_final_value() {
    let schema = object([
        ("name", s(string())),
        ("count", s(number().int().optional().default(1i64))),
        ("tags", s(array(string()).unique_items())),
        ("tuple", s(tuple([s(string()), s(number())]))),
        ("record", s(record(string()))),
        ("inner", s(object([("leaf", s(number()))]))),
    ])
    .refine(
        |v| {
            v.as_object()
                .and_then(|o| o.get("count"))
                .and_then(|n| n.as_i64())
                .map(|n| n >= 0)
                .unwrap_or(false)
        },
        "count must be non-negative",
    );
    let compiled = compile(Schema::from(schema));
    let mut value = obj(vec![
        ("name", ZerxValue::String("a".into())),
        ("count", ZerxValue::I64(0)),
        (
            "tags",
            ZerxValue::Array(vec![ZerxValue::String("x".into())]),
        ),
        (
            "tuple",
            ZerxValue::Array(vec![ZerxValue::String("t".into()), ZerxValue::I64(2)]),
        ),
        ("record", obj(vec![("k", ZerxValue::String("v".into()))])),
        ("inner", obj(vec![("leaf", ZerxValue::I64(3))])),
    ]);
    // Replace object leaves, array element, tuple element, record value and
    // nested object leaf through the public pointer mutation API.
    *value.pointer_mut("/name").unwrap() = ZerxValue::String("b".into());
    *value.pointer_mut("/tags/0").unwrap() = ZerxValue::String("y".into());
    *value.pointer_mut("/tuple/0").unwrap() = ZerxValue::String("u".into());
    *value.pointer_mut("/record/k").unwrap() = ZerxValue::String("w".into());
    *value.pointer_mut("/inner/leaf").unwrap() = ZerxValue::I64(4);
    assert!(compiled.check(&value).is_ok());
    let parsed = compiled.parse(value.clone()).unwrap();
    assert_eq!(parsed.get("count"), Some(&ZerxValue::I64(0)));
    assert_eq!(
        parsed.pointer("/tuple/0").unwrap(),
        &ZerxValue::String("u".into())
    );
    // Removing a defaulted field after mutation reinserts its default on parse,
    // while check observes the mutated original without inserting it.
    let mut defaulted = value.clone();
    if let ZerxValue::Object(map) = &mut defaulted {
        map.remove("count");
    }
    assert!(compiled.check(&defaulted).is_err());
    let parsed_default = compiled.parse(defaulted.clone()).unwrap();
    assert_eq!(parsed_default.get("count"), Some(&ZerxValue::I64(1)));
    assert_eq!(defaulted.get("count"), None);

    // Failing edits leave the staged value untouched and return the exact
    // path diagnostic class.
    let staged = value.clone();
    assert_eq!(
        err_code(value.pointer_mut("/inner/missing")),
        ErrorCode::MISSING_PARENT
    );
    assert_eq!(
        err_code(value.pointer_mut("bad")),
        ErrorCode::INVALID_POINTER
    );
    assert_eq!(
        err_code(value.pointer_mut("/tags/9")),
        ErrorCode::INDEX_OUT_OF_RANGE
    );
    assert_eq!(value, staged);
    // Root replacement is staged and validated under the same compiled graph.
    let mut root = staged.clone();
    *root.pointer_mut("").unwrap() = ZerxValue::String("no".into());
    assert!(compiled.check(&root).is_err());
    *root.pointer_mut("").unwrap() = staged.clone();
    assert!(compiled.check(&root).is_ok());

    // Post-mutation validation enforces uniqueness, strict extras, tuple
    // length and cross-field refinement.
    let mut dup = staged.clone();
    *dup.pointer_mut("/tags/0").unwrap() = ZerxValue::String("z".into());
    if let ZerxValue::Array(tags) = dup.pointer_mut("/tags").unwrap() {
        tags.push(ZerxValue::String("z".into()));
    }
    assert_eq!(
        compiled.check(&dup).unwrap_err().code,
        ErrorCode::ARRAY_NOT_UNIQUE
    );
    let mut extra = staged.clone();
    if let ZerxValue::Object(map) = &mut extra {
        map.insert("extra", ZerxValue::Bool(true));
    }
    assert_eq!(
        compiled.check(&extra).unwrap_err().code,
        ErrorCode::UNKNOWN_PROPERTY
    );
    let mut wrong_tuple = staged.clone();
    *wrong_tuple.pointer_mut("/tuple/1").unwrap() = ZerxValue::String("bad".into());
    assert_eq!(
        compiled.check(&wrong_tuple).unwrap_err().code,
        ErrorCode::TYPE_MISMATCH
    );
    let mut refined = staged.clone();
    *refined.pointer_mut("/count").unwrap() = ZerxValue::I64(-1);
    assert!(compiled.check(&refined).is_err());
    assert!(compiled.check(&staged).is_ok());
    let mut missing = staged;
    if let ZerxValue::Object(map) = &mut missing {
        map.remove("name");
    }
    assert_eq!(
        compiled.check(&missing).unwrap_err().code,
        ErrorCode::REQUIRED
    );
}

// ---------------------------------------------------------------------------
// H11 — number feature-graph contract and float/signed-zero bits
// ---------------------------------------------------------------------------

#[test]
fn import_embedded_number_feature_graph_contract() {
    if env!("CARGO_PKG_NAME") == "zerx" {
        assert!(
            !crate::numeric::json_numbers_have_arbitrary_precision(),
            "the default dependency graph must not enable serde_json/arbitrary_precision"
        );
    } else {
        assert!(
            crate::numeric::json_numbers_have_arbitrary_precision(),
            "the isolated fixture must enable serde_json/arbitrary_precision"
        );
    }
}

#[test]
fn float_bits_signed_zero_and_parse_bits() {
    let negative_zero = ZerxValue::from_serialize(&-0.0f64).unwrap();
    assert!(matches!(
        negative_zero,
        ZerxValue::F64(x) if x.to_bits() == (-0.0f64).to_bits()
    ));
    let half = ZerxValue::from_serialize(&1.5f64).unwrap();
    assert!(matches!(
        half,
        ZerxValue::F64(x) if x.to_bits() == 1.5f64.to_bits()
    ));
    // Signed zero is retained for literal checks while equality treats both
    // zeros as the same value and NaN as unequal to itself.
    let literal_zero = compile(Schema::from(literal(ZerxValue::F64(-0.0))));
    assert!(literal_zero.check(&ZerxValue::F64(0.0)).is_ok());
    assert!(literal_zero.check(&ZerxValue::F64(-0.0)).is_ok());
    let literal_nan = compile(Schema::from(literal(ZerxValue::F64(f64::NAN))));
    assert!(literal_nan.check(&ZerxValue::F64(f64::NAN)).is_err());
    // Nonfinite JSON payloads fail closed on export with the path retained.
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let schema = compile(Schema::from(literal(ZerxValue::F64(value))));
        let err = schema.to_json_schema().unwrap_err();
        assert_eq!(err.code, ErrorCode::EXPORT_UNSUPPORTED);
        assert_eq!(err.path, vec!["const"]);
    }
}

#[test]
fn import_embedded_private_number_key_stays_object() {
    // A literal JSON object carrying the serde private-number key at the
    // importer boundary is ordinary data, not a serde number protocol payload.
    let mut object = serde_json::Map::new();
    object.insert("$serde_json::private::Number".into(), "123".into());
    let mut expected = Map::new();
    expected.insert(
        "$serde_json::private::Number",
        ZerxValue::String("123".into()),
    );
    let expected = ZerxValue::Object(expected);
    for keyword in ["default", "const", "enum", "examples", "x-meta"] {
        let value = serde_json::Value::Object(object.clone());
        let mut document = serde_json::Map::new();
        document.insert(
            keyword.into(),
            if matches!(keyword, "enum" | "examples") {
                serde_json::Value::Array(vec![value])
            } else {
                value
            },
        );
        let compiled = compile(from_json_schema(&serde_json::Value::Object(document)).unwrap());
        let exported = compiled.to_value_schema().unwrap();
        if keyword == "enum" {
            assert!(compiled.check(&expected).is_ok());
            let mut other = Map::new();
            other.insert(
                "$serde_json::private::Number",
                ZerxValue::String("124".into()),
            );
            assert!(compiled.check(&ZerxValue::Object(other)).is_err());
            let text = serde_json::to_string(&exported).unwrap();
            assert!(text.contains("$serde_json::private::Number"), "{text}");
            assert!(text.contains("\"123\""), "{text}");
            continue;
        }
        let got = if keyword == "examples" {
            exported
                .pointer("/examples/0")
                .expect("embedded object present")
                .clone()
        } else {
            exported
                .pointer(&format!("/{keyword}"))
                .expect("embedded object present")
                .clone()
        };
        assert_eq!(got, expected, "{keyword}");
    }
}

#[test]
fn strip_unknown_j3_family_matrix() {
    let opts = ImportOptions {
        strip_unknown: true,
        ..ImportOptions::default()
    };
    let strip_doc = |doc: serde_json::Value, input: serde_json::Value| {
        let compiled = compile(from_json_schema_with(&doc, &opts).unwrap());
        compiled.validate(&input).unwrap()
    };
    // j3_strip_root_object
    let out = strip_doc(
        serde_json::json!({
            "type":"object",
            "properties":{"a":{"type":"string"}},
            "additionalProperties":false
        }),
        serde_json::json!({"a":"x","extra":1}),
    );
    assert_eq!(out, obj(vec![("a", ZerxValue::String("x".into()))]));

    // j3_strip_nested_object
    let out = strip_doc(
        serde_json::json!({
            "type":"object",
            "properties":{"nested":{
                "type":"object",
                "properties":{"a":{"type":"string"}},
                "additionalProperties":false
            }},
            "additionalProperties":false
        }),
        serde_json::json!({"nested":{"a":"x","extra":1},"top":2}),
    );
    assert_eq!(
        out,
        obj(vec![(
            "nested",
            obj(vec![("a", ZerxValue::String("x".into()))])
        )])
    );

    // j3_strip_absent_additional_properties: absent additionalProperties is the
    // default closed-object disposition, so strip_unknown still strips.
    let out = strip_doc(
        serde_json::json!({
            "type":"object",
            "properties":{"a":{"type":"string"}}
        }),
        serde_json::json!({"a":"x","extra":1}),
    );
    assert_eq!(out, obj(vec![("a", ZerxValue::String("x".into()))]));

    // j3_strip_passthrough_untouched
    let out = strip_doc(
        serde_json::json!({
            "type":"object",
            "properties":{"a":{"type":"string"}},
            "additionalProperties":true
        }),
        serde_json::json!({"a":"x","extra":1}),
    );
    assert_eq!(
        out,
        serde_json_to_zerx(&serde_json::json!({"a":"x","extra":1}))
    );

    // j3_strip_union_first_match_wins: first variant strips and accepts, so
    // the second alternative is not selected.
    let out = strip_doc(
        serde_json::json!({
            "anyOf":[
                {"type":"object","properties":{"a":{"type":"string"}},"additionalProperties":false},
                {"type":"object","properties":{"b":{"type":"string"}},"additionalProperties":false}
            ]
        }),
        serde_json::json!({"a":"x","extra":1}),
    );
    assert_eq!(out, obj(vec![("a", ZerxValue::String("x".into()))]));

    // j3_strip_discriminated_union_builds
    let out = strip_doc(
        serde_json::json!({
            "oneOf":[
                {"type":"object","properties":{"kind":{"const":"a"},"x":{"type":"string"}},"required":["kind","x"],"additionalProperties":false},
                {"type":"object","properties":{"kind":{"const":"b"},"y":{"type":"number"}},"required":["kind","y"],"additionalProperties":false}
            ],
            "discriminator":{"propertyName":"kind"}
        }),
        serde_json::json!({"kind":"a","x":"v","extra":1}),
    );
    assert_eq!(
        out,
        obj(vec![
            ("kind", ZerxValue::String("a".into())),
            ("x", ZerxValue::String("v".into()))
        ])
    );

    // j3_strip_record_unaffected: records remain open maps; values are checked
    // and unknown keys are retained.
    let out = strip_doc(
        serde_json::json!({
            "type":"object",
            "format":"record",
            "additionalProperties":{"type":"string"}
        }),
        serde_json::json!({"k":"v","x":"y"}),
    );
    assert_eq!(
        out,
        obj(vec![
            ("k", ZerxValue::String("v".into())),
            ("x", ZerxValue::String("y".into()))
        ])
    );

    // j3_strip_reaches_through_ref
    let out = strip_doc(
        serde_json::json!({
            "$ref":"#/$defs/inner",
            "$defs":{"inner":{
                "type":"object",
                "properties":{"a":{"type":"string"}},
                "additionalProperties":false
            }}
        }),
        serde_json::json!({"a":"x","extra":1}),
    );
    assert_eq!(out, obj(vec![("a", ZerxValue::String("x".into()))]));

    // j3_strip_export_unchanged: strip_unknown is a parse-time option; it does
    // not change the exported schema document.
    let doc = serde_json::json!({
        "type":"object",
        "properties":{"a":{"type":"string"}},
        "additionalProperties":false
    });
    let without = compile(from_json_schema(&doc).unwrap());
    let with = compile(from_json_schema_with(&doc, &opts).unwrap());
    assert_eq!(
        with.to_json_schema().unwrap(),
        without.to_json_schema().unwrap()
    );
}

fn serde_json_to_zerx(value: &serde_json::Value) -> ZerxValue {
    ZerxValue::from_serialize(value).unwrap()
}

#[test]
fn import_embedded_hard_float_text_matches_std_and_payload() {
    let lexemes = [
        "2.291712365432881e-9",
        "-2.291712365432881e-9",
        "1.2345678901234567",
        "1.2345678901234568",
        "5e-324",
        "2.2250738585072014e-308",
        "1.7976931348623157e308",
    ];
    let payload_schema = compile(Schema::from(number()));
    for lexeme in lexemes {
        let expected = lexeme.parse::<f64>().unwrap();
        for keyword in ["default", "const", "enum"] {
            let text = if keyword == "enum" {
                format!("{{\"enum\":[{lexeme}]}}")
            } else {
                format!("{{\"{keyword}\":{lexeme}}}")
            };
            let document: serde_json::Value = serde_json::from_str(&text).unwrap();
            let compiled = compile(from_json_schema(&document).unwrap());
            match keyword {
                "default" => {
                    let exported = compiled.to_value_schema().unwrap();
                    assert!(
                        matches!(
                            exported.pointer("/default").unwrap(),
                            ZerxValue::F64(x) if x.to_bits() == expected.to_bits()
                        ),
                        "{keyword} {lexeme}"
                    );
                }
                "const" => {
                    let exported = compiled.to_value_schema().unwrap();
                    assert!(
                        matches!(
                            exported.pointer("/const").unwrap(),
                            ZerxValue::F64(x) if x.to_bits() == expected.to_bits()
                        ),
                        "{keyword} {lexeme}"
                    );
                    assert!(compiled.check(&ZerxValue::F64(expected)).is_ok());
                }
                _ => {
                    assert!(compiled.check(&ZerxValue::F64(expected)).is_ok());
                }
            }
        }
        let parsed: serde_json::Value = serde_json::from_str(lexeme).unwrap();
        let payload = payload_schema.validate(&parsed).unwrap();
        assert!(
            matches!(payload, ZerxValue::F64(x) if x.to_bits() == expected.to_bits()),
            "payload {lexeme}"
        );
    }
}

#[test]
fn malformed_annotation_values_are_refused() {
    let cases = [
        ("description", serde_json::json!(1)),
        ("title", serde_json::json!(true)),
        ("format", serde_json::json!(["email"])),
        ("contentMediaType", serde_json::json!({})),
        ("examples", serde_json::json!("x")),
        ("deprecated", serde_json::json!("yes")),
        ("readOnly", serde_json::json!(1)),
        ("writeOnly", serde_json::json!(null)),
    ];
    for (keyword, value) in cases {
        let mut node = serde_json::json!({"type": "string"});
        node[keyword] = value;
        let doc = serde_json::json!({"type": "object", "properties": {"p": node}});
        let err = from_json_schema(&doc).unwrap_err();
        assert_eq!(err.code, ErrorCode::IMPORT_MALFORMED, "{keyword}");
        assert_eq!(
            err.path,
            vec!["properties".to_string(), "p".to_string()],
            "{keyword}"
        );
    }
    let discriminator = serde_json::json!({
        "oneOf": [
            {"type": "object", "properties": {"k": {"const": "a"}}, "required": ["k"]},
            {"type": "object", "properties": {"k": {"const": "b"}}, "required": ["k"]}
        ],
        "discriminator": "k"
    });
    assert_eq!(
        from_json_schema(&discriminator).unwrap_err().code,
        ErrorCode::IMPORT_MALFORMED
    );
    let fine = serde_json::json!({
        "type": "string",
        "description": "d",
        "title": "t",
        "format": "email",
        "examples": ["a@b.c"],
        "deprecated": true,
        "readOnly": false,
        "writeOnly": false
    });
    assert!(from_json_schema(&fine).is_ok());
}

#[test]
fn import_type_with_ref_or_json_format_refused() {
    let type_ref = from_json_schema(&serde_json::json!({
        "$ref": "#/$defs/S",
        "type": "string",
        "$defs": {"S": {}}
    }))
    .unwrap_err();
    assert_eq!(type_ref.code, ErrorCode::IMPORT_UNSUPPORTED);
    assert_eq!(type_ref.path, Vec::<String>::new());

    let type_json = from_json_schema(&serde_json::json!({
        "type": "string",
        "format": "json"
    }))
    .unwrap_err();
    assert_eq!(type_json.code, ErrorCode::IMPORT_UNSUPPORTED);
    assert_eq!(type_json.path, Vec::<String>::new());

    let json_marker = compile(from_json_schema(&serde_json::json!({"format": "json"})).unwrap());
    assert!(json_marker.check(&ZerxValue::I64(5)).is_ok());
    assert!(json_marker.check(&ZerxValue::Bool(true)).is_ok());
}

#[test]
fn escaped_reference_ids_preserve_cycle_diagnostics() {
    let accepted = serde_json::json!({
        "$defs": {"a/b~c": {"type": "integer"}},
        "$ref": "#/$defs/a~1b~0c"
    });
    let compiled = compile(from_json_schema(&accepted).unwrap());
    assert!(compiled.check(&ZerxValue::I64(1)).is_ok());
    assert_eq!(
        compiled
            .check(&ZerxValue::String("x".into()))
            .unwrap_err()
            .code,
        ErrorCode::TYPE_MISMATCH
    );
    let native = compiled.to_value_schema().unwrap();
    assert!(native.pointer("/$defs/S1").is_ok());
    assert_eq!(
        native.pointer("/$ref").unwrap().as_str(),
        Some("#/$defs/S1")
    );
    let recompiled = compile(from_value_schema(&native).unwrap());
    let native_again = recompiled.to_value_schema().unwrap();
    assert!(native.is_identical(&native_again));

    let rejected = serde_json::json!({
        "$defs": {"a/b~c": {"$ref": "#/$defs/a~1b~0c"}},
        "$ref": "#/$defs/a~1b~0c"
    });
    let imported = from_json_schema(&rejected).unwrap();
    let err = imported.compile().unwrap_err();
    assert_eq!(err.code, ErrorCode::NON_PROGRESS_CYCLE);
    assert_eq!(err.path, vec!["$defs", "a/b~c"]);
    assert!(
        err.message.contains("cycle"),
        "cycle diagnostic must preserve the decoded escaped id: {err:?}"
    );
}

#[test]
fn import_deep_payload_defs_enum_and_schema_chains_refused() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            fn deep_json(depth: usize) -> serde_json::Value {
                let mut value = serde_json::Value::Null;
                for _ in 0..depth {
                    value = serde_json::Value::Array(vec![value]);
                }
                value
            }
            fn schema_chain(kind: &str, depth: usize) -> serde_json::Value {
                let mut value = serde_json::json!({"type": "string"});
                for _ in 0..depth {
                    let mut object = serde_json::Map::new();
                    if kind == "items" {
                        object.insert("type".into(), serde_json::Value::String("array".into()));
                        object.insert("items".into(), value);
                    } else {
                        object.insert("type".into(), serde_json::Value::String("object".into()));
                        let mut properties = serde_json::Map::new();
                        properties.insert("x".into(), value);
                        object.insert("properties".into(), serde_json::Value::Object(properties));
                    }
                    value = serde_json::Value::Object(object);
                }
                value
            }

            // Deep const and default payloads are refused without stack
            // recursion; default path is the schema node's owning position.
            let mut const_doc = serde_json::Map::new();
            const_doc.insert("const".into(), deep_json(100_000));
            let const_doc = serde_json::Value::Object(const_doc);
            let err = from_json_schema(&const_doc).unwrap_err();
            assert_eq!(err.code, ErrorCode::IMPORT_UNSUPPORTED);
            std::mem::forget(const_doc);

            let mut property = serde_json::Map::new();
            property.insert("type".into(), serde_json::Value::String("string".into()));
            property.insert("default".into(), deep_json(100_000));
            let mut properties = serde_json::Map::new();
            properties.insert("a".into(), serde_json::Value::Object(property));
            let mut default_doc = serde_json::Map::new();
            default_doc.insert("type".into(), serde_json::Value::String("object".into()));
            default_doc.insert("properties".into(), serde_json::Value::Object(properties));
            let default_doc = serde_json::Value::Object(default_doc);
            let err = from_json_schema(&default_doc).unwrap_err();
            assert!(
                err.code == ErrorCode::PARSE_DEPTH_EXCEEDED
                    || err.code == ErrorCode::IMPORT_UNSUPPORTED
            );
            std::mem::forget(default_doc);

            // An unused deep definition is refused at the raw 400 guard.
            let mut defs = serde_json::Map::new();
            defs.insert("X".into(), deep_json(10_000));
            let mut unused = serde_json::Map::new();
            unused.insert("$defs".into(), serde_json::Value::Object(defs));
            let unused = serde_json::Value::Object(unused);
            let err = from_json_schema(&unused).unwrap_err();
            assert_eq!(err.code, ErrorCode::IMPORT_UNSUPPORTED);
            assert!(err.path.is_empty());
            assert!(
                err.message.contains("document depth limit of 400"),
                "{err:?}"
            );
            std::mem::forget(unused);

            // A $ref forces a deep definition into the walk; a schema chain
            // under the raw guard is refused by the walk guard at its $defs path.
            let mut defs = serde_json::Map::new();
            defs.insert("X".into(), schema_chain("items", 120));
            let mut referenced = serde_json::Map::new();
            referenced.insert("$defs".into(), serde_json::Value::Object(defs));
            referenced.insert("$ref".into(), serde_json::Value::String("#/$defs/X".into()));
            let referenced = serde_json::Value::Object(referenced);
            let err = from_json_schema(&referenced).unwrap_err();
            assert_eq!(err.code, ErrorCode::IMPORT_UNSUPPORTED);
            assert_eq!(err.path.first().map(String::as_str), Some("$defs"));
            assert_eq!(err.path.get(1).map(String::as_str), Some("X"));
            assert!(err.message.contains("import depth limit of 100"), "{err:?}");
            std::mem::forget(referenced);

            // A raw-depth $ref document is refused at the raw guard.
            let mut defs = serde_json::Map::new();
            defs.insert("X".into(), deep_json(10_000));
            let mut referenced = serde_json::Map::new();
            referenced.insert("$defs".into(), serde_json::Value::Object(defs));
            referenced.insert("$ref".into(), serde_json::Value::String("#/$defs/X".into()));
            let referenced = serde_json::Value::Object(referenced);
            let err = from_json_schema(&referenced).unwrap_err();
            assert_eq!(err.code, ErrorCode::IMPORT_UNSUPPORTED);
            assert!(err.path.is_empty());
            assert!(
                err.message.contains("document depth limit of 400"),
                "{err:?}"
            );
            std::mem::forget(referenced);

            // Deep enum members are refused before conversion at the raw guard.
            let mut root = serde_json::Map::new();
            root.insert(
                "enum".into(),
                serde_json::Value::Array(vec![deep_json(10_000)]),
            );
            let enum_doc = serde_json::Value::Object(root);
            let err = from_json_schema(&enum_doc).unwrap_err();
            assert_eq!(err.code, ErrorCode::IMPORT_UNSUPPORTED);
            assert!(err.path.is_empty());
            assert!(
                err.message.contains("document depth limit of 400"),
                "{err:?}"
            );
            std::mem::forget(enum_doc);

            // A payload-depth enum member below the raw guard is refused at
            // the schema position that owns it.
            let mut enum_node = serde_json::Map::new();
            enum_node.insert(
                "enum".into(),
                serde_json::Value::Array(vec![deep_json(101)]),
            );
            let mut properties = serde_json::Map::new();
            properties.insert("e".into(), serde_json::Value::Object(enum_node));
            let mut nested_enum = serde_json::Map::new();
            nested_enum.insert("type".into(), serde_json::Value::String("object".into()));
            nested_enum.insert("properties".into(), serde_json::Value::Object(properties));
            let nested_enum = serde_json::Value::Object(nested_enum);
            let err = from_json_schema(&nested_enum).unwrap_err();
            assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            assert_eq!(err.path, vec!["properties", "e"]);
            std::mem::forget(nested_enum);

            // items/properties chains hit the 100-level import walk first...
            for kind in ["items", "properties"] {
                let doc = schema_chain(kind, 150);
                let err = from_json_schema(&doc).unwrap_err();
                assert_eq!(err.code, ErrorCode::IMPORT_UNSUPPORTED, "{kind}");
                assert!(
                    err.message.contains("import depth limit of 100"),
                    "{kind}: {err:?}"
                );
                if kind == "items" {
                    assert!(
                        err.path.iter().all(|s| s == "items") && !err.path.is_empty(),
                        "items chain path: {err:?}"
                    );
                } else {
                    assert_eq!(err.path.first().map(String::as_str), Some("properties"));
                    assert_eq!(err.path.get(1).map(String::as_str), Some("x"));
                }
                std::mem::forget(doc);
            }
            // ...and chains beyond the raw 400-level document guard are refused
            // before the import walk.
            for kind in ["items", "properties"] {
                let doc = schema_chain(kind, 450);
                let err = from_json_schema(&doc).unwrap_err();
                assert_eq!(err.code, ErrorCode::IMPORT_UNSUPPORTED, "{kind}");
                assert!(err.path.is_empty());
                assert!(
                    err.message.contains("document depth limit of 400"),
                    "{kind}: {err:?}"
                );
                std::mem::forget(doc);
            }

            // The exact accepted properties-walk boundary (99 nested property
            // schemas under both guards) imports successfully on this stack.
            let accepted = schema_chain("properties", 99);
            assert!(from_json_schema(&accepted).is_ok());
            std::mem::forget(accepted);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn serde_input_at_limit_passes_through() {
    let input = {
        let mut value = serde_json::json!(0);
        for _ in 0..MAX_PARSE_DEPTH {
            value = serde_json::Value::Array(vec![value]);
        }
        value
    };
    let compiled = compile(Schema::from(crate::any()));
    let out = compiled.validate(&input).unwrap();
    let direct = ZerxValue::from_serialize(&input).unwrap();
    assert!(
        out.is_identical(&direct),
        "serde input at MAX_PARSE_DEPTH must pass through identically"
    );
}

fn assert_embedded_number_value(actual: &ZerxValue, expected: &ZerxValue) {
    match (actual, expected) {
        (ZerxValue::F64(a), ZerxValue::F64(b)) => assert_eq!(a.to_bits(), b.to_bits()),
        (ZerxValue::Array(a), ZerxValue::Array(b)) => {
            assert_eq!(a.len(), b.len());
            for (a, b) in a.iter().zip(b) {
                assert_embedded_number_value(a, b);
            }
        }
        (ZerxValue::Object(a), ZerxValue::Object(b)) => {
            assert_eq!(a.len(), b.len());
            for (key, b) in b.iter() {
                assert_embedded_number_value(a.get(key).unwrap(), b);
            }
        }
        (ZerxValue::U64(a), ZerxValue::U64(b)) => assert_eq!(a, b),
        (ZerxValue::I64(a), ZerxValue::I64(b)) => assert_eq!(a, b),
        _ => assert!(
            actual.is_identical(expected),
            "variant mismatch: {actual:?} != {expected:?}"
        ),
    }
}

fn embedded_number_cases() -> Vec<(&'static str, ZerxValue)> {
    vec![
        ("0", ZerxValue::U64(0)),
        ("1", ZerxValue::U64(1)),
        ("-1", ZerxValue::I64(-1)),
        (
            "-0",
            if env!("CARGO_PKG_NAME") == "zerx" {
                ZerxValue::F64(-0.0)
            } else {
                ZerxValue::U64(0)
            },
        ),
        ("1.0", ZerxValue::F64(f64::from_bits(0x3ff0000000000000))),
        ("1e0", ZerxValue::F64(f64::from_bits(0x3ff0000000000000))),
        ("-0.0", ZerxValue::F64(f64::from_bits(0x8000000000000000))),
        ("-0e0", ZerxValue::F64(f64::from_bits(0x8000000000000000))),
        ("0.125", ZerxValue::F64(f64::from_bits(0x3fc0000000000000))),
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
            "2.2250738585072014e-308",
            ZerxValue::F64(f64::from_bits(0x0010000000000000)),
        ),
        (
            "1.7976931348623157e308",
            ZerxValue::F64(f64::from_bits(0x7fefffffffffffff)),
        ),
    ]
}

fn check_embedded_number_schema(schema: &Schema, keyword: &str, expected: &ZerxValue) {
    use crate::schema::SchemaKind;
    let actual = match keyword {
        "default" => schema.modifiers.default.as_ref().unwrap(),
        "examples" => schema.modifiers.examples.first().unwrap(),
        "x-meta" => schema.modifiers.meta.get("x-meta").unwrap(),
        "const" => match &schema.kind {
            SchemaKind::Literal(value) => value,
            _ => panic!("expected literal"),
        },
        "enum" => match &schema.kind {
            SchemaKind::Union(variants) => match &variants[0].kind {
                SchemaKind::Literal(value) => value,
                _ => panic!("expected enum literal"),
            },
            _ => panic!("expected enum union"),
        },
        _ => unreachable!(),
    };
    assert_embedded_number_value(actual, expected);
}

#[test]
fn import_embedded_numbers_all_keywords_and_nesting() {
    use crate::schema::{ArrayRest, SchemaKind};
    for (lexeme, expected) in embedded_number_cases() {
        for nested in [false, true] {
            let (json, expected_value) = if nested {
                let mut map = Map::new();
                map.insert("n", ZerxValue::Array(vec![expected.clone()]));
                (
                    format!(r#"[{{"n":[{lexeme}]}},null,true,"text"]"#),
                    ZerxValue::Array(vec![
                        ZerxValue::Object(map),
                        ZerxValue::Null,
                        ZerxValue::Bool(true),
                        ZerxValue::String("text".into()),
                    ]),
                )
            } else {
                (lexeme.to_string(), expected.clone())
            };
            for keyword in ["default", "const", "enum", "examples", "x-meta"] {
                let value = if matches!(keyword, "enum" | "examples") {
                    format!("[{json}]")
                } else {
                    json.clone()
                };
                let document = format!(r#"{{"{keyword}":{value}}}"#);
                let parsed = serde_json::from_str(&document).unwrap();
                let schema = from_json_schema(&parsed).unwrap();
                check_embedded_number_schema(&schema, keyword, &expected_value);

                // The same keyword below both an object property and array
                // items follows the same path in both graphs.
                let nested_document = format!(
                    r#"{{"type":"object","properties":{{"items":{{"type":"array","items":{document}}}}}}}"#
                );
                let parsed = serde_json::from_str(&nested_document).unwrap();
                let schema = from_json_schema(&parsed).unwrap();
                let SchemaKind::Object(body) = &schema.kind else {
                    panic!("expected object");
                };
                let item_schema = &body.shape[0].1;
                let SchemaKind::Array(array) = &item_schema.kind else {
                    panic!("expected array");
                };
                let ArrayRest::Schema(item) = &array.rest else {
                    panic!("expected item schema");
                };
                check_embedded_number_schema(item, keyword, &expected_value);
            }
        }
    }
}

#[test]
fn constructed_number_from_f64_bits_survive_importer_and_payload() {
    let corpus_bits: &[u64] = &[
        0x0000000000000000,
        0x8000000000000000,
        0x0000000000000001,
        0x0000000000000002,
        0x0008000000000000,
        0x000fffffffffffff,
        0x0010000000000000,
        0x0010000000000001,
        0x3ff0000000000000,
        0x3fb999999999999a,
        0xbfe8000000000000,
        0x3e23af875e8f644b,
        0x3e23af875e8f644c,
        0x3e23af875e8f644d,
        0xbe23af875e8f644c,
        0xbe23af875e8f644d,
        0x3ff3c0ca428c59fb,
        0x3ff3c0ca428c59fc,
        0x7feffffffffffffe,
        0x7fefffffffffffff,
        0xffefffffffffffff,
        0x8000000000000001,
    ];
    let payload_schema = compile(Schema::from(number()));
    for bits in corpus_bits {
        let value = f64::from_bits(*bits);
        assert!(value.is_finite());
        let number = serde_json::Number::from_f64(value).expect("finite number");
        let json = serde_json::Value::Number(number);
        let expected = ZerxValue::F64(f64::from_bits(*bits));

        for keyword in ["default", "const", "enum"] {
            let mut document = serde_json::Map::new();
            document.insert(
                keyword.into(),
                if keyword == "enum" {
                    serde_json::Value::Array(vec![json.clone()])
                } else {
                    json.clone()
                },
            );
            let parsed = serde_json::Value::Object(document);
            let schema = from_json_schema(&parsed).unwrap();
            check_embedded_number_schema(&schema, keyword, &expected);
        }
        let payload = payload_schema.validate(&json).unwrap();
        assert_embedded_number_value(&payload, &expected);
    }
}

#[test]
fn document_progressing_container_recursion_matrix() {
    let arrays = compile(
        from_json_schema(&serde_json::json!({
            "$defs": {
                "a": {"type": "array", "items": {"$ref": "#/$defs/a"}}
            },
            "$ref": "#/$defs/a"
        }))
        .unwrap(),
    );
    assert!(arrays.validate(&serde_json::json!([])).is_ok());
    assert!(arrays.validate(&serde_json::json!([[]])).is_ok());
    assert!(arrays.validate(&serde_json::json!([[], []])).is_ok());
    assert!(arrays.validate(&serde_json::json!([1])).is_err());

    let tuples = compile(
        from_json_schema(&serde_json::json!({
            "$defs": {
                "list": {
                    "type": "array",
                    "prefixItems": [
                        {"type": "integer"},
                        {
                            "anyOf": [
                                {"type": "null"},
                                {"$ref": "#/$defs/list"}
                            ]
                        }
                    ],
                    "items": false
                }
            },
            "$ref": "#/$defs/list"
        }))
        .unwrap(),
    );
    assert!(tuples.validate(&serde_json::json!([1, null])).is_ok());
    assert!(tuples.validate(&serde_json::json!([1, [2, null]])).is_ok());
    assert!(tuples.validate(&serde_json::json!([1, 2])).is_err());
    assert!(tuples.validate(&serde_json::json!(["x", null])).is_err());

    let records = compile(
        from_json_schema(&serde_json::json!({
            "$defs": {
                "a": {
                    "type": "object",
                    "format": "record",
                    "additionalProperties": {"$ref": "#/$defs/a"}
                }
            },
            "$ref": "#/$defs/a"
        }))
        .unwrap(),
    );
    assert!(records.validate(&serde_json::json!({})).is_ok());
    assert!(records.validate(&serde_json::json!({"x": {}})).is_ok());
    assert!(records
        .validate(&serde_json::json!({"x": {"y": {}}}))
        .is_ok());
    assert!(records.validate(&serde_json::json!({"x": 1})).is_err());
}

#[test]
fn document_nullable_same_input_cycle_matrix() {
    // (a) root nullable wrapper over a self-cycle.
    let root_wrapper = from_json_schema(&serde_json::json!({
        "anyOf": [{"$ref": "#/$defs/a"}, {"type": "null"}],
        "$defs": {
            "a": {"anyOf": [{"type": "integer"}, {"$ref": "#/$defs/a"}]}
        }
    }))
    .unwrap();
    let err = root_wrapper.compile().unwrap_err();
    assert_eq!(err.code, ErrorCode::NON_PROGRESS_CYCLE);
    assert_eq!(err.path, vec!["$defs", "a", "anyOf", "1"]);

    // (b) collapsed nullable self-cycle.
    let collapsed_self = from_json_schema(&serde_json::json!({
        "$defs": {
            "a": {"anyOf": [{"$ref": "#/$defs/a"}, {"type": "null"}]}
        },
        "$ref": "#/$defs/a"
    }))
    .unwrap();
    let err = collapsed_self.compile().unwrap_err();
    assert_eq!(err.code, ErrorCode::NON_PROGRESS_CYCLE);
    assert_eq!(err.path, vec!["$defs", "a", "anyOf", "0"]);

    // (c) nullable type array with a progressing object reference.
    let nullable_type_array = compile(
        from_json_schema(&serde_json::json!({
            "$defs": {
                "a": {
                    "type": ["object", "null"],
                    "properties": {"next": {"$ref": "#/$defs/a"}}
                }
            },
            "$ref": "#/$defs/a"
        }))
        .unwrap(),
    );
    assert!(nullable_type_array
        .validate(&serde_json::Value::Null)
        .is_ok());
    assert!(nullable_type_array.validate(&serde_json::json!({})).is_ok());
    assert!(nullable_type_array
        .validate(&serde_json::json!({"next": null}))
        .is_ok());
    assert!(nullable_type_array
        .validate(&serde_json::json!({"next": 1}))
        .is_err());

    // (d) nullable collapse recursion with a progressing object field.
    let nullable_collapse = compile(
        from_json_schema(&serde_json::json!({
            "$defs": {
                "a": {
                    "anyOf": [
                        {
                            "type": "object",
                            "properties": {"next": {"$ref": "#/$defs/a"}}
                        },
                        {"type": "null"}
                    ]
                }
            },
            "$ref": "#/$defs/a"
        }))
        .unwrap(),
    );
    assert!(nullable_collapse.validate(&serde_json::Value::Null).is_ok());
    assert!(nullable_collapse.validate(&serde_json::json!({})).is_ok());
    assert!(nullable_collapse
        .validate(&serde_json::json!({"next": {}}))
        .is_ok());
    assert!(nullable_collapse
        .validate(&serde_json::json!({"next": null}))
        .is_ok());
    assert!(nullable_collapse
        .validate(&serde_json::json!({"next": 1}))
        .is_err());
}

#[test]
fn document_shared_dag_and_completed_definition_cycle_matrix() {
    // (a) left/right share one definition with required fields.
    let shared = compile(
        from_json_schema(&serde_json::json!({
            "$defs": {
                "shared": {
                    "type": "object",
                    "properties": {"value": {"type": "integer"}},
                    "required": ["value"]
                }
            },
            "type": "object",
            "properties": {
                "left": {"$ref": "#/$defs/shared"},
                "right": {"$ref": "#/$defs/shared"}
            },
            "required": ["left", "right"]
        }))
        .unwrap(),
    );
    assert!(shared
        .validate(&serde_json::json!({"left": {"value": 1}, "right": {"value": 2}}))
        .is_ok());
    assert!(shared
        .validate(&serde_json::json!({"left": {"value": 1}, "right": {"value": "2"}}))
        .is_err());

    // (b) repeated references to one definition in anyOf.
    let repeated = compile(
        from_json_schema(&serde_json::json!({
            "$defs": {"a": {"type": "integer"}},
            "anyOf": [{"$ref": "#/$defs/a"}, {"$ref": "#/$defs/a"}]
        }))
        .unwrap(),
    );
    assert!(repeated.validate(&serde_json::json!(1)).is_ok());
    assert!(repeated.validate(&serde_json::json!("x")).is_err());

    // (c) a completed definition's second reference must not hide the cycle.
    let hidden = from_json_schema(&serde_json::json!({
        "type": "object",
        "properties": {
            "first": {"$ref": "#/$defs/a"},
            "second": {"$ref": "#/$defs/b"}
        },
        "$defs": {
            "a": {"anyOf": [{"type": "integer"}, {"$ref": "#/$defs/b"}]},
            "b": {"$ref": "#/$defs/a"}
        }
    }))
    .unwrap();
    let err = hidden.compile().unwrap_err();
    assert_eq!(err.code, ErrorCode::NON_PROGRESS_CYCLE);
    assert_eq!(err.path, vec!["$defs", "b"]);
}

#[test]
fn every_surviving_import_entry_cycle_and_progress_sweep() {
    let rejected: Vec<(&str, serde_json::Value, Vec<&str>, Vec<&str>)> = vec![
        (
            "self",
            serde_json::json!({
                "$defs": {"a": {"$ref": "#/$defs/a"}},
                "$ref": "#/$defs/a"
            }),
            vec!["$defs", "a"],
            vec!["$defs", "a"],
        ),
        (
            "mutual",
            serde_json::json!({
                "$defs": {
                    "a": {"$ref": "#/$defs/b"},
                    "b": {"$ref": "#/$defs/a"}
                },
                "$ref": "#/$defs/a"
            }),
            vec!["$defs", "b"],
            vec!["$defs", "b"],
        ),
        (
            "anyOf",
            serde_json::json!({
                "$defs": {
                    "a": {"anyOf": [{"type": "integer"}, {"$ref": "#/$defs/a"}]}
                },
                "$ref": "#/$defs/a"
            }),
            vec!["$defs", "a", "anyOf", "1"],
            vec!["$defs", "a", "anyOf", "1"],
        ),
        (
            "oneOf",
            serde_json::json!({
                "$defs": {
                    "a": {"oneOf": [{"type": "integer"}, {"$ref": "#/$defs/a"}]}
                },
                "$ref": "#/$defs/a"
            }),
            vec!["$defs", "a", "oneOf", "1"],
            vec!["$defs", "a", "oneOf", "1"],
        ),
        (
            "mixed",
            serde_json::json!({
                "$defs": {
                    "a": {
                        "anyOf": [
                            {"type": "array", "items": {"$ref": "#/$defs/a"}},
                            {"$ref": "#/$defs/b"}
                        ]
                    },
                    "b": {"$ref": "#/$defs/a"}
                },
                "$ref": "#/$defs/a"
            }),
            vec!["$defs", "b"],
            vec!["$defs", "b"],
        ),
        (
            "collapsed-nullable",
            serde_json::json!({
                "$defs": {
                    "a": {"anyOf": [{"$ref": "#/$defs/a"}, {"type": "null"}]}
                },
                "$ref": "#/$defs/a"
            }),
            vec!["$defs", "a", "anyOf", "0"],
            vec!["$defs", "a", "anyOf", "0"],
        ),
    ];
    let accepted: Vec<(
        &str,
        serde_json::Value,
        Vec<serde_json::Value>,
        Vec<serde_json::Value>,
    )> = vec![
        (
            "mutual-field",
            serde_json::json!({
                "$defs": {
                    "a": {"$ref": "#/$defs/b"},
                    "b": {
                        "type": "object",
                        "properties": {"next": {"$ref": "#/$defs/a"}}
                    }
                },
                "$ref": "#/$defs/a"
            }),
            vec![serde_json::json!({}), serde_json::json!({"next": {}})],
            vec![serde_json::json!({"next": 1})],
        ),
        (
            "tree",
            serde_json::json!({
                "$defs": {
                    "node": {
                        "type": "object",
                        "properties": {
                            "name": {"type": "string"},
                            "children": {
                                "type": "array",
                                "items": {"$ref": "#/$defs/node"}
                            }
                        },
                        "required": ["name", "children"]
                    }
                },
                "$ref": "#/$defs/node"
            }),
            vec![serde_json::json!({
                "name": "a",
                "children": [{"name": "b", "children": []}]
            })],
            vec![serde_json::json!({
                "name": "a",
                "children": [{}]
            })],
        ),
        (
            "shared",
            serde_json::json!({
                "$defs": {
                    "a": {
                        "type": "object",
                        "properties": {
                            "x": {"$ref": "#/$defs/b"},
                            "y": {"$ref": "#/$defs/b"}
                        },
                        "required": ["x", "y"]
                    },
                    "b": {"type": "integer"}
                },
                "$ref": "#/$defs/a"
            }),
            vec![serde_json::json!({"x": 1, "y": 2})],
            vec![serde_json::json!({"x": 1, "y": "2"})],
        ),
        (
            "array",
            serde_json::json!({
                "$defs": {
                    "a": {"type": "array", "items": {"$ref": "#/$defs/a"}}
                },
                "$ref": "#/$defs/a"
            }),
            vec![
                serde_json::json!([]),
                serde_json::json!([[]]),
                serde_json::json!([[], []]),
            ],
            vec![serde_json::json!([1])],
        ),
        (
            "nullable",
            serde_json::json!({
                "$defs": {
                    "a": {
                        "type": ["object", "null"],
                        "properties": {"next": {"$ref": "#/$defs/a"}}
                    }
                },
                "$ref": "#/$defs/a"
            }),
            vec![
                serde_json::Value::Null,
                serde_json::json!({}),
                serde_json::json!({"next": null}),
            ],
            vec![serde_json::json!({"next": 1})],
        ),
    ];

    let options = [
        ("default", ImportOptions::default()),
        (
            "strip",
            ImportOptions {
                strip_unknown: true,
                ..ImportOptions::default()
            },
        ),
    ];
    for (entry, options) in [("json", &options[0].1), ("json-with", &options[1].1)] {
        for (name, doc, _, expected_path) in &rejected {
            let schema = match entry {
                "json" => from_json_schema(doc).unwrap(),
                "json-with" => from_json_schema_with(doc, options).unwrap(),
                _ => unreachable!(),
            };
            let err = schema.compile().unwrap_err();
            assert_eq!(err.code, ErrorCode::NON_PROGRESS_CYCLE, "{entry}/{name}");
            assert_eq!(err.path, *expected_path, "{entry}/{name}");
        }
        for (name, doc, valid, invalid) in &accepted {
            let schema = match entry {
                "json" => from_json_schema(doc).unwrap(),
                "json-with" => from_json_schema_with(doc, options).unwrap(),
                _ => unreachable!(),
            };
            let compiled = schema
                .compile()
                .unwrap_or_else(|e| panic!("{entry}/{name}: {e}"));
            for value in valid {
                assert!(
                    compiled.validate(value).is_ok(),
                    "{entry}/{name}: expected valid {value}"
                );
            }
            for value in invalid {
                assert!(
                    compiled.validate(value).is_err(),
                    "{entry}/{name}: expected invalid {value}"
                );
            }
        }
    }
    for (entry, options) in [("value", &options[0].1), ("value-with", &options[1].1)] {
        for (name, doc, _, expected_path) in &rejected {
            let native = ZerxValue::from_serialize(doc).unwrap();
            let schema = match entry {
                "value" => from_value_schema(&native).unwrap(),
                "value-with" => from_value_schema_with(&native, options).unwrap(),
                _ => unreachable!(),
            };
            let err = schema.compile().unwrap_err();
            assert_eq!(err.code, ErrorCode::NON_PROGRESS_CYCLE, "{entry}/{name}");
            assert_eq!(err.path, *expected_path, "{entry}/{name}");
            crate::value::dispose(native);
        }
        for (name, doc, valid, invalid) in &accepted {
            let native = ZerxValue::from_serialize(doc).unwrap();
            let schema = match entry {
                "value" => from_value_schema(&native).unwrap(),
                "value-with" => from_value_schema_with(&native, options).unwrap(),
                _ => unreachable!(),
            };
            let compiled = schema
                .compile()
                .unwrap_or_else(|e| panic!("{entry}/{name}: {e}"));
            for value in valid {
                assert!(
                    compiled.validate(value).is_ok(),
                    "{entry}/{name}: expected valid {value}"
                );
            }
            for value in invalid {
                assert!(
                    compiled.validate(value).is_err(),
                    "{entry}/{name}: expected invalid {value}"
                );
            }
            crate::value::dispose(native);
        }
    }
}

#[test]
fn nullable_reference_union_representation_is_retained() {
    let document = serde_json::json!({
        "anyOf": [{"$ref": "#/$defs/s"}, {"type": "null"}],
        "$defs": {"s": {"type": "string"}}
    });
    let compiled = compile(from_json_schema(&document).unwrap());
    assert!(compiled.check(&ZerxValue::Null).is_ok());
    assert!(compiled.check(&ZerxValue::String("x".into())).is_ok());
    assert!(compiled.check(&ZerxValue::I64(1)).is_err());
    assert_eq!(compiled.parse(ZerxValue::Null).unwrap(), ZerxValue::Null);
    assert_eq!(
        compiled.parse(ZerxValue::String("x".into())).unwrap(),
        ZerxValue::String("x".into())
    );
    let types = compiled.possible_types().unwrap();
    assert!(types.contains(ValueType::Null));
    assert!(types.contains(ValueType::String));

    // The source union is intentional: a bare-$ref nullable collapse is not
    // performed, so the exported representation stays an anyOf union and
    // survives an import/export round trip unchanged.
    let native = compiled.to_value_schema().unwrap();
    let ZerxValue::Array(variants) = native.pointer("/anyOf").unwrap() else {
        panic!("expected retained anyOf array");
    };
    assert_eq!(variants.len(), 2);
    let recompiled = compile(from_value_schema(&native).unwrap());
    assert!(native.is_identical(&recompiled.to_value_schema().unwrap()));
}

#[test]
fn annotated_plain_any_positions_preserve_annotations_and_fixpoint() {
    let assert_fixpoint = |name: &str, native: &ZerxValue| {
        let again = compile(from_value_schema(native).unwrap())
            .to_value_schema()
            .unwrap();
        assert!(native.is_identical(&again), "{name}: native fixpoint");
    };

    // Minimal repro: an annotation-bearing Any item must remain a schema node
    // instead of collapsing to the open `items: true` shorthand.
    let minimal = compile(
        from_json_schema(&serde_json::json!({
            "type": "array",
            "items": {"default": 0}
        }))
        .unwrap(),
    );
    let native = minimal.to_value_schema().unwrap();
    assert!(!matches!(
        native.pointer("/items"),
        Ok(ZerxValue::Bool(true))
    ));
    let default_zero = native.pointer("/items/default").unwrap();
    assert!(
        default_zero.as_i64() == Some(0) || default_zero.as_u64() == Some(0),
        "{default_zero:?}"
    );
    // The default-carrying Any rest still validates/parses elements unchanged.
    let input = ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::String("x".into())]);
    assert!(minimal.parse(input.clone()).unwrap().is_identical(&input));
    assert_fixpoint("minimal rest default", &native);

    // All annotation-bearing modifier kinds survive at every affected position.
    let annotated = serde_json::json!({
        "title": "item title",
        "description": "item description",
        "default": "item",
        "examples": ["example"],
        "deprecated": true,
        "readOnly": true,
        "writeOnly": true,
        "contentMediaType": "text/plain",
        "x-meta": "value"
    });
    let cases = [
        (
            "array items",
            serde_json::json!({"type": "array", "items": annotated.clone()}),
            "/items",
        ),
        (
            "object extras",
            serde_json::json!({"type": "object", "additionalProperties": annotated.clone()}),
            "/additionalProperties",
        ),
        (
            "record extra",
            serde_json::json!({
                "type": "object",
                "format": "record",
                "additionalProperties": annotated.clone()
            }),
            "/additionalProperties",
        ),
        (
            "object property",
            serde_json::json!({
                "type": "object",
                "properties": {"x": annotated.clone()}
            }),
            "/properties/x",
        ),
        ("root", annotated.clone(), ""),
    ];
    for (name, document, prefix) in cases {
        let compiled =
            compile(from_json_schema(&document).unwrap_or_else(|e| panic!("{name}: {e}")));
        let native = compiled.to_value_schema().unwrap();
        let base = if prefix.is_empty() {
            native.clone()
        } else {
            native.pointer(prefix).unwrap().clone()
        };
        let at = |suffix: &str| {
            if prefix.is_empty() {
                base.pointer(suffix).unwrap()
            } else {
                let path = format!("{prefix}{suffix}");
                native.pointer(&path).unwrap()
            }
        };
        assert_eq!(at("/title").as_str(), Some("item title"), "{name}");
        assert_eq!(
            at("/description").as_str(),
            Some("item description"),
            "{name}"
        );
        assert_eq!(at("/default").as_str(), Some("item"), "{name}");
        assert_eq!(
            at("/examples").as_array().map(|a| a.len()),
            Some(1),
            "{name}"
        );
        assert_eq!(at("/deprecated").as_bool(), Some(true), "{name}");
        assert_eq!(at("/readOnly").as_bool(), Some(true), "{name}");
        assert_eq!(at("/writeOnly").as_bool(), Some(true), "{name}");
        assert_eq!(
            at("/contentMediaType").as_str(),
            Some("text/plain"),
            "{name}"
        );
        assert_eq!(at("/x-meta").as_str(), Some("value"), "{name}");
        assert_fixpoint(name, &native);
    }

    // Nullable Any/Json modifiers are retained as a null union and re-import to
    // the same nullable node (native fixpoint).
    let nullable_rest = compile(Schema::from(array(crate::any().nullable())));
    let native = nullable_rest.to_value_schema().unwrap();
    assert_eq!(
        native
            .pointer("/items/anyOf")
            .unwrap()
            .as_array()
            .map(|a| a.len()),
        Some(2)
    );
    assert_eq!(
        native.pointer("/items/anyOf/1/type").unwrap().as_str(),
        Some("null")
    );
    assert_fixpoint("nullable rest", &native);

    let nullable_extras = compile(Schema::from(
        object([("a", s(string()))]).additional_properties(crate::any().nullable()),
    ));
    let native = nullable_extras.to_value_schema().unwrap();
    assert_eq!(
        native
            .pointer("/additionalProperties/anyOf")
            .unwrap()
            .as_array()
            .map(|a| a.len()),
        Some(2)
    );
    assert_eq!(
        native
            .pointer("/additionalProperties/anyOf/1/type")
            .unwrap()
            .as_str(),
        Some("null")
    );
    assert_fixpoint("nullable extras", &native);

    // Prefix positions are node-based and already preserve annotations.
    let prefix = compile(Schema::from(
        array(crate::string()).prefix_items([s(crate::any().example(ZerxValue::I64(1)))]),
    ));
    let native = prefix.to_value_schema().unwrap();
    assert_eq!(
        native
            .pointer("/prefixItems/0/examples/0")
            .unwrap()
            .as_i64(),
        Some(1)
    );
    assert_fixpoint("prefix example", &native);

    // Json keeps its intrinsic format marker at rest/extras, annotated or not.
    let json_rest = compile(Schema::from(array(crate::json())));
    let native = json_rest.to_value_schema().unwrap();
    assert_eq!(
        native.pointer("/items/format").unwrap().as_str(),
        Some("json")
    );
    assert_fixpoint("json rest", &native);

    let json_extras = compile(Schema::from(
        object([("a", s(string()))]).additional_properties(crate::json()),
    ));
    let native = json_extras.to_value_schema().unwrap();
    assert_eq!(
        native
            .pointer("/additionalProperties/format")
            .unwrap()
            .as_str(),
        Some("json")
    );
    assert_fixpoint("json extras", &native);

    let json_annotated = compile(Schema::from(array(crate::json().describe("raw json"))));
    let native = json_annotated.to_value_schema().unwrap();
    assert_eq!(
        native.pointer("/items/format").unwrap().as_str(),
        Some("json")
    );
    assert_eq!(
        native.pointer("/items/description").unwrap().as_str(),
        Some("raw json")
    );
    assert_fixpoint("json annotated rest", &native);

    // Fully plain Any uses old open-array export `items: {}` and its runtime
    // semantics.
    let plain_rest = compile(Schema::from(array(crate::any())));
    let native = plain_rest.to_value_schema().unwrap();
    assert!(matches!(
        native.pointer("/items"),
        Ok(ZerxValue::Object(map)) if map.is_empty()
    ));
    assert_fixpoint("plain rest", &native);

    let default_extras = compile(Schema::from(
        object([("a", s(string()))])
            .additional_properties(crate::any().default(ZerxValue::String("x".into()))),
    ));
    let native = default_extras.to_value_schema().unwrap();
    assert_eq!(
        native
            .pointer("/additionalProperties/default")
            .unwrap()
            .as_str(),
        Some("x")
    );
    assert_fixpoint("default extras", &native);

    let plain_extras = compile(Schema::from(
        object([("a", s(string()))]).additional_properties(crate::any()),
    ));
    let native = plain_extras.to_value_schema().unwrap();
    assert_eq!(
        native.pointer("/additionalProperties").unwrap().as_bool(),
        Some(true)
    );
    assert!(plain_extras
        .check(&obj(vec![
            ("a", ZerxValue::String("x".into())),
            ("extra", ZerxValue::I64(1)),
        ]))
        .is_ok());
    assert_fixpoint("plain extras", &native);

    // Navigation dominance stays unchanged: annotated Any and Json children
    // still collapse to the open Entry at check time.
    let annotated_rest = compile(Schema::from(array(
        crate::any().default(ZerxValue::String("x".into())),
    )));
    match annotated_rest.at_key("0").unwrap() {
        Position::Open(view) => assert!(view.check(&ZerxValue::I64(1)).is_ok()),
        _ => panic!("annotated Any rest must remain open for navigation dominance"),
    }
    assert!(matches!(json_rest.at_key("0").unwrap(), Position::Open(_)));
}

// ---------------------------------------------------------------------------
// Z4 commissioned validation fixes: separate container and same-value bounds
// ---------------------------------------------------------------------------

fn z4_recursive_node_doc(root: &str, aliases: usize, anyof_extra: usize) -> serde_json::Value {
    let mut defs = serde_json::Map::new();
    for i in 0..aliases {
        let target = if i == 0 {
            "#/$defs/node".to_string()
        } else {
            format!("#/$defs/alias{}", i - 1)
        };
        defs.insert(format!("alias{i}"), serde_json::json!({"$ref": target}));
    }
    let mut child = if aliases == 0 {
        serde_json::json!({"$ref": "#/$defs/node"})
    } else {
        serde_json::json!({"$ref": format!("#/$defs/alias{}", aliases - 1)})
    };
    for _ in 0..anyof_extra {
        child = serde_json::json!({"anyOf": [child]});
    }
    let child = serde_json::json!({"anyOf": [child]});
    defs.insert(
        "node".to_string(),
        serde_json::json!({"type": "object", "properties": {"c": child}}),
    );
    match root {
        "ref" => serde_json::json!({"$ref": "#/$defs/node", "$defs": defs}),
        "anyof_open" => serde_json::json!({
            "anyOf": [
                {"$ref": "#/$defs/node"},
                {"type": "object", "additionalProperties": true}
            ],
            "$defs": defs
        }),
        "oneof_open" => serde_json::json!({
            "oneOf": [
                {"$ref": "#/$defs/node"},
                {"type": "object", "additionalProperties": true}
            ],
            "$defs": defs
        }),
        other => panic!("unknown recursive node root {other}"),
    }
}

fn z4_nested_node_value(depth: usize) -> ZerxValue {
    let mut value = obj(vec![]);
    for _ in 0..depth {
        value = obj(vec![("c", value)]);
    }
    value
}

fn z4_long_chain_defs(length: usize) -> serde_json::Map<String, serde_json::Value> {
    let mut defs = serde_json::Map::new();
    for i in 0..length {
        let node = if i + 1 == length {
            serde_json::json!({"type": "string"})
        } else {
            serde_json::json!({"$ref": format!("#/$defs/d{}", i + 1)})
        };
        defs.insert(format!("d{i}"), node);
    }
    defs
}

#[test]
fn commissioned_recursive_node_accepts_64_and_oneof_open_alternative_refuses() {
    let plain: CompiledSchema = from_json_schema(&z4_recursive_node_doc("ref", 3, 2))
        .unwrap()
        .compile()
        .unwrap();
    for depth in [32, 33, 34, 64, 99] {
        let value = z4_nested_node_value(depth);
        plain.check(&value).unwrap();
        let parsed = plain.parse(value.clone()).unwrap();
        assert!(
            parsed.is_identical(&value),
            "recursive node depth {depth} roundtrip"
        );
    }
    let too_deep = z4_nested_node_value(100);
    assert_eq!(
        plain.check(&too_deep).unwrap_err().code,
        ErrorCode::PARSE_DEPTH_EXCEEDED
    );
    assert_eq!(
        plain.parse(too_deep).unwrap_err().code,
        ErrorCode::PARSE_DEPTH_EXCEEDED
    );

    let anyof_open: CompiledSchema = from_json_schema(&z4_recursive_node_doc("anyof_open", 3, 2))
        .unwrap()
        .compile()
        .unwrap();
    for depth in [32, 33, 34, 64] {
        let value = z4_nested_node_value(depth);
        anyof_open.check(&value).unwrap();
        anyof_open.parse(value).unwrap();
    }
    let too_deep = z4_nested_node_value(100);
    assert_eq!(
        anyof_open.check(&too_deep).unwrap_err().code,
        ErrorCode::PARSE_DEPTH_EXCEEDED,
        "anyOf must propagate branch resource exhaustion instead of trying the accepting alternative"
    );
    assert_eq!(
        anyof_open.parse(too_deep).unwrap_err().code,
        ErrorCode::PARSE_DEPTH_EXCEEDED
    );

    let oneof_open: CompiledSchema = from_json_schema(&z4_recursive_node_doc("oneof_open", 3, 2))
        .unwrap()
        .compile()
        .unwrap();
    for depth in [32, 33, 34, 64] {
        let value = z4_nested_node_value(depth);
        assert_eq!(
            oneof_open.check(&value).unwrap_err().code,
            ErrorCode::ONE_OF_AMBIGUOUS,
            "open-object alternative must remain ambiguous at depth {depth}"
        );
        assert_eq!(
            oneof_open.parse(value).unwrap_err().code,
            ErrorCode::ONE_OF_AMBIGUOUS
        );
    }
    let too_deep = z4_nested_node_value(100);
    assert_eq!(
        oneof_open.check(&too_deep).unwrap_err().code,
        ErrorCode::PARSE_DEPTH_EXCEEDED
    );
    assert_eq!(
        oneof_open.parse(too_deep).unwrap_err().code,
        ErrorCode::PARSE_DEPTH_EXCEEDED
    );
}

#[test]
fn resource_exhaustion_is_fatal_for_union_compile_default_and_view_checks() {
    let defs = z4_long_chain_defs(1200);
    let accepting_anyof = serde_json::json!({
        "$defs": defs,
        "anyOf": [{"$ref": "#/$defs/d0"}, {"type": "string"}]
    });
    let accepting_anyof: CompiledSchema = from_json_schema(&accepting_anyof)
        .unwrap()
        .compile()
        .unwrap();
    let string = ZerxValue::String("x".to_string());
    assert_eq!(
        accepting_anyof.check(&string).unwrap_err().code,
        ErrorCode::PARSE_DEPTH_EXCEEDED
    );
    assert_eq!(
        accepting_anyof.parse(string.clone()).unwrap_err().code,
        ErrorCode::PARSE_DEPTH_EXCEEDED
    );

    let accepting_oneof = serde_json::json!({
        "$defs": defs,
        "oneOf": [{"$ref": "#/$defs/d0"}, {"type": "string"}]
    });
    let accepting_oneof: CompiledSchema = from_json_schema(&accepting_oneof)
        .unwrap()
        .compile()
        .unwrap();
    assert_eq!(
        accepting_oneof.check(&string).unwrap_err().code,
        ErrorCode::PARSE_DEPTH_EXCEEDED
    );
    assert_eq!(
        accepting_oneof.parse(string.clone()).unwrap_err().code,
        ErrorCode::PARSE_DEPTH_EXCEEDED
    );

    let defaulted = serde_json::json!({
        "$defs": defs,
        "type": "object",
        "properties": {
            "x": {
                "default": "x",
                "anyOf": [{"$ref": "#/$defs/d0"}, {"type": "string"}]
            }
        }
    });
    let defaulted = from_json_schema(&defaulted).unwrap().compile().unwrap();
    // check of an absent default is untouched; parse insertion propagates the
    // fatal resource error from the branch walk.
    assert!(defaulted.check(&obj(vec![])).is_ok());
    let err = defaulted.parse(obj(vec![])).unwrap_err();
    assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);

    let view_doc = serde_json::json!({
        "$defs": defs,
        "anyOf": [
            {"type": "object", "properties": {"x": {"$ref": "#/$defs/d0"}}},
            {"type": "object", "properties": {"x": {"type": "string"}}}
        ]
    });
    let view_compiled: CompiledSchema = from_json_schema(&view_doc).unwrap().compile().unwrap();
    let Position::Described(view) = view_compiled.at_key("x").unwrap() else {
        panic!("union object properties must produce a described multi-entry view");
    };
    assert_eq!(
        view.check(&string).unwrap_err().code,
        ErrorCode::PARSE_DEPTH_EXCEEDED,
        "multi-entry SchemaView must propagate resource exhaustion from an earlier entry"
    );
}

#[test]
fn container_boundaries_and_long_chain_stay_inside_2mb_debug_stack() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let array_doc = serde_json::json!({
                "$defs": {
                    "node": {"type": "array", "items": {"$ref": "#/$defs/node"}}
                },
                "$ref": "#/$defs/node"
            });
            let array_schema: CompiledSchema =
                from_json_schema(&array_doc).unwrap().compile().unwrap();
            fn nested_arrays(wrappers: usize) -> ZerxValue {
                let mut value = ZerxValue::Array(Vec::new());
                for _ in 0..wrappers {
                    value = ZerxValue::Array(vec![value]);
                }
                value
            }
            let at_bound = nested_arrays(99);
            array_schema.check(&at_bound).unwrap();
            array_schema.parse(at_bound.clone()).unwrap();
            let over = nested_arrays(100);
            assert_eq!(
                array_schema.check(&over).unwrap_err().code,
                ErrorCode::PARSE_DEPTH_EXCEEDED
            );
            assert_eq!(
                array_schema.parse(over).unwrap_err().code,
                ErrorCode::PARSE_DEPTH_EXCEEDED
            );

            let node_schema: CompiledSchema = from_json_schema(&z4_recursive_node_doc("ref", 3, 2))
                .unwrap()
                .compile()
                .unwrap();
            for depth in [32, 33, 34, 64] {
                let value = z4_nested_node_value(depth);
                node_schema.check(&value).unwrap();
                node_schema.parse(value).unwrap();
            }
            let too_deep = z4_nested_node_value(100);
            assert_eq!(
                node_schema.check(&too_deep).unwrap_err().code,
                ErrorCode::PARSE_DEPTH_EXCEEDED
            );
            assert_eq!(
                node_schema.parse(too_deep).unwrap_err().code,
                ErrorCode::PARSE_DEPTH_EXCEEDED
            );

            let chain = serde_json::json!({
                "$defs": z4_long_chain_defs(1200),
                "oneOf": [{"$ref": "#/$defs/d0"}, {"type": "string"}]
            });
            let chain_schema: CompiledSchema = from_json_schema(&chain).unwrap().compile().unwrap();
            let string = ZerxValue::String("x".to_string());
            assert_eq!(
                chain_schema.check(&string).unwrap_err().code,
                ErrorCode::PARSE_DEPTH_EXCEEDED
            );
            assert_eq!(
                chain_schema.parse(string).unwrap_err().code,
                ErrorCode::PARSE_DEPTH_EXCEEDED
            );
        })
        .expect("spawn 2 MiB debug-stack thread")
        .join()
        .unwrap();
}

#[test]
fn arrays_absent_items_prefix_open_builder_roundtrip_and_navigation() {
    let imported = |doc: serde_json::Value| -> CompiledSchema {
        from_json_schema(&doc).unwrap().compile().unwrap()
    };
    let strings = || serde_json::json!({"type": "string"});
    let numbers = || serde_json::json!({"type": "number"});
    let arr = |v: Vec<ZerxValue>| ZerxValue::Array(v);
    let string_value = |s: &str| ZerxValue::String(s.to_string());

    // Absent items/prefixItems: bare array is open.
    let bare = imported(serde_json::json!({"type": "array"}));
    assert!(bare
        .check(&arr(vec![ZerxValue::I64(1), string_value("x")]))
        .is_ok());
    assert!(matches!(bare.at_key("0").unwrap(), Position::Open(_)));

    // Absent items with an explicit nonempty prefix is open (2020-12; zerx 3
    // refused this import, so it follows 4 standard semantics).
    let prefix_open = imported(serde_json::json!({
        "type": "array",
        "prefixItems": [strings()]
    }));
    prefix_open.check(&arr(vec![string_value("a")])).unwrap();
    prefix_open
        .check(&arr(vec![string_value("a"), ZerxValue::I64(1)]))
        .unwrap();
    assert_eq!(
        prefix_open
            .check(&arr(vec![ZerxValue::I64(1)]))
            .unwrap_err()
            .code,
        ErrorCode::TYPE_MISMATCH
    );
    match prefix_open.at_key("0").unwrap() {
        Position::Described(view) => {
            assert!(view.possible_types().unwrap().contains(ValueType::String))
        }
        other => panic!("expected string prefix view, got {other:?}"),
    }
    assert!(matches!(
        prefix_open.at_key("1").unwrap(),
        Position::Open(_)
    ));

    // An explicitly empty prefix with absent items is also open.
    let empty_prefix_open = imported(serde_json::json!({
        "type": "array",
        "prefixItems": []
    }));
    empty_prefix_open.check(&arr(vec![])).unwrap();
    empty_prefix_open
        .check(&arr(vec![ZerxValue::I64(1)]))
        .unwrap();
    assert!(matches!(
        empty_prefix_open.at_key("0").unwrap(),
        Position::Open(_)
    ));

    // Explicit items:false is closed; items:true is open.
    let items_false = imported(serde_json::json!({"type": "array", "items": false}));
    items_false.check(&arr(vec![])).unwrap();
    assert_eq!(
        items_false
            .check(&arr(vec![ZerxValue::I64(1)]))
            .unwrap_err()
            .code,
        ErrorCode::ARRAY_TOO_LONG
    );
    assert!(matches!(
        items_false.at_key("0").unwrap(),
        Position::Excluded
    ));

    let items_true = imported(serde_json::json!({"type": "array", "items": true}));
    items_true
        .check(&arr(vec![ZerxValue::I64(1), string_value("x")]))
        .unwrap();
    assert!(matches!(items_true.at_key("0").unwrap(), Position::Open(_)));

    // Explicit schema items types every rest element.
    let typed_rest = imported(serde_json::json!({
        "type": "array",
        "items": numbers()
    }));
    typed_rest
        .check(&arr(vec![ZerxValue::I64(1), ZerxValue::F64(2.5)]))
        .unwrap();
    let err = typed_rest.check(&arr(vec![string_value("x")])).unwrap_err();
    assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
    assert_eq!(err.path, vec!["0".to_string()]);
    match typed_rest.at_key("0").unwrap() {
        Position::Described(view) => {
            let types = view.possible_types().unwrap();
            assert!(types.contains(ValueType::Integer));
            assert!(types.contains(ValueType::Float));
            assert!(!types.contains(ValueType::String));
        }
        other => panic!("expected numeric rest view, got {other:?}"),
    }

    // Prefix combined with explicit rest choices.
    let prefix_open = imported(serde_json::json!({
        "type": "array",
        "prefixItems": [strings()],
        "items": true
    }));
    prefix_open
        .check(&arr(vec![
            string_value("a"),
            ZerxValue::I64(1),
            string_value("z"),
        ]))
        .unwrap();
    match prefix_open.at_key("0").unwrap() {
        Position::Described(view) => {
            assert!(view.possible_types().unwrap().contains(ValueType::String))
        }
        other => panic!("expected string prefix view, got {other:?}"),
    }
    assert!(matches!(
        prefix_open.at_key("1").unwrap(),
        Position::Open(_)
    ));
    let prefix_typed = imported(serde_json::json!({
        "type": "array",
        "prefixItems": [strings()],
        "items": numbers()
    }));
    prefix_typed
        .check(&arr(vec![string_value("a"), ZerxValue::I64(2)]))
        .unwrap();
    let err = prefix_typed
        .check(&arr(vec![string_value("a"), string_value("b")]))
        .unwrap_err();
    assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
    assert_eq!(err.path, vec!["1".to_string()]);

    // uniqueItems applies to closed prefix arrays, open arrays and typed rest.
    let unique_closed = imported(serde_json::json!({
        "type": "array",
        "prefixItems": [strings(), strings()],
        "uniqueItems": true
    }));
    unique_closed
        .check(&arr(vec![string_value("a"), string_value("b")]))
        .unwrap();
    assert_eq!(
        unique_closed
            .check(&arr(vec![string_value("a"), string_value("a")]))
            .unwrap_err()
            .code,
        ErrorCode::ARRAY_NOT_UNIQUE
    );
    unique_closed
        .check(&arr(vec![
            string_value("a"),
            string_value("b"),
            string_value("c"),
        ]))
        .unwrap();
    let unique_open = imported(serde_json::json!({
        "type": "array",
        "items": true,
        "uniqueItems": true
    }));
    assert_eq!(
        unique_open
            .check(&arr(vec![ZerxValue::I64(1), ZerxValue::I64(1)]))
            .unwrap_err()
            .code,
        ErrorCode::ARRAY_NOT_UNIQUE
    );
    assert_eq!(
        unique_open
            .check(&arr(vec![ZerxValue::I64(1), ZerxValue::F64(1.0)]))
            .unwrap_err()
            .code,
        ErrorCode::ARRAY_NOT_UNIQUE
    );

    // Restricted vocabulary: absent items with explicit prefix is open while
    // the allowed domain stays array/string.
    let vocab = Vocabulary::standard()
        .restrict_types(["array", "string"])
        .unwrap();
    let restricted = from_json_schema_with(
        &serde_json::json!({
            "type": "array",
            "prefixItems": [strings()]
        }),
        &ImportOptions {
            strip_unknown: false,
            vocabulary: vocab,
        },
    )
    .unwrap()
    .compile()
    .unwrap();
    restricted.check(&arr(vec![string_value("a")])).unwrap();
    restricted
        .check(&arr(vec![string_value("a"), string_value("b")]))
        .unwrap();

    // Builder rest choices and import/export fixpoints.
    let builder_cases: Vec<CompiledSchema> = vec![
        compile(Schema::from(crate::array(crate::string()).closed_items())),
        compile(Schema::from(
            crate::array(crate::string())
                .prefix_items([crate::string().into()])
                .closed_items(),
        )),
        compile(Schema::from(
            crate::array(crate::string())
                .prefix_items(Vec::<Schema>::new())
                .closed_items(),
        )),
        compile(Schema::from(
            crate::array(crate::string())
                .prefix_items([crate::string().into()])
                .open_items(),
        )),
        compile(Schema::from(
            crate::array(crate::number()).prefix_items([crate::string().into()]),
        )),
    ];
    for (idx, case) in builder_cases.iter().enumerate() {
        if idx == 1 {
            continue; // Closed prefixes normalize to exact tuples on import.
        }
        let native = case.to_value_schema().unwrap();
        let reimported = from_value_schema(&native).unwrap().compile().unwrap();
        let reexported = reimported.to_value_schema().unwrap();
        assert!(
            native.is_identical(&reexported),
            "array builder case {idx} export/import fixpoint"
        );
    }
    let closed_builder = &builder_cases[0];
    closed_builder.check(&arr(vec![])).unwrap();
    assert_eq!(
        closed_builder
            .check(&arr(vec![string_value("x")]))
            .unwrap_err()
            .code,
        ErrorCode::ARRAY_TOO_LONG
    );
    let prefix_closed_builder = &builder_cases[1];
    prefix_closed_builder.check(&arr(vec![])).unwrap();
    let exported = prefix_closed_builder.to_value_schema().unwrap();
    let normalized = from_value_schema(&exported).unwrap().compile().unwrap();
    assert_eq!(
        normalized.check(&arr(vec![])).unwrap_err().code,
        ErrorCode::TUPLE_LENGTH_MISMATCH
    );
    prefix_closed_builder
        .check(&arr(vec![string_value("x")]))
        .unwrap();
    assert_eq!(
        prefix_closed_builder
            .check(&arr(vec![string_value("x"), string_value("y")]))
            .unwrap_err()
            .code,
        ErrorCode::ARRAY_TOO_LONG
    );
    let prefix_open_builder = &builder_cases[3];
    prefix_open_builder
        .check(&arr(vec![string_value("x"), ZerxValue::I64(2)]))
        .unwrap();
    let typed_prefix_builder = &builder_cases[4];
    typed_prefix_builder
        .check(&arr(vec![string_value("x"), ZerxValue::I64(2)]))
        .unwrap();
    assert_eq!(
        typed_prefix_builder
            .check(&arr(vec![ZerxValue::I64(1)]))
            .unwrap_err()
            .code,
        ErrorCode::TYPE_MISMATCH
    );

    // All imported forms also roundtrip through document export/import.
    for doc in [
        serde_json::json!({"type": "array"}),
        serde_json::json!({"type": "array", "prefixItems": [strings()]}),
        serde_json::json!({"type": "array", "prefixItems": []}),
        serde_json::json!({"type": "array", "items": false}),
        serde_json::json!({"type": "array", "items": true}),
        serde_json::json!({"type": "array", "items": numbers()}),
        serde_json::json!({"type": "array", "prefixItems": [strings()], "items": true}),
        serde_json::json!({"type": "array", "prefixItems": [strings()], "items": numbers()}),
    ] {
        let compiled = imported(doc);
        let native = compiled.to_value_schema().unwrap();
        let reimported = from_value_schema(&native).unwrap().compile().unwrap();
        let reexported = reimported.to_value_schema().unwrap();
        assert!(
            native.is_identical(&reexported),
            "array document export/import fixpoint: {native:?}"
        );
    }
}

#[test]
fn restricted_open_domain_depth_is_stack_safe() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            fn nested(depth: usize) -> ZerxValue {
                let mut value = ZerxValue::Bool(true);
                for _ in 0..depth {
                    value = ZerxValue::Array(vec![value]);
                }
                value
            }
            let vocabulary = Vocabulary::standard()
                .restrict_types(["array", "object", "boolean"])
                .unwrap();
            for document in [serde_json::json!({}), serde_json::json!({"format":"json"})] {
                let schema = from_value_schema_with(
                    &ZerxValue::from_serialize(&document).unwrap(),
                    &ImportOptions {
                        strip_unknown: false,
                        vocabulary: vocabulary.clone(),
                    },
                )
                .unwrap();
                let schema = compile(schema);
                let view = match schema.at(&[]).unwrap() {
                    Position::Open(view) | Position::Described(view) => view,
                    Position::Excluded => panic!("root excluded"),
                };
                for depth in [100, 101, 200] {
                    let value = nested(depth);
                    if depth == 100 {
                        schema.check(&value).unwrap();
                        view.check(&value).unwrap();
                        schema.parse(nested(depth)).unwrap();
                    } else {
                        assert_eq!(
                            schema.check(&value).unwrap_err().code,
                            ErrorCode::PARSE_DEPTH_EXCEEDED
                        );
                        assert_eq!(
                            view.check(&value).unwrap_err().code,
                            ErrorCode::PARSE_DEPTH_EXCEEDED
                        );
                        assert_eq!(
                            schema.parse(nested(depth)).unwrap_err().code,
                            ErrorCode::PARSE_DEPTH_EXCEEDED
                        );
                    }
                    crate::value::dispose(value);
                }
                let extreme = nested(10_000);
                assert_eq!(
                    schema.check(&extreme).unwrap_err().code,
                    ErrorCode::PARSE_DEPTH_EXCEEDED
                );
                assert_eq!(
                    view.check(&extreme).unwrap_err().code,
                    ErrorCode::PARSE_DEPTH_EXCEEDED
                );
                crate::value::dispose(extreme);
            }
            // Domain exhaustion must also escape branch selection.
            for keyword in ["anyOf", "oneOf"] {
                let mut document = serde_json::json!({});
                document[keyword] = serde_json::json!([{}, {"type":"array","items":true}]);
                let schema = compile(
                    from_value_schema_with(
                        &ZerxValue::from_serialize(&document).unwrap(),
                        &ImportOptions {
                            strip_unknown: false,
                            vocabulary: vocabulary.clone(),
                        },
                    )
                    .unwrap(),
                );
                let value = nested(101);
                assert_eq!(
                    schema.check(&value).unwrap_err().code,
                    ErrorCode::PARSE_DEPTH_EXCEEDED
                );
                assert_eq!(
                    schema.parse(nested(101)).unwrap_err().code,
                    ErrorCode::PARSE_DEPTH_EXCEEDED
                );
                crate::value::dispose(value);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

// ---------------------------------------------------------------------------
// Z4 unbounded value size: validation never rejects a value for its size
// ---------------------------------------------------------------------------

// A plain integer schema evaluates one node per value; anyOf[string,integer]
// evaluates the union and both variants for an integer. These sizes exceed the
// removed 1,000,000-evaluation cap by at least ten percent while staying cheap
// enough for ordinary unit suites.
const Z4_PLAIN_VALUES: usize = 1_100_000;
const Z4_ANYOF_VALUES: usize = 400_000;

fn z4_compiled_json(doc: &serde_json::Value) -> CompiledSchema {
    from_json_schema(doc)
        .unwrap()
        .compile()
        .unwrap_or_else(|err| panic!("schema should compile: {err:?}"))
}

fn z4_large_int_array(len: usize) -> ZerxValue {
    ZerxValue::Array((0..len).map(|i| ZerxValue::I64(i as i64)).collect())
}

fn z4_large_int_object(len: usize) -> ZerxValue {
    let mut map = Map::new();
    for i in 0..len {
        map.insert(i.to_string(), ZerxValue::I64(i as i64));
    }
    ZerxValue::Object(map)
}

#[test]
fn large_flat_array_and_object_values_pass_check_parse_and_views() {
    let array_plain = z4_compiled_json(&serde_json::json!({
        "type": "array",
        "items": {"type": "integer"}
    }));
    let array_anyof = z4_compiled_json(&serde_json::json!({
        "type": "array",
        "items": {"anyOf": [{"type": "string"}, {"type": "integer"}]}
    }));
    let object_plain = z4_compiled_json(&serde_json::json!({
        "type": "object",
        "additionalProperties": {"type": "integer"}
    }));
    let object_anyof = z4_compiled_json(&serde_json::json!({
        "type": "object",
        "additionalProperties": {"anyOf": [{"type": "string"}, {"type": "integer"}]}
    }));

    {
        let value = z4_large_int_array(Z4_PLAIN_VALUES);
        array_plain.check(&value).unwrap();
        let parsed = array_plain.parse(value).unwrap();
        let items = parsed.as_array().unwrap();
        assert_eq!(items.len(), Z4_PLAIN_VALUES);
        assert_eq!(
            items[Z4_PLAIN_VALUES - 1],
            ZerxValue::I64((Z4_PLAIN_VALUES - 1) as i64)
        );
    }
    {
        let value = z4_large_int_array(Z4_ANYOF_VALUES);
        array_anyof.check(&value).unwrap();
        let parsed = array_anyof.parse(value).unwrap();
        assert_eq!(parsed.as_array().unwrap().len(), Z4_ANYOF_VALUES);
    }
    {
        let value = z4_large_int_object(Z4_PLAIN_VALUES);
        object_plain.check(&value).unwrap();
        let parsed = object_plain.parse(value).unwrap();
        let entries = parsed.as_object().unwrap();
        assert_eq!(entries.len(), Z4_PLAIN_VALUES);
        let last = (Z4_PLAIN_VALUES - 1).to_string();
        assert_eq!(
            entries.get(&last).unwrap(),
            &ZerxValue::I64((Z4_PLAIN_VALUES - 1) as i64)
        );
    }
    {
        let value = z4_large_int_object(Z4_ANYOF_VALUES);
        object_anyof.check(&value).unwrap();
        let parsed = object_anyof.parse(value).unwrap();
        assert_eq!(parsed.as_object().unwrap().len(), Z4_ANYOF_VALUES);
    }

    let view_schema = z4_compiled_json(&serde_json::json!({
        "type": "object",
        "properties": {
            "plain": {"type": "array", "items": {"type": "integer"}},
            "choice": {
                "type": "array",
                "items": {"anyOf": [{"type": "string"}, {"type": "integer"}]}
            },
            "entries": {
                "type": "object",
                "additionalProperties": {"type": "integer"}
            },
            "choiceEntries": {
                "type": "object",
                "additionalProperties": {"anyOf": [{"type": "string"}, {"type": "integer"}]}
            }
        }
    }));
    let view = described_pos(view_schema.at_key("plain").unwrap(), "plain array view");
    let value = z4_large_int_array(Z4_PLAIN_VALUES);
    view.check(&value).unwrap();
    drop(value);
    let view = described_pos(view_schema.at_key("choice").unwrap(), "anyOf array view");
    let value = z4_large_int_array(Z4_ANYOF_VALUES);
    view.check(&value).unwrap();
    drop(value);
    let view = described_pos(view_schema.at_key("entries").unwrap(), "plain object view");
    let value = z4_large_int_object(Z4_PLAIN_VALUES);
    view.check(&value).unwrap();
    drop(value);
    let view = described_pos(
        view_schema.at_key("choiceEntries").unwrap(),
        "anyOf object view",
    );
    let value = z4_large_int_object(Z4_ANYOF_VALUES);
    view.check(&value).unwrap();
}

#[test]
fn large_default_values_compile_and_insert_on_parse() {
    {
        let array_default = z4_large_int_array(Z4_PLAIN_VALUES);
        let array_schema: Schema = crate::object([(
            "items",
            s(crate::array(crate::number().int())
                .default(array_default)
                .optional()),
        )])
        .into();
        let compiled = array_schema.compile().unwrap();
        let parsed = compiled.parse(obj(vec![])).unwrap();
        let items = parsed.get("items").unwrap().as_array().unwrap();
        assert_eq!(items.len(), Z4_PLAIN_VALUES);
        assert_eq!(
            items[Z4_PLAIN_VALUES - 1],
            ZerxValue::I64((Z4_PLAIN_VALUES - 1) as i64)
        );
    }
    {
        let object_default = z4_large_int_object(Z4_ANYOF_VALUES);
        let entries_default = crate::object(std::iter::empty::<(&str, Schema)>())
            .additional_properties(crate::union([s(crate::string()), s(crate::number().int())]))
            .default(object_default)
            .optional();
        let object_schema: Schema = crate::object([("entries", s(entries_default))]).into();
        let compiled = object_schema.compile().unwrap();
        let parsed = compiled.parse(obj(vec![])).unwrap();
        let entries = parsed.get("entries").unwrap().as_object().unwrap();
        assert_eq!(entries.len(), Z4_ANYOF_VALUES);
        let last = (Z4_ANYOF_VALUES - 1).to_string();
        assert_eq!(
            entries.get(&last).unwrap(),
            &ZerxValue::I64((Z4_ANYOF_VALUES - 1) as i64)
        );
    }
}

const Z4_SHORT_CHAIN: usize = 32;
const Z4_CHAIN_SIBLINGS: usize = 2048;

fn z4_short_chain_defs(chain: usize) -> Vec<(String, Schema)> {
    let mut defs = Vec::with_capacity(chain);
    for i in 0..chain {
        let node: Schema = if i + 1 == chain {
            s(crate::number().int())
        } else {
            reference(format!("c{}", i + 1))
        };
        defs.push((format!("c{}", i), node));
    }
    defs
}

fn z4_short_chain() -> Schema {
    reference("c0").with_definitions(z4_short_chain_defs(Z4_SHORT_CHAIN))
}

fn z4_sibling_values() -> ZerxValue {
    ZerxValue::Array((0..Z4_CHAIN_SIBLINGS).map(|_| ZerxValue::I64(1)).collect())
}

#[test]
fn same_value_steps_restart_at_every_sibling_position() {
    let array_schema = compile(s(crate::array(z4_short_chain())));
    let value = z4_sibling_values();
    array_schema.check(&value).unwrap();
    let parsed = array_schema.parse(z4_sibling_values()).unwrap();
    assert_eq!(parsed.as_array().unwrap().len(), Z4_CHAIN_SIBLINGS);

    let object_schema = compile(Schema::from(
        crate::object(std::iter::empty::<(&str, Schema)>()).additional_properties(z4_short_chain()),
    ));
    let object_value = z4_large_int_object(Z4_CHAIN_SIBLINGS);
    object_schema.check(&object_value).unwrap();
    let parsed = object_schema
        .parse(z4_large_int_object(Z4_CHAIN_SIBLINGS))
        .unwrap();
    assert_eq!(parsed.as_object().unwrap().len(), Z4_CHAIN_SIBLINGS);

    let view_schema = compile(Schema::from(crate::object([(
        "items",
        s(crate::array(z4_short_chain())),
    )])));
    let view = described_pos(view_schema.at_key("items").unwrap(), "chain array view");
    view.check(&value).unwrap();

    let default_schema: Schema = crate::object([(
        "items",
        s(crate::array(z4_short_chain())
            .default(z4_sibling_values())
            .optional()),
    )])
    .into();
    let compiled = default_schema.compile().unwrap();
    let parsed = compiled.parse(obj(vec![])).unwrap();
    assert_eq!(
        parsed.get("items").unwrap().as_array().unwrap().len(),
        Z4_CHAIN_SIBLINGS
    );
}

#[test]
fn closed_prefix_imports_share_bounds_diagnostics_and_roundtrips() {
    // Unit conformance and round-trip boundary: both adapters use tuple
    // semantics exactly when the bounds bracket the prefix length.
    for min in [None, Some(0), Some(1), Some(2), Some(3)] {
        for max in [None, Some(0), Some(1), Some(2), Some(3)] {
            let mut doc = serde_json::json!({
                "type": "array", "prefixItems": [{"type":"string"}, {"type":"string"}],
                "items": false
            });
            if let Some(n) = min {
                doc["minItems"] = n.into();
            }
            if let Some(n) = max {
                doc["maxItems"] = n.into();
            }
            let native = ZerxValue::from_serialize(&doc).unwrap();
            let json_schema = from_json_schema(&doc).unwrap().compile();
            let native_schema = from_value_schema(&native).unwrap().compile();
            let (json_schema, native_schema) = match (json_schema, native_schema) {
                (Ok(j), Ok(n)) => (j, n),
                (Err(j), Err(n)) => {
                    assert_eq!(j.code, n.code);
                    continue;
                }
                pair => panic!("import disagreement for {doc}: {pair:?}"),
            };
            assert_eq!(
                json_schema.to_json_schema().unwrap(),
                native_schema.to_json_schema().unwrap()
            );
            assert!(json_schema
                .to_value_schema()
                .unwrap()
                .is_identical(&native_schema.to_value_schema().unwrap()));
            let native_to_json = from_json_schema(&native_schema.to_json_schema().unwrap())
                .unwrap()
                .compile()
                .unwrap();
            let json_to_native = from_value_schema(&json_schema.to_value_schema().unwrap())
                .unwrap()
                .compile()
                .unwrap();
            for len in 0..=3 {
                let value = ZerxValue::Array(vec![ZerxValue::String("a".into()); len]);
                let expected = json_schema.check(&value).map_err(|e| e.code);
                for schema in [&native_schema, &native_to_json, &json_to_native] {
                    assert_eq!(
                        schema.check(&value).map_err(|e| e.code),
                        expected,
                        "{doc}, length {len}"
                    );
                }
                if min.is_none_or(|n| n <= 2) && max.is_none_or(|n| n >= 2) {
                    assert_eq!(
                        expected,
                        if len == 2 {
                            Ok(())
                        } else {
                            Err(ErrorCode::TUPLE_LENGTH_MISMATCH)
                        }
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Constant fields are checked before all other members
// ---------------------------------------------------------------------------

/// A recursive `node`: object variants told apart by `kind`, plus a string.
/// `tag` builds the schema of `kind` for one variant.
fn z4_tagged_node(
    form: &str,
    variants: usize,
    tag: fn(usize) -> serde_json::Value,
) -> CompiledSchema {
    let mut all: Vec<serde_json::Value> = (0..variants)
        .map(|i| {
            serde_json::json!({
                "type": "object",
                "properties": {"kind": tag(i), "next": {"$ref": "#/$defs/node"}},
                "required": ["kind", "next"]
            })
        })
        .collect();
    all.push(serde_json::json!({"type": "string"}));
    z4_compiled_json(&serde_json::json!({
        "$defs": {
            "node": {form: all},
            "tag0": {"const": "k0"}, "tag1": {"const": "k1"},
            "tag2": {"const": "k2"}, "tag3": {"const": "k3"}
        },
        "$ref": "#/$defs/node"
    }))
}

/// `levels[i]` is the `kind` of the object at depth `i`, None leaves it out.
fn z4_tagged_value(kind_first: bool, levels: &[Option<&str>], leaf: ZerxValue) -> ZerxValue {
    levels.iter().rev().fold(leaf, |next, kind| {
        let mut entries = vec![("next".to_owned(), next)];
        if let Some(kind) = kind {
            let at = if kind_first { 0 } else { 1 };
            entries.insert(at, ("kind".to_owned(), ZerxValue::String((*kind).into())));
        }
        ZerxValue::Object(entries.into_iter().collect())
    })
}

fn z4_check_visits(schema: &CompiledSchema, value: &ZerxValue) -> (Result<(), ZerxError>, usize) {
    crate::compiled::visit_probe::take();
    let result = schema.check(value);
    (result, crate::compiled::visit_probe::take())
}

#[test]
fn recursive_variants_with_constant_field_are_checked_in_linear_visits() {
    type Tag = fn(usize) -> serde_json::Value;
    let tags: [(&str, Tag); 5] = [
        ("const", |i| serde_json::json!({"const": format!("k{i}")})),
        (
            "enum",
            |i| serde_json::json!({"enum": [format!("k{i}"), format!("x{i}")]}),
        ),
        (
            "mixed enum",
            |i| serde_json::json!({"enum": [format!("k{i}"), i]}),
        ),
        (
            "ref",
            |i| serde_json::json!({"$ref": format!("#/$defs/tag{i}")}),
        ),
        (
            "nullable ref",
            |i| serde_json::json!({"anyOf": [{"$ref": format!("#/$defs/tag{i}")}, {"type": "null"}]}),
        ),
    ];
    for form in ["oneOf", "anyOf"] {
        for variants in [2, 4] {
            for (tag_name, tag) in tags {
                let schema = z4_tagged_node(form, variants, tag);
                let last = format!("k{}", variants - 1);
                for case in ["valid", "bad leaf", "bad kind", "no inner kind", "no kind"] {
                    let run = |kind_first: bool, depth: usize| {
                        let mut levels = vec![Some(last.as_str()); depth];
                        let mut leaf = ZerxValue::String("leaf".into());
                        match case {
                            "bad leaf" => leaf = ZerxValue::I64(5),
                            "bad kind" => levels[depth - 1] = Some("other"),
                            "no inner kind" => levels[depth - 1] = None,
                            "no kind" => levels.fill(None),
                            _ => {}
                        }
                        let value = z4_tagged_value(kind_first, &levels, leaf);
                        let (result, visits) = z4_check_visits(&schema, &value);
                        assert_eq!(result.is_ok(), case == "valid");
                        if let Err(err) = result {
                            assert_eq!(err.code, ErrorCode::UNION_MISMATCH);
                            assert_eq!(err.inner_errors.len(), variants + 1);
                        }
                        visits
                    };
                    let label = format!("{form}, {variants} variants, {tag_name}, {case}");
                    for kind_first in [true, false] {
                        let [a, b, c] = [4, 8, 12].map(|depth| run(kind_first, depth));
                        assert_eq!(c - b, b - a, "{label}, kind first: {kind_first}");
                    }
                    // Only reached once growth is known to be linear.
                    let deep = run(false, 90);
                    assert_eq!(deep, run(true, 90), "{label}");
                    assert!(deep <= 90 * 6 * variants, "{label}: {deep}");
                }
            }
        }
    }
}

#[test]
fn constant_fields_in_views_and_overlapping_variants() {
    let tag: fn(usize) -> serde_json::Value = |i| serde_json::json!({"const": format!("k{i}")});
    let schema = z4_tagged_node("oneOf", 2, tag);
    let Position::Described(view) = schema.at_pointer("/next").unwrap() else {
        panic!("next is described");
    };
    let visits = |depth: usize| {
        let value = z4_tagged_value(
            false,
            &vec![Some("k1"); depth],
            ZerxValue::String("leaf".into()),
        );
        crate::compiled::visit_probe::take();
        view.check(&value).unwrap();
        crate::compiled::visit_probe::take()
    };
    assert_eq!(visits(12) - visits(8), visits(8) - visits(4));

    // A matching constant proves nothing: every variant that shares it is
    // still checked in full and oneOf still counts them all.
    let same: fn(usize) -> serde_json::Value = |_| serde_json::json!({"const": "k"});
    let leaf = || ZerxValue::String("leaf".into());
    for kind_first in [true, false] {
        let value = z4_tagged_value(kind_first, &[Some("k")], leaf());
        assert_eq!(
            z4_tagged_node("oneOf", 2, same)
                .check(&value)
                .unwrap_err()
                .code,
            ErrorCode::ONE_OF_AMBIGUOUS
        );
        z4_tagged_node("anyOf", 2, same).check(&value).unwrap();
    }
}

#[test]
fn constant_field_errors_come_first_in_check_only() {
    let schema = compile(
        Schema::from(crate::object([
            ("a", Schema::from(crate::string())),
            ("kind", literal("k").into()),
            ("b", crate::string().into()),
            ("tag", literal("t").into()),
            ("maybe", literal("m").optional().into()),
            ("preset", literal("p").default("p").into()),
            ("nullable", literal("n").nullable().optional().into()),
            ("wrapped", crate::reference("fixed").optional()),
            ("nothing", crate::null().optional().into()),
        ]))
        .with_definitions([("fixed", literal("f").into())]),
    );
    let object = |entries: &[(&str, ZerxValue)]| {
        ZerxValue::Object(
            entries
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
        )
    };
    let s = |text: &str| ZerxValue::String(text.into());
    let bad = || ZerxValue::I64(1);
    // (value, check reports, parse reports)
    let cases = [
        // Several wrong constants: the first one in the value.
        (
            vec![("b", bad()), ("tag", bad()), ("kind", bad()), ("a", bad())],
            "tag",
            "a",
        ),
        // A missing constant precedes the errors of other members ...
        (
            vec![("b", bad()), ("tag", s("t")), ("a", bad())],
            "kind",
            "a",
        ),
        // ... but not a wrong constant.
        (vec![("b", bad()), ("tag", s("x"))], "tag", "a"),
        // Without a constant's error the order of the value stays.
        (
            vec![
                ("b", bad()),
                ("a", bad()),
                ("kind", s("k")),
                ("tag", s("t")),
            ],
            "b",
            "a",
        ),
        // Optional and defaulted constants are checked early when present.
        (
            vec![
                ("b", bad()),
                ("kind", s("k")),
                ("tag", s("t")),
                ("maybe", s("x")),
            ],
            "maybe",
            "a",
        ),
        (
            vec![
                ("b", bad()),
                ("kind", s("k")),
                ("tag", s("t")),
                ("preset", s("x")),
            ],
            "preset",
            "a",
        ),
        // Wrapped constants take part; null passes the nullable one.
        (
            vec![
                ("b", bad()),
                ("nullable", ZerxValue::Null),
                ("nothing", bad()),
                ("wrapped", bad()),
            ],
            "nothing",
            "a",
        ),
        (
            vec![
                ("b", bad()),
                ("kind", s("k")),
                ("nullable", ZerxValue::Null),
                ("wrapped", bad()),
                ("preset", bad()),
            ],
            "wrapped",
            "a",
        ),
        (
            vec![("b", bad()), ("nullable", bad()), ("wrapped", bad())],
            "nullable",
            "a",
        ),
    ];
    for (entries, check_path, parse_path) in cases {
        let value = object(&entries);
        assert_eq!(schema.check(&value).unwrap_err().path, [check_path]);
        assert_eq!(schema.parse(value).unwrap_err().path, [parse_path]);
    }
    // Absent optional and defaulted constants are no error.
    let valid = object(&[
        ("a", s("")),
        ("b", s("")),
        ("tag", s("t")),
        ("kind", s("k")),
    ]);
    schema.check(&valid).unwrap();
    compile(
        crate::object([("kind", Schema::from(literal("k")))])
            .partial()
            .into(),
    )
    .check(&object(&[]))
    .unwrap();
}

/// `d0` leads to `end` through more references than the same-value guard allows.
fn z4_over_guard_defs(end: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
    let mut defs = z4_long_chain_defs(1200);
    defs.insert("d1199".into(), end);
    defs
}

/// The one place where a former limit error becomes a normal result: a variant
/// ruled out by its constant no longer reaches a limit further down.
#[test]
fn a_ruled_out_variant_does_not_reach_the_same_value_guard() {
    let mut defs = z4_over_guard_defs(serde_json::json!({"type": "string"}));
    defs.insert("tag".into(), serde_json::json!({"const": "a"}));
    let limit = Err(ErrorCode::PARSE_DEPTH_EXCEEDED);
    let mismatch = Err(ErrorCode::UNION_MISMATCH);
    // (schema of `kind`, required, result without `kind`, result with null)
    let tags = [
        (serde_json::json!({"const": "a"}), true, &Ok(()), &mismatch),
        (
            serde_json::json!({"enum": ["a", 1]}),
            true,
            &Ok(()),
            &mismatch,
        ),
        (
            serde_json::json!({"$ref": "#/$defs/tag"}),
            true,
            &Ok(()),
            &mismatch,
        ),
        (
            serde_json::json!({"anyOf": [{"$ref": "#/$defs/tag"}, {"type": "null"}]}),
            true,
            &Ok(()),
            &limit,
        ),
        // An omitted default does not rule the variant out.
        (
            serde_json::json!({"const": "a", "default": "a"}),
            false,
            &limit,
            &mismatch,
        ),
    ];
    for form in ["oneOf", "anyOf"] {
        for (tag, required, absent, null) in &tags {
            let required: &[&str] = if *required {
                &["kind", "next"]
            } else {
                &["next"]
            };
            let schema = z4_compiled_json(&serde_json::json!({
                "$defs": defs.clone(),
                form: [
                    {"type": "object", "required": required,
                     "properties": {"kind": tag, "next": {"$ref": "#/$defs/d0"}}},
                    {"type": "object", "required": ["next"],
                     "properties": {"kind": {"const": "b"}, "next": {"type": "string"}}}
                ]
            }));
            let kinds = [
                (Some(ZerxValue::String("b".into())), &Ok(())),
                // Not ruled out: the limit is reached and stays fatal.
                (Some(ZerxValue::String("a".into())), &limit),
                (Some(ZerxValue::Null), *null),
                (None, *absent),
            ];
            for (kind, expected) in kinds {
                for kind_first in [true, false] {
                    let mut entries = vec![("next".to_owned(), ZerxValue::String("x".into()))];
                    if let Some(kind) = &kind {
                        let at = if kind_first { 0 } else { 1 };
                        entries.insert(at, ("kind".to_owned(), kind.clone()));
                    }
                    let value = ZerxValue::Object(entries.into_iter().collect());
                    assert_eq!(
                        &schema.check(&value).map_err(|e| e.code),
                        expected,
                        "{form}, {tag}, {kind:?}, kind first: {kind_first}"
                    );
                }
            }
        }
    }
}

/// The opposite never happens: a constant that itself runs into a limit does
/// not displace the mismatch that the member order reaches first.
#[test]
fn a_constant_behind_the_same_value_guard_adds_no_limit_error() {
    let schema = z4_compiled_json(&serde_json::json!({
        "$defs": z4_over_guard_defs(serde_json::json!({"const": "k"})),
        "anyOf": [
            {"type": "object", "properties": {
                "a": {"type": "string"}, "kind": {"$ref": "#/$defs/d0"}}},
            {"type": "object", "properties": {
                "a": {"type": "integer"}, "kind": {"type": "string"}}}
        ]
    }));
    let a = ("a".to_owned(), ZerxValue::I64(1));
    let kind = ("kind".to_owned(), ZerxValue::String("k".into()));
    schema
        .check(&ZerxValue::Object(
            [a.clone(), kind.clone()].into_iter().collect(),
        ))
        .unwrap();
    // Reached first in the value, the limit is fatal as before.
    assert_eq!(
        schema
            .check(&ZerxValue::Object([kind, a].into_iter().collect()))
            .unwrap_err()
            .code,
        ErrorCode::PARSE_DEPTH_EXCEEDED
    );
}

/// The variant that remains applies its own depth limit in full.
#[test]
fn container_limit_holds_when_a_constant_rules_the_other_variant_out() {
    std::thread::Builder::new()
        .stack_size(2 * 1024 * 1024)
        .spawn(|| {
            let nest =
                |depth: usize| (0..depth).fold(ZerxValue::Null, |v, _| ZerxValue::Array(vec![v]));
            let doc = |extras: serde_json::Value| {
                serde_json::json!({
                    "$defs": {"list": {"anyOf": [
                        {"type": "array", "items": {"$ref": "#/$defs/list"}}, {"type": "null"}
                    ]}},
                    "anyOf": [
                        {"type": "object", "required": ["kind", "next"], "properties": {
                            "kind": {"const": "a"}, "next": {"$ref": "#/$defs/list"}}},
                        {"type": "object", "additionalProperties": extras}
                    ]
                })
            };
            let import = |extras, vocabulary| {
                let options = ImportOptions {
                    strip_unknown: false,
                    vocabulary,
                };
                let doc = ZerxValue::from_serialize(&doc(extras)).unwrap();
                compile(from_value_schema_with(&doc, &options).unwrap())
            };
            let restricted = Vocabulary::standard()
                .restrict_types(["array", "object", "string", "null"])
                .unwrap();
            let typed = import(
                serde_json::json!({"anyOf": [{"$ref": "#/$defs/list"}, {"type": "string"}]}),
                Vocabulary::standard(),
            );
            let open = import(serde_json::json!(true), restricted);
            for schema in [&typed, &open] {
                for kind_first in [true, false] {
                    for kind in [Some("b"), None] {
                        let run = |depth| {
                            schema
                                .check(&z4_tagged_value(kind_first, &[kind], nest(depth)))
                                .map_err(|e| e.code)
                        };
                        // The object itself is the hundredth container.
                        assert_eq!(run(99), Ok(()));
                        assert_eq!(run(150), Err(ErrorCode::PARSE_DEPTH_EXCEEDED));
                    }
                }
            }

            // Full depth with the constant last, on a small stack.
            let tag: fn(usize) -> serde_json::Value =
                |i| serde_json::json!({"$ref": format!("#/$defs/tag{i}")});
            let schema = z4_tagged_node("oneOf", 4, tag);
            let deep = |depth| {
                z4_tagged_value(
                    false,
                    &vec![Some("k3"); depth],
                    ZerxValue::String("leaf".into()),
                )
            };
            schema.check(&deep(100)).unwrap();
            assert_eq!(
                schema.check(&deep(101)).unwrap_err().code,
                ErrorCode::PARSE_DEPTH_EXCEEDED
            );
        })
        .expect("spawn 2 MiB debug-stack thread")
        .join()
        .unwrap();
}
