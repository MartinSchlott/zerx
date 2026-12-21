use serde_json::{json, Number, Value};
use zerx_json_schema_arbitrary_precision_tests::{from_json_schema, ErrorCode, Map, ZerxValue};

#[test]
fn import_embedded_arbitrary_precision_is_enabled_and_overflow_is_refused() {
    assert!(Number::from_u128(u128::MAX).is_some());
    let document: Value = serde_json::from_str(r#"{"default":1e400}"#).unwrap();
    let error = from_json_schema(&document).unwrap_err();
    assert_eq!(error.code, ErrorCode::SERIALIZATION_FAILED);
    assert_eq!(
        ZerxValue::from_serialize(&json!(1)).unwrap(),
        ZerxValue::U64(1)
    );
    assert_eq!(
        ZerxValue::from_serialize(&json!(-1)).unwrap(),
        ZerxValue::I64(-1)
    );
    let ZerxValue::F64(float) = ZerxValue::from_serialize(&json!(1.5)).unwrap() else {
        panic!("expected float");
    };
    assert_eq!(float.to_bits(), 1.5_f64.to_bits());
}

fn import_default(lexeme: &str) -> Result<(), ErrorCode> {
    let mut document = serde_json::Map::new();
    document.insert(
        "default".into(),
        Value::Number(Number::from_string_unchecked(lexeme.into())),
    );
    from_json_schema(&Value::Object(document))
        .map(|_| ())
        .map_err(|e| e.code)
}

fn defaulted_number_value(lexeme: &str) -> ZerxValue {
    let mut field = serde_json::Map::new();
    field.insert(
        "default".into(),
        Value::Number(Number::from_string_unchecked(lexeme.into())),
    );
    let mut properties = serde_json::Map::new();
    properties.insert("n".into(), Value::Object(field));
    let mut document = serde_json::Map::new();
    document.insert("type".into(), "object".into());
    document.insert("properties".into(), Value::Object(properties));
    let schema = from_json_schema(&Value::Object(document))
        .unwrap()
        .compile()
        .unwrap();
    let ZerxValue::Object(result) = schema.validate(&ZerxValue::Object(Map::new())).unwrap() else {
        panic!("expected object");
    };
    result.get("n").cloned().expect("defaulted field")
}

#[test]
fn import_embedded_unchecked_float_lexemes_are_refused() {
    for lexeme in [
        ".5", "1.", "+1.0", "NaN", "inf", "Infinity", "1e400", "-1e400",
    ] {
        assert_eq!(
            import_default(lexeme),
            Err(ErrorCode::SERIALIZATION_FAILED),
            "importer lexeme {lexeme:?}"
        );
    }
    let error =
        ZerxValue::from_serialize(&Value::Number(Number::from_string_unchecked("NaN".into())))
            .unwrap_err();
    assert_eq!(error.code, ErrorCode::SERIALIZATION_FAILED);
    assert!(error.message.contains("reserved number protocol"));
}

#[test]
fn import_embedded_unchecked_integer_path_leniency_is_preserved() {
    assert_eq!(defaulted_number_value("+1"), ZerxValue::U64(1));
    assert_eq!(defaulted_number_value("007"), ZerxValue::U64(7));
    assert_eq!(defaulted_number_value("-007"), ZerxValue::I64(-7));
}

#[test]
fn import_embedded_retained_negative_zero_preserves_sign() {
    let mut field = serde_json::Map::new();
    // This feature-specific constructor retains the lexeme that parsing a Value
    // currently loses for -0. It is confined to this dependency feature test.
    field.insert(
        "default".into(),
        Value::Number(Number::from_string_unchecked("-0".into())),
    );
    let mut properties = serde_json::Map::new();
    properties.insert("n".into(), Value::Object(field));
    let mut document = serde_json::Map::new();
    document.insert("type".into(), "object".into());
    document.insert("properties".into(), Value::Object(properties));
    let schema = from_json_schema(&Value::Object(document))
        .unwrap()
        .compile()
        .unwrap();
    let ZerxValue::Object(result) = schema
        .validate(&ZerxValue::Object(
            zerx_json_schema_arbitrary_precision_tests::Map::new(),
        ))
        .unwrap()
    else {
        panic!("expected object");
    };
    let Some(ZerxValue::F64(zero)) = result.get("n") else {
        panic!("expected floating zero");
    };
    assert_eq!(zero.to_bits(), (-0.0_f64).to_bits());
}

#[test]
fn import_embedded_parsed_bare_negative_zero_upstream_limitation() {
    let document: Value = serde_json::from_str(r#"{"default":-0}"#).unwrap();
    assert_eq!(document["default"].as_number().unwrap().to_string(), "0");
    let mut properties = serde_json::Map::new();
    properties.insert("n".into(), document);
    let mut root = serde_json::Map::new();
    root.insert("type".into(), "object".into());
    root.insert("properties".into(), Value::Object(properties));
    let schema = from_json_schema(&Value::Object(root))
        .unwrap()
        .compile()
        .unwrap();
    let ZerxValue::Object(result) = schema
        .validate(&ZerxValue::Object(
            zerx_json_schema_arbitrary_precision_tests::Map::new(),
        ))
        .unwrap()
    else {
        panic!("expected object");
    };
    assert!(matches!(result.get("n"), Some(ZerxValue::U64(0))));
}

#[test]
fn fixture_feature_graph_enables_arbitrary_precision() {
    // The isolated fixture graph must enable arbitrary_precision even when the
    // root package's default graph does not. The shared src test asserts both
    // halves by package name; this asserts the fixture-side capability directly.
    assert!(Number::from_i128(i128::MIN).is_some());
    assert!(Number::from_u128(u128::MAX).is_some());
}

#[test]
fn fixture_import_embedded_hard_float_text_matches_std_and_payload() {
    let lexemes = [
        "2.291712365432881e-9",
        "-2.291712365432881e-9",
        "1.2345678901234567",
        "1.2345678901234568",
        "5e-324",
        "2.2250738585072014e-308",
        "1.7976931348623157e308",
    ];
    let payload_schema = from_json_schema(&json!({"type": "number"}))
        .unwrap()
        .compile()
        .unwrap();
    for lexeme in lexemes {
        let expected = lexeme.parse::<f64>().unwrap();
        for keyword in ["default", "const", "enum"] {
            let text = if keyword == "enum" {
                format!("{{\"enum\":[{lexeme}]}}")
            } else {
                format!("{{\"{keyword}\":{lexeme}}}")
            };
            let document: Value = serde_json::from_str(&text).unwrap();
            let compiled = from_json_schema(&document).unwrap().compile().unwrap();
            match keyword {
                "default" => {
                    let native = compiled.to_value_schema().unwrap();
                    let ZerxValue::Object(map) = native else {
                        panic!("expected object export");
                    };
                    let ZerxValue::F64(float) = map.get("default").unwrap() else {
                        panic!("expected float default");
                    };
                    assert_eq!(float.to_bits(), expected.to_bits(), "{lexeme}");
                }
                "const" => {
                    let native = compiled.to_value_schema().unwrap();
                    let ZerxValue::Object(map) = native else {
                        panic!("expected object export");
                    };
                    let ZerxValue::F64(float) = map.get("const").unwrap() else {
                        panic!("expected float const");
                    };
                    assert_eq!(float.to_bits(), expected.to_bits(), "{lexeme}");
                    assert!(compiled.check(&ZerxValue::F64(expected)).is_ok());
                }
                "enum" => {
                    assert!(compiled.check(&ZerxValue::F64(expected)).is_ok());
                }
                _ => unreachable!(),
            }
        }
        let parsed: Value = serde_json::from_str(lexeme).unwrap();
        let payload = payload_schema.validate(&parsed).unwrap();
        let ZerxValue::F64(float) = payload else {
            panic!("expected float payload");
        };
        assert_eq!(float.to_bits(), expected.to_bits(), "{lexeme}");
    }
}
