// ZerxError is intentionally structured (144 B) for rich diagnostics; boxing
// it everywhere would worsen ergonomics for callers who always handle the Ok path.
#![allow(clippy::result_large_err)]

use std::sync::Arc;

use crate::vocabulary::Vocabulary;
use crate::{ErrorCode, Map, ZerxError, ZerxValue};

/// Value/schema-step depth guard shared by checking, parsing and Lua
/// conversion.
pub const MAX_PARSE_DEPTH: usize = 100;

/// Raw schema-document nesting guard; four times the value guard preserves the
/// existing importer boundary.
pub(crate) const MAX_IMPORT_DOCUMENT_DEPTH: usize = 4 * MAX_PARSE_DEPTH;

impl ErrorCode {
    pub const COMPILE_INVALID: ErrorCode = ErrorCode::new("compile_invalid");
    pub const UNRESOLVED_REFERENCE: ErrorCode = ErrorCode::new("unresolved_reference");
    pub const DUPLICATE_DEFINITION: ErrorCode = ErrorCode::new("duplicate_definition");
    pub const NON_PROGRESS_CYCLE: ErrorCode = ErrorCode::new("non_progress_cycle");
    pub const PARSE_DEPTH_EXCEEDED: ErrorCode = ErrorCode::new("parse_depth_exceeded");
    pub const REQUIRED: ErrorCode = ErrorCode::new("required");
    pub const REFINEMENT_FAILED: ErrorCode = ErrorCode::new("refinement_failed");
}

// ---------------------------------------------------------------------------
// Validator
// ---------------------------------------------------------------------------

/// A pure predicate attached to a schema node. Compiled schemas carry
/// validators behind `Arc`, so implementations must be `Send + Sync`.
pub trait Validator: Send + Sync {
    fn validate(&self, value: &ZerxValue) -> Result<(), ZerxError>;

    /// JSON keyword contribution retained for callers that export or inspect
    /// validator fragments. Native export prefers [`Validator::native_schema`]
    /// so integer widths and float bits stay exact.
    fn json_schema(&self) -> serde_json::Map<String, serde_json::Value>;

    fn accepts_nothing(&self) -> bool {
        false
    }

    /// Exact native document contribution. The default is intentionally
    /// absent: internal validators override it, while third-party validators
    /// retain their JSON contribution through lossless conversion at export.
    fn native_schema(&self) -> Option<ZerxValue> {
        None
    }
}

// ---------------------------------------------------------------------------
// Builder representation
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(crate) struct Refinement {
    pub(crate) check: Arc<dyn Fn(&ZerxValue) -> bool + Send + Sync>,
    pub(crate) message: String,
}

pub(crate) struct Modifiers {
    pub(crate) optional: bool,
    /// Explicitly required by an imported document's `required` array. This
    /// distinguishes a required+default imported field (absence stays an
    /// error) from a defaulted builder field (absence inserts the default).
    pub(crate) required: bool,
    pub(crate) nullable: bool,
    pub(crate) default: Option<ZerxValue>,
    pub(crate) description: Option<String>,
    pub(crate) refine: Vec<Refinement>,
    pub(crate) format: Option<String>,
    pub(crate) mime: Option<String>,
    pub(crate) deprecated: bool,
    pub(crate) read_only: bool,
    pub(crate) write_only: bool,
    pub(crate) meta: Map,
    pub(crate) examples: Vec<ZerxValue>,
    pub(crate) title: Option<String>,
    /// Set by builder payloads that cannot be represented shallowly; compile
    /// diagnoses the deferred defect instead of calling into a builder.
    pub(crate) defective: bool,
    /// Non-progress cycle diagnostic path retained when import collapses a
    /// nullable reference wrapper. It appends to the node's structural path.
    pub(crate) cycle_path: Option<Vec<String>>,
}

impl Clone for Modifiers {
    fn clone(&self) -> Self {
        Modifiers {
            optional: self.optional,
            required: self.required,
            nullable: self.nullable,
            default: self.default.clone(),
            description: self.description.clone(),
            refine: self.refine.clone(),
            format: self.format.clone(),
            mime: self.mime.clone(),
            deprecated: self.deprecated,
            read_only: self.read_only,
            write_only: self.write_only,
            meta: self.meta.clone(),
            examples: self.examples.clone(),
            title: self.title.clone(),
            defective: self.defective,
            cycle_path: self.cycle_path.clone(),
        }
    }
}

impl Default for Modifiers {
    fn default() -> Self {
        Modifiers {
            optional: false,
            required: false,
            nullable: false,
            default: None,
            description: None,
            refine: Vec::new(),
            format: None,
            mime: None,
            deprecated: false,
            read_only: false,
            write_only: false,
            meta: Map::new(),
            examples: Vec::new(),
            title: None,
            defective: false,
            cycle_path: None,
        }
    }
}

