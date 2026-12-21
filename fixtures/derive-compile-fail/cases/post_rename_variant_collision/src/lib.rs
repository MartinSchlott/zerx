#![allow(dead_code)]
#[derive(zerx::Zerx)]
enum Bad { #[zerx(rename = "x")] A, #[zerx(rename = "x")] B }
