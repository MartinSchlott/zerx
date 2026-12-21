use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Case {
    name: &'static str,
    expected: &'static [&'static str],
}

const CASES: &[Case] = &[
    Case {
        name: "borrowed_slice_reference_from",
        expected: &["FromZerx", "trait bound"],
    },
    Case {
        name: "borrowed_reference_from",
        expected: &["FromZerx", "trait bound"],
    },
    Case {
        name: "unknown_option",
        expected: &["unknown zerx option"],
    },
    Case {
        name: "duplicate_option",
        expected: &["duplicate zerx option"],
    },
    Case {
        name: "empty_option",
        expected: &["must not be empty"],
    },
    Case {
        name: "bad_rename_all",
        expected: &["unsupported rename_all"],
    },
    Case {
        name: "invalid_placement",
        expected: &["not valid"],
    },
    Case {
        name: "tag_tuple_variant",
        expected: &["internally tagged enum supports only unit and named-field variants"],
    },
    Case {
        name: "tag_newtype_variant",
        expected: &["internally tagged enum supports only unit and named-field variants"],
    },
    Case {
        name: "tag_property_collision",
        expected: &["collides with internal tag property"],
    },
    Case {
        name: "post_rename_field_collision",
        expected: &["duplicate field name"],
    },
    Case {
        name: "post_rename_variant_collision",
        expected: &["duplicate variant name"],
    },
    Case {
        name: "adapter_missing_schema",
        expected: &["adapter field requires"],
    },
    Case {
        name: "adapter_schema_without_serde",
        expected: &["requires the `serde` adapter flag"],
    },
    Case {
        name: "adapter_with_skip",
        expected: &["cannot be combined with `skip`"],
    },
    Case {
        name: "all_skipped_enum",
        expected: &["all enum variants are skipped"],
    },
    Case {
        name: "empty_enum",
        expected: &["at least one variant"],
    },
    Case {
        name: "unsupported_union",
        expected: &["does not support union"],
    },
    Case {
        name: "borrowed_str_from",
        expected: &["FromZerx", "trait bound"],
    },
    Case {
        name: "borrowed_slice_from",
        expected: &["FromZerx", "trait bound"],
    },
    Case {
        name: "ignored_describe",
        expected: &["Ignored", "Describe"],
    },
    Case {
        name: "ignored_into",
        expected: &["Ignored", "IntoZerx"],
    },
    Case {
        name: "ignored_to",
        expected: &["Ignored", "ToZerx"],
    },
];

fn cargo_command() -> std::ffi::OsString {
    env::var_os("CARGO").unwrap_or_else(|| std::ffi::OsString::from("cargo"))
}

fn resolution_failure(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    [
        "failed to resolve",
        "failed to select a version",
        "no matching package",
        "failed to load source",
        "failed to download",
        "could not connect",
        "network failure",
        "requires network access",
        "offline mode",
        "no such file or directory",
        "cargo metadata",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn run_case(root: &Path, case: &Case) -> Result<(), String> {
    let manifest = root.join("cases").join(case.name).join("Cargo.toml");
    if !manifest.is_file() {
        return Err(format!("missing fixture manifest {}", manifest.display()));
    }
    let metadata = Command::new(cargo_command())
        .arg("metadata")
        .arg("--offline")
        .arg("--format-version=1")
        .arg("--manifest-path")
        .arg(&manifest)
        .output()
        .map_err(|error| format!("could not run cargo metadata: {error}"))?;
    if !metadata.status.success() {
        return Err(format!(
            "dependency resolution preflight failed (must not satisfy a negative case):\n{}{}",
            String::from_utf8_lossy(&metadata.stdout),
            String::from_utf8_lossy(&metadata.stderr)
        ));
    }
    let output = Command::new(cargo_command())
        .arg("check")
        .arg("--offline")
        .arg("--message-format=short")
        .arg("--manifest-path")
        .arg(&manifest)
        .output()
        .map_err(|error| format!("could not run cargo check: {error}"))?;
    if output.status.success() {
        return Err("fixture compiled successfully; negative case must fail".to_owned());
    }
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if resolution_failure(&combined) {
        return Err(format!(
            "resolution/toolchain failure must not satisfy a negative case:\n{combined}"
        ));
    }
    for expected in case.expected {
        if !combined.contains(expected) {
            return Err(format!(
                "missing expected diagnostic `{expected}`; output was:\n{combined}"
            ));
        }
    }
    Ok(())
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let mut failures = 0usize;
    for case in CASES {
        match run_case(&root, case) {
            Ok(()) => println!("PASS compile-fail {}", case.name),
            Err(error) => {
                failures += 1;
                eprintln!("FAIL compile-fail {}: {error}", case.name);
            }
        }
    }
    if failures > 0 {
        eprintln!("{failures} compile-fail fixture(s) failed");
        std::process::exit(1);
    }
    println!(
        "all {} compile-fail fixtures produced their expected diagnostics",
        CASES.len()
    );
}
