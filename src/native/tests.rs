// ZerxError is intentionally structured (144 B) for rich diagnostics; boxing
// it everywhere would worsen ergonomics for callers that always handle the Ok path.
#![allow(clippy::result_large_err)]

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use super::describe::{Describe, DescribeContext, SchemaIdentity};
use super::*;
use crate::{
    from_value_schema, from_value_schema_with, CompiledSchema, ErrorCode, ImportOptions, Map,
    ZerxError, ZerxValue,
};

fn compile_schema<T: Describe>() -> CompiledSchema {
    let schema = schema_for::<T>().expect("describe");
    from_value_schema(&schema)
        .and_then(|builder| builder.compile())
        .unwrap_or_else(|error| {
            panic!(
                "schema for {} failed: {error:?}",
                std::any::type_name::<T>()
            )
        })
}

fn schema<T: Describe + ?Sized>() -> ZerxValue {
    schema_for::<T>().expect("describe")
}

fn assert_roundtrip<T>(value: T, expected: &ZerxValue)
where
    T: Describe + IntoZerx + FromZerx + ToZerx + PartialEq + std::fmt::Debug,
{
    let schema_value = schema_for::<T>().expect("describe");
    let compiled = from_value_schema(&schema_value)
        .and_then(|builder| builder.compile())
        .unwrap_or_else(|error| panic!("schema failed: {error:?}"));
    let produced = value.to_zerx().expect("to_zerx");
    assert_eq!(&produced, expected, "borrowed conversion");
    compiled
        .check(&produced)
        .expect("produced value satisfies schema");
    let owned = value.into_zerx().expect("into_zerx");
    assert_eq!(&owned, expected, "owned conversion");
    compiled
        .check(&owned)
        .expect("owned value satisfies schema");
    let recovered = T::from_zerx(owned).expect("from_zerx");
    assert_eq!(
        recovered.to_zerx().expect("recovered to_zerx"),
        *expected,
        "from_zerx roundtrip"
    );
}

fn assert_conv_error<T: FromZerx>(value: ZerxValue, code: ErrorCode) -> ZerxError {
    match T::from_zerx(value) {
        Ok(_) => panic!("expected conversion error"),
        Err(error) => {
            assert_eq!(error.code, code, "unexpected code: {error:?}");
            error
        }
    }
}

// ---------------------------------------------------------------------------
// Built-in descriptions and conversions
// ---------------------------------------------------------------------------

#[test]
fn primitive_schemas_and_kinds_compile_and_convert() {
    assert_roundtrip(true, &ZerxValue::Bool(true));
    assert_roundtrip('x', &ZerxValue::String("x".into()));
    assert_roundtrip((), &ZerxValue::Null);
    assert_roundtrip("hello".to_owned(), &ZerxValue::String("hello".into()));
    assert_roundtrip(Cow::Borrowed("cow"), &ZerxValue::String("cow".into()));
    let recovered =
        <Cow<'_, str> as FromZerx>::from_zerx(ZerxValue::String("owned".into())).unwrap();
    assert!(matches!(recovered, Cow::Owned(_)));
    let error = <char as FromZerx>::from_zerx(ZerxValue::String("ab".into())).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    let error = <char as FromZerx>::from_zerx(ZerxValue::String(String::new())).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    let error = <() as FromZerx>::from_zerx(ZerxValue::Bool(false)).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    assert!(<bool as FromZerx>::from_zerx(ZerxValue::Bool(true)).unwrap());
    assert_conv_error::<bool>(ZerxValue::I64(1), ErrorCode::DESERIALIZATION_FAILED);
}

#[test]
fn every_integer_width_has_exact_bounds_and_accepts_extremes() {
    macro_rules! signed {
        ($($ty:ty),+) => { $({
            let schema_value = schema::<$ty>();
            let compiled = compile_schema::<$ty>();
            compiled.check(&ZerxValue::I64(<$ty>::MIN as i64)).unwrap();
            compiled.check(&ZerxValue::I64(<$ty>::MAX as i64)).unwrap();
            let min = <$ty>::MIN;
            let max = <$ty>::MAX;
            assert_roundtrip(min, &ZerxValue::I64(min as i64));
            assert_roundtrip(max, &ZerxValue::I64(max as i64));
            let obj = schema_value.as_object().unwrap();
            assert_eq!(obj.get("type").and_then(ZerxValue::as_str), Some("integer"));
            assert!(obj.get("minimum").is_some());
            assert!(obj.get("maximum").is_some());
            assert_conv_error::<$ty>(
                ZerxValue::I128(i128::MAX),
                ErrorCode::DESERIALIZATION_FAILED,
            );
            assert_conv_error::<$ty>(
                ZerxValue::I128(i128::MIN),
                ErrorCode::DESERIALIZATION_FAILED,
            );
        })+ };
    }
    signed!(i8, i16, i32, i64, isize);

    let compiled = compile_schema::<i128>();
    assert_roundtrip(i128::MIN, &ZerxValue::I128(i128::MIN));
    assert_roundtrip(i128::MAX, &ZerxValue::I128(i128::MAX));
    compiled.check(&ZerxValue::I128(i128::MIN)).unwrap();
    compiled.check(&ZerxValue::I128(i128::MAX)).unwrap();
    let schema_value = schema::<i128>();
    let obj = schema_value.as_object().unwrap();
    assert_eq!(obj.get("minimum"), Some(&ZerxValue::I128(i128::MIN)));
    assert_eq!(obj.get("maximum"), Some(&ZerxValue::I128(i128::MAX)));

    macro_rules! unsigned {
        ($($ty:ty),+) => { $({
            let compiled = compile_schema::<$ty>();
            compiled.check(&ZerxValue::U64(0)).unwrap();
            compiled.check(&ZerxValue::U64(<$ty>::MAX as u64)).unwrap();
            let min = 0 as $ty;
            let max = <$ty>::MAX;
            assert_roundtrip(min, &ZerxValue::U64(0));
            assert_roundtrip(max, &ZerxValue::U64(max as u64));
            assert_conv_error::<$ty>(
                ZerxValue::I64(-1),
                ErrorCode::DESERIALIZATION_FAILED,
            );
            assert_conv_error::<$ty>(
                ZerxValue::U128(<$ty>::MAX as u128 + 1),
                ErrorCode::DESERIALIZATION_FAILED,
            );
        })+ };
    }
    unsigned!(u8, u16, u32, u64, usize);

    let compiled = compile_schema::<u128>();
    assert_roundtrip(0u128, &ZerxValue::U128(0));
    assert_roundtrip(u128::MAX, &ZerxValue::U128(u128::MAX));
    compiled.check(&ZerxValue::U128(u128::MAX)).unwrap();
    let schema_value = schema::<u128>();
    let obj = schema_value.as_object().unwrap();
    assert_eq!(obj.get("minimum"), Some(&ZerxValue::U128(0)));
    assert_eq!(obj.get("maximum"), Some(&ZerxValue::U128(u128::MAX)));
}

#[test]
fn integer_signedness_and_overflow_refusals_match_b2() {
    assert_conv_error::<u8>(ZerxValue::U64(256), ErrorCode::DESERIALIZATION_FAILED);
    assert_conv_error::<i8>(ZerxValue::I64(128), ErrorCode::DESERIALIZATION_FAILED);
    assert_conv_error::<u64>(ZerxValue::I64(-1), ErrorCode::DESERIALIZATION_FAILED);
    assert_conv_error::<i64>(
        ZerxValue::U64(9_223_372_036_854_775_808),
        ErrorCode::DESERIALIZATION_FAILED,
    );
    assert_conv_error::<u128>(ZerxValue::I128(-1), ErrorCode::DESERIALIZATION_FAILED);
    assert_conv_error::<i128>(
        ZerxValue::U128(u128::MAX),
        ErrorCode::DESERIALIZATION_FAILED,
    );
    // Integral floats remain acceptable for integer targets exactly as in B2.
    assert_eq!(i64::from_zerx(ZerxValue::F64(1.0)).unwrap(), 1);
    assert_eq!(u8::from_zerx(ZerxValue::F64(255.0)).unwrap(), 255);
    let error = i64::from_zerx(ZerxValue::F64(1.5)).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    // Integer class schemas accept integral floats exactly as zerx 3 did;
    // a fractional float reports not_integer.
    let integer_schema = compile_schema::<i64>();
    assert!(integer_schema.check(&ZerxValue::F64(1.0)).is_ok());
    assert_eq!(
        integer_schema.check(&ZerxValue::F64(1.5)).unwrap_err().code,
        ErrorCode::NOT_INTEGER
    );
    assert!(integer_schema.check(&ZerxValue::I64(1)).is_ok());
}

