#![allow(dead_code)]
#[derive(zerx::Zerx)]
struct Bad<'a> { text: &'a str }

fn require<T: zerx::FromZerx>() {}
fn check() { require::<Bad<'static>>(); }
