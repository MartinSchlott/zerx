#![allow(dead_code)]
fn require<T: zerx::IntoZerx>() {}
fn check() { require::<zerx::Ignored>(); }
