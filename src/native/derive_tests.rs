#![allow(clippy::result_large_err)]

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{
    consistency_check, from_value_schema, schema_for, Bytes, ConsistencyStage, Describe,
    DescribeContext, ErrorCode, FromZerx, IntoZerx, Map, ToZerx, Zerx, ZerxError, ZerxValue,
};

fn compiled<T: Describe>() -> crate::CompiledSchema {
    let schema = schema_for::<T>().expect("describe");
    from_value_schema(&schema)
        .and_then(|builder| builder.compile())
        .unwrap_or_else(|error| panic!("schema failed: {error:?}"))
}

fn defs_of<T: Describe>() -> (String, Map) {
    let schema = schema_for::<T>().expect("describe");
    let root = schema.as_object().expect("root object").clone();
    let reference = root
        .get("$ref")
        .and_then(ZerxValue::as_str)
        .expect("root $ref")
        .to_owned();
    let mut defs = root
        .get("$defs")
        .and_then(ZerxValue::as_object)
        .cloned()
        .unwrap_or_default();
    // The caller inspects definitions; ensure sorting is deterministic.
    let keys: Vec<&str> = defs.keys().collect();
    let mut sorted = keys.clone();
    sorted.sort_unstable();
    assert_eq!(keys, sorted);
    (reference, std::mem::take(&mut defs))
}

// ---------------------------------------------------------------------------
// Struct shapes
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Zerx)]
struct UnitStruct;

#[derive(Debug, PartialEq, Zerx)]
struct Newtype(String);

#[derive(Debug, PartialEq, Zerx)]
struct TupleStruct(i64, String, bool);

#[derive(Debug, PartialEq, Zerx)]
struct NamedStruct {
    first: String,
    second: i64,
    enabled: bool,
}

#[derive(Debug, PartialEq, Zerx)]
#[zerx(name = "RenamedPage", rename_all = "camelCase")]
struct RenameStruct {
    long_field: String,
    #[zerx(rename = "custom")]
    other_field: i64,
}

#[test]
fn struct_shapes_describe_and_roundtrip() {
    assert_eq!(
        schema_for::<UnitStruct>()
            .unwrap()
            .as_object()
            .unwrap()
            .get("$ref")
            .and_then(ZerxValue::as_str),
        Some("#/$defs/UnitStruct")
    );
    let unit_compiled = compiled::<UnitStruct>();
    let unit_native = UnitStruct.into_zerx().unwrap();
    assert_eq!(unit_native, ZerxValue::Null);
    unit_compiled.check(&unit_native).unwrap();
    assert_eq!(UnitStruct::from_zerx(unit_native).unwrap(), UnitStruct);

    let newtype = Newtype("text".into());
    assert_eq!(newtype.to_zerx().unwrap(), ZerxValue::String("text".into()));
    compiled::<Newtype>()
        .check(&ZerxValue::String("x".into()))
        .unwrap();
    assert_eq!(
        Newtype::from_zerx(ZerxValue::String("x".into())).unwrap(),
        Newtype("x".into())
    );
    // Transparent newtype schema: the root reference resolves to a string schema.
    let (_, defs) = defs_of::<Newtype>();
    assert_eq!(
        defs.get("Newtype")
            .unwrap()
            .as_object()
            .unwrap()
            .get("type")
            .and_then(ZerxValue::as_str),
        Some("string")
    );

    let tuple = TupleStruct(7, "seven".into(), true);
    let native = tuple.to_zerx().unwrap();
    assert_eq!(
        native,
        ZerxValue::Array(vec![
            ZerxValue::I64(7),
            ZerxValue::String("seven".into()),
            ZerxValue::Bool(true),
        ])
    );
    compiled::<TupleStruct>().check(&native).unwrap();
    assert_eq!(TupleStruct::from_zerx(native).unwrap(), tuple);
    let tuple_def = defs_of::<TupleStruct>().1.remove("TupleStruct").unwrap();
    assert_eq!(
        tuple_def.as_object().unwrap().get("minItems"),
        Some(&ZerxValue::U64(3))
    );
    assert_eq!(
        tuple_def.as_object().unwrap().get("maxItems"),
        Some(&ZerxValue::U64(3))
    );
    let error = TupleStruct::from_zerx(ZerxValue::Array(vec![ZerxValue::I64(1)])).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);

    let named = NamedStruct {
        first: "a".into(),
        second: 2,
        enabled: false,
    };
    let native = named.to_zerx().unwrap();
    let map = native.as_object().unwrap();
    assert_eq!(map.get("first"), Some(&ZerxValue::String("a".into())));
    assert_eq!(map.get("second"), Some(&ZerxValue::I64(2)));
    assert_eq!(map.get("enabled"), Some(&ZerxValue::Bool(false)));
    compiled::<NamedStruct>().check(&native).unwrap();
    assert_eq!(NamedStruct::from_zerx(native).unwrap(), named);
    let required = defs_of::<NamedStruct>()
        .1
        .get("NamedStruct")
        .unwrap()
        .get("required")
        .unwrap()
        .clone();
    assert_eq!(
        required,
        ZerxValue::Array(vec![
            ZerxValue::String("first".into()),
            ZerxValue::String("second".into()),
            ZerxValue::String("enabled".into()),
        ])
    );
    // Unknown fields and missing required fields carry structured paths.
    let extra = ZerxValue::Object({
        let mut map = Map::new();
        map.insert("first", ZerxValue::String("a".into()));
        map.insert("second", ZerxValue::I64(2));
        map.insert("enabled", ZerxValue::Bool(false));
        map.insert("extra", ZerxValue::Null);
        map
    });
    let error = NamedStruct::from_zerx(extra).unwrap_err();
    assert_eq!(error.code, ErrorCode::UNKNOWN_PROPERTY);
    assert_eq!(error.path, vec!["extra".to_owned()]);
    let missing = ZerxValue::Object({
        let mut map = Map::new();
        map.insert("first", ZerxValue::String("a".into()));
        map.insert("enabled", ZerxValue::Bool(false));
        map
    });
    let error = NamedStruct::from_zerx(missing).unwrap_err();
    assert_eq!(error.code, ErrorCode::REQUIRED);
    assert_eq!(error.path, vec!["second".to_owned()]);
    // Wrong nested field kind carries the field path.
    let wrong = ZerxValue::Object({
        let mut map = Map::new();
        map.insert("first", ZerxValue::String("a".into()));
        map.insert("second", ZerxValue::String("not int".into()));
        map.insert("enabled", ZerxValue::Bool(false));
        map
    });
    let error = NamedStruct::from_zerx(wrong).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    assert_eq!(error.path, vec!["second".to_owned()]);

    let renamed = RenameStruct {
        long_field: "x".into(),
        other_field: 3,
    };
    let native = renamed.to_zerx().unwrap();
    let map = native.as_object().unwrap();
    assert_eq!(map.get("longField"), Some(&ZerxValue::String("x".into())));
    assert_eq!(map.get("custom"), Some(&ZerxValue::I64(3)));
    assert!(map.get("otherField").is_none());
    assert_eq!(RenameStruct::from_zerx(native).unwrap(), renamed);
    assert_eq!(defs_of::<RenameStruct>().0, "#/$defs/RenamedPage");
    let alias = schema_for::<RenamedPageAlias>().unwrap();
    assert_eq!(
        alias
            .as_object()
            .unwrap()
            .get("$ref")
            .and_then(ZerxValue::as_str),
        Some("#/$defs/RenamedPageAlias")
    );
}