#[derive(Clone)]
pub(crate) enum Extras {
    Closed,
    Open,
    Schema(Box<Schema>),
}

#[derive(Clone)]
pub(crate) struct ObjectBody {
    pub(crate) shape: Vec<(String, Schema)>,
    pub(crate) extras: Extras,
    /// Explicit parse-time stripping of unknown keys. Check never observes
    /// this flag; it always enforces closed extras.
    pub(crate) strip: bool,
    pub(crate) all_optional: bool,
    pub(crate) prestrip_keys: Vec<String>,
    pub(crate) prestrip_read_only: bool,
    pub(crate) prestrip_write_only: bool,
}

#[derive(Clone)]
pub(crate) enum ArrayRest {
    Closed,
    Open,
    Schema(Box<Schema>),
}

#[derive(Clone)]
pub(crate) struct ArrayBody {
    pub(crate) prefix: Vec<Schema>,
    pub(crate) rest: ArrayRest,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum DiscriminantKey {
    Bool(bool),
    Int(i128),
    Str(String),
}

#[derive(Clone)]
pub(crate) enum DiscriminatorState {
    Ok {
        map: std::collections::HashMap<DiscriminantKey, usize>,
        allowed: Vec<String>,
    },
    Invalid(String),
}

#[derive(Clone)]
pub(crate) struct DiscriminatedUnionBody {
    pub(crate) key: String,
    pub(crate) variants: Vec<Schema>,
    pub(crate) state: DiscriminatorState,
}

#[derive(Clone)]
pub(crate) enum SchemaKind {
    Any,
    String,
    Number { integer: bool },
    Boolean,
    Enum(Vec<String>),
    Null,
    Object(ObjectBody),
    Array(ArrayBody),
    Record(Box<Schema>),
    Tuple(Vec<Schema>),
    Union(Vec<Schema>),
    OneOf(Vec<Schema>),
    DiscriminatedUnion(DiscriminatedUnionBody),
    Literal(ZerxValue),
    Buffer,
    Uri,
    Url,
    Json,
    JsonSchema,
    Reference(String),
}

/// The cheap immutable description of a schema. It never executes: callers
/// compile once and use the resulting [`crate::CompiledSchema`].
pub struct Schema {
    pub(crate) kind: SchemaKind,
    pub(crate) modifiers: Modifiers,
    pub(crate) validators: Vec<Arc<dyn Validator>>,
    pub(crate) definitions: Vec<(String, Schema)>,
    pub(crate) vocabulary: Option<Vocabulary>,
}

impl Clone for Schema {
    fn clone(&self) -> Self {
        Schema {
            kind: self.kind.clone(),
            modifiers: self.modifiers.clone(),
            validators: self.validators.clone(),
            definitions: self.definitions.clone(),
            vocabulary: self.vocabulary.clone(),
        }
    }
}

impl std::fmt::Debug for Schema {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kind = match &self.kind {
            SchemaKind::Any => "Any",
            SchemaKind::String => "String",
            SchemaKind::Number { integer: true } => "Integer",
            SchemaKind::Number { integer: false } => "Number",
            SchemaKind::Boolean => "Boolean",
            SchemaKind::Enum(_) => "Enum",
            SchemaKind::Null => "Null",
            SchemaKind::Object(_) => "Object",
            SchemaKind::Array(_) => "Array",
            SchemaKind::Record(_) => "Record",
            SchemaKind::Tuple(_) => "Tuple",
            SchemaKind::Union(_) => "Union",
            SchemaKind::OneOf(_) => "OneOf",
            SchemaKind::DiscriminatedUnion(_) => "DiscriminatedUnion",
            SchemaKind::Literal(_) => "Literal",
            SchemaKind::Buffer => "Buffer",
            SchemaKind::Uri => "Uri",
            SchemaKind::Url => "Url",
            SchemaKind::Json => "Json",
            SchemaKind::JsonSchema => "JsonSchema",
            SchemaKind::Reference(_) => "Reference",
        };
        f.debug_struct("Schema")
            .field("kind", &kind)
            .field("modifiers", &self.modifiers.optional)
            .field("validators", &self.validators.len())
            .field("definitions", &self.definitions.len())
            .finish()
    }
}

impl Schema {
    pub(crate) fn new(kind: SchemaKind) -> Self {
        Schema {
            kind,
            modifiers: Modifiers::default(),
            validators: Vec::new(),
            definitions: Vec::new(),
            vocabulary: None,
        }
    }

    pub(crate) fn with_vocabulary(mut self, vocabulary: Vocabulary) -> Self {
        self.vocabulary = Some(vocabulary);
        self
    }

    pub(crate) fn vocabulary(&self) -> Vocabulary {
        self.vocabulary.clone().unwrap_or_else(Vocabulary::standard)
    }

