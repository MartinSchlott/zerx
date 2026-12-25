// ZerxError is intentionally structured for rich diagnostics; boxing it
// everywhere would worsen ergonomics for callers who always handle the Ok path.
#![allow(clippy::result_large_err)]

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::schema::DiscriminantKey;
use crate::schema::{
    ArrayRest, DiscriminatorState, Extras, Modifiers, Schema, SchemaKind, Validator,
    MAX_IMPORT_DOCUMENT_DEPTH, MAX_PARSE_DEPTH,
};
use crate::types::{self, BoundRepr, NumberBound};
use crate::vocabulary::{BuiltinFormat, FormatEntry, Vocabulary};
use crate::{ErrorCode, Map, ZerxError, ZerxValue};

pub(crate) type NodeId = usize;

#[derive(Clone)]
pub(crate) struct CompiledObject {
    pub(crate) shape: Vec<(String, NodeId)>,
    pub(crate) shape_index: HashMap<String, usize>,
    /// Ascending shape indices of the fields that admit only constants.
    pub(crate) constants: Vec<usize>,
    pub(crate) extras: CompiledExtras,
    pub(crate) strip: bool,
    pub(crate) all_optional: bool,
    pub(crate) prestrip: Vec<String>,
}

#[derive(Clone)]
pub(crate) enum CompiledExtras {
    Closed,
    Open,
    Schema(NodeId),
}

#[derive(Clone)]
pub(crate) struct CompiledArray {
    pub(crate) prefix: Vec<NodeId>,
    pub(crate) rest: CompiledRest,
}

#[derive(Clone)]
pub(crate) enum CompiledRest {
    Closed,
    Open,
    Schema(NodeId),
}

#[derive(Clone)]
pub(crate) struct CompiledDiscriminatedUnion {
    pub(crate) key: String,
    pub(crate) variants: Vec<NodeId>,
    pub(crate) map: HashMap<DiscriminantKey, usize>,
    pub(crate) allowed: Vec<String>,
}

#[derive(Clone)]
pub(crate) enum NodeKind {
    Any,
    String,
    Number { integer: bool, float_only: bool },
    Boolean,
    Enum(Vec<String>),
    Null,
    Object(CompiledObject),
    Array(CompiledArray),
    Record(NodeId),
    Tuple(Vec<NodeId>),
    Union(Vec<NodeId>),
    OneOf(Vec<NodeId>),
    DiscriminatedUnion(CompiledDiscriminatedUnion),
    Literal(ZerxValue),
    Buffer,
    Uri,
    Url,
    Json,
    JsonSchema,
    Ref(NodeId),
}

pub(crate) struct Node {
    pub(crate) kind: NodeKind,
    pub(crate) modifiers: Modifiers,
    pub(crate) validators: Vec<Arc<dyn Validator>>,
    pub(crate) format_check: Option<FormatEntry>,
    pub(crate) plain_any: bool,
}

pub(crate) struct Arena {
    pub(crate) nodes: Vec<Node>,
    pub(crate) root: NodeId,
    pub(crate) defs: Vec<(String, NodeId)>,
    pub(crate) def_names_by_id: HashMap<NodeId, String>,
    pub(crate) vocabulary: Vocabulary,
}

/// An executable, frozen schema graph.
#[derive(Clone)]
pub struct CompiledSchema {
    pub(crate) arena: Arc<Arena>,
}

impl std::fmt::Debug for CompiledSchema {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompiledSchema")
            .field("nodes", &self.arena.nodes.len())
            .field("root", &self.arena.root)
            .field("defs", &self.arena.defs.len())
            .finish()
    }
}

impl CompiledSchema {
    pub(crate) fn arena(&self) -> &Arena {
        &self.arena
    }

    pub(crate) fn root_id(&self) -> NodeId {
        self.arena.root
    }

    pub fn check(&self, value: &ZerxValue) -> Result<(), ZerxError> {
        self.arena.check_node(self.arena.root, value, 0)
    }

    pub fn parse(&self, value: ZerxValue) -> Result<ZerxValue, ZerxError> {
        self.arena.parse_node(self.arena.root, value, 0)
    }

