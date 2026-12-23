//! Extended old builder, modifier, import, Lua and 4-only compatibility corpus.

use super::*;
use serde::Serialize;
use std::cell::RefCell;
use std::rc::Rc;
use zerx3::Modify as Modify3;
use zerx4::Modify as Modify4;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn diff_built(
    harness: &mut Harness,
    id: &str,
    old_schema: zerx3::Schema,
    new_schema: zerx4::Schema,
    values: &[Val],
) {
    let new_compiled = match new_schema.compile() {
        Ok(schema) => schema,
        Err(error) => {
            harness.compare(
                id,
                "compile",
                json!({"ok": "old builder accepted"}),
                json!({"error": error.to_json()}),
            );
            return;
        }
    };
    harness.diff_schema(id, old_schema.clone(), new_compiled.clone());
    for (index, value) in values.iter().enumerate() {
        harness.diff_value(&format!("{id}:{index}"), &old_schema, &new_compiled, value);
    }
}

fn validate_doc(old: &zerx3::Schema, new: &zerx4::CompiledSchema, value: &Val) -> (Value, Value) {
    let old_result = old.validate(&value.to_old());
    let new_result = new.validate(&value.to_new());
    (
        match old_result {
            Ok(v) => json!({"ok": tag_old(&v)}),
            Err(e) => json!({"error": e.to_json()}),
        },
        match new_result {
            Ok(v) => json!({"ok": tag_new(&v)}),
            Err(e) => json!({"error": e.to_json()}),
        },
    )
}

struct ImportCase {
    id: &'static str,
    schema: Value,
    values: Vec<Val>,
}

fn old_import_case(id: &'static str, schema: Value, values: Vec<Val>) -> ImportCase {
    ImportCase { id, schema, values }
}

