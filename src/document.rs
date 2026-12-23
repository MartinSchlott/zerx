// ZerxError is intentionally structured for rich diagnostics; boxing it
// everywhere would worsen ergonomics for callers who always handle the Ok path.
#![allow(clippy::result_large_err)]

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::compiled::{
    bound_from_zerx, first_duplicate, CompiledExtras, CompiledRest, CompiledSchema, Node, NodeId,
    NodeKind,
};
use crate::schema::{
    ArrayRest, DiscriminatorState, Modify, Schema, SchemaKind, Validator,
    MAX_IMPORT_DOCUMENT_DEPTH, MAX_PARSE_DEPTH,
};
use crate::types;
use crate::vocabulary::{type_bit_of_value, BuiltinFormat, Vocabulary};
use crate::{ErrorCode, Map, ZerxError, ZerxValue};

pub const DRAFT_2020_12: &str = "https://json-schema.org/draft/2020-12/schema";

#[derive(Clone, Debug, Default)]
pub struct ExportOptions {
    pub dialect: Option<String>,
}

/// Import-time options. `strip_unknown` is a caller-only parse disposition and
/// is never serialized into a schema document.
#[derive(Clone, Debug)]
pub struct ImportOptions {
    pub strip_unknown: bool,
    pub vocabulary: Vocabulary,
}

impl Default for ImportOptions {
    fn default() -> Self {
        ImportOptions {
            strip_unknown: false,
            vocabulary: Vocabulary::standard(),
        }
    }
}

impl ErrorCode {
    pub const IMPORT_UNSUPPORTED: ErrorCode = ErrorCode::new("import_unsupported");
    pub const IMPORT_MALFORMED: ErrorCode = ErrorCode::new("import_malformed");
    pub const EXPORT_UNSUPPORTED: ErrorCode = ErrorCode::new("export_unsupported");
}

// ---------------------------------------------------------------------------
// Validator native contributions and reserved export keys
// ---------------------------------------------------------------------------

const RESERVED: &[&str] = &[
    "type",
    "properties",
    "required",
    "additionalProperties",
    "items",
    "prefixItems",
    "minItems",
    "maxItems",
    "anyOf",
    "oneOf",
    "discriminator",
    "const",
    "enum",
    "$ref",
    "$defs",
    "$schema",
    "format",
    "contentMediaType",
    "minLength",
    "maxLength",
    "pattern",
    "minimum",
    "maximum",
    "description",
    "default",
    "examples",
    "deprecated",
    "readOnly",
    "writeOnly",
    "title",
    "allOf",
    "not",
    "if",
    "then",
    "else",
    "$dynamicRef",
    "exclusiveMinimum",
    "exclusiveMaximum",
    "multipleOf",
    "contains",
    "minContains",
    "maxContains",
    "uniqueItems",
    "unevaluatedItems",
    "patternProperties",
    "propertyNames",
    "dependentRequired",
    "dependentSchemas",
    "minProperties",
    "maxProperties",
    "unevaluatedProperties",
];

fn is_reserved(key: &str) -> bool {
    RESERVED.contains(&key)
}

// Validator contributions may add constraint keywords (for example minimum,
// format, minLength), but never structural schema keys or reference machinery.
fn is_validator_reserved(key: &str) -> bool {
    key.starts_with('$')
        || matches!(
            key,
            "type"
                | "nullable"
                | "properties"
                | "required"
                | "additionalProperties"
                | "items"
                | "prefixItems"
                | "anyOf"
                | "oneOf"
                | "discriminator"
                | "enum"
                | "const"
        )
}

fn json_contribution_to_zerx(value: &serde_json::Value) -> Result<ZerxValue, ZerxError> {
    Ok(match value {
        serde_json::Value::Null => ZerxValue::Null,
        serde_json::Value::Bool(b) => ZerxValue::Bool(*b),
        serde_json::Value::Number(n) => crate::numeric::json_number_to_zerx(n)?,
        serde_json::Value::String(s) => ZerxValue::String(s.clone()),
        serde_json::Value::Array(items) => ZerxValue::Array(
            items
                .iter()
                .map(json_contribution_to_zerx)
                .collect::<Result<_, _>>()?,
        ),
        serde_json::Value::Object(map) => {
            let mut out = Map::new();
            for (key, item) in map {
                out.insert(key.clone(), json_contribution_to_zerx(item)?);
            }
            ZerxValue::Object(out)
        }
    })
}

fn validator_contributions(
    validator: &Arc<dyn Validator>,
) -> Result<Option<Vec<(String, ZerxValue)>>, ZerxError> {
    if let Some(native) = validator.native_schema() {
        return match native {
            ZerxValue::Object(map) => Ok(Some(
                map.iter()
                    .map(|(key, value)| (key.to_owned(), value.clone()))
                    .collect(),
            )),
            // A native contribution that is not a keyword map cannot be
            // merged without narrowing silently; fail closed instead.
            _ => Ok(None),
        };
    }
    Ok(Some(
        validator
            .json_schema()
            .into_iter()
            .map(|(key, value)| Ok((key, json_contribution_to_zerx(&value)?)))
            .collect::<Result<_, ZerxError>>()?,
    ))
}

fn fail_closed() -> ZerxValue {
    ZerxValue::Bool(false)
}

fn tighter_numeric(existing: &ZerxValue, new: &ZerxValue, prefer_larger: bool) -> Option<bool> {
    // Returns Some(true) when the new contribution is at least as tight and
    // should replace the existing one, Some(false) when existing wins, and
    // None when the values cannot be ordered (export fails closed).
    match types::compare_numeric(new, existing)? {
        std::cmp::Ordering::Greater => Some(prefer_larger),
        std::cmp::Ordering::Less => Some(!prefer_larger),
        std::cmp::Ordering::Equal => Some(false),
    }
}

fn merge_contribution(map: &mut Map, key: String, value: ZerxValue) -> Result<bool, ZerxError> {
    // Reserved structural/annotation keys never come from a validator
    // contribution; a malformed contribution fails closed.
    if is_validator_reserved(&key) {
        // Base structure owns reserved keys; an IntValidator fragment's
        // `type: integer` is redundant with the integer base and does not make
        // the export unrepresentable.
        return Ok(true);
    }
    if let Some(existing) = map.get(&key).cloned() {
        match key.as_str() {
            "minLength" | "minItems" | "minimum" => {
                return match tighter_numeric(&existing, &value, true) {
                    Some(true) => {
                        map.insert(key, value);
                        Ok(true)
                    }
                    Some(false) => Ok(true),
                    None => Ok(false),
                };
            }
            "maxLength" | "maxItems" | "maximum" => {
                return match tighter_numeric(&existing, &value, false) {
                    Some(true) => {
                        map.insert(key, value);
                        Ok(true)
                    }
                    Some(false) => Ok(true),
                    None => Ok(false),
                };
            }
            "uniqueItems" => {
                if matches!(value, ZerxValue::Bool(true)) {
                    map.insert(key, value);
                }
                return Ok(true);
            }
            _ => {
                if types::literal_eq(&existing, &value) {
                    return Ok(true);
                }
                return Ok(false);
            }
        }
    }
    match key.as_str() {
        "uniqueItems" if !matches!(value, ZerxValue::Bool(true)) => Ok(true),
        _ => {
            map.insert(key, value);
            Ok(true)
        }
    }
}

// ---------------------------------------------------------------------------
// Native document export
// ---------------------------------------------------------------------------