#[test]
fn float_exactness_narrowing_subnormals_and_signed_zero_match_b2() {
    // 2^53 and 2^24 neighbours are exact only on one side.
    assert_roundtrip(
        9_007_199_254_740_992.0_f64,
        &ZerxValue::F64(9_007_199_254_740_992.0),
    );
    let error = f64::from_zerx(ZerxValue::U64(9_007_199_254_740_993)).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    assert_eq!(
        f64::from_zerx(ZerxValue::U64(9_007_199_254_740_994)).unwrap(),
        9_007_199_254_740_994.0
    );
    assert_eq!(f64::from_zerx(ZerxValue::U64(22)).unwrap(), 22.0);
    assert_eq!(f64::from_zerx(ZerxValue::I64(22)).unwrap(), 22.0);
    assert_conv_error::<f64>(ZerxValue::U64(u64::MAX), ErrorCode::DESERIALIZATION_FAILED);

    assert_roundtrip(16_777_216.0_f32, &ZerxValue::F64(16_777_216.0));
    let error = f32::from_zerx(ZerxValue::U64(16_777_217)).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    assert_eq!(
        f32::from_zerx(ZerxValue::F64(16_777_216.0)).unwrap(),
        16_777_216.0
    );
    assert_conv_error::<f32>(ZerxValue::F64(1.0e300), ErrorCode::DESERIALIZATION_FAILED);
    // Narrowing is exact only when the widened f32 equals the source.
    assert_conv_error::<f32>(ZerxValue::F64(0.1), ErrorCode::DESERIALIZATION_FAILED);
    assert_eq!(
        f32::from_zerx(ZerxValue::F64(-0.0)).unwrap().to_bits(),
        (-0.0f32).to_bits()
    );
    assert_eq!(
        f64::from_zerx(ZerxValue::F64(-0.0)).unwrap().to_bits(),
        (-0.0f64).to_bits()
    );
    // Subnormals remain exact within each format.
    let min_subnormal = f64::from_bits(1);
    assert_roundtrip(min_subnormal, &ZerxValue::F64(min_subnormal));
    let f32_subnormal = f32::from_bits(1);
    assert_roundtrip(f32_subnormal, &ZerxValue::F64(f32_subnormal as f64));

    // Nonfinite values are refused on output and input.
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let error = value.into_zerx().unwrap_err();
        assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
        let error = value.to_zerx().unwrap_err();
        assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
        let error = f64::from_zerx(ZerxValue::F64(value)).unwrap_err();
        assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    }
    for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let error = value.into_zerx().unwrap_err();
        assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
        let error = f32::from_zerx(ZerxValue::F64(value as f64)).unwrap_err();
        assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    }
    // Float schemas admit numbers, and the float class rejects integers.
    let number_schema = compile_schema::<f64>();
    number_schema.check(&ZerxValue::U64(1)).unwrap();
    number_schema.check(&ZerxValue::I64(-1)).unwrap();
    number_schema.check(&ZerxValue::F64(1.5)).unwrap();
    assert!(number_schema.check(&ZerxValue::F64(f64::NAN)).is_err());
    assert_eq!(schema::<f32>(), schema::<f64>());
    // Schema-valid-but-unrepresentable gaps: number accepts the integers,
    // exact conversion refuses values outside each format's exact range.
    assert!(number_schema
        .check(&ZerxValue::U64(9_007_199_254_740_993))
        .is_ok());
    assert!(f64::from_zerx(ZerxValue::U64(9_007_199_254_740_993)).is_err());
    let number32_schema = compile_schema::<f32>();
    assert!(number32_schema.check(&ZerxValue::U64(16_777_217)).is_ok());
    assert!(f32::from_zerx(ZerxValue::U64(16_777_217)).is_err());
}

#[test]
fn lattice_convert_vectors_are_mirrored_through_native_conversion() {
    #[derive(Clone, Copy, Debug)]
    enum Target {
        I64,
        U64,
        U8,
        F64,
    }
    #[derive(Clone, Copy, Debug)]
    enum Converted {
        I64(i64),
        U64(u64),
        U8(u8),
        F64(f64),
    }
    fn convert(target: Target, value: ZerxValue) -> Result<Converted, ZerxError> {
        match target {
            Target::I64 => i64::from_zerx(value).map(Converted::I64),
            Target::U64 => u64::from_zerx(value).map(Converted::U64),
            Target::U8 => u8::from_zerx(value).map(Converted::U8),
            Target::F64 => f64::from_zerx(value).map(Converted::F64),
        }
    }
    fn same(actual: Converted, expected: Converted) -> bool {
        match (actual, expected) {
            (Converted::I64(a), Converted::I64(b)) => a == b,
            (Converted::U64(a), Converted::U64(b)) => a == b,
            (Converted::U8(a), Converted::U8(b)) => a == b,
            (Converted::F64(a), Converted::F64(b)) => a.to_bits() == b.to_bits(),
            _ => false,
        }
    }
    // Same inputs and expectations as the mirrored B2 vector test, driven
    // through native FromZerx; no edits to that test's cases.
    let cases: [(&str, ZerxValue, Target, Option<Converted>); 18] = [
        (
            "convert-float-int",
            ZerxValue::F64(1.0),
            Target::I64,
            Some(Converted::I64(1)),
        ),
        (
            "convert-string-int",
            ZerxValue::String("42".into()),
            Target::I64,
            None,
        ),
        (
            "convert-u64-i64",
            ZerxValue::U64(9_223_372_036_854_775_808),
            Target::I64,
            None,
        ),
        (
            "convert-neg-unsigned",
            ZerxValue::I64(-1),
            Target::U64,
            None,
        ),
        (
            "convert-fits",
            ZerxValue::U64(255),
            Target::U8,
            Some(Converted::U8(255)),
        ),
        ("convert-too-wide", ZerxValue::U64(256), Target::U8, None),
        (
            "convert-fraction",
            ZerxValue::F64(f64::from_bits(0x4036_8000_0000_0000)),
            Target::I64,
            None,
        ),
        (
            "convert-negative-float",
            ZerxValue::F64(f64::from_bits(0xbff0_0000_0000_0000)),
            Target::U64,
            None,
        ),
        (
            "convert-float-u8",
            ZerxValue::F64(f64::from_bits(0x406f_e000_0000_0000)),
            Target::U8,
            Some(Converted::U8(255)),
        ),
        (
            "convert-float-u8-over",
            ZerxValue::F64(f64::from_bits(0x4070_0000_0000_0000)),
            Target::U8,
            None,
        ),
        (
            "convert-i64-min",
            ZerxValue::F64(f64::from_bits(0xc3e0_0000_0000_0000)),
            Target::I64,
            Some(Converted::I64(i64::MIN)),
        ),
        (
            "convert-i64-over",
            ZerxValue::F64(f64::from_bits(0x43e0_0000_0000_0000)),
            Target::I64,
            None,
        ),
        (
            "convert-u64-over",
            ZerxValue::F64(f64::from_bits(0x43f0_0000_0000_0000)),
            Target::U64,
            None,
        ),
        (
            "convert-exact",
            ZerxValue::U64(9_007_199_254_740_992),
            Target::F64,
            Some(Converted::F64(9_007_199_254_740_992.0)),
        ),
        (
            "convert-rounded",
            ZerxValue::U64(9_007_199_254_740_993),
            Target::F64,
            None,
        ),
        (
            "convert-exact-above",
            ZerxValue::U64(9_007_199_254_740_994),
            Target::F64,
            Some(Converted::F64(9_007_199_254_740_994.0)),
        ),
        (
            "convert-u64-max",
            ZerxValue::U64(u64::MAX),
            Target::F64,
            None,
        ),
        (
            "convert-int-float",
            ZerxValue::U64(1),
            Target::F64,
            Some(Converted::F64(1.0)),
        ),
    ];
    for (id, value, target, expected) in cases {
        match expected {
            Some(expected) => {
                let actual =
                    convert(target, value).unwrap_or_else(|error| panic!("{id}: {error:?}"));
                assert!(same(actual, expected), "{id}: {actual:?} != {expected:?}");
            }
            None => {
                let error = convert(target, value).expect_err(id);
                assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED, "{id}");
            }
        }
    }
}

