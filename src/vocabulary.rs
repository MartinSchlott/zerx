// ZerxError is intentionally structured for rich diagnostics; boxing it
// everywhere would worsen ergonomics for callers who always handle the Ok path.
#![allow(clippy::result_large_err)]

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::{ErrorCode, ZerxError, ZerxValue};

// ---------------------------------------------------------------------------
// Open error-code catalogue (no edit to error.rs)
// ---------------------------------------------------------------------------

impl ErrorCode {
    pub const VOCABULARY_UNKNOWN_NAME: ErrorCode = ErrorCode::new("vocabulary_unknown_name");
    pub const VOCABULARY_VIOLATION: ErrorCode = ErrorCode::new("vocabulary_violation");
    pub const VOCABULARY_FORMAT_COLLISION: ErrorCode =
        ErrorCode::new("vocabulary_format_collision");
    pub const FORMAT_MISMATCH: ErrorCode = ErrorCode::new("format_mismatch");
}

/// The type of value a caller-registered format predicate is bound to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FormatBinding {
    String,
    Bytes,
}

impl FormatBinding {
    pub(crate) fn matches_value(self, value: &ZerxValue) -> bool {
        match self {
            FormatBinding::String => matches!(value, ZerxValue::String(_)),
            FormatBinding::Bytes => matches!(value, ZerxValue::Bytes(_)),
        }
    }
}

pub(crate) type FormatCheck = Arc<dyn Fn(&ZerxValue) -> bool + Send + Sync>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BuiltinFormat {
    None,
    Email,
    Uuid,
    Uri,
    Url,
    Float,
    Marker,
}

#[derive(Clone)]
pub(crate) struct FormatEntry {
    pub(crate) binding: Option<FormatBinding>,
    pub(crate) builtin: BuiltinFormat,
    pub(crate) check: Option<FormatCheck>,
}

impl FormatEntry {
    pub(crate) fn applies_to(&self, value: &ZerxValue) -> bool {
        match self.binding {
            Some(binding) => binding.matches_value(value),
            None => false,
        }
    }
}

const T_NULL: u8 = 1 << 0;
const T_BOOL: u8 = 1 << 1;
const T_INTEGER: u8 = 1 << 2;
const T_FLOAT: u8 = 1 << 3;
const T_STRING: u8 = 1 << 4;
const T_BYTES: u8 = 1 << 5;
const T_ARRAY: u8 = 1 << 6;
const T_OBJECT: u8 = 1 << 7;

pub(crate) const ALL_TYPES: u8 = 0xff;

pub(crate) fn type_bit_of_value(value: &ZerxValue) -> u8 {
    match value {
        ZerxValue::Null => T_NULL,
        ZerxValue::Bool(_) => T_BOOL,
        ZerxValue::I64(_) | ZerxValue::U64(_) | ZerxValue::I128(_) | ZerxValue::U128(_) => {
            T_INTEGER
        }
        ZerxValue::F64(_) => T_FLOAT,
        ZerxValue::String(_) => T_STRING,
        ZerxValue::Bytes(_) => T_BYTES,
        ZerxValue::Array(_) => T_ARRAY,
        ZerxValue::Object(_) => T_OBJECT,
    }
}

pub(crate) const TYPE_NULL: u8 = T_NULL;
pub(crate) const TYPE_BOOL: u8 = T_BOOL;
pub(crate) const TYPE_INTEGER: u8 = T_INTEGER;
pub(crate) const TYPE_FLOAT: u8 = T_FLOAT;
pub(crate) const TYPE_STRING: u8 = T_STRING;
pub(crate) const TYPE_BYTES: u8 = T_BYTES;
pub(crate) const TYPE_ARRAY: u8 = T_ARRAY;
pub(crate) const TYPE_OBJECT: u8 = T_OBJECT;

pub(crate) fn type_name_bit(name: &str) -> Option<u8> {
    match name {
        "null" => Some(T_NULL),
        "bool" | "boolean" => Some(T_BOOL),
        "integer" => Some(T_INTEGER),
        "float" => Some(T_FLOAT),
        "number" => Some(T_INTEGER | T_FLOAT),
        "string" => Some(T_STRING),
        "bytes" => Some(T_BYTES),
        "array" => Some(T_ARRAY),
        "object" => Some(T_OBJECT),
        _ => None,
    }
}