    pub fn validate<T: serde::Serialize + ?Sized>(
        &self,
        value: &T,
    ) -> Result<ZerxValue, ZerxError> {
        let serialized = ZerxValue::from_serialize(value)?;
        self.parse(serialized)
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn compile_error(code: ErrorCode, path: &[String], message: impl Into<String>) -> ZerxError {
    ZerxError::new(code, message).at(path.to_vec())
}

fn prepend(mut err: ZerxError, segment: impl Into<String>) -> ZerxError {
    err.path.insert(0, segment.into());
    err
}

fn depth_error() -> ZerxError {
    ZerxError::new(
        ErrorCode::PARSE_DEPTH_EXCEEDED,
        format!("parse depth exceeded maximum of {MAX_PARSE_DEPTH}"),
    )
}

// Input/container nesting and same-value schema traversal are separate
// budgets. The first one is the public MAX_PARSE_DEPTH bound; the latter is an
// internal guard so a long ref/union chain cannot consume the debug stack or
// run without bound while staying on one value.
pub(crate) const MAX_SAME_VALUE_STEPS: usize = 1024;

pub(crate) fn same_value_limit_error() -> ZerxError {
    ZerxError::new(
        ErrorCode::PARSE_DEPTH_EXCEEDED,
        format!("schema traversal exceeded maximum of {MAX_SAME_VALUE_STEPS} same-value steps"),
    )
}

/// Resource exhaustion is fatal and must never be folded into a branch
/// mismatch by a union, oneOf, default check, SchemaView alternative or Lua
/// candidate selection.
pub(crate) fn is_resource_exhaustion(err: &ZerxError) -> bool {
    err.code == ErrorCode::PARSE_DEPTH_EXCEEDED
}

/// Counts the schema nodes a borrowed check visits, so that tests can pin its
/// cost without measuring time.
#[cfg(test)]
pub(crate) mod visit_probe {
    use std::cell::Cell;

    thread_local! {
        static VISITS: Cell<usize> = const { Cell::new(0) };
    }

    pub(crate) fn note() {
        VISITS.with(|c| c.set(c.get() + 1));
    }

    /// The visits since the last call.
    pub(crate) fn take() -> usize {
        VISITS.with(|c| c.replace(0))
    }
}

fn is_container_value(value: &ZerxValue) -> bool {
    matches!(value, ZerxValue::Array(_) | ZerxValue::Object(_))
}

// ---------------------------------------------------------------------------
// Builder collection and vocabulary scan
// ---------------------------------------------------------------------------

fn collect_definitions(
    schema: &Schema,
    out: &mut Vec<(String, Schema)>,
    seen: &mut HashSet<String>,
    depth: usize,
) -> Result<(), ZerxError> {
    enum Task<'a> {
        Visit(&'a Schema, usize),
        Add(&'a str, &'a Schema, usize),
    }
    let mut stack: Vec<Task<'_>> = vec![Task::Visit(schema, depth)];
    while let Some(task) = stack.pop() {
        match task {
            Task::Visit(schema, depth) => {
                if depth >= MAX_IMPORT_DOCUMENT_DEPTH {
                    return Err(compile_error(
                        ErrorCode::COMPILE_INVALID,
                        &[],
                        "schema nesting exceeds the compile depth limit",
                    ));
                }
                let mut ordered: Vec<Task<'_>> = Vec::new();
                for (name, def) in &schema.definitions {
                    ordered.push(Task::Add(name, def, depth));
                    ordered.push(Task::Visit(def, depth + 1));
                }
                match &schema.kind {
                    SchemaKind::Object(body) => {
                        for (_, field) in &body.shape {
                            ordered.push(Task::Visit(field, depth + 1));
                        }
                        if let Extras::Schema(extra) = &body.extras {
                            ordered.push(Task::Visit(extra, depth + 1));
                        }
                    }
                    SchemaKind::Array(body) => {
                        for item in &body.prefix {
                            ordered.push(Task::Visit(item, depth + 1));
                        }
                        if let ArrayRest::Schema(rest) = &body.rest {
                            ordered.push(Task::Visit(rest, depth + 1));
                        }
                    }
                    SchemaKind::Record(inner) => {
                        ordered.push(Task::Visit(inner, depth + 1));
                    }
                    SchemaKind::Tuple(items) => {
                        for item in items {
                            ordered.push(Task::Visit(item, depth + 1));
                        }
                    }
                    SchemaKind::Union(variants) | SchemaKind::OneOf(variants) => {
                        for variant in variants {
                            ordered.push(Task::Visit(variant, depth + 1));
                        }
                    }
                    SchemaKind::DiscriminatedUnion(body) => {
                        for variant in &body.variants {
                            ordered.push(Task::Visit(variant, depth + 1));
                        }
                    }
                    _ => {}
                }
                for task in ordered.into_iter().rev() {
                    stack.push(task);
                }
            }
            Task::Add(name, def, _depth) => {
                if !seen.insert(name.to_owned()) {
                    return Err(compile_error(
                        ErrorCode::DUPLICATE_DEFINITION,
                        &["$defs".to_owned(), name.to_owned()],
                        format!("duplicate definition `{name}` in the merged root namespace"),
                    ));
                }
                out.push((name.to_owned(), def.clone()));
                // Nested definition scopes merge into the same root namespace.
                // A repeated name is a conflicting declaration, never a silent
                // rebase of one scope onto another.
            }
        }
    }
    Ok(())
}

fn value_type_mask(value: &ZerxValue) -> u8 {
    use crate::vocabulary::type_bit_of_value;
    let mut mask = type_bit_of_value(value);
    match value {
        ZerxValue::Array(items) => {
            for item in items {
                mask |= value_type_mask(item);
            }
        }
        ZerxValue::Object(map) => {
            for value in map.values() {
                mask |= value_type_mask(value);
            }
        }
        _ => {}
    }
    mask
}

fn check_type_mask(
    mask: u8,
    vocabulary: &Vocabulary,
    path: &[String],
    keyword: &str,
) -> Result<(), ZerxError> {
    let allowed = vocabulary.admitted_types();
    if mask & !allowed != 0 {
        let forbidden = mask & !allowed;
        let mut p = path.to_vec();
        p.push(keyword.to_owned());
        return Err(compile_error(
            ErrorCode::VOCABULARY_VIOLATION,
            &p,
            format!(
                "schema position uses a type excluded by the vocabulary ({})",
                Vocabulary::describe_type_bit(forbidden.isolate_lowest_one())
            ),
        ));
    }
    Ok(())
}

fn keyword_allowed(
    keyword: &str,
    vocabulary: &Vocabulary,
    path: &[String],
) -> Result<(), ZerxError> {
    if !vocabulary.allows_keyword(keyword) {
        let mut p = path.to_vec();
        p.push(keyword.to_owned());
        return Err(compile_error(
            ErrorCode::VOCABULARY_VIOLATION,
            &p,
            format!("keyword `{keyword}` is not permitted by the vocabulary"),
        ));
    }
    Ok(())
}

fn validator_contribution_keys(
    validators: &[Arc<dyn Validator>],
) -> (Vec<String>, Vec<String>, Option<String>) {
    let mut keys = Vec::new();
    let mut formats = Vec::new();
    let mut pattern = None;
    for validator in validators {
        if let Some(ZerxValue::Object(map)) = validator.native_schema() {
            for (key, value) in map.iter() {
                keys.push(key.to_owned());
                if key == "format" {
                    if let ZerxValue::String(s) = value {
                        formats.push(s.clone());
                    }
                } else if key == "pattern" {
                    if let ZerxValue::String(s) = value {
                        pattern = Some(s.clone());
                    }
                }
            }
        } else {
            for (key, value) in validator.json_schema() {
                keys.push(key.clone());
                if key == "format" {
                    if let Some(s) = value.as_str() {
                        formats.push(s.to_owned());
                    }
                } else if key == "pattern" {
                    if let Some(s) = value.as_str() {
                        pattern = Some(s.to_owned());
                    }
                }
            }
        }
    }
    (keys, formats, pattern)
}

fn base_keywords(kind: &SchemaKind) -> Vec<&'static str> {
    match kind {
        SchemaKind::Any => vec![],
        SchemaKind::String | SchemaKind::Number { .. } | SchemaKind::Boolean | SchemaKind::Null => {
            vec!["type"]
        }
        SchemaKind::Object(_) => vec!["type", "properties", "additionalProperties"],
        SchemaKind::Array(_) => vec!["type", "items"],
        SchemaKind::Tuple(_) => vec!["type", "items", "minItems", "maxItems"],
        SchemaKind::Buffer | SchemaKind::Uri | SchemaKind::Url | SchemaKind::JsonSchema => {
            vec!["type", "format"]
        }
        SchemaKind::Enum(_) => vec!["enum"],
        SchemaKind::Record(_) => vec!["type", "format", "properties", "additionalProperties"],
        SchemaKind::Union(_) => vec!["anyOf"],
        SchemaKind::OneOf(_) => vec!["oneOf"],
        SchemaKind::DiscriminatedUnion(_) => vec!["oneOf", "discriminator"],
        SchemaKind::Literal(_) => vec!["const"],
        SchemaKind::Json => vec!["format"],
        SchemaKind::Reference(_) => vec!["$ref"],
    }
}

fn scan_vocabulary(
    schema: &Schema,
    vocabulary: &Vocabulary,
    path: &[String],
    depth: usize,
) -> Result<(), ZerxError> {
    let mut stack: Vec<(&Schema, Vec<String>, usize)> = vec![(schema, path.to_vec(), depth)];
    while let Some((schema, path, depth)) = stack.pop() {
        if depth >= MAX_IMPORT_DOCUMENT_DEPTH {
            return Err(compile_error(
                ErrorCode::COMPILE_INVALID,
                &path,
                "schema nesting exceeds the compile depth limit",
            ));
        }
        let path = path.as_slice();
        // Keywords used by this schema position (never property names or literal
        // payload object keys).
        let mut keys: Vec<String> = base_keywords(&schema.kind)
            .into_iter()
            .map(str::to_owned)
            .collect();
        if matches!(schema.kind, SchemaKind::Array(ref body) if !body.prefix.is_empty())
            || matches!(schema.kind, SchemaKind::Tuple(_))
        {
            keys.push("prefixItems".to_owned());
        }
        if !schema.definitions.is_empty() {
            keys.push("$defs".to_owned());
        }
        if matches!(
            schema.kind,
            SchemaKind::Object(_) | SchemaKind::Tuple(_) | SchemaKind::DiscriminatedUnion(_)
        ) {
            // Object `required` is emitted only when a field is required; being
            // conservative about a builder that carries no required fields avoids
            // forbidding a keyword the export never writes.
            match &schema.kind {
                SchemaKind::Object(body) => {
                    let has_required = !body.all_optional
                        && body.shape.iter().any(|(_, field)| {
                            field.modifiers.required
                                || (!field.modifiers.optional && field.modifiers.default.is_none())
                        });
                    if has_required {
                        keys.push("required".to_owned());
                    }
                }
                SchemaKind::Tuple(items) if !items.is_empty() => {}
                SchemaKind::DiscriminatedUnion(_) => {}
                _ => {}
            }
        }
        let (validator_keys, validator_formats, pattern) =
            validator_contribution_keys(&schema.validators);
        keys.extend(validator_keys);
        let m = &schema.modifiers;
        if m.description.is_some() {
            keys.push("description".to_owned());
        }
        if m.title.is_some() {
            keys.push("title".to_owned());
        }
        if m.default.is_some() {
            keys.push("default".to_owned());
        }
        if !m.examples.is_empty() {
            keys.push("examples".to_owned());
        }
        if m.deprecated {
            keys.push("deprecated".to_owned());
        }
        if m.read_only {
            keys.push("readOnly".to_owned());
        }
        if m.write_only {
            keys.push("writeOnly".to_owned());
        }
        if m.mime.is_some() {
            keys.push("contentMediaType".to_owned());
        }
        if m.format.is_some() {
            keys.push("format".to_owned());
        }
        for key in m.meta.keys() {
            keys.push(key.to_owned());
        }
        for key in keys {
            keyword_allowed(&key, vocabulary, path)?;
        }

        // Format names are a vocabulary-scanned part of the position.
        if let Some(ref fmt) = m.format {
            if !vocabulary.allows_format(fmt) {
                let mut p = path.to_vec();
                p.push("format".to_owned());
                return Err(compile_error(
                    ErrorCode::VOCABULARY_VIOLATION,
                    &p,
                    format!("format `{fmt}` is not permitted by the vocabulary"),
                ));
            }
        }
        for fmt in &validator_formats {
            if !vocabulary.allows_format(fmt) {
                let mut p = path.to_vec();
                p.push("format".to_owned());
                return Err(compile_error(
                    ErrorCode::VOCABULARY_VIOLATION,
                    &p,
                    format!("format `{fmt}` is not permitted by the vocabulary"),
                ));
            }
        }
        if let Some(src) = pattern {
            if crate::ecma_regex::compile(&src).is_err() {
                let mut p = path.to_vec();
                p.push("pattern".to_owned());
                return Err(compile_error(
                    ErrorCode::PATTERN_INVALID,
                    &p,
                    "pattern is invalid",
                ));
            }
        }

        // Explicit type/class positions must stay within the vocabulary domain.
        let float_marker = m.format.as_deref() == Some("float");
        match &schema.kind {
            SchemaKind::Any
            | SchemaKind::Json
            | SchemaKind::Union(_)
            | SchemaKind::OneOf(_)
            | SchemaKind::Reference(_) => {}
            SchemaKind::String | SchemaKind::Enum(_) | SchemaKind::Uri | SchemaKind::Url => {
                check_type_mask(crate::vocabulary::TYPE_STRING, vocabulary, path, "type")?;
            }
            SchemaKind::Number { integer } => {
                if *integer {
                    check_type_mask(crate::vocabulary::TYPE_INTEGER, vocabulary, path, "type")?;
                } else if float_marker {
                    check_type_mask(crate::vocabulary::TYPE_FLOAT, vocabulary, path, "type")?;
                } else {
                    check_type_mask(
                        crate::vocabulary::TYPE_INTEGER | crate::vocabulary::TYPE_FLOAT,
                        vocabulary,
                        path,
                        "type",
                    )?;
                }
            }
            SchemaKind::Boolean => {
                check_type_mask(crate::vocabulary::TYPE_BOOL, vocabulary, path, "type")?;
            }
            SchemaKind::Null => {
                check_type_mask(crate::vocabulary::TYPE_NULL, vocabulary, path, "type")?;
            }
            SchemaKind::Object(_)
            | SchemaKind::Record(_)
            | SchemaKind::DiscriminatedUnion(_)
            | SchemaKind::JsonSchema => {
                check_type_mask(crate::vocabulary::TYPE_OBJECT, vocabulary, path, "type")?;
            }
            SchemaKind::Array(_) | SchemaKind::Tuple(_) => {
                check_type_mask(crate::vocabulary::TYPE_ARRAY, vocabulary, path, "type")?;
            }
            SchemaKind::Buffer => {
                check_type_mask(crate::vocabulary::TYPE_BYTES, vocabulary, path, "type")?;
            }
            SchemaKind::Literal(value) => {
                check_type_mask(value_type_mask(value), vocabulary, path, "const")?;
            }
        }
        if m.nullable
            && !matches!(schema.kind, SchemaKind::Any | SchemaKind::Json)
            && !vocabulary.allows_type(crate::vocabulary::TYPE_NULL)
        {
            return Err(compile_error(
                ErrorCode::VOCABULARY_VIOLATION,
                path,
                "nullable adds the null type, which the vocabulary excludes",
            ));
        }

        let mut children: Vec<(&Schema, Vec<String>, usize)> = Vec::new();
        match &schema.kind {
            SchemaKind::Object(body) => {
                for (name, field) in &body.shape {
                    let mut p = path.to_vec();
                    p.push("properties".to_owned());
                    p.push(name.clone());
                    children.push((field, p, depth + 1));
                }
                if let Extras::Schema(extra) = &body.extras {
                    let mut p = path.to_vec();
                    p.push("additionalProperties".to_owned());
                    children.push((extra, p, depth + 1));
                }
            }
            SchemaKind::Array(body) => {
                for (i, item) in body.prefix.iter().enumerate() {
                    let mut p = path.to_vec();
                    p.push("prefixItems".to_owned());
                    p.push(i.to_string());
                    children.push((item, p, depth + 1));
                }
                if let ArrayRest::Schema(rest) = &body.rest {
                    let mut p = path.to_vec();
                    p.push("items".to_owned());
                    children.push((rest, p, depth + 1));
                }
            }
            SchemaKind::Record(inner) => {
                let mut p = path.to_vec();
                p.push("additionalProperties".to_owned());
                children.push((inner, p, depth + 1));
            }
            SchemaKind::Tuple(items) => {
                for (i, item) in items.iter().enumerate() {
                    let mut p = path.to_vec();
                    p.push("prefixItems".to_owned());
                    p.push(i.to_string());
                    children.push((item, p, depth + 1));
                }
            }
            SchemaKind::Union(variants) => {
                for (i, variant) in variants.iter().enumerate() {
                    let mut p = path.to_vec();
                    p.push("anyOf".to_owned());
                    p.push(i.to_string());
                    children.push((variant, p, depth + 1));
                }
            }
            SchemaKind::OneOf(variants) => {
                for (i, variant) in variants.iter().enumerate() {
                    let mut p = path.to_vec();
                    p.push("oneOf".to_owned());
                    p.push(i.to_string());
                    children.push((variant, p, depth + 1));
                }
            }
            SchemaKind::DiscriminatedUnion(body) => {
                for (i, variant) in body.variants.iter().enumerate() {
                    let mut p = path.to_vec();
                    p.push("oneOf".to_owned());
                    p.push(i.to_string());
                    children.push((variant, p, depth + 1));
                }
            }
            _ => {}
        }
        for (name, def) in &schema.definitions {
            let mut p = path.to_vec();
            p.push("$defs".to_owned());
            p.push(name.clone());
            children.push((def, p, depth + 1));
        }
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Compile
// ---------------------------------------------------------------------------

struct Compiler<'a> {
    vocabulary: Vocabulary,
    nodes: Vec<Option<Node>>,
    paths: Vec<Vec<String>>,
    definitions: HashMap<String, NodeId>,
    defs: Vec<(String, NodeId)>,
    def_names_by_id: HashMap<NodeId, String>,
    _marker: std::marker::PhantomData<&'a ()>,
}

fn resolve_format(
    schema: &Schema,
    kind: &NodeKind,
    vocabulary: &Vocabulary,
    path: &[String],
) -> Result<Option<FormatEntry>, ZerxError> {
    let Some(name) = schema.modifiers.format.as_deref() else {
        return Ok(None);
    };
    // Legacy marker spellings and built-in annotation formats are annotations
    // unless the node kind itself is that special type (which establishes the
    // export marker in its base map). zerx 3 never turned a marker mismatch or
    // an unknown user format into a compile failure.
    let annotation_always = matches!(
        name,
        "buffer" | "record" | "json" | "jsonschema" | "uri" | "url" | "float"
    );
    if annotation_always {
        return Ok(None);
    }
    let entry = vocabulary.format_entry(name);
    let Some(entry) = entry else {
        if vocabulary.allows_format(name) {
            return Ok(None);
        }
        let mut p = path.to_vec();
        p.push("format".to_owned());
        return Err(compile_error(
            ErrorCode::VOCABULARY_VIOLATION,
            &p,
            format!("format `{name}` is not permitted by the vocabulary"),
        ));
    };
    // Standard built-ins email/uuid/uri/url keep their old pathways: typed
    // import creates a validator or kind, while a bare format modifier stays
    // annotation-only. Caller-registered predicates (`check.is_some()`) are
    // the explicit format enforcement feature and stay enforced.
    let resolved = match entry.builtin {
        BuiltinFormat::None if entry.check.is_some() => Some(entry.clone()),
        _ => None,
    };
    if let Some(entry) = &resolved {
        if let Some(binding) = entry.binding {
            if !format_binding_can_apply(kind, binding, vocabulary) {
                let mut p = path.to_vec();
                p.push("format".to_owned());
                return Err(compile_error(
                    ErrorCode::COMPILE_INVALID,
                    &p,
                    format!("format `{name}` is bound to a value class this schema cannot produce"),
                ));
            }
        }
    }
    Ok(resolved)
}

fn format_binding_can_apply(
    kind: &NodeKind,
    binding: crate::vocabulary::FormatBinding,
    vocabulary: &Vocabulary,
) -> bool {
    use crate::vocabulary::FormatBinding;
    let string = matches!(
        kind,
        NodeKind::String | NodeKind::Uri | NodeKind::Url | NodeKind::Enum(_)
    );
    let bytes = matches!(kind, NodeKind::Buffer);
    match kind {
        NodeKind::String | NodeKind::Uri | NodeKind::Url | NodeKind::Enum(_) => {
            binding == FormatBinding::String
        }
        NodeKind::Buffer => binding == FormatBinding::Bytes,
        NodeKind::Literal(value) => match binding {
            FormatBinding::String => matches!(value, ZerxValue::String(_)),
            FormatBinding::Bytes => matches!(value, ZerxValue::Bytes(_)),
        },
        NodeKind::Any | NodeKind::Json => {
            let admitted = vocabulary.admitted_types();
            match binding {
                FormatBinding::String => admitted & crate::vocabulary::TYPE_STRING != 0,
                FormatBinding::Bytes => admitted & crate::vocabulary::TYPE_BYTES != 0,
            }
        }
        NodeKind::Union(_)
        | NodeKind::OneOf(_)
        | NodeKind::DiscriminatedUnion(_)
        | NodeKind::Ref(_) => true,
        _ => string || bytes,
    }
}

impl<'a> Compiler<'a> {
    fn alloc(&mut self, path: Vec<String>) -> NodeId {
        let id = self.nodes.len();
        self.nodes.push(None);
        self.paths.push(path);
        id
    }

    fn modifiers_are_default(modifiers: &Modifiers) -> bool {
        !modifiers.optional
            && !modifiers.required
            && !modifiers.nullable
            && modifiers.default.is_none()
            && modifiers.description.is_none()
            && modifiers.refine.is_empty()
            && modifiers.format.is_none()
            && modifiers.mime.is_none()
            && !modifiers.deprecated
            && !modifiers.read_only
            && !modifiers.write_only
            && modifiers.meta.is_empty()
            && modifiers.examples.is_empty()
            && modifiers.title.is_none()
            && !modifiers.defective
            && modifiers.cycle_path.is_none()
    }

    fn node_is_collapsible_open(&self, id: NodeId) -> bool {
        // Navigation dominance and document shorthand are different notions:
        // Json and annotated Any nodes still dominate check/navigation as
        // unconstrained, but only an unmodified, non-Json Any has an export
        // equivalent to the virtual open shorthand (`true`). Collapsing a
        // Json node would drop its `format: "json"` marker, and collapsing an
        // annotated Any would drop the annotation and break native fixpoint.
        self.nodes
            .get(id)
            .and_then(|n| n.as_ref())
            .is_some_and(|n| {
                matches!(n.kind, NodeKind::Any)
                    && n.validators.is_empty()
                    && Self::modifiers_are_default(&n.modifiers)
                    && n.format_check.as_ref().is_none_or(|entry| {
                        entry.builtin == BuiltinFormat::None && entry.check.is_none()
                    })
            })
    }

    fn finish_node(
        &mut self,
        schema: &Schema,
        target: Option<NodeId>,
        mut path: Vec<String>,
        kind: NodeKind,
    ) -> Result<NodeId, ZerxError> {
        if let Some(relative) = &schema.modifiers.cycle_path {
            path.extend(relative.iter().cloned());
        }
        let format_check = resolve_format(schema, &kind, &self.vocabulary, &path)?;
        let has_predicate = format_check
            .as_ref()
            .is_some_and(|entry| entry.builtin != BuiltinFormat::None || entry.check.is_some());
        let plain_any = matches!(kind, NodeKind::Any | NodeKind::Json)
            && schema.validators.is_empty()
            && schema.modifiers.refine.is_empty()
            && !has_predicate;
        let id = match target {
            Some(id) => {
                if schema.modifiers.cycle_path.is_some() {
                    self.paths[id] = path;
                }
                id
            }
            None => self.alloc(path),
        };
        self.nodes[id] = Some(Node {
            kind,
            modifiers: schema.modifiers.clone(),
            validators: schema.validators.clone(),
            format_check,
            plain_any,
        });
        Ok(id)
    }

    fn compile_node(
        &mut self,
        schema: &Schema,
        path: Vec<String>,
        depth: usize,
    ) -> Result<NodeId, ZerxError> {
        self.compile_node_target(schema, path, depth, None)
    }

    fn compile_node_target(
        &mut self,
        schema: &Schema,
        path: Vec<String>,
        depth: usize,
        target: Option<NodeId>,
    ) -> Result<NodeId, ZerxError> {
        enum Task<'a> {
            Node {
                schema: &'a Schema,
                path: Vec<String>,
                depth: usize,
                target: Option<NodeId>,
            },
            FinishObject {
                schema: &'a Schema,
                path: Vec<String>,
                target: Option<NodeId>,
                props: usize,
                has_extra: bool,
            },
            FinishArray {
                schema: &'a Schema,
                path: Vec<String>,
                target: Option<NodeId>,
                prefix: usize,
                has_rest: bool,
            },
            FinishRecord {
                schema: &'a Schema,
                path: Vec<String>,
                target: Option<NodeId>,
            },
            FinishTuple {
                schema: &'a Schema,
                path: Vec<String>,
                target: Option<NodeId>,
                count: usize,
            },
            FinishUnion {
                schema: &'a Schema,
                path: Vec<String>,
                target: Option<NodeId>,
                count: usize,
                one_of: bool,
            },
            FinishDiscriminated {
                schema: &'a Schema,
                path: Vec<String>,
                target: Option<NodeId>,
                count: usize,
            },
        }

        let mut stack: Vec<Task<'_>> = vec![Task::Node {
            schema,
            path,
            depth,
            target,
        }];
        let mut results: Vec<NodeId> = Vec::new();
        while let Some(task) = stack.pop() {
            match task {
                Task::Node {
                    schema,
                    path,
                    depth,
                    target,
                } => {
                    if depth >= MAX_IMPORT_DOCUMENT_DEPTH {
                        return Err(compile_error(
                            ErrorCode::COMPILE_INVALID,
                            &path,
                            "schema nesting exceeds the compile depth limit",
                        ));
                    }
                    if schema.modifiers.defective {
                        return Err(compile_error(
                            ErrorCode::COMPILE_INVALID,
                            &path,
                            "builder payload exceeds the maximum value depth",
                        ));
                    }
                    match &schema.kind {
                        SchemaKind::Object(body) => {
                            let props = body.shape.len();
                            let has_extra = matches!(body.extras, Extras::Schema(_));
                            stack.push(Task::FinishObject {
                                schema,
                                path: path.clone(),
                                target,
                                props,
                                has_extra,
                            });
                            if let Extras::Schema(extra) = &body.extras {
                                let mut p = path.clone();
                                p.push("additionalProperties".to_owned());
                                stack.push(Task::Node {
                                    schema: extra,
                                    path: p,
                                    depth: depth + 1,
                                    target: None,
                                });
                            }
                            for (name, field) in body.shape.iter().rev() {
                                let mut p = path.clone();
                                p.push("properties".to_owned());
                                p.push(name.clone());
                                stack.push(Task::Node {
                                    schema: field,
                                    path: p,
                                    depth: depth + 1,
                                    target: None,
                                });
                            }
                        }
                        SchemaKind::Array(body) => {
                            let prefix = body.prefix.len();
                            let has_rest = matches!(body.rest, ArrayRest::Schema(_));
                            stack.push(Task::FinishArray {
                                schema,
                                path: path.clone(),
                                target,
                                prefix,
                                has_rest,
                            });
                            if let ArrayRest::Schema(rest) = &body.rest {
                                let mut p = path.clone();
                                p.push("items".to_owned());
                                stack.push(Task::Node {
                                    schema: rest,
                                    path: p,
                                    depth: depth + 1,
                                    target: None,
                                });
                            }
                            for (i, item) in body.prefix.iter().enumerate().rev() {
                                let mut p = path.clone();
                                p.push("prefixItems".to_owned());
                                p.push(i.to_string());
                                stack.push(Task::Node {
                                    schema: item,
                                    path: p,
                                    depth: depth + 1,
                                    target: None,
                                });
                            }
                        }
                        SchemaKind::Record(inner) => {
                            stack.push(Task::FinishRecord {
                                schema,
                                path: path.clone(),
                                target,
                            });
                            let mut p = path.clone();
                            p.push("additionalProperties".to_owned());
                            stack.push(Task::Node {
                                schema: inner,
                                path: p,
                                depth: depth + 1,
                                target: None,
                            });
                        }
                        SchemaKind::Tuple(items) => {
                            let count = items.len();
                            stack.push(Task::FinishTuple {
                                schema,
                                path: path.clone(),
                                target,
                                count,
                            });
                            for (i, item) in items.iter().enumerate().rev() {
                                let mut p = path.clone();
                                p.push("prefixItems".to_owned());
                                p.push(i.to_string());
                                stack.push(Task::Node {
                                    schema: item,
                                    path: p,
                                    depth: depth + 1,
                                    target: None,
                                });
                            }
                        }
                        SchemaKind::Union(variants) | SchemaKind::OneOf(variants) => {
                            let one_of = matches!(schema.kind, SchemaKind::OneOf(_));
                            let keyword = if one_of { "oneOf" } else { "anyOf" };
                            let count = variants.len();
                            stack.push(Task::FinishUnion {
                                schema,
                                path: path.clone(),
                                target,
                                count,
                                one_of,
                            });
                            for (i, variant) in variants.iter().enumerate().rev() {
                                let mut p = path.clone();
                                p.push(keyword.to_owned());
                                p.push(i.to_string());
                                stack.push(Task::Node {
                                    schema: variant,
                                    path: p,
                                    depth: depth + 1,
                                    target: None,
                                });
                            }
                        }
                        SchemaKind::DiscriminatedUnion(body) => {
                            if let DiscriminatorState::Invalid(message) = &body.state {
                                let mut p = path.clone();
                                p.push("discriminator".to_owned());
                                return Err(compile_error(
                                    ErrorCode::INVALID_DISCRIMINATED_UNION,
                                    &p,
                                    message.clone(),
                                ));
                            }
                            let count = body.variants.len();
                            stack.push(Task::FinishDiscriminated {
                                schema,
                                path: path.clone(),
                                target,
                                count,
                            });
                            for (i, variant) in body.variants.iter().enumerate().rev() {
                                let mut p = path.clone();
                                p.push("oneOf".to_owned());
                                p.push(i.to_string());
                                stack.push(Task::Node {
                                    schema: variant,
                                    path: p,
                                    depth: depth + 1,
                                    target: None,
                                });
                            }
                        }
                        _ => {
                            let kind = match &schema.kind {
                                SchemaKind::Any => NodeKind::Any,
                                SchemaKind::String => NodeKind::String,
                                SchemaKind::Number { integer } => NodeKind::Number {
                                    integer: *integer,
                                    // Legacy `format: "float"` is an annotation, not a
                                    // new enforcement class (zerx 3 behavior).
                                    float_only: false,
                                },
                                SchemaKind::Boolean => NodeKind::Boolean,
                                SchemaKind::Enum(values) => NodeKind::Enum(values.clone()),
                                SchemaKind::Null => NodeKind::Null,
                                SchemaKind::Literal(value) => NodeKind::Literal(value.clone()),
                                SchemaKind::Buffer => NodeKind::Buffer,
                                SchemaKind::Uri => NodeKind::Uri,
                                SchemaKind::Url => NodeKind::Url,
                                SchemaKind::Json => NodeKind::Json,
                                SchemaKind::JsonSchema => NodeKind::JsonSchema,
                                SchemaKind::Reference(name) => match self.definitions.get(name) {
                                    Some(id) => NodeKind::Ref(*id),
                                    None => {
                                        let mut p = path.clone();
                                        p.push("$ref".to_owned());
                                        return Err(compile_error(
                                            ErrorCode::UNRESOLVED_REFERENCE,
                                            &p,
                                            format!("reference to unknown definition `{name}`"),
                                        ));
                                    }
                                },
                                _ => unreachable!("composite kinds handled above"),
                            };
                            let id = self.finish_node(schema, target, path, kind)?;
                            results.push(id);
                        }
                    }
                }
                Task::FinishObject {
                    schema,
                    path,
                    target,
                    props,
                    has_extra,
                } => {
                    let extra_id = if has_extra {
                        Some(results.pop().expect("object extra result"))
                    } else {
                        None
                    };
                    let mut ids = vec![0usize; props];
                    for slot in ids.iter_mut().rev() {
                        *slot = results.pop().expect("object property result");
                    }
                    let body = match &schema.kind {
                        SchemaKind::Object(body) => body,
                        _ => unreachable!("finish object"),
                    };
                    let mut shape = Vec::with_capacity(props);
                    let mut shape_index = HashMap::with_capacity(props);
                    for (i, ((name, _), id)) in body.shape.iter().zip(ids).enumerate() {
                        shape_index.insert(name.clone(), i);
                        shape.push((name.clone(), id));
                    }
                    let extras = match &body.extras {
                        Extras::Closed => CompiledExtras::Closed,
                        Extras::Open => CompiledExtras::Open,
                        Extras::Schema(_) => {
                            let id = extra_id.expect("object extra id");
                            if self.node_is_collapsible_open(id) {
                                CompiledExtras::Open
                            } else {
                                CompiledExtras::Schema(id)
                            }
                        }
                    };
                    let prestrip = types::effective_prestrip(body);
                    let kind = NodeKind::Object(CompiledObject {
                        shape,
                        shape_index,
                        // Filled in once every reference target is compiled.
                        constants: Vec::new(),
                        extras,
                        strip: body.strip,
                        all_optional: body.all_optional,
                        prestrip,
                    });
                    let id = self.finish_node(schema, target, path, kind)?;
                    results.push(id);
                }
                Task::FinishArray {
                    schema,
                    path,
                    target,
                    prefix,
                    has_rest,
                } => {
                    let rest_id = if has_rest {
                        Some(results.pop().expect("array rest result"))
                    } else {
                        None
                    };
                    let mut ids = vec![0usize; prefix];
                    for slot in ids.iter_mut().rev() {
                        *slot = results.pop().expect("array prefix result");
                    }
                    let body = match &schema.kind {
                        SchemaKind::Array(body) => body,
                        _ => unreachable!("finish array"),
                    };
                    let rest = match &body.rest {
                        ArrayRest::Closed => CompiledRest::Closed,
                        ArrayRest::Open => CompiledRest::Open,
                        ArrayRest::Schema(_) => {
                            let id = rest_id.expect("array rest id");
                            if self.node_is_collapsible_open(id) {
                                CompiledRest::Open
                            } else {
                                CompiledRest::Schema(id)
                            }
                        }
                    };
                    let kind = NodeKind::Array(CompiledArray { prefix: ids, rest });
                    let id = self.finish_node(schema, target, path, kind)?;
                    results.push(id);
                }
                Task::FinishRecord {
                    schema,
                    path,
                    target,
                } => {
                    let child = results.pop().expect("record inner result");
                    let id = self.finish_node(schema, target, path, NodeKind::Record(child))?;
                    results.push(id);
                }
                Task::FinishTuple {
                    schema,
                    path,
                    target,
                    count,
                } => {
                    let mut ids = vec![0usize; count];
                    for slot in ids.iter_mut().rev() {
                        *slot = results.pop().expect("tuple result");
                    }
                    let id = self.finish_node(schema, target, path, NodeKind::Tuple(ids))?;
                    results.push(id);
                }
                Task::FinishUnion {
                    schema,
                    path,
                    target,
                    count,
                    one_of,
                } => {
                    let mut ids = vec![0usize; count];
                    for slot in ids.iter_mut().rev() {
                        *slot = results.pop().expect("union result");
                    }
                    let kind = if one_of {
                        NodeKind::OneOf(ids)
                    } else {
                        NodeKind::Union(ids)
                    };
                    let id = self.finish_node(schema, target, path, kind)?;
                    results.push(id);
                }
                Task::FinishDiscriminated {
                    schema,
                    path,
                    target,
                    count,
                } => {
                    let mut ids = vec![0usize; count];
                    for slot in ids.iter_mut().rev() {
                        *slot = results.pop().expect("discriminator result");
                    }
                    let body = match &schema.kind {
                        SchemaKind::DiscriminatedUnion(body) => body,
                        _ => unreachable!("finish discriminated union"),
                    };
                    let (map, allowed) = match &body.state {
                        DiscriminatorState::Ok { map, allowed } => (map.clone(), allowed.clone()),
                        DiscriminatorState::Invalid(_) => unreachable!("validated earlier"),
                    };
                    let kind = NodeKind::DiscriminatedUnion(CompiledDiscriminatedUnion {
                        key: body.key.clone(),
                        variants: ids,
                        map,
                        allowed,
                    });
                    let id = self.finish_node(schema, target, path, kind)?;
                    results.push(id);
                }
            }
        }
        results.pop().ok_or_else(|| {
            compile_error(
                ErrorCode::COMPILE_INVALID,
                &[],
                "schema compilation produced no root node",
            )
        })
    }
}