#[test]
fn containers_tuples_maps_sets_and_pointers_convert() {
    assert_roundtrip(
        vec![1_i64, 2, 3],
        &ZerxValue::Array(vec![
            ZerxValue::I64(1),
            ZerxValue::I64(2),
            ZerxValue::I64(3),
        ]),
    );
    assert_roundtrip(
        [1_u8, 2, 255],
        &ZerxValue::Array(vec![
            ZerxValue::U64(1),
            ZerxValue::U64(2),
            ZerxValue::U64(255),
        ]),
    );
    assert_roundtrip((42_i64,), &ZerxValue::Array(vec![ZerxValue::I64(42)]));
    assert_roundtrip(
        (1_i64, "two".to_owned(), true),
        &ZerxValue::Array(vec![
            ZerxValue::I64(1),
            ZerxValue::String("two".into()),
            ZerxValue::Bool(true),
        ]),
    );
    let tuple12 = (
        0_i64, 1_i64, 2_i64, 3_i64, 4_i64, 5_i64, 6_i64, 7_i64, 8_i64, 9_i64, 10_i64, 11_i64,
    );
    let expected12 = ZerxValue::Array((0..12).map(ZerxValue::I64).collect());
    assert_roundtrip(tuple12, &expected12);
    let schema12 = schema::<(i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64)>();
    let obj = schema12.as_object().unwrap();
    assert_eq!(obj.get("minItems"), Some(&ZerxValue::U64(12)));
    assert_eq!(obj.get("maxItems"), Some(&ZerxValue::U64(12)));

    // Bounded tuple lengths are part of the schema: wrong length is refused.
    let error = <(i64, i64)>::from_zerx(ZerxValue::Array(vec![ZerxValue::I64(1)])).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    let error = <[i64; 2]>::from_zerx(ZerxValue::Array(vec![ZerxValue::I64(1)])).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    let error = Vec::<i64>::from_zerx(ZerxValue::String("x".into())).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);

    let mut hash_map = HashMap::new();
    hash_map.insert("a".to_owned(), 1_i64);
    hash_map.insert("b".to_owned(), 2_i64);
    let schema_map = schema::<HashMap<String, i64>>();
    let compiled_map = compile_schema::<HashMap<String, i64>>();
    let mut expected_map = Map::new();
    expected_map.insert("a", ZerxValue::I64(1));
    expected_map.insert("b", ZerxValue::I64(2));
    compiled_map
        .check(&ZerxValue::Object(expected_map.clone()))
        .unwrap();
    let mut produced = hash_map.to_zerx().unwrap();
    let ZerxValue::Object(produced_obj) = &mut produced else {
        panic!("expected object");
    };
    // Compare independently of runtime iteration order; the document itself
    // must be deterministic and identical to the BTreeMap document.
    let a = produced_obj.remove("a").unwrap();
    let b = produced_obj.remove("b").unwrap();
    assert_eq!(a, ZerxValue::I64(1));
    assert_eq!(b, ZerxValue::I64(2));
    assert!(produced_obj.is_empty());
    assert_eq!(schema_map, schema::<BTreeMap<String, i64>>());

    let mut btree = BTreeMap::new();
    btree.insert("a".to_owned(), 1_i64);
    btree.insert("b".to_owned(), 2_i64);
    assert_roundtrip(btree, &ZerxValue::Object(expected_map));

    let set: HashSet<i64> = [3_i64, 1, 2].into_iter().collect();
    let set_schema_value = schema::<HashSet<i64>>();
    let schema_obj = set_schema_value.as_object().unwrap();
    assert_eq!(schema_obj.get("uniqueItems"), Some(&ZerxValue::Bool(true)));
    assert_eq!(set_schema_value, schema::<BTreeSet<i64>>());
    let mut set_items = Vec::new();
    let mut btree_set = BTreeSet::new();
    btree_set.insert(3_i64);
    btree_set.insert(1);
    btree_set.insert(2);
    for item in btree_set.to_zerx().unwrap().as_array().unwrap() {
        set_items.push(item.clone());
    }
    assert_eq!(
        set_items,
        vec![ZerxValue::I64(1), ZerxValue::I64(2), ZerxValue::I64(3)]
    );
    let compiled_set = compile_schema::<BTreeSet<i64>>();
    compiled_set
        .check(&ZerxValue::Array(set_items.clone()))
        .unwrap();
    assert!(compiled_set
        .check(&ZerxValue::Array(vec![
            ZerxValue::I64(1),
            ZerxValue::I64(1)
        ]))
        .is_err());
    let recovered: HashSet<i64> = match set.into_zerx().unwrap() {
        ZerxValue::Array(_) => HashSet::from_iter([1_i64, 2, 3]),
        other => panic!("unexpected {other:?}"),
    };
    assert_eq!(recovered, HashSet::from_iter([1_i64, 2, 3]));

    // Box/Rc/Arc and Cow.
    assert_roundtrip(Box::new(7_i64), &ZerxValue::I64(7));
    assert_roundtrip(
        Rc::new("shared".to_owned()),
        &ZerxValue::String("shared".into()),
    );
    assert_roundtrip(
        Arc::new(vec![1_i64]),
        &ZerxValue::Array(vec![ZerxValue::I64(1)]),
    );
    assert_roundtrip(
        Cow::<str>::Owned("owned".into()),
        &ZerxValue::String("owned".into()),
    );

    // Slices and str are borrowed-into-only: ToZerx/IntoZerx work, no owned
    // FromZerx exists (compile-time boundary, exercised by the fixture).
    let slice: &[i64] = &[1, 2];
    assert_eq!(
        slice.to_zerx().unwrap(),
        ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::I64(2)])
    );
    assert_eq!(
        (&"text").into_zerx().unwrap(),
        ZerxValue::String("text".into())
    );
    assert_eq!(schema::<[i64]>(), schema::<Vec<i64>>());
}

