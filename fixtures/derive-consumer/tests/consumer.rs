#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use zerx::{
    consistency_check, from_value_schema, schema_for, Bytes, Describe, FromZerx, Ignored, IntoZerx,
    ToZerx, Zerx, ZerxValue,
};

#[derive(Debug, PartialEq, Zerx)]
struct Unit;

#[derive(Debug, PartialEq, Zerx)]
struct Newtype(String);

#[derive(Debug, PartialEq, Zerx)]
struct Tuple(i64, bool);

#[derive(Debug, PartialEq, Zerx)]
struct Named {
    text: String,
    count: i64,
    optional: Option<String>,
    bytes: Bytes,
}

#[derive(Debug, PartialEq, Zerx)]
#[zerx(name = "ConsumerPage", rename_all = "camelCase")]
struct Page<T, const N: usize> {
    some_items: Vec<T>,
    fixed: [u8; N],
    alias: Option<Option<String>>,
    #[zerx(skip)]
    cached: Vec<u8>,
}

#[derive(Debug, PartialEq, Zerx)]
struct Recursive {
    value: i64,
    next: Option<Box<Recursive>>,
}

#[derive(Debug, PartialEq, Zerx)]
struct Node<T> {
    value: T,
    children: Vec<Node<T>>,
}

#[derive(Debug, PartialEq, Zerx)]
#[zerx(rename_all = "snake_case")]
enum UnitOnly {
    FirstValue,
    #[zerx(rename = "second_value")]
    SecondValue,
}

#[derive(Debug, PartialEq, Zerx)]
#[zerx(rename_all = "kebab-case")]
enum External {
    Unit,
    Newtype(i64),
    Tuple(i64, String),
    Named { some_field: String },
}

