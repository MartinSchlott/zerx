#![allow(dead_code)]
#[derive(zerx::Zerx)]
struct Bad { a: i64, #[zerx(rename = "a")] b: i64 }