#[test]
fn option_standalone_and_field_hooks_are_contextual() {
    assert!(!Option::<String>::field_required());
    assert_eq!(
        <Option<String> as Describe>::field_schema(&mut DescribeContext::new()).unwrap(),
        string_schema()
    );
    let standalone = schema::<Option<String>>();
    let obj = standalone.as_object().unwrap();
    let alternatives = obj.get("anyOf").unwrap().as_array().unwrap();
    assert_eq!(alternatives.len(), 2);
    assert_eq!(alternatives[0], string_schema());
    assert_eq!(alternatives[1], null_schema());
    let compiled = compile_schema::<Option<String>>();
    compiled.check(&ZerxValue::Null).unwrap();
    compiled.check(&ZerxValue::String("x".into())).unwrap();
    assert!(compiled.check(&ZerxValue::I64(1)).is_err());

    assert_eq!(None::<String>.to_field().unwrap(), None);
    assert_eq!(
        Some("x".to_owned()).to_field().unwrap(),
        Some(ZerxValue::String("x".into()))
    );
    assert_eq!(<Option<String>>::from_absent().unwrap(), None);
    assert_eq!(Option::<String>::from_zerx(ZerxValue::Null).unwrap(), None);
    assert_eq!(
        Option::<String>::from_zerx(ZerxValue::String("x".into())).unwrap(),
        Some("x".to_owned())
    );
    // A present field null is converted through the inner type; only an inner
    // nullable type accepts it.
    let error = Option::<String>::from_field(ZerxValue::Null).unwrap_err();
    assert_eq!(error.code, ErrorCode::DESERIALIZATION_FAILED);
    assert_eq!(
        Option::<Option<String>>::from_field(ZerxValue::Null).unwrap(),
        Some(None)
    );
    // Standalone Option<Option<T>> loses Some(None) versus None.
    assert_eq!(None::<Option<String>>.to_zerx().unwrap(), ZerxValue::Null);
    assert_eq!(Some(None::<String>).to_zerx().unwrap(), ZerxValue::Null);
    assert_eq!(
        Option::<Option<String>>::from_zerx(ZerxValue::Null).unwrap(),
        None
    );
    // Aliases and fully qualified paths are the same type, no syntax detection.
    type Alias = Option<String>;
    assert_eq!(schema::<Alias>(), schema::<std::option::Option<String>>());

    // Manual field-hook override: a defaulted field with custom schema/absent
    // behavior is honored through the trait hooks, not syntax inspection.
    #[derive(Debug, PartialEq)]
    struct Overridden;
    impl Describe for Overridden {
        fn describe(ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
            ctx.describe::<String>()
        }
        fn schema_identity() -> SchemaIdentity {
            SchemaIdentity::builtin("override.test")
        }
        fn field_required() -> bool {
            false
        }
        fn field_schema(ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
            ctx.describe::<i64>()
        }
    }
    impl IntoZerx for Overridden {
        fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
            Ok(ZerxValue::String("standalone".into()))
        }
        fn to_field(self) -> Result<Option<ZerxValue>, ZerxError> {
            Ok(Some(ZerxValue::I64(5)))
        }
    }
    impl FromZerx for Overridden {
        fn from_zerx(_value: ZerxValue) -> Result<Self, ZerxError> {
            Ok(Overridden)
        }
        fn from_absent() -> Result<Self, ZerxError> {
            Ok(Overridden)
        }
    }
    assert!(!Overridden::field_required());
    assert_eq!(
        <Overridden as Describe>::field_schema(&mut DescribeContext::new()).unwrap(),
        schema::<i64>()
    );
    assert_eq!(schema::<Overridden>(), schema::<String>());
    assert_eq!(
        Overridden.into_zerx().unwrap(),
        ZerxValue::String("standalone".into())
    );
    assert_eq!(Overridden.to_field().unwrap(), Some(ZerxValue::I64(5)));
    assert_eq!(Overridden::from_absent().unwrap(), Overridden);
}

#[test]
fn vec_u8_and_bytes_are_distinct_and_bytes_moves_storage() {
    let bytes_schema_value = schema::<Vec<u8>>();
    let item = bytes_schema_value
        .as_object()
        .unwrap()
        .get("items")
        .unwrap()
        .as_object()
        .unwrap();
    assert_eq!(
        item.get("type").and_then(ZerxValue::as_str),
        Some("integer")
    );
    assert_eq!(item.get("minimum"), Some(&ZerxValue::U64(0)));
    assert_eq!(item.get("maximum"), Some(&ZerxValue::U64(255)));
    assert_eq!(
        schema::<Bytes>()
            .as_object()
            .unwrap()
            .get("format")
            .and_then(ZerxValue::as_str),
        Some("buffer")
    );
    assert_ne!(schema::<Vec<u8>>(), schema::<Bytes>());
    assert_roundtrip(Bytes::from(vec![1, 2, 3]), &ZerxValue::Bytes(vec![1, 2, 3]));
    let vec_compiled = compile_schema::<Vec<u8>>();
    vec_compiled
        .check(&ZerxValue::Array(vec![ZerxValue::U64(255)]))
        .unwrap();
    assert!(vec_compiled.check(&ZerxValue::Bytes(vec![1])).is_err());
    assert!(vec_compiled
        .check(&ZerxValue::Array(vec![ZerxValue::U64(256)]))
        .is_err());
    let bytes_compiled = compile_schema::<Bytes>();
    assert!(bytes_compiled
        .check(&ZerxValue::Array(vec![ZerxValue::U64(1)]))
        .is_err());

    // Owned Bytes moves its Vec allocation both directions.
    let backing = vec![9_u8, 8, 7, 6];
    let ptr = backing.as_ptr();
    let cap = backing.capacity();
    let native = Bytes::from_vec(backing).into_zerx().unwrap();
    let ZerxValue::Bytes(stored) = &native else {
        panic!("expected bytes");
    };
    assert_eq!(stored.as_ptr(), ptr);
    assert_eq!(stored.capacity(), cap);
    let back = Bytes::from_zerx(native).unwrap();
    assert_eq!(back.as_slice().as_ptr(), ptr);
    assert_eq!(back.into_vec().capacity(), cap);

    // String moves similarly, preserving pointer and capacity both ways.
    let mut text = String::with_capacity(64);
    text.push_str("allocation preserving text");
    let ptr = text.as_ptr();
    let cap = text.capacity();
    let native = text.into_zerx().unwrap();
    assert_eq!(native.as_str().unwrap().as_ptr(), ptr);
    let native_capacity = match &native {
        ZerxValue::String(text) => text.capacity(),
        other => panic!("expected string, got {other:?}"),
    };
    assert_eq!(native_capacity, cap);
    let back = String::from_zerx(native).unwrap();
    assert_eq!(back.as_ptr(), ptr);
    assert_eq!(back.capacity(), cap);

    // ZerxValue passes through unchanged, including nonfinite contents.
    let raw = ZerxValue::Bytes(vec![1, 2, 3]);
    let ptr = raw.as_bytes().unwrap().as_ptr();
    let passed = raw.into_zerx().unwrap();
    assert_eq!(passed.as_bytes().unwrap().as_ptr(), ptr);
    assert!(matches!(
        ZerxValue::F64(f64::NAN).into_zerx().unwrap(),
        ZerxValue::F64(value) if value.is_nan()
    ));
}

#[test]
fn sets_refuse_zerx_and_rust_equality_collisions() {
    #[derive(Clone, Debug, PartialEq, Eq, Hash)]
    struct LowerKey(String);
    impl IntoZerx for LowerKey {
        fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
            Ok(ZerxValue::String(self.0.to_ascii_lowercase()))
        }
    }
    impl ToZerx for LowerKey {
        fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
            Ok(ZerxValue::String(self.0.to_ascii_lowercase()))
        }
    }
    let mut colliding = HashSet::new();
    colliding.insert(LowerKey("A".into()));
    colliding.insert(LowerKey("a".into()));
    let error = colliding.into_zerx().unwrap_err();
    assert_eq!(error.code, ErrorCode::DUPLICATE_ITEM);

    #[derive(Clone, Debug)]
    struct CaseInsensitive(String);
    impl PartialEq for CaseInsensitive {
        fn eq(&self, other: &Self) -> bool {
            self.0.eq_ignore_ascii_case(&other.0)
        }
    }
    impl Eq for CaseInsensitive {}
    impl std::hash::Hash for CaseInsensitive {
        fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
            self.0.to_ascii_lowercase().hash(state);
        }
    }
    impl PartialOrd for CaseInsensitive {
        fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
            Some(self.cmp(other))
        }
    }
    impl Ord for CaseInsensitive {
        fn cmp(&self, other: &Self) -> std::cmp::Ordering {
            self.0
                .to_ascii_lowercase()
                .cmp(&other.0.to_ascii_lowercase())
        }
    }
    impl FromZerx for CaseInsensitive {
        fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
            String::from_zerx(value).map(CaseInsensitive)
        }
    }
    let error = HashSet::<CaseInsensitive>::from_zerx(ZerxValue::Array(vec![
        ZerxValue::String("A".into()),
        ZerxValue::String("a".into()),
    ]))
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::DUPLICATE_ITEM);
    let error = BTreeSet::<CaseInsensitive>::from_zerx(ZerxValue::Array(vec![
        ZerxValue::String("A".into()),
        ZerxValue::String("a".into()),
    ]))
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::DUPLICATE_ITEM);
}