pub(crate) fn run_import_corpus(harness: &mut Harness) {
    let cases = vec![
        old_import_case(
            "old::json_schema::scalars",
            json!({
                "type":"object",
                "properties":{
                    "s":{"type":"string"},
                    "n":{"type":"number"},
                    "i":{"type":"integer"},
                    "b":{"type":"boolean"},
                    "z":{"type":"null"}
                },
                "required":["s","n","i","b","z"]
            }),
            vec![
                Val::Object(vec![
                    ("s".into(), Val::Str("x".into())),
                    ("n".into(), Val::F64(1.5)),
                    ("i".into(), Val::I64(1)),
                    ("b".into(), Val::Bool(true)),
                    ("z".into(), Val::Null),
                ]),
                Val::Object(vec![
                    ("s".into(), Val::Str("x".into())),
                    ("n".into(), Val::I64(1)),
                    ("i".into(), Val::F64(1.0)),
                    ("b".into(), Val::Bool(true)),
                    ("z".into(), Val::Null),
                ]),
                Val::Object(vec![
                    ("s".into(), Val::Str("x".into())),
                    ("n".into(), Val::F64(1.5)),
                    ("i".into(), Val::F64(1.5)),
                    ("b".into(), Val::Bool(true)),
                    ("z".into(), Val::Null),
                ]),
            ],
        ),
        old_import_case(
            "old::json_schema::enum_export",
            json!({"enum":[1,2.0,"a"]}),
            vec![
                Val::I64(1),
                Val::F64(1.0),
                Val::U64(2),
                Val::F64(2.0),
                Val::I64(3),
                Val::Str("a".into()),
                Val::Bool(true),
            ],
        ),
        old_import_case(
            "old::json_schema::literal_export",
            json!({"const":{"nested":[1,"a",true,null]}}),
            vec![
                Val::Object(vec![(
                    "nested".into(),
                    Val::Array(vec![
                        Val::I64(1),
                        Val::Str("a".into()),
                        Val::Bool(true),
                        Val::Null,
                    ]),
                )]),
                Val::Object(vec![(
                    "nested".into(),
                    Val::Array(vec![
                        Val::F64(1.0),
                        Val::Str("a".into()),
                        Val::Bool(true),
                        Val::Null,
                    ]),
                )]),
                Val::Object(vec![]),
            ],
        ),
        old_import_case(
            "old::json_schema::string_validators_merge",
            json!({"type":"string","minLength":2,"maxLength":4,"pattern":"^[a-z]+$","format":"email"}),
            vec![
                Val::Str("ab@c".into()),
                Val::Str("A@b".into()),
                Val::Str("ab".into()),
                Val::Str("abcde".into()),
                Val::Bytes(b"ab@c".to_vec()),
            ],
        ),
        old_import_case(
            "old::json_schema::number_validators",
            json!({"type":"number","minimum":-1.5,"maximum":2,"multipleOf":0.5}),
            vec![
                Val::F64(-1.5),
                Val::I64(-1),
                Val::F64(-1.25),
                Val::F64(2.5),
                Val::F64(-0.0),
            ],
        ),
        old_import_case(
            "old::json_schema::array_export",
            json!({"type":"array","items":{"type":"integer"},"minItems":1,"maxItems":3,"uniqueItems":true}),
            vec![
                Val::Array(vec![Val::I64(1), Val::F64(1.0)]),
                Val::Array(vec![Val::I64(1), Val::I64(2), Val::U64(9)]),
                Val::Array(vec![]),
                Val::Array(vec![
                    Val::Array(vec![Val::I64(1)]),
                    Val::Array(vec![Val::I64(1)]),
                ]),
                Val::Array(vec![Val::F64(1.5)]),
            ],
        ),
        old_import_case(
            "old::json_schema::tuple_export",
            json!({
                "type":"array","prefixItems":[{"type":"number"},{"type":"string"}],
                "items":false,"minItems":2,"maxItems":2
            }),
            vec![
                Val::Array(vec![Val::I64(1), Val::Str("a".into())]),
                Val::Array(vec![Val::I64(1)]),
                Val::Array(vec![Val::I64(1), Val::Str("a".into()), Val::Null]),
            ],
        ),
        old_import_case(
            "old::json_schema::record_export",
            json!({"type":"object","format":"record","additionalProperties":{"type":"number"}}),
            vec![
                Val::Object(vec![("a".into(), Val::I64(1)), ("b".into(), Val::F64(2.5))]),
                Val::Object(vec![("a".into(), Val::Str("bad".into()))]),
                Val::Array(vec![]),
            ],
        ),
        old_import_case(
            "old::json_schema::object_required_and_additional",
            json!({
                "type":"object",
                "properties":{"a":{"type":"string"},"b":{"type":"number","default":2}},
                "required":["a"],
                "additionalProperties":false
            }),
            vec![
                Val::Object(vec![("a".into(), Val::Str("x".into()))]),
                Val::Object(vec![
                    ("a".into(), Val::Str("x".into())),
                    ("b".into(), Val::I64(3)),
                ]),
                Val::Object(vec![("b".into(), Val::I64(3))]),
                Val::Object(vec![
                    ("a".into(), Val::Str("x".into())),
                    ("z".into(), Val::Null),
                ]),
            ],
        ),
        old_import_case(
            "old::json_schema::special_type_markers",
            json!({
                "type":"object",
                "properties":{
                    "buffer":{"type":"string","format":"buffer","contentMediaType":"image/png"},
                    "uri":{"type":"string","format":"uri"},
                    "url":{"type":"string","format":"url"},
                    "json":{"format":"json"},
                    "jsonschema":{"type":"object","format":"jsonschema"}
                }
            }),
            vec![
                Val::Object(vec![
                    ("buffer".into(), Val::Bytes(vec![1, 2])),
                    ("uri".into(), Val::Str("scheme:value".into())),
                    ("url".into(), Val::Str("https://example.com/a".into())),
                    ("json".into(), Val::Bool(true)),
                    ("jsonschema".into(), Val::Object(vec![])),
                ]),
                Val::Object(vec![("buffer".into(), Val::Str("text".into()))]),
                Val::Object(vec![("uri".into(), Val::Str("not a uri".into()))]),
                Val::Object(vec![("url".into(), Val::Str("/relative".into()))]),
                Val::Object(vec![("jsonschema".into(), Val::Array(vec![]))]),
            ],
        ),
        old_import_case(
            "old::json_schema::import_uri_marker_with_string_validators",
            json!({"type":"string","minLength":1,"format":"uri"}),
            vec![Val::Str("a:b".into()), Val::Str("nope".into()), Val::I64(5)],
        ),
        old_import_case(
            "old::json_schema::modifiers_export",
            json!({
                "type":"string","description":"desc","deprecated":true,
                "readOnly":true,"writeOnly":true,"title":"Title",
                "examples":["ex"],"x-internal":true,"x-ui-multiline":3
            }),
            vec![Val::Str("value".into()), Val::I64(1)],
        ),
        old_import_case(
            "old::json_schema::meta_cannot_corrupt_shape",
            json!({"type":"string","type_note":1,"description":"evil","x-ok":1}),
            vec![Val::Str("value".into())],
        ),
        old_import_case(
            "old::json_schema::nullable_export",
            json!({"type":"string","description":"d","nullable":true}),
            vec![Val::Null, Val::Str("x".into()), Val::I64(1)],
        ),
        old_import_case(
            "old::json_schema::import_nullable_collapse",
            json!({"anyOf":[{"type":"string","description":"d"},{"type":"null"}]}),
            vec![Val::Null, Val::Str("x".into()), Val::F64(1.0)],
        ),
        old_import_case(
            "old::json_schema::import_union_discriminated",
            json!({
                "oneOf":[
                    {"type":"object","properties":{"kind":{"const":"a"},"x":{"type":"string"}},"required":["kind","x"],"additionalProperties":false},
                    {"type":"object","properties":{"kind":{"const":"b"},"y":{"type":"number"}},"required":["kind","y"],"additionalProperties":false}
                ],
                "discriminator":{"propertyName":"kind"}
            }),
            vec![
                Val::Object(vec![
                    ("kind".into(), Val::Str("a".into())),
                    ("x".into(), Val::Str("s".into())),
                ]),
                Val::Object(vec![
                    ("kind".into(), Val::Str("b".into())),
                    ("y".into(), Val::F64(1.0)),
                ]),
                Val::Object(vec![("kind".into(), Val::Str("c".into()))]),
                Val::Object(vec![("kind".into(), Val::I64(1))]),
            ],
        ),
        old_import_case(
            "old::json_schema::import_discriminated_union_accepts_integral_float_discriminant",
            json!({
                "oneOf":[
                    {"type":"object","properties":{"kind":{"const":1},"a":{"type":"string"}},"required":["kind","a"],"additionalProperties":false},
                    {"type":"object","properties":{"kind":{"const":2},"b":{"type":"string"}},"required":["kind","b"],"additionalProperties":false}
                ],
                "discriminator":{"propertyName":"kind"}
            }),
            vec![
                Val::Object(vec![
                    ("kind".into(), Val::F64(1.0)),
                    ("a".into(), Val::Str("x".into())),
                ]),
                Val::Object(vec![
                    ("kind".into(), Val::I64(2)),
                    ("b".into(), Val::Str("y".into())),
                ]),
                Val::Object(vec![
                    ("kind".into(), Val::F64(1.5)),
                    ("a".into(), Val::Str("x".into())),
                ]),
            ],
        ),
        old_import_case(
            "old::json_schema::import_literal_accepts_equal_numeric_values",
            json!({"enum":[1,2.0,3.5,-1]}),
            vec![
                Val::U64(1),
                Val::F64(1.0),
                Val::I64(2),
                Val::F64(2.0),
                Val::I64(-1),
                Val::F64(-1.0),
                Val::F64(3.5),
            ],
        ),
        old_import_case(
            "old::json_schema::import_literal_keeps_integer_precision",
            json!({"const":9007199254740993u64}),
            vec![
                Val::U64(9007199254740993),
                Val::I64(9007199254740992),
                Val::F64(9007199254740992.0),
            ],
        ),
        old_import_case(
            "old::json_schema::import_tuple_bounds",
            json!({
                "type":"array","prefixItems":[{"type":"string"},{"type":"number"}],
                "items":false,"minItems":1,"maxItems":3
            }),
            vec![
                Val::Array(vec![Val::Str("a".into()), Val::I64(1)]),
                Val::Array(vec![Val::Str("a".into())]),
                Val::Array(vec![Val::Str("a".into()), Val::I64(1), Val::I64(2)]),
            ],
        ),
        old_import_case(
            "old::json_schema::import_unique_items_true_false_and_malformed",
            json!({"type":"array","items":{"type":"number"},"uniqueItems":true}),
            vec![
                Val::Array(vec![Val::I64(1), Val::F64(1.0)]),
                Val::Array(vec![Val::I64(1), Val::F64(1.5)]),
                Val::Array(vec![Val::Bytes(vec![1]), Val::Bytes(vec![1])]),
            ],
        ),
        old_import_case(
            "old::json_schema::import_ref_defs",
            json!({
                "$defs":{"node":{"type":"object","properties":{"value":{"type":"integer"},"next":{"anyOf":[{"type":"null"},{"$ref":"#/$defs/node"}]}},"required":["value"]}},
                "$ref":"#/$defs/node"
            }),
            vec![
                Val::Object(vec![("value".into(), Val::I64(1))]),
                Val::Object(vec![
                    ("value".into(), Val::I64(1)),
                    (
                        "next".into(),
                        Val::Object(vec![("value".into(), Val::I64(2))]),
                    ),
                ]),
                Val::Object(vec![("value".into(), Val::Str("bad".into()))]),
            ],
        ),
        old_import_case(
            "old::json_schema::import_cyclic_union",
            json!({
                "$defs":{"list":{"type":"array","items":{"anyOf":[{"type":"integer"},{"$ref":"#/$defs/list"}]}}},
                "$ref":"#/$defs/list"
            }),
            vec![
                Val::Array(vec![Val::I64(1), Val::Array(vec![Val::F64(2.0)])]),
                Val::Array(vec![Val::Str("bad".into())]),
            ],
        ),
        old_import_case(
            "old::json_schema::import_type_array_nullable",
            json!({"type":["string","null"]}),
            vec![Val::Null, Val::Str("x".into()), Val::F64(1.0)],
        ),
        old_import_case(
            "old::json_schema::import_legacy_x_one_of_document",
            json!({"x-oneOf":[{"type":"string"},{"type":"number"}]}),
            vec![
                Val::Str("x".into()),
                Val::F64(1.0),
                Val::I64(1),
                Val::Bool(true),
            ],
        ),
        old_import_case(
            "old::json_schema::import_one_of_exactly_one",
            json!({"oneOf":[{"type":"string"},{"type":"number"}]}),
            vec![
                Val::Str("x".into()),
                Val::F64(1.0),
                Val::I64(1),
                Val::Bool(true),
            ],
        ),
        old_import_case(
            "old::json_schema::import_integer_floor_bound_exact",
            json!({"type":"integer","minimum":9007199254740993u64}),
            vec![
                Val::U64(9007199254740993),
                Val::I64(9007199254740992),
                Val::F64(9007199254740992.0),
            ],
        ),
        old_import_case(
            "old::json_schema::integer_node_bounds_import_exactly",
            json!({"type":"integer","minimum":-9223372036854775808i64,"maximum":18446744073709551615u64}),
            vec![
                Val::I64(i64::MIN),
                Val::U64(u64::MAX),
                Val::I128(i128::from(i64::MIN) - 1),
            ],
        ),
        old_import_case(
            "old::json_schema::export_repeated_bounds_keep_the_strictest",
            json!({"type":"number","minimum":0,"minimum":5,"maximum":10,"maximum":8,"minLength":2}),
            vec![Val::F64(4.0), Val::F64(5.0), Val::F64(8.0), Val::F64(9.0)],
        ),
        old_import_case(
            "old::json_schema::import_plain_markers_roundtrip_without_validators",
            json!({
                "type":"object","properties":{
                    "b":{"type":"string","format":"buffer"},
                    "u":{"type":"string","format":"uri"},
                    "l":{"type":"string","format":"url"},
                    "j":{"format":"json"},
                    "s":{"type":"object","format":"jsonschema"},
                    "e":{"type":"string","format":"email"},
                    "i":{"type":"string","format":"uuid"}
                }
            }),
            vec![Val::Object(vec![
                ("b".into(), Val::Bytes(vec![0, 255])),
                ("u".into(), Val::Str("x:y".into())),
                ("l".into(), Val::Str("https://example.com".into())),
                ("j".into(), Val::Array(vec![])),
                ("s".into(), Val::Object(vec![])),
                ("e".into(), Val::Str("bad".into())),
                ("i".into(), Val::Str("bad".into())),
            ])],
        ),
        old_import_case(
            "old::json_schema::import_required_property_with_default_accepted_old",
            json!({"type":"object","properties":{"a":{"type":"string","default":"x"}}}),
            vec![
                Val::Object(vec![]),
                Val::Object(vec![("a".into(), Val::Str("y".into()))]),
            ],
        ),
        old_import_case(
            "old::json_schema::import_nullable_uri_marker_with_validators",
            json!({"type":"string","format":"uri","minLength":1,"nullable":true}),
            vec![Val::Null, Val::Str("a:b".into()), Val::Str("bad".into())],
        ),
        old_import_case(
            "old::json_schema::import_uuid_and_user_format",
            json!({"type":"string","format":"uuid"}),
            vec![
                Val::Str("123e4567-e89b-12d3-a456-426614174000".into()),
                Val::Str("not-a-uuid".into()),
                Val::Bytes(b"123e4567-e89b-12d3-a456-426614174000".to_vec()),
            ],
        ),
        old_import_case(
            "old::json_schema::import_user_format_annotation",
            json!({"type":"string","format":"phone"}),
            vec![
                Val::Str("anything".into()),
                Val::Bytes(vec![0xff]),
                Val::I64(1),
            ],
        ),
        old_import_case(
            "old::json_schema::import_enum_const_static_evaluation_mixed_pattern",
            json!({"enum":["ab",5],"pattern":"^a"}),
            vec![Val::Str("ab".into()), Val::I64(5), Val::Str("bb".into())],
        ),
        old_import_case(
            "old::json_schema::import_enum_const_static_evaluation_unique_array",
            json!({"enum":[[1,2]],"uniqueItems":true}),
            vec![
                Val::Array(vec![Val::I64(1), Val::I64(2)]),
                Val::Array(vec![Val::I64(2), Val::I64(1)]),
            ],
        ),
        old_import_case(
            "old::json_schema::import_enum_const_static_evaluation_required_sibling",
            json!({"const":{"a":1},"required":["a"]}),
            vec![
                obj_val(&[("a", Val::I64(1))]),
                obj_val(&[("a", Val::F64(1.0))]),
                obj_val(&[("a", Val::I64(2))]),
            ],
        ),
        old_import_case(
            "old::json_schema::import_enum_const_static_evaluation_narrowed",
            json!({"enum":["a","b"],"const":"z"}),
            vec![Val::Str("a".into()), Val::Str("z".into())],
        ),
        old_import_case(
            "old::json_schema::import_enum_const_static_evaluation_numeric_minimum",
            json!({"type":"number","enum":[1,2],"minimum":0}),
            vec![Val::I64(1), Val::F64(1.0), Val::I64(0), Val::I64(3)],
        ),
        old_import_case(
            "old::json_schema::import_nullable_ref_lazy",
            json!({
                "type":"object",
                "properties":{"sig":{"anyOf":[{"$ref":"#/$defs/S"},{"type":"null"}]}},
                "additionalProperties":false,
                "$defs":{"S":{"type":"object","properties":{"format":{"type":"string"}},"required":["format"],"additionalProperties":false}}
            }),
            vec![
                obj_val(&[("sig", Val::Null)]),
                obj_val(&[]),
                obj_val(&[("sig", obj_val(&[("format", Val::I64(1))]))]),
                obj_val(&[("sig", obj_val(&[("format", Val::Str("a".into()))]))]),
            ],
        ),
        old_import_case(
            "old::json_schema::import_jsonschema_marker_rejects_non_objects",
            json!({"type":"object","format":"jsonschema"}),
            vec![
                obj_val(&[]),
                obj_val(&[("a", Val::I64(1))]),
                Val::I64(1),
                Val::Str("x".into()),
            ],
        ),
        old_import_case(
            "old::json_schema::import_jsonschema_nullable_marker",
            json!({"type":["object","null"],"format":"jsonschema"}),
            vec![Val::Null, obj_val(&[]), Val::I64(1)],
        ),
        old_import_case(
            "old::json_schema::import_union_type_sibling_objects",
            json!({
                "type":"object",
                "oneOf":[
                    {"type":"object","properties":{"a":{"type":"string"}},"required":["a"],"additionalProperties":false},
                    {"type":"object","properties":{"b":{"type":"number"}},"required":["b"],"additionalProperties":false}
                ]
            }),
            vec![
                obj_val(&[("a", Val::Str("x".into()))]),
                obj_val(&[("b", Val::F64(1.0))]),
                obj_val(&[("a", Val::I64(1))]),
            ],
        ),
        old_import_case(
            "old::json_schema::import_union_type_sibling_number",
            json!({"type":"number","anyOf":[{"type":"integer"},{"type":"number","minimum":5}]}),
            vec![
                Val::I64(1),
                Val::F64(1.5),
                Val::I64(5),
                Val::Str("x".into()),
            ],
        ),
        old_import_case(
            "old::json_schema::import_union_type_sibling_nullable",
            json!({"type":["object","null"],"anyOf":[{"type":"object","properties":{}},{"type":"null"}]}),
            vec![Val::Null, obj_val(&[]), Val::I64(1)],
        ),
        old_import_case(
            "old::json_schema::import_ref_sibling_annotations",
            json!({"$ref":"#/$defs/S","description":"d","x-k":1,"$defs":{"S":{"type":"string"}}}),
            vec![Val::Str("x".into()), Val::I64(1)],
        ),
        old_import_case(
            "old::json_schema::import_ref_decodes_json_pointer_escapes",
            json!({"$defs":{"a/b":{"type":"string"},"a~1b":{"type":"number"}},"$ref":"#/$defs/a~1b"}),
            vec![Val::I64(5), Val::Str("x".into())],
        ),
        old_import_case(
            "old::json_schema::import_ref_tilde_pointer_escape",
            json!({"$defs":{"m~n":{"type":"string"}},"$ref":"#/$defs/m~0n"}),
            vec![Val::I64(5), Val::Str("x".into())],
        ),
        old_import_case(
            "old::json_schema::import_pattern_reads_ecma_262",
            json!({"type":"string","pattern":"^\\d+$"}),
            vec![
                Val::Str("123".into()),
                Val::Str("١٢٣".into()),
                Val::Str("12a".into()),
            ],
        ),
        old_import_case(
            "old::json_schema::import_url_marker_with_string_validators",
            json!({"type":"string","minLength":12,"maxLength":40,"pattern":"\\.org/","format":"url"}),
            vec![
                Val::Str("https://example.org/".into()),
                Val::Str("https://example.com/".into()),
                Val::Str("ftp://example.org/".into()),
                Val::Str("https://a.b".into()),
                Val::Str(format!("https://{}.org/", "a".repeat(40))),
            ],
        ),
        old_import_case(
            "old::json_schema::import_marker_validator_roundtrip_pin",
            json!({"type":"string","minLength":1,"maxLength":50,"pattern":"^h","format":"url"}),
            vec![
                Val::Str("https://x.org".into()),
                Val::Str("nope".into()),
                Val::Str(format!("https://{}.com", "a".repeat(50))),
            ],
        ),
        old_import_case(
            "old::json_schema::import_message_schema_roundtrip",
            json!({
                "type":"object",
                "properties":{
                    "attachment":{"anyOf":[{"type":"string","format":"buffer"},{"type":"string","format":"url"}]},
                    "avatar":{"type":"string","format":"buffer","contentMediaType":"image/png"},
                    "address":{"type":"object","properties":{"geo":{"type":"array","prefixItems":[{"type":"number"},{"type":"number"}],"items":false}},"additionalProperties":false}
                },
                "additionalProperties":false
            }),
            vec![
                obj_val(&[("attachment", Val::Str("https://example.com/a".into()))]),
                obj_val(&[("attachment", Val::Bytes(vec![1, 2]))]),
                obj_val(&[("avatar", Val::Bytes(vec![1, 2]))]),
                obj_val(&[("avatar", Val::Str("x".into()))]),
                obj_val(&[(
                    "address",
                    obj_val(&[("geo", Val::Array(vec![Val::F64(1.0), Val::F64(2.0)]))]),
                )]),
            ],
        ),
    ];

    for case in cases {
        let Some((old_schema, new_schema)) = import_pair(&case.schema, case.id, harness) else {
            continue;
        };
        harness.diff_schema(case.id, old_schema.clone(), new_schema.clone());
        for (index, value) in case.values.iter().enumerate() {
            harness.diff_value(
                &format!("{}:{}", case.id, index),
                &old_schema,
                &new_schema,
                value,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Old builder / modifier corpus
// ---------------------------------------------------------------------------

fn obj_val(entries: &[(&str, Val)]) -> Val {
    Val::Object(
        entries
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect(),
    )
}

// ---------------------------------------------------------------------------
// j3 strip-unknown import mode compared to equivalent old builder strip graphs
// ---------------------------------------------------------------------------

fn diff_old_builder_new_strip_import(
    harness: &mut Harness,
    id: &str,
    old_schema: zerx3::Schema,
    document: Value,
    values: &[Val],
) {
    let opts = zerx4::ImportOptions {
        strip_unknown: true,
        ..Default::default()
    };
    let imported = match zerx4::from_json_schema_with(&document, &opts) {
        Ok(schema) => schema,
        Err(error) => {
            harness.compare(
                id,
                "strip_import",
                json!({"ok": "old builder accepted"}),
                json!({"error": error.to_json()}),
            );
            return;
        }
    };
    let compiled = match imported.compile() {
        Ok(compiled) => compiled,
        Err(error) => {
            harness.compare(
                id,
                "compile",
                json!({"ok": "old builder accepted"}),
                json!({"error": error.to_json()}),
            );
            return;
        }
    };
    harness.diff_schema(id, old_schema.clone(), compiled.clone());
    for (index, value) in values.iter().enumerate() {
        harness.diff_value(&format!("{id}:{index}"), &old_schema, &compiled, value);
    }
}

pub(crate) fn run_strip_import_corpus(harness: &mut Harness) {
    let extra = || {
        vec![
            obj_val(&[("a", Val::Str("x".into())), ("z", Val::I64(1))]),
            obj_val(&[("a", Val::Str("x".into()))]),
            obj_val(&[("z", Val::I64(1))]),
        ]
    };
    let old_root: zerx3::Schema = zerx3::object([("a", zerx3::string().optional().into())])
        .strip()
        .into();
    diff_old_builder_new_strip_import(
        harness,
        "old::json_schema::j3_strip_root_object",
        old_root,
        json!({
            "type":"object","properties":{"a":{"type":"string"}},
            "additionalProperties":false
        }),
        &extra(),
    );
    diff_old_builder_new_strip_import(
        harness,
        "old::json_schema::j3_strip_absent_additional_properties",
        zerx3::object([("a", zerx3::string().optional().into())])
            .strip()
            .into(),
        json!({"type":"object","properties":{"a":{"type":"string"}}}),
        &extra(),
    );
    diff_old_builder_new_strip_import(
        harness,
        "old::json_schema::j3_strip_passthrough_untouched",
        zerx3::object([("a", zerx3::string().optional().into())])
            .passthrough()
            .into(),
        json!({
            "type":"object","properties":{"a":{"type":"string"}},
            "additionalProperties":true
        }),
        &extra(),
    );
    let old_nested: zerx3::Schema = zerx3::object([
        (
            "a",
            zerx3::object([("b", zerx3::string().optional().into())])
                .strip()
                .optional()
                .into(),
        ),
        (
            "list",
            zerx3::array(zerx3::object([("c", zerx3::number().optional().into())]).strip())
                .optional()
                .into(),
        ),
    ])
    .strip()
    .into();
    diff_old_builder_new_strip_import(
        harness,
        "old::json_schema::j3_strip_nested_object",
        old_nested,
        json!({
            "type":"object",
            "properties":{
                "a":{"type":"object","properties":{"b":{"type":"string"}},"additionalProperties":false},
                "list":{"type":"array","items":{"type":"object","properties":{"c":{"type":"number"}},"additionalProperties":false}}
            }
        }),
        &[obj_val(&[
            (
                "a",
                obj_val(&[("b", Val::Str("x".into())), ("extra", Val::I64(1))]),
            ),
            (
                "list",
                Val::Array(vec![obj_val(&[("c", Val::I64(2)), ("extra", Val::I64(3))])]),
            ),
        ])],
    );
    let old_union: zerx3::Schema = zerx3::union([
        zerx3::object([("a", zerx3::string().into())])
            .strip()
            .into(),
        zerx3::object([("a", zerx3::string().into()), ("b", zerx3::string().into())])
            .strip()
            .into(),
    ])
    .into();
    diff_old_builder_new_strip_import(
        harness,
        "old::json_schema::j3_strip_union_first_match_wins",
        old_union,
        json!({
            "anyOf":[
                {"type":"object","properties":{"a":{"type":"string"}},"required":["a"],"additionalProperties":false},
                {"type":"object","properties":{"a":{"type":"string"},"b":{"type":"string"}},"required":["a","b"],"additionalProperties":false}
            ]
        }),
        &[obj_val(&[
            ("a", Val::Str("x".into())),
            ("b", Val::Str("y".into())),
            ("stale", Val::I64(1)),
        ])],
    );
    let disc_old: zerx3::Schema = zerx3::discriminated_union(
        "kind",
        [
            zerx3::object([
                ("kind", zerx3::literal("a").into()),
                ("x", zerx3::string().into()),
            ])
            .strip()
            .into(),
            zerx3::object([
                ("kind", zerx3::literal("b").into()),
                ("y", zerx3::number().into()),
            ])
            .strip()
            .into(),
        ],
    )
    .into();
    diff_old_builder_new_strip_import(
        harness,
        "old::json_schema::j3_strip_discriminated_union_builds",
        disc_old,
        json!({
            "oneOf":[
                {"type":"object","properties":{"kind":{"const":"a"},"x":{"type":"string"}},"required":["kind","x"],"additionalProperties":false},
                {"type":"object","properties":{"kind":{"const":"b"},"y":{"type":"number"}},"required":["kind","y"],"additionalProperties":false}
            ],
            "discriminator":{"propertyName":"kind"}
        }),
        &[
            obj_val(&[
                ("kind", Val::Str("a".into())),
                ("x", Val::Str("hi".into())),
                ("stale", Val::I64(1)),
            ]),
            obj_val(&[("kind", Val::Str("b".into())), ("y", Val::F64(2.0))]),
        ],
    );
    diff_old_builder_new_strip_import(
        harness,
        "old::json_schema::j3_strip_record_unaffected",
        zerx3::record(zerx3::string()).into(),
        json!({
            "type":"object","format":"record",
            "additionalProperties":{"type":"string"}
        }),
        &[
            obj_val(&[("a", Val::Str("x".into())), ("b", Val::Str("y".into()))]),
            obj_val(&[("a", Val::I64(1))]),
        ],
    );
    let ref_old: zerx3::Schema = zerx3::lazy(|| {
        zerx3::object([("a", zerx3::string().into())])
            .strip()
            .into()
    })
    .into();
    diff_old_builder_new_strip_import(
        harness,
        "old::json_schema::j3_strip_reaches_through_ref",
        ref_old,
        json!({
            "$ref":"#/$defs/S1",
            "$defs":{
                "S1":{"type":"object","properties":{"a":{"type":"string"}},"required":["a"],"additionalProperties":false}
            }
        }),
        &[obj_val(&[
            ("a", Val::Str("x".into())),
            ("stale", Val::I64(1)),
        ])],
    );
    diff_old_builder_new_strip_import(
        harness,
        "old::json_schema::j3_strip_export_unchanged",
        zerx3::object([("a", zerx3::string().into())]).into(),
        json!({
            "type":"object","properties":{"a":{"type":"string"}},
            "required":["a"],"additionalProperties":false
        }),
        &[obj_val(&[("a", Val::Str("x".into()))])],
    );
}

pub(crate) fn run_builder_corpus(harness: &mut Harness) {
    let any_values = vec![
        Val::Null,
        Val::Bool(true),
        Val::I64(-1),
        Val::U64(1),
        Val::F64(1.5),
        Val::Str("x".into()),
        Val::Bytes(vec![1, 2]),
        Val::Array(vec![Val::I64(1)]),
        obj_val(&[("a", Val::I64(1))]),
    ];
    diff_built(
        harness,
        "old::schema::any_accepts_all",
        zerx3::any().into(),
        zerx4::any().into(),
        &any_values,
    );

    let modified_old: zerx3::Schema = zerx3::string()
        .describe("desc")
        .deprecated()
        .read_only()
        .write_only()
        .title("Title")
        .example("ex")
        .meta("x-internal", true)
        .meta("type", "object")
        .meta("description", "evil")
        .multiline(3)
        .format("date-time")
        .mime_format("text/plain")
        .into();
    let modified_new: zerx4::Schema = zerx4::string()
        .describe("desc")
        .deprecated()
        .read_only()
        .write_only()
        .title("Title")
        .example("ex")
        .meta("x-internal", true)
        .meta("type", "object")
        .meta("description", "evil")
        .multiline(3)
        .format("date-time")
        .mime_format("text/plain")
        .into();
    diff_built(
        harness,
        "old::schema::modify_chain_preserves_type",
        modified_old,
        modified_new,
        &[Val::Str("value".into()), Val::I64(1)],
    );

    let default_old: zerx3::Schema = zerx3::object([
        ("a", zerx3::string().default("x").into()),
        ("b", zerx3::number().int().optional().into()),
    ])
    .into();
    let default_new: zerx4::Schema = zerx4::object([
        ("a", zerx4::string().default("x").into()),
        ("b", zerx4::number().int().optional().into()),
    ])
    .into();
    diff_built(
        harness,
        "old::types::object_optional_default_required",
        default_old,
        default_new,
        &[
            obj_val(&[]),
            obj_val(&[("a", Val::Str("y".into()))]),
            obj_val(&[("a", Val::Str("y".into())), ("b", Val::I64(2))]),
            obj_val(&[("a", Val::Null), ("b", Val::I64(2))]),
        ],
    );

    let nullable_old: zerx3::Schema = zerx3::string().nullable().into();
    let nullable_new: zerx4::Schema = zerx4::string().nullable().into();
    diff_built(
        harness,
        "old::schema::nullable_and_explicit_null",
        nullable_old,
        nullable_new,
        &[Val::Null, Val::Str("x".into()), Val::I64(1)],
    );

    let validators_old: zerx3::Schema = zerx3::string()
        .min(2)
        .max(5)
        .regex("^a")
        .email()
        .multiline(2)
        .refine(
            |v| v.as_str().map(|s| !s.ends_with('!')).unwrap_or(false),
            "no bang",
        )
        .into();
    let validators_new: zerx4::Schema = zerx4::string()
        .min(2)
        .max(5)
        .regex("^a")
        .email()
        .multiline(2)
        .refine(
            |v| v.as_str().map(|s| !s.ends_with('!')).unwrap_or(false),
            "no bang",
        )
        .into();
    diff_built(
        harness,
        "old::types::string_min_max_regex_and_email",
        validators_old,
        validators_new,
        &[
            Val::Str("ab@c".into()),
            Val::Str("ab@c!".into()),
            Val::Str("a".into()),
            Val::Str("abcdef@c".into()),
            Val::Str("Ab@c".into()),
            Val::I64(1),
        ],
    );

    let uuid_old: zerx3::Schema = zerx3::string().uuid().into();
    let uuid_new: zerx4::Schema = zerx4::string().uuid().into();
    diff_built(
        harness,
        "old::types::string_email_uuid",
        uuid_old,
        uuid_new,
        &[
            Val::Str("123e4567-e89b-12d3-a456-426614174000".into()),
            Val::Str("not-a-uuid".into()),
        ],
    );

    let pattern_old: zerx3::Schema = zerx3::string().pattern("^a+$").into();
    let pattern_new: zerx4::Schema = zerx4::string().pattern("^a+$").into();
    diff_built(
        harness,
        "old::types::string_pattern_uses_ecma_semantics",
        pattern_old,
        pattern_new,
        &[
            Val::Str("aaa".into()),
            Val::Str("a\n".into()),
            Val::Str("b".into()),
        ],
    );

    let number_old: zerx3::Schema = zerx3::number().min(-1.5).max(2.5).into();
    let number_new: zerx4::Schema = zerx4::number().min(-1.5).max(2.5).into();
    diff_built(
        harness,
        "old::types::number_min_max",
        number_old,
        number_new,
        &[
            Val::F64(-1.5),
            Val::F64(2.5),
            Val::I64(0),
            Val::F64(2.6),
            Val::F64(f64::INFINITY),
            Val::F64(f64::NAN),
            Val::U64(u64::MAX),
        ],
    );

    let integer_old: zerx3::Schema = zerx3::number()
        .int()
        .min_bound(i64::MIN)
        .max_bound(u64::MAX)
        .into();
    let integer_new: zerx4::Schema = zerx4::number()
        .int()
        .min_bound(i64::MIN)
        .max_bound(u64::MAX)
        .into();
    diff_built(
        harness,
        "old::types::integer_bounds_compare_exactly",
        integer_old,
        integer_new,
        &[
            Val::I64(i64::MIN),
            Val::I64(i64::MAX),
            Val::U64(u64::MAX),
            Val::U128(u128::from(u64::MAX) + 1),
            Val::I128(i128::from(i64::MIN) - 1),
            Val::F64(1.0),
            Val::F64(1.5),
            Val::F64(9007199254740992.0),
        ],
    );

    let boolean_old: zerx3::Schema = zerx3::boolean().into();
    let boolean_new: zerx4::Schema = zerx4::boolean().into();
    diff_built(
        harness,
        "old::types::boolean_type_check",
        boolean_old,
        boolean_new,
        &[Val::Bool(true), Val::Bool(false), Val::I64(0), Val::Null],
    );

    let enum_old: zerx3::Schema = zerx3::enumerate(["a", "b"]).into();
    let enum_new: zerx4::Schema = zerx4::enumerate(["a", "b"]).into();
    diff_built(
        harness,
        "old::types::enumerate_check",
        enum_old,
        enum_new,
        &[
            Val::Str("a".into()),
            Val::Str("b".into()),
            Val::Str("c".into()),
            Val::I64(1),
        ],
    );

    let null_old: zerx3::Schema = zerx3::null().into();
    let null_new: zerx4::Schema = zerx4::null().into();
    diff_built(
        harness,
        "old::types::null_type_check",
        null_old,
        null_new,
        &[Val::Null, Val::Bool(false), Val::I64(0)],
    );

    let literal_old: zerx3::Schema = zerx3::literal(1i64).into();
    let literal_new: zerx4::Schema = zerx4::literal(1i64).into();
    diff_built(
        harness,
        "old::types::literal_matching",
        literal_old,
        literal_new,
        &[
            Val::I64(1),
            Val::U64(1),
            Val::F64(1.0),
            Val::F64(1.5),
            Val::I64(2),
            Val::Bool(true),
        ],
    );

    let literal_float_old: zerx3::Schema = zerx3::literal(1.5).into();
    let literal_float_new: zerx4::Schema = zerx4::literal(1.5).into();
    diff_built(
        harness,
        "old::types::literal_eq_boundaries",
        literal_float_old,
        literal_float_new,
        &[
            Val::F64(1.5),
            Val::F64(-0.0),
            Val::F64(0.0),
            Val::I64(0),
            Val::F64(f64::NAN),
        ],
    );

    let literal_bytes_old: zerx3::Schema =
        zerx3::literal(zerx3::ZerxValue::Bytes(vec![1, 2])).into();
    let literal_bytes_new: zerx4::Schema =
        zerx4::literal(zerx4::ZerxValue::Bytes(vec![1, 2])).into();
    diff_built(
        harness,
        "old::types::literal_matching_bytes",
        literal_bytes_old,
        literal_bytes_new,
        &[
            Val::Bytes(vec![1, 2]),
            Val::Bytes(vec![2, 1]),
            Val::Str("1".into()),
        ],
    );

    let object_strict_old: zerx3::Schema = zerx3::object([
        ("a", zerx3::string().into()),
        ("b", zerx3::number().int().optional().into()),
    ])
    .into();
    let object_strict_new: zerx4::Schema = zerx4::object([
        ("a", zerx4::string().into()),
        ("b", zerx4::number().int().optional().into()),
    ])
    .into();
    diff_built(
        harness,
        "old::types::object_strict_default",
        object_strict_old,
        object_strict_new,
        &[
            obj_val(&[("a", Val::Str("x".into()))]),
            obj_val(&[("a", Val::Str("x".into())), ("z", Val::I64(1))]),
            obj_val(&[("z", Val::I64(1))]),
        ],
    );

    let object_passthrough_old: zerx3::Schema = zerx3::object([("a", zerx3::string().into())])
        .passthrough()
        .into();
    let object_passthrough_new: zerx4::Schema = zerx4::object([("a", zerx4::string().into())])
        .passthrough()
        .into();
    diff_built(
        harness,
        "old::types::object_passthrough",
        object_passthrough_old,
        object_passthrough_new,
        &[
            obj_val(&[("a", Val::Str("x".into())), ("z", Val::I64(1))]),
            obj_val(&[("z", Val::I64(1))]),
        ],
    );

    let object_strip_old: zerx3::Schema = zerx3::object([("a", zerx3::string().into())])
        .strip()
        .into();
    let object_strip_new: zerx4::Schema = zerx4::object([("a", zerx4::string().into())])
        .strip()
        .into();
    diff_built(
        harness,
        "old::types::object_strip",
        object_strip_old,
        object_strip_new,
        &[
            obj_val(&[("a", Val::Str("x".into())), ("z", Val::I64(1))]),
            obj_val(&[("z", Val::I64(1))]),
        ],
    );

    let object_partial_old: zerx3::Schema = zerx3::object([
        ("a", zerx3::string().into()),
        ("b", zerx3::number().int().into()),
    ])
    .partial()
    .into();
    let object_partial_new: zerx4::Schema = zerx4::object([
        ("a", zerx4::string().into()),
        ("b", zerx4::number().int().into()),
    ])
    .partial()
    .into();
    diff_built(
        harness,
        "old::types::partial_makes_required_optional",
        object_partial_old,
        object_partial_new,
        &[
            obj_val(&[]),
            obj_val(&[("a", Val::Str("x".into()))]),
            obj_val(&[("c", Val::I64(1))]),
        ],
    );

    let object_omit_old: zerx3::Schema = zerx3::object([
        ("a", zerx3::string().into()),
        ("b", zerx3::number().int().into()),
    ])
    .omit(["a"])
    .into();
    let object_omit_new: zerx4::Schema = zerx4::object([
        ("a", zerx4::string().into()),
        ("b", zerx4::number().int().into()),
    ])
    .omit(["a"])
    .into();
    diff_built(
        harness,
        "old::types::omit_removes_field",
        object_omit_old,
        object_omit_new,
        &[
            obj_val(&[("b", Val::I64(1))]),
            obj_val(&[("a", Val::Str("x".into())), ("b", Val::I64(1))]),
        ],
    );

    let readonly_value = obj_val(&[
        ("id", Val::I64(1)),
        ("name", Val::Str("n".into())),
        ("secret", Val::Str("s".into())),
    ]);
    let omit_read_only_old: zerx3::Schema = zerx3::object([
        ("id", zerx3::number().int().read_only().into()),
        ("name", zerx3::string().into()),
        ("secret", zerx3::string().write_only().into()),
    ])
    .omit_read_only()
    .into();
    let omit_read_only_new: zerx4::Schema = zerx4::object([
        ("id", zerx4::number().int().read_only().into()),
        ("name", zerx4::string().into()),
        ("secret", zerx4::string().write_only().into()),
    ])
    .omit_read_only()
    .into();
    diff_built(
        harness,
        "old::types::omit_read_only_write_only",
        omit_read_only_old,
        omit_read_only_new,
        std::slice::from_ref(&readonly_value),
    );
    let omit_write_only_old: zerx3::Schema = zerx3::object([
        ("id", zerx3::number().int().read_only().into()),
        ("name", zerx3::string().into()),
        ("secret", zerx3::string().write_only().into()),
    ])
    .omit_write_only()
    .into();
    let omit_write_only_new: zerx4::Schema = zerx4::object([
        ("id", zerx4::number().int().read_only().into()),
        ("name", zerx4::string().into()),
        ("secret", zerx4::string().write_only().into()),
    ])
    .omit_write_only()
    .into();
    diff_built(
        harness,
        "old::types::omit_write_only",
        omit_write_only_old,
        omit_write_only_new,
        std::slice::from_ref(&readonly_value),
    );
    let strip_read_only_old: zerx3::Schema = zerx3::object([
        ("id", zerx3::number().int().read_only().into()),
        ("name", zerx3::string().into()),
        ("secret", zerx3::string().write_only().into()),
    ])
    .strip_read_only()
    .into();
    let strip_read_only_new: zerx4::Schema = zerx4::object([
        ("id", zerx4::number().int().read_only().into()),
        ("name", zerx4::string().into()),
        ("secret", zerx4::string().write_only().into()),
    ])
    .strip_read_only()
    .into();
    diff_built(
        harness,
        "old::types::strip_read_only_write_only",
        strip_read_only_old,
        strip_read_only_new,
        std::slice::from_ref(&readonly_value),
    );
    let strip_only_old: zerx3::Schema = zerx3::object([
        ("a", zerx3::string().into()),
        ("b", zerx3::number().int().into()),
        ("c", zerx3::boolean().optional().into()),
    ])
    .strip_only(["a", "missing"])
    .into();
    let strip_only_new: zerx4::Schema = zerx4::object([
        ("a", zerx4::string().into()),
        ("b", zerx4::number().int().into()),
        ("c", zerx4::boolean().optional().into()),
    ])
    .strip_only(["a", "missing"])
    .into();
    diff_built(
        harness,
        "old::types::strip_only_drops_unknown_key",
        strip_only_old,
        strip_only_new,
        &[
            obj_val(&[
                ("a", Val::Str("x".into())),
                ("b", Val::I64(1)),
                ("c", Val::Bool(true)),
            ]),
            obj_val(&[("a", Val::Str("x".into()))]),
        ],
    );

    let extend_old: zerx3::Schema = zerx3::object([("a", zerx3::string().into())])
        .extend([("b", zerx3::number().int().into())])
        .into();
    let extend_new: zerx4::Schema = zerx4::object([("a", zerx4::string().into())])
        .extend([("b", zerx4::number().int().into())])
        .into();
    diff_built(
        harness,
        "old::types::extend_adds_required_field",
        extend_old,
        extend_new,
        &[
            obj_val(&[("a", Val::Str("x".into())), ("b", Val::I64(1))]),
            obj_val(&[("a", Val::Str("x".into()))]),
        ],
    );

    let record_old: zerx3::Schema = zerx3::record(zerx3::number().int()).into();
    let record_new: zerx4::Schema = zerx4::record(zerx4::number().int()).into();
    diff_built(
        harness,
        "old::types::record_type_and_values",
        record_old,
        record_new,
        &[
            obj_val(&[("a", Val::I64(1)), ("b", Val::F64(2.0))]),
            obj_val(&[("a", Val::Str("bad".into()))]),
            Val::Array(vec![]),
        ],
    );

    let array_old: zerx3::Schema = zerx3::array(zerx3::number().int())
        .min(1)
        .max(3)
        .unique_items()
        .into();
    let array_new: zerx4::Schema = zerx4::array(zerx4::number().int())
        .min(1)
        .max(3)
        .unique_items()
        .into();
    diff_built(
        harness,
        "old::types::array_type_and_element",
        array_old,
        array_new,
        &[
            Val::Array(vec![Val::I64(1), Val::U64(2), Val::F64(2.5)]),
            Val::Array(vec![Val::I64(1), Val::F64(1.0)]),
            Val::Array(vec![]),
            Val::Array(vec![Val::I64(1), Val::I64(2), Val::I64(3), Val::I64(4)]),
            Val::Bytes(vec![1]),
        ],
    );

    let tuple_old: zerx3::Schema =
        zerx3::tuple([zerx3::number().int().into(), zerx3::string().into()]).into();
    let tuple_new: zerx4::Schema =
        zerx4::tuple([zerx4::number().int().into(), zerx4::string().into()]).into();
    diff_built(
        harness,
        "old::types::tuple_validation",
        tuple_old,
        tuple_new,
        &[
            Val::Array(vec![Val::I64(1), Val::Str("a".into())]),
            Val::Array(vec![Val::I64(1)]),
            Val::Array(vec![Val::I64(1), Val::Str("a".into()), Val::Null]),
            Val::Array(vec![Val::I64(1), Val::F64(1.0)]),
        ],
    );

    let union_old: zerx3::Schema = zerx3::union([
        zerx3::string().into(),
        zerx3::number().int().into(),
        zerx3::array(zerx3::boolean()).into(),
    ])
    .into();
    let union_new: zerx4::Schema = zerx4::union([
        zerx4::string().into(),
        zerx4::number().int().into(),
        zerx4::array(zerx4::boolean()).into(),
    ])
    .into();
    diff_built(
        harness,
        "old::types::union_matching",
        union_old,
        union_new,
        &[
            Val::Str("x".into()),
            Val::I64(1),
            Val::F64(1.0),
            Val::Array(vec![Val::Bool(true)]),
            Val::Bool(false),
        ],
    );

    let discriminated_old: zerx3::Schema = zerx3::discriminated_union(
        "kind",
        [
            zerx3::object([
                ("kind", zerx3::literal("a").into()),
                ("x", zerx3::string().into()),
            ])
            .into(),
            zerx3::object([
                ("kind", zerx3::literal("b").into()),
                ("y", zerx3::number().int().into()),
            ])
            .into(),
        ],
    )
    .into();
    let discriminated_new: zerx4::Schema = zerx4::discriminated_union(
        "kind",
        [
            zerx4::object([
                ("kind", zerx4::literal("a").into()),
                ("x", zerx4::string().into()),
            ])
            .into(),
            zerx4::object([
                ("kind", zerx4::literal("b").into()),
                ("y", zerx4::number().int().into()),
            ])
            .into(),
        ],
    )
    .into();
    diff_built(
        harness,
        "old::types::discriminated_union_happy_path",
        discriminated_old,
        discriminated_new,
        &[
            obj_val(&[("kind", Val::Str("a".into())), ("x", Val::Str("s".into()))]),
            obj_val(&[("kind", Val::Str("b".into())), ("y", Val::F64(2.0))]),
            obj_val(&[("kind", Val::Str("c".into()))]),
            obj_val(&[]),
            Val::I64(1),
        ],
    );

    let buffer_old: zerx3::Schema = zerx3::buffer().mime_format("image/png").into();
    let buffer_new: zerx4::Schema = zerx4::buffer().mime("image/png").into();
    diff_built(
        harness,
        "old::types::buffer_accepts_bytes",
        buffer_old,
        buffer_new,
        &[
            Val::Bytes(vec![0, 255, 1]),
            Val::Bytes(vec![]),
            Val::Str("not bytes".into()),
            Val::Array(vec![Val::I64(1)]),
        ],
    );

    let uri_old: zerx3::Schema = zerx3::uri().into();
    let uri_new: zerx4::Schema = zerx4::uri().into();
    diff_built(
        harness,
        "old::types::uri_happy_and_sad",
        uri_old,
        uri_new,
        &[
            Val::Str("https://example.com/a".into()),
            Val::Str("scheme:value".into()),
            Val::Str("not a uri".into()),
            Val::Bytes(b"https://example.com".to_vec()),
        ],
    );

    let url_old: zerx3::Schema = zerx3::url().into();
    let url_new: zerx4::Schema = zerx4::url().into();
    diff_built(
        harness,
        "old::types::url_happy_and_sad",
        url_old,
        url_new,
        &[
            Val::Str("https://example.com/a".into()),
            Val::Str("/relative".into()),
            Val::Str("not a url".into()),
        ],
    );

    let json_old: zerx3::Schema = zerx3::json().into();
    let json_new: zerx4::Schema = zerx4::json().into();
    diff_built(
        harness,
        "old::types::json_accepts_anything",
        json_old,
        json_new,
        &[
            Val::Null,
            Val::Bool(true),
            Val::I64(1),
            Val::Str("{\"a\":1}".into()),
            Val::Bytes(vec![1]),
            Val::Array(vec![]),
            obj_val(&[]),
        ],
    );

    let jsonschema_old: zerx3::Schema = zerx3::jsonschema().into();
    let jsonschema_new: zerx4::Schema = zerx4::jsonschema().into();
    diff_built(
        harness,
        "old::types::jsonschema_accepts_only_objects",
        jsonschema_old,
        jsonschema_new,
        &[
            obj_val(&[]),
            Val::Str("{}".into()),
            Val::Array(vec![]),
            Val::Null,
        ],
    );

    let unique_old: zerx3::Schema = zerx3::array(zerx3::any()).unique_items().into();
    let unique_new: zerx4::Schema = zerx4::array(zerx4::any()).unique_items().into();
    diff_built(
        harness,
        "old::types::unique_items_numeric_equality_is_exact",
        unique_old,
        unique_new,
        &[
            Val::Array(vec![Val::I64(1), Val::F64(1.0)]),
            Val::Array(vec![Val::I64(1), Val::U64(1)]),
            Val::Array(vec![Val::F64(-0.0), Val::F64(0.0)]),
            Val::Array(vec![Val::F64(f64::NAN), Val::F64(f64::NAN)]),
            Val::Array(vec![
                obj_val(&[("a", Val::I64(1)), ("b", Val::I64(2))]),
                obj_val(&[("b", Val::I64(2)), ("a", Val::I64(1))]),
            ]),
            Val::Array(vec![
                Val::Array(vec![Val::I64(1), Val::I64(2)]),
                Val::Array(vec![Val::I64(2), Val::I64(1)]),
            ]),
            Val::Array(vec![Val::Bytes(vec![1, 2]), Val::Bytes(vec![1, 2])]),
        ],
    );

    // Old lazy recursion versus retained explicit definitions/reference.
    let holder: Rc<RefCell<Option<zerx3::Schema>>> = Rc::new(RefCell::new(None));
    let holder_for_lazy = holder.clone();
    let next_lazy: zerx3::Schema =
        zerx3::lazy(move || holder_for_lazy.borrow().clone().expect("node installed"))
            .optional()
            .into();
    let old_recursive: zerx3::Schema =
        zerx3::object([("value", zerx3::number().int().into()), ("next", next_lazy)]).into();
    *holder.borrow_mut() = Some(old_recursive.clone());
    let body: zerx4::Schema = zerx4::object([
        ("value", zerx4::number().int().into()),
        ("next", zerx4::reference("node").optional()),
    ])
    .into();
    let new_recursive = body.clone().with_definitions([("node", body)]);
    let mut recursive_values = vec![
        obj_val(&[("value", Val::I64(1))]),
        obj_val(&[
            ("value", Val::I64(1)),
            ("next", obj_val(&[("value", Val::I64(2))])),
        ]),
        obj_val(&[("value", Val::Str("bad".into()))]),
    ];
    let mut seed = Val::Null;
    for _ in 0..100 {
        seed = Val::Array(vec![seed]);
    }
    recursive_values.push(Val::Object(vec![("value".into(), Val::I64(1))]));
    diff_built(
        harness,
        "old::schema::lazy_memoisation",
        old_recursive,
        new_recursive,
        &recursive_values,
    );

    let simple_lazy_old: zerx3::Schema =
        zerx3::lazy(|| zerx3::object([("id", zerx3::string().into())]).into()).into();
    let simple_body: zerx4::Schema = zerx4::object([("id", zerx4::string().into())]).into();
    let simple_lazy_new = zerx4::reference("S1").with_definitions([("S1", simple_body)]);
    diff_built(
        harness,
        "old::json_schema::lazy_defs_ref",
        simple_lazy_old,
        simple_lazy_new,
        &[
            obj_val(&[("id", Val::Str("x".into()))]),
            obj_val(&[("id", Val::I64(1))]),
        ],
    );

    let markers_old: zerx3::Schema = zerx3::object([
        ("b", zerx3::buffer().format("date-time").into()),
        ("j", zerx3::json().format("x").into()),
        ("e", zerx3::string().email().format("phone").into()),
        ("p", zerx3::string().format("date-time").into()),
    ])
    .into();
    let markers_new: zerx4::Schema = zerx4::object([
        ("b", zerx4::buffer().format("date-time").into()),
        ("j", zerx4::json().format("x").into()),
        ("e", zerx4::string().email().format("phone").into()),
        ("p", zerx4::string().format("date-time").into()),
    ])
    .into();
    diff_built(
        harness,
        "old::json_schema::user_format_cannot_clobber_markers",
        markers_old,
        markers_new,
        &[obj_val(&[
            ("b", Val::Bytes(vec![1])),
            ("j", Val::Null),
            ("e", Val::Str("a@b".into())),
            ("p", Val::Str("x".into())),
        ])],
    );

    diff_built(
        harness,
        "old::json_schema::buffer_mime",
        zerx3::buffer().mime_format("image/png").into(),
        zerx4::buffer().mime("image/png").into(),
        &[Val::Bytes(vec![1, 2]), Val::Str("x".into())],
    );

    let union_old: zerx3::Schema =
        zerx3::union([zerx3::string().into(), zerx3::number().into()]).into();
    let union_new: zerx4::Schema =
        zerx4::union([zerx4::string().into(), zerx4::number().into()]).into();
    diff_built(
        harness,
        "old::json_schema::union_variants",
        union_old,
        union_new,
        &[
            Val::Str("x".into()),
            Val::I64(1),
            Val::F64(1.5),
            Val::Bool(true),
        ],
    );

    let colliding_old: zerx3::Schema = zerx3::object([
        ("p", zerx3::string().regex("^a").regex("b$").into()),
        ("f", zerx3::string().email().uuid().into()),
    ])
    .into();
    let colliding_new: zerx4::Schema = zerx4::object([
        ("p", zerx4::string().regex("^a").regex("b$").into()),
        ("f", zerx4::string().email().uuid().into()),
    ])
    .into();
    diff_built(
        harness,
        "old::json_schema::colliding_pattern_or_format_exports_false",
        colliding_old,
        colliding_new,
        &[
            obj_val(&[("p", Val::Str("ab".into())), ("f", Val::Str("a@b".into()))]),
            obj_val(&[("p", Val::Str("a".into())), ("f", Val::Str("a@b".into()))]),
        ],
    );

    let invalid_disc_old: zerx3::Schema = zerx3::discriminated_union(
        "k",
        [zerx3::Schema::from(zerx3::object([(
            "k",
            zerx3::literal("a").optional().into(),
        )]))],
    )
    .into();
    let invalid_disc_new: zerx4::Schema = zerx4::discriminated_union(
        "k",
        [zerx4::Schema::from(zerx4::object([(
            "k",
            zerx4::literal("a").optional().into(),
        )]))],
    )
    .into();
    diff_built(
        harness,
        "old::json_schema::invalid_discriminated_union_exports_false",
        invalid_disc_old,
        invalid_disc_new,
        &[obj_val(&[("k", Val::Str("a".into()))]), Val::I64(1)],
    );

    let non_finite_old: zerx3::Schema = zerx3::number().min(f64::NAN).into();
    let non_finite_new: zerx4::Schema = zerx4::number().min(f64::NAN).into();
    diff_built(
        harness,
        "old::json_schema::non_finite_number_bounds_fail_closed",
        non_finite_old,
        non_finite_new,
        &[Val::I64(5), Val::F64(5.0), Val::F64(f64::NAN)],
    );

    let dialect = "https://json-schema.org/draft/2020-12/schema";
    let old_opt = zerx3::ExportOptions {
        dialect: Some(dialect.to_owned()),
    };
    let new_opt = zerx4::ExportOptions {
        dialect: Some(dialect.to_owned()),
    };
    let old_schema: zerx3::Schema = zerx3::string().into();
    let new_schema: zerx4::Schema = zerx4::string().into();
    let new_compiled = new_schema.compile().expect("schema_option compile");
    harness.compare(
        "old::json_schema::schema_option",
        "export_dialect",
        old_schema.to_json_schema_with(&old_opt),
        new_compiled
            .to_json_schema_with(&new_opt)
            .expect("schema_option export"),
    );
    harness.compare(
        "old::json_schema::schema_option:default",
        "export",
        old_schema.to_json_schema(),
        new_compiled
            .to_json_schema()
            .expect("schema_option default export"),
    );
}

// ---------------------------------------------------------------------------
// Deterministic generated values and depth boundaries
// ---------------------------------------------------------------------------

fn permutations(items: &[String]) -> Vec<Vec<String>> {
    if items.is_empty() {
        return vec![Vec::new()];
    }
    let mut out = Vec::new();
    for (i, item) in items.iter().enumerate() {
        let mut rest = items.to_vec();
        rest.remove(i);
        for mut tail in permutations(&rest) {
            tail.insert(0, item.clone());
            out.push(tail);
        }
    }
    out
}

pub(crate) fn run_generated_matrix(harness: &mut Harness) {
    let numeric_old: zerx3::Schema = zerx3::number().int().min(-2.).max(2.).into();
    let numeric_new: zerx4::Schema = zerx4::number().int().min(-2.).max(2.).into();
    let numeric_new_compiled = numeric_new.compile().expect("numeric compiled");
    let numeric_values = vec![
        Val::I64(-2),
        Val::I64(-1),
        Val::I64(0),
        Val::I64(1),
        Val::I64(2),
        Val::F64(-2.0),
        Val::F64(-0.0),
        Val::F64(0.0),
        Val::F64(1.0),
        Val::F64(2.0),
        Val::F64(2.5),
        Val::U64(1),
        Val::I128(i128::from(i64::MIN)),
        Val::U128(u128::MAX),
        Val::F64(9007199254740992.0),
        Val::F64(f64::INFINITY),
        Val::F64(f64::NAN),
    ];
    for (index, value) in numeric_values.iter().enumerate() {
        let (old, new) = validate_doc(&numeric_old, &numeric_new_compiled, value);
        harness.compare(
            &format!("generated::numeric_boundary:{index}"),
            "validate",
            old,
            new,
        );
    }

    let unique_old: zerx3::Schema = zerx3::array(zerx3::any()).unique_items().into();
    let unique_new: zerx4::Schema = zerx4::array(zerx4::any()).unique_items().into();
    let unique_new_compiled = unique_new.compile().expect("unique compiled");
    let unique_values = [
        Val::Array(vec![Val::I64(1), Val::I64(1)]),
        Val::Array(vec![Val::I64(1), Val::U64(1)]),
        Val::Array(vec![Val::I64(1), Val::F64(1.0)]),
        Val::Array(vec![Val::U64(9007199254740993), Val::I64(9007199254740993)]),
        Val::Array(vec![
            Val::I64(5),
            Val::I64(9007199254740993),
            Val::F64(9007199254740993.0),
            Val::I64(5),
        ]),
        Val::Array(vec![Val::Bytes(vec![1, 2]), Val::Bytes(vec![1, 2])]),
        Val::Array(vec![
            Val::Array(vec![Val::I64(1)]),
            Val::Array(vec![Val::I64(1)]),
        ]),
        Val::Array(vec![
            obj_val(&[("a", Val::I64(1)), ("b", Val::I64(2))]),
            obj_val(&[("b", Val::I64(2)), ("a", Val::I64(1))]),
        ]),
    ];
    for (index, value) in unique_values.iter().enumerate() {
        let (old, new) = validate_doc(&unique_old, &unique_new_compiled, value);
        harness.compare(
            &format!("generated::unique_repeated_index:{index}"),
            "validate",
            old,
            new,
        );
    }

    let strict_old: zerx3::Schema = zerx3::object([
        ("a", zerx3::string().into()),
        ("b", zerx3::number().int().default(2i64).into()),
        ("c", zerx3::boolean().optional().into()),
    ])
    .into();
    let strict_new: zerx4::Schema = zerx4::object([
        ("a", zerx4::string().into()),
        ("b", zerx4::number().int().default(2i64).into()),
        ("c", zerx4::boolean().optional().into()),
    ])
    .into();
    let strict_new_compiled = strict_new.compile().expect("strict compiled");
    let keys = vec!["a".to_owned(), "b".to_owned(), "c".to_owned()];
    let value_for = |key: &str| match key {
        "a" => Val::Str("x".into()),
        "b" => Val::I64(3),
        _ => Val::Bool(true),
    };
    for (index, order) in permutations(&keys).into_iter().enumerate() {
        let value = Val::Object(
            order
                .iter()
                .map(|key| (key.clone(), value_for(key)))
                .collect(),
        );
        let (old, new) = validate_doc(&strict_old, &strict_new_compiled, &value);
        harness.compare(
            &format!("generated::key_permutation:{index}"),
            "validate",
            old,
            new,
        );
    }
    let partial_values = [
        obj_val(&[("a", Val::Str("x".into()))]),
        obj_val(&[("a", Val::Str("x".into())), ("b", Val::Null)]),
        obj_val(&[("b", Val::I64(2)), ("a", Val::Str("x".into()))]),
        obj_val(&[]),
    ];
    for (index, value) in partial_values.iter().enumerate() {
        let (old, new) = validate_doc(&strict_old, &strict_new_compiled, value);
        harness.compare(
            &format!("generated::missing_null_default:{index}"),
            "validate",
            old,
            new,
        );
    }

    let strip_old: zerx3::Schema = zerx3::object([
        ("a", zerx3::string().into()),
        ("b", zerx3::number().int().default(2i64).into()),
    ])
    .strip()
    .refine(
        |v| {
            v.as_object()
                .map(|m| m.get("extra").is_none())
                .unwrap_or(false)
        },
        "strip refine sees transformed object",
    )
    .into();
    let strip_new: zerx4::Schema = zerx4::object([
        ("a", zerx4::string().into()),
        ("b", zerx4::number().int().default(2i64).into()),
    ])
    .strip()
    .refine(
        |v| {
            v.as_object()
                .map(|m| m.get("extra").is_none())
                .unwrap_or(false)
        },
        "strip refine sees transformed object",
    )
    .into();
    let strip_new_compiled = strip_new.compile().expect("strip compiled");
    let strip_values = [
        obj_val(&[("a", Val::Str("x".into()))]),
        obj_val(&[("a", Val::Str("x".into())), ("extra", Val::I64(1))]),
        obj_val(&[("extra", Val::I64(1))]),
    ];
    for (index, value) in strip_values.iter().enumerate() {
        let (old, new) = validate_doc(&strip_old, &strip_new_compiled, value);
        harness.compare(
            &format!("generated::strip_refine:{index}"),
            "validate",
            old,
            new,
        );
    }

    // Input depth counts containers independently from references/applicators.
    fn depth_value(depth: usize) -> Val {
        let mut value = Val::I64(1);
        for _ in 0..depth {
            value = Val::Array(vec![value]);
        }
        value
    }
    let any_old: zerx3::Schema = zerx3::array(zerx3::any()).into();
    let any_new: zerx4::Schema = zerx4::array(zerx4::any()).into();
    let any_new_compiled = any_new.compile().expect("depth compiled");
    for depth in [99usize, 100, 101] {
        let value = depth_value(depth);
        let (old, new) = validate_doc(&any_old, &any_new_compiled, &value);
        let id = match depth {
            100 => "input_depth_100_accept_array_only",
            101 => "input_depth_101_refuse_array_only",
            _ => "input_depth_99_accept",
        };
        harness.compare(id, "validate", old, new);
    }

    // The same container boundary through reference transitions: a recursive
    // object field must count nested objects only, not schema reference steps.
    let holder: Rc<RefCell<Option<zerx3::Schema>>> = Rc::new(RefCell::new(None));
    let holder_for_lazy = holder.clone();
    let next_lazy: zerx3::Schema =
        zerx3::lazy(move || holder_for_lazy.borrow().clone().expect("node installed"))
            .optional()
            .into();
    let recursive_old: zerx3::Schema = zerx3::object([
        ("next", next_lazy),
        ("value", zerx3::number().int().optional().into()),
    ])
    .into();
    *holder.borrow_mut() = Some(recursive_old.clone());
    let recursive_body: zerx4::Schema = zerx4::object([
        ("next", zerx4::reference("node").optional()),
        ("value", zerx4::number().int().optional().into()),
    ])
    .into();
    let recursive_new = recursive_body
        .clone()
        .with_definitions([("node", recursive_body)]);
    let recursive_new_compiled = recursive_new.compile().expect("recursive depth compiled");
    fn nested_objects(depth: usize) -> Val {
        let mut value = obj_val(&[("value", Val::I64(1))]);
        for _ in 1..depth {
            value = obj_val(&[("next", value)]);
        }
        value
    }
    for depth in [100usize, 101] {
        let value = nested_objects(depth);
        let (old, new) = validate_doc(&recursive_old, &recursive_new_compiled, &value);
        let id = if depth == 100 {
            "input_depth_100_accept"
        } else {
            "input_depth_101_refuse"
        };
        harness.compare(id, "validate", old, new);
    }
}

// ---------------------------------------------------------------------------
// Direct Lua tree corpus (shapes serde/Val cannot express)
// ---------------------------------------------------------------------------

fn lua_obj(entries: &[(&str, &Val)]) -> zerx3::LuaValue {
    zerx3::LuaValue::Table(zerx3::LuaTable {
        array: Vec::new(),
        hash: entries
            .iter()
            .map(|(k, v)| {
                (
                    zerx3::LuaValue::Bytes(k.as_bytes().to_vec()),
                    lua_from_val(v),
                )
            })
            .collect(),
    })
}

fn lua_obj_new(entries: &[(&str, &Val)]) -> zerx4::LuaValue {
    zerx4::LuaValue::Table(zerx4::LuaTable {
        array: Vec::new(),
        hash: entries
            .iter()
            .map(|(k, v)| {
                (
                    zerx4::LuaValue::Bytes(k.as_bytes().to_vec()),
                    lua_from_val_new(v),
                )
            })
            .collect(),
    })
}

fn diff_lua_raw(
    harness: &mut Harness,
    id: &str,
    old_schema: &zerx3::Schema,
    new_schema: &zerx4::CompiledSchema,
    old_lua: &zerx3::LuaValue,
    new_lua: &zerx4::LuaValue,
) {
    let old_result = old_schema.validate_lua(old_lua);
    let new_result = new_schema.validate_lua(new_lua);
    let old = match old_result {
        Ok(v) => json!({"ok": tag_old(&v)}),
        Err(e) => json!({"error": e.to_json()}),
    };
    let new = match &new_result {
        Ok(v) => json!({"ok": tag_new(v)}),
        Err(e) => json!({"error": e.to_json()}),
    };
    harness.compare(id, "validate_lua", old, new);
    if let Ok(value) = new_result {
        let reparsed = new_schema.parse(value.clone());
        harness.compare(
            &format!("{id}#new-lua-parse"),
            "lua_output_parse_agreement",
            json!({"ok": tag_new(&value)}),
            match reparsed {
                Ok(v) => json!({"ok": tag_new(&v)}),
                Err(e) => json!({"error": e.to_json()}),
            },
        );
    }
}

pub(crate) fn run_lua_corpus(harness: &mut Harness) {
    // Mixed array/hash table under an array schema is a shape mismatch.
    let array_item_old: zerx3::Schema = zerx3::number().int().into();
    let array_item_new: zerx4::Schema = zerx4::number().int().into();
    let array_old: zerx3::Schema = zerx3::array(array_item_old).into();
    let array_new: zerx4::Schema = zerx4::array(array_item_new).into();
    let array_new_compiled = array_new.compile().expect("lua array compiled");
    let mixed_old = zerx3::LuaValue::Table(zerx3::LuaTable {
        array: vec![zerx3::LuaValue::Integer(1)],
        hash: vec![(
            zerx3::LuaValue::Bytes(b"extra".to_vec()),
            zerx3::LuaValue::Boolean(true),
        )],
    });
    let mixed_new = zerx4::LuaValue::Table(zerx4::LuaTable {
        array: vec![zerx4::LuaValue::Integer(1)],
        hash: vec![(
            zerx4::LuaValue::Bytes(b"extra".to_vec()),
            zerx4::LuaValue::Boolean(true),
        )],
    });
    diff_lua_raw(
        harness,
        "old::lua::array_with_hash_part_yields_shape_mismatch",
        &array_old,
        &array_new_compiled,
        &mixed_old,
        &mixed_new,
    );
    diff_lua_raw(
        harness,
        "old::lua::object_with_array_part_yields_shape_mismatch",
        &zerx3::object([("a", zerx3::number().int().into())])
            .passthrough()
            .into(),
        &{
            let schema: zerx4::Schema = zerx4::object([("a", zerx4::number().int().into())])
                .passthrough()
                .into();
            schema.compile().expect("lua object compiled")
        },
        &mixed_old,
        &mixed_new,
    );

    // Hash-only table under an array schema is also a shape mismatch.
    let hash_old = zerx3::LuaValue::Table(zerx3::LuaTable {
        array: Vec::new(),
        hash: vec![(
            zerx3::LuaValue::Bytes(b"a".to_vec()),
            zerx3::LuaValue::Integer(1),
        )],
    });
    let hash_new = zerx4::LuaValue::Table(zerx4::LuaTable {
        array: Vec::new(),
        hash: vec![(
            zerx4::LuaValue::Bytes(b"a".to_vec()),
            zerx4::LuaValue::Integer(1),
        )],
    });
    diff_lua_raw(
        harness,
        "old::lua::array_hash_only_table_shape_mismatch",
        &array_old,
        &array_new_compiled,
        &hash_old,
        &hash_new,
    );

    // Non-string and non-UTF8 object hash keys are invalid keys.
    let object_old: zerx3::Schema = zerx3::object([("a", zerx3::string().into())]).into();
    let object_new: zerx4::Schema = zerx4::object([("a", zerx4::string().into())]).into();
    let object_new_compiled = object_new.compile().expect("lua object compiled");
    let integer_key_old = zerx3::LuaValue::Table(zerx3::LuaTable {
        array: Vec::new(),
        hash: vec![(zerx3::LuaValue::Integer(1), zerx3::LuaValue::Boolean(true))],
    });
    let integer_key_new = zerx4::LuaValue::Table(zerx4::LuaTable {
        array: Vec::new(),
        hash: vec![(zerx4::LuaValue::Integer(1), zerx4::LuaValue::Boolean(true))],
    });
    diff_lua_raw(
        harness,
        "old::lua::object_non_string_hash_key_yields_invalid_key",
        &object_old,
        &object_new_compiled,
        &integer_key_old,
        &integer_key_new,
    );
    let invalid_utf8_old = zerx3::LuaValue::Table(zerx3::LuaTable {
        array: Vec::new(),
        hash: vec![(
            zerx3::LuaValue::Bytes(vec![0xff]),
            zerx3::LuaValue::Boolean(true),
        )],
    });
    let invalid_utf8_new = zerx4::LuaValue::Table(zerx4::LuaTable {
        array: Vec::new(),
        hash: vec![(
            zerx4::LuaValue::Bytes(vec![0xff]),
            zerx4::LuaValue::Boolean(true),
        )],
    });
    diff_lua_raw(
        harness,
        "old::lua::object_non_utf8_hash_key_yields_invalid_key",
        &object_old,
        &object_new_compiled,
        &invalid_utf8_old,
        &invalid_utf8_new,
    );

    // Record table shapes and keys.
    let record_old: zerx3::Schema = zerx3::record(zerx3::number().int()).into();
    let record_new: zerx4::Schema = zerx4::record(zerx4::number().int()).into();
    let record_new_compiled = record_new.compile().expect("lua record compiled");
    diff_lua_raw(
        harness,
        "old::lua::record_from_hash_only_table",
        &record_old,
        &record_new_compiled,
        &lua_obj(&[("a", &Val::I64(1))]),
        &lua_obj_new(&[("a", &Val::I64(1))]),
    );
    diff_lua_raw(
        harness,
        "old::lua::record_with_array_part_yields_shape_mismatch",
        &record_old,
        &record_new_compiled,
        &mixed_old,
        &mixed_new,
    );
    diff_lua_raw(
        harness,
        "old::lua::record_non_string_hash_key_yields_invalid_key",
        &record_old,
        &record_new_compiled,
        &integer_key_old,
        &integer_key_new,
    );

    // Missing defaulted field gets its default; strict unknown key precedence
    // checks unknown key before nested value errors.
    let default_old: zerx3::Schema = zerx3::object([
        ("a", zerx3::string().default("x").into()),
        ("x", zerx3::number().int().into()),
    ])
    .into();
    let default_new: zerx4::Schema = zerx4::object([
        ("a", zerx4::string().default("x").into()),
        ("x", zerx4::number().int().into()),
    ])
    .into();
    let default_new_compiled = default_new.compile().expect("lua default compiled");
    diff_lua_raw(
        harness,
        "old::lua::missing_defaulted_field_gets_default",
        &default_old,
        &default_new_compiled,
        &lua_obj(&[("x", &Val::I64(1))]),
        &lua_obj_new(&[("x", &Val::I64(1))]),
    );
    let strict_old: zerx3::Schema = zerx3::object([("x", zerx3::number().int().into())]).into();
    let strict_new: zerx4::Schema = zerx4::object([("x", zerx4::number().int().into())]).into();
    let strict_new_compiled = strict_new.compile().expect("lua strict compiled");
    diff_lua_raw(
        harness,
        "old::lua::unknown_key_strict_yields_unknown_property",
        &strict_old,
        &strict_new_compiled,
        &lua_obj(&[("x", &Val::Str("bad".into())), ("unknown", &Val::I64(1))]),
        &lua_obj_new(&[("x", &Val::Str("bad".into())), ("unknown", &Val::I64(1))]),
    );

    // Tuple length is checked before element processing.
    let tuple_old: zerx3::Schema =
        zerx3::tuple([zerx3::number().int().into(), zerx3::string().into()]).into();
    let tuple_new: zerx4::Schema =
        zerx4::tuple([zerx4::number().int().into(), zerx4::string().into()]).into();
    let tuple_new_compiled = tuple_new.compile().expect("lua tuple compiled");
    let short_tuple_old = zerx3::LuaValue::Table(zerx3::LuaTable {
        array: vec![zerx3::LuaValue::Bytes(b"bad".to_vec())],
        hash: Vec::new(),
    });
    let short_tuple_new = zerx4::LuaValue::Table(zerx4::LuaTable {
        array: vec![zerx4::LuaValue::Bytes(b"bad".to_vec())],
        hash: Vec::new(),
    });
    diff_lua_raw(
        harness,
        "old::lua::precedence_tuple_length_beats_element_error",
        &tuple_old,
        &tuple_new_compiled,
        &short_tuple_old,
        &short_tuple_new,
    );

    // Discriminator error precedes body error.
    let discriminator_doc = json!({
        "oneOf":[
            {"type":"object","properties":{"kind":{"const":"a"},"x":{"type":"integer"}},"required":["kind","x"],"additionalProperties":false},
            {"type":"object","properties":{"kind":{"const":"b"},"y":{"type":"integer"}},"required":["kind","y"],"additionalProperties":false}
        ],
        "discriminator":{"propertyName":"kind"}
    });
    let disc_old = zerx3::from_json_schema(&discriminator_doc).expect("old disc import");
    let disc_new = zerx4::from_json_schema(&discriminator_doc)
        .expect("new disc import")
        .compile()
        .expect("new disc compile");
    diff_lua_raw(
        harness,
        "old::lua::precedence_discriminator_beats_body_error",
        &disc_old,
        &disc_new,
        &lua_obj(&[
            ("kind", &Val::Str("c".into())),
            ("x", &Val::Str("bad".into())),
        ]),
        &lua_obj_new(&[
            ("kind", &Val::Str("c".into())),
            ("x", &Val::Str("bad".into())),
        ]),
    );
    diff_lua_raw(
        harness,
        "old::lua::discriminated_union_integral_float_discriminator",
        &zerx3::from_json_schema(&json!({
            "oneOf":[
                {"type":"object","properties":{"kind":{"const":1},"x":{"type":"string"}},"required":["kind","x"],"additionalProperties":false},
                {"type":"object","properties":{"kind":{"const":2},"y":{"type":"string"}},"required":["kind","y"],"additionalProperties":false}
            ],
            "discriminator":{"propertyName":"kind"}
        }))
        .expect("old integral disc import"),
        &zerx4::from_json_schema(&json!({
            "oneOf":[
                {"type":"object","properties":{"kind":{"const":1},"x":{"type":"string"}},"required":["kind","x"],"additionalProperties":false},
                {"type":"object","properties":{"kind":{"const":2},"y":{"type":"string"}},"required":["kind","y"],"additionalProperties":false}
            ],
            "discriminator":{"propertyName":"kind"}
        }))
        .expect("new integral disc import")
        .compile()
        .expect("new integral disc compile"),
        &lua_obj(&[
            ("kind", &Val::F64(1.0)),
            ("x", &Val::Str("ok".into())),
        ]),
        &lua_obj_new(&[
            ("kind", &Val::F64(1.0)),
            ("x", &Val::Str("ok".into())),
        ]),
    );

    // UTF-8 bytes under string vs buffer union ordering; non-UTF8 falls through.
    let string_old: zerx3::Schema = zerx3::string().into();
    let string_new: zerx4::Schema = zerx4::string().into();
    let string_new_compiled = string_new.compile().expect("lua string compiled");
    diff_lua_raw(
        harness,
        "old::lua::string_accepts_utf8_bytes",
        &string_old,
        &string_new_compiled,
        &zerx3::LuaValue::Bytes(b"hello".to_vec()),
        &zerx4::LuaValue::Bytes(b"hello".to_vec()),
    );
    diff_lua_raw(
        harness,
        "old::lua::string_on_non_utf8_bytes_yields_type_mismatch",
        &string_old,
        &string_new_compiled,
        &zerx3::LuaValue::Bytes(vec![0xff]),
        &zerx4::LuaValue::Bytes(vec![0xff]),
    );
    let buffer_old: zerx3::Schema = zerx3::buffer().into();
    let buffer_new: zerx4::Schema = zerx4::buffer().into();
    let buffer_new_compiled = buffer_new.compile().expect("lua buffer compiled");
    diff_lua_raw(
        harness,
        "old::lua::buffer_accepts_non_utf8_bytes",
        &buffer_old,
        &buffer_new_compiled,
        &zerx3::LuaValue::Bytes(vec![0xff, 1]),
        &zerx4::LuaValue::Bytes(vec![0xff, 1]),
    );
    let union_old: zerx3::Schema =
        zerx3::union([zerx3::string().into(), zerx3::buffer().into()]).into();
    let union_new: zerx4::Schema =
        zerx4::union([zerx4::string().into(), zerx4::buffer().into()]).into();
    let union_new_compiled = union_new.compile().expect("lua union compiled");
    diff_lua_raw(
        harness,
        "old::lua::union_utf8_bytes_resolves_string_first",
        &union_old,
        &union_new_compiled,
        &zerx3::LuaValue::Bytes(b"hello".to_vec()),
        &zerx4::LuaValue::Bytes(b"hello".to_vec()),
    );
    diff_lua_raw(
        harness,
        "old::lua::union_non_utf8_bytes_falls_through_to_buffer",
        &union_old,
        &union_new_compiled,
        &zerx3::LuaValue::Bytes(vec![0xff]),
        &zerx4::LuaValue::Bytes(vec![0xff]),
    );

    // Integer / float and nil semantics.
    let int_old: zerx3::Schema = zerx3::number().int().into();
    let int_new: zerx4::Schema = zerx4::number().int().into();
    let int_new_compiled = int_new.compile().expect("lua int compiled");
    diff_lua_raw(
        harness,
        "old::lua::integer_to_number_int",
        &int_old,
        &int_new_compiled,
        &zerx3::LuaValue::Integer(2),
        &zerx4::LuaValue::Integer(2),
    );
    diff_lua_raw(
        harness,
        "old::lua::float_with_fract_under_int_constraint_fails",
        &int_old,
        &int_new_compiled,
        &zerx3::LuaValue::Float(2.5),
        &zerx4::LuaValue::Float(2.5),
    );
    diff_lua_raw(
        harness,
        "old::lua::integral_float_under_int_constraint",
        &int_old,
        &int_new_compiled,
        &zerx3::LuaValue::Float(2.0),
        &zerx4::LuaValue::Float(2.0),
    );
    let nullable_old: zerx3::Schema = zerx3::string().nullable().into();
    let nullable_new: zerx4::Schema = zerx4::string().nullable().into();
    let nullable_new_compiled = nullable_new.compile().expect("lua nullable compiled");
    diff_lua_raw(
        harness,
        "old::lua::nil_under_nullable_string",
        &nullable_old,
        &nullable_new_compiled,
        &zerx3::LuaValue::Nil,
        &zerx4::LuaValue::Nil,
    );
    diff_lua_raw(
        harness,
        "old::lua::nil_under_non_nullable_string_fails",
        &string_old,
        &string_new_compiled,
        &zerx3::LuaValue::Nil,
        &zerx4::LuaValue::Nil,
    );

    // oneOf counts matches for an ambiguous integral Lua value.
    let one_doc = json!({"oneOf":[{"type":"integer"},{"type":"number"}]});
    let one_old = zerx3::from_json_schema(&one_doc).expect("old oneOf import");
    let one_new = zerx4::from_json_schema(&one_doc)
        .expect("new oneOf import")
        .compile()
        .expect("new oneOf compile");
    diff_lua_raw(
        harness,
        "old::lua::one_of_counts_matches_exactly",
        &one_old,
        &one_new,
        &zerx3::LuaValue::Integer(1),
        &zerx4::LuaValue::Integer(1),
    );

    // Free-form Any conversion on hash-only nested tables.
    let any_old: zerx3::Schema = zerx3::any().into();
    let any_new: zerx4::Schema = zerx4::any().into();
    let any_new_compiled = any_new.compile().expect("lua any compiled");
    diff_lua_raw(
        harness,
        "old::lua::any_hash_only_nested_table_free_converts",
        &any_old,
        &any_new_compiled,
        &lua_obj(&[("a", &Val::Str("b".into()))]),
        &lua_obj_new(&[("a", &Val::Str("b".into()))]),
    );
    let array_of_hash_old = zerx3::LuaValue::Table(zerx3::LuaTable {
        array: vec![lua_obj(&[("a", &Val::I64(1))])],
        hash: Vec::new(),
    });
    let array_of_hash_new = zerx4::LuaValue::Table(zerx4::LuaTable {
        array: vec![lua_obj_new(&[("a", &Val::I64(1))])],
        hash: Vec::new(),
    });
    diff_lua_raw(
        harness,
        "old::lua::any_nested_object_table_free_converts",
        &any_old,
        &any_new_compiled,
        &array_of_hash_old,
        &array_of_hash_new,
    );

    // Strip and passthrough under Lua tables.
    let strip_old: zerx3::Schema = zerx3::object([("a", zerx3::string().into())])
        .strip()
        .into();
    let strip_new: zerx4::Schema = zerx4::object([("a", zerx4::string().into())])
        .strip()
        .into();
    let strip_new_compiled = strip_new.compile().expect("lua strip compiled");
    diff_lua_raw(
        harness,
        "old::lua::strip_drops_unknown_keys",
        &strip_old,
        &strip_new_compiled,
        &lua_obj(&[("a", &Val::Str("x".into())), ("z", &Val::I64(1))]),
        &lua_obj_new(&[("a", &Val::Str("x".into())), ("z", &Val::I64(1))]),
    );
    let passthrough_old: zerx3::Schema = zerx3::object([("a", zerx3::string().into())])
        .passthrough()
        .into();
    let passthrough_new: zerx4::Schema = zerx4::object([("a", zerx4::string().into())])
        .passthrough()
        .into();
    let passthrough_new_compiled = passthrough_new.compile().expect("lua passthrough compiled");
    diff_lua_raw(
        harness,
        "old::lua::passthrough_keeps_unknown_keys",
        &passthrough_old,
        &passthrough_new_compiled,
        &lua_obj(&[("a", &Val::Str("x".into())), ("z", &Val::I64(1))]),
        &lua_obj_new(&[("a", &Val::Str("x".into())), ("z", &Val::I64(1))]),
    );
}

// ---------------------------------------------------------------------------
// Old-refused structural refusal parity and 4-only / native checks
// ---------------------------------------------------------------------------

fn expect_new(condition: bool, message: impl Into<String>) -> Result<(), String> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

fn new_error_code(error: &zerx4::ZerxError) -> String {
    error
        .to_json()
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned()
}

pub(crate) fn run_refusal_parity() -> Result<(), String> {
    let docs = vec![
        json!(false),
        json!({"allOf":[{"type":"string"}]}),
        json!({"not":{"type":"string"}}),
        json!({"type":"string","if":true,"then":{"type":"string"}}),
        json!({"type":"object","patternProperties":{"^x":{"type":"string"}}}),
        json!({"type":"array","contains":{"type":"integer"}}),
        json!({"$ref":"https://example.com/external.json"}),
        json!({"type":"not-a-type"}),
        json!({"type":"string","pattern":"["}),
        json!({"anyOf":[]}),
        json!({"oneOf":[]}),
        json!({"type":"object","required":["missing"]}),
    ];
    for (index, doc) in docs.iter().enumerate() {
        let old = zerx3::from_json_schema(doc);
        let new = zerx4::from_json_schema(doc).and_then(|schema| schema.compile());
        expect_new(
            old.is_err(),
            format!("old refusal parity setup: old accepted refusal doc #{index}: {doc}"),
        )?;
        expect_new(
            new.is_err(),
            format!("old-refused unsupported document must stay refused #{index}: {doc}"),
        )?;
    }
    Ok(())
}

struct RawBytes(Vec<u8>);
impl Serialize for RawBytes {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_bytes(&self.0)
    }
}

pub(crate) fn run_new_only_checks() -> Result<(), String> {
    // Native bytes through a bytes-aware serializer and direct native adapters.
    let native_bytes = zerx4::ZerxValue::from_serialize(&RawBytes(vec![0, 255, 1]))
        .map_err(|e| format!("native bytes serialize failed: {e:?}"))?;
    let zerx4::ZerxValue::Bytes(bytes) = &native_bytes else {
        return Err(format!(
            "bytes-aware serialize must produce ZerxValue::Bytes, got {native_bytes:?}"
        ));
    };
    expect_new(bytes == &vec![0, 255, 1], "native bytes payload changed")?;

    // buffer field export is exactly the old marker, reimports, and accepts
    // native Bytes while rejecting a string for both built and imported forms.
    let buffer_field = json!({
        "type":"object",
        "properties":{"b":{"type":"string","format":"buffer"}},
        "required":["b"],
        "additionalProperties":false
    });
    let imported_buffer = zerx4::from_json_schema(&buffer_field)
        .map_err(|e| format!("buffer field import failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("buffer field compile failed: {e:?}"))?;
    let imported_export = imported_buffer
        .to_json_schema()
        .map_err(|e| format!("buffer field export failed: {e:?}"))?;
    expect_new(
        imported_export["properties"]["b"] == json!({"type":"string","format":"buffer"}),
        format!("buffer field export mismatch: {imported_export}"),
    )?;
    let reimported_buffer = zerx4::from_json_schema(&imported_export)
        .map_err(|e| format!("buffer field reimport failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("buffer field recompile failed: {e:?}"))?;
    expect_new(
        reimported_buffer.to_value_schema().ok() == imported_buffer.to_value_schema().ok(),
        "buffer field roundtrip changed schema",
    )?;
    let built_buffer_schema: zerx4::Schema = zerx4::buffer().into();
    let built_buffer = built_buffer_schema
        .compile()
        .map_err(|e| format!("built buffer compile failed: {e:?}"))?;
    expect_new(
        built_buffer.to_json_schema().ok() == Some(json!({"type":"string","format":"buffer"})),
        "built buffer marker export mismatch",
    )?;
    let buffer_field_node = zerx4::from_json_schema(&json!({"type":"string","format":"buffer"}))
        .map_err(|e| format!("buffer field import failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("buffer field compile failed: {e:?}"))?;
    let reimported_buffer_node = zerx4::from_json_schema(&imported_export["properties"]["b"])
        .map_err(|e| format!("buffer reimport field failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("buffer recompile field failed: {e:?}"))?;
    for (label, schema) in [
        ("imported", &buffer_field_node),
        ("reimported", &reimported_buffer_node),
        ("built", &built_buffer),
    ] {
        let bytes_value = zerx4::ZerxValue::Bytes(vec![0, 255, 1]);
        let checked = schema.check(&bytes_value);
        expect_new(
            checked.is_ok(),
            format!("{label} buffer schema must accept native Bytes: {checked:?}"),
        )?;
        let parsed = schema
            .parse(bytes_value)
            .map_err(|e| format!("buffer parse rejected Bytes: {e:?}"))?;
        expect_new(
            matches!(parsed, zerx4::ZerxValue::Bytes(ref b) if b == &vec![0, 255, 1]),
            "buffer parse changed Bytes payload",
        )?;
        expect_new(
            schema
                .check(&zerx4::ZerxValue::String("not bytes".into()))
                .is_err(),
            "buffer schema must reject a string",
        )?;
    }
    for (label, schema) in [
        ("imported", &imported_buffer),
        ("reimported", &reimported_buffer),
    ] {
        let mut root_map = zerx4::Map::new();
        root_map.insert("b", zerx4::ZerxValue::Bytes(vec![0, 255, 1]));
        let root_value = zerx4::ZerxValue::Object(root_map);
        expect_new(
            schema.check(&root_value).is_ok() && schema.parse(root_value).is_ok(),
            format!("{label} buffer object must accept native Bytes"),
        )?;
    }

    // JSON export refuses bytes payloads in defaults and examples as well as
    // literals; native export retains them losslessly.
    let literal_bytes: zerx4::Schema = zerx4::literal(zerx4::ZerxValue::Bytes(vec![1, 2])).into();
    let literal_bytes = literal_bytes
        .compile()
        .map_err(|e| format!("literal bytes compile failed: {e:?}"))?;
    let err = literal_bytes
        .to_json_schema()
        .expect_err("literal bytes JSON export must refuse");
    expect_new(
        new_error_code(&err) == "export_unsupported",
        format!("literal bytes export error code mismatch: {err:?}"),
    )?;
    let native_literal = literal_bytes
        .to_value_schema()
        .map_err(|e| format!("literal bytes native export failed: {e:?}"))?;
    expect_new(
        matches!(
            native_literal.pointer("/const"),
            Ok(zerx4::ZerxValue::Bytes(b)) if b == &vec![1u8, 2]
        ),
        "native literal bytes export lost payload",
    )?;
    let default_bytes: zerx4::Schema = zerx4::string()
        .default(zerx4::ZerxValue::Bytes(vec![1, 2]))
        .into();
    let default_bytes = default_bytes
        .compile()
        .map_err(|e| format!("default bytes compile failed: {e:?}"))?;
    let err = default_bytes
        .to_json_schema()
        .expect_err("default bytes JSON export must refuse");
    expect_new(
        new_error_code(&err) == "export_unsupported",
        format!("default bytes export error code mismatch: {err:?}"),
    )?;
    let example_bytes: zerx4::Schema = zerx4::string()
        .example(zerx4::ZerxValue::Bytes(vec![1, 2]))
        .into();
    let example_bytes = example_bytes
        .compile()
        .map_err(|e| format!("example bytes compile failed: {e:?}"))?;
    let err = example_bytes
        .to_json_schema()
        .expect_err("example bytes JSON export must refuse");
    expect_new(
        new_error_code(&err) == "export_unsupported",
        format!("example bytes export error code mismatch: {err:?}"),
    )?;
    // JSON serialization of ZerxValue::Bytes degrades to an array by design;
    // validation above used the native Bytes variant, never that JSON array.
    let json_bytes = serde_json::to_value(zerx4::ZerxValue::Bytes(vec![1, 2]))
        .map_err(|e| format!("bytes JSON serialization failed: {e}"))?;
    expect_new(
        json_bytes == json!([1, 2]),
        "bytes JSON compatibility form changed",
    )?;

    // Explicit diagnostic checks for old wording and repeated unique index.
    let enum_schema = zerx4::from_json_schema(&json!({"type":"string","enum":["a","b"]}))
        .map_err(|e| format!("enum import failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("enum compile failed: {e:?}"))?;
    let err = enum_schema
        .check(&zerx4::ZerxValue::String("c".into()))
        .expect_err("enum invalid must fail");
    let doc = err.to_json();
    expect_new(
        doc["code"] == json!("invalid_enum_value")
            && doc["message"] == json!("value is not an allowed enum value")
            && doc["path"] == json!([])
            && doc["expected"].is_string()
            && doc["received"].is_string(),
        format!("enum diagnostic fields mismatch: {doc}"),
    )?;

    let unique_schema = zerx4::from_json_schema(&json!({"type":"array","uniqueItems":true}))
        .map_err(|e| format!("unique import failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("unique compile failed: {e:?}"))?;
    let repeat = zerx4::ZerxValue::Array(vec![
        zerx4::ZerxValue::I64(1),
        zerx4::ZerxValue::I64(2),
        zerx4::ZerxValue::F64(2.0),
    ]);
    let err = unique_schema
        .check(&repeat)
        .expect_err("unique repeated element must fail");
    expect_new(
        err.to_json()["code"] == json!("array_not_unique") && err.to_json()["path"] == json!(["2"]),
        format!(
            "unique repeated element diagnostics mismatch: {:?}",
            err.to_json()
        ),
    )?;
    let large_distinct = zerx4::ZerxValue::Array(vec![
        zerx4::ZerxValue::I64(9_007_199_254_740_993),
        zerx4::ZerxValue::I64(9_007_199_254_740_994),
    ]);
    expect_new(
        unique_schema.check(&large_distinct).is_ok(),
        "adjacent integers above 2^53 must remain distinct",
    )?;
    let large_repeat = zerx4::ZerxValue::Array(vec![
        zerx4::ZerxValue::I64(9_007_199_254_740_993),
        zerx4::ZerxValue::I64(9_007_199_254_740_993),
    ]);
    let err = unique_schema
        .check(&large_repeat)
        .expect_err("repeated large integer must fail");
    expect_new(
        err.to_json()["path"] == json!(["1"]),
        format!("repeated large integer path mismatch: {:?}", err.to_json()),
    )?;

    // Retained 4: required plus default is explicit and required on absence.
    let required_default_doc = json!({
        "type":"object",
        "properties":{"x":{"type":"integer","default":1}},
        "required":["x"],
        "additionalProperties":false
    });
    expect_new(
        zerx3::from_json_schema(&required_default_doc).is_err(),
        "old oracle must refuse required+default import",
    )?;
    let required_default = zerx4::from_json_schema(&required_default_doc)
        .map_err(|e| format!("required+default import failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("required+default compile failed: {e:?}"))?;
    let empty = zerx4::ZerxValue::Object(zerx4::Map::new());
    let err = required_default
        .check(&empty)
        .expect_err("required+default absence must fail check");
    expect_new(
        err.to_json()["code"] == json!("required") && err.to_json()["path"] == json!(["x"]),
        format!(
            "required+default check diagnostic mismatch: {:?}",
            err.to_json()
        ),
    )?;
    let err = required_default
        .parse(empty.clone())
        .expect_err("required+default absence must fail parse");
    expect_new(
        err.to_json()["code"] == json!("required"),
        format!(
            "required+default parse diagnostic mismatch: {:?}",
            err.to_json()
        ),
    )?;
    let mut present_map = zerx4::Map::new();
    present_map.insert("x", zerx4::ZerxValue::I64(2));
    let present = zerx4::ZerxValue::Object(present_map);
    expect_new(
        required_default.check(&present).is_ok() && required_default.parse(present).is_ok(),
        "required+default present value must pass",
    )?;
    let export = required_default
        .to_json_schema()
        .map_err(|e| format!("required+default export failed: {e:?}"))?;
    expect_new(
        export["required"] == json!(["x"]) && export["properties"]["x"]["default"] == json!(1),
        format!("required+default export mismatch: {export}"),
    )?;

    // Builder default without optional is omittable: check leaves the borrowed
    // input untouched; parse inserts and validates the default.
    let builder_default: zerx4::Schema = zerx4::object([
        ("x", zerx4::number().int().default(1i64).into()),
        ("y", zerx4::string().optional().into()),
    ])
    .into();
    let builder_default = builder_default
        .compile()
        .map_err(|e| format!("builder default compile failed: {e:?}"))?;
    let empty = zerx4::ZerxValue::Object(zerx4::Map::new());
    expect_new(
        builder_default.check(&empty).is_ok(),
        "builder default absence must pass check",
    )?;
    expect_new(
        empty.as_object().map(|m| m.is_empty()).unwrap_or(false),
        "check must not mutate borrowed input",
    )?;
    let parsed = builder_default
        .parse(empty)
        .map_err(|e| format!("builder default parse failed: {e:?}"))?;
    expect_new(
        matches!(
            parsed.as_object().and_then(|m| m.get("x")),
            Some(zerx4::ZerxValue::I64(1))
        ),
        "parse must insert builder default",
    )?;
    let export = builder_default
        .to_json_schema()
        .map_err(|e| format!("builder default export failed: {e:?}"))?;
    expect_new(
        export.get("required").is_none(),
        format!("defaulted builder field must not be required on export: {export}"),
    )?;

    // Invalid defaults survive import, compile and check; insertion fails with
    // the old field error and path.
    let invalid_default_doc = json!({
        "type":"object",
        "properties":{"x":{"type":"integer","default":"bad"}},
        "additionalProperties":false
    });
    let invalid_default = zerx4::from_json_schema(&invalid_default_doc)
        .map_err(|e| format!("invalid default import failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("invalid default compile failed: {e:?}"))?;
    let empty = zerx4::ZerxValue::Object(zerx4::Map::new());
    expect_new(
        invalid_default.check(&empty).is_ok(),
        "invalid default absence must pass check",
    )?;
    let err = invalid_default
        .parse(empty)
        .expect_err("invalid inserted default must fail parse");
    expect_new(
        err.to_json()["path"] == json!(["x"]) && err.to_json()["code"] == json!("type_mismatch"),
        format!(
            "invalid default insertion diagnostic mismatch: {:?}",
            err.to_json()
        ),
    )?;

    // Retained 4: properties beside schema-valued extras, with absent extras
    // still closed by default.
    let extras_doc = json!({
        "type":"object",
        "properties":{"a":{"type":"integer"}},
        "required":["a"],
        "additionalProperties":{"type":"string"}
    });
    expect_new(
        zerx3::from_json_schema(&extras_doc).is_err(),
        "old oracle must refuse schema-valued extras import",
    )?;
    let extras = zerx4::from_json_schema(&extras_doc)
        .map_err(|e| format!("properties+extras import failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("properties+extras compile failed: {e:?}"))?;
    let mut good = zerx4::Map::new();
    good.insert("a", zerx4::ZerxValue::I64(1));
    good.insert("extra", zerx4::ZerxValue::String("ok".into()));
    let good = zerx4::ZerxValue::Object(good);
    expect_new(
        extras.check(&good).is_ok(),
        "properties+schema extras must validate typed extra",
    )?;
    let mut bad = zerx4::Map::new();
    bad.insert("a", zerx4::ZerxValue::I64(1));
    bad.insert("extra", zerx4::ZerxValue::I64(1));
    let bad = zerx4::ZerxValue::Object(bad);
    let err = extras
        .check(&bad)
        .expect_err("properties+schema extras must reject wrong extra type");
    expect_new(
        err.to_json()["path"] == json!(["extra"]),
        format!("extra type error path mismatch: {:?}", err.to_json()),
    )?;
    let export = extras
        .to_json_schema()
        .map_err(|e| format!("properties+extras export failed: {e:?}"))?;
    expect_new(
        export["additionalProperties"] == json!({"type":"string"}),
        format!("properties+schema extras export mismatch: {export}"),
    )?;
    let closed_doc =
        json!({"type":"object","properties":{"a":{"type":"integer"}},"required":["a"]});
    let closed = zerx4::from_json_schema(&closed_doc)
        .map_err(|e| format!("closed object import failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("closed object compile failed: {e:?}"))?;
    expect_new(
        closed
            .to_json_schema()
            .ok()
            .and_then(|v| v.get("additionalProperties").cloned())
            == Some(json!(false)),
        "absent additionalProperties must remain explicitly closed",
    )?;
    let mut unknown = zerx4::Map::new();
    unknown.insert("a", zerx4::ZerxValue::I64(1));
    unknown.insert("z", zerx4::ZerxValue::I64(2));
    expect_new(
        closed.check(&zerx4::ZerxValue::Object(unknown)).is_err(),
        "absent additionalProperties must reject extras",
    )?;

    // Retained 4: exact large bounds on number nodes old refused.
    let large_bound_doc: Value =
        serde_json::from_str(r#"{"type":"number","minimum":9007199254740993}"#)
            .map_err(|e| format!("parse large bound doc: {e}"))?;
    expect_new(
        zerx3::from_json_schema(&large_bound_doc).is_err(),
        "old oracle must refuse large number bound",
    )?;
    let large_bound = zerx4::from_json_schema(&large_bound_doc)
        .map_err(|e| format!("large bound import failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("large bound compile failed: {e:?}"))?;
    expect_new(
        large_bound
            .check(&zerx4::ZerxValue::U64(9_007_199_254_740_993))
            .is_ok(),
        "exact large bound must accept equal integer",
    )?;
    expect_new(
        large_bound
            .check(&zerx4::ZerxValue::U64(9_007_199_254_740_992))
            .is_err(),
        "exact large bound must reject one less",
    )?;
    let native = large_bound
        .to_value_schema()
        .map_err(|e| format!("large bound native export failed: {e:?}"))?;
    expect_new(
        matches!(
            native.pointer("/minimum"),
            Ok(zerx4::ZerxValue::I128(n)) if *n == 9_007_199_254_740_993
        ),
        format!("large bound native export lost exact value: {native:?}"),
    )?;
    let json_export = large_bound
        .to_json_schema()
        .map_err(|e| format!("large bound JSON export failed: {e:?}"))?;
    expect_new(
        json_export["minimum"] == json!(9_007_199_254_740_993u64),
        format!("large bound JSON export changed value: {json_export}"),
    )?;
    let u64_doc = json!({"type":"number","minimum":u64::MAX});
    let u64_bound = zerx4::from_json_schema(&u64_doc)
        .map_err(|e| format!("u64 bound import failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("u64 bound compile failed: {e:?}"))?;
    expect_new(
        u64_bound
            .check(&zerx4::ZerxValue::U128(u128::from(u64::MAX)))
            .is_ok()
            && u64_bound
                .check(&zerx4::ZerxValue::U128(u128::from(u64::MAX) - 1))
                .is_err(),
        "u64 exact bound check mismatch",
    )?;
    let wide: zerx4::Schema = zerx4::number()
        .int()
        .min_bound(i128::MIN)
        .max_bound(u128::MAX)
        .into();
    let wide = wide
        .compile()
        .map_err(|e| format!("wide bound compile failed: {e:?}"))?;
    let wide_native = wide
        .to_value_schema()
        .map_err(|e| format!("wide bound native export failed: {e:?}"))?;
    expect_new(
        matches!(wide_native.pointer("/minimum"), Ok(zerx4::ZerxValue::I128(n)) if *n == i128::MIN)
            && matches!(wide_native.pointer("/maximum"), Ok(zerx4::ZerxValue::U128(n)) if *n == u128::MAX),
        "wide lossless bounds changed",
    )?;
    match wide.to_json_schema() {
        Ok(doc) => {
            let text = serde_json::to_string(&doc).map_err(|e| e.to_string())?;
            expect_new(
                text.contains("-170141183460469231731687303715884105728")
                    && text.contains("340282366920938463463374607431768211455"),
                format!("wide JSON export lost exact digits: {text}"),
            )?;
        }
        Err(error) => {
            expect_new(
                new_error_code(&error) == "export_unsupported"
                    && error.to_json()["path"] == json!(["minimum"]),
                format!("wide JSON export unexpected error: {error:?}"),
            )?;
        }
    }

    // Retained 4: open and typed prefix tails, with absent items open, while
    // explicit items:false retains old tuple exact length/errors.
    let open_tail_doc = json!({"type":"array","prefixItems":[{"type":"string"}]});
    let open_tail = zerx4::from_json_schema(&open_tail_doc)
        .map_err(|e| format!("open prefix tail import failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("open prefix tail compile failed: {e:?}"))?;
    let mixed = zerx4::ZerxValue::Array(vec![
        zerx4::ZerxValue::String("a".into()),
        zerx4::ZerxValue::I64(1),
    ]);
    expect_new(
        open_tail.check(&mixed).is_ok() && open_tail.parse(mixed).is_ok(),
        "absent items after prefixItems must be open",
    )?;
    let export = open_tail
        .to_json_schema()
        .map_err(|e| format!("open prefix tail export failed: {e:?}"))?;
    expect_new(
        export["items"] == json!({}),
        format!("open prefix tail must export items:{{}}: {export}"),
    )?;
    let reimported = zerx4::from_json_schema(&export)
        .map_err(|e| format!("open prefix tail reimport failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("open prefix tail recompile failed: {e:?}"))?;
    expect_new(
        reimported.to_value_schema().ok() == open_tail.to_value_schema().ok(),
        "open prefix tail export fixpoint changed",
    )?;

    let typed_tail_doc = json!({
        "type":"array","prefixItems":[{"type":"string"}],
        "items":{"type":"integer"}
    });
    let typed_tail = zerx4::from_json_schema(&typed_tail_doc)
        .map_err(|e| format!("typed prefix tail import failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("typed prefix tail compile failed: {e:?}"))?;
    let typed_ok = zerx4::ZerxValue::Array(vec![
        zerx4::ZerxValue::String("a".into()),
        zerx4::ZerxValue::I64(1),
    ]);
    expect_new(
        typed_tail.check(&typed_ok).is_ok(),
        "typed prefix tail must accept valid tail",
    )?;
    let typed_bad = zerx4::ZerxValue::Array(vec![
        zerx4::ZerxValue::String("a".into()),
        zerx4::ZerxValue::String("bad".into()),
    ]);
    let err = typed_tail
        .check(&typed_bad)
        .expect_err("typed prefix tail must reject wrong tail type");
    expect_new(
        err.to_json()["path"] == json!(["1"]),
        format!("typed prefix tail error path mismatch: {:?}", err.to_json()),
    )?;
    let export = typed_tail
        .to_json_schema()
        .map_err(|e| format!("typed prefix tail export failed: {e:?}"))?;
    expect_new(
        export["items"] == json!({"type":"integer"}),
        format!("typed prefix tail export mismatch: {export}"),
    )?;
    let empty_prefix_doc = json!({"type":"array","prefixItems":[]});
    let empty_prefix = zerx4::from_json_schema(&empty_prefix_doc)
        .map_err(|e| format!("empty prefix import failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("empty prefix compile failed: {e:?}"))?;
    expect_new(
        empty_prefix
            .check(&zerx4::ZerxValue::Array(vec![zerx4::ZerxValue::I64(1)]))
            .is_ok(),
        "empty prefix with absent items must be open",
    )?;
    let tuple_doc = json!({
        "type":"array","prefixItems":[{"type":"string"},{"type":"integer"}],
        "items":false
    });
    let tuple = zerx4::from_json_schema(&tuple_doc)
        .map_err(|e| format!("tuple import failed: {e:?}"))?
        .compile()
        .map_err(|e| format!("tuple compile failed: {e:?}"))?;
    let short = zerx4::ZerxValue::Array(vec![zerx4::ZerxValue::String("a".into())]);
    let err = tuple
        .check(&short)
        .expect_err("explicit items:false must retain exact old tuple length");
    expect_new(
        err.to_json()["code"] == json!("tuple_length_mismatch"),
        format!("tuple length error code mismatch: {:?}", err.to_json()),
    )?;

    // Retained 4: borrowed check, strip rejection, refinement original vs
    // transformed input, and check/parse agreement without transforms.
    let strip_schema: zerx4::Schema = zerx4::object([("a", zerx4::string().into())])
        .strip()
        .into();
    let strip_schema = strip_schema
        .compile()
        .map_err(|e| format!("strip compile failed: {e:?}"))?;
    let mut strip_map = zerx4::Map::new();
    strip_map.insert("a", zerx4::ZerxValue::String("x".into()));
    strip_map.insert("extra", zerx4::ZerxValue::I64(1));
    let strip_input = zerx4::ZerxValue::Object(strip_map);
    let err = strip_schema
        .check(&strip_input)
        .expect_err("check must reject extras under strip");
    expect_new(
        err.to_json()["path"] == json!(["extra"]),
        format!("strip check error path mismatch: {:?}", err.to_json()),
    )?;
    expect_new(
        strip_input
            .as_object()
            .map(|m| m.get("extra").is_some() && m.get("a").is_some())
            .unwrap_or(false),
        "check must not strip borrowed input",
    )?;
    let parsed = strip_schema
        .parse(strip_input)
        .map_err(|e| format!("strip parse failed: {e:?}"))?;
    expect_new(
        parsed
            .as_object()
            .map(|m| m.get("extra").is_none() && m.get("a").is_some())
            .unwrap_or(false),
        "parse must strip extras",
    )?;

    let refine_schema: zerx4::Schema =
        zerx4::object([("x", zerx4::number().int().default(1i64).into())])
            .refine(
                |v| v.as_object().map(|m| m.get("x").is_none()).unwrap_or(false),
                "refine sees original input in check and filled input in parse",
            )
            .into();
    let refine_schema = refine_schema
        .compile()
        .map_err(|e| format!("refine compile failed: {e:?}"))?;
    let empty = zerx4::ZerxValue::Object(zerx4::Map::new());
    let parsed = refine_schema.parse(empty);
    let empty = zerx4::ZerxValue::Object(zerx4::Map::new());
    expect_new(
        refine_schema.check(&empty).is_ok(),
        "check refinement must see original input without inserted default",
    )?;
    expect_new(
        parsed.is_err(),
        "parse refinement must see transformed input with inserted default",
    )?;
    expect_new(
        empty.as_object().map(|m| m.is_empty()).unwrap_or(false),
        "check refinement must not mutate input",
    )?;

    // Strip + refinement: check rejects extras before refinement; parse strips
    // and then refinement sees the transformed object.
    let strip_refine: zerx4::Schema = zerx4::object([("a", zerx4::string().into())])
        .strip()
        .refine(
            |v| {
                v.as_object()
                    .map(|m| m.get("extra").is_none())
                    .unwrap_or(false)
            },
            "strip refine sees transformed object",
        )
        .into();
    let strip_refine = strip_refine
        .compile()
        .map_err(|e| format!("strip refine compile failed: {e:?}"))?;
    let mut input_map = zerx4::Map::new();
    input_map.insert("a", zerx4::ZerxValue::String("x".into()));
    input_map.insert("extra", zerx4::ZerxValue::I64(1));
    let input = zerx4::ZerxValue::Object(input_map);
    expect_new(
        strip_refine.check(&input).is_err(),
        "check must reject extras under strip+refine",
    )?;
    expect_new(
        strip_refine.parse(input).is_ok(),
        "parse must strip before refinement",
    )?;

    // check/parse agreement without transforms, including failures.
    let agreement_cases: Vec<(Value, Vec<zerx4::ZerxValue>)> = vec![
        (
            json!({"type":"object","properties":{"a":{"type":"string"}},"required":["a"],"additionalProperties":false}),
            vec![
                zerx4::ZerxValue::Object({
                    let mut m = zerx4::Map::new();
                    m.insert("a", zerx4::ZerxValue::String("x".into()));
                    m
                }),
                zerx4::ZerxValue::Object(zerx4::Map::new()),
                zerx4::ZerxValue::I64(1),
            ],
        ),
        (
            json!({"type":"array","items":{"type":"integer"},"minItems":1,"uniqueItems":true}),
            vec![
                zerx4::ZerxValue::Array(vec![zerx4::ZerxValue::I64(1)]),
                zerx4::ZerxValue::Array(vec![zerx4::ZerxValue::I64(1), zerx4::ZerxValue::I64(1)]),
                zerx4::ZerxValue::Array(vec![]),
                zerx4::ZerxValue::Array(vec![zerx4::ZerxValue::String("bad".into())]),
            ],
        ),
        (
            buffer_field,
            vec![
                zerx4::ZerxValue::Object({
                    let mut m = zerx4::Map::new();
                    m.insert("b", zerx4::ZerxValue::Bytes(vec![1, 2]));
                    m
                }),
                zerx4::ZerxValue::Object({
                    let mut m = zerx4::Map::new();
                    m.insert("b", zerx4::ZerxValue::String("bad".into()));
                    m
                }),
            ],
        ),
    ];
    for (doc, values) in agreement_cases {
        let schema = zerx4::from_json_schema(&doc)
            .map_err(|e| format!("agreement import failed: {e:?}"))?
            .compile()
            .map_err(|e| format!("agreement compile failed: {e:?}"))?;
        for value in values {
            let checked = schema.check(&value);
            let parsed = schema.parse(value);
            match (checked, parsed) {
                (Ok(()), Ok(_)) => {}
                (Err(check_err), Err(parse_err)) => {
                    expect_new(
                        check_err.to_json() == parse_err.to_json(),
                        format!(
                            "check/parse error mismatch: check={:?} parse={:?}",
                            check_err.to_json(),
                            parse_err.to_json()
                        ),
                    )?;
                }
                (check, parse) => {
                    return Err(format!(
                        "check/parse verdict mismatch without transforms: check={check:?} parse={parse:?}"
                    ));
                }
            }
        }
    }

    // New-side boundary pin independent of the differential allowance:
    // recursive object references count only input containers. 100 nested
    // objects pass check and parse; 101 refuse both with the observed path.
    let recursive_body: zerx4::Schema = zerx4::object([
        ("next", zerx4::reference("node").optional()),
        ("value", zerx4::number().int().optional().into()),
    ])
    .into();
    let recursive = recursive_body
        .clone()
        .with_definitions([("node", recursive_body)])
        .compile()
        .map_err(|e| format!("recursive depth schema compile failed: {e:?}"))?;
    fn nested_new_objects(depth: usize) -> zerx4::ZerxValue {
        let mut value = {
            let mut map = zerx4::Map::new();
            map.insert("value", zerx4::ZerxValue::I64(1));
            zerx4::ZerxValue::Object(map)
        };
        for _ in 1..depth {
            let mut map = zerx4::Map::new();
            map.insert("next", value);
            value = zerx4::ZerxValue::Object(map);
        }
        value
    }
    let depth_100 = nested_new_objects(100);
    expect_new(
        recursive.check(&depth_100).is_ok(),
        "recursive 100-container value must pass check",
    )?;
    let parsed_100 = recursive
        .parse(depth_100)
        .map_err(|e| format!("recursive 100-container value parse failed: {e:?}"))?;
    expect_new(
        parsed_100.as_object().is_some(),
        "recursive 100-container parsed value must remain an object",
    )?;
    let depth_101 = nested_new_objects(101);
    let check_err = recursive
        .check(&depth_101)
        .expect_err("recursive 101-container value must fail check");
    expect_new(
        new_error_code(&check_err) == "parse_depth_exceeded",
        format!(
            "recursive 101 check error mismatch: {:?}",
            check_err.to_json()
        ),
    )?;
    let parse_err = recursive
        .parse(depth_101)
        .expect_err("recursive 101-container value must fail parse");
    expect_new(
        new_error_code(&parse_err) == "parse_depth_exceeded"
            && parse_err.to_json() == check_err.to_json(),
        format!(
            "recursive 101 parse error mismatch: check={:?} parse={:?}",
            check_err.to_json(),
            parse_err.to_json()
        ),
    )?;
    let expected_depth_path = json!(vec!["next"; 100]);
    expect_new(
        check_err.to_json()["path"] == expected_depth_path,
        format!(
            "recursive 101 depth path mismatch: expected {expected_depth_path}, got {:?}",
            check_err.to_json()
        ),
    )?;

    Ok(())
}