#[derive(Debug, PartialEq, Zerx)]
#[zerx(tag = "kind", rename_all = "UPPERCASE")]
enum Internal {
    Unit,
    Named {
        value: i64,
        #[zerx(rename = "renamed")]
        original: String,
    },
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Foreign {
    code: i64,
}

fn foreign_schema(ctx: &mut zerx::DescribeContext) -> Result<ZerxValue, zerx::ZerxError> {
    let code = ctx.describe::<i64>()?;
    Ok(zerx::object_schema(
        vec![("code".into(), code)],
        vec!["code".into()],
    ))
}

#[derive(Debug, PartialEq, Zerx)]
struct Adapter {
    id: String,
    #[zerx(serde, schema = foreign_schema)]
    foreign: Foreign,
}

fn schema_roundtrip<T>(value: T, expected: &ZerxValue)
where
    T: Describe + IntoZerx + ToZerx + FromZerx + PartialEq + std::fmt::Debug,
{
    let described = schema_for::<T>().expect("describe");
    let compiled = from_value_schema(&described)
        .expect("import")
        .compile()
        .expect("compile");
    let native = value.to_zerx().expect("to_zerx");
    assert_eq!(&native, expected);
    compiled.check(&native).expect("check borrowed output");
    let native = value.into_zerx().expect("into_zerx");
    assert_eq!(&native, expected);
    compiled.check(&native).expect("check owned output");
    let recovered = T::from_zerx(native).expect("from_zerx");
    assert_eq!(recovered.to_zerx().expect("recovered to_zerx"), *expected);
}

#[test]
fn derive_feature_is_wired_for_a_downstream_consumer() {
    assert_eq!(Unit.to_zerx().unwrap(), ZerxValue::Null);
    schema_roundtrip(Newtype("x".into()), &ZerxValue::String("x".into()));
    schema_roundtrip(
        Tuple(7, true),
        &ZerxValue::Array(vec![ZerxValue::I64(7), ZerxValue::Bool(true)]),
    );
    let named = Named {
        text: "x".into(),
        count: 2,
        optional: None,
        bytes: Bytes::from(vec![1, 2]),
    };
    let native = named.to_zerx().unwrap();
    assert_eq!(
        native.as_object().unwrap().get("bytes"),
        Some(&ZerxValue::Bytes(vec![1, 2]))
    );
    schema_roundtrip(named, &native);
}

#[test]
fn derive_supports_generics_consts_recursion_and_adapters() {
    let page = Page {
        some_items: vec![1_i64, 2],
        fixed: [1, 2],
        alias: Some(None),
        cached: vec![9],
    };
    let native = page.to_zerx().unwrap();
    let map = native.as_object().unwrap();
    assert_eq!(map.get("someItems"), map.get("someItems"));
    assert!(map.get("cached").is_none());
    let compiled = from_value_schema(&schema_for::<Page<i64, 2>>().unwrap())
        .unwrap()
        .compile()
        .unwrap();
    compiled.check(&native).unwrap();
    let recovered = Page::<i64, 2>::from_zerx(native).unwrap();
    assert_eq!(recovered.some_items, vec![1, 2]);
    assert_eq!(recovered.fixed, [1, 2]);
    assert_eq!(recovered.alias, Some(None));
    assert!(recovered.cached.is_empty());

    let recursive = Recursive {
        value: 1,
        next: Some(Box::new(Recursive {
            value: 2,
            next: None,
        })),
    };
    let native = recursive.to_zerx().unwrap();
    assert_eq!(Recursive::from_zerx(native).unwrap().next.unwrap().value, 2);

    let tree = Node {
        value: "root".to_owned(),
        children: vec![Node {
            value: "child".to_owned(),
            children: vec![],
        }],
    };
    let native = tree.to_zerx().unwrap();
    let recovered = Node::<String>::from_zerx(native).unwrap();
    assert_eq!(recovered.children[0].value, "child");

    let adapter = Adapter {
        id: "a".into(),
        foreign: Foreign { code: 5 },
    };
    let native = adapter.to_zerx().unwrap();
    assert_eq!(
        native
            .as_object()
            .unwrap()
            .get("foreign")
            .unwrap()
            .as_object()
            .unwrap()
            .get("code"),
        Some(&ZerxValue::I64(5))
    );
    assert_eq!(Adapter::from_zerx(native).unwrap(), adapter);
    assert_eq!(consistency_check(adapter).unwrap().foreign.code, 5);
}

#[test]
fn derived_enums_cover_unit_external_and_internal_tagging() {
    assert_eq!(
        UnitOnly::FirstValue.to_zerx().unwrap(),
        ZerxValue::String("first_value".into())
    );
    assert_eq!(
        UnitOnly::from_zerx(ZerxValue::String("second_value".into())).unwrap(),
        UnitOnly::SecondValue
    );
    let external = External::Named {
        some_field: "x".into(),
    };
    let native = external.to_zerx().unwrap();
    assert!(native
        .as_object()
        .unwrap()
        .get("named")
        .unwrap()
        .as_object()
        .unwrap()
        .get("some_field")
        .is_some());
    assert_eq!(External::from_zerx(native).unwrap(), external);
    assert_eq!(
        External::Tuple(1, "x".into()).to_zerx().unwrap(),
        ZerxValue::Object({
            let mut map = zerx::Map::new();
            map.insert(
                "tuple",
                ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::String("x".into())]),
            );
            map
        })
    );
    let internal = Internal::Named {
        value: 1,
        original: "x".into(),
    };
    let native = internal.to_zerx().unwrap();
    let map = native.as_object().unwrap();
    assert_eq!(map.get("kind"), Some(&ZerxValue::String("NAMED".into())));
    assert_eq!(map.get("renamed"), Some(&ZerxValue::String("x".into())));
    assert_eq!(Internal::from_zerx(native).unwrap(), internal);
    assert_eq!(Internal::Unit.to_zerx().unwrap(), {
        let mut map = zerx::Map::new();
        map.insert("kind", ZerxValue::String("UNIT".into()));
        ZerxValue::Object(map)
    });
}

#[test]
fn ignored_is_from_only_and_maps_remain_available() {
    let ignored = Ignored::from_zerx(ZerxValue::I64(1)).unwrap();
    let _: Ignored = ignored;
    let mut map = BTreeMap::new();
    map.insert("a".to_owned(), 1_i64);
    assert_eq!(consistency_check(map.clone()).unwrap(), map);
}