// ---------------------------------------------------------------------------
// Ownership, borrowing and pointer identity
// ---------------------------------------------------------------------------

#[test]
fn vec_payload_moves_and_cow_and_borrowing() {
    let strings = vec!["alpha".to_owned(), "beta".to_owned()];
    let ptrs: Vec<*const u8> = strings.iter().map(|s| s.as_ptr()).collect();
    let native = strings.into_zerx().unwrap();
    let items = native.as_array().unwrap();
    assert_eq!(items[0].as_str().unwrap().as_ptr(), ptrs[0]);
    assert_eq!(items[1].as_str().unwrap().as_ptr(), ptrs[1]);

    // Vec<ZerxValue>: payload allocations move; the outer array allocation is
    // a representation change and is not claimed to be reused.
    let inner = ZerxValue::String("moved payload".into());
    let inner_ptr = inner.as_str().unwrap().as_ptr();
    let native = vec![inner].into_zerx().unwrap();
    assert_eq!(
        native.as_array().unwrap()[0].as_str().unwrap().as_ptr(),
        inner_ptr
    );

    // Borrowed conversion allocates owned output but leaves input usable.
    let original = String::from("stay usable");
    let original_ptr = original.as_ptr();
    let borrowed = (&original).into_zerx().unwrap();
    // Borrowed conversion owns cloned output, so input and output storage are
    // distinct, while the source remains usable and equal.
    assert_ne!(borrowed.as_str().unwrap().as_ptr(), original_ptr);
    assert_eq!(borrowed.as_str().unwrap(), original);
    assert_eq!(original, "stay usable");
    assert_eq!(original.as_ptr(), original_ptr);

    let borrowed_text: &str = "borrowed text";
    assert_eq!(
        borrowed_text.to_zerx().unwrap(),
        ZerxValue::String("borrowed text".into())
    );
    let numbers = [1_i64, 2_i64];
    assert_eq!(
        numbers.as_slice().to_zerx().unwrap(),
        ZerxValue::Array(vec![ZerxValue::I64(1), ZerxValue::I64(2)])
    );
    let cow = Cow::Borrowed("borrowed");
    assert_eq!(cow.to_zerx().unwrap(), ZerxValue::String("borrowed".into()));
}

#[test]
fn rc_arc_unique_moves_and_shared_copies() {
    let unique_rc = Rc::new(String::from("unique allocation"));
    let ptr = unique_rc.as_ptr();
    let native = unique_rc.into_zerx().unwrap();
    assert_eq!(native.as_str().unwrap().as_ptr(), ptr);

    let shared_rc = Rc::new(String::from("shared allocation"));
    let keep = Rc::clone(&shared_rc);
    let original_ptr = shared_rc.as_ptr();
    let native = shared_rc.into_zerx().unwrap();
    assert_ne!(native.as_str().unwrap().as_ptr(), original_ptr);
    assert_eq!(native.as_str().unwrap(), "shared allocation");
    assert_eq!(keep.as_str(), "shared allocation");

    let unique_arc = Arc::new(String::from("unique arc"));
    let ptr = unique_arc.as_ptr();
    let native = unique_arc.into_zerx().unwrap();
    assert_eq!(native.as_str().unwrap().as_ptr(), ptr);

    let shared_arc = Arc::new(String::from("shared arc"));
    let keep = Arc::clone(&shared_arc);
    let original_ptr = shared_arc.as_ptr();
    let native = shared_arc.into_zerx().unwrap();
    assert_ne!(native.as_str().unwrap().as_ptr(), original_ptr);
    assert_eq!(keep.as_str(), "shared arc");
}

#[test]
fn borrowed_serde_deserialization_stays_borrow_preserving() {
    use serde::Deserialize;
    let value = ZerxValue::String("borrowed serde".into());
    let borrowed: &str = <&str>::deserialize(&value).unwrap();
    assert_eq!(borrowed.as_ptr(), value.as_str().unwrap().as_ptr());
    let bytes_value = ZerxValue::Bytes(vec![1, 2, 3]);
    let borrowed_bytes: &[u8] = <&[u8]>::deserialize(&bytes_value).unwrap();
    assert_eq!(
        borrowed_bytes.as_ptr(),
        bytes_value.as_bytes().unwrap().as_ptr()
    );
}

// ---------------------------------------------------------------------------
// Manual description, registration, collisions and recursion depth
// ---------------------------------------------------------------------------

struct ManualNode {
    name: String,
    next: Option<Box<ManualNode>>,
}

fn manual_node_identity() -> SchemaIdentity {
    SchemaIdentity::declaration(module_path!(), "ManualNode").with_explicit_name("ManualNode")
}

impl Describe for ManualNode {
    fn describe(ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        let identity = manual_node_identity();
        ctx.register_named(identity, |ctx| {
            let name = <String as Describe>::field_schema(ctx)?;
            let next = <Option<Box<ManualNode>> as Describe>::field_schema(ctx)?;
            Ok(object_schema(
                vec![("name".into(), name), ("next".into(), next)],
                vec!["name".into()],
            ))
        })
    }

    fn schema_identity() -> SchemaIdentity {
        manual_node_identity()
    }
}

impl IntoZerx for ManualNode {
    fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
        let mut map = Map::new();
        if let Some(name) = <String as IntoZerx>::to_field(self.name)? {
            map.insert("name", name);
        }
        if let Some(next) = <Option<Box<ManualNode>> as IntoZerx>::to_field(self.next)? {
            map.insert("next", next);
        }
        Ok(ZerxValue::Object(map))
    }
}

impl ToZerx for ManualNode {
    fn to_zerx(&self) -> Result<ZerxValue, ZerxError> {
        let mut map = Map::new();
        if let Some(name) = <String as ToZerx>::to_field(&self.name)? {
            map.insert("name", name);
        }
        if let Some(next) = <Option<Box<ManualNode>> as ToZerx>::to_field(&self.next)? {
            map.insert("next", next);
        }
        Ok(ZerxValue::Object(map))
    }
}

impl FromZerx for ManualNode {
    fn from_zerx(value: ZerxValue) -> Result<Self, ZerxError> {
        let map = match value {
            ZerxValue::Object(map) => map,
            other => {
                return Err(crate::native::convert::conversion_type_error(
                    &other, "object",
                ))
            }
        };
        let mut entries = map.into_entries();
        let mut name = None;
        let mut next = None;
        for (key, item) in entries.drain(..) {
            match key.as_str() {
                "name" => {
                    name = Some(
                        <String as FromZerx>::from_field(item)
                            .map_err(|e| prepend_path(e, key.clone()))?,
                    )
                }
                "next" => {
                    next = Some(
                        <Option<Box<ManualNode>> as FromZerx>::from_field(item)
                            .map_err(|e| prepend_path(e, key.clone()))?,
                    )
                }
                _ => return Err(unknown_field_error(&key)),
            }
        }
        Ok(ManualNode {
            name: match name {
                Some(name) => name,
                None => return Err(missing_field_error("name")),
            },
            next: match next {
                Some(next) => next,
                None => <Option<Box<ManualNode>> as FromZerx>::from_absent()?,
            },
        })
    }
}

