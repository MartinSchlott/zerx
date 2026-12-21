#![allow(dead_code)]
#[derive(zerx::Zerx)]
struct Bad<'a> { numbers: &'a [i64] }

fn require<T: zerx::FromZerx>() {}
fn check() { require::<Bad<'static>>(); }
