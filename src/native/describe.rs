// ZerxError is intentionally structured (144 B) for rich diagnostics; boxing
// it everywhere would worsen ergonomics for callers that always handle the Ok path.
#![allow(clippy::result_large_err)]

//! Native schema description: stable identities, named registration and the
//! `Describe` trait. This module owns only the schema-document side; the
//! runtime builder/compiler remains in `schema`, `types` and `compiled`.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Display;

use crate::schema::MAX_PARSE_DEPTH;
use crate::{ErrorCode, Map, ZerxError, ZerxValue};

impl ErrorCode {
    /// Two distinct Rust declarations or identity compositions emitted the
    /// same public named-definition key.
    pub const SCHEMA_DEFINITION_COLLISION: ErrorCode =
        ErrorCode::new("schema_definition_collision");
}

/// Structured, stable identity of one described Rust type.
///
/// Identity is deliberately independent of `std::any::type_name`, insertion
/// order and hashing. Declarations carry their module provenance for
/// diagnostics and reuse; public emitted names use only the base name and the
/// unambiguous argument encoding.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SchemaIdentity {
    scope: IdentityScope,
    base: String,
    arguments: Vec<ArgumentIdentity>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum IdentityScope {
    Builtin,
    Declaration { module: String, ident: String },
}

/// One generic argument of a schema identity: a nested type identity or a
/// deterministic textual form of a const argument.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ArgumentIdentity {
    Type(SchemaIdentity),
    Const(String),
}

fn push_len_string(out: &mut String, text: &str) {
    out.push_str(&text.len().to_string());
    out.push(':');
    out.push_str(text);
}

impl SchemaIdentity {
    /// Identity of a primitive/builtin description such as `string` or `i64`.
    pub fn builtin(name: impl Into<String>) -> Self {
        SchemaIdentity {
            scope: IdentityScope::Builtin,
            base: name.into(),
            arguments: Vec::new(),
        }
    }

    /// Identity of a builtin/container applied to arguments, e.g. `Vec<T>`.
    pub fn builtin_applied(
        name: impl Into<String>,
        arguments: impl IntoIterator<Item = ArgumentIdentity>,
    ) -> Self {
        SchemaIdentity {
            scope: IdentityScope::Builtin,
            base: name.into(),
            arguments: arguments.into_iter().collect(),
        }
    }

    /// Identity of a user declaration. `ident` is the declared Rust identifier
    /// and `module_and_path` the stable declaration provenance (`module_path!`
    /// for derived implementations); both are diagnostic/reuse data, never
    /// emitted public names by themselves.
    pub fn declaration(module_and_path: &str, ident: &str) -> Self {
        SchemaIdentity {
            scope: IdentityScope::Declaration {
                module: module_and_path.to_owned(),
                ident: ident.to_owned(),
            },
            base: ident.to_owned(),
            arguments: Vec::new(),
        }
    }

    /// Use an explicit `#[zerx(name = "...")]` as the public base name.
    pub fn with_explicit_name(mut self, name: impl Into<String>) -> Self {
        self.base = name.into();
        self
    }

    /// Append one already-built generic argument identity.
    pub fn with_argument(mut self, argument: ArgumentIdentity) -> Self {
        self.arguments.push(argument);
        self
    }

    /// Append a type argument's schema identity.
    pub fn with_type_argument<T: Describe + ?Sized>(mut self) -> Self {
        self.arguments
            .push(ArgumentIdentity::Type(T::schema_identity()));
        self
    }

    /// Append a const generic argument. Callers pass a deterministic textual
    /// form including the value (for example `format!("{}", N)`).
    pub fn with_const_argument(mut self, value: impl Into<String>) -> Self {
        self.arguments.push(ArgumentIdentity::Const(value.into()));
        self
    }

    pub fn is_builtin(&self) -> bool {
        matches!(self.scope, IdentityScope::Builtin)
    }

