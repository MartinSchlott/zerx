#![allow(dead_code)]
fn require<T: zerx::FromZerx>() {}
fn check() { require::<&'static [i64]>(); }