pub(crate) const KNOWN_KEYWORDS: &[&str] = &[
    "$schema",
    "$id",
    "$defs",
    "$ref",
    "$anchor",
    "$dynamicRef",
    "$dynamicAnchor",
    "$vocabulary",
    "$comment",
    "type",
    "enum",
    "const",
    "allOf",
    "anyOf",
    "oneOf",
    "not",
    "if",
    "then",
    "else",
    "discriminator",
    "multipleOf",
    "maximum",
    "exclusiveMaximum",
    "minimum",
    "exclusiveMinimum",
    "maxLength",
    "minLength",
    "pattern",
    "maxItems",
    "minItems",
    "uniqueItems",
    "maxContains",
    "minContains",
    "contains",
    "items",
    "prefixItems",
    "unevaluatedItems",
    "maxProperties",
    "minProperties",
    "required",
    "properties",
    "patternProperties",
    "additionalProperties",
    "dependentRequired",
    "dependentSchemas",
    "propertyNames",
    "unevaluatedProperties",
    "format",
    "contentEncoding",
    "contentMediaType",
    "contentSchema",
    "title",
    "description",
    "default",
    "deprecated",
    "readOnly",
    "writeOnly",
    "examples",
];

pub(crate) fn is_known_keyword(name: &str) -> bool {
    KNOWN_KEYWORDS.contains(&name)
}

fn standard_formats() -> HashMap<String, FormatEntry> {
    let mut formats = HashMap::new();
    let marker = |binding| FormatEntry {
        binding,
        builtin: BuiltinFormat::Marker,
        check: None,
    };
    let builtin = |binding, builtin| FormatEntry {
        binding,
        builtin,
        check: None,
    };
    formats.insert("buffer".to_owned(), marker(Some(FormatBinding::Bytes)));
    formats.insert("record".to_owned(), marker(None));
    formats.insert("json".to_owned(), marker(None));
    formats.insert("jsonschema".to_owned(), marker(None));
    formats.insert("float".to_owned(), builtin(None, BuiltinFormat::Float));
    formats.insert(
        "uri".to_owned(),
        builtin(Some(FormatBinding::String), BuiltinFormat::Uri),
    );
    formats.insert(
        "url".to_owned(),
        builtin(Some(FormatBinding::String), BuiltinFormat::Url),
    );
    formats.insert(
        "email".to_owned(),
        builtin(Some(FormatBinding::String), BuiltinFormat::Email),
    );
    formats.insert(
        "uuid".to_owned(),
        builtin(Some(FormatBinding::String), BuiltinFormat::Uuid),
    );
    for annotation in [
        "date-time",
        "date",
        "time",
        "duration",
        "idn-email",
        "hostname",
        "idn-hostname",
        "ipv4",
        "ipv6",
        "uri-reference",
        "iri",
        "iri-reference",
        "uri-template",
        "json-pointer",
        "relative-json-pointer",
        "regex",
    ] {
        formats.insert(annotation.to_owned(), builtin(None, BuiltinFormat::None));
    }
    formats
}

struct VocabInner {
    types: u8,
    keywords: HashSet<String>,
    formats: HashMap<String, FormatEntry>,
    /// Every format name that has ever had a meaning in this vocabulary. A
    /// restricted view keeps the namespace so a later `with_format` cannot
    /// reuse a removed built-in name and a second restriction still recognizes
    /// the name as known.
    known_formats: HashSet<String>,
    keywords_unrestricted: bool,
    formats_unrestricted: bool,
}

/// An immutable schema vocabulary. Clones share the same definition; every
/// restricting or extending method consumes the value and returns a fresh one.
#[derive(Clone)]
pub struct Vocabulary {
    inner: Arc<VocabInner>,
}

impl std::fmt::Debug for Vocabulary {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Vocabulary")
            .field("types", &self.inner.types)
            .field("keywords", &self.inner.keywords.len())
            .field("formats", &self.inner.formats.keys().collect::<Vec<_>>())
            .finish()
    }
}

impl Vocabulary {
    pub fn standard() -> Vocabulary {
        let formats = standard_formats();
        let known_formats = formats.keys().cloned().collect();
        Vocabulary {
            inner: Arc::new(VocabInner {
                types: ALL_TYPES,
                keywords: KNOWN_KEYWORDS.iter().map(|s| (*s).to_owned()).collect(),
                formats,
                known_formats,
                keywords_unrestricted: true,
                formats_unrestricted: true,
            }),
        }
    }