fn escape_pointer_segment(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

fn ref_string(name: &str) -> String {
    format!("#/$defs/{}", escape_pointer_segment(name))
}

fn export_child_ids(node: &Node) -> Vec<NodeId> {
    let mut out = Vec::new();
    match &node.kind {
        NodeKind::Object(obj) => {
            for (_, id) in &obj.shape {
                out.push(*id);
            }
            if let CompiledExtras::Schema(id) = obj.extras {
                out.push(id);
            }
        }
        NodeKind::Array(array) => {
            out.extend(array.prefix.iter().copied());
            if let CompiledRest::Schema(id) = array.rest {
                out.push(id);
            }
        }
        NodeKind::Record(id) => out.push(*id),
        NodeKind::Tuple(items) => out.extend(items.iter().copied()),
        NodeKind::Union(variants) | NodeKind::OneOf(variants) => {
            out.extend(variants.iter().copied());
        }
        NodeKind::DiscriminatedUnion(body) => out.extend(body.variants.iter().copied()),
        _ => {}
    }
    out
}

fn base_export_map(
    arena: &crate::compiled::Arena,
    node: &Node,
    mut children: std::vec::IntoIter<ZerxValue>,
    def_names: &HashMap<NodeId, String>,
) -> Result<Map, ZerxError> {
    let child = |children: &mut std::vec::IntoIter<ZerxValue>| {
        children.next().expect("compiled export child value")
    };
    let mut m = Map::new();
    match &node.kind {
        NodeKind::Any => {}
        NodeKind::String => {
            m.insert("type", ZerxValue::String("string".into()));
        }
        NodeKind::Number {
            integer,
            float_only,
        } => {
            m.insert(
                "type",
                ZerxValue::String(if *integer { "integer" } else { "number" }.into()),
            );
            if *float_only {
                m.insert("format", ZerxValue::String("float".into()));
            }
        }
        NodeKind::Boolean => {
            m.insert("type", ZerxValue::String("boolean".into()));
        }
        NodeKind::Enum(values) => {
            m.insert(
                "enum",
                ZerxValue::Array(
                    values
                        .iter()
                        .map(|s| ZerxValue::String(s.clone()))
                        .collect(),
                ),
            );
        }
        NodeKind::Null => {
            m.insert("type", ZerxValue::String("null".into()));
        }
        NodeKind::Object(obj) => {
            m.insert("type", ZerxValue::String("object".into()));
            let mut props = Map::new();
            let mut required = Vec::new();
            for (name, id) in &obj.shape {
                props.insert(name.clone(), child(&mut children));
                let field = &arena.nodes[*id].modifiers;
                let is_required = field.required
                    || (!obj.all_optional && !field.optional && field.default.is_none());
                if is_required {
                    required.push(ZerxValue::String(name.clone()));
                }
            }
            m.insert("properties", ZerxValue::Object(props));
            if !required.is_empty() {
                m.insert("required", ZerxValue::Array(required));
            }
            let extra = match &obj.extras {
                CompiledExtras::Closed => ZerxValue::Bool(false),
                CompiledExtras::Open => ZerxValue::Bool(true),
                CompiledExtras::Schema(_) => child(&mut children),
            };
            m.insert("additionalProperties", extra);
        }
        NodeKind::Array(array) => {
            m.insert("type", ZerxValue::String("array".into()));
            if !array.prefix.is_empty() {
                m.insert(
                    "prefixItems",
                    ZerxValue::Array(
                        array
                            .prefix
                            .iter()
                            .map(|_| child(&mut children))
                            .collect::<Vec<_>>(),
                    ),
                );
            }
            let rest = match &array.rest {
                CompiledRest::Closed => ZerxValue::Bool(false),
                // Old exporter emits the empty schema for an open array tail.
                CompiledRest::Open => ZerxValue::Object(Map::new()),
                CompiledRest::Schema(_) => child(&mut children),
            };
            m.insert("items", rest);
        }
        NodeKind::Record(_inner) => {
            m.insert("type", ZerxValue::String("object".into()));
            m.insert("format", ZerxValue::String("record".into()));
            m.insert("properties", ZerxValue::Object(Map::new()));
            let extra = child(&mut children);
            let extra = match extra {
                ZerxValue::Object(ref map) if map.is_empty() => ZerxValue::Bool(true),
                other => other,
            };
            m.insert("additionalProperties", extra);
        }
        NodeKind::Tuple(items) => {
            m.insert("type", ZerxValue::String("array".into()));
            m.insert(
                "prefixItems",
                ZerxValue::Array(
                    items
                        .iter()
                        .map(|_| child(&mut children))
                        .collect::<Vec<_>>(),
                ),
            );
            m.insert("items", ZerxValue::Bool(false));
            m.insert("minItems", ZerxValue::U64(items.len() as u64));
            m.insert("maxItems", ZerxValue::U64(items.len() as u64));
        }
        NodeKind::Union(variants) => {
            m.insert(
                "anyOf",
                ZerxValue::Array(
                    variants
                        .iter()
                        .map(|_| child(&mut children))
                        .collect::<Vec<_>>(),
                ),
            );
        }
        NodeKind::OneOf(variants) => {
            m.insert(
                "oneOf",
                ZerxValue::Array(
                    variants
                        .iter()
                        .map(|_| child(&mut children))
                        .collect::<Vec<_>>(),
                ),
            );
        }
        NodeKind::DiscriminatedUnion(body) => {
            m.insert(
                "oneOf",
                ZerxValue::Array(
                    body.variants
                        .iter()
                        .map(|_| child(&mut children))
                        .collect::<Vec<_>>(),
                ),
            );
            let mut disc = Map::new();
            disc.insert("propertyName", ZerxValue::String(body.key.clone()));
            m.insert("discriminator", ZerxValue::Object(disc));
        }
        NodeKind::Literal(value) => {
            m.insert("const", value.clone());
        }
        NodeKind::Buffer => {
            m.insert("type", ZerxValue::String("string".into()));
            m.insert("format", ZerxValue::String("buffer".into()));
        }
        NodeKind::Uri => {
            m.insert("type", ZerxValue::String("string".into()));
            m.insert("format", ZerxValue::String("uri".into()));
        }
        NodeKind::Url => {
            m.insert("type", ZerxValue::String("string".into()));
            m.insert("format", ZerxValue::String("url".into()));
        }
        NodeKind::Json => {
            m.insert("format", ZerxValue::String("json".into()));
        }
        NodeKind::JsonSchema => {
            m.insert("type", ZerxValue::String("object".into()));
            m.insert("format", ZerxValue::String("jsonschema".into()));
        }
        NodeKind::Ref(target) => {
            let name = def_names
                .get(target)
                .cloned()
                .or_else(|| arena.def_name(*target).map(str::to_owned))
                .expect("compiled refs always target a named definition");
            m.insert("$ref", ZerxValue::String(ref_string(&name)));
        }
    }
    Ok(m)
}

fn finish_export_value(
    arena: &crate::compiled::Arena,
    node: &Node,
    mut m: Map,
    dialect: Option<&str>,
) -> Result<ZerxValue, ZerxError> {
    // Validators contribute scalar/container constraints; any unresolvable
    // collision or accepts-nothing validator fails closed to `false`.
    let mut failed = false;
    for validator in &node.validators {
        if validator.accepts_nothing() {
            failed = true;
            break;
        }
        let Some(contributions) = validator_contributions(validator)? else {
            failed = true;
            break;
        };
        for (key, value) in contributions {
            if !merge_contribution(&mut m, key, value)? {
                failed = true;
                break;
            }
        }
        if failed {
            break;
        }
    }

    let mods = &node.modifiers;
    let mut result = if failed {
        fail_closed()
    } else {
        if let Some(desc) = &mods.description {
            m.insert("description", ZerxValue::String(desc.clone()));
        }
        if let Some(title) = &mods.title {
            m.insert("title", ZerxValue::String(title.clone()));
        }
        if let Some(default) = &mods.default {
            m.insert("default", default.clone());
        }
        if !mods.examples.is_empty() {
            m.insert("examples", ZerxValue::Array(mods.examples.clone()));
        }
        if mods.deprecated {
            m.insert("deprecated", ZerxValue::Bool(true));
        }
        if mods.read_only {
            m.insert("readOnly", ZerxValue::Bool(true));
        }
        if mods.write_only {
            m.insert("writeOnly", ZerxValue::Bool(true));
        }
        if let Some(mime) = &mods.mime {
            m.insert("contentMediaType", ZerxValue::String(mime.clone()));
        }
        if let Some(format) = &mods.format {
            let base_format = m.get("format").and_then(ZerxValue::as_str);
            let base_is_marker = base_format.is_some_and(|b| {
                matches!(
                    b,
                    "buffer" | "record" | "json" | "jsonschema" | "uri" | "url" | "float"
                )
            });
            // An annotation-only format imposes no runtime check, so dropping
            // it when a validator or marker already owns the `format` key
            // preserves every runtime constraint in an expressible document.
            // A checked format modifier that differs from another checked
            // format has no single-key representation and stays fail-closed.
            let annotation_only = match arena.vocabulary.format_entry(format.as_str()) {
                // An unregistered format is accepted permissively and carries
                // no runtime check, like an annotation-only builtin.
                None => true,
                Some(entry) => entry.builtin == BuiltinFormat::None && entry.check.is_none(),
            };
            match base_format {
                Some(existing) if existing == format => {}
                Some(_) if base_is_marker => {
                    // Base marker kinds own their format annotation; builder
                    // format is either the same marker or a non-enforcing
                    // annotation that must not overwrite it.
                }
                Some(_) if annotation_only => {
                    // Old precedence semantics: a validator-contributed
                    // format owns the key and an annotation modifier is dropped.
                }
                Some(_) => {
                    failed = true;
                }
                None => {
                    m.insert("format", ZerxValue::String(format.clone()));
                }
            }
        }
        if failed {
            fail_closed()
        } else {
            for (key, value) in mods.meta.iter() {
                if is_reserved(key) || m.get(key).is_some() {
                    continue;
                }
                m.insert(key.to_owned(), value.clone());
            }
            ZerxValue::Object(m)
        }
    };

    // Keep nullable fidelity for Any/Json as well as constrained nodes; a
    // nullable Any/Json is still a distinct modifier-bearing schema and its
    // wrapper re-imports to the same nullable node (native fixpoint). Null
    // itself is unchanged because its bare type marker already admits null.
    let nullable_applies = mods.nullable && !matches!(node.kind, NodeKind::Null);
    result = if nullable_applies {
        let mut null_schema = Map::new();
        null_schema.insert("type", ZerxValue::String("null".into()));
        let null_doc = ZerxValue::Object(null_schema);
        if matches!(result, ZerxValue::Bool(false)) {
            // A nullable fail-closed node still accepts null. Emitting plain
            // `false` would lose that, so the faithful representable document
            // is the null-only schema.
            null_doc
        } else {
            let mut wrapper = Map::new();
            wrapper.insert("anyOf", ZerxValue::Array(vec![result, null_doc]));
            ZerxValue::Object(wrapper)
        }
    } else {
        result
    };

    if let Some(dialect) = dialect {
        if let ZerxValue::Object(ref mut map) = result {
            map.insert("$schema", ZerxValue::String(dialect.to_owned()));
        }
    }
    Ok(result)
}

fn export_node_value(
    arena: &crate::compiled::Arena,
    id: NodeId,
    dialect: Option<&str>,
    def_names: &HashMap<NodeId, String>,
) -> Result<ZerxValue, ZerxError> {
    enum Frame {
        Enter(NodeId),
        Finish(NodeId),
    }
    let mut stack: Vec<Frame> = vec![Frame::Enter(id)];
    let mut results: Vec<ZerxValue> = Vec::new();
    while let Some(frame) = stack.pop() {
        match frame {
            Frame::Enter(id) => {
                let node = arena.node(id);
                let children = export_child_ids(node);
                stack.push(Frame::Finish(id));
                for child in children.into_iter().rev() {
                    stack.push(Frame::Enter(child));
                }
            }
            Frame::Finish(id) => {
                let node = arena.node(id);
                let count = export_child_ids(node).len();
                let start = results.len().saturating_sub(count);
                let values: Vec<ZerxValue> = results.drain(start..).collect();
                let base = base_export_map(arena, node, values.into_iter(), def_names)?;
                let value = finish_export_value(arena, node, base, dialect)?;
                results.push(value);
            }
        }
    }
    results.pop().ok_or_else(|| {
        ZerxError::new(
            ErrorCode::EXPORT_UNSUPPORTED,
            "native schema export produced no root document",
        )
    })
}

fn export_native(compiled: &CompiledSchema, opts: &ExportOptions) -> Result<ZerxValue, ZerxError> {
    let arena = compiled.arena();
    // Old zerx 3 assigns definition names S1, S2, ... at first encounter in
    // export traversal; the same old lazy graph emits only referenced
    // definitions and preserves pre-order placeholder positions for cycles.
    let mut def_names: HashMap<NodeId, String> = HashMap::new();
    let mut def_order: Vec<NodeId> = Vec::new();
    let mut seq = 0usize;
    let mut seen_nodes: std::collections::HashSet<NodeId> = std::collections::HashSet::new();
    let mut stack: Vec<NodeId> = vec![arena.root];
    while let Some(id) = stack.pop() {
        // A node already visited cannot lead to a new definition through the
        // same graph shape; refs still check the definition map first.
        if !seen_nodes.insert(id) {
            // A repeated non-ref path is naturally shared and old export would
            // export it inline each time; its ref targets are already mapped.
            if !matches!(arena.node(id).kind, NodeKind::Ref(_)) {
                continue;
            }
        }
        let node = arena.node(id);
        if let NodeKind::Ref(target) = node.kind {
            if let std::collections::hash_map::Entry::Vacant(entry) = def_names.entry(target) {
                seq += 1;
                entry.insert(format!("S{seq}"));
                def_order.push(target);
                stack.push(target);
            }
            continue;
        }
        let children = export_child_ids(node);
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }

    let mut root = export_node_value(arena, arena.root, None, &def_names)?;
    if !def_order.is_empty() {
        if let ZerxValue::Object(ref mut map) = root {
            let mut defs_map = Map::new();
            for id in &def_order {
                let name = def_names
                    .get(id)
                    .expect("assigned definition has an export name")
                    .clone();
                let doc = export_node_value(arena, *id, None, &def_names)?;
                defs_map.insert(name, doc);
            }
            map.insert("$defs", ZerxValue::Object(defs_map));
        }
    }
    if let Some(dialect) = &opts.dialect {
        if let ZerxValue::Object(ref mut map) = root {
            map.insert("$schema", ZerxValue::String(dialect.clone()));
        }
    }
    Ok(root)
}

// ---------------------------------------------------------------------------
// Lossless JSON conversion
// ---------------------------------------------------------------------------

fn export_error(message: impl Into<String>, path: &[String]) -> ZerxError {
    ZerxError::new(ErrorCode::EXPORT_UNSUPPORTED, message).at(path.to_vec())
}

// On an integer node an integral float bound is an exact integer: the old
// exporter wrote it as a JSON integer, because old import refuses float
// literals of magnitude 2^53 or more on integer nodes. Keep that rule for
// JSON export while native export retains exact numeric classes/bits.
fn integral_float_as_integer(v: &serde_json::Value) -> Option<serde_json::Value> {
    let n = v.as_number()?;
    if n.is_i64() || n.is_u64() {
        return None;
    }
    let f = n.as_f64()?;
    if f.fract() != 0.0 {
        return None;
    }
    if (-9_223_372_036_854_775_808.0..0.0).contains(&f) {
        Some(serde_json::Value::from(f as i64))
    } else if (0.0..18_446_744_073_709_551_616.0).contains(&f) {
        Some(serde_json::Value::from(f as u64))
    } else {
        None
    }
}

fn convert_integer_bounds(value: &mut serde_json::Value) {
    match value {
        serde_json::Value::Array(items) => {
            for item in items {
                convert_integer_bounds(item);
            }
        }
        serde_json::Value::Object(map) => {
            if map.get("type").and_then(serde_json::Value::as_str) == Some("integer") {
                for key in ["minimum", "maximum"] {
                    if let Some(converted) = map.get(key).and_then(integral_float_as_integer) {
                        map.insert(key.to_owned(), converted);
                    }
                }
            }
            for item in map.values_mut() {
                convert_integer_bounds(item);
            }
        }
        _ => {}
    }
}

fn to_json_lossless(value: &ZerxValue, path: &[String]) -> Result<serde_json::Value, ZerxError> {
    enum Task<'a> {
        Convert(&'a ZerxValue, Vec<String>),
        FinishArray(usize),
        FinishObject(&'a Map),
    }
    let mut stack: Vec<Task<'_>> = vec![Task::Convert(value, path.to_vec())];
    let mut results: Vec<serde_json::Value> = Vec::new();
    while let Some(task) = stack.pop() {
        match task {
            Task::Convert(value, path) => match value {
                ZerxValue::Null => results.push(serde_json::Value::Null),
                ZerxValue::Bool(b) => results.push(serde_json::Value::Bool(*b)),
                ZerxValue::I64(n) => results.push(serde_json::Value::Number((*n).into())),
                ZerxValue::U64(n) => results.push(serde_json::Value::Number((*n).into())),
                ZerxValue::I128(n) => {
                    let number = serde_json::Number::from_i128(*n).ok_or_else(|| {
                        export_error(
                            format!("integer {n} is not representable as a JSON number"),
                            &path,
                        )
                    })?;
                    results.push(serde_json::Value::Number(number));
                }
                ZerxValue::U128(n) => {
                    let number = serde_json::Number::from_u128(*n).ok_or_else(|| {
                        export_error(
                            format!("integer {n} is not representable as a JSON number"),
                            &path,
                        )
                    })?;
                    results.push(serde_json::Value::Number(number));
                }
                ZerxValue::F64(n) => {
                    if !n.is_finite() {
                        return Err(export_error(
                            "non-finite float is not representable in JSON",
                            &path,
                        ));
                    }
                    let number = serde_json::Number::from_f64(*n)
                        .ok_or_else(|| export_error("float is not representable in JSON", &path))?;
                    results.push(serde_json::Value::Number(number));
                }
                ZerxValue::String(s) => results.push(serde_json::Value::String(s.clone())),
                ZerxValue::Bytes(_) => {
                    return Err(export_error(
                        "bytes payload is not representable as a JSON value",
                        &path,
                    ));
                }
                ZerxValue::Array(items) => {
                    stack.push(Task::FinishArray(items.len()));
                    for (i, item) in items.iter().enumerate().rev() {
                        let mut child_path = path.clone();
                        child_path.push(i.to_string());
                        stack.push(Task::Convert(item, child_path));
                    }
                }
                ZerxValue::Object(map) => {
                    stack.push(Task::FinishObject(map));
                    let entries: Vec<(&str, &ZerxValue)> = map.iter().collect();
                    for (key, item) in entries.into_iter().rev() {
                        let mut child_path = path.clone();
                        child_path.push(key.to_owned());
                        stack.push(Task::Convert(item, child_path));
                    }
                }
            },
            Task::FinishArray(len) => {
                let start = results.len().saturating_sub(len);
                let out: Vec<serde_json::Value> = results.drain(start..).collect();
                results.push(serde_json::Value::Array(out));
            }
            Task::FinishObject(map) => {
                let len = map.len();
                let start = results.len().saturating_sub(len);
                let values: Vec<serde_json::Value> = results.drain(start..).collect();
                let mut out = serde_json::Map::new();
                for (key, value) in map.keys().zip(values) {
                    out.insert(key.to_owned(), value);
                }
                results.push(serde_json::Value::Object(out));
            }
        }
    }
    results
        .pop()
        .ok_or_else(|| export_error("JSON export produced no root value", path))
}

impl CompiledSchema {
    pub fn to_value_schema(&self) -> Result<ZerxValue, ZerxError> {
        self.to_value_schema_with(&ExportOptions::default())
    }

    pub fn to_value_schema_with(&self, opts: &ExportOptions) -> Result<ZerxValue, ZerxError> {
        export_native(self, opts)
    }

    pub fn to_json_schema(&self) -> Result<serde_json::Value, ZerxError> {
        self.to_json_schema_with(&ExportOptions::default())
    }

    pub fn to_json_schema_with(
        &self,
        opts: &ExportOptions,
    ) -> Result<serde_json::Value, ZerxError> {
        let native = export_native(self, opts)?;
        let path = Vec::new();
        let mut json = to_json_lossless(&native, &path)?;
        convert_integer_bounds(&mut json);
        Ok(json)
    }

    #[cfg(feature = "lua")]
    pub fn validate_lua(&self, value: &crate::lua::LuaValue) -> Result<ZerxValue, ZerxError> {
        crate::lua::validate_lua(self, value)
    }
}

// ---------------------------------------------------------------------------
// Raw document depth and vocabulary scan
// ---------------------------------------------------------------------------

fn document_depth_exceeds(value: &ZerxValue, limit: usize) -> bool {
    let mut stack: Vec<(&ZerxValue, usize)> = vec![(value, 0)];
    while let Some((node, depth)) = stack.pop() {
        match node {
            ZerxValue::Array(items) => {
                let child = depth + 1;
                if child > limit {
                    return true;
                }
                for item in items {
                    stack.push((item, child));
                }
            }
            ZerxValue::Object(map) => {
                let child = depth + 1;
                if child > limit {
                    return true;
                }
                for (_, item) in map.iter() {
                    stack.push((item, child));
                }
            }
            _ => {}
        }
    }
    false
}

fn import_document_depth_error() -> ZerxError {
    ZerxError::new(
        ErrorCode::IMPORT_UNSUPPORTED,
        format!(
            "schema document nesting exceeds the import document depth limit of {MAX_IMPORT_DOCUMENT_DEPTH}"
        ),
    )
}

fn value_type_mask_iter(value: &ZerxValue) -> u8 {
    let mut mask = 0u8;
    let mut stack = vec![value];
    while let Some(node) = stack.pop() {
        mask |= type_bit_of_value(node);
        match node {
            ZerxValue::Array(items) => stack.extend(items.iter()),
            ZerxValue::Object(map) => {
                for (_, item) in map.iter() {
                    stack.push(item);
                }
            }
            _ => {}
        }
    }
    mask
}

fn vocab_violation(path: &[String], keyword: &str, message: impl Into<String>) -> ZerxError {
    let mut p = path.to_vec();
    p.push(keyword.to_owned());
    ZerxError::new(ErrorCode::VOCABULARY_VIOLATION, message).at(p)
}

fn require_mask_in_vocab(
    mask: u8,
    vocabulary: &Vocabulary,
    path: &[String],
    keyword: &str,
) -> Result<(), ZerxError> {
    if mask & !vocabulary.admitted_types() != 0 {
        return Err(vocab_violation(
            path,
            keyword,
            "schema position uses a type excluded by the vocabulary",
        ));
    }
    Ok(())
}

fn raw_scan_schema(
    node: &ZerxValue,
    vocabulary: &Vocabulary,
    path: &[String],
    depth: usize,
) -> Result<(), ZerxError> {
    // Iterative pre-order walk so raw document validation never consumes
    // call stack proportional to schema depth.
    let mut stack: Vec<(&ZerxValue, Vec<String>, usize)> = vec![(node, path.to_vec(), depth)];
    while let Some((node, current_path, depth)) = stack.pop() {
        if depth >= MAX_IMPORT_DOCUMENT_DEPTH {
            return Err(import_document_depth_error().at(current_path));
        }
        let obj = match node {
            ZerxValue::Bool(_) => continue,
            ZerxValue::Object(map) => map,
            _ => continue,
        };
        let mut children: Vec<(&ZerxValue, Vec<String>, usize)> = Vec::new();
        for (key, value) in obj.iter() {
            if !vocabulary.allows_keyword(key) {
                return Err(vocab_violation(
                    &current_path,
                    key,
                    format!("keyword `{key}` is not permitted by the vocabulary"),
                ));
            }
            match key {
                "type" => match value {
                    ZerxValue::String(s) => {
                        if let Some(bit) = crate::vocabulary::type_name_bit(s) {
                            require_mask_in_vocab(bit, vocabulary, &current_path, "type")?;
                        }
                    }
                    ZerxValue::Array(items) => {
                        for item in items {
                            if let ZerxValue::String(s) = item {
                                if let Some(bit) = crate::vocabulary::type_name_bit(s) {
                                    require_mask_in_vocab(bit, vocabulary, &current_path, "type")?;
                                }
                            }
                        }
                    }
                    _ => {}
                },
                "format" => {
                    if let ZerxValue::String(s) = value {
                        if !vocabulary.allows_format(s) {
                            return Err(vocab_violation(
                                &current_path,
                                "format",
                                format!("format `{s}` is not permitted by the vocabulary"),
                            ));
                        }
                    }
                }
                "const" => {
                    require_mask_in_vocab(
                        value_type_mask_iter(value),
                        vocabulary,
                        &current_path,
                        "const",
                    )?;
                }
                "enum" => {
                    if let ZerxValue::Array(items) = value {
                        for item in items {
                            require_mask_in_vocab(
                                value_type_mask_iter(item),
                                vocabulary,
                                &current_path,
                                "enum",
                            )?;
                        }
                    }
                }
                "properties" | "$defs" | "patternProperties" | "dependentSchemas" => {
                    if let ZerxValue::Object(map) = value {
                        for (name, child) in map.iter() {
                            let mut p = current_path.clone();
                            p.push(key.to_owned());
                            p.push(name.to_owned());
                            children.push((child, p, depth + 1));
                        }
                    }
                }
                "prefixItems" | "anyOf" | "oneOf" | "allOf" => {
                    if let ZerxValue::Array(items) = value {
                        for (i, child) in items.iter().enumerate() {
                            let mut p = current_path.clone();
                            p.push(key.to_owned());
                            p.push(i.to_string());
                            children.push((child, p, depth + 1));
                        }
                    }
                }
                "items"
                | "additionalProperties"
                | "contains"
                | "not"
                | "if"
                | "then"
                | "else"
                | "propertyNames"
                | "unevaluatedItems"
                | "unevaluatedProperties"
                | "contentSchema" => {
                    if matches!(value, ZerxValue::Object(_) | ZerxValue::Bool(_)) {
                        let mut p = current_path.clone();
                        p.push(key.to_owned());
                        children.push((value, p, depth + 1));
                    }
                }
                _ => {}
            }
        }
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    Ok(())
}

fn collect_definitions(
    node: &ZerxValue,
    out: &mut Vec<(String, ZerxValue)>,
    depth: usize,
) -> Result<(), ZerxError> {
    // Iterative pre-order walk preserving the recursive order of definitions
    // and nested schema children.
    let mut stack: Vec<(&ZerxValue, usize, Option<String>)> = vec![(node, depth, None)];
    while let Some((node, depth, def_name)) = stack.pop() {
        if depth >= MAX_IMPORT_DOCUMENT_DEPTH {
            return Err(import_document_depth_error());
        }
        if let Some(name) = def_name {
            out.push((name, node.clone()));
        }
        let obj = match node {
            ZerxValue::Object(map) => map,
            _ => continue,
        };
        let mut children: Vec<(&ZerxValue, usize, Option<String>)> = Vec::new();
        for (key, value) in obj.iter() {
            match key {
                "$defs" => {
                    if let ZerxValue::Object(defs) = value {
                        for (name, def) in defs.iter() {
                            children.push((def, depth + 1, Some(name.to_owned())));
                        }
                    }
                }
                "properties" | "patternProperties" | "dependentSchemas" => {
                    if let ZerxValue::Object(map) = value {
                        for (_, child) in map.iter() {
                            children.push((child, depth + 1, None));
                        }
                    }
                }
                "prefixItems" | "anyOf" | "oneOf" | "allOf" => {
                    if let ZerxValue::Array(items) = value {
                        for child in items {
                            children.push((child, depth + 1, None));
                        }
                    }
                }
                "items"
                | "additionalProperties"
                | "contains"
                | "not"
                | "if"
                | "then"
                | "else"
                | "propertyNames"
                | "unevaluatedItems"
                | "unevaluatedProperties"
                | "contentSchema" => {
                    if matches!(value, ZerxValue::Object(_) | ZerxValue::Bool(_)) {
                        children.push((value, depth + 1, None));
                    }
                }
                _ => {}
            }
        }
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    Ok(())
}

fn type_error(path: &[String], code: ErrorCode, message: impl Into<String>) -> ZerxError {
    ZerxError::new(code, message).at(path.to_vec())
}

fn import_depth_error(path: &[String]) -> ZerxError {
    type_error(
        path,
        ErrorCode::IMPORT_UNSUPPORTED,
        format!("schema nesting exceeds the import depth limit of {MAX_PARSE_DEPTH}"),
    )
}

fn payload(value: &ZerxValue, path: &[String]) -> Result<ZerxValue, ZerxError> {
    if crate::value::value_depth(value) > MAX_PARSE_DEPTH {
        return Err(type_error(
            path,
            ErrorCode::PARSE_DEPTH_EXCEEDED,
            format!("input value nesting exceeds maximum depth of {MAX_PARSE_DEPTH}"),
        ));
    }
    Ok(value.clone())
}

fn as_non_negative_u64(v: &ZerxValue) -> Option<u64> {
    match v {
        ZerxValue::U64(n) => Some(*n),
        ZerxValue::I64(n) if *n >= 0 => Some(*n as u64),
        ZerxValue::I128(n) if *n >= 0 && *n <= u64::MAX as i128 => Some(*n as u64),
        ZerxValue::U128(n) if *n <= u64::MAX as u128 => Some(*n as u64),
        ZerxValue::F64(f) if f.is_finite() && f.fract() == 0.0 && *f >= 0.0 => {
            if *f <= u64::MAX as f64 {
                Some(*f as u64)
            } else {
                None
            }
        }
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TypeName {
    Null,
    Boolean,
    Object,
    Array,
    Number,
    Integer,
    String,
}

#[derive(Clone, Copy, Debug)]
struct TypeSpec {
    name: TypeName,
    nullable: bool,
}

impl TypeSpec {
    fn admits(&self, name: TypeName) -> bool {
        name == self.name
            || (name == TypeName::Integer && self.name == TypeName::Number)
            || (name == TypeName::Null && self.nullable)
    }
}

fn type_name(s: &str) -> Option<TypeName> {
    Some(match s {
        "null" => TypeName::Null,
        "boolean" => TypeName::Boolean,
        "object" => TypeName::Object,
        "array" => TypeName::Array,
        "number" => TypeName::Number,
        "integer" => TypeName::Integer,
        "string" => TypeName::String,
        _ => return None,
    })
}

fn value_type_name(v: &ZerxValue) -> TypeName {
    match v {
        ZerxValue::Null => TypeName::Null,
        ZerxValue::Bool(_) => TypeName::Boolean,
        ZerxValue::I64(_) | ZerxValue::U64(_) | ZerxValue::I128(_) | ZerxValue::U128(_) => {
            TypeName::Integer
        }
        ZerxValue::F64(_) => TypeName::Number,
        ZerxValue::String(_) | ZerxValue::Bytes(_) => TypeName::String,
        ZerxValue::Array(_) => TypeName::Array,
        ZerxValue::Object(_) => TypeName::Object,
    }
}

fn admits_value(spec: &TypeSpec, v: &ZerxValue) -> bool {
    spec.admits(value_type_name(v))
}

fn within(inner: &TypeSpec, outer: &TypeSpec) -> bool {
    outer.admits(inner.name) && (!inner.nullable || outer.admits(TypeName::Null))
}

fn required_names(v: &ZerxValue) -> Option<Vec<&str>> {
    let arr = v.as_array()?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        out.push(item.as_str()?);
    }
    Some(out)
}

fn validate_node_grammar(obj: &Map, path: &[String]) -> Result<(), ZerxError> {
    for (key, val) in obj.iter() {
        let ok = match key {
            "properties" | "$defs" => matches!(val, ZerxValue::Object(_)),
            "required" => required_names(val).is_some(),
            "enum" | "anyOf" | "oneOf" | "prefixItems" => matches!(val, ZerxValue::Array(_)),
            "additionalProperties" | "items" => {
                matches!(val, ZerxValue::Bool(_) | ZerxValue::Object(_))
            }
            "description" | "title" | "format" | "contentMediaType" => {
                matches!(val, ZerxValue::String(_))
            }
            "examples" => matches!(val, ZerxValue::Array(_)),
            "deprecated" | "readOnly" | "writeOnly" => matches!(val, ZerxValue::Bool(_)),
            "discriminator" => matches!(val, ZerxValue::Object(_)),
            _ => true,
        };
        if !ok {
            return Err(type_error(
                path,
                ErrorCode::IMPORT_MALFORMED,
                format!("malformed `{key}` value"),
            ));
        }
    }
    Ok(())
}

fn parse_type(obj: &Map, path: &[String]) -> Result<Option<TypeSpec>, ZerxError> {
    let raw = match obj.get("type") {
        Some(v) => v,
        None => return Ok(None),
    };
    match raw {
        ZerxValue::String(s) => match type_name(s) {
            Some(name) => Ok(Some(TypeSpec {
                name,
                nullable: false,
            })),
            None => Err(type_error(
                path,
                ErrorCode::IMPORT_MALFORMED,
                format!("unknown `type` name `{s}`"),
            )),
        },
        ZerxValue::Array(types) => {
            if types.is_empty() {
                return Err(type_error(
                    path,
                    ErrorCode::IMPORT_MALFORMED,
                    "`type` array must not be empty",
                ));
            }
            let mut names: Vec<TypeName> = Vec::with_capacity(types.len());
            for t in types {
                let s = t.as_str().ok_or_else(|| {
                    type_error(
                        path,
                        ErrorCode::IMPORT_MALFORMED,
                        "`type` array must contain only strings",
                    )
                })?;
                let name = type_name(s).ok_or_else(|| {
                    type_error(
                        path,
                        ErrorCode::IMPORT_MALFORMED,
                        format!("unknown `type` name `{s}`"),
                    )
                })?;
                if names.contains(&name) {
                    return Err(type_error(
                        path,
                        ErrorCode::IMPORT_MALFORMED,
                        "`type` array must not contain duplicates",
                    ));
                }
                names.push(name);
            }
            if names.len() == 2 {
                if let Some(pos) = names.iter().position(|n| *n == TypeName::Null) {
                    return Ok(Some(TypeSpec {
                        name: names[1 - pos],
                        nullable: true,
                    }));
                }
            }
            Err(type_error(
                path,
                ErrorCode::IMPORT_UNSUPPORTED,
                "only a single `type` name or `[T, \"null\"]` is accepted",
            ))
        }
        _ => Err(type_error(
            path,
            ErrorCode::IMPORT_MALFORMED,
            "`type` must be a string or an array of strings",
        )),
    }
}

fn is_bare_null_schema(v: &ZerxValue) -> bool {
    let obj = match v.as_object() {
        Some(o) => o,
        None => return false,
    };
    if obj.get("type").and_then(ZerxValue::as_str) != Some("null") {
        return false;
    }
    const STRUCTURAL: &[&str] = &[
        "properties",
        "required",
        "additionalProperties",
        "items",
        "prefixItems",
        "enum",
        "const",
        "anyOf",
        "oneOf",
        "$ref",
        "discriminator",
        "minLength",
        "maxLength",
        "pattern",
        "minimum",
        "maximum",
        "minItems",
        "maxItems",
        "allOf",
        "not",
        "format",
        "contentMediaType",
    ];
    !obj.keys().any(|k| k != "type" && STRUCTURAL.contains(&k))
}

fn ensure_member_within(
    member: &ZerxValue,
    outer: &TypeSpec,
    keyword: &str,
    index: usize,
    path: &[String],
) -> Result<(), ZerxError> {
    let member_obj = member.as_object().ok_or_else(|| {
        type_error(
            path,
            ErrorCode::IMPORT_UNSUPPORTED,
            format!("`{keyword}` member {index} must declare a `type` alongside the outer `type`"),
        )
    })?;
    match parse_type(member_obj, path)? {
        Some(inner) if within(&inner, outer) => Ok(()),
        _ => Err(type_error(
            path,
            ErrorCode::IMPORT_UNSUPPORTED,
            format!("`{keyword}` member {index} must declare a `type` within the outer `type`"),
        )),
    }
}

fn decode_defs_ref(raw: &str, path: &[String]) -> Result<String, ZerxError> {
    if raw.contains('/') || raw.contains('%') {
        return Err(type_error(
            path,
            ErrorCode::IMPORT_UNSUPPORTED,
            format!(
                "`$ref` `#/$defs/{raw}` must name a single `$defs` entry without percent-encoding"
            ),
        ));
    }
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '~' && !matches!(chars.next(), Some('0') | Some('1')) {
            return Err(type_error(
                path,
                ErrorCode::IMPORT_MALFORMED,
                format!("`$ref` `#/$defs/{raw}` has an invalid JSON Pointer `~` escape"),
            ));
        }
    }
    Ok(raw.replace("~1", "/").replace("~0", "~"))
}

// ---------------------------------------------------------------------------
// Static enum/const sibling assertion evaluation
// ---------------------------------------------------------------------------

fn assertion_applicability(key: &str) -> bool {
    matches!(
        key,
        "type"
            | "enum"
            | "const"
            | "allOf"
            | "anyOf"
            | "oneOf"
            | "not"
            | "if"
            | "then"
            | "else"
            | "$ref"
            | "$dynamicRef"
            | "minLength"
            | "maxLength"
            | "pattern"
            | "minimum"
            | "maximum"
            | "exclusiveMinimum"
            | "exclusiveMaximum"
            | "multipleOf"
            | "items"
            | "prefixItems"
            | "contains"
            | "minContains"
            | "maxContains"
            | "minItems"
            | "maxItems"
            | "uniqueItems"
            | "unevaluatedItems"
            | "properties"
            | "patternProperties"
            | "additionalProperties"
            | "propertyNames"
            | "required"
            | "dependentRequired"
            | "dependentSchemas"
            | "minProperties"
            | "maxProperties"
            | "unevaluatedProperties"
    )
}

const IMPORT_UNSUPPORTED_STRUCTURAL: &[&str] = &[
    "allOf",
    "not",
    "if",
    "then",
    "else",
    "contains",
    "minContains",
    "maxContains",
    "patternProperties",
    "propertyNames",
    "dependentSchemas",
    "dependentRequired",
    "unevaluatedProperties",
    "unevaluatedItems",
    "$dynamicRef",
];

fn static_keyword_is_evaluable(key: &str) -> bool {
    matches!(
        key,
        "minLength"
            | "maxLength"
            | "pattern"
            | "minimum"
            | "maximum"
            | "exclusiveMinimum"
            | "exclusiveMaximum"
            | "multipleOf"
            | "minItems"
            | "maxItems"
            | "uniqueItems"
            | "required"
            | "minProperties"
            | "maxProperties"
    )
}

fn keyword_applies_to_member(key: &str, member: &ZerxValue) -> bool {
    match key {
        "minLength" | "maxLength" | "pattern" => {
            matches!(member, ZerxValue::String(_) | ZerxValue::Bytes(_))
        }
        "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" | "multipleOf" => {
            matches!(
                member,
                ZerxValue::I64(_)
                    | ZerxValue::U64(_)
                    | ZerxValue::I128(_)
                    | ZerxValue::U128(_)
                    | ZerxValue::F64(_)
            )
        }
        "minItems" | "maxItems" | "uniqueItems" => matches!(member, ZerxValue::Array(_)),
        "required" | "minProperties" | "maxProperties" => matches!(member, ZerxValue::Object(_)),
        "type"
        | "enum"
        | "const"
        | "allOf"
        | "anyOf"
        | "oneOf"
        | "not"
        | "if"
        | "then"
        | "else"
        | "$ref"
        | "$dynamicRef"
        | "items"
        | "prefixItems"
        | "contains"
        | "minContains"
        | "maxContains"
        | "unevaluatedItems"
        | "properties"
        | "patternProperties"
        | "additionalProperties"
        | "propertyNames"
        | "dependentRequired"
        | "dependentSchemas"
        | "unevaluatedProperties" => true,
        _ => false,
    }
}

fn validate_static_value(key: &str, val: &ZerxValue, path: &[String]) -> Result<(), ZerxError> {
    if key == "pattern" {
        let src = val.as_str().ok_or_else(|| {
            type_error(
                path,
                ErrorCode::IMPORT_MALFORMED,
                "malformed `pattern` value",
            )
        })?;
        return match crate::ecma_regex::compile(src) {
            Ok(_) => Ok(()),
            Err(crate::ecma_regex::EcmaError::Malformed(_)) => Err(type_error(
                path,
                ErrorCode::IMPORT_MALFORMED,
                "malformed `pattern` value",
            )),
            Err(crate::ecma_regex::EcmaError::Unsupported(_)) => Err(type_error(
                path,
                ErrorCode::IMPORT_UNSUPPORTED,
                "unsupported `pattern` value",
            )),
        };
    }
    let ok = match key {
        "minLength" | "maxLength" | "minItems" | "maxItems" | "minProperties" | "maxProperties" => {
            as_non_negative_u64(val).is_some()
        }
        "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" | "multipleOf" => {
            matches!(
                val,
                ZerxValue::I64(_)
                    | ZerxValue::U64(_)
                    | ZerxValue::I128(_)
                    | ZerxValue::U128(_)
                    | ZerxValue::F64(_)
            )
        }
        "required" => required_names(val).is_some(),
        "uniqueItems" => matches!(val, ZerxValue::Bool(_)),
        _ => true,
    };
    if ok {
        Ok(())
    } else {
        Err(type_error(
            path,
            ErrorCode::IMPORT_MALFORMED,
            format!("malformed `{key}` value"),
        ))
    }
}

fn multiple_of(member: &ZerxValue, divisor: &ZerxValue) -> Option<bool> {
    let m = member
        .as_i128()
        .or_else(|| member.as_u128().map(|u| u as i128))?;
    let d = divisor
        .as_i128()
        .or_else(|| divisor.as_u128().map(|u| u as i128))?;
    if d <= 0 {
        return None;
    }
    Some(m % d == 0)
}

fn static_keyword_holds(
    key: &str,
    val: &ZerxValue,
    member: &ZerxValue,
    path: &[String],
) -> Result<bool, ZerxError> {
    use std::cmp::Ordering;
    Ok(match key {
        "minLength" => {
            let len = member
                .as_str()
                .map(|s| s.chars().count())
                .or_else(|| member.as_bytes().map(|b| b.len()))
                .unwrap_or(0) as u64;
            len >= as_non_negative_u64(val).unwrap_or(0)
        }
        "maxLength" => {
            let len = member
                .as_str()
                .map(|s| s.chars().count())
                .or_else(|| member.as_bytes().map(|b| b.len()))
                .unwrap_or(0) as u64;
            len <= as_non_negative_u64(val).unwrap_or(0)
        }
        "pattern" => {
            let src = val.as_str().unwrap_or("");
            let re = crate::ecma_regex::compile(src).map_err(|e| match e {
                crate::ecma_regex::EcmaError::Malformed(_) => type_error(
                    path,
                    ErrorCode::IMPORT_MALFORMED,
                    format!("`pattern` value `{src}` is not valid ECMA-262"),
                ),
                crate::ecma_regex::EcmaError::Unsupported(_) => type_error(
                    path,
                    ErrorCode::IMPORT_UNSUPPORTED,
                    format!("`pattern` value `{src}` is not supported"),
                ),
            })?;
            match member.as_str() {
                Some(s) => re.is_match(s),
                None => false,
            }
        }
        "minimum" => matches!(
            types::compare_numeric(member, val),
            Some(Ordering::Greater | Ordering::Equal)
        ),
        "maximum" => matches!(
            types::compare_numeric(member, val),
            Some(Ordering::Less | Ordering::Equal)
        ),
        "exclusiveMinimum" => types::compare_numeric(member, val) == Some(Ordering::Greater),
        "exclusiveMaximum" => types::compare_numeric(member, val) == Some(Ordering::Less),
        "minItems" => {
            member.as_array().map(|a| a.len()).unwrap_or(0) as u64
                >= as_non_negative_u64(val).unwrap_or(0)
        }
        "maxItems" => {
            member.as_array().map(|a| a.len()).unwrap_or(0) as u64
                <= as_non_negative_u64(val).unwrap_or(0)
        }
        "uniqueItems" => {
            if !matches!(val, ZerxValue::Bool(true)) {
                return Ok(true);
            }
            let arr = member.as_array().unwrap_or(&[]);
            first_duplicate(arr).is_none()
        }
        "required" => {
            let names = required_names(val).unwrap_or_default();
            let object = member.as_object();
            names
                .iter()
                .all(|name| object.map(|o| o.get(name).is_some()).unwrap_or(false))
        }
        "minProperties" => {
            member.as_object().map(|o| o.len()).unwrap_or(0) as u64
                >= as_non_negative_u64(val).unwrap_or(0)
        }
        "maxProperties" => {
            member.as_object().map(|o| o.len()).unwrap_or(0) as u64
                <= as_non_negative_u64(val).unwrap_or(0)
        }
        _ => false,
    })
}

fn evaluate_enum_siblings(
    obj: &Map,
    members: &[ZerxValue],
    path: &[String],
) -> Result<Vec<String>, ZerxError> {
    let mut consumed = Vec::new();
    for (key, val) in obj.iter() {
        if matches!(key, "type" | "enum" | "const") {
            continue;
        }
        if !assertion_applicability(key) {
            continue;
        }
        if IMPORT_UNSUPPORTED_STRUCTURAL.contains(&key) {
            return Err(type_error(
                path,
                ErrorCode::IMPORT_UNSUPPORTED,
                format!("`{key}` is not representable in zerx"),
            ));
        }
        let applicable: Vec<(usize, &ZerxValue)> = members
            .iter()
            .enumerate()
            .filter(|(_, m)| keyword_applies_to_member(key, m))
            .collect();
        if applicable.is_empty() {
            validate_static_value(key, val, path)?;
            consumed.push(key.to_owned());
            continue;
        }
        if !static_keyword_is_evaluable(key) {
            return Err(type_error(
                path,
                ErrorCode::IMPORT_UNSUPPORTED,
                format!("`{key}` alongside `enum`/`const` cannot be evaluated statically"),
            ));
        }
        validate_static_value(key, val, path)?;
        for (index, member) in applicable {
            let holds =
                if key == "multipleOf" {
                    match multiple_of(member, val) {
                        Some(result) => result,
                        None => return Err(type_error(
                            path,
                            ErrorCode::IMPORT_UNSUPPORTED,
                            "`multipleOf` alongside `enum`/`const` cannot be evaluated statically",
                        )),
                    }
                } else {
                    static_keyword_holds(key, val, member, path)?
                };
            if !holds {
                return Err(type_error(
                    path,
                    ErrorCode::IMPORT_UNSUPPORTED,
                    format!("`enum`/`const` member {index} violates `{key}`"),
                ));
            }
        }
        consumed.push(key.to_owned());
    }
    Ok(consumed)
}

// ---------------------------------------------------------------------------
// Import walk
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImportPhase {
    /// Record child schema requests and return a placeholder without recursing.
    Planning,
    /// Resolve already-computed child schemas from the cache.
    Lookup,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImportMode {
    Native,
    LegacyJson,
}

struct ImportContext {
    defs: HashSet<String>,
    strip_unknown: bool,
    mode: ImportMode,
    depth: Cell<usize>,
    phase: Cell<ImportPhase>,
    records: RefCell<Vec<(Vec<String>, usize)>>,
    cache: RefCell<HashMap<Vec<String>, Result<Schema, ZerxError>>>,
}

impl ImportContext {
    fn ref_schema(&self, id: &str, path: &[String]) -> Result<Schema, ZerxError> {
        if !self.defs.contains(id) {
            return Err(type_error(
                path,
                ErrorCode::IMPORT_MALFORMED,
                format!("`$ref` target `#/$defs/{id}` not found"),
            ));
        }
        Ok(crate::reference(id))
    }
}

fn import_value(
    node: &ZerxValue,
    ctx: &ImportContext,
    path: &[String],
) -> Result<Schema, ZerxError> {
    let _ = node;
    let depth = ctx.depth.get();
    if depth >= MAX_PARSE_DEPTH {
        return Err(import_depth_error(path));
    }
    match ctx.phase.get() {
        ImportPhase::Planning => {
            let key = path.to_vec();
            let mut records = ctx.records.borrow_mut();
            if !records.iter().any(|(existing, _)| existing == &key) {
                records.push((key, depth));
            }
            Ok(crate::any().into())
        }
        ImportPhase::Lookup => {
            let key = path.to_vec();
            let cache = ctx.cache.borrow();
            match cache.get(&key) {
                Some(Ok(schema)) => Ok(schema.clone()),
                Some(Err(err)) => Err(err.clone()),
                None => Err(type_error(
                    path,
                    ErrorCode::IMPORT_UNSUPPORTED,
                    "import dependency was not resolved",
                )),
            }
        }
    }
}

fn navigate_document<'a>(
    node: &'a ZerxValue,
    segments: &[String],
    path: &[String],
) -> Result<&'a ZerxValue, ZerxError> {
    let mut current = node;
    for segment in segments {
        current = match current {
            ZerxValue::Object(map) => map.get(segment).ok_or_else(|| {
                type_error(
                    path,
                    ErrorCode::IMPORT_UNSUPPORTED,
                    "invalid import child path",
                )
            })?,
            ZerxValue::Array(items) => {
                let index = segment.parse::<usize>().map_err(|_| {
                    type_error(
                        path,
                        ErrorCode::IMPORT_UNSUPPORTED,
                        "invalid import child path",
                    )
                })?;
                items.get(index).ok_or_else(|| {
                    type_error(
                        path,
                        ErrorCode::IMPORT_UNSUPPORTED,
                        "invalid import child path",
                    )
                })?
            }
            _ => {
                return Err(type_error(
                    path,
                    ErrorCode::IMPORT_UNSUPPORTED,
                    "invalid import child path",
                ))
            }
        };
    }
    Ok(current)
}

/// Import a document schema tree with an explicit stack. Each node is first
/// planned with placeholder children to discover its ordered child requests,
/// then its children are evaluated and the node is finalized by looking the
/// child schemas up from the cache. This keeps the required 100-level schema
/// walk safe on a 2 MB debug stack.
fn import_with_stack(
    document: &ZerxValue,
    base_path: &[String],
    ctx: &ImportContext,
) -> Result<Schema, ZerxError> {
    enum Job<'a> {
        Visit {
            node: &'a ZerxValue,
            path: Vec<String>,
            depth: usize,
        },
        Finish {
            node: &'a ZerxValue,
            path: Vec<String>,
            depth: usize,
            local_error: Option<ZerxError>,
        },
    }

    let mut stack: Vec<Job<'_>> = vec![Job::Visit {
        node: document,
        path: base_path.to_vec(),
        depth: 0,
    }];
    while let Some(job) = stack.pop() {
        match job {
            Job::Visit { node, path, depth } => {
                if depth >= MAX_PARSE_DEPTH {
                    return Err(import_depth_error(&path));
                }
                ctx.depth.set(depth + 1);
                ctx.phase.set(ImportPhase::Planning);
                ctx.records.borrow_mut().clear();
                let planned = import_node(node, ctx, &path);
                let requests = std::mem::take(&mut *ctx.records.borrow_mut());
                if requests.is_empty() {
                    let schema = planned?;
                    ctx.cache.borrow_mut().insert(path, Ok(schema));
                    continue;
                }
                let local_error = planned.err();
                stack.push(Job::Finish {
                    node,
                    path: path.clone(),
                    depth,
                    local_error,
                });
                let mut children: Vec<Job<'_>> = Vec::with_capacity(requests.len());
                for (child_path, child_depth) in requests {
                    if !child_path.starts_with(&path) {
                        return Err(type_error(
                            &path,
                            ErrorCode::IMPORT_UNSUPPORTED,
                            "invalid import child path",
                        ));
                    }
                    let child_node =
                        navigate_document(node, &child_path[path.len()..], &child_path)?;
                    children.push(Job::Visit {
                        node: child_node,
                        path: child_path,
                        depth: child_depth,
                    });
                }
                for child in children.into_iter().rev() {
                    stack.push(child);
                }
            }
            Job::Finish {
                node,
                path,
                depth,
                local_error,
            } => {
                if let Some(err) = local_error {
                    return Err(err);
                }
                ctx.depth.set(depth + 1);
                ctx.phase.set(ImportPhase::Lookup);
                let schema = import_node(node, ctx, &path)?;
                ctx.cache.borrow_mut().insert(path, Ok(schema));
            }
        }
    }
    let cache = ctx.cache.borrow();
    match cache.get(base_path) {
        Some(Ok(schema)) => Ok(schema.clone()),
        Some(Err(err)) => Err(err.clone()),
        None => Err(type_error(
            base_path,
            ErrorCode::IMPORT_UNSUPPORTED,
            "import document was not resolved",
        )),
    }
}