#[test]
fn manual_named_registration_supports_recursion_and_schema_for() {
    let node = ManualNode {
        name: "root".into(),
        next: Some(Box::new(ManualNode {
            name: "child".into(),
            next: None,
        })),
    };
    let described = schema_for::<ManualNode>().unwrap();
    let root = described.as_object().unwrap();
    assert_eq!(
        root.get("$ref").and_then(ZerxValue::as_str),
        Some("#/$defs/ManualNode")
    );
    let defs = root.get("$defs").unwrap().as_object().unwrap();
    assert_eq!(defs.len(), 1);
    let def = defs.get("ManualNode").unwrap().as_object().unwrap();
    let next_schema = def.get("properties").unwrap().get("next").unwrap();
    assert_eq!(
        next_schema.get("$ref").and_then(ZerxValue::as_str),
        Some("#/$defs/ManualNode")
    );
    let compiled = from_value_schema(&described).unwrap().compile().unwrap();
    let native = node.to_zerx().unwrap();
    compiled.check(&native).unwrap();
    let recovered = ManualNode::from_zerx(native.clone()).unwrap();
    assert_eq!(recovered.to_zerx().unwrap(), native);
    assert_eq!(recovered.next.unwrap().name, "child");
    assert_eq!(ManualNode::from_zerx(native).unwrap().name, "root");
}

struct ManualA;
struct ManualB;
struct CollidingPair;

fn manual_a_identity() -> SchemaIdentity {
    SchemaIdentity::declaration("test::module_a", "SameName")
}

fn manual_b_identity() -> SchemaIdentity {
    SchemaIdentity::declaration("test::module_b", "SameName")
}

impl Describe for ManualA {
    fn describe(ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        ctx.register_named(manual_a_identity(), |_| Ok(string_schema()))
    }
    fn schema_identity() -> SchemaIdentity {
        manual_a_identity()
    }
}

impl Describe for ManualB {
    fn describe(ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        ctx.register_named(manual_b_identity(), |_| Ok(boolean_schema()))
    }
    fn schema_identity() -> SchemaIdentity {
        manual_b_identity()
    }
}

impl Describe for CollidingPair {
    fn describe(ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        let first = ManualA::describe(ctx)?;
        let second = ManualB::describe(ctx)?;
        Ok(union_schema(vec![first, second], false))
    }
    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin("test.colliding_pair")
    }
}

#[test]
fn distinct_origins_with_same_public_name_report_both_and_emitted_name() {
    let error = schema_for::<CollidingPair>().unwrap_err();
    assert_eq!(error.code, ErrorCode::SCHEMA_DEFINITION_COLLISION);
    assert!(error.message.contains("SameName"), "{}", error.message);
    assert!(
        error.message.contains("test::module_a::SameName"),
        "{}",
        error.message
    );
    assert!(
        error.message.contains("test::module_b::SameName"),
        "{}",
        error.message
    );
    // Even structurally equal schemas collide: distinct declarations never
    // silently coalesce.
    fn equal_a_identity() -> SchemaIdentity {
        SchemaIdentity::declaration("test::module_a", "EqualName")
    }
    fn equal_b_identity() -> SchemaIdentity {
        SchemaIdentity::declaration("test::module_b", "EqualName")
    }
    struct EqualA;
    struct EqualB;
    struct EqualPair;
    impl Describe for EqualA {
        fn describe(ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
            ctx.register_named(equal_a_identity(), |_| Ok(string_schema()))
        }
        fn schema_identity() -> SchemaIdentity {
            equal_a_identity()
        }
    }
    impl Describe for EqualB {
        fn describe(ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
            ctx.register_named(equal_b_identity(), |_| Ok(string_schema()))
        }
        fn schema_identity() -> SchemaIdentity {
            equal_b_identity()
        }
    }
    impl Describe for EqualPair {
        fn describe(ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
            let first = EqualA::describe(ctx)?;
            let second = EqualB::describe(ctx)?;
            Ok(union_schema(vec![first, second], false))
        }
        fn schema_identity() -> SchemaIdentity {
            SchemaIdentity::builtin("test.equal_pair")
        }
    }
    let error = schema_for::<EqualPair>().unwrap_err();
    assert_eq!(error.code, ErrorCode::SCHEMA_DEFINITION_COLLISION);
    assert!(error.message.contains("EqualName"));
    assert!(error.message.contains("module_a") && error.message.contains("module_b"));
}

struct Expand;
impl Describe for Expand {
    fn describe(ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        ctx.describe::<Expand>()
    }
    fn schema_identity() -> SchemaIdentity {
        SchemaIdentity::builtin("test.expand")
    }
}

#[test]
fn expanding_nonrepeating_recursion_fails_with_depth_error() {
    let error = schema_for::<Expand>().unwrap_err();
    assert_eq!(error.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
}

#[test]
fn identity_encoding_is_length_delimited_and_pointer_escaped_once() {
    let identity = SchemaIdentity::declaration("test::m", "Page")
        .with_type_argument::<String>()
        .with_argument(ArgumentIdentity::Type(SchemaIdentity::builtin_applied(
            "vec",
            [ArgumentIdentity::Type(SchemaIdentity::declaration(
                "test::n", "Person",
            ))],
        )))
        .with_const_argument("usize:3");
    let name = identity.public_name();
    assert!(name.starts_with("Page__"));
    assert_ne!(
        name,
        identity.clone().with_type_argument::<i64>().public_name()
    );
    assert_ne!(
        name,
        identity
            .clone()
            .with_const_argument("usize:4")
            .public_name()
    );
    assert!(identity.origin().contains("test::m::Page"));
    assert_eq!(escape_pointer_token("a/b~c"), "a~1b~0c");
    assert_eq!(escape_pointer_token("a~0b"), "a~00b");

    let mut ctx = DescribeContext::new();
    let named = SchemaIdentity::declaration("test::m", "Odd").with_explicit_name("name/with~chars");
    let result = ctx.register_named(named, |_| Ok(string_schema())).unwrap();
    assert_eq!(
        result.get("$ref").and_then(ZerxValue::as_str),
        Some("#/$defs/name~1with~0chars")
    );
    let finished = ctx.finish(result).unwrap();
    let defs = finished.get("$defs").unwrap();
    assert!(defs.get("name/with~chars").is_some());
}

// ---------------------------------------------------------------------------
// Consistency helper and bounded generated matrix
// ---------------------------------------------------------------------------

#[test]
fn consistency_helper_reports_structured_stages() {
    // A type whose schema and value output disagree is reported at check.
    #[derive(Debug, PartialEq)]
    struct Lying;
    impl Describe for Lying {
        fn describe(ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
            ctx.describe::<String>()
        }
        fn schema_identity() -> SchemaIdentity {
            SchemaIdentity::builtin("test.lying")
        }
    }
    impl IntoZerx for Lying {
        fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
            Ok(ZerxValue::I64(1))
        }
    }
    impl FromZerx for Lying {
        fn from_zerx(_value: ZerxValue) -> Result<Self, ZerxError> {
            Ok(Lying)
        }
    }
    let error = consistency_check(Lying).unwrap_err();
    assert_eq!(error.stage, ConsistencyStage::Check);
    assert_eq!(error.error.code, ErrorCode::TYPE_MISMATCH);

    // Schema-valid but unrepresentable float integer fails at FromZerx.
    let error = consistency_check_value::<f64>(ZerxValue::U64(9_007_199_254_740_993)).unwrap_err();
    assert_eq!(error.stage, ConsistencyStage::FromZerx);
    assert_eq!(error.error.code, ErrorCode::DESERIALIZATION_FAILED);

    // Nonfinite float fails at IntoZerx before check.
    let error = consistency_check(f64::NAN).unwrap_err();
    assert_eq!(error.stage, ConsistencyStage::IntoZerx);

    // Nested Option loses Some(None) versus None, classified explicitly:
    // conversion succeeds but is not a lossless roundtrip.
    let recovered = consistency_check(Some(None::<String>)).unwrap();
    assert_eq!(recovered, None);
}

