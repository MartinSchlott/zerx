#![allow(dead_code)]
#[derive(zerx::Zerx)]
struct Bad { #[zerx(serde, schema = some_schema, skip)] value: i64 }
