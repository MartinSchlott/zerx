#![allow(dead_code)]
#[derive(zerx::Zerx)]
#[zerx(tag = "kind")]
enum Bad { A(i64, i64), B }