    /// Freeze this builder and its definitions into an executable arena.
    /// Duplicate declarations are preserved by the builder and diagnosed here.
    pub fn compile(&self) -> Result<crate::CompiledSchema, ZerxError> {
        crate::compiled::compile(self)
    }

    /// Attach named definitions to this node. Nested scopes merge into the
    /// root namespace at compile; a repeated name is refused there rather than
    /// silently choosing one scope as the rebased definition.
    pub fn with_definitions<I, K>(mut self, defs: I) -> Schema
    where
        I: IntoIterator<Item = (K, Schema)>,
        K: Into<String>,
    {
        for (name, schema) in defs {
            self.definitions.push((name.into(), schema));
        }
        self
    }
}

// ---------------------------------------------------------------------------
// Reference builder
// ---------------------------------------------------------------------------

/// Refer to a definition in the compiled schema's single root namespace.
/// Names are decoded definition names, never pointer strings.
pub fn reference(name: impl Into<String>) -> Schema {
    Schema::new(SchemaKind::Reference(name.into()))
}

// ---------------------------------------------------------------------------
// Builder chaining
// ---------------------------------------------------------------------------

pub trait BuilderInner {
    fn schema_mut(&mut self) -> &mut Schema;
}

impl BuilderInner for Schema {
    fn schema_mut(&mut self) -> &mut Schema {
        self
    }
}

/// Annotation, optionality and refinement methods shared by typed builders.
pub trait Modify: BuilderInner + Sized {
    fn optional(self) -> Self {
        let mut b = self;
        b.schema_mut().modifiers.optional = true;
        b
    }

    fn nullable(self) -> Self {
        let mut b = self;
        b.schema_mut().modifiers.nullable = true;
        b
    }

    fn default(self, value: impl Into<ZerxValue>) -> Self {
        let mut b = self;
        let value = value.into();
        let schema = b.schema_mut();
        if crate::value::value_depth(&value) > MAX_PARSE_DEPTH {
            crate::value::dispose(value);
            schema.modifiers.defective = true;
        } else {
            schema.modifiers.default = Some(value);
        }
        b
    }

    fn describe(self, text: impl Into<String>) -> Self {
        let mut b = self;
        b.schema_mut().modifiers.description = Some(text.into());
        b
    }

    fn refine(
        self,
        check: impl Fn(&ZerxValue) -> bool + Send + Sync + 'static,
        message: impl Into<String>,
    ) -> Self {
        let mut b = self;
        b.schema_mut().modifiers.refine.push(Refinement {
            check: Arc::new(check),
            message: message.into(),
        });
        b
    }

    fn format(self, name: impl Into<String>) -> Self {
        let mut b = self;
        b.schema_mut().modifiers.format = Some(name.into());
        b
    }

    fn mime_format(self, mime: impl Into<String>) -> Self {
        let mut b = self;
        b.schema_mut().modifiers.mime = Some(mime.into());
        b
    }

    fn deprecated(self) -> Self {
        let mut b = self;
        b.schema_mut().modifiers.deprecated = true;
        b
    }

    fn read_only(self) -> Self {
        let mut b = self;
        b.schema_mut().modifiers.read_only = true;
        b
    }

    fn write_only(self) -> Self {
        let mut b = self;
        b.schema_mut().modifiers.write_only = true;
        b
    }

    fn meta(self, key: impl Into<String>, value: impl Into<ZerxValue>) -> Self {
        let mut b = self;
        let value = value.into();
        let schema = b.schema_mut();
        if crate::value::value_depth(&value) > MAX_PARSE_DEPTH {
            crate::value::dispose(value);
            schema.modifiers.defective = true;
        } else {
            schema.modifiers.meta.insert(key.into(), value);
        }
        b
    }

    fn example(self, value: impl Into<ZerxValue>) -> Self {
        let mut b = self;
        let value = value.into();
        let schema = b.schema_mut();
        if crate::value::value_depth(&value) > MAX_PARSE_DEPTH {
            crate::value::dispose(value);
            schema.modifiers.defective = true;
        } else {
            schema.modifiers.examples.push(value);
        }
        b
    }

    fn examples<I>(self, values: I) -> Self
    where
        I: IntoIterator<Item = ZerxValue>,
    {
        let mut b = self;
        for value in values {
            let schema = b.schema_mut();
            if crate::value::value_depth(&value) > MAX_PARSE_DEPTH {
                crate::value::dispose(value);
                schema.modifiers.defective = true;
            } else {
                schema.modifiers.examples.push(value);
            }
        }
        b
    }

    fn title(self, text: impl Into<String>) -> Self {
        let mut b = self;
        b.schema_mut().modifiers.title = Some(text.into());
        b
    }
}

impl<B: BuilderInner> Modify for B {}