pub(crate) fn compile(schema: &Schema) -> Result<CompiledSchema, ZerxError> {
    let vocabulary = schema.vocabulary();
    let mut definitions = Vec::new();
    let mut seen = HashSet::new();
    collect_definitions(schema, &mut definitions, &mut seen, 0)?;

    let mut compiler = Compiler {
        vocabulary,
        nodes: Vec::new(),
        paths: Vec::new(),
        definitions: HashMap::new(),
        defs: Vec::new(),
        def_names_by_id: HashMap::new(),
        _marker: std::marker::PhantomData,
    };

    // Reserve ids for every definition before compiling any body so forward
    // and mutual references resolve during the single compile walk.
    for (name, _) in &definitions {
        let id = compiler.alloc(vec!["$defs".to_owned(), name.clone()]);
        compiler.definitions.insert(name.clone(), id);
        compiler.defs.push((name.clone(), id));
        compiler.def_names_by_id.insert(id, name.clone());
    }
    for (name, def) in &definitions {
        let id = compiler.definitions[name];
        let path = vec!["$defs".to_owned(), name.clone()];
        scan_vocabulary(def, &compiler.vocabulary, &path, 0)?;
        compiler.compile_node_target(def, path, 0, Some(id))?;
    }
    scan_vocabulary(schema, &compiler.vocabulary, &[], 0)?;
    let root = compiler.compile_node(schema, Vec::new(), 0)?;

    // Reject every same-input cycle before validating defaults or exposing the
    // fence. Progressing edges (object fields, array/record elements) are not
    // part of this adjacency.
    detect_non_progress_cycles(&compiler.nodes, &compiler.paths)?;

    let mut nodes: Vec<Node> = compiler
        .nodes
        .into_iter()
        .map(|n| n.expect("every allocated node is compiled"))
        .collect();
    let constant = constant_nodes(&nodes);
    for node in &mut nodes {
        if let NodeKind::Object(obj) = &mut node.kind {
            obj.constants = (0..obj.shape.len())
                .filter(|&idx| constant[obj.shape[idx].1])
                .collect();
        }
    }
    let arena = Arena {
        nodes,
        root,
        defs: compiler.defs,
        def_names_by_id: compiler.def_names_by_id,
        vocabulary: compiler.vocabulary,
    };

    // Invalid defaults are a deferred parse-time concern as in zerx 3:
    // import, compile and check accept them; only inserting a default during
    // parse validates it. Builder depth/defective-payload protection is
    // retained by the earlier compiler checks.

    Ok(CompiledSchema {
        arena: Arc::new(arena),
    })
}