// A different type cannot carry the explicit RenamedPage identity; this alias
// just checks explicit-name emission without collision in its own context.
#[derive(Debug, PartialEq, Zerx)]
#[zerx(name = "RenamedPageAlias")]
struct RenamedPageAlias {
    long_field: String,
    other_field: i64,
}

// ---------------------------------------------------------------------------
// Options, aliases, skipped fields and field paths
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Zerx)]
struct Profile {
    name: String,
    nickname: Option<String>,
    alias: AliasOption,
    explicit: std::option::Option<String>,
    #[zerx(skip)]
    cache: Vec<u8>,
}

type AliasOption = Option<Option<String>>;

#[test]
fn option_fields_aliases_context_and_skipped_fields() {
    let profile = Profile {
        name: "N".into(),
        nickname: Some("nick".into()),
        alias: Some(None),
        explicit: None,
        cache: vec![1, 2, 3],
    };
    let described = schema_for::<Profile>().unwrap();
    let defs = described
        .as_object()
        .unwrap()
        .get("$defs")
        .unwrap()
        .as_object()
        .unwrap();
    let profile_def = defs.get("Profile").unwrap().as_object().unwrap();
    let properties = profile_def.get("properties").unwrap().as_object().unwrap();
    assert!(properties.get("cache").is_none());
    assert_eq!(
        properties.get("nickname"),
        Some(&crate::string_schema()),
        "Option field schema is the inner schema, not nullable"
    );
    assert_eq!(properties.get("explicit"), Some(&crate::string_schema()));
    assert_eq!(
        properties.get("alias"),
        Some(&crate::nullable_schema(crate::string_schema()))
    );
    let required = profile_def.get("required").unwrap().as_array().unwrap();
    assert_eq!(required, &vec![ZerxValue::String("name".into())]);
    let compiled = from_value_schema(&described).unwrap().compile().unwrap();
    let native = profile.to_zerx().unwrap();
    let map = native.as_object().unwrap();
    assert!(map.get("cache").is_none());
    assert_eq!(map.get("nickname"), Some(&ZerxValue::String("nick".into())));
    assert_eq!(map.get("alias"), Some(&ZerxValue::Null));
    assert!(map.get("explicit").is_none());
    compiled.check(&native).unwrap();
    let recovered = Profile::from_zerx(native).unwrap();
    assert_eq!(recovered.name, profile.name);
    assert_eq!(recovered.nickname, profile.nickname);
    assert_eq!(recovered.alias, profile.alias);
    assert_eq!(recovered.explicit, profile.explicit);
    // Skipped fields are omitted on output and defaulted on input; input that
    // tries to supply one is an unknown property.
    assert!(recovered.cache.is_empty());
    let mut with_cache = Map::new();
    with_cache.insert("name", ZerxValue::String("N".into()));
    with_cache.insert("cache", ZerxValue::Array(vec![]));
    let error = Profile::from_zerx(ZerxValue::Object(with_cache)).unwrap_err();
    assert_eq!(error.code, ErrorCode::UNKNOWN_PROPERTY);
    assert_eq!(error.path, vec!["cache".to_owned()]);
    // Present null for a non-nullable Option field is rejected; present null
    // for Option<Option<T>> preserves Some(None), absent preserves None.
    let mut null_nick = Map::new();
    null_nick.insert("name", ZerxValue::String("N".into()));
    null_nick.insert("nickname", ZerxValue::Null);
    let error = Profile::from_zerx(ZerxValue::Object(null_nick)).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    assert_eq!(error.path, vec!["nickname".to_owned()]);
    let absent_alias = ZerxValue::Object({
        let mut map = Map::new();
        map.insert("name", ZerxValue::String("N".into()));
        map
    });
    let recovered = Profile::from_zerx(absent_alias.clone()).unwrap();
    assert_eq!(recovered.nickname, None);
    assert_eq!(recovered.alias, None);
    let mut present_null_alias = Map::new();
    present_null_alias.insert("name", ZerxValue::String("N".into()));
    present_null_alias.insert("alias", ZerxValue::Null);
    let recovered = Profile::from_zerx(ZerxValue::Object(present_null_alias)).unwrap();
    assert_eq!(recovered.alias, Some(None));
    // consistency_check is explicitly lossy for skipped data and nested Option.
    let checked = consistency_check(Profile {
        name: "N".into(),
        nickname: None,
        alias: Some(None),
        explicit: None,
        cache: vec![9],
    })
    .unwrap();
    assert_eq!(checked.alias, Some(None));
    assert!(checked.cache.is_empty());
    let checked = consistency_check(Some(None::<String>)).unwrap();
    assert_eq!(checked, None);
}