#[test]
fn consistency_helper_bounded_generated_matrix_and_exclusions() {
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        state.wrapping_mul(0x2545_F491_4F6C_DD1D)
    };
    for _ in 0..40 {
        let n = next() as i64;
        let signed: i64 = match next() % 5 {
            0 => i64::MIN,
            1 => i64::MAX,
            2 => 0,
            _ => n,
        };
        assert_eq!(consistency_check(signed).unwrap(), signed);

        let small_unsigned = (next() % 256) as u8;
        assert_eq!(consistency_check(small_unsigned).unwrap(), small_unsigned);
        let wide_unsigned: u64 = match next() % 4 {
            0 => u64::MAX,
            1 => 0,
            _ => next(),
        };
        assert_eq!(consistency_check(wide_unsigned).unwrap(), wide_unsigned);

        let float_bits = match next() % 4 {
            0 => (-0.0_f64).to_bits(),
            1 => 0.0_f64.to_bits(),
            2 => f64::from_bits(1).to_bits(),
            _ => (next() as i32 as f64).to_bits(),
        };
        let float = f64::from_bits(float_bits);
        let recovered = consistency_check(float).unwrap();
        assert_eq!(recovered.to_bits(), float_bits);

        let flag = next() & 1 == 0;
        assert_eq!(consistency_check(flag).unwrap(), flag);
        let text = format!("generated-{}", next() % 1000);
        assert_eq!(consistency_check(text.clone()).unwrap(), text);
        let bytes = Bytes::from(vec![(next() % 256) as u8; (next() % 5) as usize]);
        assert_eq!(consistency_check(bytes.clone()).unwrap(), bytes);
        let vec_values: Vec<i64> = (0..(next() % 4))
            .map(|i| (next() as i64) ^ (i as i64))
            .collect();
        assert_eq!(consistency_check(vec_values.clone()).unwrap(), vec_values);
        let array_values = [next() as i64, next() as i64, next() as i64];
        assert_eq!(consistency_check(array_values).unwrap(), array_values);
        let tuple = (next() as i64, text.clone(), flag);
        assert_eq!(consistency_check(tuple.clone()).unwrap(), tuple);
        let optional = if next() & 1 == 0 {
            None
        } else {
            Some(text.clone())
        };
        assert_eq!(consistency_check(optional.clone()).unwrap(), optional);
        let mut map = BTreeMap::new();
        map.insert("k1".to_owned(), next() as i64);
        map.insert("k2".to_owned(), next() as i64);
        assert_eq!(consistency_check(map.clone()).unwrap(), map);
        let mut set = BTreeSet::new();
        while set.len() < (next() % 4) as usize {
            set.insert(next() as i64);
        }
        assert_eq!(consistency_check(set.clone()).unwrap(), set);
        let fixed: [u8; 4] = [next() as u8, next() as u8, next() as u8, next() as u8];
        assert_eq!(consistency_check(fixed).unwrap(), fixed);
    }

    // Explicitly excluded families: numeric exactness failures are checked
    // separately above; set semantic collisions are refused; nested Option and
    // skipped data are documented as state-losing rather than lossless.
}

#[test]
fn tuple_arities_one_through_twelve_and_empty_containers() {
    macro_rules! tuple_case {
        (($($ty:ty),+ $(,)?), ($($val:expr),+ $(,)?)) => {{
            let value: ($($ty,)+) = ($($val,)+);
            let expected = ZerxValue::Array(vec![$(ZerxValue::from($val)),+]);
            let length = expected.as_array().unwrap().len() as u64;
            let described = schema::<($($ty,)+)>();
            let object = described.as_object().unwrap();
            assert_eq!(object.get("minItems"), Some(&ZerxValue::U64(length)));
            assert_eq!(object.get("maxItems"), Some(&ZerxValue::U64(length)));
            let compiled = compile_schema::<($($ty,)+)>();
            let native = value.into_zerx().unwrap();
            assert_eq!(native, expected);
            compiled.check(&native).unwrap();
            assert_eq!(<($($ty,)+)>::from_zerx(native).unwrap(), value);
            let mut shorter = expected.as_array().unwrap().to_vec();
            shorter.pop();
            assert!(<($($ty,)+)>::from_zerx(ZerxValue::Array(shorter)).is_err());
        }};
    }
    tuple_case!((i64,), (1_i64));
    tuple_case!((i64, i64), (1_i64, 2_i64));
    tuple_case!((i64, i64, i64), (1_i64, 2_i64, 3_i64));
    tuple_case!((i64, i64, i64, i64), (1_i64, 2_i64, 3_i64, 4_i64));
    tuple_case!(
        (i64, i64, i64, i64, i64),
        (1_i64, 2_i64, 3_i64, 4_i64, 5_i64)
    );
    tuple_case!(
        (i64, i64, i64, i64, i64, i64),
        (1_i64, 2_i64, 3_i64, 4_i64, 5_i64, 6_i64)
    );
    tuple_case!(
        (i64, i64, i64, i64, i64, i64, i64),
        (1_i64, 2_i64, 3_i64, 4_i64, 5_i64, 6_i64, 7_i64)
    );
    tuple_case!(
        (i64, i64, i64, i64, i64, i64, i64, i64),
        (1_i64, 2_i64, 3_i64, 4_i64, 5_i64, 6_i64, 7_i64, 8_i64)
    );
    tuple_case!(
        (i64, i64, i64, i64, i64, i64, i64, i64, i64),
        (1_i64, 2_i64, 3_i64, 4_i64, 5_i64, 6_i64, 7_i64, 8_i64, 9_i64)
    );
    tuple_case!(
        (i64, i64, i64, i64, i64, i64, i64, i64, i64, i64),
        (1_i64, 2_i64, 3_i64, 4_i64, 5_i64, 6_i64, 7_i64, 8_i64, 9_i64, 10_i64)
    );
    tuple_case!(
        (i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64),
        (1_i64, 2_i64, 3_i64, 4_i64, 5_i64, 6_i64, 7_i64, 8_i64, 9_i64, 10_i64, 11_i64)
    );
    tuple_case!(
        (i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64, i64),
        (1_i64, 2_i64, 3_i64, 4_i64, 5_i64, 6_i64, 7_i64, 8_i64, 9_i64, 10_i64, 11_i64, 12_i64)
    );

    // Empty containers still have valid, compile-checked schemas and values.
    assert_roundtrip(Vec::<i64>::new(), &ZerxValue::Array(vec![]));
    assert_roundtrip([0_i64; 0], &ZerxValue::Array(vec![]));
    assert_roundtrip(
        HashMap::<String, i64>::new(),
        &ZerxValue::Object(Map::new()),
    );
    assert_roundtrip(
        BTreeMap::<String, i64>::new(),
        &ZerxValue::Object(Map::new()),
    );
    assert_roundtrip(HashSet::<i64>::new(), &ZerxValue::Array(vec![]));
    assert_roundtrip(BTreeSet::<i64>::new(), &ZerxValue::Array(vec![]));
    let empty_array_schema = schema::<[i64; 0]>();
    let empty_array_obj = empty_array_schema.as_object().unwrap();
    assert_eq!(empty_array_obj.get("minItems"), Some(&ZerxValue::U64(0)));
    assert_eq!(empty_array_obj.get("maxItems"), Some(&ZerxValue::U64(0)));
    assert!(compile_schema::<[i64; 0]>()
        .check(&ZerxValue::Array(vec![ZerxValue::I64(1)]))
        .is_err());
    assert_eq!(schema::<()>(), null_schema());

    // Wrong-kind refusals across the remaining built-in families.
    assert_conv_error::<i64>(ZerxValue::Bool(true), ErrorCode::DESERIALIZATION_FAILED);
    assert_conv_error::<u16>(
        ZerxValue::String("1".into()),
        ErrorCode::DESERIALIZATION_FAILED,
    );
    assert_conv_error::<f64>(
        ZerxValue::String("1.0".into()),
        ErrorCode::DESERIALIZATION_FAILED,
    );
    assert_conv_error::<f32>(ZerxValue::Bool(false), ErrorCode::DESERIALIZATION_FAILED);
    assert_conv_error::<char>(ZerxValue::I64(64), ErrorCode::DESERIALIZATION_FAILED);
    assert_conv_error::<String>(ZerxValue::I64(1), ErrorCode::DESERIALIZATION_FAILED);
    assert_conv_error::<Vec<i64>>(
        ZerxValue::Object(Map::new()),
        ErrorCode::DESERIALIZATION_FAILED,
    );
    assert_conv_error::<[i64; 2]>(ZerxValue::Bool(true), ErrorCode::DESERIALIZATION_FAILED);
    assert_conv_error::<HashMap<String, i64>>(
        ZerxValue::Array(vec![]),
        ErrorCode::DESERIALIZATION_FAILED,
    );
    assert_conv_error::<BTreeSet<i64>>(
        ZerxValue::Object(Map::new()),
        ErrorCode::DESERIALIZATION_FAILED,
    );
    assert_conv_error::<Box<i64>>(ZerxValue::Bool(true), ErrorCode::DESERIALIZATION_FAILED);
    assert_conv_error::<Rc<i64>>(ZerxValue::Bool(true), ErrorCode::DESERIALIZATION_FAILED);
    assert_conv_error::<Arc<i64>>(ZerxValue::Bool(true), ErrorCode::DESERIALIZATION_FAILED);
    assert_conv_error::<Option<String>>(ZerxValue::I64(1), ErrorCode::DESERIALIZATION_FAILED);
    assert_conv_error::<Bytes>(ZerxValue::I64(1), ErrorCode::DESERIALIZATION_FAILED);
}