    /// Human-readable declaration origin used in collision diagnostics.
    pub fn origin(&self) -> String {
        let mut out = String::new();
        match &self.scope {
            IdentityScope::Builtin => out.push_str("builtin:"),
            IdentityScope::Declaration { module, ident } => {
                out.push_str(module);
                out.push_str("::");
                out.push_str(ident);
                if module.is_empty() && ident.is_empty() {
                    out.push_str("(empty declaration)");
                }
                if self.base != *ident {
                    out.push_str(" as ");
                    out.push_str(&self.base);
                }
            }
        }
        if matches!(self.scope, IdentityScope::Builtin) {
            out.push_str(&self.base);
        }
        if !self.arguments.is_empty() {
            out.push('<');
            for (index, arg) in self.arguments.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                match arg {
                    ArgumentIdentity::Type(inner) => out.push_str(&inner.origin()),
                    ArgumentIdentity::Const(value) => {
                        out.push_str("const ");
                        out.push_str(value);
                    }
                }
            }
            out.push('>');
        }
        out
    }

    /// Stable canonical identity encoding. The encoding must be injective for
    /// distinct ordered argument tuples: length-delimited pieces keep nested
    /// type text, separators and const text from forging another tuple or a
    /// different declaration scope.
    pub fn canonical(&self) -> String {
        let mut out = String::new();
        match &self.scope {
            IdentityScope::Builtin => out.push('B'),
            IdentityScope::Declaration { module, ident } => {
                out.push('D');
                push_len_string(&mut out, module);
                push_len_string(&mut out, ident);
            }
        }
        push_len_string(&mut out, &self.base);
        out.push_str(&self.arguments.len().to_string());
        out.push(':');
        for arg in &self.arguments {
            match arg {
                ArgumentIdentity::Type(inner) => {
                    out.push('T');
                    let text = inner.canonical();
                    push_len_string(&mut out, &text);
                }
                ArgumentIdentity::Const(value) => {
                    out.push('C');
                    push_len_string(&mut out, value);
                }
            }
        }
        out
    }

    /// Emitted public base name: the declared/renamed base plus, for generic
    /// instantiations, a length-delimited encoding of every argument's public
    /// representation (recursively including nested arguments). This encoding
    /// must stay injective for distinct ordered public argument tuples. Module
    /// provenance is diagnostic/reuse data and is deliberately absent from
    /// emitted names; two same-named declarations from different modules
    /// therefore collide explicitly instead of leaking paths into `$defs`.
    /// No encounter suffix or hash is ever appended.
    pub fn public_name(&self) -> String {
        if self.arguments.is_empty() {
            return self.base.clone();
        }
        let mut out = self.base.clone();
        out.push_str("__");
        for (index, arg) in self.arguments.iter().enumerate() {
            if index > 0 {
                out.push(',');
            }
            match arg {
                ArgumentIdentity::Type(inner) => {
                    let text = format!("type:{}", inner.public_name());
                    push_len_string(&mut out, &text);
                }
                ArgumentIdentity::Const(value) => {
                    let text = format!("const:{value}");
                    push_len_string(&mut out, &text);
                }
            }
        }
        out
    }
}

/// Escape one RFC 6901 reference token exactly once.
pub fn escape_pointer_token(token: &str) -> String {
    token.replace('~', "~0").replace('/', "~1")
}

fn definition_ref(name: &str) -> ZerxValue {
    let mut map = Map::new();
    map.insert(
        "$ref",
        ZerxValue::String(format!("#/$defs/{}", escape_pointer_token(name))),
    );
    ZerxValue::Object(map)
}

fn depth_error() -> ZerxError {
    ZerxError::new(
        ErrorCode::PARSE_DEPTH_EXCEEDED,
        format!("schema description nesting exceeds maximum depth of {MAX_PARSE_DEPTH}"),
    )
}

fn collision_error(name: &str, new_origin: String, existing_origin: String) -> ZerxError {
    ZerxError::new(
        ErrorCode::SCHEMA_DEFINITION_COLLISION,
        format!(
            "named definition `{name}` collides: {new_origin} conflicts with {existing_origin}"
        ),
    )
    .received(new_origin)
    .expected(existing_origin)
}

#[derive(Clone)]
struct Registration {
    public_name: String,
}

/// Description context passed to `Describe::describe`.
///
/// It owns deterministic named-definition registration: an identity is
/// reserved before its body is described, so recursive types terminate with a
/// `$ref`, repeated identical identity reuses the definition, and distinct
/// identities claiming the same emitted name produce a structured collision.
#[derive(Default)]
pub struct DescribeContext {
    entries: HashMap<SchemaIdentity, Registration>,
    names: BTreeMap<String, SchemaIdentity>,
    defs: BTreeMap<String, ZerxValue>,
    depth: usize,
}

impl DescribeContext {
    pub fn new() -> Self {
        DescribeContext::default()
    }

    /// Describe a nested type under the shared depth bound. Built-ins and
    /// derived implementations call this at each structural boundary so an
    /// infinitely expanding (unnamed) description fails structurally instead
    /// of exhausting the stack.
    pub fn describe<T: Describe + ?Sized>(&mut self) -> Result<ZerxValue, ZerxError> {
        if self.depth >= MAX_PARSE_DEPTH {
            return Err(depth_error());
        }
        self.depth += 1;
        let result = T::describe(self);
        self.depth -= 1;
        result
    }