fn import_child(
    node: &ZerxValue,
    ctx: &ImportContext,
    path: &[String],
    key: &str,
    index: Option<String>,
) -> Result<Schema, ZerxError> {
    let mut child_path = path.to_vec();
    child_path.push(key.to_owned());
    if let Some(i) = index {
        child_path.push(i);
    }
    import_value(node, ctx, &child_path)
}

fn import_node(
    node: &ZerxValue,
    ctx: &ImportContext,
    path: &[String],
) -> Result<Schema, ZerxError> {
    let (obj, spec) = match import_node_prelude(node, path)? {
        Some(parts) => parts,
        None => return Ok(crate::any().into()),
    };
    let mut consumed: HashSet<String> = HashSet::new();
    let mut base: Option<Schema> = None;

    for kw in ["allOf", "not"] {
        if obj.get(kw).is_some() {
            let hint = if kw == "allOf" {
                "use extend() for composition"
            } else {
                "use union() alternatives"
            };
            return Err(type_error(
                path,
                ErrorCode::IMPORT_UNSUPPORTED,
                format!("`{kw}` is not representable in zerx; {hint}"),
            ));
        }
    }
    if obj.get("$ref").is_some() {
        if spec.is_some() {
            return Err(type_error(
                path,
                ErrorCode::IMPORT_UNSUPPORTED,
                "`type` alongside `$ref` is not supported",
            ));
        }
        let ref_str = obj.get("$ref").and_then(ZerxValue::as_str).unwrap_or("");
        if !ref_str.starts_with("#/$defs/") {
            return Err(type_error(
                path,
                ErrorCode::IMPORT_MALFORMED,
                "only local `#/$defs/<id>` refs are supported",
            ));
        }
        let id = decode_defs_ref(&ref_str["#/$defs/".len()..], path)?;
        base = Some(ctx.ref_schema(&id, path)?);
        consumed.insert("$ref".to_owned());
    }
    if base.is_none() {
        import_nullable_collapse_step(obj, spec, ctx, path, &mut consumed, &mut base)?;
    }
    if base.is_none() {
        import_union_step(obj, spec, ctx, path, &mut consumed, &mut base)?;
    }
    if base.is_none() && (obj.get("enum").is_some() || obj.get("const").is_some()) {
        import_enum_const_step(obj, spec, path, &mut consumed, &mut base)?;
    }
    let fmt = obj.get("format").and_then(ZerxValue::as_str);
    let had_base_before_markers = base.is_some();
    if base.is_none() {
        import_format_marker_step(obj, spec, ctx, path, &mut consumed, fmt, &mut base)?;
    }
    if base.is_none() {
        import_type_step(obj, spec, ctx, path, &mut consumed, fmt, &mut base)?;
    }

    finish_import_node(
        base,
        had_base_before_markers,
        obj,
        spec,
        fmt,
        path,
        &consumed,
        ctx,
    )
}