// ---------------------------------------------------------------------------
// Adapter fields
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Foreign {
    code: i64,
    label: String,
}

fn foreign_schema(ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
    let code = ctx.describe::<i64>()?;
    let label = ctx.describe::<String>()?;
    Ok(crate::object_schema(
        vec![("code".into(), code), ("label".into(), label)],
        vec!["code".into(), "label".into()],
    ))
}

fn wrong_foreign_schema(ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
    ctx.describe::<String>()
}

#[derive(Debug, PartialEq, Zerx)]
struct WithAdapter {
    id: String,
    #[zerx(serde, schema = foreign_schema)]
    foreign: Foreign,
}

#[derive(Debug, Zerx)]
struct MismatchedAdapter {
    #[zerx(serde, schema = wrong_foreign_schema)]
    foreign: Foreign,
}

#[test]
fn adapter_fields_use_serde_bridge_with_explicit_schema_and_paths() {
    let value = WithAdapter {
        id: "a".into(),
        foreign: Foreign {
            code: 5,
            label: "five".into(),
        },
    };
    let native = value.to_zerx().unwrap();
    let map = native.as_object().unwrap();
    assert_eq!(
        map.get("foreign").unwrap().as_object().unwrap().get("code"),
        Some(&ZerxValue::I64(5))
    );
    compiled::<WithAdapter>().check(&native).unwrap();
    let recovered = WithAdapter::from_zerx(native).unwrap();
    assert_eq!(recovered, value);
    assert_eq!(consistency_check(value).unwrap(), recovered);

    // Required adapter missing reports the field path.
    let mut missing = Map::new();
    missing.insert("id", ZerxValue::String("a".into()));
    let error = WithAdapter::from_zerx(ZerxValue::Object(missing)).unwrap_err();
    assert_eq!(error.code, ErrorCode::REQUIRED);
    assert_eq!(error.path, vec!["foreign".to_owned()]);

    // Adapter serde failure is staged/paths correctly.
    let mut bad = Map::new();
    bad.insert("id", ZerxValue::String("a".into()));
    bad.insert(
        "foreign",
        ZerxValue::Object({
            let mut map = Map::new();
            map.insert("code", ZerxValue::String("not int".into()));
            map.insert("label", ZerxValue::String("x".into()));
            map
        }),
    );
    let error = WithAdapter::from_zerx(ZerxValue::Object(bad)).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    assert_eq!(error.path, vec!["foreign".to_owned(), "code".to_owned()]);

    // A caller-provided schema that disagrees with actual serde output is
    // caught by consistency_check at Check, showing schema honesty is on the
    // caller.
    let error = consistency_check(MismatchedAdapter {
        foreign: Foreign {
            code: 1,
            label: "x".into(),
        },
    })
    .unwrap_err();
    assert_eq!(error.stage, ConsistencyStage::Check);
    assert_eq!(error.error.code, ErrorCode::TYPE_MISMATCH);
}

// ---------------------------------------------------------------------------
// Enums
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Zerx)]
#[zerx(rename_all = "snake_case")]
enum UnitEnum {
    FirstAlpha,
    #[zerx(rename = "second")]
    SecondBeta,
    #[zerx(skip)]
    SkippedGamma,
}

#[derive(Debug, PartialEq, Zerx)]
#[zerx(rename_all = "kebab-case")]
enum ExternalEnum {
    Unit,
    Newtype(i64),
    Tuple(i64, bool),
    Named {
        long_field: String,
        optional: Option<i64>,
    },
    #[zerx(skip)]
    SkippedData(i64),
}

#[derive(Debug, PartialEq, Zerx)]
#[zerx(tag = "kind", rename_all = "UPPERCASE")]
enum InternalEnum {
    Unit,
    Named {
        value: i64,
        #[zerx(rename = "renamed_field")]
        original: String,
        optional: Option<bool>,
    },
    #[zerx(skip)]
    SkippedVariant,
}