    /// Register one named definition. This is the manual-implementation
    /// equivalent of what the derive macro emits: `identity` decides reuse and
    /// collisions, `build` produces the definition body. Returns a `$ref`
    /// schema fragment to the registered public name.
    pub fn register_named<F>(
        &mut self,
        identity: SchemaIdentity,
        build: F,
    ) -> Result<ZerxValue, ZerxError>
    where
        F: FnOnce(&mut DescribeContext) -> Result<ZerxValue, ZerxError>,
    {
        let public_name = identity.public_name();
        if let Some(existing) = self.entries.get(&identity) {
            debug_assert_eq!(existing.public_name, public_name);
            return Ok(definition_ref(&existing.public_name));
        }
        if let Some(existing_identity) = self.names.get(&public_name) {
            let existing_origin = existing_identity.origin();
            return Err(collision_error(
                &public_name,
                identity.origin(),
                existing_origin,
            ));
        }
        let registration = Registration {
            public_name: public_name.clone(),
        };
        self.entries.insert(identity.clone(), registration);
        self.names.insert(public_name.clone(), identity.clone());
        match build(self) {
            Ok(body) => {
                self.defs.insert(public_name.clone(), body);
                Ok(definition_ref(&public_name))
            }
            Err(error) => {
                self.entries.remove(&identity);
                self.names.remove(&public_name);
                Err(error)
            }
        }
    }

    /// Number of currently reserved/completed named definitions.
    pub fn registered_definitions(&self) -> usize {
        self.defs.len()
    }

    /// Assemble the final schema document from a described root.
    pub fn finish(mut self, root: ZerxValue) -> Result<ZerxValue, ZerxError> {
        if self.defs.is_empty() {
            return Ok(root);
        }
        let defs = std::mem::take(&mut self.defs);
        let mut defs_map = Map::new();
        for (name, body) in defs {
            defs_map.insert(name, body);
        }
        match root {
            ZerxValue::Object(mut map) => {
                map.insert("$defs", ZerxValue::Object(defs_map));
                Ok(ZerxValue::Object(map))
            }
            other => Err(ZerxError::new(
                ErrorCode::SCHEMA_DEFINITION_COLLISION,
                format!(
                    "described root must be a schema object, got {}",
                    crate::types::type_tag(&other)
                ),
            )),
        }
    }
}

/// Build the native schema document for a Rust type.
pub fn schema_for<T: Describe + ?Sized>() -> Result<ZerxValue, ZerxError> {
    let mut context = DescribeContext::new();
    let root = context.describe::<T>()?;
    context.finish(root)
}

