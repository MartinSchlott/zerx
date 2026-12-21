//! Derive macro for zerx's native `Describe`, `IntoZerx`, `ToZerx` and
//! `FromZerx` traits. All generated paths use `::zerx`; consumers that rename
//! the dependency must provide a `zerx` alias. The macro itself has no zerx
//! dependency; it only emits code against the public native contract.

use std::collections::HashSet;

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{quote, ToTokens};
use syn::spanned::Spanned;
use syn::{
    parse_macro_input, Attribute, Data, DataEnum, DataStruct, DeriveInput, Error, Fields, Generics,
    Ident, Index, LitStr, Path, Result, Token, Type, Variant, WherePredicate,
};

#[proc_macro_derive(Zerx, attributes(zerx))]
pub fn derive_zerx(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    match expand(&input) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

// ---------------------------------------------------------------------------
// Rename rules
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RenameAll {
    SnakeCase,
    CamelCase,
    PascalCase,
    ScreamingSnakeCase,
    KebabCase,
    Lowercase,
    Uppercase,
}

impl RenameAll {
    fn parse(text: &str, span: Span) -> Result<Self> {
        match text {
            "snake_case" => Ok(RenameAll::SnakeCase),
            "camelCase" => Ok(RenameAll::CamelCase),
            "PascalCase" => Ok(RenameAll::PascalCase),
            "SCREAMING_SNAKE_CASE" => Ok(RenameAll::ScreamingSnakeCase),
            "kebab-case" => Ok(RenameAll::KebabCase),
            "lowercase" => Ok(RenameAll::Lowercase),
            "UPPERCASE" => Ok(RenameAll::Uppercase),
            other => Err(Error::new(
                span,
                format!(
                    "unsupported rename_all spelling `{other}`; expected one of snake_case, camelCase, PascalCase, SCREAMING_SNAKE_CASE, kebab-case, lowercase, UPPERCASE"
                ),
            )),
        }
    }

    fn apply(self, input: &str) -> String {
        let words = split_ascii_words(input);
        match self {
            RenameAll::SnakeCase => words
                .iter()
                .map(|word| word.to_ascii_lowercase())
                .collect::<Vec<_>>()
                .join("_"),
            RenameAll::ScreamingSnakeCase => words
                .iter()
                .map(|word| word.to_ascii_uppercase())
                .collect::<Vec<_>>()
                .join("_"),
            RenameAll::KebabCase => words
                .iter()
                .map(|word| word.to_ascii_lowercase())
                .collect::<Vec<_>>()
                .join("-"),
            RenameAll::PascalCase => words
                .iter()
                .map(|word| capitalize(word))
                .collect::<Vec<_>>()
                .join(""),
            RenameAll::CamelCase => words
                .iter()
                .enumerate()
                .map(|(index, word)| {
                    if index == 0 {
                        word.to_ascii_lowercase()
                    } else {
                        capitalize(word)
                    }
                })
                .collect::<Vec<_>>()
                .join(""),
            RenameAll::Lowercase => words
                .iter()
                .map(|word| word.to_ascii_lowercase())
                .collect::<Vec<_>>()
                .join(""),
            RenameAll::Uppercase => words
                .iter()
                .map(|word| word.to_ascii_uppercase())
                .collect::<Vec<_>>()
                .join(""),
        }
    }
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => {
            let mut out = String::new();
            out.push(first.to_ascii_uppercase());
            out.push_str(&chars.as_str().to_ascii_lowercase());
            out
        }
        None => String::new(),
    }
}