#[test]
fn unit_only_enum_is_a_string_enum() {
    let described = schema_for::<UnitEnum>().unwrap();
    let def = described
        .as_object()
        .unwrap()
        .get("$defs")
        .unwrap()
        .as_object()
        .unwrap()
        .get("UnitEnum")
        .unwrap()
        .clone();
    assert_eq!(
        def.as_object().unwrap().get("enum").unwrap(),
        &ZerxValue::Array(vec![
            ZerxValue::String("first_alpha".into()),
            ZerxValue::String("second".into()),
        ])
    );
    let compiled = from_value_schema(&described).unwrap().compile().unwrap();
    for (value, wire) in [
        (UnitEnum::FirstAlpha, "first_alpha"),
        (UnitEnum::SecondBeta, "second"),
    ] {
        let native = value.to_zerx().unwrap();
        assert_eq!(native, ZerxValue::String(wire.into()));
        compiled.check(&native).unwrap();
        assert_eq!(UnitEnum::from_zerx(native).unwrap(), value);
    }
    // Skipped variants are omitted from schema and explicitly refused.
    let error = UnitEnum::from_zerx(ZerxValue::String("skipped_gamma".into())).unwrap_err();
    assert!(error.message.contains("skipped"), "{}", error.message);
    assert!(compiled
        .check(&ZerxValue::String("skipped_gamma".into()))
        .is_err());
    let error = UnitEnum::SkippedGamma.to_zerx().unwrap_err();
    assert!(error.message.contains("skipped"), "{}", error.message);
    let error = UnitEnum::from_zerx(ZerxValue::I64(1)).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
}

#[test]
fn external_tagged_enum_covers_unit_and_all_data_shapes() {
    let compiled = compiled::<ExternalEnum>();
    let cases = [
        (ExternalEnum::Unit, ZerxValue::String("unit".into())),
        (
            ExternalEnum::Newtype(5),
            ZerxValue::Object({
                let mut map = Map::new();
                map.insert("newtype", ZerxValue::I64(5));
                map
            }),
        ),
        (
            ExternalEnum::Tuple(5, true),
            ZerxValue::Object({
                let mut map = Map::new();
                map.insert(
                    "tuple",
                    ZerxValue::Array(vec![ZerxValue::I64(5), ZerxValue::Bool(true)]),
                );
                map
            }),
        ),
        (
            ExternalEnum::Named {
                long_field: "x".into(),
                optional: None,
            },
            ZerxValue::Object({
                let mut object = Map::new();
                object.insert("long_field", ZerxValue::String("x".into()));
                let mut map = Map::new();
                map.insert("named", ZerxValue::Object(object));
                map
            }),
        ),
    ];
    for (value, expected) in cases {
        let native = value.to_zerx().unwrap();
        assert_eq!(native, expected);
        compiled.check(&native).unwrap();
        assert_eq!(ExternalEnum::from_zerx(native).unwrap(), value);
        let native = value.into_zerx().unwrap();
        assert_eq!(native, expected);
    }
    // Wrong object arity, unknown variants, and skipped data are errors.
    let error = ExternalEnum::from_zerx(ZerxValue::Object(Map::new())).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    let error = ExternalEnum::from_zerx(ZerxValue::Object({
        let mut map = Map::new();
        map.insert("unit", ZerxValue::Null);
        map.insert("tuple", ZerxValue::Array(vec![]));
        map
    }))
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    let skipped = ZerxValue::Object({
        let mut map = Map::new();
        map.insert("skipped-data", ZerxValue::I64(1));
        map
    });
    let error = ExternalEnum::from_zerx(skipped.clone()).unwrap_err();
    assert!(error.message.contains("skipped"), "{}", error.message);
    assert!(compiled.check(&skipped).is_err());
    let error = ExternalEnum::SkippedData(1).to_zerx().unwrap_err();
    assert!(error.message.contains("skipped"), "{}", error.message);
    // Unknown nested fields and wrong payload kind keep paths.
    let mut nested = Map::new();
    nested.insert("long_field", ZerxValue::String("x".into()));
    nested.insert("extra", ZerxValue::Null);
    let mut outer = Map::new();
    outer.insert("named", ZerxValue::Object(nested));
    let error = ExternalEnum::from_zerx(ZerxValue::Object(outer)).unwrap_err();
    assert_eq!(error.code, ErrorCode::UNKNOWN_PROPERTY);
    assert_eq!(error.path, vec!["named".to_owned(), "extra".to_owned()]);
    let mut wrong_tuple = Map::new();
    wrong_tuple.insert(
        "tuple",
        ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::I64(2)]),
    );
    let error = ExternalEnum::from_zerx(ZerxValue::Object(wrong_tuple)).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    assert_eq!(error.path, vec!["tuple".to_owned(), "1".to_owned()]);
}