/// Native description contract.
///
/// `schema_identity` is the stable declaration/builtin identity used for
/// registration and diagnostics. `field_required` and `field_schema` let a
/// named field participate in object description without syntactic detection
/// (`Option<T>` overrides both); the defaults describe a required field using
/// the type's standalone schema.
pub trait Describe {
    /// Produce this type's native schema fragment.
    fn describe(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError>;

    /// Stable structured identity (never derived from `type_name`).
    fn schema_identity() -> SchemaIdentity;

    /// Whether a named field of this type is required in the described object.
    fn field_required() -> bool {
        true
    }

    /// Schema used for a named field of this type. The default is the type's
    /// standalone schema; `Option<T>` returns `T`'s standalone schema.
    fn field_schema(context: &mut DescribeContext) -> Result<ZerxValue, ZerxError> {
        context.describe::<Self>()
    }
}

/// Marker trait for a type that can be both described and converted in both
/// ownership directions. It adds no methods of its own; the derive macro and
/// the hand-written implementations fulfil the three real traits.
pub trait Zerx: Describe + IntoZerx + FromZerx {}

impl<T: Describe + IntoZerx + FromZerx> Zerx for T {}

/// Schema fragment constructors shared with manual implementations.
pub fn string_schema() -> ZerxValue {
    let mut map = Map::new();
    map.insert("type", ZerxValue::String("string".into()));
    ZerxValue::Object(map)
}

pub fn boolean_schema() -> ZerxValue {
    let mut map = Map::new();
    map.insert("type", ZerxValue::String("boolean".into()));
    ZerxValue::Object(map)
}

pub fn null_schema() -> ZerxValue {
    let mut map = Map::new();
    map.insert("type", ZerxValue::String("null".into()));
    ZerxValue::Object(map)
}

pub fn number_schema() -> ZerxValue {
    let mut map = Map::new();
    map.insert("type", ZerxValue::String("number".into()));
    ZerxValue::Object(map)
}

pub fn any_schema() -> ZerxValue {
    ZerxValue::Object(Map::new())
}

pub fn char_schema() -> ZerxValue {
    let mut map = Map::new();
    map.insert("type", ZerxValue::String("string".into()));
    map.insert("minLength", ZerxValue::U64(1));
    map.insert("maxLength", ZerxValue::U64(1));
    ZerxValue::Object(map)
}

pub fn bytes_schema() -> ZerxValue {
    let mut map = Map::new();
    map.insert("type", ZerxValue::String("string".into()));
    map.insert("format", ZerxValue::String("buffer".into()));
    ZerxValue::Object(map)
}

pub fn integer_schema(minimum: ZerxValue, maximum: ZerxValue) -> ZerxValue {
    let mut map = Map::new();
    map.insert("type", ZerxValue::String("integer".into()));
    map.insert("minimum", minimum);
    map.insert("maximum", maximum);
    ZerxValue::Object(map)
}

pub fn array_schema(item: ZerxValue) -> ZerxValue {
    let mut map = Map::new();
    map.insert("type", ZerxValue::String("array".into()));
    map.insert("items", item);
    ZerxValue::Object(map)
}

pub fn unique_array_schema(item: ZerxValue) -> ZerxValue {
    let mut map = Map::new();
    map.insert("type", ZerxValue::String("array".into()));
    map.insert("items", item);
    map.insert("uniqueItems", ZerxValue::Bool(true));
    ZerxValue::Object(map)
}

pub fn fixed_array_schema(items: Vec<ZerxValue>) -> ZerxValue {
    let length = items.len();
    let mut map = Map::new();
    map.insert("type", ZerxValue::String("array".into()));
    if !items.is_empty() {
        map.insert("prefixItems", ZerxValue::Array(items));
    }
    map.insert("items", ZerxValue::Bool(false));
    map.insert("minItems", ZerxValue::U64(length as u64));
    map.insert("maxItems", ZerxValue::U64(length as u64));
    ZerxValue::Object(map)
}

pub fn map_schema(value: ZerxValue) -> ZerxValue {
    let mut map = Map::new();
    map.insert("type", ZerxValue::String("object".into()));
    map.insert("format", ZerxValue::String("record".into()));
    map.insert("properties", ZerxValue::Object(Map::new()));
    map.insert("additionalProperties", value);
    ZerxValue::Object(map)
}

pub fn nullable_schema(inner: ZerxValue) -> ZerxValue {
    let mut map = Map::new();
    map.insert("anyOf", ZerxValue::Array(vec![inner, null_schema()]));
    ZerxValue::Object(map)
}

pub fn object_schema(properties: Vec<(String, ZerxValue)>, required: Vec<String>) -> ZerxValue {
    let mut props = Map::new();
    for (name, schema) in properties {
        props.insert(name, schema);
    }
    let mut map = Map::new();
    map.insert("type", ZerxValue::String("object".into()));
    map.insert("properties", ZerxValue::Object(props));
    if !required.is_empty() {
        map.insert(
            "required",
            ZerxValue::Array(required.into_iter().map(ZerxValue::String).collect()),
        );
    }
    map.insert("additionalProperties", ZerxValue::Bool(false));
    ZerxValue::Object(map)
}

pub fn string_enum_schema(names: Vec<String>) -> ZerxValue {
    let mut map = Map::new();
    map.insert("type", ZerxValue::String("string".into()));
    map.insert(
        "enum",
        ZerxValue::Array(names.into_iter().map(ZerxValue::String).collect()),
    );
    ZerxValue::Object(map)
}

pub fn const_string_schema(name: &str) -> ZerxValue {
    let mut map = Map::new();
    map.insert("type", ZerxValue::String("string".into()));
    map.insert("const", ZerxValue::String(name.to_owned()));
    ZerxValue::Object(map)
}

pub fn union_schema(variants: Vec<ZerxValue>, exclusive: bool) -> ZerxValue {
    let mut map = Map::new();
    let key = if exclusive { "oneOf" } else { "anyOf" };
    map.insert(key, ZerxValue::Array(variants));
    ZerxValue::Object(map)
}

pub fn const_argument<T: Display>(value: T) -> ArgumentIdentity {
    ArgumentIdentity::Const(value.to_string())
}

// Description trait needed by the conversion traits; re-exported from the
// parent module through `crate::native`.
use super::convert::{FromZerx, IntoZerx};
