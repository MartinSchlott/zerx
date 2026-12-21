#![allow(dead_code)]
#[derive(zerx::Zerx)]
#[zerx(tag = "kind")]
enum Bad { A { kind: String }, B }