/// ASCII word splitter shared by every rename rule.
///
/// Boundaries are inserted before an uppercase letter that follows a
/// lowercase letter or a digit, and at the acronym/downcase boundary
/// (`HTTPServer` → `HTTP`, `Server`). Digits stay attached to the word they
/// follow (`field2Name` → `field2`, `Name`), so `snake_case` gives
/// `field2_name` and `camelCase` gives `field2Name`. Underscores separate.
fn split_ascii_words(input: &str) -> Vec<String> {
    let chars: Vec<char> = input.chars().collect();
    let mut words = Vec::new();
    let mut current = String::new();
    for (index, &ch) in chars.iter().enumerate() {
        if ch == '_' || ch == '-' || ch == ' ' {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            continue;
        }
        let previous = if index == 0 {
            None
        } else {
            Some(chars[index - 1])
        };
        let next = chars.get(index + 1).copied();
        let boundary = match previous {
            Some(prev) if !current.is_empty() && ch.is_ascii_uppercase() => {
                prev.is_ascii_lowercase()
                    || prev.is_ascii_digit()
                    || (prev.is_ascii_uppercase()
                        && next.is_some_and(|next| next.is_ascii_lowercase()))
            }
            _ => false,
        };
        if boundary && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        current.push(ch);
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

// ---------------------------------------------------------------------------
// Attribute parsing
// ---------------------------------------------------------------------------

#[derive(Default)]
struct RawOptions {
    name: Option<(String, Span)>,
    rename: Option<(String, Span)>,
    rename_all: Option<(String, Span)>,
    tag: Option<(String, Span)>,
    skip: Option<Span>,
    serde: Option<Span>,
    schema: Option<(Path, Span)>,
}

fn set_string_option(
    slot: &mut Option<(String, Span)>,
    value: String,
    option: &str,
    span: Span,
) -> Result<()> {
    if slot.is_some() {
        return Err(Error::new(
            span,
            format!("duplicate zerx option `{option}`"),
        ));
    }
    if value.is_empty() {
        return Err(Error::new(
            span,
            format!("zerx option `{option}` must not be empty"),
        ));
    }
    *slot = Some((value, span));
    Ok(())
}

impl RawOptions {
    fn parse_attrs(attrs: &[Attribute]) -> Result<Self> {
        let mut raw = RawOptions::default();
        for attr in attrs {
            if !attr.path().is_ident("zerx") {
                continue;
            }
            attr.parse_nested_meta(|meta| {
                let span = meta.path.span();
                let Some(ident) = meta.path.get_ident() else {
                    return Err(meta.error("zerx options must be plain identifiers"));
                };
                match ident.to_string().as_str() {
                    "name" | "rename" | "rename_all" | "tag" => {
                        let option = ident.to_string();
                        let value = meta.value()?;
                        let literal: LitStr = value.parse()?;
                        let text = literal.value();
                        let value_span = literal.span();
                        match option.as_str() {
                            "name" => set_string_option(&mut raw.name, text, "name", value_span)?,
                            "rename" => {
                                set_string_option(&mut raw.rename, text, "rename", value_span)?
                            }
                            "rename_all" => set_string_option(
                                &mut raw.rename_all,
                                text,
                                "rename_all",
                                value_span,
                            )?,
                            "tag" => set_string_option(&mut raw.tag, text, "tag", value_span)?,
                            _ => unreachable!(),
                        }
                    }
                    "skip" => {
                        if meta.input.peek(Token![=]) {
                            return Err(meta.error("zerx option `skip` does not take a value"));
                        }
                        if raw.skip.is_some() {
                            return Err(Error::new(span, "duplicate zerx option `skip`"));
                        }
                        raw.skip = Some(span);
                    }
                    "serde" => {
                        if meta.input.peek(Token![=]) {
                            return Err(meta.error("zerx option `serde` does not take a value"));
                        }
                        if raw.serde.is_some() {
                            return Err(Error::new(span, "duplicate zerx option `serde`"));
                        }
                        raw.serde = Some(span);
                    }
                    "schema" => {
                        if raw.schema.is_some() {
                            return Err(Error::new(span, "duplicate zerx option `schema`"));
                        }
                        let value = meta.value()?;
                        let path: Path = value.parse()?;
                        raw.schema = Some((path, span));
                    }
                    other => {
                        return Err(meta.error(format!("unknown zerx option `{other}`")));
                    }
                }
                Ok(())
            })?;
        }
        Ok(raw)
    }

    fn reject(slot: &Option<(String, Span)>, option: &str, target: &str) -> Result<()> {
        if let Some((_, span)) = slot {
            return Err(Error::new(
                *span,
                format!("zerx option `{option}` is not valid on {target}"),
            ));
        }
        Ok(())
    }

    fn reject_flag(slot: &Option<Span>, option: &str, target: &str) -> Result<()> {
        if let Some(span) = slot {
            return Err(Error::new(
                *span,
                format!("zerx option `{option}` is not valid on {target}"),
            ));
        }
        Ok(())
    }

    fn validate_struct_container(&self) -> Result<()> {
        Self::reject(&self.rename, "rename", "a struct container")?;
        Self::reject(&self.tag, "tag", "a struct container")?;
        Self::reject_flag(&self.skip, "skip", "a struct container")?;
        Self::reject_flag(&self.serde, "serde", "a struct container")?;
        if let Some((_, span)) = &self.schema {
            return Err(Error::new(
                *span,
                "zerx option `schema` is not valid on a struct container",
            ));
        }
        if let Some((_, span)) = &self.rename_all {
            let _ = span;
        }
        Ok(())
    }

    fn validate_enum_container(&self) -> Result<()> {
        Self::reject(&self.rename, "rename", "an enum container")?;
        Self::reject_flag(&self.skip, "skip", "an enum container")?;
        Self::reject_flag(&self.serde, "serde", "an enum container")?;
        if let Some((_, span)) = &self.schema {
            return Err(Error::new(
                *span,
                "zerx option `schema` is not valid on an enum container",
            ));
        }
        Ok(())
    }

    fn validate_field(&self, unnamed: bool) -> Result<()> {
        Self::reject(&self.name, "name", "a field")?;
        Self::reject(&self.tag, "tag", "a field")?;
        Self::reject(&self.rename_all, "rename_all", "a field")?;
        if unnamed {
            if let Some((_, span)) = &self.rename {
                return Err(Error::new(
                    *span,
                    "zerx option `rename` is not valid on an unnamed field",
                ));
            }
        }
        match (&self.serde, &self.schema) {
            (Some(_), None) => {
                return Err(Error::new(
                    self.serde.expect("present"),
                    "adapter field requires `#[zerx(serde, schema = path)]` with an explicit schema",
                ));
            }
            (None, Some((_, span))) => {
                return Err(Error::new(
                    *span,
                    "zerx option `schema` requires the `serde` adapter flag",
                ));
            }
            _ => {}
        }
        if self.skip.is_some() {
            if let Some(serde_span) = self.serde {
                return Err(Error::new(
                    serde_span,
                    "zerx `serde` adapter cannot be combined with `skip`",
                ));
            }
        }
        Ok(())
    }

    fn validate_variant(&self) -> Result<()> {
        Self::reject(&self.name, "name", "a variant")?;
        Self::reject(&self.tag, "tag", "a variant")?;
        Self::reject(&self.rename_all, "rename_all", "a variant")?;
        Self::reject_flag(&self.serde, "serde", "a variant")?;
        if let Some((_, span)) = &self.schema {
            return Err(Error::new(
                *span,
                "zerx option `schema` is not valid on a variant",
            ));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Model
// ---------------------------------------------------------------------------

struct Container {
    name: Option<String>,
    rename_all: Option<RenameAll>,
    tag: Option<String>,
}

#[derive(Clone)]
struct FieldModel {
    ident: Option<Ident>,
    ty: Type,
    wire: String,
    skip: bool,
    adapter: Option<Path>,
    span: Span,
    original_index: usize,
}

impl FieldModel {
    fn index(&self) -> Index {
        Index {
            index: self.original_index as u32,
            span: self.span,
        }
    }

    fn access_expr(&self) -> TokenStream2 {
        match &self.ident {
            Some(ident) => quote!(self.#ident),
            None => {
                let index = self.index();
                quote!(self.#index)
            }
        }
    }
}

enum VariantKind {
    Unit,
    Newtype(Box<FieldModel>),
    Tuple(Vec<FieldModel>),
    Named(Vec<FieldModel>),
}

struct VariantModel {
    ident: Ident,
    wire: String,
    skip: bool,
    kind: VariantKind,
    span: Span,
}

impl VariantModel {
    fn active_fields(&self) -> Vec<&FieldModel> {
        match &self.kind {
            VariantKind::Unit => Vec::new(),
            VariantKind::Newtype(field) => vec![field],
            VariantKind::Tuple(fields) | VariantKind::Named(fields) => {
                fields.iter().filter(|field| !field.skip).collect()
            }
        }
    }

    fn all_fields(&self) -> Vec<&FieldModel> {
        match &self.kind {
            VariantKind::Unit => Vec::new(),
            VariantKind::Newtype(field) => vec![field],
            VariantKind::Tuple(fields) | VariantKind::Named(fields) => fields.iter().collect(),
        }
    }
}

enum Shape {
    Unit,
    Newtype(Box<FieldModel>),
    Tuple(Vec<FieldModel>),
    Named(Vec<FieldModel>),
}

struct EnumModel {
    variants: Vec<VariantModel>,
    unit_only_strings: bool,
    internal_tag: Option<String>,
}

struct Model {
    ident: Ident,
    generics: Generics,
    container: Container,
    shape: Shape,
    enum_model: Option<EnumModel>,
}

fn variant_pattern(ident: &Ident, kind: &VariantKind) -> TokenStream2 {
    match kind {
        VariantKind::Unit => quote!(Self::#ident),
        VariantKind::Newtype(_) | VariantKind::Tuple(_) => quote!(Self::#ident(..)),
        VariantKind::Named(_) => quote!(Self::#ident { .. }),
    }
}

fn ident_wire_name(ident: &Ident) -> String {
    let text = ident.to_string();
    text.strip_prefix("r#").unwrap_or(&text).to_owned()
}

fn parse_fields(
    fields: &Fields,
    rename_all: Option<RenameAll>,
    target: &str,
) -> Result<(Option<FieldModel>, Vec<FieldModel>, bool)> {
    match fields {
        Fields::Unit => Ok((None, Vec::new(), false)),
        Fields::Unnamed(unnamed) => {
            let mut models = Vec::new();
            for (index, field) in unnamed.unnamed.iter().enumerate() {
                let raw = RawOptions::parse_attrs(&field.attrs)?;
                raw.validate_field(true)?;
                models.push(FieldModel {
                    ident: None,
                    ty: field.ty.clone(),
                    wire: index.to_string(),
                    skip: raw.skip.is_some(),
                    adapter: raw.schema.map(|(path, _)| path),
                    span: field.span(),
                    original_index: index,
                });
            }
            Ok((None, models, true))
        }
        Fields::Named(named) => {
            let mut models = Vec::new();
            let mut seen = HashSet::new();
            for (index, field) in named.named.iter().enumerate() {
                let raw = RawOptions::parse_attrs(&field.attrs)?;
                raw.validate_field(false)?;
                let ident = field.ident.clone().expect("named field has ident");
                let wire = match &raw.rename {
                    Some((rename, _)) => rename.clone(),
                    None => {
                        let base = ident_wire_name(&ident);
                        match rename_all {
                            Some(rule) => rule.apply(&base),
                            None => base,
                        }
                    }
                };
                if !seen.insert(wire.clone()) {
                    return Err(Error::new(
                        ident.span(),
                        format!("duplicate {target} name `{wire}` after renaming"),
                    ));
                }
                models.push(FieldModel {
                    ident: Some(ident),
                    ty: field.ty.clone(),
                    wire,
                    skip: raw.skip.is_some(),
                    adapter: raw.schema.map(|(path, _)| path),
                    span: field.span(),
                    original_index: index,
                });
            }
            Ok((None, models, false))
        }
    }
}

fn parse_model(input: &DeriveInput) -> Result<Model> {
    let container_raw = RawOptions::parse_attrs(&input.attrs)?;
    let container = Container {
        name: container_raw.name.as_ref().map(|(value, _)| value.clone()),
        rename_all: match &container_raw.rename_all {
            Some((value, span)) => Some(RenameAll::parse(value, *span)?),
            None => None,
        },
        tag: container_raw.tag.as_ref().map(|(value, _)| value.clone()),
    };
    match &input.data {
        Data::Struct(data) => {
            container_raw.validate_struct_container()?;
            let shape = parse_struct_shape(data, container.rename_all)?;
            Ok(Model {
                ident: input.ident.clone(),
                generics: input.generics.clone(),
                container,
                shape,
                enum_model: None,
            })
        }
        Data::Enum(data) => {
            container_raw.validate_enum_container()?;
            let enum_model =
                parse_enum_model(data, container.rename_all, container.tag.as_deref())?;
            Ok(Model {
                ident: input.ident.clone(),
                generics: input.generics.clone(),
                container,
                shape: Shape::Unit,
                enum_model: Some(enum_model),
            })
        }
        Data::Union(_) => Err(Error::new(
            input.ident.span(),
            "zerx derive does not support union types",
        )),
    }
}

fn parse_struct_shape(data: &DataStruct, rename_all: Option<RenameAll>) -> Result<Shape> {
    match &data.fields {
        Fields::Unit => Ok(Shape::Unit),
        Fields::Unnamed(unnamed) => {
            let (_, fields, _) = parse_fields(&data.fields, rename_all, "field")?;
            let active: Vec<&FieldModel> = fields.iter().filter(|field| !field.skip).collect();
            if unnamed.unnamed.len() == 1 && active.len() == 1 {
                Ok(Shape::Newtype(Box::new(active[0].clone())))
            } else {
                Ok(Shape::Tuple(fields))
            }
        }
        Fields::Named(_) => {
            let (_, fields, _) = parse_fields(&data.fields, rename_all, "field")?;
            Ok(Shape::Named(fields))
        }
    }
}

fn parse_variant(variant: &Variant, rename_all: Option<RenameAll>) -> Result<VariantModel> {
    let raw = RawOptions::parse_attrs(&variant.attrs)?;
    raw.validate_variant()?;
    let base = ident_wire_name(&variant.ident);
    let wire = match &raw.rename {
        Some((rename, _)) => rename.clone(),
        None => match rename_all {
            Some(rule) => rule.apply(&base),
            None => base,
        },
    };
    let skip = raw.skip.is_some();
    let kind = match &variant.fields {
        Fields::Unit => VariantKind::Unit,
        Fields::Unnamed(_) => {
            let (_, fields, _) = parse_fields(&variant.fields, None, "field")?;
            if fields.len() == 1 {
                VariantKind::Newtype(Box::new(fields.into_iter().next().expect("one field")))
            } else {
                VariantKind::Tuple(fields)
            }
        }
        Fields::Named(_) => {
            let (_, fields, _) = parse_fields(&variant.fields, None, "field")?;
            VariantKind::Named(fields)
        }
    };
    Ok(VariantModel {
        ident: variant.ident.clone(),
        wire,
        skip,
        kind,
        span: variant.ident.span(),
    })
}

fn parse_enum_model(
    data: &DataEnum,
    rename_all: Option<RenameAll>,
    tag: Option<&str>,
) -> Result<EnumModel> {
    if data.variants.is_empty() {
        return Err(Error::new(
            Span::call_site(),
            "zerx enum must declare at least one variant",
        ));
    }
    let mut variants = Vec::new();
    let mut seen = HashSet::new();
    for variant in &data.variants {
        let model = parse_variant(variant, rename_all)?;
        if !seen.insert(model.wire.clone()) {
            return Err(Error::new(
                model.span,
                format!("duplicate variant name `{}` after renaming", model.wire),
            ));
        }
        variants.push(model);
    }
    let active: Vec<&VariantModel> = variants.iter().filter(|variant| !variant.skip).collect();
    if active.is_empty() {
        return Err(Error::new(
            Span::call_site(),
            "all enum variants are skipped; at least one convertible variant is required",
        ));
    }
    if let Some(tag) = tag {
        for variant in &active {
            match &variant.kind {
                VariantKind::Unit => {}
                VariantKind::Named(fields) => {
                    for field in fields.iter().filter(|field| !field.skip) {
                        if field.wire == tag {
                            return Err(Error::new(
                                field.span,
                                format!(
                                    "field name `{}` collides with internal tag property `{tag}`",
                                    field.wire
                                ),
                            ));
                        }
                    }
                }
                VariantKind::Newtype(_) | VariantKind::Tuple(_) => {
                    return Err(Error::new(
                        variant.span,
                        "internally tagged enum supports only unit and named-field variants",
                    ));
                }
            }
        }
    }
    let unit_only_strings = tag.is_none()
        && active
            .iter()
            .all(|variant| matches!(variant.kind, VariantKind::Unit));
    Ok(EnumModel {
        variants,
        unit_only_strings,
        internal_tag: tag.map(str::to_owned),
    })
}

// ---------------------------------------------------------------------------
// Generic bounds and identity
// ---------------------------------------------------------------------------

fn add_predicate(
    generics: &mut Generics,
    seen: &mut HashSet<String>,
    ty: &Type,
    bound: &TokenStream2,
) {
    let key = format!("{} : {}", quote!(#ty), quote!(#bound));
    if !seen.insert(key) {
        return;
    }
    let predicate: WherePredicate =
        syn::parse2(quote!(#ty: #bound)).expect("valid where predicate");
    generics.make_where_clause().predicates.push(predicate);
}

fn collect_identifiers(tokens: TokenStream2, names: &HashSet<String>, found: &mut HashSet<String>) {
    for token in tokens {
        match token {
            proc_macro2::TokenTree::Ident(ident) => {
                let text = ident.to_string();
                if names.contains(&text) {
                    found.insert(text);
                }
            }
            proc_macro2::TokenTree::Group(group) => {
                collect_identifiers(group.stream(), names, found);
            }
            _ => {}
        }
    }
}

fn used_type_params(model: &Model, ty: &Type) -> Vec<Ident> {
    let mut param_names = HashSet::new();
    let mut ordered = Vec::new();
    for param in &model.generics.params {
        if let syn::GenericParam::Type(type_param) = param {
            param_names.insert(type_param.ident.to_string());
            ordered.push(type_param.ident.clone());
        }
    }
    let mut found = HashSet::new();
    collect_identifiers(ty.to_token_stream(), &param_names, &mut found);
    ordered
        .into_iter()
        .filter(|ident| found.contains(&ident.to_string()))
        .collect()
}

fn tokens_contain_lifetime(tokens: TokenStream2) -> bool {
    for token in tokens {
        match token {
            proc_macro2::TokenTree::Punct(punct) if punct.as_char() == '\'' => return true,
            proc_macro2::TokenTree::Group(group) if tokens_contain_lifetime(group.stream()) => {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn type_contains_lifetime(ty: &Type) -> bool {
    tokens_contain_lifetime(ty.to_token_stream())
}

fn add_field_trait_bound(
    generics: &mut Generics,
    seen: &mut HashSet<String>,
    model: &Model,
    ty: &Type,
    bound: &TokenStream2,
) {
    // Lifetime-bearing field types get a direct predicate so borrowed fields
    // conditionally participate (for example `&'a str` cannot implement an
    // owned `FromZerx`, and the unsatisfied predicate suppresses that impl).
    // Concrete self-recursive fields must not gain a predicate: it would make
    // trait solving re-enter the very impl being checked. Generic fields are
    // bounded through their participating type parameters instead.
    if type_contains_lifetime(ty) {
        add_predicate(generics, seen, ty, bound);
        return;
    }
    for param in used_type_params(model, ty) {
        let param_type: Type = syn::parse_quote!(#param);
        add_predicate(generics, seen, &param_type, bound);
    }
}

fn active_struct_fields(shape: &Shape) -> Vec<&FieldModel> {
    match shape {
        Shape::Unit => Vec::new(),
        Shape::Newtype(field) => {
            if field.skip {
                Vec::new()
            } else {
                vec![field]
            }
        }
        Shape::Tuple(fields) | Shape::Named(fields) => {
            fields.iter().filter(|field| !field.skip).collect()
        }
    }
}

fn all_struct_fields(shape: &Shape) -> Vec<&FieldModel> {
    match shape {
        Shape::Unit => Vec::new(),
        Shape::Newtype(field) => vec![field],
        Shape::Tuple(fields) | Shape::Named(fields) => fields.iter().collect(),
    }
}

fn model_active_fields(model: &Model) -> Vec<&FieldModel> {
    if let Some(enum_model) = &model.enum_model {
        let mut fields = Vec::new();
        for variant in &enum_model.variants {
            if variant.skip {
                continue;
            }
            fields.extend(variant.active_fields());
        }
        fields
    } else {
        active_struct_fields(&model.shape)
    }
}

fn model_skipped_fields(model: &Model) -> Vec<&FieldModel> {
    if let Some(enum_model) = &model.enum_model {
        let mut fields = Vec::new();
        for variant in &enum_model.variants {
            if variant.skip {
                continue;
            }
            fields.extend(variant.all_fields().into_iter().filter(|field| field.skip));
        }
        fields
    } else {
        all_struct_fields(&model.shape)
            .into_iter()
            .filter(|field| field.skip)
            .collect()
    }
}

fn identity_expression(model: &Model) -> TokenStream2 {
    let ident_text = model.ident.to_string();
    let mut statements = Vec::new();
    statements.push(quote! {
        let mut identity = ::zerx::SchemaIdentity::declaration(module_path!(), #ident_text);
    });
    if let Some(explicit) = &model.container.name {
        statements.push(quote! {
            identity = identity.with_explicit_name(#explicit);
        });
    }
    for param in &model.generics.params {
        match param {
            syn::GenericParam::Type(type_param) => {
                let param_ident = &type_param.ident;
                statements.push(quote! {
                    identity = identity.with_type_argument::<#param_ident>();
                });
            }
            syn::GenericParam::Const(const_param) => {
                let param_ident = &const_param.ident;
                statements.push(quote! {
                    identity = identity.with_const_argument(format!("{}", #param_ident));
                });
            }
            syn::GenericParam::Lifetime(_) => {}
        }
    }
    quote! {{
        #(#statements)*
        identity
    }}
}

// ---------------------------------------------------------------------------
// Schema description generation
// ---------------------------------------------------------------------------

fn field_schema_expr(field: &FieldModel) -> TokenStream2 {
    match &field.adapter {
        Some(path) => quote! { (#path)(ctx)? },
        None => {
            let ty = &field.ty;
            quote! { <#ty as ::zerx::Describe>::field_schema(ctx)? }
        }
    }
}

fn field_schema_expr_standalone(field: &FieldModel) -> TokenStream2 {
    match &field.adapter {
        Some(path) => quote! { (#path)(ctx)? },
        None => {
            let ty = &field.ty;
            quote! { ctx.describe::<#ty>()? }
        }
    }
}

fn field_required_condition(field: &FieldModel) -> TokenStream2 {
    if field.adapter.is_some() {
        quote! { true }
    } else {
        let ty = &field.ty;
        quote! { <#ty as ::zerx::Describe>::field_required() }
    }
}

fn named_object_body(fields: &[FieldModel], include_tag: Option<(&str, &str)>) -> TokenStream2 {
    let mut statements = Vec::new();
    statements.push(quote! {
        let mut properties: Vec<(::std::string::String, ::zerx::ZerxValue)> = Vec::new();
        let mut required: Vec<::std::string::String> = Vec::new();
    });
    if let Some((tag, value)) = include_tag {
        statements.push(quote! {
            properties.push((#tag.to_owned(), ::zerx::const_string_schema(#value)));
            required.push(#tag.to_owned());
        });
    }
    for field in fields.iter().filter(|field| !field.skip) {
        let wire = &field.wire;
        let schema_expr = field_schema_expr(field);
        let required = field_required_condition(field);
        statements.push(quote! {
            properties.push((#wire.to_owned(), #schema_expr));
            if #required {
                required.push(#wire.to_owned());
            }
        });
    }
    quote! {{
        #(#statements)*
        Ok(::zerx::object_schema(properties, required))
    }}
}

fn fixed_array_items(fields: &[&FieldModel]) -> TokenStream2 {
    let mut pushes = Vec::new();
    for field in fields {
        let schema_expr = field_schema_expr_standalone(field);
        pushes.push(quote! {
            items.push(#schema_expr);
        });
    }
    quote! {{
        let mut items: Vec<::zerx::ZerxValue> = Vec::new();
        #(#pushes)*
        Ok(::zerx::fixed_array_schema(items))
    }}
}

fn describe_body(model: &Model) -> TokenStream2 {
    if let Some(enum_model) = &model.enum_model {
        return describe_enum_body(enum_model);
    }
    match &model.shape {
        Shape::Unit => quote! { Ok(::zerx::null_schema()) },
        Shape::Newtype(field) => match &field.adapter {
            Some(path) => quote! { (#path)(ctx) },
            None => {
                let ty = &field.ty;
                quote! { ctx.describe::<#ty>() }
            }
        },
        Shape::Tuple(fields) => {
            let active: Vec<&FieldModel> = fields.iter().filter(|field| !field.skip).collect();
            fixed_array_items(&active)
        }
        Shape::Named(fields) => named_object_body(fields, None),
    }
}

fn describe_enum_body(enum_model: &EnumModel) -> TokenStream2 {
    if enum_model.unit_only_strings {
        let names: Vec<&str> = enum_model
            .variants
            .iter()
            .filter(|variant| !variant.skip)
            .map(|variant| variant.wire.as_str())
            .collect();
        return quote! {
            Ok(::zerx::string_enum_schema(vec![#(#names.to_owned()),*]))
        };
    }
    if let Some(tag) = &enum_model.internal_tag {
        let mut variant_exprs = Vec::new();
        for variant in &enum_model.variants {
            if variant.skip {
                continue;
            }
            let wire = &variant.wire;
            match &variant.kind {
                VariantKind::Unit => {
                    let body = named_object_body(&[], Some((tag.as_str(), wire.as_str())));
                    variant_exprs.push(quote! {{
                        let _ = #wire;
                        #body?
                    }});
                }
                VariantKind::Named(fields) => {
                    let body = named_object_body(fields, Some((tag.as_str(), wire.as_str())));
                    variant_exprs.push(quote! {{
                        let _ = #wire;
                        #body?
                    }});
                }
                VariantKind::Newtype(_) | VariantKind::Tuple(_) => {
                    unreachable!("validated internal tag shape")
                }
            }
        }
        return quote! {
            Ok(::zerx::union_schema(vec![#(#variant_exprs),*], true))
        };
    }
    // External tagging: unit as string literal, data as single-key object.
    let mut variant_exprs = Vec::new();
    for variant in &enum_model.variants {
        if variant.skip {
            continue;
        }
        let wire = &variant.wire;
        let expr = match &variant.kind {
            VariantKind::Unit => quote! { ::zerx::const_string_schema(#wire) },
            VariantKind::Newtype(field) => {
                let inner = field_schema_expr_standalone(field);
                quote! {{
                    let inner = #inner;
                    ::zerx::object_schema(
                        vec![(#wire.to_owned(), inner)],
                        vec![#wire.to_owned()],
                    )
                }}
            }
            VariantKind::Tuple(fields) => {
                let active: Vec<&FieldModel> = fields.iter().filter(|field| !field.skip).collect();
                let inner = fixed_array_items(&active);
                quote! {{
                    let inner = #inner?;
                    ::zerx::object_schema(
                        vec![(#wire.to_owned(), inner)],
                        vec![#wire.to_owned()],
                    )
                }}
            }
            VariantKind::Named(fields) => {
                let inner = named_object_body(fields, None);
                quote! {{
                    let inner = #inner?;
                    ::zerx::object_schema(
                        vec![(#wire.to_owned(), inner)],
                        vec![#wire.to_owned()],
                    )
                }}
            }
        };
        variant_exprs.push(expr);
    }
    quote! {
        Ok(::zerx::union_schema(vec![#(#variant_exprs),*], false))
    }
}

fn describe_impl(model: &Model) -> TokenStream2 {
    let ident = &model.ident;
    let identity_expr = identity_expression(model);
    let body = describe_body(model);
    let mut generics = model.generics.clone();
    let mut seen = HashSet::new();
    for field in model_active_fields(model) {
        if field.adapter.is_none() {
            add_field_trait_bound(
                &mut generics,
                &mut seen,
                model,
                &field.ty,
                &quote!(::zerx::Describe),
            );
        }
    }
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    quote! {
        #[allow(clippy::result_large_err)]
        impl #impl_generics ::zerx::Describe for #ident #ty_generics #where_clause {
            fn describe(ctx: &mut ::zerx::DescribeContext) -> ::std::result::Result<::zerx::ZerxValue, ::zerx::ZerxError> {
                let identity = <Self as ::zerx::Describe>::schema_identity();
                ::zerx::DescribeContext::register_named(ctx, identity, |ctx| {
                    #body
                })
            }

            fn schema_identity() -> ::zerx::SchemaIdentity {
                #identity_expr
            }
        }
    }
}

// ---------------------------------------------------------------------------
// IntoZerx and ToZerx generation
// ---------------------------------------------------------------------------

fn adapter_to_zerx_expr(expr: &TokenStream2) -> TokenStream2 {
    quote! { ::zerx::serde_adapter_to_zerx(&#expr) }
}

fn into_tuple_body(fields: &[FieldModel]) -> TokenStream2 {
    let bindings: Vec<Ident> = (0..fields.len())
        .map(|index| Ident::new(&format!("__f{index}"), Span::call_site()))
        .collect();
    let mut pushes = Vec::new();
    let mut wire_counter = 0usize;
    for (index, field) in fields.iter().enumerate() {
        if field.skip {
            continue;
        }
        let binding = &bindings[index];
        let wire = wire_counter.to_string();
        wire_counter += 1;
        let value_expr = match &field.adapter {
            Some(_) => {
                let serialized = adapter_to_zerx_expr(&quote!(#binding));
                quote! {
                    items.push(#serialized.map_err(|e| ::zerx::prepend_path(e, #wire))?);
                }
            }
            None => quote! {
                items.push(::zerx::IntoZerx::into_zerx(#binding).map_err(|e| ::zerx::prepend_path(e, #wire))?);
            },
        };
        pushes.push(value_expr);
    }
    let pattern_bindings = &bindings;
    quote! {{
        let Self(#(#pattern_bindings),*) = self;
        let mut items: Vec<::zerx::ZerxValue> = Vec::new();
        #(#pushes)*
        Ok(::zerx::ZerxValue::Array(items))
    }}
}

fn into_named_body(fields: &[FieldModel]) -> TokenStream2 {
    let bindings: Vec<Ident> = fields
        .iter()
        .map(|field| Ident::new(&format!("__f{}", field.original_index), Span::call_site()))
        .collect();
    let pattern_fields: Vec<TokenStream2> = fields
        .iter()
        .zip(bindings.iter())
        .map(|(field, binding)| {
            let ident = field.ident.as_ref().expect("named field");
            quote!(#ident: #binding)
        })
        .collect();
    let mut statements = Vec::new();
    for (field, binding) in fields.iter().zip(bindings.iter()) {
        if field.skip {
            continue;
        }
        let wire = &field.wire;
        match &field.adapter {
            Some(_) => {
                let serialized = adapter_to_zerx_expr(&quote!(#binding));
                statements.push(quote! {
                    {
                        let value = #serialized.map_err(|e| ::zerx::prepend_path(e, #wire))?;
                        map.insert(#wire.to_owned(), value);
                    }
                });
            }
            None => {
                statements.push(quote! {
                    if let Some(value) = ::zerx::IntoZerx::to_field(#binding)
                        .map_err(|e| ::zerx::prepend_path(e, #wire))?
                    {
                        map.insert(#wire.to_owned(), value);
                    }
                });
            }
        }
    }
    quote! {{
        let Self { #(#pattern_fields),* } = self;
        let mut map = ::zerx::Map::new();
        #(#statements)*
        Ok(::zerx::ZerxValue::Object(map))
    }}
}

fn into_struct_value(model: &Model) -> TokenStream2 {
    match &model.shape {
        Shape::Unit => quote! {{
            let Self = self;
            Ok(::zerx::ZerxValue::Null)
        }},
        Shape::Newtype(field) => match &field.adapter {
            Some(_) => {
                let serialized = adapter_to_zerx_expr(&quote!(__f0));
                quote! {{
                    let Self(__f0) = self;
                    #serialized.map_err(|e| ::zerx::prepend_path(e, "0"))
                }}
            }
            None => quote! {{
                let Self(__f0) = self;
                ::zerx::IntoZerx::into_zerx(__f0).map_err(|e| ::zerx::prepend_path(e, "0"))
            }},
        },
        Shape::Tuple(fields) => into_tuple_body(fields),
        Shape::Named(fields) => into_named_body(fields),
    }
}

fn into_enum_value(enum_model: &EnumModel) -> TokenStream2 {
    if enum_model.unit_only_strings {
        let mut arms = Vec::new();
        for variant in &enum_model.variants {
            let ident = &variant.ident;
            let wire = &variant.wire;
            if variant.skip {
                let pattern = variant_pattern(ident, &variant.kind);
                arms.push(quote! {
                    #pattern => Err(::zerx::conversion_error(format!(
                        "variant `{}` is skipped and cannot be converted",
                        #wire
                    ))),
                });
            } else {
                arms.push(quote! {
                    Self::#ident => Ok(::zerx::ZerxValue::String(#wire.to_owned())),
                });
            }
        }
        return quote! {
            match self {
                #(#arms)*
            }
        };
    }
    if let Some(tag) = &enum_model.internal_tag {
        let mut arms = Vec::new();
        for variant in &enum_model.variants {
            let ident = &variant.ident;
            let wire = &variant.wire;
            if variant.skip {
                let pattern = variant_pattern(ident, &variant.kind);
                arms.push(quote! {
                    #pattern => Err(::zerx::conversion_error(format!(
                        "variant `{}` is skipped and cannot be converted",
                        #wire
                    ))),
                });
                continue;
            }
            match &variant.kind {
                VariantKind::Unit => {
                    arms.push(quote! {
                        Self::#ident => {
                            let mut map = ::zerx::Map::new();
                            map.insert(#tag.to_owned(), ::zerx::ZerxValue::String(#wire.to_owned()));
                            Ok(::zerx::ZerxValue::Object(map))
                        }
                    });
                }
                VariantKind::Named(fields) => {
                    let pattern_fields: Vec<TokenStream2> = fields
                        .iter()
                        .map(|field| {
                            let field_ident = field.ident.as_ref().expect("named field");
                            let binding = Ident::new(
                                &format!("__f{}", field.original_index),
                                Span::call_site(),
                            );
                            quote!(#field_ident: #binding)
                        })
                        .collect();
                    let mut statements = Vec::new();
                    for field in fields {
                        if field.skip {
                            continue;
                        }
                        let wire_field = &field.wire;
                        let binding =
                            Ident::new(&format!("__f{}", field.original_index), Span::call_site());
                        match &field.adapter {
                            Some(_) => {
                                let serialized = adapter_to_zerx_expr(&quote!(#binding));
                                statements.push(quote! {
                                    {
                                        let value = #serialized.map_err(|e| ::zerx::prepend_path(e, #wire_field))?;
                                        map.insert(#wire_field.to_owned(), value);
                                    }
                                });
                            }
                            None => statements.push(quote! {
                                if let Some(value) = ::zerx::IntoZerx::to_field(#binding)
                                    .map_err(|e| ::zerx::prepend_path(e, #wire_field))?
                                {
                                    map.insert(#wire_field.to_owned(), value);
                                }
                            }),
                        }
                    }
                    arms.push(quote! {
                        Self::#ident { #(#pattern_fields),* } => {
                            let mut map = ::zerx::Map::new();
                            map.insert(#tag.to_owned(), ::zerx::ZerxValue::String(#wire.to_owned()));
                            #(#statements)*
                            Ok(::zerx::ZerxValue::Object(map))
                        }
                    });
                }
                VariantKind::Newtype(_) | VariantKind::Tuple(_) => {
                    unreachable!("validated internal tag shape")
                }
            }
        }
        return quote! {
            match self {
                #(#arms)*
            }
        };
    }
    // External tagging.
    let mut arms = Vec::new();
    for variant in &enum_model.variants {
        let ident = &variant.ident;
        let wire = &variant.wire;
        if variant.skip {
            let pattern = variant_pattern(ident, &variant.kind);
            arms.push(quote! {
                #pattern => Err(::zerx::conversion_error(format!(
                    "variant `{}` is skipped and cannot be converted",
                    #wire
                ))),
            });
            continue;
        }
        match &variant.kind {
            VariantKind::Unit => arms.push(quote! {
                Self::#ident => Ok(::zerx::ZerxValue::String(#wire.to_owned())),
            }),
            VariantKind::Newtype(field) => {
                let value_expr = match &field.adapter {
                    Some(_) => adapter_to_zerx_expr(&quote!(__f0)),
                    None => quote!(::zerx::IntoZerx::into_zerx(__f0)),
                };
                arms.push(quote! {
                    Self::#ident(__f0) => {
                        let inner = #value_expr
                            .map_err(|e| ::zerx::prepend_path(e, "0"))?;
                        let mut map = ::zerx::Map::new();
                        map.insert(#wire.to_owned(), inner);
                        Ok(::zerx::ZerxValue::Object(map))
                    }
                });
            }
            VariantKind::Tuple(fields) => {
                let bindings: Vec<Ident> = (0..fields.len())
                    .map(|index| Ident::new(&format!("__f{index}"), Span::call_site()))
                    .collect();
                let mut pushes = Vec::new();
                let mut wire_counter = 0usize;
                for (index, field) in fields.iter().enumerate() {
                    if field.skip {
                        continue;
                    }
                    let binding = &bindings[index];
                    let value_wire = wire_counter.to_string();
                    wire_counter += 1;
                    let expr = match &field.adapter {
                        Some(_) => adapter_to_zerx_expr(&quote!(#binding)),
                        None => quote!(::zerx::IntoZerx::into_zerx(#binding)),
                    };
                    pushes.push(quote! {
                        items.push(#expr.map_err(|e| ::zerx::prepend_path(e, #value_wire))?);
                    });
                }
                arms.push(quote! {
                    Self::#ident(#(#bindings),*) => {
                        let mut items: Vec<::zerx::ZerxValue> = Vec::new();
                        #(#pushes)*
                        let mut map = ::zerx::Map::new();
                        map.insert(#wire.to_owned(), ::zerx::ZerxValue::Array(items));
                        Ok(::zerx::ZerxValue::Object(map))
                    }
                });
            }
            VariantKind::Named(fields) => {
                let pattern_fields: Vec<TokenStream2> = fields
                    .iter()
                    .map(|field| {
                        let field_ident = field.ident.as_ref().expect("named field");
                        let binding =
                            Ident::new(&format!("__f{}", field.original_index), Span::call_site());
                        quote!(#field_ident: #binding)
                    })
                    .collect();
                let mut statements = Vec::new();
                for field in fields {
                    if field.skip {
                        continue;
                    }
                    let binding =
                        Ident::new(&format!("__f{}", field.original_index), Span::call_site());
                    let field_wire = &field.wire;
                    match &field.adapter {
                        Some(_) => {
                            let serialized = adapter_to_zerx_expr(&quote!(#binding));
                            statements.push(quote! {
                                {
                                    let value = #serialized.map_err(|e| ::zerx::prepend_path(e, #field_wire))?;
                                    object.insert(#field_wire.to_owned(), value);
                                }
                            });
                        }
                        None => statements.push(quote! {
                            if let Some(value) = ::zerx::IntoZerx::to_field(#binding)
                                .map_err(|e| ::zerx::prepend_path(e, #field_wire))?
                            {
                                object.insert(#field_wire.to_owned(), value);
                            }
                        }),
                    }
                }
                arms.push(quote! {
                    Self::#ident { #(#pattern_fields),* } => {
                        let mut object = ::zerx::Map::new();
                        #(#statements)*
                        let mut map = ::zerx::Map::new();
                        map.insert(#wire.to_owned(), ::zerx::ZerxValue::Object(object));
                        Ok(::zerx::ZerxValue::Object(map))
                    }
                });
            }
        }
    }
    quote! {
        match self {
            #(#arms)*
        }
    }
}

fn to_struct_value(model: &Model) -> TokenStream2 {
    match &model.shape {
        Shape::Unit => quote! {
            let _ = self;
            Ok(::zerx::ZerxValue::Null)
        },
        Shape::Newtype(field) => {
            let access = field.access_expr();
            match &field.adapter {
                Some(_) => {
                    let serialized = adapter_to_zerx_expr(&quote!(#access));
                    quote! { #serialized.map_err(|e| ::zerx::prepend_path(e, "0")) }
                }
                None => quote! {
                    ::zerx::ToZerx::to_zerx(&#access)
                        .map_err(|e| ::zerx::prepend_path(e, "0"))
                },
            }
        }
        Shape::Tuple(fields) => {
            let mut pushes = Vec::new();
            let mut wire_counter = 0usize;
            for field in fields {
                if field.skip {
                    continue;
                }
                let access = field.access_expr();
                let wire = wire_counter.to_string();
                wire_counter += 1;
                let expr = match &field.adapter {
                    Some(_) => adapter_to_zerx_expr(&quote!(#access)),
                    None => quote!(::zerx::ToZerx::to_zerx(&#access)),
                };
                pushes.push(quote! {
                    items.push(#expr.map_err(|e| ::zerx::prepend_path(e, #wire))?);
                });
            }
            quote! {
                let mut items: Vec<::zerx::ZerxValue> = Vec::new();
                #(#pushes)*
                Ok(::zerx::ZerxValue::Array(items))
            }
        }
        Shape::Named(fields) => {
            let mut statements = Vec::new();
            for field in fields {
                if field.skip {
                    continue;
                }
                let access = field.access_expr();
                let wire = &field.wire;
                match &field.adapter {
                    Some(_) => {
                        let serialized = adapter_to_zerx_expr(&quote!(#access));
                        statements.push(quote! {
                            {
                                let value = #serialized.map_err(|e| ::zerx::prepend_path(e, #wire))?;
                                map.insert(#wire.to_owned(), value);
                            }
                        });
                    }
                    None => statements.push(quote! {
                        if let Some(value) = ::zerx::ToZerx::to_field(&#access)
                            .map_err(|e| ::zerx::prepend_path(e, #wire))?
                        {
                            map.insert(#wire.to_owned(), value);
                        }
                    }),
                }
            }
            quote! {
                let mut map = ::zerx::Map::new();
                #(#statements)*
                Ok(::zerx::ZerxValue::Object(map))
            }
        }
    }
}

fn to_enum_value(enum_model: &EnumModel) -> TokenStream2 {
    if enum_model.unit_only_strings {
        let mut arms = Vec::new();
        for variant in &enum_model.variants {
            let ident = &variant.ident;
            let wire = &variant.wire;
            if variant.skip {
                let pattern = variant_pattern(ident, &variant.kind);
                arms.push(quote! {
                    #pattern => Err(::zerx::conversion_error(format!(
                        "variant `{}` is skipped and cannot be converted",
                        #wire
                    ))),
                });
            } else {
                arms.push(quote! {
                    Self::#ident => Ok(::zerx::ZerxValue::String(#wire.to_owned())),
                });
            }
        }
        return quote! {
            match self {
                #(#arms)*
            }
        };
    }
    if let Some(tag) = &enum_model.internal_tag {
        let mut arms = Vec::new();
        for variant in &enum_model.variants {
            let ident = &variant.ident;
            let wire = &variant.wire;
            if variant.skip {
                let pattern = variant_pattern(ident, &variant.kind);
                arms.push(quote! {
                    #pattern => Err(::zerx::conversion_error(format!(
                        "variant `{}` is skipped and cannot be converted",
                        #wire
                    ))),
                });
                continue;
            }
            match &variant.kind {
                VariantKind::Unit => arms.push(quote! {
                    Self::#ident => {
                        let mut map = ::zerx::Map::new();
                        map.insert(#tag.to_owned(), ::zerx::ZerxValue::String(#wire.to_owned()));
                        Ok(::zerx::ZerxValue::Object(map))
                    }
                }),
                VariantKind::Named(fields) => {
                    let pattern_fields: Vec<TokenStream2> = fields
                        .iter()
                        .map(|field| {
                            let field_ident = field.ident.as_ref().expect("named field");
                            let binding = Ident::new(
                                &format!("__f{}", field.original_index),
                                Span::call_site(),
                            );
                            quote!(#field_ident: #binding)
                        })
                        .collect();
                    let mut statements = Vec::new();
                    for field in fields {
                        if field.skip {
                            continue;
                        }
                        let binding =
                            Ident::new(&format!("__f{}", field.original_index), Span::call_site());
                        let access = quote!(#binding);
                        let field_wire = &field.wire;
                        match &field.adapter {
                            Some(_) => {
                                let serialized = adapter_to_zerx_expr(&quote!(#access));
                                statements.push(quote! {
                                    {
                                        let value = #serialized.map_err(|e| ::zerx::prepend_path(e, #field_wire))?;
                                        map.insert(#field_wire.to_owned(), value);
                                    }
                                });
                            }
                            None => statements.push(quote! {
                                if let Some(value) = ::zerx::ToZerx::to_field(&#access)
                                    .map_err(|e| ::zerx::prepend_path(e, #field_wire))?
                                {
                                    map.insert(#field_wire.to_owned(), value);
                                }
                            }),
                        }
                    }
                    arms.push(quote! {
                        Self::#ident { #(#pattern_fields),* } => {
                            let mut map = ::zerx::Map::new();
                            map.insert(#tag.to_owned(), ::zerx::ZerxValue::String(#wire.to_owned()));
                            #(#statements)*
                            Ok(::zerx::ZerxValue::Object(map))
                        }
                    });
                }
                VariantKind::Newtype(_) | VariantKind::Tuple(_) => {
                    unreachable!("validated internal tag shape")
                }
            }
        }
        return quote! {
            match self {
                #(#arms)*
            }
        };
    }
    // External.
    let mut arms = Vec::new();
    for variant in &enum_model.variants {
        let ident = &variant.ident;
        let wire = &variant.wire;
        if variant.skip {
            let pattern = variant_pattern(ident, &variant.kind);
            arms.push(quote! {
                #pattern => Err(::zerx::conversion_error(format!(
                    "variant `{}` is skipped and cannot be converted",
                    #wire
                ))),
            });
            continue;
        }
        match &variant.kind {
            VariantKind::Unit => arms.push(quote! {
                Self::#ident => Ok(::zerx::ZerxValue::String(#wire.to_owned())),
            }),
            VariantKind::Newtype(field) => {
                let access = quote!(__f0);
                let expr = match &field.adapter {
                    Some(_) => adapter_to_zerx_expr(&access),
                    None => quote!(::zerx::ToZerx::to_zerx(__f0)),
                };
                arms.push(quote! {
                    Self::#ident(__f0) => {
                        let inner = #expr.map_err(|e| ::zerx::prepend_path(e, "0"))?;
                        let mut map = ::zerx::Map::new();
                        map.insert(#wire.to_owned(), inner);
                        Ok(::zerx::ZerxValue::Object(map))
                    }
                });
            }
            VariantKind::Tuple(fields) => {
                let bindings: Vec<Ident> = (0..fields.len())
                    .map(|index| Ident::new(&format!("__f{index}"), Span::call_site()))
                    .collect();
                let mut pushes = Vec::new();
                let mut wire_counter = 0usize;
                for (index, field) in fields.iter().enumerate() {
                    if field.skip {
                        continue;
                    }
                    let binding = &bindings[index];
                    let value_wire = wire_counter.to_string();
                    wire_counter += 1;
                    let expr = match &field.adapter {
                        Some(_) => adapter_to_zerx_expr(&quote!(#binding)),
                        None => quote!(::zerx::ToZerx::to_zerx(#binding)),
                    };
                    pushes.push(quote! {
                        items.push(#expr.map_err(|e| ::zerx::prepend_path(e, #value_wire))?);
                    });
                }
                arms.push(quote! {
                    Self::#ident(#(#bindings),*) => {
                        let mut items: Vec<::zerx::ZerxValue> = Vec::new();
                        #(#pushes)*
                        let mut map = ::zerx::Map::new();
                        map.insert(#wire.to_owned(), ::zerx::ZerxValue::Array(items));
                        Ok(::zerx::ZerxValue::Object(map))
                    }
                });
            }
            VariantKind::Named(fields) => {
                let pattern_fields: Vec<TokenStream2> = fields
                    .iter()
                    .map(|field| {
                        let field_ident = field.ident.as_ref().expect("named field");
                        let binding =
                            Ident::new(&format!("__f{}", field.original_index), Span::call_site());
                        quote!(#field_ident: #binding)
                    })
                    .collect();
                let mut statements = Vec::new();
                for field in fields {
                    if field.skip {
                        continue;
                    }
                    let binding =
                        Ident::new(&format!("__f{}", field.original_index), Span::call_site());
                    let field_wire = &field.wire;
                    match &field.adapter {
                        Some(_) => {
                            let serialized = adapter_to_zerx_expr(&quote!(#binding));
                            statements.push(quote! {
                                {
                                    let value = #serialized.map_err(|e| ::zerx::prepend_path(e, #field_wire))?;
                                    object.insert(#field_wire.to_owned(), value);
                                }
                            });
                        }
                        None => statements.push(quote! {
                            if let Some(value) = ::zerx::ToZerx::to_field(#binding)
                                .map_err(|e| ::zerx::prepend_path(e, #field_wire))?
                            {
                                object.insert(#field_wire.to_owned(), value);
                            }
                        }),
                    }
                }
                arms.push(quote! {
                    Self::#ident { #(#pattern_fields),* } => {
                        let mut object = ::zerx::Map::new();
                        #(#statements)*
                        let mut map = ::zerx::Map::new();
                        map.insert(#wire.to_owned(), ::zerx::ZerxValue::Object(object));
                        Ok(::zerx::ZerxValue::Object(map))
                    }
                });
            }
        }
    }
    quote! {
        match self {
            #(#arms)*
        }
    }
}

fn into_impl(model: &Model) -> TokenStream2 {
    let ident = &model.ident;
    let body = if let Some(enum_model) = &model.enum_model {
        into_enum_value(enum_model)
    } else {
        into_struct_value(model)
    };
    let mut generics = model.generics.clone();
    let mut seen = HashSet::new();
    for field in model_active_fields(model) {
        if field.adapter.is_some() {
            add_field_trait_bound(
                &mut generics,
                &mut seen,
                model,
                &field.ty,
                &quote!(::zerx::__private::serde::Serialize),
            );
        } else {
            add_field_trait_bound(
                &mut generics,
                &mut seen,
                model,
                &field.ty,
                &quote!(::zerx::IntoZerx),
            );
        }
    }
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    quote! {
        #[allow(clippy::result_large_err)]
        impl #impl_generics ::zerx::IntoZerx for #ident #ty_generics #where_clause {
            fn into_zerx(self) -> ::std::result::Result<::zerx::ZerxValue, ::zerx::ZerxError> {
                #body
            }
        }
    }
}

fn to_impl(model: &Model) -> TokenStream2 {
    let ident = &model.ident;
    let body = if let Some(enum_model) = &model.enum_model {
        to_enum_value(enum_model)
    } else {
        to_struct_value(model)
    };
    let mut generics = model.generics.clone();
    let mut seen = HashSet::new();
    for field in model_active_fields(model) {
        if field.adapter.is_some() {
            add_field_trait_bound(
                &mut generics,
                &mut seen,
                model,
                &field.ty,
                &quote!(::zerx::__private::serde::Serialize),
            );
        } else {
            add_field_trait_bound(
                &mut generics,
                &mut seen,
                model,
                &field.ty,
                &quote!(::zerx::ToZerx),
            );
        }
    }
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    quote! {
        #[allow(clippy::result_large_err)]
        impl #impl_generics ::zerx::ToZerx for #ident #ty_generics #where_clause {
            fn to_zerx(&self) -> ::std::result::Result<::zerx::ZerxValue, ::zerx::ZerxError> {
                #body
            }
        }
    }
}

// ---------------------------------------------------------------------------
// FromZerx generation
// ---------------------------------------------------------------------------

fn adapter_from_zerx_expr(ty: &Type, value_expr: TokenStream2) -> TokenStream2 {
    quote! { ::zerx::serde_adapter_from_zerx::<#ty>(#value_expr) }
}

fn missing_field_expr(ty: &Type, wire: &str) -> TokenStream2 {
    quote! {
        match <#ty as ::zerx::FromZerx>::from_absent() {
            Ok(value) => value,
            Err(error) => return Err(::zerx::prepend_path(error, #wire)),
        }
    }
}

fn from_named_body(
    constructor: TokenStream2,
    fields: &[FieldModel],
    map_expr: TokenStream2,
) -> TokenStream2 {
    let mut locals = Vec::new();
    let mut arm_statements = Vec::new();
    for field in fields {
        let local = Ident::new(&format!("__v{}", field.original_index), Span::call_site());
        if field.skip {
            continue;
        }
        let ty = &field.ty;
        let wire = &field.wire;
        locals.push(quote! {
            let mut #local: ::std::option::Option<#ty> = None;
        });
        match &field.adapter {
            Some(_) => {
                let converted = adapter_from_zerx_expr(ty, quote!(item));
                arm_statements.push(quote! {
                    #wire => {
                        #local = Some(#converted.map_err(|e| ::zerx::prepend_path(e, key.clone()))?);
                    }
                });
            }
            None => {
                arm_statements.push(quote! {
                    #wire => {
                        #local = Some(
                            <#ty as ::zerx::FromZerx>::from_field(item)
                                .map_err(|e| ::zerx::prepend_path(e, key.clone()))?,
                        );
                    }
                });
            }
        }
    }
    let mut initializers = Vec::new();
    for field in fields {
        if field.skip {
            let ty = &field.ty;
            if let Some(ident) = &field.ident {
                initializers.push(quote! { #ident: <#ty as ::std::default::Default>::default() });
            } else {
                initializers.push(quote! { <#ty as ::std::default::Default>::default() });
            }
        } else {
            let ty = &field.ty;
            let local = Ident::new(&format!("__v{}", field.original_index), Span::call_site());
            let wire = &field.wire;
            let value_expr = match &field.adapter {
                Some(_) => {
                    // Adapter fields are required: absence is reported directly.
                    quote! {
                        match #local {
                            Some(value) => value,
                            None => return Err(::zerx::missing_field_error(#wire)),
                        }
                    }
                }
                None => {
                    let absent = missing_field_expr(ty, wire);
                    quote! {
                        match #local {
                            Some(value) => value,
                            None => #absent,
                        }
                    }
                }
            };
            if let Some(ident) = &field.ident {
                initializers.push(quote! { #ident: #value_expr });
            } else {
                initializers.push(quote! { #value_expr });
            }
        }
    }
    let constructor_expr = match constructor {
        tokens if tokens.is_empty() => quote!(Self),
        tokens => tokens,
    };
    quote! {{
        let map = match #map_expr {
            ::zerx::ZerxValue::Object(map) => map,
            other => return Err(::zerx::conversion_type_error(&other, "object")),
        };
        let mut entries = ::zerx::map_into_entries(map);
        #(#locals)*
        for (key, item) in entries.drain(..) {
            match key.as_str() {
                #(#arm_statements)*
                _ => return Err(::zerx::unknown_field_error(&key)),
            }
        }
        Ok(#constructor_expr { #(#initializers),* })
    }}
}

fn from_tuple_fields(
    fields: &[FieldModel],
    payload_expr: TokenStream2,
    active_len: usize,
    variant_ctor: Option<TokenStream2>,
) -> TokenStream2 {
    let mut bindings = Vec::new();
    let mut statements = Vec::new();
    let mut wire_counter = 0usize;
    for field in fields {
        let var = Ident::new(&format!("__v{}", field.original_index), Span::call_site());
        if field.skip {
            let ty = &field.ty;
            statements.push(quote! {
                let #var = <#ty as ::std::default::Default>::default();
            });
            bindings.push(var);
            continue;
        }
        let ty = &field.ty;
        let wire = wire_counter.to_string();
        wire_counter += 1;
        let converted = match &field.adapter {
            Some(_) => {
                let conv = adapter_from_zerx_expr(ty, quote!(item));
                quote! { #conv }
            }
            None => quote! { <#ty as ::zerx::FromZerx>::from_zerx(item) },
        };
        statements.push(quote! {
            let #var = {
                let item = iter.next().ok_or_else(|| {
                    ::zerx::conversion_error("tuple payload is shorter than expected")
                })?;
                #converted.map_err(|e| ::zerx::prepend_path(e, #wire))?
            };
        });
        bindings.push(var);
    }
    let construct = match variant_ctor {
        Some(ctor) => quote! { #ctor(#(#bindings),*) },
        None => quote! { Self(#(#bindings),*) },
    };
    quote! {{
        let items = match #payload_expr {
            ::zerx::ZerxValue::Array(items) => items,
            other => return Err(::zerx::conversion_type_error(&other, "array")),
        };
        if items.len() != #active_len {
            return Err(::zerx::conversion_error(format!(
                "expected array of length {}, got length {}",
                #active_len,
                items.len()
            )));
        }
        let mut iter = items.into_iter();
        #(#statements)*
        Ok(#construct)
    }}
}

fn from_struct_value(model: &Model) -> TokenStream2 {
    match &model.shape {
        Shape::Unit => quote! {
            <() as ::zerx::FromZerx>::from_zerx(value).map(|_| Self)
        },
        Shape::Newtype(field) => {
            let ty = &field.ty;
            match &field.adapter {
                Some(_) => {
                    let converted = adapter_from_zerx_expr(ty, quote!(value));
                    quote! {
                        #converted
                            .map_err(|e| ::zerx::prepend_path(e, "0"))
                            .map(Self)
                    }
                }
                None => quote! {
                    <#ty as ::zerx::FromZerx>::from_zerx(value)
                        .map_err(|e| ::zerx::prepend_path(e, "0"))
                        .map(Self)
                },
            }
        }
        Shape::Tuple(fields) => {
            let active_len = fields.iter().filter(|field| !field.skip).count();
            from_tuple_fields(fields, quote!(value), active_len, None)
        }
        Shape::Named(fields) => from_named_body(TokenStream2::new(), fields, quote!(value)),
    }
}

fn from_enum_value(enum_model: &EnumModel) -> TokenStream2 {
    if enum_model.unit_only_strings {
        let mut arms = Vec::new();
        for variant in &enum_model.variants {
            let ident = &variant.ident;
            let wire = &variant.wire;
            if variant.skip {
                arms.push(quote! {
                    #wire => Err(::zerx::conversion_error(format!(
                        "variant `{}` is skipped and cannot be converted",
                        #wire
                    ))),
                });
            } else {
                arms.push(quote! { #wire => Ok(Self::#ident), });
            }
        }
        return quote! {{
            let name = match value {
                ::zerx::ZerxValue::String(name) => name,
                other => return Err(::zerx::conversion_type_error(&other, "string (unit enum variant)")),
            };
            match name.as_str() {
                #(#arms)*
                _ => Err(::zerx::conversion_error(format!(
                    "unknown unit enum variant `{name}`"
                ))),
            }
        }};
    }
    if let Some(tag) = &enum_model.internal_tag {
        let mut tag_arms = Vec::new();
        for variant in &enum_model.variants {
            let ident = &variant.ident;
            let wire = &variant.wire;
            if variant.skip {
                tag_arms.push(quote! {
                    #wire => Err(::zerx::conversion_error(format!(
                        "variant `{}` is skipped and cannot be converted",
                        #wire
                    ))),
                });
                continue;
            }
            match &variant.kind {
                VariantKind::Unit => {
                    tag_arms.push(quote! {
                        #wire => {
                            if let Some((key, _)) = map.iter().next() {
                                return Err(::zerx::unknown_field_error(key));
                            }
                            Ok(Self::#ident)
                        }
                    });
                }
                VariantKind::Named(fields) => {
                    let body = from_named_body(
                        quote!(Self::#ident),
                        fields,
                        quote!(::zerx::ZerxValue::Object(map)),
                    );
                    tag_arms.push(quote! { #wire => #body, });
                }
                VariantKind::Newtype(_) | VariantKind::Tuple(_) => {
                    unreachable!("validated internal tag shape")
                }
            }
        }
        return quote! {{
            let mut map = match value {
                ::zerx::ZerxValue::Object(map) => map,
                other => return Err(::zerx::conversion_type_error(&other, "object")),
            };
            let tag_value = match map.remove(#tag) {
                Some(value) => value,
                None => return Err(::zerx::missing_field_error(#tag)),
            };
            let tag = <::std::string::String as ::zerx::FromZerx>::from_zerx(tag_value)
                .map_err(|e| ::zerx::prepend_path(e, #tag))?;
            match tag.as_str() {
                #(#tag_arms)*
                _ => Err(::zerx::conversion_error(format!(
                    "unknown internally tagged variant `{tag}`"
                ))),
            }
        }};
    }
    // External tagging.
    let mut string_arms = Vec::new();
    let mut object_arms = Vec::new();
    for variant in &enum_model.variants {
        let ident = &variant.ident;
        let wire = &variant.wire;
        if variant.skip {
            let skip_error = quote! {
                Err(::zerx::conversion_error(format!(
                    "variant `{}` is skipped and cannot be converted",
                    #wire
                )))
            };
            string_arms.push(quote! { #wire => #skip_error, });
            object_arms.push(quote! { #wire => #skip_error, });
            continue;
        }
        match &variant.kind {
            VariantKind::Unit => {
                string_arms.push(quote! { #wire => Ok(Self::#ident), });
            }
            VariantKind::Newtype(field) => {
                let ty = &field.ty;
                let converted = match &field.adapter {
                    Some(_) => adapter_from_zerx_expr(ty, quote!(payload)),
                    None => quote! { <#ty as ::zerx::FromZerx>::from_zerx(payload) },
                };
                object_arms.push(quote! {
                    #wire => {
                        let result: ::std::result::Result<Self, ::zerx::ZerxError> = (|| {
                            let inner = #converted?;
                            Ok(Self::#ident(inner))
                        })();
                        result
                    }
                });
            }
            VariantKind::Tuple(fields) => {
                let active_len = fields.iter().filter(|field| !field.skip).count();
                let ctor = quote!(Self::#ident);
                let body = from_tuple_fields(fields, quote!(payload), active_len, Some(ctor));
                object_arms.push(quote! {
                    #wire => (|| {
                        let payload = payload;
                        #body
                    })(),
                });
            }
            VariantKind::Named(fields) => {
                let body = from_named_body(quote!(Self::#ident), fields, quote!(payload));
                object_arms.push(quote! {
                    #wire => (|| {
                        let payload = payload;
                        #body
                    })(),
                });
            }
        }
    }
    quote! {{
        match value {
            ::zerx::ZerxValue::String(name) => match name.as_str() {
                #(#string_arms)*
                _ => Err(::zerx::conversion_error(format!(
                    "unknown externally tagged unit variant `{name}`"
                ))),
            },
            ::zerx::ZerxValue::Object(map) => {
                let mut entries = ::zerx::map_into_entries(map);
                if entries.len() != 1 {
                    return Err(::zerx::conversion_error(format!(
                        "externally tagged enum object must have exactly one key, got {}",
                        entries.len()
                    )));
                }
                let (key, payload) = entries.pop().expect("one entry");
                let result: ::std::result::Result<Self, ::zerx::ZerxError> = match key.as_str() {
                    #(#object_arms)*
                    _ => Err(::zerx::conversion_error(format!(
                        "unknown externally tagged data variant `{key}`"
                    ))),
                };
                result.map_err(|e| ::zerx::prepend_path(e, key))
            }
            other => Err(::zerx::conversion_type_error(
                &other,
                "string or single-key object",
            )),
        }
    }}
}

fn from_impl(model: &Model) -> TokenStream2 {
    let ident = &model.ident;
    let body = if let Some(enum_model) = &model.enum_model {
        from_enum_value(enum_model)
    } else {
        from_struct_value(model)
    };
    let mut generics = model.generics.clone();
    let mut seen = HashSet::new();
    for field in model_active_fields(model) {
        if field.adapter.is_some() {
            add_field_trait_bound(
                &mut generics,
                &mut seen,
                model,
                &field.ty,
                &quote!(for<'de> ::zerx::__private::serde::Deserialize<'de>),
            );
        } else {
            add_field_trait_bound(
                &mut generics,
                &mut seen,
                model,
                &field.ty,
                &quote!(::zerx::FromZerx),
            );
        }
    }
    for field in model_skipped_fields(model) {
        add_predicate(
            &mut generics,
            &mut seen,
            &field.ty,
            &quote!(::std::default::Default),
        );
    }
    let (impl_generics, ty_generics, where_clause) = generics.split_for_impl();
    quote! {
        #[allow(clippy::result_large_err)]
        impl #impl_generics ::zerx::FromZerx for #ident #ty_generics #where_clause {
            fn from_zerx(value: ::zerx::ZerxValue) -> ::std::result::Result<Self, ::zerx::ZerxError> {
                #body
            }
        }
    }
}

fn expand(input: &DeriveInput) -> Result<TokenStream2> {
    let model = parse_model(input)?;
    let describe = describe_impl(&model);
    let into = into_impl(&model);
    let to = to_impl(&model);
    let from = from_impl(&model);
    Ok(quote! {
        #describe
        #into
        #to
        #from
    })
}

// ---------------------------------------------------------------------------
// Macro-crate unit tests: parser/code-generation failure modes
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use syn::parse_str;

    fn error_of(source: &str) -> String {
        let input: DeriveInput = parse_str(source).expect("parse input");
        match expand(&input) {
            Ok(_) => panic!("expected derive error for {source}"),
            Err(error) => error.to_string(),
        }
    }

    #[test]
    fn rename_word_split_is_consistent_for_acronyms_and_digits() {
        assert_eq!(RenameAll::SnakeCase.apply("HTTPServer"), "http_server");
        assert_eq!(RenameAll::CamelCase.apply("HTTPServer"), "httpServer");
        assert_eq!(RenameAll::PascalCase.apply("HTTPServer"), "HttpServer");
        assert_eq!(
            RenameAll::ScreamingSnakeCase.apply("HTTPServer"),
            "HTTP_SERVER"
        );
        assert_eq!(RenameAll::KebabCase.apply("HTTPServer"), "http-server");
        assert_eq!(RenameAll::Lowercase.apply("HTTPServer"), "httpserver");
        assert_eq!(RenameAll::Uppercase.apply("HTTPServer"), "HTTPSERVER");
        assert_eq!(RenameAll::SnakeCase.apply("field2Name"), "field2_name");
        assert_eq!(RenameAll::CamelCase.apply("field2Name"), "field2Name");
        assert_eq!(RenameAll::SnakeCase.apply("already_snake"), "already_snake");
    }

    #[test]
    fn unknown_and_duplicate_and_empty_options_are_errors() {
        assert!(error_of("#[zerx(unknown)] struct S { a: i64 }").contains("unknown zerx option"));
        assert!(error_of("#[zerx(name = \"A\", name = \"B\")] struct S;").contains("duplicate"));
        assert!(error_of("#[zerx(name = \"\")] struct S;").contains("must not be empty"));
        assert!(
            error_of("#[zerx(rename_all = \"weird\")] struct S { a: i64 }")
                .contains("unsupported rename_all")
        );
        assert!(error_of("struct S { #[zerx(skip, skip)] a: i64 }").contains("duplicate"));
    }

    #[test]
    fn invalid_placement_is_rejected() {
        assert!(error_of("#[zerx(tag = \"t\")] struct S { a: i64 }").contains("not valid"));
        assert!(error_of("enum E { #[zerx(name = \"x\")] A }").contains("not valid"));
        assert!(error_of("enum E { #[zerx(tag = \"x\")] A }").contains("not valid"));
        assert!(
            error_of("#[zerx(tag = \"t\")] enum E { #[zerx(rename_all = \"snake_case\")] A }")
                .contains("not valid")
        );
        assert!(error_of("struct S(#[zerx(rename = \"x\")] i64);").contains("unnamed field"));
        assert!(error_of("struct S { #[zerx(name = \"x\")] a: i64 }").contains("not valid"));
    }

    #[test]
    fn adapter_requires_both_serde_and_schema_and_rejects_skip() {
        assert!(error_of("struct S { #[zerx(serde)] a: Foo }")
            .contains("requires `#[zerx(serde, schema = path)]`"));
        assert!(error_of("struct S { #[zerx(schema = path)] a: Foo }")
            .contains("requires the `serde` adapter flag"));
        assert!(
            error_of("struct S { #[zerx(serde, schema = path, skip)] a: Foo }")
                .contains("cannot be combined with `skip`")
        );
    }

    #[test]
    fn internal_tag_rejects_tuple_and_newtype_variants_and_tag_collisions() {
        assert!(error_of("#[zerx(tag = \"kind\")] enum E { A(i64), B }")
            .contains("internally tagged enum supports only unit and named-field variants"));
        assert!(
            error_of("#[zerx(tag = \"kind\")] enum E { A(i64, i64), B }")
                .contains("internally tagged enum supports only unit and named-field variants")
        );
        assert!(
            error_of("#[zerx(tag = \"kind\")] enum E { A { kind: String }, B }")
                .contains("collides with internal tag property")
        );
        assert!(error_of(
            "#[zerx(tag = \"kind\")] enum E { A { #[zerx(rename = \"kind\")] other: String }, B }"
        )
        .contains("collides with internal tag property"));
    }

    #[test]
    fn post_rename_collisions_and_all_skipped_enums_are_errors() {
        assert!(
            error_of("struct S { a: i64, #[zerx(rename = \"a\")] b: i64 }")
                .contains("duplicate field name")
        );
        assert!(
            error_of("enum E { #[zerx(rename = \"x\")] A, #[zerx(rename = \"x\")] B }")
                .contains("duplicate variant name")
        );
        assert!(
            error_of("enum E { #[zerx(skip)] A, #[zerx(skip)] B { x: i64 } }")
                .contains("all enum variants are skipped")
        );
        assert!(error_of("union U { a: i64 }").contains("does not support union"));
    }

    #[test]
    fn positive_shapes_expand_to_all_four_impls() {
        let input: DeriveInput = parse_str(
            "#[zerx(name = \"Renamed\", rename_all = \"camelCase\")] struct Page<T, const N: usize> where T: Clone { long_name: T, optional: Option<u8>, #[zerx(skip)] ignored: Vec<u8> }",
        )
        .unwrap();
        let expanded = expand(&input).unwrap().to_string();
        assert!(expanded.contains("impl"));
        assert!(expanded.contains("Describe"));
        assert!(expanded.contains("IntoZerx"));
        assert!(expanded.contains("ToZerx"));
        assert!(expanded.contains("FromZerx"));
        assert!(expanded.contains("Renamed"));
        assert!(expanded.contains("with_const_argument"));
    }
}