#[test]
fn internally_tagged_enum_is_closed_and_rejects_unknown_extras() {
    let compiled = compiled::<InternalEnum>();
    let unit = InternalEnum::Unit;
    let native = unit.to_zerx().unwrap();
    assert_eq!(
        native,
        ZerxValue::Object({
            let mut map = Map::new();
            map.insert("kind", ZerxValue::String("UNIT".into()));
            map
        })
    );
    compiled.check(&native).unwrap();
    assert_eq!(InternalEnum::from_zerx(native).unwrap(), unit);

    let named = InternalEnum::Named {
        value: 9,
        original: "o".into(),
        optional: Some(true),
    };
    let native = named.to_zerx().unwrap();
    let map = native.as_object().unwrap();
    assert_eq!(map.get("kind"), Some(&ZerxValue::String("NAMED".into())));
    assert_eq!(map.get("value"), Some(&ZerxValue::I64(9)));
    assert_eq!(
        map.get("renamed_field"),
        Some(&ZerxValue::String("o".into()))
    );
    assert_eq!(map.get("optional"), Some(&ZerxValue::Bool(true)));
    assert!(map.get("original").is_none());
    compiled.check(&native).unwrap();
    assert_eq!(InternalEnum::from_zerx(native).unwrap(), named);

    let absent_optional = InternaledNamed::default_native();
    let recovered = InternalEnum::from_zerx(absent_optional).unwrap();
    assert_eq!(
        recovered,
        InternalEnum::Named {
            value: 1,
            original: "x".into(),
            optional: None,
        }
    );
    let missing_tag = InternalEnum::from_zerx(ZerxValue::Object({
        let mut map = Map::new();
        map.insert("value", ZerxValue::I64(1));
        map
    }))
    .unwrap_err();
    assert_eq!(missing_tag.code, ErrorCode::REQUIRED);
    assert_eq!(missing_tag.path, vec!["kind".to_owned()]);
    let mut extra = Map::new();
    extra.insert("kind", ZerxValue::String("UNIT".into()));
    extra.insert("extra", ZerxValue::Null);
    let error = InternalEnum::from_zerx(ZerxValue::Object(extra)).unwrap_err();
    assert_eq!(error.code, ErrorCode::UNKNOWN_PROPERTY);
    assert_eq!(error.path, vec!["extra".to_owned()]);
    let error = InternalEnum::from_zerx(ZerxValue::Object({
        let mut map = Map::new();
        map.insert("kind", ZerxValue::String("skipped_variant".into()));
        map
    }))
    .unwrap_err();
    assert!(error.message.contains("skipped"), "{}", error.message);
    let error = InternalEnum::from_zerx(ZerxValue::Object({
        let mut map = Map::new();
        map.insert("kind", ZerxValue::String("UNKNOWN".into()));
        map
    }))
    .unwrap_err();
    assert!(error.message.contains("unknown"), "{}", error.message);
    let error = InternalEnum::from_zerx(ZerxValue::Object({
        let mut map = Map::new();
        map.insert("kind", ZerxValue::I64(1));
        map
    }))
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    assert_eq!(error.path, vec!["kind".to_owned()]);
    let error = InternalEnum::from_zerx(ZerxValue::Array(vec![])).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    let error = InternalEnum::SkippedVariant.to_zerx().unwrap_err();
    assert!(error.message.contains("skipped"), "{}", error.message);
}

struct InternaledNamed;
impl InternaledNamed {
    fn default_native() -> ZerxValue {
        let mut map = Map::new();
        map.insert("kind", ZerxValue::String("NAMED".into()));
        map.insert("value", ZerxValue::I64(1));
        map.insert("renamed_field", ZerxValue::String("x".into()));
        ZerxValue::Object(map)
    }
}

// ---------------------------------------------------------------------------
// Generics, const generics, recursion and naming collisions
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Zerx)]
struct Person {
    name: String,
}

#[derive(Debug, PartialEq, Zerx)]
struct Address {
    street: String,
    number: i64,
}

#[derive(Debug, PartialEq, Zerx)]
struct Page<T> {
    items: Vec<T>,
    cursor: Option<String>,
}

#[derive(Debug, PartialEq, Zerx)]
struct Holder<T> {
    item: T,
}

#[derive(Debug, PartialEq, Zerx)]
struct Fixed<const N: usize> {
    data: [u8; N],
}

#[derive(Clone, Debug, PartialEq, Zerx)]
struct Bounded<T>
where
    T: Clone,
{
    value: T,
}

#[derive(Debug, PartialEq, Zerx)]
struct Owned {
    title: String,
    data: Bytes,
    tags: Vec<String>,
}

#[derive(Debug, PartialEq, Zerx)]
struct NestedOwned {
    inner: Owned,
    name: String,
}

#[derive(Debug, PartialEq, Zerx)]
struct Node {
    value: String,
    next: Option<Box<Node>>,
}

#[derive(Debug, PartialEq, Zerx)]
struct Left {
    right: Option<Box<Right>>,
}

#[derive(Debug, PartialEq, Zerx)]
struct Right {
    left: Option<Box<Left>>,
}

#[derive(Zerx)]
struct TreeNode<T> {
    value: T,
    children: Vec<TreeNode<T>>,
}