type NodeParts<'a> = (&'a Map, Option<TypeSpec>);

fn import_node_prelude<'a>(
    node: &'a ZerxValue,
    path: &[String],
) -> Result<Option<NodeParts<'a>>, ZerxError> {
    match node {
        ZerxValue::Bool(true) => return Ok(None),
        ZerxValue::Bool(false) => {
            return Err(type_error(
                path,
                ErrorCode::IMPORT_UNSUPPORTED,
                "a `false` schema rejects all values; this representation of a never-satisfiable schema is not supported",
            ));
        }
        _ => {}
    }
    let obj = match node.as_object() {
        Some(o) => o,
        None => {
            return Err(type_error(
                path,
                ErrorCode::IMPORT_MALFORMED,
                "schema must be an object or boolean",
            ))
        }
    };
    validate_node_grammar(obj, path)?;
    if obj.get("$id").is_some() && !path.is_empty() {
        return Err(type_error(
            path,
            ErrorCode::IMPORT_UNSUPPORTED,
            "`$id` on a non-root node is not supported",
        ));
    }
    let spec = parse_type(obj, path)?;
    Ok(Some((obj, spec)))
}

fn import_nullable_collapse_step(
    obj: &Map,
    spec: Option<TypeSpec>,
    ctx: &ImportContext,
    path: &[String],
    consumed: &mut HashSet<String>,
    base: &mut Option<Schema>,
) -> Result<(), ZerxError> {
    if let Some(any_of_arr) = obj.get("anyOf").and_then(ZerxValue::as_array) {
        if any_of_arr.len() == 2 {
            if let Some(null_i) = any_of_arr.iter().position(is_bare_null_schema) {
                let mut null_path = path.to_vec();
                null_path.push("anyOf".to_owned());
                null_path.push(null_i.to_string());
                import_value(&any_of_arr[null_i], ctx, &null_path)?;
                let other_i = 1 - null_i;
                let mut child_path = path.to_vec();
                child_path.push("anyOf".to_owned());
                child_path.push(other_i.to_string());
                let mut other = import_value(&any_of_arr[other_i], ctx, &child_path)?;
                if let Some(outer) = spec {
                    for (i, member) in any_of_arr.iter().enumerate() {
                        ensure_member_within(member, &outer, "anyOf", i, path)?;
                    }
                }
                if matches!(other.kind, SchemaKind::Reference(_)) {
                    // Old import collapsed a nullable reference wrapper. Keep
                    // the source anyOf branch path for retained 4 cycle
                    // diagnostics while exporting the old nullable shape.
                    other.modifiers.cycle_path =
                        Some(vec!["anyOf".to_owned(), other_i.to_string()]);
                }
                *base = Some(other.nullable());
                consumed.insert("anyOf".to_owned());
                if spec.is_some() {
                    consumed.insert("type".to_owned());
                }
            }
        }
    }
    Ok(())
}