#[test]
fn zerx_value_describes_any_and_preserves_every_variant() {
    assert_eq!(schema_for::<ZerxValue>().unwrap(), any_schema());
    let mut object = Map::new();
    object.insert("key", ZerxValue::Null);
    let values = vec![
        ZerxValue::Null,
        ZerxValue::Bool(true),
        ZerxValue::I64(-1),
        ZerxValue::U64(1),
        ZerxValue::I128(-2),
        ZerxValue::U128(2),
        ZerxValue::F64(-0.0),
        ZerxValue::String("text".into()),
        ZerxValue::Bytes(vec![1, 2, 3]),
        ZerxValue::Array(vec![ZerxValue::Bool(false)]),
        ZerxValue::Object(object),
    ];
    let compiled = compile_schema::<ZerxValue>();
    for value in values {
        let cloned = value.clone();
        assert_eq!(value.to_zerx().unwrap(), cloned);
        let passed = cloned.into_zerx().unwrap();
        assert!(passed.is_identical(&value));
        compiled.check(&passed).unwrap();
        let back = ZerxValue::from_zerx(passed).unwrap();
        assert!(back.is_identical(&value));
    }
}

#[test]
fn consistency_helper_reports_describe_import_and_compile_stages() {
    #[derive(Debug, PartialEq)]
    struct DescribeFailure;
    impl Describe for DescribeFailure {
        fn describe(_ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
            Err(ZerxError::new(
                ErrorCode::new("test_describe"),
                "describe failed",
            ))
        }
        fn schema_identity() -> SchemaIdentity {
            SchemaIdentity::builtin("test.describe_failure")
        }
    }
    impl IntoZerx for DescribeFailure {
        fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
            Ok(ZerxValue::Null)
        }
    }
    impl FromZerx for DescribeFailure {
        fn from_zerx(_value: ZerxValue) -> Result<Self, ZerxError> {
            Ok(DescribeFailure)
        }
    }
    let error = consistency_check(DescribeFailure).unwrap_err();
    assert_eq!(error.stage, ConsistencyStage::Describe);
    assert_eq!(error.error.code, ErrorCode::new("test_describe"));

    #[derive(Debug, PartialEq)]
    struct ImportFailure;
    impl Describe for ImportFailure {
        fn describe(_ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
            let mut map = Map::new();
            map.insert("type", ZerxValue::String("not-a-json-schema-type".into()));
            Ok(ZerxValue::Object(map))
        }
        fn schema_identity() -> SchemaIdentity {
            SchemaIdentity::builtin("test.import_failure")
        }
    }
    impl IntoZerx for ImportFailure {
        fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
            Ok(ZerxValue::Null)
        }
    }
    impl FromZerx for ImportFailure {
        fn from_zerx(_value: ZerxValue) -> Result<Self, ZerxError> {
            Ok(ImportFailure)
        }
    }
    let error = consistency_check(ImportFailure).unwrap_err();
    assert_eq!(error.stage, ConsistencyStage::Import);

    #[derive(Debug, PartialEq)]
    struct CompileFailure;
    impl Describe for CompileFailure {
        fn describe(_ctx: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
            let mut map = Map::new();
            let mut defs = Map::new();
            let mut cycle = Map::new();
            cycle.insert("$ref", ZerxValue::String("#/$defs/loop".into()));
            defs.insert("loop", ZerxValue::Object(cycle));
            map.insert("$defs", ZerxValue::Object(defs));
            map.insert("$ref", ZerxValue::String("#/$defs/loop".into()));
            Ok(ZerxValue::Object(map))
        }
        fn schema_identity() -> SchemaIdentity {
            SchemaIdentity::builtin("test.compile_failure")
        }
    }
    impl IntoZerx for CompileFailure {
        fn into_zerx(self) -> Result<ZerxValue, ZerxError> {
            Ok(ZerxValue::Null)
        }
    }
    impl FromZerx for CompileFailure {
        fn from_zerx(_value: ZerxValue) -> Result<Self, ZerxError> {
            Ok(CompileFailure)
        }
    }
    let error = consistency_check(CompileFailure).unwrap_err();
    assert_eq!(error.stage, ConsistencyStage::Compile);
    assert_eq!(error.error.code, ErrorCode::NON_PROGRESS_CYCLE);
}

#[test]
fn map_documents_are_object_extras_without_record_format() {
    for schema_value in [
        schema::<HashMap<String, i64>>(),
        schema::<BTreeMap<String, i64>>(),
    ] {
        let map_obj = schema_value.as_object().expect("map document object");
        assert_eq!(map_obj.len(), 2, "map document has only type and extras");
        assert_eq!(
            map_obj.get("type"),
            Some(&ZerxValue::String("object".to_string()))
        );
        assert_eq!(
            map_obj.get("additionalProperties"),
            Some(&schema::<i64>()),
            "map values keep the described element schema"
        );
        assert!(map_obj.get("format").is_none());
        assert!(map_obj.get("properties").is_none());
    }
    assert_eq!(
        schema::<HashMap<String, i64>>(),
        schema::<BTreeMap<String, i64>>()
    );

    let map_schema_value = schema::<HashMap<String, i64>>();
    let compiled = compile_schema::<HashMap<String, i64>>();
    let mut good = Map::new();
    good.insert("a".to_string(), ZerxValue::I64(1));
    compiled.check(&ZerxValue::Object(good.clone())).unwrap();
    let mut bad = Map::new();
    bad.insert("a".to_string(), ZerxValue::String("x".to_string()));
    assert!(compiled.check(&ZerxValue::Object(bad)).is_err());

    // A consumer vocabulary that excludes the `record` format still admits
    // the described map document; map semantics live on object extras alone.
    let vocabulary = crate::vocabulary::Vocabulary::standard()
        .restrict_formats(["json"])
        .unwrap();
    let restricted = from_value_schema_with(
        &map_schema_value,
        &ImportOptions {
            strip_unknown: false,
            vocabulary,
        },
    )
    .unwrap()
    .compile()
    .unwrap();
    restricted.check(&ZerxValue::Object(good)).unwrap();
}