#[test]
fn generic_const_and_where_types_have_stable_distinct_identities() {
    let person_schema = schema_for::<Page<Person>>().unwrap();
    let person_root = person_schema
        .as_object()
        .unwrap()
        .get("$ref")
        .unwrap()
        .as_str()
        .unwrap();
    let address_schema = schema_for::<Page<Address>>().unwrap();
    let address_root = address_schema
        .as_object()
        .unwrap()
        .get("$ref")
        .unwrap()
        .as_str()
        .unwrap();
    assert_ne!(person_root, address_root);
    assert!(person_root.starts_with("#/$defs/Page__"));
    assert!(person_root.contains("Person"));
    assert!(address_root.contains("Address"));
    // Definition names never leak module provenance.
    assert!(!person_root.contains("zerx"));
    assert_eq!(schema_for::<Page<Person>>().unwrap(), person_schema);
    // Repeated use reuses the named definition rather than suffixing.
    let repeated = schema_for::<Holder<Page<Person>>>().unwrap();
    let defs = repeated
        .as_object()
        .unwrap()
        .get("$defs")
        .unwrap()
        .as_object()
        .unwrap();
    let keys: Vec<&str> = defs.keys().collect();
    assert_eq!(
        keys.iter().filter(|key| key.starts_with("Page__")).count(),
        1
    );
    assert_eq!(
        keys.iter().filter(|key| key.starts_with("Person")).count(),
        1
    );
    // Traversal order of root fields does not alter definition names.
    let first = schema_for::<Holder<Page<Person>>>().unwrap();
    let second = schema_for::<Holder<Page<Address>>>().unwrap();
    let first_defs: HashSet<String> = first
        .as_object()
        .unwrap()
        .get("$defs")
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .map(str::to_owned)
        .collect();
    let second_defs: HashSet<String> = second
        .as_object()
        .unwrap()
        .get("$defs")
        .unwrap()
        .as_object()
        .unwrap()
        .keys()
        .map(str::to_owned)
        .collect();
    let first_person: Vec<&String> = first_defs
        .iter()
        .filter(|key| key.starts_with("Page__"))
        .collect();
    let second_address: Vec<&String> = second_defs
        .iter()
        .filter(|key| key.starts_with("Page__"))
        .collect();
    assert_eq!(first_person.len(), 1);
    assert_eq!(second_address.len(), 1);
    assert_ne!(first_person[0], second_address[0]);
    // Compile all generated generic schemas and roundtrip values.
    let page = Page {
        items: vec![Person { name: "p".into() }],
        cursor: Some("c".into()),
    };
    let native = page.to_zerx().unwrap();
    from_value_schema(&person_schema)
        .unwrap()
        .compile()
        .unwrap()
        .check(&native)
        .unwrap();
    assert_eq!(Page::<Person>::from_zerx(native).unwrap(), page);
    let bounded = Bounded { value: 5_i64 };
    assert_eq!(consistency_check(bounded.clone()).unwrap(), bounded);
    let fixed2 = Fixed::<2> { data: [1, 2] };
    let fixed3 = Fixed::<3> { data: [1, 2, 3] };
    let root2 = schema_for::<Fixed<2>>()
        .unwrap()
        .as_object()
        .unwrap()
        .get("$ref")
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    let root3 = schema_for::<Fixed<3>>()
        .unwrap()
        .as_object()
        .unwrap()
        .get("$ref")
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(root2, root3);
    assert_eq!(
        consistency_check(fixed2).unwrap(),
        Fixed::<2> { data: [1, 2] }
    );
    assert_eq!(
        consistency_check(fixed3).unwrap(),
        Fixed::<3> { data: [1, 2, 3] }
    );
    let _ = schema_for::<Fixed<2>>().unwrap();
}

#[test]
fn derived_recursive_and_mutually_recursive_types_terminate_and_roundtrip() {
    let node = Node {
        value: "root".into(),
        next: Some(Box::new(Node {
            value: "child".into(),
            next: None,
        })),
    };
    let described = schema_for::<Node>().unwrap();
    let root = described.as_object().unwrap();
    assert_eq!(
        root.get("$ref").and_then(ZerxValue::as_str),
        Some("#/$defs/Node")
    );
    let node_def = root
        .get("$defs")
        .unwrap()
        .as_object()
        .unwrap()
        .get("Node")
        .unwrap();
    let next = node_def.get("properties").unwrap().get("next").unwrap();
    assert_eq!(
        next.get("$ref").and_then(ZerxValue::as_str),
        Some("#/$defs/Node")
    );
    let compiled = from_value_schema(&described).unwrap().compile().unwrap();
    let native = node.to_zerx().unwrap();
    compiled.check(&native).unwrap();
    assert_eq!(Node::from_zerx(native).unwrap(), node);
    assert_eq!(consistency_check(node).unwrap().value, "root");

    let left = Left {
        right: Some(Box::new(Right {
            left: Some(Box::new(Left { right: None })),
        })),
    };
    let described = schema_for::<Left>().unwrap();
    let defs = described
        .as_object()
        .unwrap()
        .get("$defs")
        .unwrap()
        .as_object()
        .unwrap();
    assert!(defs.get("Left").is_some());
    assert!(defs.get("Right").is_some());
    let compiled = from_value_schema(&described).unwrap().compile().unwrap();
    let native = left.to_zerx().unwrap();
    compiled.check(&native).unwrap();
    assert_eq!(
        Left::from_zerx(native)
            .unwrap()
            .right
            .unwrap()
            .left
            .unwrap()
            .right,
        None
    );

    let tree = TreeNode {
        value: 1_i64,
        children: vec![
            TreeNode {
                value: 2,
                children: vec![],
            },
            TreeNode {
                value: 3,
                children: vec![],
            },
        ],
    };
    let described = schema_for::<TreeNode<i64>>().unwrap();
    let root = described
        .as_object()
        .unwrap()
        .get("$ref")
        .unwrap()
        .as_str()
        .unwrap();
    assert!(root.contains("TreeNode__"));
    let compiled = from_value_schema(&described).unwrap().compile().unwrap();
    let native = tree.to_zerx().unwrap();
    compiled.check(&native).unwrap();
    let recovered = TreeNode::<i64>::from_zerx(native).unwrap();
    assert_eq!(recovered.value, 1);
    assert_eq!(recovered.children.len(), 2);
}

mod mod_a {
    use crate::Zerx;

    #[derive(Debug, PartialEq, Zerx)]
    pub struct Dup {
        pub value: i64,
    }

    #[derive(Debug, PartialEq, Zerx)]
    #[zerx(name = "DisambiguatedA")]
    pub struct Unique {
        pub value: String,
    }
}

mod mod_b {
    use crate::Zerx;

    #[derive(Debug, PartialEq, Zerx)]
    pub struct Dup {
        pub value: i64,
    }

    #[derive(Debug, PartialEq, Zerx)]
    #[zerx(name = "DisambiguatedB")]
    pub struct Unique {
        pub other: bool,
    }
}

