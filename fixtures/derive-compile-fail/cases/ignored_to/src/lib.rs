#![allow(dead_code)]
fn require<T: zerx::ToZerx>() {}
fn check() { require::<zerx::Ignored>(); }