fn import_union_step(
    obj: &Map,
    spec: Option<TypeSpec>,
    ctx: &ImportContext,
    path: &[String],
    consumed: &mut HashSet<String>,
    base: &mut Option<Schema>,
) -> Result<(), ZerxError> {
    let (arr_opt, is_one_of) = if let Some(a) = obj.get("oneOf").and_then(ZerxValue::as_array) {
        (Some(a), true)
    } else if let Some(a) = obj.get("anyOf").and_then(ZerxValue::as_array) {
        (Some(a), false)
    } else {
        (None, false)
    };
    if let Some(arr) = arr_opt {
        if arr.is_empty() {
            return Err(type_error(
                path,
                ErrorCode::IMPORT_UNSUPPORTED,
                "an empty `anyOf`/`oneOf` accepts nothing; this representation of a never-satisfiable schema is not supported",
            ));
        }
        let kw = if is_one_of { "oneOf" } else { "anyOf" };
        let mut variants: Vec<Schema> = Vec::new();
        for (i, v) in arr.iter().enumerate() {
            let mut child_path = path.to_vec();
            child_path.push(kw.to_owned());
            child_path.push(i.to_string());
            variants.push(import_value(v, ctx, &child_path)?);
        }
        if let Some(outer) = spec {
            for (i, member) in arr.iter().enumerate() {
                ensure_member_within(member, &outer, kw, i, path)?;
            }
            consumed.insert("type".to_owned());
        }
        let disc_key = obj
            .get("discriminator")
            .and_then(ZerxValue::as_object)
            .and_then(|d| d.get("propertyName"))
            .and_then(ZerxValue::as_str);
        let schema = if let Some(key) = disc_key {
            let du: Schema = crate::discriminated_union(key, variants.clone()).into();
            let is_ok = matches!(
                &du.kind,
                SchemaKind::DiscriminatedUnion(b)
                    if matches!(b.state, DiscriminatorState::Ok { .. })
            );
            if is_ok {
                du
            } else if is_one_of {
                types::one_of(variants)
            } else {
                crate::union(variants).into()
            }
        } else if is_one_of {
            types::one_of(variants)
        } else {
            crate::union(variants).into()
        };
        consumed.insert(kw.to_owned());
        *base = Some(schema);
    }
    Ok(())
}