#[derive(Zerx)]
struct CollidingRoot {
    a: mod_a::Dup,
    b: mod_b::Dup,
}

#[derive(Zerx)]
struct ExplicitlyDisambiguated {
    a: mod_a::Unique,
    b: mod_b::Unique,
}

#[derive(Zerx)]
struct NestedCollisionA {
    holder: Holder<mod_a::Dup>,
}

#[derive(Zerx)]
struct NestedCollisionRoot {
    a: Holder<mod_a::Dup>,
    b: Holder<mod_b::Dup>,
}

#[test]
fn derived_module_collision_names_both_origins_and_explicit_name_disambiguates() {
    let error = schema_for::<CollidingRoot>().unwrap_err();
    assert_eq!(error.code, ErrorCode::SCHEMA_DEFINITION_COLLISION);
    assert!(error.message.contains("Dup"), "{}", error.message);
    assert!(error.message.contains("mod_a::Dup"), "{}", error.message);
    assert!(error.message.contains("mod_b::Dup"), "{}", error.message);
    // The emitted public name contains no module path.
    assert!(error.message.contains("`Dup`"), "{}", error.message);

    let described = schema_for::<ExplicitlyDisambiguated>().unwrap();
    let defs = described
        .as_object()
        .unwrap()
        .get("$defs")
        .unwrap()
        .as_object()
        .unwrap();
    assert!(defs.get("DisambiguatedA").is_some());
    assert!(defs.get("DisambiguatedB").is_some());
    let cleaned = schema_for::<mod_a::Unique>().unwrap();
    assert_eq!(
        cleaned
            .as_object()
            .unwrap()
            .get("$ref")
            .and_then(ZerxValue::as_str),
        Some("#/$defs/DisambiguatedA")
    );

    let error = schema_for::<NestedCollisionRoot>().unwrap_err();
    assert_eq!(error.code, ErrorCode::SCHEMA_DEFINITION_COLLISION);
    assert!(error.message.contains("mod_a::Dup"), "{}", error.message);
    assert!(error.message.contains("mod_b::Dup"), "{}", error.message);
    assert!(error.message.contains("Holder__"), "{}", error.message);
    assert!(error.message.contains("Dup"), "{}", error.message);
    let _ = schema_for::<NestedCollisionA>().unwrap();
}

#[test]
fn named_identity_manual_override_and_custom_schema_explicit_name() {
    // Explicit names with pointer characters are escaped in $ref and in defs.
    #[derive(Debug, PartialEq, Zerx)]
    #[zerx(name = "name/with~chars")]
    struct PointerName {
        value: i64,
    }
    let described = schema_for::<PointerName>().unwrap();
    let root = described.as_object().unwrap();
    assert_eq!(
        root.get("$ref").and_then(ZerxValue::as_str),
        Some("#/$defs/name~1with~0chars")
    );
    let defs = root.get("$defs").unwrap().as_object().unwrap();
    assert!(defs.get("name/with~chars").is_some());
    let compiled = from_value_schema(&described).unwrap().compile().unwrap();
    let native = PointerName { value: 1 }.to_zerx().unwrap();
    compiled.check(&native).unwrap();
    assert_eq!(
        PointerName::from_zerx(native).unwrap(),
        PointerName { value: 1 }
    );
    // Manual named override on a derived type is a compile-level identity,
    // not inferred from field syntax; schema_identity differs from another
    // type with the same explicit public name and collides when combined.
    let identity = <PointerName as Describe>::schema_identity();
    assert_eq!(identity.public_name(), "name/with~chars");
    assert!(identity.origin().contains("PointerName"));
}

// ---------------------------------------------------------------------------
// Ownership and borrowing through derived fields
// ---------------------------------------------------------------------------