/// Which nodes admit nothing but fixed values: constants, enums and null, also
/// through references and unions made only of those. Requires that same-input
/// cycles are already rejected, so the followed edges are acyclic.
fn constant_nodes(nodes: &[Node]) -> Vec<bool> {
    let mut known: Vec<Option<bool>> = vec![None; nodes.len()];
    let mut stack = Vec::new();
    for start in 0..nodes.len() {
        stack.push(start);
        while let Some(&id) = stack.last() {
            if known[id].is_some() {
                stack.pop();
                continue;
            }
            let targets = match &nodes[id].kind {
                NodeKind::Literal(_) | NodeKind::Enum(_) | NodeKind::Null => {
                    known[id] = Some(true);
                    continue;
                }
                NodeKind::Ref(target) => std::slice::from_ref(target),
                NodeKind::Union(variants) | NodeKind::OneOf(variants) => variants.as_slice(),
                _ => &[],
            };
            let depth = stack.len();
            stack.extend(targets.iter().filter(|&&t| known[t].is_none()));
            if stack.len() == depth {
                known[id] =
                    Some(!targets.is_empty() && targets.iter().all(|&t| known[t] == Some(true)));
            }
        }
    }
    known.into_iter().map(|k| k == Some(true)).collect()
}

fn detect_non_progress_cycles(
    nodes: &[Option<Node>],
    paths: &[Vec<String>],
) -> Result<(), ZerxError> {
    fn edges(node: &Node) -> Vec<NodeId> {
        match &node.kind {
            NodeKind::Ref(target) => vec![*target],
            NodeKind::Union(variants) | NodeKind::OneOf(variants) => variants.clone(),
            NodeKind::DiscriminatedUnion(body) => body.variants.clone(),
            _ => Vec::new(),
        }
    }
    // 0 = white, 1 = gray (on current stack), 2 = black.
    let mut color = vec![0u8; nodes.len()];
    for start in 0..nodes.len() {
        if color[start] != 0 {
            continue;
        }
        let start_edges = edges(nodes[start].as_ref().expect("compiled node"));
        let mut stack: Vec<(NodeId, Vec<NodeId>, usize)> = vec![(start, start_edges, 0)];
        color[start] = 1;
        while let Some((node, node_edges, next)) = stack.last_mut() {
            if *next >= node_edges.len() {
                let finished = *node;
                color[finished] = 2;
                stack.pop();
                continue;
            }
            let target = node_edges[*next];
            *next += 1;
            match color[target] {
                0 => {
                    color[target] = 1;
                    let target_edges = edges(nodes[target].as_ref().expect("compiled node"));
                    stack.push((target, target_edges, 0));
                }
                1 => {
                    let path = paths.get(*node).cloned().unwrap_or_default();
                    return Err(compile_error(
                        ErrorCode::NON_PROGRESS_CYCLE,
                        &path,
                        "non-progress cycle through references or union alternatives",
                    ));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Shared operation engine
// ---------------------------------------------------------------------------

fn domain_error(value: &ZerxValue, vocabulary: &Vocabulary) -> ZerxError {
    ZerxError::new(
        ErrorCode::TYPE_MISMATCH,
        "value type is excluded by the schema vocabulary",
    )
    .expected(format!(
        "value admitted by vocabulary types mask 0x{:02x}",
        vocabulary.admitted_types()
    ))
    .received(types::type_tag(value))
}

/// Admitted-domain check for positions without a child schema. The explicit
/// stack also bounds caller-built values that bypass serialization guards.
fn check_domain_recursive(value: &ZerxValue, vocabulary: &Vocabulary) -> Result<(), ZerxError> {
    if vocabulary.admitted_types() == crate::vocabulary::ALL_TYPES {
        return Ok(());
    }
    let mut pending = vec![(value, 0, Vec::<String>::new())];
    while let Some((value, depth, path)) = pending.pop() {
        let depth =
            depth + usize::from(matches!(value, ZerxValue::Array(_) | ZerxValue::Object(_)));
        let error = if depth > MAX_PARSE_DEPTH {
            Some(depth_error())
        } else if !vocabulary.allows_value_type(value) {
            Some(domain_error(value, vocabulary))
        } else {
            None
        };
        if let Some(mut error) = error {
            for segment in path.into_iter().rev() {
                error = prepend(error, segment);
            }
            return Err(error);
        }
        let children: Vec<_> = match value {
            ZerxValue::Array(items) => items
                .iter()
                .enumerate()
                .map(|(i, item)| (i.to_string(), item))
                .collect(),
            ZerxValue::Object(map) => map
                .iter()
                .map(|(key, item)| (key.to_owned(), item))
                .collect(),
            _ => Vec::new(),
        };
        for (segment, child) in children.into_iter().rev() {
            let mut child_path = path.clone();
            child_path.push(segment);
            pending.push((child, depth, child_path));
        }
    }
    Ok(())
}

fn run_format_check(entry: &FormatEntry, value: &ZerxValue) -> Result<(), ZerxError> {
    if !entry.applies_to(value) {
        return Ok(());
    }
    let ok = match entry.builtin {
        BuiltinFormat::Email => match value {
            ZerxValue::String(s) => types::is_valid_email(s),
            _ => true,
        },
        BuiltinFormat::Uuid => match value {
            ZerxValue::String(s) => types::is_valid_uuid(s),
            _ => true,
        },
        BuiltinFormat::Uri => match value {
            ZerxValue::String(s) => types::is_valid_uri(s),
            _ => true,
        },
        BuiltinFormat::Url => match value {
            ZerxValue::String(s) => types::is_valid_url(s),
            _ => true,
        },
        BuiltinFormat::None => entry.check.as_ref().is_none_or(|f| f(value)),
        BuiltinFormat::Float | BuiltinFormat::Marker => true,
    };
    if ok {
        return Ok(());
    }
    let code = match entry.builtin {
        BuiltinFormat::Email => ErrorCode::INVALID_EMAIL,
        BuiltinFormat::Uuid => ErrorCode::INVALID_UUID,
        BuiltinFormat::Uri => ErrorCode::INVALID_URI,
        BuiltinFormat::Url => ErrorCode::INVALID_URL,
        _ => ErrorCode::FORMAT_MISMATCH,
    };
    Err(ZerxError::new(
        code,
        "value does not satisfy the format check",
    ))
}

fn run_validators(validators: &[Arc<dyn Validator>], value: &ZerxValue) -> Result<(), ZerxError> {
    for validator in validators {
        validator.validate(value)?;
    }
    Ok(())
}

fn run_refinements(node: &Node, value: &ZerxValue) -> Result<(), ZerxError> {
    for refinement in &node.modifiers.refine {
        if !(refinement.check)(value) {
            return Err(ZerxError::new(
                ErrorCode::REFINEMENT_FAILED,
                refinement.message.clone(),
            ));
        }
    }
    Ok(())
}

fn required_error(key: &str) -> ZerxError {
    ZerxError::new(ErrorCode::REQUIRED, "required field is missing").at(vec![key.to_owned()])
}

fn unknown_property_error(key: &str, value: &ZerxValue) -> ZerxError {
    ZerxError::new(
        ErrorCode::UNKNOWN_PROPERTY,
        format!("unknown property '{key}'"),
    )
    .at(vec![key.to_owned()])
    .expected("property not in schema")
    .received(types::type_tag(value))
}

enum ParseAdvance {
    Eval {
        node_id: NodeId,
        value: ZerxValue,
        input_depth: usize,
    },
    Done(Result<ZerxValue, ZerxError>),
}

enum ParseFrame<'s> {
    AfterRefine {
        node_id: NodeId,
    },
    Union {
        node_id: NodeId,
        variants: &'s [NodeId],
        next_index: usize,
        value: ZerxValue,
        errors: Vec<ZerxError>,
        input_depth: usize,
        steps: usize,
    },
    OneOf {
        node_id: NodeId,
        variants: &'s [NodeId],
        next_index: usize,
        value: ZerxValue,
        errors: Vec<ZerxError>,
        matched: usize,
        success: Option<ZerxValue>,
        input_depth: usize,
        steps: usize,
    },
    Record {
        node_id: NodeId,
        entries: Vec<(String, ZerxValue)>,
        next: usize,
        out: Map,
        input_depth: usize,
    },
    Array {
        node_id: NodeId,
        items: Vec<ZerxValue>,
        next: usize,
        out: Vec<ZerxValue>,
        input_depth: usize,
    },
    Tuple {
        node_id: NodeId,
        items: Vec<ZerxValue>,
        next: usize,
        out: Vec<ZerxValue>,
        input_depth: usize,
    },
    Object {
        node_id: NodeId,
        entries: Vec<(String, ZerxValue)>,
        processed: Vec<bool>,
        next_extra: usize,
        out: Map,
        shape_cursor: usize,
        current: Option<(String, bool)>,
        input_depth: usize,
    },
}

fn advance_parse_container(arena: &Arena, frame: &mut ParseFrame<'_>) -> ParseAdvance {
    match frame {
        ParseFrame::Record {
            node_id,
            entries,
            next,
            out,
            input_depth,
        } => {
            if *next >= entries.len() {
                let finished = std::mem::replace(out, Map::new());
                let value = ZerxValue::Object(finished);
                return ParseAdvance::Done(match run_refinements(&arena.nodes[*node_id], &value) {
                    Ok(()) => Ok(value),
                    Err(err) => Err(err),
                });
            }
            let NodeKind::Record(inner) = &arena.nodes[*node_id].kind else {
                unreachable!("record frame points at record node")
            };
            let item = std::mem::replace(&mut entries[*next].1, ZerxValue::Null);
            ParseAdvance::Eval {
                node_id: *inner,
                value: item,
                input_depth: *input_depth + 1,
            }
        }
        ParseFrame::Array {
            node_id,
            items,
            next,
            out,
            input_depth,
        } => loop {
            if *next >= items.len() {
                let finished = std::mem::take(out);
                let value = ZerxValue::Array(finished);
                return ParseAdvance::Done(match run_refinements(&arena.nodes[*node_id], &value) {
                    Ok(()) => Ok(value),
                    Err(err) => Err(err),
                });
            }
            let idx = *next;
            let NodeKind::Array(array) = &arena.nodes[*node_id].kind else {
                unreachable!("array frame points at array node")
            };
            let child = if idx < array.prefix.len() {
                Some(array.prefix[idx])
            } else {
                match &array.rest {
                    CompiledRest::Closed => unreachable!("closed length gated"),
                    CompiledRest::Open => None,
                    CompiledRest::Schema(rest) => Some(*rest),
                }
            };
            let item = std::mem::replace(&mut items[idx], ZerxValue::Null);
            if let Some(child_id) = child {
                return ParseAdvance::Eval {
                    node_id: child_id,
                    value: item,
                    input_depth: *input_depth + 1,
                };
            }
            if let Err(err) = check_domain_recursive(&item, &arena.vocabulary) {
                return ParseAdvance::Done(Err(prepend(err, idx.to_string())));
            }
            out.push(item);
            *next += 1;
        },
        ParseFrame::Tuple {
            node_id,
            items,
            next,
            out,
            input_depth,
        } => {
            if *next >= items.len() {
                let finished = std::mem::take(out);
                let value = ZerxValue::Array(finished);
                return ParseAdvance::Done(match run_refinements(&arena.nodes[*node_id], &value) {
                    Ok(()) => Ok(value),
                    Err(err) => Err(err),
                });
            }
            let NodeKind::Tuple(schemas) = &arena.nodes[*node_id].kind else {
                unreachable!("tuple frame points at tuple node")
            };
            let idx = *next;
            let item = std::mem::replace(&mut items[idx], ZerxValue::Null);
            ParseAdvance::Eval {
                node_id: schemas[idx],
                value: item,
                input_depth: *input_depth + 1,
            }
        }
        ParseFrame::Object {
            node_id,
            entries,
            processed,
            next_extra,
            out,
            shape_cursor,
            current,
            input_depth,
        } => {
            let NodeKind::Object(obj) = &arena.nodes[*node_id].kind else {
                unreachable!("object frame points at object node")
            };
            // Old zerx 3 object reconstruction follows declaration (shape)
            // order first, then passthrough/typed extras in input order.
            while *shape_cursor < obj.shape.len() {
                let (key, field_id) = &obj.shape[*shape_cursor];
                let found = entries
                    .iter()
                    .enumerate()
                    .position(|(i, (entry_key, _))| !processed[i] && entry_key == key);
                if let Some(pos) = found {
                    let key = entries[pos].0.clone();
                    let item = std::mem::replace(&mut entries[pos].1, ZerxValue::Null);
                    processed[pos] = true;
                    *current = Some((key, true));
                    return ParseAdvance::Eval {
                        node_id: *field_id,
                        value: item,
                        input_depth: *input_depth + 1,
                    };
                }
                let field = &arena.nodes[*field_id];
                if field.modifiers.required {
                    return ParseAdvance::Done(Err(required_error(key)));
                }
                if let Some(default) = &field.modifiers.default {
                    *current = Some((key.clone(), true));
                    return ParseAdvance::Eval {
                        node_id: *field_id,
                        value: default.clone(),
                        input_depth: *input_depth + 1,
                    };
                }
                if field.modifiers.optional || obj.all_optional {
                    *shape_cursor += 1;
                    continue;
                }
                return ParseAdvance::Done(Err(required_error(key)));
            }
            while *next_extra < entries.len() {
                let idx = *next_extra;
                if processed[idx] {
                    *next_extra += 1;
                    continue;
                }
                let key = entries[idx].0.clone();
                let item = std::mem::replace(&mut entries[idx].1, ZerxValue::Null);
                processed[idx] = true;
                match &obj.extras {
                    CompiledExtras::Closed => unreachable!("unknown gated"),
                    CompiledExtras::Open => {
                        if let Err(err) = check_domain_recursive(&item, &arena.vocabulary) {
                            return ParseAdvance::Done(Err(prepend(err, key)));
                        }
                        out.insert(key, item);
                        *next_extra += 1;
                    }
                    CompiledExtras::Schema(extra) => {
                        *current = Some((key, false));
                        return ParseAdvance::Eval {
                            node_id: *extra,
                            value: item,
                            input_depth: *input_depth + 1,
                        };
                    }
                }
            }
            let finished = std::mem::replace(out, Map::new());
            let value = ZerxValue::Object(finished);
            ParseAdvance::Done(match run_refinements(&arena.nodes[*node_id], &value) {
                Ok(()) => Ok(value),
                Err(err) => Err(err),
            })
        }
        _ => unreachable!("advance_parse_container called on non-container frame"),
    }
}

impl Arena {
    fn kind_type_gate_check(&self, kind: &NodeKind, value: &ZerxValue) -> Result<(), ZerxError> {
        match kind {
            NodeKind::Any | NodeKind::Json => Ok(()),
            NodeKind::String => types::check_string(value),
            NodeKind::Number {
                integer,
                float_only,
            } => {
                // zerx 3's number type gate admits every finite number; an
                // integer node adds IntValidator in builder order, so a
                // fractional f64 reports not_integer rather than type_mismatch.
                types::check_number(value)?;
                let _ = (integer, float_only);
                Ok(())
            }
            NodeKind::Boolean => types::check_boolean(value),
            NodeKind::Enum(set) => types::check_enum(value, set),
            NodeKind::Null => types::check_null(value),
            NodeKind::Object(_)
            | NodeKind::Record(_)
            | NodeKind::DiscriminatedUnion(_)
            | NodeKind::Ref(_) => Ok(()),
            NodeKind::Array(_) | NodeKind::Tuple(_) => types::check_array(value),
            NodeKind::Union(_) | NodeKind::OneOf(_) => Ok(()),
            NodeKind::Literal(constant) => types::check_literal(value, constant),
            NodeKind::Buffer => types::check_buffer(value),
            NodeKind::Uri => types::check_uri(value),
            NodeKind::Url => types::check_url(value),
            NodeKind::JsonSchema => types::check_jsonschema(value),
        }
    }

    fn object_unknown_check(
        &self,
        obj: &CompiledObject,
        value: &ZerxValue,
    ) -> Result<(), ZerxError> {
        let map = value.as_object().expect("checked object");
        for (key, item) in map.iter() {
            if obj.shape_index.contains_key(key) {
                continue;
            }
            if matches!(obj.extras, CompiledExtras::Closed) {
                return Err(unknown_property_error(key, item));
            }
        }
        Ok(())
    }

    fn array_structural_check(
        &self,
        array: &CompiledArray,
        value: &ZerxValue,
    ) -> Result<(), ZerxError> {
        if matches!(array.rest, CompiledRest::Closed) {
            let items = value.as_array().expect("checked array");
            if items.len() > array.prefix.len() {
                return Err(ZerxError::new(
                    ErrorCode::ARRAY_TOO_LONG,
                    format!(
                        "array length {} exceeds the closed prefix length {}",
                        items.len(),
                        array.prefix.len()
                    ),
                ));
            }
        }
        Ok(())
    }

    fn tuple_length_check(&self, items: &[NodeId], value: &ZerxValue) -> Result<(), ZerxError> {
        let array = value.as_array().expect("checked array");
        if array.len() != items.len() {
            return Err(ZerxError::new(
                ErrorCode::TUPLE_LENGTH_MISMATCH,
                format!(
                    "expected array of length {}, got {}",
                    items.len(),
                    array.len()
                ),
            )
            .expected(format!("array of length {}", items.len()))
            .received(format!("array of length {}", array.len())));
        }
        Ok(())
    }

    fn check_discriminated_index(
        &self,
        body: &CompiledDiscriminatedUnion,
        value: &ZerxValue,
    ) -> Result<usize, ZerxError> {
        let map = value.as_object().expect("checked object");
        let disc = map.get(&body.key).ok_or_else(|| {
            ZerxError::new(
                ErrorCode::INVALID_DISCRIMINANT,
                format!("discriminator field '{}' is missing", body.key),
            )
            .expected(body.allowed.join(", "))
        })?;
        let key = match disc {
            ZerxValue::F64(f) => types::float_discriminant_key(*f),
            _ => types::discriminant_key(disc),
        }
        .ok_or_else(|| {
            ZerxError::new(
                ErrorCode::INVALID_DISCRIMINANT,
                format!("discriminator field '{}' has a non-keyable value", body.key),
            )
            .expected(body.allowed.join(", "))
            .received(types::type_tag(disc))
        })?;
        body.map.get(&key).copied().ok_or_else(|| {
            ZerxError::new(
                ErrorCode::INVALID_DISCRIMINANT,
                format!("no variant matched discriminator '{}'", body.key),
            )
            .expected(body.allowed.join(", "))
            .received(types::type_tag(disc))
        })
    }

    pub(crate) fn check_node(
        &self,
        node_id: NodeId,
        value: &ZerxValue,
        depth: usize,
    ) -> Result<(), ZerxError> {
        self.check_value(node_id, value, depth, 0)
    }

    /// Run vocabulary, nullable, domain, type, structural, validator and
    /// format gates in their established order. `Ok(true)` is the nullable-null
    /// short circuit, which bypasses refinements as before.
    fn pre_kind_gates(
        &self,
        node: &Node,
        value: &ZerxValue,
        parsing: bool,
    ) -> Result<bool, ZerxError> {
        if !self.vocabulary.allows_value_type(value) {
            return Err(domain_error(value, &self.vocabulary));
        }
        if matches!(value, ZerxValue::Null) && node.modifiers.nullable {
            return Ok(true);
        }
        if matches!(node.kind, NodeKind::Any | NodeKind::Json) {
            check_domain_recursive(value, &self.vocabulary)?;
        }
        self.kind_type_gate_check(&node.kind, value)?;
        self.check_structural_gates(&node.kind, value, parsing)?;
        run_validators(&node.validators, value)?;
        if let Some(entry) = &node.format_check {
            run_format_check(entry, value)?;
        }
        Ok(false)
    }

    fn check_value<'s>(
        &'s self,
        start: NodeId,
        value: &ZerxValue,
        input_depth: usize,
        start_steps: usize,
    ) -> Result<(), ZerxError> {
        enum CheckFrame<'s> {
            AfterRefine {
                node_id: NodeId,
            },
            Union {
                node_id: NodeId,
                variants: &'s [NodeId],
                next_index: usize,
                errors: Vec<ZerxError>,
                steps: usize,
            },
            OneOf {
                node_id: NodeId,
                variants: &'s [NodeId],
                next_index: usize,
                errors: Vec<ZerxError>,
                matched: usize,
                steps: usize,
            },
        }

        let mut frames: Vec<CheckFrame<'s>> = Vec::new();
        let mut next: Option<(NodeId, usize)> = Some((start, start_steps));
        let mut result: Option<Result<(), ZerxError>> = None;
        loop {
            if let Some((node_id, steps)) = next.take() {
                #[cfg(test)]
                visit_probe::note();
                if steps > MAX_SAME_VALUE_STEPS {
                    result = Some(Err(same_value_limit_error()));
                    continue;
                }
                if is_container_value(value) && input_depth >= MAX_PARSE_DEPTH {
                    result = Some(Err(depth_error()));
                    continue;
                }
                let node = &self.nodes[node_id];
                match self.pre_kind_gates(node, value, false) {
                    Ok(true) => {
                        result = Some(Ok(()));
                        continue;
                    }
                    Err(err) => {
                        result = Some(Err(err));
                        continue;
                    }
                    Ok(false) => {}
                }
                match &node.kind {
                    NodeKind::Any
                    | NodeKind::String
                    | NodeKind::Number { .. }
                    | NodeKind::Boolean
                    | NodeKind::Enum(_)
                    | NodeKind::Null
                    | NodeKind::Literal(_)
                    | NodeKind::Buffer
                    | NodeKind::Uri
                    | NodeKind::Url
                    | NodeKind::Json
                    | NodeKind::JsonSchema => {
                        result = Some(run_refinements(node, value));
                    }
                    NodeKind::Object(obj) => {
                        result = Some(
                            self.check_object_children(obj, value, input_depth)
                                .and_then(|_| run_refinements(node, value)),
                        );
                    }
                    NodeKind::Record(inner) => {
                        result = Some(
                            self.check_record_children(*inner, value, input_depth)
                                .and_then(|_| run_refinements(node, value)),
                        );
                    }
                    NodeKind::Array(array) => {
                        result = Some(
                            self.check_array_children(array, value, input_depth)
                                .and_then(|_| run_refinements(node, value)),
                        );
                    }
                    NodeKind::Tuple(items) => {
                        result = Some(
                            self.check_tuple_children(items, value, input_depth)
                                .and_then(|_| run_refinements(node, value)),
                        );
                    }
                    NodeKind::Union(variants) => {
                        let variant_steps = steps + 1;
                        if variants.is_empty() {
                            result = Some(Err(ZerxError::union(Vec::new(), Vec::new())));
                        } else {
                            frames.push(CheckFrame::Union {
                                node_id,
                                variants,
                                next_index: 1,
                                errors: Vec::new(),
                                steps: variant_steps,
                            });
                            next = Some((variants[0], variant_steps));
                        }
                    }
                    NodeKind::OneOf(variants) => {
                        let variant_steps = steps + 1;
                        if variants.is_empty() {
                            result = Some(Err(ZerxError::union(Vec::new(), Vec::new())));
                        } else {
                            frames.push(CheckFrame::OneOf {
                                node_id,
                                variants,
                                next_index: 1,
                                errors: Vec::new(),
                                matched: 0,
                                steps: variant_steps,
                            });
                            next = Some((variants[0], variant_steps));
                        }
                    }
                    NodeKind::DiscriminatedUnion(body) => {
                        match self.check_discriminated_index(body, value) {
                            Ok(idx) => {
                                frames.push(CheckFrame::AfterRefine { node_id });
                                next = Some((body.variants[idx], steps + 1));
                            }
                            Err(err) => result = Some(Err(err)),
                        }
                    }
                    NodeKind::Ref(target) => {
                        frames.push(CheckFrame::AfterRefine { node_id });
                        next = Some((*target, steps + 1));
                    }
                }
            } else {
                let outcome = result.take().expect("check result to deliver");
                match frames.pop() {
                    None => return outcome,
                    Some(CheckFrame::AfterRefine { node_id }) => {
                        result = Some(match outcome {
                            Ok(()) => run_refinements(&self.nodes[node_id], value),
                            Err(err) => Err(err),
                        });
                    }
                    Some(CheckFrame::Union {
                        node_id,
                        variants,
                        next_index,
                        mut errors,
                        steps,
                    }) => match outcome {
                        Ok(()) => {
                            result = Some(run_refinements(&self.nodes[node_id], value));
                        }
                        Err(err) => {
                            if is_resource_exhaustion(&err) {
                                return Err(err);
                            }
                            errors.push(err);
                            if next_index < variants.len() {
                                frames.push(CheckFrame::Union {
                                    node_id,
                                    variants,
                                    next_index: next_index + 1,
                                    errors,
                                    steps,
                                });
                                next = Some((variants[next_index], steps));
                            } else {
                                result = Some(Err(ZerxError::union(Vec::new(), errors)));
                            }
                        }
                    },
                    Some(CheckFrame::OneOf {
                        node_id,
                        variants,
                        next_index,
                        mut errors,
                        matched,
                        steps,
                    }) => match outcome {
                        Ok(()) => {
                            let matched = matched + 1;
                            // Count every matching branch before reporting the
                            // total, as zerx 3 does.
                            if next_index < variants.len() {
                                frames.push(CheckFrame::OneOf {
                                    node_id,
                                    variants,
                                    next_index: next_index + 1,
                                    errors,
                                    matched,
                                    steps,
                                });
                                next = Some((variants[next_index], steps));
                            } else if matched == 1 {
                                result = Some(run_refinements(&self.nodes[node_id], value));
                            } else {
                                result = Some(Err(types::one_of_ambiguous_error(matched)));
                            }
                        }
                        Err(err) => {
                            if is_resource_exhaustion(&err) {
                                return Err(err);
                            }
                            errors.push(err);
                            if next_index < variants.len() {
                                frames.push(CheckFrame::OneOf {
                                    node_id,
                                    variants,
                                    next_index: next_index + 1,
                                    errors,
                                    matched,
                                    steps,
                                });
                                next = Some((variants[next_index], steps));
                            } else if matched == 1 {
                                result = Some(run_refinements(&self.nodes[node_id], value));
                            } else if matched > 1 {
                                result = Some(Err(types::one_of_ambiguous_error(matched)));
                            } else {
                                result = Some(Err(ZerxError::union(Vec::new(), errors)));
                            }
                        }
                    },
                }
            }
        }
    }

    fn check_structural_gates(
        &self,
        kind: &NodeKind,
        value: &ZerxValue,
        parsing: bool,
    ) -> Result<(), ZerxError> {
        match kind {
            NodeKind::Object(obj) => {
                types::check_object(value)?;
                // Parse applies prestrip/strip before rejecting closed extras,
                // so parse_object performs the closed-extra gate itself.
                if !parsing {
                    self.object_unknown_check(obj, value)?;
                }
            }
            NodeKind::Record(_) | NodeKind::DiscriminatedUnion(_) => types::check_object(value)?,
            NodeKind::Array(array) => {
                types::check_array(value)?;
                self.array_structural_check(array, value)?;
            }
            NodeKind::Tuple(items) => {
                types::check_array(value)?;
                self.tuple_length_check(items, value)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn check_object_children(
        &self,
        obj: &CompiledObject,
        value: &ZerxValue,
        input_depth: usize,
    ) -> Result<(), ZerxError> {
        let map = value.as_object().expect("checked object");
        let child_depth = input_depth + 1;
        let settled = if obj.constants.is_empty() {
            &[]
        } else {
            self.check_constant_members(obj, map, child_depth)?
        };
        for (key, item) in map.iter() {
            if let Some(&idx) = obj.shape_index.get(key) {
                if settled.binary_search(&idx).is_ok() {
                    continue;
                }
                let field_id = obj.shape[idx].1;
                self.check_value(field_id, item, child_depth, 0)
                    .map_err(|e| prepend(e, key.to_owned()))?;
            } else {
                match &obj.extras {
                    CompiledExtras::Closed => unreachable!("closed extras gated"),
                    CompiledExtras::Open => {
                        check_domain_recursive(item, &self.vocabulary)
                            .map_err(|e| prepend(e, key.to_owned()))?;
                    }
                    CompiledExtras::Schema(extra) => {
                        self.check_value(*extra, item, child_depth, 0)
                            .map_err(|e| prepend(e, key.to_owned()))?;
                    }
                }
            }
        }
        for (key, field_id) in &obj.shape {
            if map.get(key).is_none() && self.is_required(obj, *field_id) {
                return Err(required_error(key));
            }
        }
        Ok(())
    }

    fn is_required(&self, obj: &CompiledObject, field_id: NodeId) -> bool {
        let modifiers = &self.nodes[field_id].modifiers;
        modifiers.required
            || (!modifiers.optional && !obj.all_optional && modifiers.default.is_none())
    }

    /// Checks the constant fields ahead of all other members and returns the
    /// shape indices it settled. The sender chooses the member order; without
    /// this, a union variant that its constant rules out would first walk the
    /// whole subtree of a recursive member, once per variant and level. A
    /// missing required constant rules a variant out just the same.
    ///
    /// Among several failing constants the first one in the value is reported.
    /// Resource exhaustion settles nothing: it is fatal to a surrounding union,
    /// so it must not displace a mismatch that the member order reaches first.
    // Kept out of line so that its locals do not widen the recursive frame.
    #[inline(never)]
    fn check_constant_members<'s>(
        &self,
        obj: &'s CompiledObject,
        map: &Map,
        child_depth: usize,
    ) -> Result<&'s [usize], ZerxError> {
        let mut failed: Option<(usize, ZerxError)> = None;
        let mut missing: Option<&str> = None;
        for &idx in &obj.constants {
            let (key, field_id) = &obj.shape[idx];
            let Some((position, item)) = map.get_with_position(key) else {
                if missing.is_none() && self.is_required(obj, *field_id) {
                    missing = Some(key);
                }
                continue;
            };
            if failed.as_ref().is_some_and(|(first, _)| *first < position) {
                continue;
            }
            if let Err(err) = self.check_value(*field_id, item, child_depth, 0) {
                failed = Some((position, prepend(err, key.to_owned())));
            }
        }
        match (failed, missing) {
            (Some((_, err)), _) if is_resource_exhaustion(&err) => Ok(&[]),
            (Some((_, err)), _) => Err(err),
            (None, Some(key)) => Err(required_error(key)),
            (None, None) => Ok(&obj.constants),
        }
    }

    fn check_record_children(
        &self,
        inner: NodeId,
        value: &ZerxValue,
        input_depth: usize,
    ) -> Result<(), ZerxError> {
        let map = value.as_object().expect("checked object");
        let child_depth = input_depth + 1;
        for (key, item) in map.iter() {
            self.check_value(inner, item, child_depth, 0)
                .map_err(|e| prepend(e, key.to_owned()))?;
        }
        Ok(())
    }

    fn check_array_children(
        &self,
        array: &CompiledArray,
        value: &ZerxValue,
        input_depth: usize,
    ) -> Result<(), ZerxError> {
        let items = value.as_array().expect("checked array");
        let child_depth = input_depth + 1;
        for (idx, item) in items.iter().enumerate() {
            if idx < array.prefix.len() {
                self.check_value(array.prefix[idx], item, child_depth, 0)
                    .map_err(|e| prepend(e, idx.to_string()))?;
            } else {
                match &array.rest {
                    CompiledRest::Closed => unreachable!("closed length gated"),
                    CompiledRest::Open => {
                        check_domain_recursive(item, &self.vocabulary)
                            .map_err(|e| prepend(e, idx.to_string()))?;
                    }
                    CompiledRest::Schema(rest) => {
                        self.check_value(*rest, item, child_depth, 0)
                            .map_err(|e| prepend(e, idx.to_string()))?;
                    }
                }
            }
        }
        Ok(())
    }

    fn check_tuple_children(
        &self,
        items: &[NodeId],
        value: &ZerxValue,
        input_depth: usize,
    ) -> Result<(), ZerxError> {
        let array = value.as_array().expect("checked array");
        let child_depth = input_depth + 1;
        for (idx, (item, schema)) in array.iter().zip(items.iter()).enumerate() {
            self.check_value(*schema, item, child_depth, 0)
                .map_err(|e| prepend(e, idx.to_string()))?;
        }
        Ok(())
    }

    pub(crate) fn parse_node(
        &self,
        node_id: NodeId,
        value: ZerxValue,
        depth: usize,
    ) -> Result<ZerxValue, ZerxError> {
        self.parse_value(node_id, value, depth, 0)
    }

    fn parse_value<'s>(
        &'s self,
        start: NodeId,
        value: ZerxValue,
        input_depth: usize,
        start_steps: usize,
    ) -> Result<ZerxValue, ZerxError> {
        let mut frames: Vec<ParseFrame<'s>> = Vec::new();
        let mut next: Option<(NodeId, ZerxValue, usize, usize)> =
            Some((start, value, input_depth, start_steps));
        let mut result: Option<Result<ZerxValue, ZerxError>> = None;
        loop {
            if let Some((node_id, value, current_depth, steps)) = next.take() {
                if steps > MAX_SAME_VALUE_STEPS {
                    result = Some(Err(same_value_limit_error()));
                    continue;
                }
                if is_container_value(&value) && current_depth >= MAX_PARSE_DEPTH {
                    result = Some(Err(depth_error()));
                    continue;
                }
                let node = &self.nodes[node_id];
                match self.pre_kind_gates(node, &value, true) {
                    Ok(true) => {
                        result = Some(Ok(ZerxValue::Null));
                        continue;
                    }
                    Err(err) => {
                        result = Some(Err(err));
                        continue;
                    }
                    Ok(false) => {}
                }
                match &node.kind {
                    NodeKind::Any
                    | NodeKind::String
                    | NodeKind::Number { .. }
                    | NodeKind::Boolean
                    | NodeKind::Enum(_)
                    | NodeKind::Null
                    | NodeKind::Literal(_)
                    | NodeKind::Buffer
                    | NodeKind::Uri
                    | NodeKind::Url
                    | NodeKind::Json
                    | NodeKind::JsonSchema => {
                        result = Some(run_refinements(node, &value).map(|_| value));
                    }
                    NodeKind::Ref(target) => {
                        frames.push(ParseFrame::AfterRefine { node_id });
                        next = Some((*target, value, current_depth, steps + 1));
                    }
                    NodeKind::Union(variants) => {
                        let variant_steps = steps + 1;
                        if variants.is_empty() {
                            result = Some(Err(ZerxError::union(Vec::new(), Vec::new())));
                        } else {
                            let candidate = value.clone();
                            frames.push(ParseFrame::Union {
                                node_id,
                                variants,
                                next_index: 1,
                                value,
                                errors: Vec::new(),
                                input_depth: current_depth,
                                steps: variant_steps,
                            });
                            next = Some((variants[0], candidate, current_depth, variant_steps));
                        }
                    }
                    NodeKind::OneOf(variants) => {
                        let variant_steps = steps + 1;
                        if variants.is_empty() {
                            result = Some(Err(ZerxError::union(Vec::new(), Vec::new())));
                        } else {
                            let candidate = value.clone();
                            frames.push(ParseFrame::OneOf {
                                node_id,
                                variants,
                                next_index: 1,
                                value,
                                errors: Vec::new(),
                                matched: 0,
                                success: None,
                                input_depth: current_depth,
                                steps: variant_steps,
                            });
                            next = Some((variants[0], candidate, current_depth, variant_steps));
                        }
                    }
                    NodeKind::DiscriminatedUnion(body) => {
                        match self.check_discriminated_index(body, &value) {
                            Ok(idx) => {
                                frames.push(ParseFrame::AfterRefine { node_id });
                                next = Some((body.variants[idx], value, current_depth, steps + 1));
                            }
                            Err(err) => result = Some(Err(err)),
                        }
                    }
                    NodeKind::Record(_) => {
                        let entries = match value {
                            ZerxValue::Object(map) => map.into_entries(),
                            _ => unreachable!("checked object"),
                        };
                        let mut frame = ParseFrame::Record {
                            node_id,
                            entries,
                            next: 0,
                            out: Map::new(),
                            input_depth: current_depth,
                        };
                        match advance_parse_container(self, &mut frame) {
                            ParseAdvance::Eval {
                                node_id,
                                value,
                                input_depth,
                            } => {
                                frames.push(frame);
                                next = Some((node_id, value, input_depth, 0));
                            }
                            ParseAdvance::Done(done) => result = Some(done),
                        }
                    }
                    NodeKind::Array(_) => {
                        let items = match value {
                            ZerxValue::Array(items) => items,
                            _ => unreachable!("checked array"),
                        };
                        let mut frame = ParseFrame::Array {
                            node_id,
                            out: Vec::with_capacity(items.len()),
                            items,
                            next: 0,
                            input_depth: current_depth,
                        };
                        match advance_parse_container(self, &mut frame) {
                            ParseAdvance::Eval {
                                node_id,
                                value,
                                input_depth,
                            } => {
                                frames.push(frame);
                                next = Some((node_id, value, input_depth, 0));
                            }
                            ParseAdvance::Done(done) => result = Some(done),
                        }
                    }
                    NodeKind::Tuple(_) => {
                        let owned = match value {
                            ZerxValue::Array(items) => items,
                            _ => unreachable!("checked array"),
                        };
                        let mut frame = ParseFrame::Tuple {
                            node_id,
                            out: Vec::with_capacity(owned.len()),
                            items: owned,
                            next: 0,
                            input_depth: current_depth,
                        };
                        match advance_parse_container(self, &mut frame) {
                            ParseAdvance::Eval {
                                node_id,
                                value,
                                input_depth,
                            } => {
                                frames.push(frame);
                                next = Some((node_id, value, input_depth, 0));
                            }
                            ParseAdvance::Done(done) => result = Some(done),
                        }
                    }
                    NodeKind::Object(obj) => {
                        let all_entries = match value {
                            ZerxValue::Object(map) => map.into_entries(),
                            _ => unreachable!("checked object"),
                        };
                        let is_prestripped = |key: &str| obj.prestrip.iter().any(|k| k == key);
                        let entries: Vec<(String, ZerxValue)> = all_entries
                            .into_iter()
                            .filter(|(key, _)| {
                                if is_prestripped(key) {
                                    return false;
                                }
                                if obj.strip
                                    && matches!(obj.extras, CompiledExtras::Closed)
                                    && !obj.shape_index.contains_key(key)
                                {
                                    return false;
                                }
                                true
                            })
                            .collect();
                        if matches!(obj.extras, CompiledExtras::Closed) {
                            for (key, item) in &entries {
                                if !obj.shape_index.contains_key(key) {
                                    result = Some(Err(unknown_property_error(key, item)));
                                    break;
                                }
                            }
                            if result.is_some() {
                                continue;
                            }
                        }
                        let processed = vec![false; entries.len()];
                        let mut frame = ParseFrame::Object {
                            node_id,
                            entries,
                            processed,
                            next_extra: 0,
                            out: Map::new(),
                            shape_cursor: 0,
                            current: None,
                            input_depth: current_depth,
                        };
                        match advance_parse_container(self, &mut frame) {
                            ParseAdvance::Eval {
                                node_id,
                                value,
                                input_depth,
                            } => {
                                frames.push(frame);
                                next = Some((node_id, value, input_depth, 0));
                            }
                            ParseAdvance::Done(done) => result = Some(done),
                        }
                    }
                }
            } else {
                let outcome = result.take().expect("parse result to deliver");
                let Some(frame) = frames.pop() else {
                    return outcome;
                };
                match frame {
                    ParseFrame::AfterRefine { node_id } => {
                        result = Some(match outcome {
                            Ok(out) => match run_refinements(&self.nodes[node_id], &out) {
                                Ok(()) => Ok(out),
                                Err(err) => Err(err),
                            },
                            Err(err) => Err(err),
                        });
                    }
                    ParseFrame::Union {
                        node_id,
                        variants,
                        next_index,
                        value,
                        mut errors,
                        input_depth,
                        steps,
                    } => match outcome {
                        Ok(out) => {
                            result = Some(match run_refinements(&self.nodes[node_id], &out) {
                                Ok(()) => Ok(out),
                                Err(err) => Err(err),
                            });
                        }
                        Err(err) => {
                            if is_resource_exhaustion(&err) {
                                result = Some(Err(err));
                            } else {
                                errors.push(err);
                                if next_index < variants.len() {
                                    let candidate = value.clone();
                                    frames.push(ParseFrame::Union {
                                        node_id,
                                        variants,
                                        next_index: next_index + 1,
                                        value,
                                        errors,
                                        input_depth,
                                        steps,
                                    });
                                    next =
                                        Some((variants[next_index], candidate, input_depth, steps));
                                } else {
                                    result = Some(Err(ZerxError::union(Vec::new(), errors)));
                                }
                            }
                        }
                    },
                    ParseFrame::OneOf {
                        node_id,
                        variants,
                        next_index,
                        value,
                        mut errors,
                        matched,
                        mut success,
                        input_depth,
                        steps,
                    } => match outcome {
                        Ok(out) => {
                            let matched = matched + 1;
                            if success.is_none() {
                                success = Some(out);
                            }
                            if next_index < variants.len() {
                                let candidate = value.clone();
                                frames.push(ParseFrame::OneOf {
                                    node_id,
                                    variants,
                                    next_index: next_index + 1,
                                    value,
                                    errors,
                                    matched,
                                    success,
                                    input_depth,
                                    steps,
                                });
                                next = Some((variants[next_index], candidate, input_depth, steps));
                            } else if matched == 1 {
                                let out = success.expect("one successful branch");
                                result = Some(match run_refinements(&self.nodes[node_id], &out) {
                                    Ok(()) => Ok(out),
                                    Err(err) => Err(err),
                                });
                            } else {
                                result = Some(Err(types::one_of_ambiguous_error(matched)));
                            }
                        }
                        Err(err) => {
                            if is_resource_exhaustion(&err) {
                                result = Some(Err(err));
                            } else {
                                errors.push(err);
                                if next_index < variants.len() {
                                    let candidate = value.clone();
                                    frames.push(ParseFrame::OneOf {
                                        node_id,
                                        variants,
                                        next_index: next_index + 1,
                                        value,
                                        errors,
                                        matched,
                                        success,
                                        input_depth,
                                        steps,
                                    });
                                    next =
                                        Some((variants[next_index], candidate, input_depth, steps));
                                } else if matched == 1 {
                                    let out = success.expect("one successful branch");
                                    result =
                                        Some(match run_refinements(&self.nodes[node_id], &out) {
                                            Ok(()) => Ok(out),
                                            Err(err) => Err(err),
                                        });
                                } else if matched > 1 {
                                    result = Some(Err(types::one_of_ambiguous_error(matched)));
                                } else {
                                    result = Some(Err(ZerxError::union(Vec::new(), errors)));
                                }
                            }
                        }
                    },
                    ParseFrame::Record {
                        node_id,
                        entries,
                        next: next_index,
                        mut out,
                        input_depth,
                    } => {
                        let key = entries[next_index].0.clone();
                        match outcome {
                            Err(err) => result = Some(Err(prepend(err, key))),
                            Ok(parsed) => {
                                out.insert(key, parsed);
                                let mut updated = ParseFrame::Record {
                                    node_id,
                                    entries,
                                    next: next_index + 1,
                                    out,
                                    input_depth,
                                };
                                match advance_parse_container(self, &mut updated) {
                                    ParseAdvance::Eval {
                                        node_id,
                                        value,
                                        input_depth,
                                    } => {
                                        frames.push(updated);
                                        next = Some((node_id, value, input_depth, 0));
                                    }
                                    ParseAdvance::Done(done) => result = Some(done),
                                }
                            }
                        }
                    }
                    ParseFrame::Array {
                        node_id,
                        items,
                        next: next_index,
                        mut out,
                        input_depth,
                    } => match outcome {
                        Err(err) => {
                            result = Some(Err(prepend(err, next_index.to_string())));
                        }
                        Ok(parsed) => {
                            out.push(parsed);
                            let mut updated = ParseFrame::Array {
                                node_id,
                                items,
                                next: next_index + 1,
                                out,
                                input_depth,
                            };
                            match advance_parse_container(self, &mut updated) {
                                ParseAdvance::Eval {
                                    node_id,
                                    value,
                                    input_depth,
                                } => {
                                    frames.push(updated);
                                    next = Some((node_id, value, input_depth, 0));
                                }
                                ParseAdvance::Done(done) => result = Some(done),
                            }
                        }
                    },
                    ParseFrame::Tuple {
                        node_id,
                        items,
                        next: next_index,
                        mut out,
                        input_depth,
                    } => match outcome {
                        Err(err) => {
                            result = Some(Err(prepend(err, next_index.to_string())));
                        }
                        Ok(parsed) => {
                            out.push(parsed);
                            let mut updated = ParseFrame::Tuple {
                                node_id,
                                items,
                                next: next_index + 1,
                                out,
                                input_depth,
                            };
                            match advance_parse_container(self, &mut updated) {
                                ParseAdvance::Eval {
                                    node_id,
                                    value,
                                    input_depth,
                                } => {
                                    frames.push(updated);
                                    next = Some((node_id, value, input_depth, 0));
                                }
                                ParseAdvance::Done(done) => result = Some(done),
                            }
                        }
                    },
                    ParseFrame::Object {
                        node_id,
                        entries,
                        processed,
                        next_extra,
                        mut out,
                        shape_cursor,
                        mut current,
                        input_depth,
                    } => {
                        let (key, is_shape) = current
                            .take()
                            .unwrap_or_else(|| unreachable!("object eval sets current key"));
                        match outcome {
                            Err(err) => result = Some(Err(prepend(err, key))),
                            Ok(parsed) => {
                                out.insert(key, parsed);
                                let (shape_cursor, next_extra) = if is_shape {
                                    (shape_cursor + 1, next_extra)
                                } else {
                                    (shape_cursor, next_extra + 1)
                                };
                                let mut updated = ParseFrame::Object {
                                    node_id,
                                    entries,
                                    processed,
                                    next_extra,
                                    out,
                                    shape_cursor,
                                    current: None,
                                    input_depth,
                                };
                                match advance_parse_container(self, &mut updated) {
                                    ParseAdvance::Eval {
                                        node_id,
                                        value,
                                        input_depth,
                                    } => {
                                        frames.push(updated);
                                        next = Some((node_id, value, input_depth, 0));
                                    }
                                    ParseAdvance::Done(done) => result = Some(done),
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Navigation
// ---------------------------------------------------------------------------

/// Public type classes reported by `possible_types`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueType {
    Null,
    Bool,
    Integer,
    Float,
    String,
    Bytes,
    Array,
    Object,
}

impl ValueType {
    fn bit(self) -> u8 {
        match self {
            ValueType::Null => crate::vocabulary::TYPE_NULL,
            ValueType::Bool => crate::vocabulary::TYPE_BOOL,
            ValueType::Integer => crate::vocabulary::TYPE_INTEGER,
            ValueType::Float => crate::vocabulary::TYPE_FLOAT,
            ValueType::String => crate::vocabulary::TYPE_STRING,
            ValueType::Bytes => crate::vocabulary::TYPE_BYTES,
            ValueType::Array => crate::vocabulary::TYPE_ARRAY,
            ValueType::Object => crate::vocabulary::TYPE_OBJECT,
        }
    }
}

/// A copyable fixed bitset of possible value classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PossibleTypes {
    bits: u8,
}

impl PossibleTypes {
    pub fn contains(&self, ty: ValueType) -> bool {
        self.bits & ty.bit() != 0
    }

    pub(crate) fn from_bits(bits: u8) -> Self {
        PossibleTypes { bits }
    }

    fn union(&mut self, other: PossibleTypes) {
        self.bits |= other.bits;
    }
}

pub const MAX_NAVIGATION_WORK: usize = 1_000_000;
pub const MAX_NAVIGATION_ENTRIES: usize = 65_536;

impl ErrorCode {
    pub const NAVIGATION_LIMIT_EXCEEDED: ErrorCode = ErrorCode::new("navigation_limit_exceeded");
    pub const INVALID_PATH: ErrorCode = ErrorCode::new("invalid_path");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum Entry {
    Any,
    Node(NodeId),
}

pub(crate) struct NavigationState {
    pub(crate) arena: Arc<Arena>,
    pub(crate) entries: Vec<Entry>,
    pub(crate) depth: usize,
}

impl NavigationState {
    pub(crate) fn open(&self) -> bool {
        self.entries.len() == 1 && self.entries[0] == Entry::Any
    }

    fn navigate(&self, segments: &[String]) -> Result<Position, ZerxError> {
        if segments.len() > MAX_PARSE_DEPTH || self.depth + segments.len() > MAX_PARSE_DEPTH {
            return Err(ZerxError::new(
                ErrorCode::PARSE_DEPTH_EXCEEDED,
                format!("navigation path exceeds maximum of {MAX_PARSE_DEPTH} segments"),
            ));
        }
        if self.entries.is_empty() {
            return Ok(Position::Excluded);
        }
        if segments.is_empty() {
            return Ok(make_position(
                self.arena.clone(),
                self.entries.clone(),
                self.depth,
            ));
        }
        let mut ctx = NavContext::new(&self.arena);
        match ctx.navigate(self.entries.clone(), segments)? {
            Some(next) => Ok(make_position(
                self.arena.clone(),
                next,
                self.depth + segments.len(),
            )),
            None => Ok(Position::Excluded),
        }
    }

    pub(crate) fn possible_types(&self) -> Result<PossibleTypes, ZerxError> {
        let mut work = Work::new();
        let mut types = PossibleTypes::default();
        let mut visited = HashSet::new();
        let mut stack: Vec<NodeId> = Vec::new();
        for entry in &self.entries {
            match entry {
                Entry::Any => {
                    types.union(PossibleTypes::from_bits(
                        self.arena.vocabulary.admitted_types(),
                    ));
                    work.entry()?;
                }
                Entry::Node(id) => stack.push(*id),
            }
        }
        while let Some(id) = stack.pop() {
            work.charge()?;
            if !visited.insert(id) {
                continue;
            }
            work.entry()?;
            let node = &self.arena.nodes[id];
            let kind_types = match &node.kind {
                NodeKind::Any | NodeKind::Json => {
                    PossibleTypes::from_bits(self.arena.vocabulary.admitted_types())
                }
                NodeKind::String | NodeKind::Enum(_) | NodeKind::Uri | NodeKind::Url => {
                    PossibleTypes::from_bits(crate::vocabulary::TYPE_STRING)
                }
                NodeKind::Number {
                    integer,
                    float_only,
                } => {
                    let mut bits = 0;
                    if *integer {
                        // Integer nodes also accept integral f64 values.
                        bits |= crate::vocabulary::TYPE_INTEGER | crate::vocabulary::TYPE_FLOAT;
                    }
                    if *float_only {
                        bits |= crate::vocabulary::TYPE_FLOAT;
                    }
                    if !*integer && !*float_only {
                        bits |= crate::vocabulary::TYPE_INTEGER | crate::vocabulary::TYPE_FLOAT;
                    }
                    PossibleTypes::from_bits(bits)
                }
                NodeKind::Boolean => PossibleTypes::from_bits(crate::vocabulary::TYPE_BOOL),
                NodeKind::Null => PossibleTypes::from_bits(crate::vocabulary::TYPE_NULL),
                NodeKind::Object(_) | NodeKind::Record(_) | NodeKind::JsonSchema => {
                    PossibleTypes::from_bits(crate::vocabulary::TYPE_OBJECT)
                }
                NodeKind::Array(_) | NodeKind::Tuple(_) => {
                    PossibleTypes::from_bits(crate::vocabulary::TYPE_ARRAY)
                }
                NodeKind::Union(variants) | NodeKind::OneOf(variants) => {
                    for variant in variants {
                        work.edge()?;
                        stack.push(*variant);
                    }
                    PossibleTypes::default()
                }
                NodeKind::DiscriminatedUnion(body) => {
                    for variant in &body.variants {
                        work.edge()?;
                        stack.push(*variant);
                    }
                    PossibleTypes::from_bits(crate::vocabulary::TYPE_OBJECT)
                }
                NodeKind::Literal(value) => {
                    PossibleTypes::from_bits(crate::vocabulary::type_bit_of_value(value))
                }
                NodeKind::Buffer => PossibleTypes::from_bits(crate::vocabulary::TYPE_BYTES),
                NodeKind::Ref(target) => {
                    work.edge()?;
                    stack.push(*target);
                    PossibleTypes::default()
                }
            };
            let mut node_types = kind_types;
            if node.modifiers.nullable {
                node_types.union(PossibleTypes::from_bits(crate::vocabulary::TYPE_NULL));
            }
            types.union(node_types);
        }
        types.bits &= self.arena.vocabulary.admitted_types();
        Ok(types)
    }
}

struct Work {
    work: usize,
    entries: usize,
}

impl Work {
    fn new() -> Self {
        Work {
            work: 0,
            entries: 0,
        }
    }

    fn charge(&mut self) -> Result<(), ZerxError> {
        if self.work >= MAX_NAVIGATION_WORK {
            return Err(nav_limit_error("navigation work budget exceeded"));
        }
        self.work += 1;
        Ok(())
    }

    fn edge(&mut self) -> Result<(), ZerxError> {
        self.charge()
    }

    fn entry(&mut self) -> Result<(), ZerxError> {
        if self.entries >= MAX_NAVIGATION_ENTRIES {
            return Err(nav_limit_error("navigation entry budget exceeded"));
        }
        self.entries += 1;
        Ok(())
    }

    fn insert(&mut self, entry: Entry, set: &mut BTreeSet<Entry>) -> Result<(), ZerxError> {
        if set.insert(entry) {
            self.entry()?;
        }
        Ok(())
    }
}

fn nav_limit_error(message: &str) -> ZerxError {
    ZerxError::new(ErrorCode::NAVIGATION_LIMIT_EXCEEDED, message)
}

fn invalid_path(message: &str) -> ZerxError {
    ZerxError::new(ErrorCode::INVALID_PATH, message)
}

/// One decoded RFC 6901 pointer segment: `~0` and `~1` decode once; any other
/// tilde escape or a non-leading slash is malformed.
fn decode_pointer(pointer: &str) -> Result<Vec<String>, ZerxError> {
    if pointer.is_empty() {
        return Ok(Vec::new());
    }
    if !pointer.starts_with('/') {
        return Err(invalid_path("JSON pointer must be empty or start with '/'"));
    }
    let mut segments = Vec::new();
    for raw in pointer[1..].split('/') {
        let mut out = String::with_capacity(raw.len());
        let mut chars = raw.chars();
        while let Some(c) = chars.next() {
            if c == '~' {
                match chars.next() {
                    Some('0') => out.push('~'),
                    Some('1') => out.push('/'),
                    _ => return Err(invalid_path("malformed JSON pointer escape")),
                }
            } else {
                out.push(c);
            }
        }
        segments.push(out);
    }
    Ok(segments)
}

/// Canonical unsigned decimal index: 0 or nonzero digit followed by digits.
/// Returns None for invalid grammar; Some(Err) for canonical overflow.
fn parse_canonical_index(segment: &str) -> Option<Result<usize, ()>> {
    let bytes = segment.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    if bytes.len() > 1 && bytes[0] == b'0' {
        return None;
    }
    if !bytes.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut value: Option<usize> = Some(0);
    for b in bytes {
        let digit = (b - b'0') as usize;
        value = value.and_then(|v| v.checked_mul(10)?.checked_add(digit));
    }
    Some(match value {
        Some(v) => Ok(v),
        None => Err(()),
    })
}

struct NavContext<'a> {
    arena: &'a Arena,
    work: Work,
}

impl<'a> NavContext<'a> {
    fn new(arena: &'a Arena) -> Self {
        NavContext {
            arena,
            work: Work::new(),
        }
    }

    fn collapse_any(&self, entries: &mut BTreeSet<Entry>) {
        if entries.contains(&Entry::Any) {
            entries.clear();
            entries.insert(Entry::Any);
        }
    }

    fn plain_any_entry(&self, id: NodeId) -> Entry {
        if self.arena.nodes[id].plain_any {
            Entry::Any
        } else {
            Entry::Node(id)
        }
    }

    fn descend_step(
        &mut self,
        current: &[Entry],
        segment: &str,
    ) -> Result<Option<Vec<Entry>>, ZerxError> {
        if current.len() == 1 && current[0] == Entry::Any {
            self.work.charge()?;
            self.work.edge()?;
            return Ok(Some(vec![Entry::Any]));
        }
        let mut visited_same: HashSet<NodeId> = HashSet::new();
        // Expansion worklist and descent candidates share the same iterative
        // traversal. Each popped state and examined edge charges work first.
        let mut stack: Vec<NodeId> = Vec::new();
        for entry in current {
            if let Entry::Node(id) = entry {
                stack.push(*id);
            }
        }
        let mut next: BTreeSet<Entry> = BTreeSet::new();
        let mut valid_interpretation = false;
        let mut saw_invalid_array = false;

        while let Some(id) = stack.pop() {
            self.work.charge()?;
            if !visited_same.insert(id) {
                continue;
            }
            let node = &self.arena.nodes[id];
            match &node.kind {
                NodeKind::Ref(target) => {
                    self.work.edge()?;
                    stack.push(*target);
                }
                NodeKind::Union(variants) | NodeKind::OneOf(variants) => {
                    for variant in variants {
                        self.work.edge()?;
                        stack.push(*variant);
                    }
                }
                NodeKind::DiscriminatedUnion(body) => {
                    for variant in &body.variants {
                        self.work.edge()?;
                        stack.push(*variant);
                    }
                }
                NodeKind::Any | NodeKind::Json => {
                    self.work.edge()?;
                    valid_interpretation = true;
                    self.work.insert(Entry::Any, &mut next)?;
                }
                NodeKind::Object(obj) => {
                    valid_interpretation = true;
                    if let Some(&idx) = obj.shape_index.get(segment) {
                        self.work.edge()?;
                        let child = obj.shape[idx].1;
                        let entry = self.plain_any_entry(child);
                        self.work.insert(entry, &mut next)?;
                    } else {
                        match &obj.extras {
                            CompiledExtras::Closed => {
                                self.work.edge()?;
                            }
                            CompiledExtras::Open => {
                                self.work.edge()?;
                                self.work.insert(Entry::Any, &mut next)?;
                            }
                            CompiledExtras::Schema(extra) => {
                                self.work.edge()?;
                                let entry = self.plain_any_entry(*extra);
                                self.work.insert(entry, &mut next)?;
                            }
                        }
                    }
                }
                NodeKind::Record(inner) => {
                    self.work.edge()?;
                    valid_interpretation = true;
                    let entry = self.plain_any_entry(*inner);
                    self.work.insert(entry, &mut next)?;
                }
                NodeKind::Array(array) => {
                    self.work.edge()?;
                    match parse_canonical_index(segment) {
                        None => {
                            saw_invalid_array = true;
                        }
                        Some(Err(())) => {
                            // Canonical but unreachable: syntactically valid.
                            valid_interpretation = true;
                        }
                        Some(Ok(index)) => {
                            valid_interpretation = true;
                            if index < array.prefix.len() {
                                let entry = self.plain_any_entry(array.prefix[index]);
                                self.work.insert(entry, &mut next)?;
                            } else {
                                match &array.rest {
                                    CompiledRest::Closed => {}
                                    CompiledRest::Open => {
                                        self.work.insert(Entry::Any, &mut next)?;
                                    }
                                    CompiledRest::Schema(rest) => {
                                        let entry = self.plain_any_entry(*rest);
                                        self.work.insert(entry, &mut next)?;
                                    }
                                }
                            }
                        }
                    }
                }
                NodeKind::Tuple(items) => {
                    self.work.edge()?;
                    match parse_canonical_index(segment) {
                        None => saw_invalid_array = true,
                        Some(Err(())) => valid_interpretation = true,
                        Some(Ok(index)) => {
                            valid_interpretation = true;
                            if let Some(&child) = items.get(index) {
                                let entry = self.plain_any_entry(child);
                                self.work.insert(entry, &mut next)?;
                            }
                        }
                    }
                }
                NodeKind::String
                | NodeKind::Number { .. }
                | NodeKind::Boolean
                | NodeKind::Enum(_)
                | NodeKind::Null
                | NodeKind::Literal(_)
                | NodeKind::Buffer
                | NodeKind::Uri
                | NodeKind::Url
                | NodeKind::JsonSchema => {
                    valid_interpretation = true;
                }
            }
        }

        self.collapse_any(&mut next);
        if next.is_empty() {
            if valid_interpretation {
                return Ok(None);
            }
            if saw_invalid_array {
                return Err(invalid_path("segment is not a valid array index"));
            }
            return Ok(None);
        }
        Ok(Some(next.into_iter().collect()))
    }

    fn navigate(
        &mut self,
        entries: Vec<Entry>,
        segments: &[String],
    ) -> Result<Option<Vec<Entry>>, ZerxError> {
        let mut current = entries;
        for segment in segments {
            match self.descend_step(&current, segment)? {
                Some(next) => current = next,
                None => return Ok(None),
            }
        }
        let mut set: BTreeSet<Entry> = current.into_iter().collect();
        self.collapse_any(&mut set);
        let current: Vec<Entry> = set.into_iter().collect();
        Ok(Some(current))
    }
}

fn entries_from_root(arena: &Arena) -> Vec<Entry> {
    let root = arena.root;
    if arena.nodes[root].plain_any {
        vec![Entry::Any]
    } else {
        vec![Entry::Node(root)]
    }
}

fn make_position(arena: Arc<Arena>, entries: Vec<Entry>, depth: usize) -> Position {
    if entries.is_empty() {
        return Position::Excluded;
    }
    if entries.len() == 1 && entries[0] == Entry::Any {
        Position::Open(SchemaView {
            state: NavigationState {
                arena,
                entries,
                depth,
            },
        })
    } else {
        Position::Described(SchemaView {
            state: NavigationState {
                arena,
                entries,
                depth,
            },
        })
    }
}

impl CompiledSchema {
    fn navigate_entries(
        &self,
        entries: Vec<Entry>,
        segments: &[String],
    ) -> Result<Position, ZerxError> {
        NavigationState {
            arena: self.arena.clone(),
            entries,
            depth: 0,
        }
        .navigate(segments)
    }

    pub fn at(&self, path: &[&str]) -> Result<Position, ZerxError> {
        let segments: Vec<String> = path.iter().map(|s| (*s).to_owned()).collect();
        self.navigate_entries(entries_from_root(&self.arena), &segments)
    }

    pub fn at_key(&self, key: &str) -> Result<Position, ZerxError> {
        let segments = vec![key.to_owned()];
        self.navigate_entries(entries_from_root(&self.arena), &segments)
    }

    pub fn at_pointer(&self, pointer: &str) -> Result<Position, ZerxError> {
        let segments = decode_pointer(pointer)?;
        self.navigate_entries(entries_from_root(&self.arena), &segments)
    }

    pub fn possible_types(&self) -> Result<PossibleTypes, ZerxError> {
        NavigationState {
            arena: self.arena.clone(),
            entries: entries_from_root(&self.arena),
            depth: 0,
        }
        .possible_types()
    }
}

/// A reusable conservative subvalue view over the original arena.
pub struct SchemaView {
    state: NavigationState,
}

impl std::fmt::Debug for SchemaView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SchemaView")
            .field("entries", &self.state.entries.len())
            .field("open", &self.state.open())
            .finish()
    }
}

impl SchemaView {
    fn navigate(&self, segments: &[String]) -> Result<Position, ZerxError> {
        self.state.navigate(segments)
    }

    pub fn at(&self, path: &[&str]) -> Result<Position, ZerxError> {
        let segments: Vec<String> = path.iter().map(|s| (*s).to_owned()).collect();
        self.navigate(&segments)
    }

    pub fn at_key(&self, key: &str) -> Result<Position, ZerxError> {
        self.navigate(&[key.to_owned()])
    }

    pub fn at_pointer(&self, pointer: &str) -> Result<Position, ZerxError> {
        self.navigate(&decode_pointer(pointer)?)
    }

    pub fn check(&self, value: &ZerxValue) -> Result<(), ZerxError> {
        let mut errors = Vec::new();
        for entry in &self.state.entries {
            match entry {
                Entry::Any => {
                    check_domain_recursive(value, &self.state.arena.vocabulary)?;
                    return Ok(());
                }
                Entry::Node(id) => match self.state.arena.check_node(*id, value, 0) {
                    Ok(()) => return Ok(()),
                    Err(e) if is_resource_exhaustion(&e) => return Err(e),
                    Err(e) => errors.push(e),
                },
            }
        }
        if errors.len() == 1 {
            Err(errors.pop().expect("single error"))
        } else {
            Err(ZerxError::union(Vec::new(), errors))
        }
    }

    pub fn possible_types(&self) -> Result<PossibleTypes, ZerxError> {
        self.state.possible_types()
    }
}

/// The outcome of a conservative navigation step.
pub enum Position {
    Excluded,
    Open(SchemaView),
    Described(SchemaView),
}

impl std::fmt::Debug for Position {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Position::Excluded => write!(f, "Excluded"),
            Position::Open(v) => write!(f, "Open({v:?})"),
            Position::Described(v) => write!(f, "Described({v:?})"),
        }
    }
}

impl Position {
    pub fn at(&self, path: &[&str]) -> Result<Position, ZerxError> {
        if path.len() > MAX_PARSE_DEPTH {
            return Err(ZerxError::new(
                ErrorCode::PARSE_DEPTH_EXCEEDED,
                format!("navigation path exceeds maximum of {MAX_PARSE_DEPTH} segments"),
            ));
        }
        match self {
            Position::Excluded => Ok(Position::Excluded),
            Position::Open(v) | Position::Described(v) => v.at(path),
        }
    }

    pub fn at_key(&self, key: &str) -> Result<Position, ZerxError> {
        match self {
            Position::Excluded => Ok(Position::Excluded),
            Position::Open(v) | Position::Described(v) => v.at_key(key),
        }
    }

    pub fn at_pointer(&self, pointer: &str) -> Result<Position, ZerxError> {
        match self {
            Position::Excluded => {
                // Pointer syntax and bound are always checked before absorption.
                let segments = decode_pointer(pointer)?;
                if segments.len() > MAX_PARSE_DEPTH {
                    return Err(ZerxError::new(
                        ErrorCode::PARSE_DEPTH_EXCEEDED,
                        format!("navigation path exceeds maximum of {MAX_PARSE_DEPTH} segments"),
                    ));
                }
                Ok(Position::Excluded)
            }
            Position::Open(v) | Position::Described(v) => v.at_pointer(pointer),
        }
    }
}

// Accessors used by the document exporter.
impl Arena {
    pub(crate) fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id]
    }

    pub(crate) fn def_name(&self, id: NodeId) -> Option<&str> {
        self.def_names_by_id.get(&id).map(String::as_str)
    }
}

// Keep exact-bound helpers visible to the document exporter without exposing
// internal BoundRepr publicly.
pub(crate) fn bound_from_zerx(value: &ZerxValue) -> Option<NumberBound> {
    NumberBound::from_zerx(value)
}

pub(crate) fn first_duplicate(items: &[ZerxValue]) -> Option<(usize, usize)> {
    types::first_duplicate(items)
}

// Unused helper retained for exact-bound future callers without exposing
// BoundRepr; it also keeps the numeric representation module referenced in
// builds where some feature combinations omit an export path.
#[allow(dead_code)]
pub(crate) fn debug_bound_repr(bound: &NumberBound) -> String {
    match bound.0 {
        BoundRepr::Int { neg, mag } => format!("int:{}{mag}", if neg { "-" } else { "" }),
        BoundRepr::Float(f) => format!("float:{f}"),
    }
}

// Suppress an unused import warning in configurations that only inspect the
// compiled representation.
#[allow(dead_code)]
fn _use_number_types(_: BoundRepr) {}
