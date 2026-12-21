#![allow(dead_code)]
#[derive(zerx::Zerx)]
struct Bad { #[zerx(schema = some_schema)] value: i64 }
