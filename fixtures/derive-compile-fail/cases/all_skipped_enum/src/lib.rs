#![allow(dead_code)]
#[derive(zerx::Zerx)]
enum Bad { #[zerx(skip)] A, #[zerx(skip)] B(i64) }
