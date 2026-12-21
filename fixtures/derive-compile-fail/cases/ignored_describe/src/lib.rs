#![allow(dead_code)]
fn require<T: zerx::Describe>() {}
fn check() { require::<zerx::Ignored>(); }