#[test]
fn derived_owned_fields_move_allocations_and_borrowed_sources_stay_usable() {
    let mut title = String::with_capacity(48);
    title.push_str("allocation title");
    let title_ptr = title.as_ptr();
    let title_cap = title.capacity();
    let mut data_vec = Vec::with_capacity(32);
    data_vec.extend_from_slice(&[4_u8, 5, 6, 7]);
    let data_ptr = data_vec.as_ptr();
    let data_cap = data_vec.capacity();
    let mut tag = String::with_capacity(32);
    tag.push_str("tag allocation");
    let tag_ptr = tag.as_ptr();
    let tag_cap = tag.capacity();
    let value = Owned {
        title,
        data: Bytes::from_vec(data_vec),
        tags: vec![tag],
    };
    let native = value.into_zerx().unwrap();
    let map = native.as_object().unwrap();
    assert_eq!(
        map.get("title").unwrap().as_str().unwrap().as_ptr(),
        title_ptr
    );
    assert_eq!(
        match map.get("title").unwrap() {
            ZerxValue::String(text) => text.capacity(),
            other => panic!("expected string, got {other:?}"),
        },
        title_cap
    );
    assert_eq!(
        map.get("data").unwrap().as_bytes().unwrap().as_ptr(),
        data_ptr
    );
    let tags = map.get("tags").unwrap().as_array().unwrap();
    assert_eq!(tags[0].as_str().unwrap().as_ptr(), tag_ptr);
    assert_eq!(
        match &tags[0] {
            ZerxValue::String(text) => text.capacity(),
            other => panic!("expected string, got {other:?}"),
        },
        tag_cap
    );

    let recovered = Owned::from_zerx(native).unwrap();
    assert_eq!(recovered.title.as_ptr(), title_ptr);
    assert_eq!(recovered.title.capacity(), title_cap);
    assert_eq!(recovered.data.as_slice().as_ptr(), data_ptr);
    assert_eq!(recovered.data.into_vec().capacity(), data_cap);
    assert_eq!(recovered.tags[0].as_ptr(), tag_ptr);
    assert_eq!(recovered.tags[0].capacity(), tag_cap);

    // Nested derived field preserves the inner allocation too.
    let mut nested_title = String::with_capacity(40);
    nested_title.push_str("nested title");
    let nested_ptr = nested_title.as_ptr();
    let nested_cap = nested_title.capacity();
    let nested = NestedOwned {
        inner: Owned {
            title: nested_title,
            data: Bytes::new(),
            tags: vec![],
        },
        name: "outer".into(),
    };
    let native = nested.into_zerx().unwrap();
    let inner = native
        .as_object()
        .unwrap()
        .get("inner")
        .unwrap()
        .as_object()
        .unwrap();
    assert_eq!(
        inner.get("title").unwrap().as_str().unwrap().as_ptr(),
        nested_ptr
    );
    let recovered = NestedOwned::from_zerx(native).unwrap();
    assert_eq!(recovered.inner.title.as_ptr(), nested_ptr);
    assert_eq!(recovered.inner.title.capacity(), nested_cap);

    // Borrowed fields produce owned output, and their sources remain usable.
    #[derive(Debug, PartialEq, Zerx)]
    struct Borrowed<'a> {
        text: &'a str,
        numbers: &'a [i64],
    }
    let source = String::from("source");
    let numbers = vec![1_i64, 2];
    let borrowed = Borrowed {
        text: source.as_str(),
        numbers: &numbers,
    };
    let native = borrowed.to_zerx().unwrap();
    assert_eq!(
        native,
        ZerxValue::Object({
            let mut map = Map::new();
            map.insert("text", ZerxValue::String("source".into()));
            map.insert(
                "numbers",
                ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::I64(2)]),
            );
            map
        })
    );
    let borrowed_schema = schema_for::<Borrowed<'static>>().unwrap();
    from_value_schema(&borrowed_schema)
        .unwrap()
        .compile()
        .unwrap()
        .check(&native)
        .unwrap();
    assert_eq!(source, "source");
    assert_eq!(numbers, vec![1_i64, 2]);
    let native = borrowed.into_zerx().unwrap();
    assert_eq!(
        native.as_object().unwrap().get("text").unwrap(),
        &ZerxValue::String("source".into())
    );
    assert_eq!(
        consistency_check(Owned {
            title: "t".into(),
            data: Bytes::new(),
            tags: vec![],
        })
        .unwrap()
        .title,
        "t"
    );
}

#[derive(Debug, PartialEq, Zerx)]
struct TraversalAB {
    first: Person,
    second: Address,
}

#[derive(Debug, PartialEq, Zerx)]
struct TraversalBA {
    first: Address,
    second: Person,
}

#[test]
fn traversal_order_does_not_change_named_definition_keys_or_documents() {
    let (_, mut ab_defs) = defs_of::<TraversalAB>();
    let (_, mut ba_defs) = defs_of::<TraversalBA>();
    ab_defs.remove("TraversalAB");
    ba_defs.remove("TraversalBA");
    assert_eq!(ab_defs, ba_defs);
}

#[derive(Debug, PartialEq, Zerx)]
struct SkippedTuple(i64, #[zerx(skip)] String, bool);

#[test]
fn skipped_tuple_fields_are_absent_and_defaulted() {
    let value = SkippedTuple(5, "discarded".into(), true);
    let native = value.to_zerx().unwrap();
    assert_eq!(
        native,
        ZerxValue::Array(vec![ZerxValue::I64(5), ZerxValue::Bool(true)])
    );
    let compiled = compiled::<SkippedTuple>();
    compiled.check(&native).unwrap();
    let recovered = SkippedTuple::from_zerx(native).unwrap();
    assert_eq!(recovered, SkippedTuple(5, String::new(), true));
    let def = defs_of::<SkippedTuple>().1.remove("SkippedTuple").unwrap();
    assert_eq!(
        def.as_object().unwrap().get("minItems"),
        Some(&ZerxValue::U64(2))
    );
    let checked = consistency_check(SkippedTuple(5, "lost".into(), true)).unwrap();
    assert_eq!(checked, SkippedTuple(5, String::new(), true));
}

#[derive(Debug, PartialEq, Zerx)]
struct Composite {
    id: i64,
    name: String,
    flags: Vec<bool>,
    optional: Option<String>,
    bytes: Bytes,
}

#[test]
fn derived_composite_bounded_consistency_matrix() {
    let mut state = 0xD1B5_4A32_D192_ED03_u64;
    let mut next = || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };
    for _ in 0..32 {
        let value = Composite {
            id: next() as i64,
            name: format!("composite-{}", next() % 97),
            flags: (0..(next() % 4)).map(|_| next() & 1 == 0).collect(),
            optional: if next() & 1 == 0 {
                None
            } else {
                Some(format!("opt-{}", next() % 53))
            },
            bytes: Bytes::from(vec![(next() % 256) as u8; (next() % 4) as usize]),
        };
        let expected = Composite {
            id: value.id,
            name: value.name.clone(),
            flags: value.flags.clone(),
            optional: value.optional.clone(),
            bytes: value.bytes.clone(),
        };
        let recovered = consistency_check(value).unwrap();
        assert_eq!(recovered, expected);
    }
}