fn import_enum_const_step(
    obj: &Map,
    spec: Option<TypeSpec>,
    path: &[String],
    consumed: &mut HashSet<String>,
    base: &mut Option<Schema>,
) -> Result<(), ZerxError> {
    let has_enum = obj.get("enum").is_some();
    let has_const = obj.get("const").is_some();
    let enum_arr = obj.get("enum").and_then(ZerxValue::as_array);

    if let Some(t) = spec {
        if let Some(arr) = enum_arr {
            if let Some((i, _)) = arr.iter().enumerate().find(|(_, v)| !admits_value(&t, v)) {
                return Err(type_error(
                    path,
                    ErrorCode::IMPORT_UNSUPPORTED,
                    format!("`enum` member {i} is outside the declared `type`"),
                ));
            }
        }
        if let Some(const_val) = obj.get("const") {
            if !admits_value(&t, const_val) {
                return Err(type_error(
                    path,
                    ErrorCode::IMPORT_UNSUPPORTED,
                    "`const` value is outside the declared `type`",
                ));
            }
        }
    }

    let members: Vec<ZerxValue> = if has_enum && has_const {
        let arr = enum_arr.expect("grammar checked enum");
        let const_val = obj.get("const").expect("const present");
        let mut is_member = false;
        for member in arr {
            if types::literal_eq(member, const_val) {
                is_member = true;
                break;
            }
        }
        if !is_member {
            return Err(type_error(
                path,
                ErrorCode::IMPORT_UNSUPPORTED,
                "`const` is not a member of the sibling `enum`",
            ));
        }
        consumed.insert("enum".to_owned());
        consumed.insert("const".to_owned());
        vec![const_val.clone()]
    } else if has_enum {
        consumed.insert("enum".to_owned());
        enum_arr.expect("grammar checked enum").to_vec()
    } else {
        consumed.insert("const".to_owned());
        vec![obj.get("const").expect("const present").clone()]
    };
    if spec.is_some() {
        consumed.insert("type".to_owned());
    }
    for key in evaluate_enum_siblings(obj, &members, path)? {
        consumed.insert(key);
    }

    if has_const {
        let value = payload(obj.get("const").expect("const present"), path)?;
        *base = Some(crate::literal(value).into());
    } else {
        let arr = enum_arr.expect("grammar checked enum");
        let all_strings = arr.iter().all(|v| matches!(v, ZerxValue::String(_)));
        if all_strings {
            let strings: Vec<String> = arr
                .iter()
                .map(|v| v.as_str().expect("string enum member").to_owned())
                .collect();
            *base = Some(crate::enumerate(strings).into());
        } else {
            let mut lit_variants: Vec<Schema> = Vec::new();
            for v in arr {
                let value = payload(v, path)?;
                lit_variants.push(crate::literal(value).into());
            }
            *base = Some(crate::union(lit_variants).into());
        }
    }
    Ok(())
}

fn import_format_marker_step(
    obj: &Map,
    spec: Option<TypeSpec>,
    ctx: &ImportContext,
    path: &[String],
    consumed: &mut HashSet<String>,
    fmt: Option<&str>,
    base: &mut Option<Schema>,
) -> Result<(), ZerxError> {
    match (spec.map(|s| s.name), fmt) {
        (Some(TypeName::Object), Some("record")) => {
            import_record_marker(obj, ctx, path, consumed, base)
        }
        _ => import_leaf_marker(obj, spec, path, consumed, fmt, base),
    }
}

fn import_leaf_marker(
    obj: &Map,
    spec: Option<TypeSpec>,
    path: &[String],
    consumed: &mut HashSet<String>,
    fmt: Option<&str>,
    base: &mut Option<Schema>,
) -> Result<(), ZerxError> {
    if fmt == Some("json") {
        if spec.is_some() {
            return Err(type_error(
                path,
                ErrorCode::IMPORT_UNSUPPORTED,
                "`type` alongside `format: \"json\"` is not supported",
            ));
        }
        *base = Some(crate::json().into());
    } else if let Some(s) = spec {
        match (s.name, fmt) {
            (TypeName::Object, Some("jsonschema")) => {
                *base = Some(crate::jsonschema().into());
                consumed.insert("type".to_owned());
            }
            (TypeName::String, Some("buffer")) => {
                *base = Some(crate::buffer().into());
                consumed.insert("type".to_owned());
            }
            (TypeName::String, Some("uri")) => {
                let mut schema: Schema = crate::uri().into();
                let extra: Schema = import_string_validators(obj, path, consumed)?.into();
                schema.validators.extend(extra.validators);
                *base = Some(schema);
                consumed.insert("type".to_owned());
            }
            (TypeName::String, Some("url")) => {
                let mut schema: Schema = crate::url().into();
                let extra: Schema = import_string_validators(obj, path, consumed)?.into();
                schema.validators.extend(extra.validators);
                *base = Some(schema);
                consumed.insert("type".to_owned());
            }
            _ => {}
        }
    }
    Ok(())
}

