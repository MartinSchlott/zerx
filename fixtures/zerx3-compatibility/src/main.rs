#![allow(clippy::result_large_err)]
//! Differential fixture: zerx 3 oracle versus zerx 4.
//!
//! Expected observations are the pinned oracle's behavior, not the official
//! suite's `valid` flags. A schema refused by old is skipped here (retained
//! 4-only schemas are covered by unit tests); an old-accepted schema must load,
//! validate, parse, validate Lua and export alike.

use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

mod corpus;

const ORACLE_HEAD: &str = "a8d824ca82f98c65e56db32530ab84bbd90ef3e8";

fn main() {
    if let Err(msg) = run() {
        eprintln!("zerx3 compatibility fixture failed:\n{msg}");
        std::process::exit(1);
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("fixture lives below repository root")
        .to_path_buf()
}

fn verify_oracle() -> Result<(), String> {
    let oracle = repo_root().join(".worktrees/zerx3-oracle");
    if !oracle.join("Cargo.toml").is_file() {
        return Err(format!(
            "missing pinned oracle checkout at {}; run fixtures/zerx3-compatibility/prepare-oracle.sh to create a detached worktree at {ORACLE_HEAD}",
            oracle.display()
        ));
    }
    let out = Command::new("git")
        .args(["-C", oracle.to_str().unwrap(), "rev-parse", "HEAD"])
        .output()
        .map_err(|e| format!("cannot inspect oracle HEAD: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "oracle git rev-parse failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let head = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if head != ORACLE_HEAD {
        return Err(format!(
            "oracle HEAD is {head}, expected exact commit {ORACLE_HEAD}"
        ));
    }
    let status = Command::new("git")
        .args([
            "-C",
            oracle.to_str().unwrap(),
            "status",
            "--porcelain",
            "--untracked-files=all",
        ])
        .output()
        .map_err(|e| format!("cannot inspect oracle status: {e}"))?;
    if !status.status.success() || !status.stdout.is_empty() {
        return Err("oracle worktree must be clean and read-only".to_owned());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Representation-preserving tags
// ---------------------------------------------------------------------------

fn tag_old(v: &zerx3::ZerxValue) -> Value {
    match v {
        zerx3::ZerxValue::Null => json!({"t":"null"}),
        zerx3::ZerxValue::Bool(b) => json!({"t":"bool","v":b}),
        zerx3::ZerxValue::I64(n) => json!({"t":"i64","v":n.to_string()}),
        zerx3::ZerxValue::U64(n) => json!({"t":"u64","v":n.to_string()}),
        zerx3::ZerxValue::I128(n) => json!({"t":"i128","v":n.to_string()}),
        zerx3::ZerxValue::U128(n) => json!({"t":"u128","v":n.to_string()}),
        zerx3::ZerxValue::F64(n) => json!({"t":"f64","bits":format!("{:016x}", n.to_bits())}),
        zerx3::ZerxValue::String(s) => json!({"t":"str","v":s}),
        zerx3::ZerxValue::Bytes(b) => json!({"t":"bytes","v":b}),
        zerx3::ZerxValue::Array(a) => {
            let mut tagged = Vec::with_capacity(a.len());
            for item in a {
                tagged.push(tag_old(item));
            }
            json!({"t":"array","v":tagged})
        }
        zerx3::ZerxValue::Object(map) => {
            let mut entries = Vec::new();
            for (k, v) in map.iter() {
                entries.push(json!([k, tag_old(v)]));
            }
            json!({"t":"object","v":entries})
        }
    }
}

fn tag_new(v: &zerx4::ZerxValue) -> Value {
    match v {
        zerx4::ZerxValue::Null => json!({"t":"null"}),
        zerx4::ZerxValue::Bool(b) => json!({"t":"bool","v":b}),
        zerx4::ZerxValue::I64(n) => json!({"t":"i64","v":n.to_string()}),
        zerx4::ZerxValue::U64(n) => json!({"t":"u64","v":n.to_string()}),
        zerx4::ZerxValue::I128(n) => json!({"t":"i128","v":n.to_string()}),
        zerx4::ZerxValue::U128(n) => json!({"t":"u128","v":n.to_string()}),
        zerx4::ZerxValue::F64(n) => json!({"t":"f64","bits":format!("{:016x}", n.to_bits())}),
        zerx4::ZerxValue::String(s) => json!({"t":"str","v":s}),
        zerx4::ZerxValue::Bytes(b) => json!({"t":"bytes","v":b}),
        zerx4::ZerxValue::Array(a) => {
            let mut tagged = Vec::with_capacity(a.len());
            for item in a {
                tagged.push(tag_new(item));
            }
            json!({"t":"array","v":tagged})
        }
        zerx4::ZerxValue::Object(map) => {
            let mut entries = Vec::new();
            for (k, v) in map.iter() {
                entries.push(json!([k, tag_new(v)]));
            }
            json!({"t":"object","v":entries})
        }
    }
}

fn canonical_json(v: &Value) -> Value {
    match v {
        Value::Null => json!({"t":"null"}),
        Value::Bool(b) => json!({"t":"bool","v":b}),
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                json!({"t":"u64","v":u.to_string()})
            } else if let Some(i) = n.as_i64() {
                json!({"t":"i64","v":i.to_string()})
            } else if let Some(f) = n.as_f64() {
                json!({"t":"f64","bits":format!("{:016x}", f.to_bits())})
            } else {
                json!({"t":"number_text","v":n.to_string()})
            }
        }
        Value::String(s) => json!({"t":"str","v":s}),
        Value::Array(a) => {
            json!({"t":"array","v":a.iter().map(canonical_json).collect::<Vec<_>>()})
        }
        Value::Object(m) => {
            let mut entries: Vec<(&String, &Value)> = m.iter().collect();
            entries.sort_by(|a, b| a.0.cmp(b.0));
            json!({"t":"object","v":entries.into_iter().map(|(k,v)| json!([k, canonical_json(v)])).collect::<Vec<_>>()})
        }
    }
}

/// A value tree built directly as both versions' ZerxValue, so bytes, integer
/// widths and signed zero never pass through JSON.
#[derive(Clone, Debug)]
enum Val {
    Null,
    Bool(bool),
    I64(i64),
    U64(u64),
    I128(i128),
    U128(u128),
    F64(f64),
    Str(String),
    Bytes(Vec<u8>),
    Array(Vec<Val>),
    Object(Vec<(String, Val)>),
}

impl Val {
    fn to_old(&self) -> zerx3::ZerxValue {
        match self {
            Val::Null => zerx3::ZerxValue::Null,
            Val::Bool(b) => zerx3::ZerxValue::Bool(*b),
            Val::I64(n) => zerx3::ZerxValue::I64(*n),
            Val::U64(n) => zerx3::ZerxValue::U64(*n),
            Val::I128(n) => zerx3::ZerxValue::I128(*n),
            Val::U128(n) => zerx3::ZerxValue::U128(*n),
            Val::F64(n) => zerx3::ZerxValue::F64(*n),
            Val::Str(s) => zerx3::ZerxValue::String(s.clone()),
            Val::Bytes(b) => zerx3::ZerxValue::Bytes(b.clone()),
            Val::Array(a) => zerx3::ZerxValue::Array(a.iter().map(Val::to_old).collect()),
            Val::Object(o) => {
                let mut map = zerx3::Map::new();
                for (k, v) in o {
                    map.insert(k.clone(), v.to_old());
                }
                zerx3::ZerxValue::Object(map)
            }
        }
    }
    fn to_new(&self) -> zerx4::ZerxValue {
        match self {
            Val::Null => zerx4::ZerxValue::Null,
            Val::Bool(b) => zerx4::ZerxValue::Bool(*b),
            Val::I64(n) => zerx4::ZerxValue::I64(*n),
            Val::U64(n) => zerx4::ZerxValue::U64(*n),
            Val::I128(n) => zerx4::ZerxValue::I128(*n),
            Val::U128(n) => zerx4::ZerxValue::U128(*n),
            Val::F64(n) => zerx4::ZerxValue::F64(*n),
            Val::Str(s) => zerx4::ZerxValue::String(s.clone()),
            Val::Bytes(b) => zerx4::ZerxValue::Bytes(b.clone()),
            Val::Array(a) => zerx4::ZerxValue::Array(a.iter().map(Val::to_new).collect()),
            Val::Object(o) => {
                let mut map = zerx4::Map::new();
                for (k, v) in o {
                    map.insert(k.clone(), v.to_new());
                }
                zerx4::ZerxValue::Object(map)
            }
        }
    }
}

fn val_from_json(v: &Value) -> Val {
    if let Some(o) = v.as_object() {
        if let Some(tag) = o.get("$tag").and_then(Value::as_str) {
            return match tag {
                "null" => Val::Null,
                "bool" => Val::Bool(o["v"].as_bool().unwrap()),
                "i64" => Val::I64(o["v"].as_i64().unwrap()),
                "u64" => Val::U64(o["v"].as_u64().unwrap()),
                "i128" => Val::I128(o["v"].as_str().unwrap().parse().unwrap()),
                "u128" => Val::U128(o["v"].as_str().unwrap().parse().unwrap()),
                "f64" => Val::F64(f64::from_bits(
                    u64::from_str_radix(o["bits"].as_str().unwrap(), 16).unwrap(),
                )),
                "str" => Val::Str(o["v"].as_str().unwrap().to_owned()),
                "bytes" => Val::Bytes(
                    o["v"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|x| x.as_u64().unwrap() as u8)
                        .collect(),
                ),
                "array" => Val::Array(
                    o["v"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(val_from_json)
                        .collect(),
                ),
                "object" => Val::Object(
                    o["v"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|pair| {
                            (
                                pair[0].as_str().unwrap().to_owned(),
                                val_from_json(&pair[1]),
                            )
                        })
                        .collect(),
                ),
                other => panic!("unknown value tag {other}"),
            };
        }
    }
    match v {
        Value::Null => Val::Null,
        Value::Bool(b) => Val::Bool(*b),
        Value::Number(n) => {
            if let Some(u) = n.as_u64() {
                Val::U64(u)
            } else if let Some(i) = n.as_i64() {
                Val::I64(i)
            } else {
                Val::F64(n.as_f64().unwrap())
            }
        }
        Value::String(s) => Val::Str(s.clone()),
        Value::Array(a) => Val::Array(a.iter().map(val_from_json).collect()),
        Value::Object(m) => Val::Object(
            m.iter()
                .map(|(k, v)| (k.clone(), val_from_json(v)))
                .collect(),
        ),
    }
}

fn lua_from_val(v: &Val) -> zerx3::LuaValue {
    fn one(v: &Val) -> zerx3::LuaValue {
        match v {
            Val::Null => zerx3::LuaValue::Nil,
            Val::Bool(b) => zerx3::LuaValue::Boolean(*b),
            Val::I64(n) => zerx3::LuaValue::Integer(*n),
            Val::U64(n) => {
                if *n <= i64::MAX as u64 {
                    zerx3::LuaValue::Integer(*n as i64)
                } else {
                    zerx3::LuaValue::Float(*n as f64)
                }
            }
            Val::I128(n) => {
                if *n >= i64::MIN as i128 && *n <= i64::MAX as i128 {
                    zerx3::LuaValue::Integer(*n as i64)
                } else {
                    zerx3::LuaValue::Float(*n as f64)
                }
            }
            Val::U128(n) => {
                if *n <= i64::MAX as u128 {
                    zerx3::LuaValue::Integer(*n as i64)
                } else {
                    zerx3::LuaValue::Float(*n as f64)
                }
            }
            Val::F64(f) => zerx3::LuaValue::Float(*f),
            Val::Str(s) => zerx3::LuaValue::Bytes(s.as_bytes().to_vec()),
            Val::Bytes(b) => zerx3::LuaValue::Bytes(b.clone()),
            Val::Array(items) => zerx3::LuaValue::Table(zerx3::LuaTable {
                array: items.iter().map(one).collect(),
                hash: Vec::new(),
            }),
            Val::Object(entries) => zerx3::LuaValue::Table(zerx3::LuaTable {
                array: Vec::new(),
                hash: entries
                    .iter()
                    .map(|(k, v)| (zerx3::LuaValue::Bytes(k.as_bytes().to_vec()), one(v)))
                    .collect(),
            }),
        }
    }
    // Strings are Lua byte strings, so a table object/array key uses bytes too.
    one(v)
}

fn lua_from_val_new(v: &Val) -> zerx4::LuaValue {
    fn one(v: &Val) -> zerx4::LuaValue {
        match v {
            Val::Null => zerx4::LuaValue::Nil,
            Val::Bool(b) => zerx4::LuaValue::Boolean(*b),
            Val::I64(n) => zerx4::LuaValue::Integer(*n),
            Val::U64(n) => {
                if *n <= i64::MAX as u64 {
                    zerx4::LuaValue::Integer(*n as i64)
                } else {
                    zerx4::LuaValue::Float(*n as f64)
                }
            }
            Val::I128(n) => {
                if *n >= i64::MIN as i128 && *n <= i64::MAX as i128 {
                    zerx4::LuaValue::Integer(*n as i64)
                } else {
                    zerx4::LuaValue::Float(*n as f64)
                }
            }
            Val::U128(n) => {
                if *n <= i64::MAX as u128 {
                    zerx4::LuaValue::Integer(*n as i64)
                } else {
                    zerx4::LuaValue::Float(*n as f64)
                }
            }
            Val::F64(f) => zerx4::LuaValue::Float(*f),
            Val::Str(s) => zerx4::LuaValue::Bytes(s.as_bytes().to_vec()),
            Val::Bytes(b) => zerx4::LuaValue::Bytes(b.clone()),
            Val::Array(items) => zerx4::LuaValue::Table(zerx4::LuaTable {
                array: items.iter().map(one).collect(),
                hash: Vec::new(),
            }),
            Val::Object(entries) => zerx4::LuaValue::Table(zerx4::LuaTable {
                array: Vec::new(),
                hash: entries
                    .iter()
                    .map(|(k, v)| (zerx4::LuaValue::Bytes(k.as_bytes().to_vec()), one(v)))
                    .collect(),
            }),
        }
    }
    one(v)
}

// ---------------------------------------------------------------------------
// Comparison
// ---------------------------------------------------------------------------

fn allowed_difference(
    case_id: &str,
    field: &str,
    old: &Value,
    new: &Value,
) -> Option<&'static str> {
    // Allowed differences are not wildcards: case id, field, and the concrete
    // old and new shapes (including error code and path) must all match.
    if field == "validate" && case_id == "input_depth_100_accept" {
        // Old counted reference transitions toward depth and refused; retained
        // 4 counts input containers independently and returns the tagged object.
        let new_ok_object = new
            .as_object()
            .is_some_and(|m| m.len() == 1 && m.contains_key("ok"))
            && new.pointer("/ok/t").and_then(Value::as_str) == Some("object");
        if old.pointer("/error/code").and_then(Value::as_str) == Some("parse_depth_exceeded")
            && new_ok_object
        {
            return Some(
                "old_reference_depth_boundary: retained 4 counts input containers independently of reference/applicator transitions",
            );
        }
    }
    if field == "validate" && case_id == "input_depth_101_refuse" {
        // Retained 4 must still refuse the 101-container recursive value with
        // the same code and path shape the corpus observes.
        let expected_path = json!(vec!["next"; 100]);
        if old.pointer("/error/code").and_then(Value::as_str) == Some("parse_depth_exceeded")
            && new.pointer("/error/code").and_then(Value::as_str) == Some("parse_depth_exceeded")
            && new.pointer("/error/path") == Some(&expected_path)
        {
            return Some(
                "old_reference_depth_boundary: retained 4 counts input containers independently of reference/applicator transitions",
            );
        }
    }
    if field == "compile"
        && case_id == "old::json_schema::invalid_discriminated_union_exports_false"
        && old.get("ok").and_then(Value::as_str) == Some("old builder accepted")
        && new.pointer("/error/code").and_then(Value::as_str) == Some("invalid_discriminated_union")
        && new.pointer("/error/path") == Some(&json!(["discriminator"]))
    {
        return Some(
            "old_invalid_builder_compile_distinction: retained 4 compile-time diagnostics reject structurally invalid discriminated unions instead of old false export",
        );
    }
    if field == "export"
        && case_id == "old::types::literal_matching_bytes"
        && old == &json!({"t":"bool","v":false})
        && new.pointer("/export_error/code").and_then(Value::as_str) == Some("export_unsupported")
        && new.pointer("/export_error/path") == Some(&json!(["const"]))
    {
        return Some(
            "literal_bytes_json_export_refusal: retained lossless export rejects bytes literal instead of old false projection",
        );
    }
    None
}

struct Report {
    case_id: String,
    field: String,
    old: Value,
    new: Value,
}

struct Harness {
    accepted_old: usize,
    compared: usize,
    allowed: BTreeMap<String, usize>,
    failures: Vec<Report>,
}

impl Harness {
    fn new() -> Self {
        Harness {
            accepted_old: 0,
            compared: 0,
            allowed: BTreeMap::new(),
            failures: Vec::new(),
        }
    }

    fn compare(&mut self, case_id: &str, field: &str, old: Value, new: Value) {
        if old == new {
            return;
        }
        if let Some(reason) = allowed_difference(case_id, field, &old, &new) {
            *self.allowed.entry(reason.to_owned()).or_default() += 1;
            return;
        }
        self.failures.push(Report {
            case_id: case_id.to_owned(),
            field: field.to_owned(),
            old,
            new,
        });
    }

    fn diff_schema(
        &mut self,
        case_id: &str,
        old_schema: zerx3::Schema,
        new_schema: zerx4::CompiledSchema,
    ) {
        self.accepted_old += 1;
        self.compared += 1;
        let old_export = canonical_json(&old_schema.to_json_schema());
        let new_export = match new_schema.to_json_schema() {
            Ok(v) => canonical_json(&v),
            Err(e) => json!({"export_error": e.to_json()}),
        };
        self.compare(case_id, "export", old_export, new_export);
    }

    fn diff_value(
        &mut self,
        case_id: &str,
        old_schema: &zerx3::Schema,
        new_schema: &zerx4::CompiledSchema,
        value: &Val,
    ) {
        let old_value = value.to_old();
        let old_result = old_schema.validate(&old_value);
        let new_result = new_schema.validate(&value.to_new());
        self.compare(
            case_id,
            "validate",
            match old_result {
                Ok(v) => json!({"ok": tag_old(&v)}),
                Err(e) => json!({"error": e.to_json()}),
            },
            match new_result {
                Ok(v) => json!({"ok": tag_new(&v)}),
                Err(e) => json!({"error": e.to_json()}),
            },
        );
        // New parse must agree with new validate for this same direct input.
        let parsed = new_schema.parse(value.to_new());
        let validated = new_schema.validate(&value.to_new());
        self.compare(
            &format!("{case_id}#new-parse"),
            "validate_parse_agreement",
            match validated {
                Ok(v) => json!({"ok": tag_new(&v)}),
                Err(e) => json!({"error": e.to_json()}),
            },
            match parsed {
                Ok(v) => json!({"ok": tag_new(&v)}),
                Err(e) => json!({"error": e.to_json()}),
            },
        );
        // Lua trees are built on both sides from the same logical input.
        let old_lua = lua_from_val(value);
        let new_lua = lua_from_val_new(value);
        let old_lua_result = old_schema.validate_lua(&old_lua);
        let new_lua_result = new_schema.validate_lua(&new_lua);
        self.compare(
            &format!("{case_id}#lua"),
            "validate_lua",
            match old_lua_result {
                Ok(v) => json!({"ok": tag_old(&v)}),
                Err(e) => json!({"error": e.to_json()}),
            },
            match &new_lua_result {
                Ok(v) => json!({"ok": tag_new(v)}),
                Err(e) => json!({"error": e.to_json()}),
            },
        );
        self.compare(
            &format!("{case_id}#lua#new-parse"),
            "lua_validate_parse_agreement",
            match &new_lua_result {
                Ok(v) => json!({"ok": tag_new(v)}),
                Err(e) => json!({"error": e.to_json()}),
            },
            match &new_lua_result {
                Ok(v) => {
                    let reparsed = new_schema.parse(v.clone());
                    match reparsed {
                        Ok(p) => json!({"ok": tag_new(&p)}),
                        Err(e) => json!({"error": e.to_json()}),
                    }
                }
                Err(e) => json!({"error": e.to_json()}),
            },
        );
    }
}

fn import_pair(
    schema: &Value,
    case_id: &str,
    harness: &mut Harness,
) -> Option<(zerx3::Schema, zerx4::CompiledSchema)> {
    let old = zerx3::from_json_schema(schema);
    let new = zerx4::from_json_schema(schema).and_then(|s| s.compile());
    match (old, new) {
        (Err(_), _) => {
            // Old refusal is handled by retained 4-only unit tests.
            None
        }
        (Ok(_), Err(e)) => {
            harness.failures.push(Report {
                case_id: case_id.to_owned(),
                field: "load".to_owned(),
                old: json!({"ok": "old accepted"}),
                new: json!({"error": e.to_json()}),
            });
            None
        }
        (Ok(old), Ok(new)) => Some((old, new)),
    }
}

// ---------------------------------------------------------------------------
// Official suite subset
// ---------------------------------------------------------------------------

fn collect_json_files(
    dir: &Path,
    base: &Path,
    out: &mut Vec<(String, PathBuf)>,
) -> Result<(), String> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| format!("cannot read {}: {e}", dir.display()))?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let path = entry.path();
        if path.is_dir() {
            collect_json_files(&path, base, out)?;
        } else if path.extension().and_then(|s| s.to_str()) == Some("json") {
            let rel = path
                .strip_prefix(base)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

fn run_official(harness: &mut Harness) -> Result<(), String> {
    let root = repo_root().join("fixtures/zerx3-compatibility/vendor/json-schema-suite/tests");
    let mut files = Vec::new();
    collect_json_files(&root, &root, &mut files)?;
    for (rel, path) in files {
        let text = fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let groups: Value = serde_json::from_str(&text).map_err(|e| format!("{rel}: {e}"))?;
        let groups = groups
            .as_array()
            .ok_or_else(|| format!("{rel}: root is not an array"))?;
        for (gi, group) in groups.iter().enumerate() {
            let schema = &group["schema"];
            let case_prefix = format!("{rel}:{gi}");
            let pair = import_pair(schema, &case_prefix, harness);
            let Some((old_schema, new_schema)) = pair else {
                continue;
            };
            for (ti, test) in group["tests"].as_array().unwrap().iter().enumerate() {
                let case_id = format!("{case_prefix}:{ti}");
                let val = val_from_json(&test["data"]);
                harness.diff_schema(&case_id, old_schema.clone(), new_schema.clone());
                harness.diff_value(&case_id, &old_schema, &new_schema, &val);
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Explicit cases: named acceptance cases + old import corpus
// ---------------------------------------------------------------------------

struct Case {
    id: String,
    schema: Value,
    values: Vec<Val>,
}

fn named_cases() -> Vec<Case> {
    let mut cases = Vec::new();
    let buffer_roundtrip = json!({
        "type": "object",
        "properties": {"b": {"type": "string", "format": "buffer"}},
        "required": ["b"],
        "additionalProperties": false
    });
    cases.push(Case {
        id: "buffer_object_field_export_roundtrip".into(),
        schema: buffer_roundtrip,
        values: vec![
            Val::Object(vec![("b".into(), Val::Bytes(vec![0, 255, 1]))]),
            Val::Object(vec![("b".into(), Val::Str("not bytes".into()))]),
        ],
    });
    cases.push(Case {
        id: "unique_integer_float_duplicate".into(),
        schema: json!({"type":"array","uniqueItems":true}),
        values: vec![Val::Array(vec![Val::F64(1.0), Val::I64(1)])],
    });
    let big = 9_007_199_254_740_993i64;
    cases.push(Case {
        id: "unique_adjacent_large_integers".into(),
        schema: json!({"type":"array","uniqueItems":true}),
        values: vec![
            Val::Array(vec![Val::I64(big), Val::I64(big + 1)]),
            Val::Array(vec![Val::I64(big), Val::U64((big + 1) as u64)]),
            Val::Array(vec![Val::I64(big), Val::U64(big as u64)]),
            Val::Array(vec![Val::I64(big), Val::I64(big)]),
        ],
    });
    cases.push(Case {
        id: "enum_diagnostic_wording".into(),
        schema: json!({"type":"string","enum":["a","b"]}),
        values: vec![Val::Str("c".into())],
    });
    cases.push(Case {
        id: "int_integral_float".into(),
        schema: json!({"type":"integer"}),
        values: vec![Val::F64(1.0), Val::F64(1.5), Val::I64(-2)],
    });
    cases.push(Case {
        id: "literal_integer_float_membership".into(),
        schema: json!({"enum":[1, 2.0, "a"]}),
        values: vec![
            Val::F64(1.0),
            Val::I64(2),
            Val::Str("a".into()),
            Val::F64(3.0),
        ],
    });
    cases.push(Case {
        id: "discriminator_integral_float".into(),
        schema: json!({
            "oneOf": [
                {"type":"object","properties":{"kind":{"const":1},"a":{"type":"string"}},"required":["kind","a"],"additionalProperties":false},
                {"type":"object","properties":{"kind":{"const":2},"b":{"type":"string"}},"required":["kind","b"],"additionalProperties":false}
            ],
            "discriminator": {"propertyName":"kind"}
        }),
        values: vec![
            Val::Object(vec![("kind".into(), Val::F64(1.0)), ("a".into(), Val::Str("x".into()))]),
            Val::Object(vec![("kind".into(), Val::I64(2)), ("b".into(), Val::Str("y".into()))]),
        ],
    });
    cases.push(Case {
        id: "defaulted_builder_absent_and_invalid_absent".into(),
        schema: json!({"type":"object","properties":{"n":{"type":"integer","default":1}},"additionalProperties":false}),
        values: vec![
            Val::Object(vec![]),
            Val::Object(vec![("n".into(), Val::I64(2))]),
        ],
    });
    cases.push(Case {
        id: "open_array_export".into(),
        schema: json!({"type":"array"}),
        values: vec![Val::Array(vec![Val::I64(1), Val::Str("x".into())])],
    });
    cases.push(Case {
        id: "closed_prefix_items_tuple".into(),
        schema: json!({
            "type":"array","prefixItems":[{"type":"string"},{"type":"integer"}],
            "items":false,"minItems":2,"maxItems":2
        }),
        values: vec![
            Val::Array(vec![Val::Str("x".into()), Val::I64(1)]),
            Val::Array(vec![Val::Str("x".into())]),
            Val::Array(vec![Val::Str("x".into()), Val::I64(1), Val::Null]),
        ],
    });
    cases.push(Case {
        id: "format_markers_and_legacy_formats".into(),
        schema: json!({
            "type":"object",
            "properties":{
                "buffer":{"type":"string","format":"buffer"},
                "uri":{"type":"string","format":"uri"},
                "url":{"type":"string","format":"url"},
                "json":{"format":"json"},
                "jsonschema":{"type":"object","format":"jsonschema"},
                "record":{"type":"object","format":"record","properties":{},"additionalProperties":{"type":"integer"}},
                "unknown_format":{"type":"string","format":"x-unknown"},
                "email_annotation":{"type":"string","format":"email"},
                "uuid_annotation":{"format":"uuid"}
            },
            "additionalProperties": false
        }),
        values: vec![
            Val::Object(vec![
                ("buffer".into(), Val::Bytes(vec![1, 2])),
                ("uri".into(), Val::Str("https://example.com/a".into())),
                ("url".into(), Val::Str("https://example.com".into())),
                ("json".into(), Val::Array(vec![Val::I64(1)])),
                ("jsonschema".into(), Val::Object(vec![])),
                ("record".into(), Val::Object(vec![("k".into(), Val::I64(1))])),
                ("unknown_format".into(), Val::Str("anything".into())),
                ("email_annotation".into(), Val::Str("not-an-email".into())),
                ("uuid_annotation".into(), Val::Str("not-a-uuid".into())),
            ]),
            Val::Object(vec![("buffer".into(), Val::Str("not bytes".into()))]),
            Val::Object(vec![("email_annotation".into(), Val::Str("bad".into()))]),
        ],
    });
    cases
}

fn run_named(harness: &mut Harness) -> Result<(), String> {
    for case in named_cases() {
        let Some((old_schema, new_schema)) = import_pair(&case.schema, &case.id, harness) else {
            continue;
        };
        harness.diff_schema(&case.id, old_schema.clone(), new_schema.clone());
        for (i, value) in case.values.iter().enumerate() {
            harness.diff_value(
                &format!("{}:{}", case.id, i),
                &old_schema,
                &new_schema,
                value,
            );
        }
    }
    Ok(())
}

fn run() -> Result<(), String> {
    verify_oracle()?;
    let mut harness = Harness::new();
    run_official(&mut harness)?;
    run_named(&mut harness)?;
    corpus::run_import_corpus(&mut harness);
    corpus::run_strip_import_corpus(&mut harness);
    corpus::run_builder_corpus(&mut harness);
    corpus::run_generated_matrix(&mut harness);
    corpus::run_lua_corpus(&mut harness);
    corpus::run_refusal_parity()?;
    corpus::run_new_only_checks()?;

    if harness.failures.is_empty() {
        println!(
            "zerx3 compatibility: {} old-accepted schemas, {} comparisons, {} allowed differences",
            harness.accepted_old,
            harness.compared,
            harness.allowed.values().sum::<usize>()
        );
        for (reason, count) in &harness.allowed {
            println!("  allowed ({count}): {reason}");
        }
        return Ok(());
    }
    let mut msg = format!(
        "{} mismatches across {} old-accepted schemas ({} allowed differences):\n",
        harness.failures.len(),
        harness.accepted_old,
        harness.allowed.values().sum::<usize>()
    );
    for (n, f) in harness.failures.iter().take(80).enumerate() {
        msg.push_str(&format!(
            "\n{}. {} [{}]\n  old: {}\n  new: {}\n",
            n + 1,
            f.case_id,
            f.field,
            f.old,
            f.new
        ));
    }
    if harness.failures.len() > 80 {
        msg.push_str(&format!(
            "\n... {} more mismatches\n",
            harness.failures.len() - 80
        ));
    }
    Err(msg)
}

#[allow(dead_code)]
fn _ensure_map_used(_: &Map<String, Value>) {}
