use serde_json::{json, Number, Value};
use zerx_json_schema_arbitrary_precision_tests::{from_json_schema, ErrorCode, ZerxValue};

#[test]
fn import_embedded_arbitrary_precision_is_enabled_and_overflow_is_refused() {
    assert!(Number::from_u128(u128::MAX).is_some());
    let document: Value = serde_json::from_str(r#"{"default":1e400}"#).unwrap();
    let error = from_json_schema(&document).unwrap_err();
    assert_eq!(error.code, ErrorCode::SERIALIZATION_FAILED);
    // Payload serialization is deliberately outside this importer fix.
    assert!(matches!(
        ZerxValue::from_serialize(&json!(1)).unwrap(),
        ZerxValue::Object(_)
    ));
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
    let schema = from_json_schema(&Value::Object(document)).unwrap();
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
    let schema = from_json_schema(&Value::Object(root)).unwrap();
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