fn import_record_marker(
    obj: &Map,
    ctx: &ImportContext,
    path: &[String],
    consumed: &mut HashSet<String>,
    base: &mut Option<Schema>,
) -> Result<(), ZerxError> {
    match obj.get("additionalProperties") {
        Some(ZerxValue::Bool(false)) => {
            return Err(type_error(
                path,
                ErrorCode::IMPORT_MALFORMED,
                "record with `additionalProperties: false` is meaningless",
            ));
        }
        Some(ZerxValue::Bool(true)) | None => {
            *base = Some(crate::record(crate::any()).into());
        }
        Some(ap_schema) => {
            let mut ap_path = path.to_vec();
            ap_path.push("additionalProperties".to_owned());
            let inner = import_value(ap_schema, ctx, &ap_path)?;
            *base = Some(crate::record(inner).into());
        }
    }
    consumed.insert("type".to_owned());
    if obj.get("additionalProperties").is_some() {
        consumed.insert("additionalProperties".to_owned());
    }
    if obj
        .get("properties")
        .and_then(ZerxValue::as_object)
        .map(|o| o.is_empty())
        .unwrap_or(false)
    {
        consumed.insert("properties".to_owned());
    }
    Ok(())
}

fn import_string_validators(
    obj: &Map,
    path: &[String],
    consumed: &mut HashSet<String>,
) -> Result<crate::types::StringSchema, ZerxError> {
    let mut sb = crate::string();
    if let Some(raw) = obj.get("minLength") {
        let n = as_non_negative_u64(raw).ok_or_else(|| {
            type_error(
                path,
                ErrorCode::IMPORT_MALFORMED,
                "`minLength` must be a non-negative integer",
            )
        })?;
        sb = sb.min(n as usize);
        consumed.insert("minLength".to_owned());
    }
    if let Some(raw) = obj.get("maxLength") {
        let n = as_non_negative_u64(raw).ok_or_else(|| {
            type_error(
                path,
                ErrorCode::IMPORT_MALFORMED,
                "`maxLength` must be a non-negative integer",
            )
        })?;
        sb = sb.max(n as usize);
        consumed.insert("maxLength".to_owned());
    }
    if let Some(raw) = obj.get("pattern") {
        let pat = raw.as_str().ok_or_else(|| {
            type_error(
                path,
                ErrorCode::IMPORT_MALFORMED,
                "`pattern` must be a string",
            )
        })?;
        match crate::ecma_regex::compile(pat) {
            Ok(_) => {}
            Err(crate::ecma_regex::EcmaError::Malformed(_)) => {
                return Err(type_error(
                    path,
                    ErrorCode::IMPORT_MALFORMED,
                    "`pattern` is not valid ECMA-262",
                ))
            }
            Err(crate::ecma_regex::EcmaError::Unsupported(_)) => {
                return Err(type_error(
                    path,
                    ErrorCode::IMPORT_UNSUPPORTED,
                    "`pattern` uses a construct that cannot be translated",
                ))
            }
        }
        sb = sb.regex(pat);
        consumed.insert("pattern".to_owned());
    }
    Ok(sb)
}

// Old zerx 3 imported a number-node bound as an f64 below the exact 2^53
// threshold, so JSON integer and float spellings export with the old f64
// representation. Large bounds (refused by old on number nodes) retain the
// 4 exact integer representation.
fn import_number_bound(raw: &ZerxValue, _path: &[String]) -> Option<crate::NumberBound> {
    const LIMIT: u128 = 1u128 << 53;
    match raw {
        ZerxValue::I64(n) => {
            if (*n as i128).unsigned_abs() >= LIMIT {
                bound_from_zerx(raw)
            } else {
                Some(crate::NumberBound::from(*n as f64))
            }
        }
        ZerxValue::U64(n) => {
            if u128::from(*n) >= LIMIT {
                bound_from_zerx(raw)
            } else {
                Some(crate::NumberBound::from(*n as f64))
            }
        }
        ZerxValue::I128(n) => {
            if n.unsigned_abs() >= LIMIT {
                bound_from_zerx(raw)
            } else {
                Some(crate::NumberBound::from(*n as f64))
            }
        }
        ZerxValue::U128(n) => {
            if *n >= LIMIT {
                bound_from_zerx(raw)
            } else {
                Some(crate::NumberBound::from(*n as f64))
            }
        }
        ZerxValue::F64(_) => bound_from_zerx(raw),
        _ => None,
    }
}

fn import_type_step(
    obj: &Map,
    spec: Option<TypeSpec>,
    ctx: &ImportContext,
    path: &[String],
    consumed: &mut HashSet<String>,
    fmt: Option<&str>,
    base: &mut Option<Schema>,
) -> Result<(), ZerxError> {
    if let Some(s) = spec {
        consumed.insert("type".to_owned());
        match s.name {
            TypeName::String => {
                let mut sb = import_string_validators(obj, path, consumed)?;
                if let Some(f) = fmt {
                    if f == "email" {
                        sb = sb.email();
                    } else if f == "uuid" {
                        sb = sb.uuid();
                    }
                }
                *base = Some(sb.into());
            }
            TypeName::Number => {
                let mut nb = crate::number();
                if let Some(raw) = obj.get("minimum") {
                    let bound = import_number_bound(raw, path).ok_or_else(|| {
                        type_error(
                            path,
                            ErrorCode::IMPORT_MALFORMED,
                            "`minimum` must be a number",
                        )
                    })?;
                    nb = nb.min_bound(bound);
                    consumed.insert("minimum".to_owned());
                }
                if let Some(raw) = obj.get("maximum") {
                    let bound = import_number_bound(raw, path).ok_or_else(|| {
                        type_error(
                            path,
                            ErrorCode::IMPORT_MALFORMED,
                            "`maximum` must be a number",
                        )
                    })?;
                    nb = nb.max_bound(bound);
                    consumed.insert("maximum".to_owned());
                }
                if fmt == Some("float") {
                    nb = nb.format("float");
                }
                *base = Some(nb.into());
            }
            TypeName::Integer => {
                let mut nb = crate::number().int();
                if let Some(raw) = obj.get("minimum") {
                    let bound = bound_from_zerx(raw).ok_or_else(|| {
                        type_error(
                            path,
                            ErrorCode::IMPORT_MALFORMED,
                            "`minimum` must be a number",
                        )
                    })?;
                    nb = nb.min_bound(bound);
                    consumed.insert("minimum".to_owned());
                }
                if let Some(raw) = obj.get("maximum") {
                    let bound = bound_from_zerx(raw).ok_or_else(|| {
                        type_error(
                            path,
                            ErrorCode::IMPORT_MALFORMED,
                            "`maximum` must be a number",
                        )
                    })?;
                    nb = nb.max_bound(bound);
                    consumed.insert("maximum".to_owned());
                }
                if fmt == Some("float") {
                    nb = nb.format("float");
                }
                *base = Some(nb.into());
            }
            TypeName::Boolean => {
                *base = Some(crate::boolean().into());
            }
            TypeName::Null => {
                *base = Some(crate::null().into());
            }
            TypeName::Array => import_array_type(obj, ctx, path, consumed, base)?,
            TypeName::Object => import_object_type(obj, ctx, path, consumed, base)?,
        }
    }
    Ok(())
}

fn array_rest_from_items(
    obj: &Map,
    has_prefix: bool,
    ctx: &ImportContext,
    path: &[String],
) -> Result<ArrayRest, ZerxError> {
    let _ = has_prefix;
    match obj.get("items") {
        // Absent items is open in 2020-12, including after a prefixItems array
        // (an old-import refusal, retained as 4 standard semantics).
        None => Ok(ArrayRest::Open),
        Some(ZerxValue::Bool(false)) => Ok(ArrayRest::Closed),
        Some(ZerxValue::Bool(true)) => Ok(ArrayRest::Open),
        Some(schema) => Ok(ArrayRest::Schema(Box::new(import_child(
            schema, ctx, path, "items", None,
        )?))),
    }
}

fn apply_array_constraints(
    obj: &Map,
    path: &[String],
    consumed: &mut HashSet<String>,
) -> Result<(Option<usize>, Option<usize>, bool), ZerxError> {
    let mut min = None;
    let mut max = None;
    let mut unique = false;
    if let Some(raw) = obj.get("minItems") {
        let n = as_non_negative_u64(raw).ok_or_else(|| {
            type_error(
                path,
                ErrorCode::IMPORT_MALFORMED,
                "`minItems` must be a non-negative integer",
            )
        })?;
        min = Some(n as usize);
        consumed.insert("minItems".to_owned());
    }
    if let Some(raw) = obj.get("maxItems") {
        let n = as_non_negative_u64(raw).ok_or_else(|| {
            type_error(
                path,
                ErrorCode::IMPORT_MALFORMED,
                "`maxItems` must be a non-negative integer",
            )
        })?;
        max = Some(n as usize);
        consumed.insert("maxItems".to_owned());
    }
    if let Some(raw) = obj.get("uniqueItems") {
        let u = raw.as_bool().ok_or_else(|| {
            type_error(
                path,
                ErrorCode::IMPORT_MALFORMED,
                "`uniqueItems` must be a boolean",
            )
        })?;
        unique = u;
        consumed.insert("uniqueItems".to_owned());
    }
    Ok((min, max, unique))
}

fn import_array_type(
    obj: &Map,
    ctx: &ImportContext,
    path: &[String],
    consumed: &mut HashSet<String>,
    base: &mut Option<Schema>,
) -> Result<(), ZerxError> {
    let prefix = obj.get("prefixItems").and_then(ZerxValue::as_array);
    let (min, max, unique) = apply_array_constraints(obj, path, consumed)?;
    let rest = array_rest_from_items(obj, prefix.is_some(), ctx, path)?;
    if obj.get("items").is_some() {
        consumed.insert("items".to_owned());
    }
    if let Some(prefix) = prefix {
        let mut items: Vec<Schema> = Vec::new();
        for (i, pi) in prefix.iter().enumerate() {
            items.push(import_child(
                pi,
                ctx,
                path,
                "prefixItems",
                Some(i.to_string()),
            )?);
        }
        consumed.insert("prefixItems".to_owned());
        let n = items.len();
        // Closed prefixItems with compatible bounds is the old closed tuple,
        // exact length and tuple_length_mismatch, including omitted min/max or
        // bracketing values inside n. Out-of-range 4-only bounds stay array
        // semantics because zerx 3 refused them.
        let old_tuple_compatible = min.is_none_or(|m| m <= n) && max.is_none_or(|m| m >= n);
        // Old JSON import always narrowed prefixItems+items:false to an exact
        // tuple. Native 4 import keeps the same tuple for the exported tuple
        // shape (explicit exact min/max), and keeps closed arrays for builder
        // representations that admit shorter arrays.
        let native_tuple_shape = min == Some(n) && max == Some(n);
        let tuple_exact = matches!(rest, ArrayRest::Closed)
            && old_tuple_compatible
            && (ctx.mode == ImportMode::LegacyJson || native_tuple_shape);
        if tuple_exact {
            let mut tb = crate::tuple(items);
            if unique {
                tb = tb.unique_items();
            }
            *base = Some(tb.into());
        } else {
            let mut ab = match rest {
                ArrayRest::Closed => crate::types::array_closed().prefix_items(items),
                ArrayRest::Open => crate::types::array_open().prefix_items(items),
                ArrayRest::Schema(inner) => crate::array(*inner).prefix_items(items),
            };
            if let Some(n) = min {
                ab = ab.min(n);
            }
            if let Some(n) = max {
                ab = ab.max(n);
            }
            if unique {
                ab = ab.unique_items();
            }
            *base = Some(ab.into());
        }
    } else {
        let mut ab = match rest {
            ArrayRest::Closed => crate::types::array_closed(),
            ArrayRest::Open => crate::types::array_open(),
            ArrayRest::Schema(inner) => crate::array(*inner),
        };
        if let Some(n) = min {
            ab = ab.min(n);
        }
        if let Some(n) = max {
            ab = ab.max(n);
        }
        if unique {
            ab = ab.unique_items();
        }
        *base = Some(ab.into());
    }
    Ok(())
}

