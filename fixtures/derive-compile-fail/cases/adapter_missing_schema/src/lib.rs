#![allow(dead_code)]
#[derive(zerx::Zerx)]
struct Bad { #[zerx(serde)] value: i64 }