    pub fn restrict_types<I, S>(self, names: I) -> Result<Self, ZerxError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut requested = 0u8;
        for name in names {
            let name = name.as_ref();
            let bit = type_name_bit(name).ok_or_else(|| {
                ZerxError::new(
                    ErrorCode::VOCABULARY_UNKNOWN_NAME,
                    format!("unknown vocabulary type name `{name}`"),
                )
            })?;
            requested |= bit;
        }
        let types = self.inner.types & requested;
        let mut inner = VocabInner {
            types,
            keywords: self.inner.keywords.clone(),
            formats: self.inner.formats.clone(),
            known_formats: self.inner.known_formats.clone(),
            keywords_unrestricted: self.inner.keywords_unrestricted,
            formats_unrestricted: self.inner.formats_unrestricted,
        };
        // Keep the immutable-value contract explicit even though the fields
        // are owned here; a later extension must not mutate a shared parent.
        inner.types = types;
        Ok(Vocabulary {
            inner: Arc::new(inner),
        })
    }

    pub fn restrict_keywords<I, S>(self, names: I) -> Result<Self, ZerxError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut requested = HashSet::new();
        for name in names {
            let name = name.as_ref();
            if !is_known_keyword(name) {
                return Err(ZerxError::new(
                    ErrorCode::VOCABULARY_UNKNOWN_NAME,
                    format!("unknown vocabulary keyword name `{name}`"),
                ));
            }
            requested.insert(name.to_owned());
        }
        let keywords = self
            .inner
            .keywords
            .intersection(&requested)
            .cloned()
            .collect();
        Ok(Vocabulary {
            inner: Arc::new(VocabInner {
                types: self.inner.types,
                keywords,
                formats: self.inner.formats.clone(),
                known_formats: self.inner.known_formats.clone(),
                keywords_unrestricted: false,
                formats_unrestricted: self.inner.formats_unrestricted,
            }),
        })
    }

    pub fn restrict_formats<I, S>(self, names: I) -> Result<Self, ZerxError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut requested = HashSet::new();
        for name in names {
            let name = name.as_ref();
            if !self.inner.known_formats.contains(name) {
                return Err(ZerxError::new(
                    ErrorCode::VOCABULARY_UNKNOWN_NAME,
                    format!("unknown vocabulary format name `{name}`"),
                ));
            }
            requested.insert(name.to_owned());
        }
        let formats = self
            .inner
            .formats
            .iter()
            .filter(|(name, _)| requested.contains(*name))
            .map(|(name, entry)| (name.clone(), entry.clone()))
            .collect();
        Ok(Vocabulary {
            inner: Arc::new(VocabInner {
                types: self.inner.types,
                keywords: self.inner.keywords.clone(),
                formats,
                known_formats: self.inner.known_formats.clone(),
                keywords_unrestricted: self.inner.keywords_unrestricted,
                formats_unrestricted: false,
            }),
        })
    }

    pub fn with_format(
        self,
        name: impl Into<String>,
        binding: FormatBinding,
        check: impl Fn(&ZerxValue) -> bool + Send + Sync + 'static,
    ) -> Result<Self, ZerxError> {
        let name = name.into();
        if name.is_empty() {
            return Err(ZerxError::new(
                ErrorCode::VOCABULARY_UNKNOWN_NAME,
                "format name must not be empty",
            ));
        }
        if self.inner.known_formats.contains(&name) {
            return Err(ZerxError::new(
                ErrorCode::VOCABULARY_FORMAT_COLLISION,
                format!("format `{name}` already has a registered meaning"),
            ));
        }
        let mut formats = self.inner.formats.clone();
        formats.insert(
            name.clone(),
            FormatEntry {
                binding: Some(binding),
                builtin: BuiltinFormat::None,
                check: Some(Arc::new(check)),
            },
        );
        let mut known_formats = self.inner.known_formats.clone();
        known_formats.insert(name);
        Ok(Vocabulary {
            inner: Arc::new(VocabInner {
                types: self.inner.types,
                keywords: self.inner.keywords.clone(),
                formats,
                known_formats,
                keywords_unrestricted: self.inner.keywords_unrestricted,
                formats_unrestricted: self.inner.formats_unrestricted,
            }),
        })
    }

    pub(crate) fn admitted_types(&self) -> u8 {
        self.inner.types
    }

    pub(crate) fn allows_type(&self, bit: u8) -> bool {
        self.inner.types & bit == bit
    }

    pub(crate) fn allows_value_type(&self, value: &ZerxValue) -> bool {
        let bit = type_bit_of_value(value);
        self.inner.types & bit != 0
    }

    pub(crate) fn allows_keyword(&self, keyword: &str) -> bool {
        if self.inner.keywords_unrestricted {
            return true;
        }
        if let Some(suffix) = keyword.strip_prefix("x-") {
            if is_known_keyword(suffix) {
                return self.inner.keywords.contains(suffix);
            }
            return true;
        }
        self.inner.keywords.contains(keyword)
    }

    pub(crate) fn allows_format(&self, name: &str) -> bool {
        self.inner.formats_unrestricted || self.inner.formats.contains_key(name)
    }

    pub(crate) fn format_entry(&self, name: &str) -> Option<&FormatEntry> {
        self.inner.formats.get(name)
    }

    /// Vocabulary-visible name of a type bit, for diagnostics.
    pub(crate) fn describe_type_bit(bit: u8) -> &'static str {
        match bit {
            T_NULL => "null",
            T_BOOL => "boolean",
            T_INTEGER => "integer",
            T_FLOAT => "float",
            T_STRING => "string",
            T_BYTES => "bytes",
            T_ARRAY => "array",
            T_OBJECT => "object",
            _ => "number",
        }
    }
}