fn import_object_type(
    obj: &Map,
    ctx: &ImportContext,
    path: &[String],
    consumed: &mut HashSet<String>,
    base: &mut Option<Schema>,
) -> Result<(), ZerxError> {
    let props = obj.get("properties").and_then(ZerxValue::as_object);
    let required: HashSet<&str> = obj
        .get("required")
        .and_then(ZerxValue::as_array)
        .map(|arr| arr.iter().filter_map(ZerxValue::as_str).collect())
        .unwrap_or_default();
    for name in &required {
        if !props.map(|p| p.get(name).is_some()).unwrap_or(false) {
            return Err(type_error(
                path,
                ErrorCode::IMPORT_UNSUPPORTED,
                format!("`required` names `{name}`, which is not declared in `properties`"),
            ));
        }
    }
    let mut fields: Vec<(String, Schema)> = Vec::new();
    if let Some(props) = props {
        for (key, prop_val) in props.iter() {
            let mut field_schema =
                import_child(prop_val, ctx, path, "properties", Some(key.to_owned()))?;
            if required.contains(key) {
                // Explicit required imported fields stay required even with a
                // default (retained 4 capability); the flag separates them from
                // defaulted builder fields.
                field_schema.modifiers.required = true;
            } else if prop_val.get("default").is_none() {
                field_schema = field_schema.optional();
            }
            fields.push((key.to_owned(), field_schema));
        }
    }
    let mut ob = crate::object(fields);
    match obj.get("additionalProperties") {
        Some(ZerxValue::Bool(true)) => {
            ob = ob.passthrough();
        }
        Some(ZerxValue::Object(map)) if map.is_empty() => {
            ob = ob.passthrough();
        }
        Some(ZerxValue::Object(_)) => {
            let mut ap_path = path.to_vec();
            ap_path.push("additionalProperties".to_owned());
            let inner = import_value(
                obj.get("additionalProperties").expect("present"),
                ctx,
                &ap_path,
            )?;
            ob = ob.additional_properties(inner);
        }
        Some(ZerxValue::Bool(false)) | None => {
            if ctx.strip_unknown {
                ob = ob.strip();
            }
        }
        Some(_) => {
            return Err(type_error(
                path,
                ErrorCode::IMPORT_MALFORMED,
                "`additionalProperties` must be a boolean or a schema object",
            ));
        }
    }
    for key in ["properties", "required", "additionalProperties"] {
        if obj.get(key).is_some() {
            consumed.insert(key.to_owned());
        }
    }
    *base = Some(ob.into());
    Ok(())
}

fn format_owned_by_base_marker(_kind: &SchemaKind, fmt: &str) -> bool {
    // The same names zerx 3 skipped when reconstructing a format modifier:
    // semantic markers already carry their marker in the base kind, and
    // email/uuid live in validators. Untyped marker formats are annotations
    // old import dropped rather than re-exported.
    matches!(
        fmt,
        "buffer" | "record" | "json" | "jsonschema" | "uri" | "url" | "email" | "uuid"
    )
}

#[allow(clippy::too_many_arguments)]
fn finish_import_node(
    mut base: Option<Schema>,
    had_base_before_markers: bool,
    obj: &Map,
    spec: Option<TypeSpec>,
    fmt: Option<&str>,
    path: &[String],
    consumed: &HashSet<String>,
    ctx: &ImportContext,
) -> Result<Schema, ZerxError> {
    if !had_base_before_markers {
        if let Some(s) = spec {
            if s.nullable {
                if let Some(b) = base.take() {
                    base = Some(b.nullable());
                }
            }
        }
    }
    let mut schema = base.unwrap_or_else(|| crate::any().into());

    if let Some(desc) = obj.get("description").and_then(ZerxValue::as_str) {
        schema = schema.describe(desc);
    }
    if let Some(title) = obj.get("title").and_then(ZerxValue::as_str) {
        schema = schema.title(title);
    }
    if let Some(def_val) = obj.get("default") {
        let zv = payload(def_val, path)?;
        schema = schema.default(zv);
    }
    if let Some(examples) = obj.get("examples").and_then(ZerxValue::as_array) {
        let mut values = Vec::with_capacity(examples.len());
        for example in examples {
            values.push(payload(example, path)?);
        }
        schema = schema.examples(values);
    }
    if matches!(obj.get("deprecated"), Some(ZerxValue::Bool(true))) {
        schema = schema.deprecated();
    }
    if matches!(obj.get("readOnly"), Some(ZerxValue::Bool(true))) {
        schema = schema.read_only();
    }
    if matches!(obj.get("writeOnly"), Some(ZerxValue::Bool(true))) {
        schema = schema.write_only();
    }
    if let Some(mime) = obj.get("contentMediaType").and_then(ZerxValue::as_str) {
        schema = schema.mime_format(mime);
    }
    if let Some(fmt_str) = fmt {
        if !format_owned_by_base_marker(&schema.kind, fmt_str) {
            schema = schema.format(fmt_str);
        }
    }

    // Every assertion keyword must be consumed, vacuous for the declared type,
    // or refused. Unknown unassertive keys already passed the raw vocabulary
    // scan; remaining ones are preserved as annotations in `meta`.
    for key in obj.keys() {
        if !assertion_applicability(key) {
            continue;
        }
        if consumed.contains(key) {
            continue;
        }
        if IMPORT_UNSUPPORTED_STRUCTURAL.contains(&key) {
            return Err(type_error(
                path,
                ErrorCode::IMPORT_UNSUPPORTED,
                format!("`{key}` is not representable in zerx"),
            ));
        }
        if key == "type" || key == "enum" || key == "const" {
            continue;
        }
        let spec_applicable = match spec {
            Some(s) => {
                let unaffected = match key {
                    "minLength" | "maxLength" | "pattern" => s.name != TypeName::String,
                    "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum"
                    | "multipleOf" => !matches!(s.name, TypeName::Number | TypeName::Integer),
                    "minItems" | "maxItems" | "uniqueItems" | "items" | "prefixItems" => {
                        s.name != TypeName::Array
                    }
                    "properties"
                    | "required"
                    | "additionalProperties"
                    | "minProperties"
                    | "maxProperties" => s.name != TypeName::Object,
                    _ => false,
                };
                !unaffected
            }
            None => true,
        };
        if !spec_applicable {
            continue;
        }
        return Err(type_error(
            path,
            ErrorCode::IMPORT_UNSUPPORTED,
            format!("`{key}` cannot be enforced on this node"),
        ));
    }

    const IMPORT_HANDLED: &[&str] = &[
        "type",
        "properties",
        "required",
        "additionalProperties",
        "items",
        "prefixItems",
        "enum",
        "const",
        "anyOf",
        "oneOf",
        "$ref",
        "discriminator",
        "minLength",
        "maxLength",
        "pattern",
        "minimum",
        "maximum",
        "minItems",
        "maxItems",
        "uniqueItems",
        "format",
        "contentMediaType",
        "description",
        "title",
        "default",
        "examples",
        "deprecated",
        "readOnly",
        "writeOnly",
        "$defs",
        "$schema",
    ];
    for (key, val) in obj.iter() {
        if IMPORT_HANDLED.contains(&key) || assertion_applicability(key) {
            continue;
        }
        let zv = payload(val, path)?;
        schema = schema.meta(key, zv);
    }
    let _ = ctx;
    Ok(schema)
}

// ---------------------------------------------------------------------------
// Public import surface
// ---------------------------------------------------------------------------

pub fn from_value_schema(value: &ZerxValue) -> Result<Schema, ZerxError> {
    from_value_schema_with(value, &ImportOptions::default())
}

pub fn from_value_schema_with(
    value: &ZerxValue,
    opts: &ImportOptions,
) -> Result<Schema, ZerxError> {
    from_value_schema_mode(value, opts, ImportMode::Native)
}

pub(crate) fn from_value_schema_legacy_with(
    value: &ZerxValue,
    opts: &ImportOptions,
) -> Result<Schema, ZerxError> {
    from_value_schema_mode(value, opts, ImportMode::LegacyJson)
}

fn from_value_schema_mode(
    value: &ZerxValue,
    opts: &ImportOptions,
    mode: ImportMode,
) -> Result<Schema, ZerxError> {
    if document_depth_exceeds(value, MAX_IMPORT_DOCUMENT_DEPTH) {
        return Err(import_document_depth_error());
    }
    raw_scan_schema(value, &opts.vocabulary, &[], 0)?;
    let mut def_docs: Vec<(String, ZerxValue)> = Vec::new();
    collect_definitions(value, &mut def_docs, 0)?;
    let mut def_names = HashSet::new();
    for (name, _) in &def_docs {
        def_names.insert(name.clone());
    }
    let ctx = ImportContext {
        defs: def_names,
        strip_unknown: opts.strip_unknown,
        mode,
        depth: Cell::new(0),
        phase: Cell::new(ImportPhase::Lookup),
        records: RefCell::new(Vec::new()),
        cache: RefCell::new(HashMap::new()),
    };
    let mut definitions: Vec<(String, Schema)> = Vec::with_capacity(def_docs.len());
    for (name, doc) in &def_docs {
        let path = vec!["$defs".to_owned(), name.clone()];
        let schema = import_with_stack(doc, &path, &ctx)?;
        definitions.push((name.clone(), schema));
    }
    let mut schema = import_with_stack(value, &[], &ctx)?;
    if !definitions.is_empty() {
        schema = schema.with_definitions(definitions);
    }
    Ok(schema.with_vocabulary(opts.vocabulary.clone()))
}

/// Convert a JSON Schema document into the native value shape before the core
/// importer. The document bound is checked by the caller on the raw JSON value.
pub(crate) fn json_document_to_zerx(value: &serde_json::Value) -> Result<ZerxValue, ZerxError> {
    enum Task<'a> {
        Convert(&'a serde_json::Value, usize),
        FinishArray(usize),
        FinishObject(&'a serde_json::Map<String, serde_json::Value>),
    }
    let mut stack: Vec<Task<'_>> = vec![Task::Convert(value, 0)];
    let mut results: Vec<ZerxValue> = Vec::new();
    let outcome = (|| -> Result<(), ZerxError> {
        while let Some(task) = stack.pop() {
            match task {
                Task::Convert(value, depth) => {
                    if depth > MAX_IMPORT_DOCUMENT_DEPTH {
                        return Err(import_document_depth_error());
                    }
                    match value {
                        serde_json::Value::Null => results.push(ZerxValue::Null),
                        serde_json::Value::Bool(b) => results.push(ZerxValue::Bool(*b)),
                        serde_json::Value::Number(number) => {
                            results.push(crate::numeric::json_number_to_zerx(number)?);
                        }
                        serde_json::Value::String(s) => {
                            results.push(ZerxValue::String(s.clone()));
                        }
                        serde_json::Value::Array(items) => {
                            stack.push(Task::FinishArray(items.len()));
                            for item in items.iter().rev() {
                                stack.push(Task::Convert(item, depth + 1));
                            }
                        }
                        serde_json::Value::Object(map) => {
                            stack.push(Task::FinishObject(map));
                            for item in map.values().rev() {
                                stack.push(Task::Convert(item, depth + 1));
                            }
                        }
                    }
                }
                Task::FinishArray(len) => {
                    let start = results.len().saturating_sub(len);
                    let out: Vec<ZerxValue> = results.drain(start..).collect();
                    results.push(ZerxValue::Array(out));
                }
                Task::FinishObject(map) => {
                    let len = map.len();
                    let start = results.len().saturating_sub(len);
                    let values: Vec<ZerxValue> = results.drain(start..).collect();
                    let mut out = Map::new();
                    for (key, value) in map.keys().zip(values) {
                        out.insert(key.clone(), value);
                    }
                    results.push(ZerxValue::Object(out));
                }
            }
        }
        Ok(())
    })();
    if let Err(err) = outcome {
        for value in results.drain(..) {
            crate::value::dispose(value);
        }
        return Err(err);
    }
    results.pop().ok_or_else(import_document_depth_error)
}

#[cfg(test)]
pub(crate) fn json_document_to_zerx_for_tests(value: &serde_json::Value) -> ZerxValue {
    json_document_to_zerx(value).expect("test document converts")
}
