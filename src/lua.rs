// ZerxError is intentionally structured for rich diagnostics; boxing it
// everywhere would worsen ergonomics for callers who always handle the Ok path.
#![allow(clippy::result_large_err)]

use crate::compiled::{Arena, CompiledExtras, CompiledRest, CompiledSchema, NodeId, NodeKind};
use crate::schema::{DiscriminantKey, MAX_PARSE_DEPTH};
use crate::{ErrorCode, Map, ZerxError, ZerxValue};

// ---------------------------------------------------------------------------
// Open error-code catalogue (no edit to error.rs)
// ---------------------------------------------------------------------------

impl ErrorCode {
    pub const LUA_INVALID_KEY: ErrorCode = ErrorCode::new("lua_invalid_key");
    pub const LUA_SHAPE_MISMATCH: ErrorCode = ErrorCode::new("lua_shape_mismatch");
}

// ---------------------------------------------------------------------------
// Public input types (mirror the sibling Lua runtime's boundary value shape)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum LuaValue {
    Nil,
    Boolean(bool),
    Integer(i64),
    Float(f64),
    Bytes(Vec<u8>),
    Table(LuaTable),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct LuaTable {
    pub array: Vec<LuaValue>,
    pub hash: Vec<(LuaValue, LuaValue)>,
}

// ---------------------------------------------------------------------------
// Transform-pass depth guards
// ---------------------------------------------------------------------------

// Input/container nesting and same-value schema traversal are separate
// bounds. `tables` counts Lua tables open on the current path, matching
// from_serialize's container limit. Same-value steps are guarded inside
// `transform_value`, where heap continuation frames keep long ref/union
// chains off the Rust stack.
struct TransformCtx {
    tables: usize,
}

impl TransformCtx {
    fn new() -> Self {
        TransformCtx { tables: 0 }
    }

    fn enter_table(&mut self) -> Result<(), ZerxError> {
        if self.tables >= MAX_PARSE_DEPTH {
            return Err(ZerxError::new(
                ErrorCode::PARSE_DEPTH_EXCEEDED,
                format!("input value nesting exceeds maximum depth of {MAX_PARSE_DEPTH}"),
            ));
        }
        self.tables += 1;
        Ok(())
    }

    fn exit_table(&mut self) {
        self.tables -= 1;
    }
}

// ---------------------------------------------------------------------------
// CompiledSchema::validate_lua — public entry point
// ---------------------------------------------------------------------------

pub(crate) fn validate_lua(
    compiled: &CompiledSchema,
    lua: &LuaValue,
) -> Result<ZerxValue, ZerxError> {
    let arena = compiled.arena();
    let mut ctx = TransformCtx::new();
    let zv = transform_value(arena, compiled.root_id(), lua, &mut ctx, 0)?;
    arena.parse_node(compiled.root_id(), zv, 0)
}

/// Transform one Lua value through a schema. Container descent and same-value
/// ref/union chains both use explicit heap continuation frames, so neither
/// the public container bound nor a rejected long chain can consume the Rust
/// stack.
fn transform_value<'a, 'l>(
    arena: &'a Arena,
    start: NodeId,
    lua: &'l LuaValue,
    ctx: &mut TransformCtx,
    start_steps: usize,
) -> Result<ZerxValue, ZerxError> {
    enum ChildTask<'l> {
        Transform { node_id: NodeId, lua: &'l LuaValue },
        FreeConvert { lua: &'l LuaValue },
        Null,
    }

    enum ContainerOut {
        Array(Vec<ZerxValue>),
        Object(Map),
    }

    impl ContainerOut {
        fn push(&mut self, segment: &str, value: ZerxValue) {
            match self {
                ContainerOut::Array(out) => out.push(value),
                ContainerOut::Object(out) => {
                    out.insert(segment.to_owned(), value);
                }
            }
        }
    }

    enum ContainerAdvance<'l> {
        Eval(NodeId, &'l LuaValue),
        Finished(ZerxValue),
        Error(ZerxError),
    }

    fn advance_container<'l>(
        out: &mut ContainerOut,
        tasks: &[(String, ChildTask<'l>)],
        next: &mut usize,
        ctx: &mut TransformCtx,
    ) -> ContainerAdvance<'l> {
        while *next < tasks.len() {
            let segment = &tasks[*next].0;
            match &tasks[*next].1 {
                ChildTask::Null => {
                    out.push(segment, ZerxValue::Null);
                    *next += 1;
                }
                ChildTask::FreeConvert { lua } => match free_convert(lua, ctx) {
                    Ok(value) => {
                        out.push(segment, value);
                        *next += 1;
                    }
                    Err(e) => return ContainerAdvance::Error(prepend(e, segment.clone())),
                },
                ChildTask::Transform { node_id, lua } => {
                    return ContainerAdvance::Eval(*node_id, lua);
                }
            }
        }
        let finished = match std::mem::replace(out, ContainerOut::Array(Vec::new())) {
            ContainerOut::Array(out) => ZerxValue::Array(out),
            ContainerOut::Object(out) => ZerxValue::Object(out),
        };
        ContainerAdvance::Finished(finished)
    }

    enum Build<'l> {
        Immediate(ZerxValue),
        Tasks(ContainerOut, Vec<(String, ChildTask<'l>)>),
    }

    fn build_container<'a, 'l>(
        arena: &'a Arena,
        id: NodeId,
        lua: &'l LuaValue,
    ) -> Result<Build<'l>, ZerxError> {
        let node = &arena.nodes[id];
        match (&node.kind, lua) {
            (NodeKind::Array(array), LuaValue::Table(t)) => {
                if !t.hash.is_empty() {
                    return Err(ZerxError::new(
                        ErrorCode::LUA_SHAPE_MISMATCH,
                        "table has a hash part; expected a pure sequence for array",
                    ));
                }
                let mut tasks = Vec::with_capacity(t.array.len());
                for (idx, elem) in t.array.iter().enumerate() {
                    let task = if idx < array.prefix.len() {
                        ChildTask::Transform {
                            node_id: array.prefix[idx],
                            lua: elem,
                        }
                    } else {
                        match &array.rest {
                            CompiledRest::Closed => ChildTask::Null,
                            CompiledRest::Open => ChildTask::FreeConvert { lua: elem },
                            CompiledRest::Schema(rest) => ChildTask::Transform {
                                node_id: *rest,
                                lua: elem,
                            },
                        }
                    };
                    tasks.push((idx.to_string(), task));
                }
                Ok(Build::Tasks(
                    ContainerOut::Array(Vec::with_capacity(t.array.len())),
                    tasks,
                ))
            }
            (NodeKind::Tuple(items), LuaValue::Table(t)) => {
                if !t.hash.is_empty() {
                    return Err(ZerxError::new(
                        ErrorCode::LUA_SHAPE_MISMATCH,
                        "table has a hash part; expected a pure sequence for tuple",
                    ));
                }
                if t.array.len() != items.len() {
                    return Ok(Build::Immediate(ZerxValue::Array(vec![
                        ZerxValue::Null;
                        t.array.len()
                    ])));
                }
                let mut tasks = Vec::with_capacity(items.len());
                for (idx, (schema, elem)) in items.iter().zip(t.array.iter()).enumerate() {
                    tasks.push((
                        idx.to_string(),
                        ChildTask::Transform {
                            node_id: *schema,
                            lua: elem,
                        },
                    ));
                }
                Ok(Build::Tasks(
                    ContainerOut::Array(Vec::with_capacity(t.array.len())),
                    tasks,
                ))
            }
            (NodeKind::Record(inner), LuaValue::Table(t)) => {
                if !t.array.is_empty() {
                    return Err(ZerxError::new(
                        ErrorCode::LUA_SHAPE_MISMATCH,
                        "table has an array part; expected a pure hash for record",
                    ));
                }
                let mut decoded: Vec<(String, &'l LuaValue)> = Vec::with_capacity(t.hash.len());
                for (idx, (k, v)) in t.hash.iter().enumerate() {
                    let key = decode_key(k).map_err(|e| prepend(e, idx.to_string()))?;
                    decoded.push((key, v));
                }
                let mut tasks = Vec::with_capacity(decoded.len());
                for (key, lua_val) in decoded {
                    tasks.push((
                        key,
                        ChildTask::Transform {
                            node_id: *inner,
                            lua: lua_val,
                        },
                    ));
                }
                Ok(Build::Tasks(ContainerOut::Object(Map::new()), tasks))
            }
            (NodeKind::Object(obj), LuaValue::Table(t)) => {
                if !t.array.is_empty() {
                    return Err(ZerxError::new(
                        ErrorCode::LUA_SHAPE_MISMATCH,
                        "table has an array part; expected a pure hash for object",
                    ));
                }
                let mut decoded: Vec<(String, &'l LuaValue)> = Vec::with_capacity(t.hash.len());
                for (idx, (k, v)) in t.hash.iter().enumerate() {
                    let key = decode_key(k).map_err(|e| prepend(e, idx.to_string()))?;
                    decoded.push((key, v));
                }
                let is_stripped = |key: &str| obj.prestrip.iter().any(|k| k == key);
                let has_unknown = decoded
                    .iter()
                    .any(|(k, _)| !is_stripped(k) && !obj.shape_index.contains_key(k.as_str()));
                if matches!(obj.extras, CompiledExtras::Closed) && !obj.strip && has_unknown {
                    let mut placeholder = Map::new();
                    for (k, _) in &decoded {
                        placeholder.insert(k.clone(), ZerxValue::Null);
                    }
                    return Ok(Build::Immediate(ZerxValue::Object(placeholder)));
                }
                let mut tasks = Vec::new();
                for (key, field_id) in &obj.shape {
                    if is_stripped(key) {
                        continue;
                    }
                    if let Some(lua_val) = decoded.iter().find(|(k, _)| k == key).map(|(_, v)| *v) {
                        tasks.push((
                            key.clone(),
                            ChildTask::Transform {
                                node_id: *field_id,
                                lua: lua_val,
                            },
                        ));
                    }
                }
                for (key, lua_val) in &decoded {
                    if is_stripped(key) || obj.shape_index.contains_key(key.as_str()) {
                        continue;
                    }
                    let task = match &obj.extras {
                        CompiledExtras::Closed => continue,
                        CompiledExtras::Open => ChildTask::FreeConvert { lua: lua_val },
                        CompiledExtras::Schema(extra) => ChildTask::Transform {
                            node_id: *extra,
                            lua: lua_val,
                        },
                    };
                    tasks.push((key.clone(), task));
                }
                Ok(Build::Tasks(ContainerOut::Object(Map::new()), tasks))
            }
            _ => unreachable!("build_container called only for unpacking container kinds"),
        }
    }

    enum LuaFrame<'a, 'l> {
        Union {
            id: NodeId,
            lua: &'l LuaValue,
            variants: &'a [NodeId],
            next_index: usize,
            errors: Vec<ZerxError>,
            steps: usize,
        },
        OneOf {
            id: NodeId,
            lua: &'l LuaValue,
            variants: &'a [NodeId],
            next_index: usize,
            errors: Vec<ZerxError>,
            successes: Vec<ZerxValue>,
            steps: usize,
        },
        Container {
            out: ContainerOut,
            tasks: Vec<(String, ChildTask<'l>)>,
            next: usize,
        },
    }

    let mut frames: Vec<LuaFrame<'a, 'l>> = Vec::new();
    let mut next: Option<(NodeId, &'l LuaValue, usize)> = Some((start, lua, start_steps));
    let mut result: Option<Result<ZerxValue, ZerxError>> = None;
    loop {
        if let Some((id, current_lua, steps)) = next.take() {
            if steps > crate::compiled::MAX_SAME_VALUE_STEPS {
                result = Some(Err(crate::compiled::same_value_limit_error()));
                continue;
            }
            let node = &arena.nodes[id];
            let unpacks = matches!(current_lua, LuaValue::Table(_))
                && matches!(
                    node.kind,
                    NodeKind::Array(_)
                        | NodeKind::Tuple(_)
                        | NodeKind::Record(_)
                        | NodeKind::Object(_)
                );
            if unpacks {
                if let Err(err) = ctx.enter_table() {
                    result = Some(Err(err));
                    continue;
                }
                match build_container(arena, id, current_lua) {
                    Err(err) => {
                        ctx.exit_table();
                        result = Some(Err(err));
                    }
                    Ok(Build::Immediate(value)) => {
                        ctx.exit_table();
                        result = Some(Ok(value));
                    }
                    Ok(Build::Tasks(out, tasks)) => {
                        frames.push(LuaFrame::Container {
                            out,
                            tasks,
                            next: 0,
                        });
                        let start_eval = match frames.last_mut() {
                            Some(LuaFrame::Container { out, tasks, next }) => {
                                match advance_container(out, tasks, next, ctx) {
                                    ContainerAdvance::Eval(node_id, child_lua) => {
                                        Some((node_id, child_lua))
                                    }
                                    ContainerAdvance::Finished(value) => {
                                        frames.pop();
                                        ctx.exit_table();
                                        result = Some(Ok(value));
                                        None
                                    }
                                    ContainerAdvance::Error(err) => {
                                        frames.pop();
                                        ctx.exit_table();
                                        result = Some(Err(err));
                                        None
                                    }
                                }
                            }
                            _ => unreachable!(),
                        };
                        if let Some((node_id, child_lua)) = start_eval {
                            next = Some((node_id, child_lua, 0));
                            // Keep the container frame on the stack; the child
                            // evaluation runs next and returns its outcome here.
                        }
                    }
                }
                continue;
            }
            match &node.kind {
                NodeKind::Ref(target) => {
                    next = Some((*target, current_lua, steps + 1));
                }
                NodeKind::Union(variants) => {
                    let variant_steps = steps + 1;
                    if variants.is_empty() {
                        result = Some(union_fallback(arena, id, current_lua, Vec::new(), ctx));
                    } else {
                        frames.push(LuaFrame::Union {
                            id,
                            lua: current_lua,
                            variants,
                            next_index: 1,
                            errors: Vec::new(),
                            steps: variant_steps,
                        });
                        next = Some((variants[0], current_lua, variant_steps));
                    }
                }
                NodeKind::OneOf(variants) => {
                    let variant_steps = steps + 1;
                    if variants.is_empty() {
                        result = Some(union_fallback(arena, id, current_lua, Vec::new(), ctx));
                    } else {
                        frames.push(LuaFrame::OneOf {
                            id,
                            lua: current_lua,
                            variants,
                            next_index: 1,
                            errors: Vec::new(),
                            successes: Vec::new(),
                            steps: variant_steps,
                        });
                        next = Some((variants[0], current_lua, variant_steps));
                    }
                }
                NodeKind::DiscriminatedUnion(body) => match current_lua {
                    LuaValue::Table(t) => {
                        let disc_lua = t
                            .hash
                            .iter()
                            .find(|(k, _)| {
                                matches!(k, LuaValue::Bytes(b) if b.as_slice() == body.key.as_bytes())
                            })
                            .map(|(_, v)| v);
                        match disc_lua {
                            None => result = Some(Ok(ZerxValue::Object(Map::new()))),
                            Some(disc_val) => {
                                let (disc_key_opt, placeholder) = lua_discriminant_map(disc_val);
                                match disc_key_opt {
                                    None => {
                                        let mut obj = Map::new();
                                        obj.insert(body.key.clone(), placeholder);
                                        result = Some(Ok(ZerxValue::Object(obj)));
                                    }
                                    Some(disc_key) => match body.map.get(&disc_key) {
                                        Some(&idx) => {
                                            next =
                                                Some((body.variants[idx], current_lua, steps + 1));
                                        }
                                        None => {
                                            let mut obj = Map::new();
                                            obj.insert(body.key.clone(), placeholder);
                                            result = Some(Ok(ZerxValue::Object(obj)));
                                        }
                                    },
                                }
                            }
                        }
                    }
                    _ => result = Some(Ok(base_convert(current_lua))),
                },
                NodeKind::String | NodeKind::Enum(_) | NodeKind::Uri | NodeKind::Url => {
                    result = Some(match current_lua {
                        LuaValue::Bytes(b) => Ok(bytes_to_string_or_bytes(b)),
                        LuaValue::Table(_) => free_convert(current_lua, ctx),
                        _ => Ok(base_convert(current_lua)),
                    });
                }
                NodeKind::Literal(c) => {
                    result = Some(if matches!(c, ZerxValue::String(_)) {
                        match current_lua {
                            LuaValue::Bytes(b) => Ok(bytes_to_string_or_bytes(b)),
                            LuaValue::Table(_) => free_convert(current_lua, ctx),
                            _ => Ok(base_convert(current_lua)),
                        }
                    } else {
                        match current_lua {
                            LuaValue::Table(_) => free_convert(current_lua, ctx),
                            _ => Ok(base_convert(current_lua)),
                        }
                    });
                }
                NodeKind::Buffer => {
                    result = Some(match current_lua {
                        LuaValue::Bytes(b) => Ok(ZerxValue::Bytes(b.clone())),
                        LuaValue::Table(_) => free_convert(current_lua, ctx),
                        _ => Ok(base_convert(current_lua)),
                    });
                }
                NodeKind::Any | NodeKind::Json | NodeKind::JsonSchema => {
                    result = Some(free_convert(current_lua, ctx));
                }
                NodeKind::Number { .. } | NodeKind::Boolean | NodeKind::Null => {
                    result = Some(match current_lua {
                        LuaValue::Table(_) => free_convert(current_lua, ctx),
                        _ => Ok(base_convert(current_lua)),
                    });
                }
                NodeKind::Array(_)
                | NodeKind::Tuple(_)
                | NodeKind::Record(_)
                | NodeKind::Object(_) => {
                    result = Some(Ok(base_convert(current_lua)));
                }
            }
        } else {
            let outcome = result.take().expect("transform result to deliver");
            let Some(frame) = frames.pop() else {
                return outcome;
            };
            match frame {
                LuaFrame::Union {
                    id,
                    lua,
                    variants,
                    next_index,
                    mut errors,
                    steps,
                } => match outcome {
                    Ok(transformed) => {
                        match arena.parse_node(variants[next_index - 1], transformed.clone(), 0) {
                            Ok(_) => {
                                result = Some(Ok(transformed));
                            }
                            Err(e) if crate::compiled::is_resource_exhaustion(&e) => {
                                result = Some(Err(e));
                            }
                            Err(e) => {
                                errors.push(e);
                                if next_index < variants.len() {
                                    frames.push(LuaFrame::Union {
                                        id,
                                        lua,
                                        variants,
                                        next_index: next_index + 1,
                                        errors,
                                        steps,
                                    });
                                    next = Some((variants[next_index], lua, steps));
                                } else {
                                    result = Some(union_fallback(arena, id, lua, errors, ctx));
                                }
                            }
                        }
                    }
                    Err(e) => {
                        if crate::compiled::is_resource_exhaustion(&e) {
                            result = Some(Err(e));
                        } else {
                            errors.push(e);
                            if next_index < variants.len() {
                                frames.push(LuaFrame::Union {
                                    id,
                                    lua,
                                    variants,
                                    next_index: next_index + 1,
                                    errors,
                                    steps,
                                });
                                next = Some((variants[next_index], lua, steps));
                            } else {
                                result = Some(union_fallback(arena, id, lua, errors, ctx));
                            }
                        }
                    }
                },
                LuaFrame::OneOf {
                    id,
                    lua,
                    variants,
                    next_index,
                    mut errors,
                    mut successes,
                    steps,
                } => {
                    let mut advance = true;
                    match outcome {
                        Ok(transformed) => {
                            match arena.parse_node(variants[next_index - 1], transformed.clone(), 0)
                            {
                                Ok(_) => successes.push(transformed),
                                Err(e) if crate::compiled::is_resource_exhaustion(&e) => {
                                    result = Some(Err(e));
                                    advance = false;
                                }
                                Err(e) => errors.push(e),
                            }
                        }
                        Err(e) => {
                            if crate::compiled::is_resource_exhaustion(&e) {
                                result = Some(Err(e));
                                advance = false;
                            } else {
                                errors.push(e);
                            }
                        }
                    }
                    if advance {
                        if next_index < variants.len() {
                            frames.push(LuaFrame::OneOf {
                                id,
                                lua,
                                variants,
                                next_index: next_index + 1,
                                errors,
                                successes,
                                steps,
                            });
                            next = Some((variants[next_index], lua, steps));
                        } else {
                            result = Some(match successes.len() {
                                1 => Ok(successes.pop().expect("one success collected")),
                                0 => union_fallback(arena, id, lua, errors, ctx),
                                n => {
                                    let err = crate::types::one_of_ambiguous_error(n);
                                    defer_semantic_error(
                                        arena,
                                        id,
                                        successes.into_iter().next(),
                                        err,
                                    )
                                }
                            });
                        }
                    }
                }
                LuaFrame::Container {
                    mut out,
                    tasks,
                    next: mut next_idx,
                } => {
                    let segment = tasks[next_idx].0.clone();
                    match outcome {
                        Err(e) => {
                            ctx.exit_table();
                            result = Some(Err(prepend(e, segment)));
                        }
                        Ok(value) => {
                            out.push(&segment, value);
                            next_idx += 1;
                            match advance_container(&mut out, &tasks, &mut next_idx, ctx) {
                                ContainerAdvance::Eval(node_id, child_lua) => {
                                    frames.push(LuaFrame::Container {
                                        out,
                                        tasks,
                                        next: next_idx,
                                    });
                                    next = Some((node_id, child_lua, 0));
                                }
                                ContainerAdvance::Finished(value) => {
                                    ctx.exit_table();
                                    result = Some(Ok(value));
                                }
                                ContainerAdvance::Error(err) => {
                                    ctx.exit_table();
                                    result = Some(Err(err));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

fn union_fallback(
    arena: &Arena,
    id: NodeId,
    lua: &LuaValue,
    errors: Vec<ZerxError>,
    ctx: &mut TransformCtx,
) -> Result<ZerxValue, ZerxError> {
    let err = ZerxError::union(Vec::new(), errors);
    let candidate = match free_convert(lua, ctx) {
        Ok(v) => Some(v),
        Err(e) if crate::compiled::is_resource_exhaustion(&e) => return Err(e),
        Err(_) => None,
    };
    defer_semantic_error(arena, id, candidate, err)
}

fn defer_semantic_error(
    arena: &Arena,
    id: NodeId,
    candidate: Option<ZerxValue>,
    err: ZerxError,
) -> Result<ZerxValue, ZerxError> {
    match candidate {
        Some(v) => match arena.parse_node(id, v.clone(), 0) {
            Ok(_) => Err(err),
            Err(parse_err) if crate::compiled::is_resource_exhaustion(&parse_err) => Err(parse_err),
            Err(_) => Ok(v),
        },
        None => Err(err),
    }
}

// ---------------------------------------------------------------------------
// Discriminator mapping (Boolean/Integer/UTF-8 Bytes → keyable)
// ---------------------------------------------------------------------------

fn lua_discriminant_map(lua: &LuaValue) -> (Option<DiscriminantKey>, ZerxValue) {
    match lua {
        LuaValue::Boolean(b) => (Some(DiscriminantKey::Bool(*b)), ZerxValue::Bool(*b)),
        LuaValue::Integer(n) => (Some(DiscriminantKey::Int(*n as i128)), ZerxValue::I64(*n)),
        LuaValue::Bytes(b) => match std::str::from_utf8(b) {
            Ok(s) => (
                Some(DiscriminantKey::Str(s.to_string())),
                ZerxValue::String(s.to_string()),
            ),
            Err(_) => (None, ZerxValue::Null),
        },
        // An integral float keys as its integer; Table, Nil, non-integral
        // floats and non-UTF-8 Bytes are non-keyable. Null is the sentinel.
        LuaValue::Float(f) => (crate::types::float_discriminant_key(*f), ZerxValue::Null),
        _ => (None, ZerxValue::Null),
    }
}

// ---------------------------------------------------------------------------
// Key decoding — Bytes with valid UTF-8 only
// ---------------------------------------------------------------------------

fn decode_key(key: &LuaValue) -> Result<String, ZerxError> {
    match key {
        LuaValue::Bytes(b) => std::str::from_utf8(b).map(|s| s.to_string()).map_err(|_| {
            ZerxError::new(
                ErrorCode::LUA_INVALID_KEY,
                format!("hash key is not valid UTF-8 (len={})", b.len()),
            )
        }),
        other => Err(ZerxError::new(
            ErrorCode::LUA_INVALID_KEY,
            format!(
                "hash key must be a UTF-8 byte string, got {}",
                lua_type_name(other)
            ),
        )),
    }
}

fn lua_type_name(v: &LuaValue) -> &'static str {
    match v {
        LuaValue::Nil => "nil",
        LuaValue::Boolean(_) => "boolean",
        LuaValue::Integer(_) => "integer",
        LuaValue::Float(_) => "float",
        LuaValue::Bytes(_) => "bytes",
        LuaValue::Table(_) => "table",
    }
}

// ---------------------------------------------------------------------------
// base_convert — schema-independent leaf mapping
// ---------------------------------------------------------------------------

fn base_convert(lua: &LuaValue) -> ZerxValue {
    match lua {
        LuaValue::Nil => ZerxValue::Null,
        LuaValue::Boolean(b) => ZerxValue::Bool(*b),
        LuaValue::Integer(n) => ZerxValue::I64(*n),
        LuaValue::Float(f) => ZerxValue::F64(*f),
        LuaValue::Bytes(b) => ZerxValue::Bytes(b.clone()),
        LuaValue::Table(_) => unreachable!("Table must not reach base_convert"),
    }
}

// ---------------------------------------------------------------------------
// free_convert — schema-independent mapping
// ---------------------------------------------------------------------------

fn free_convert(lua: &LuaValue, ctx: &mut TransformCtx) -> Result<ZerxValue, ZerxError> {
    let LuaValue::Table(root) = lua else {
        return Ok(free_scalar(lua));
    };
    let base = ctx.tables;
    let result = free_convert_tree(root, ctx);
    ctx.tables = base;
    result
}

enum FreeFrame<'a> {
    Array {
        items: std::iter::Enumerate<std::slice::Iter<'a, LuaValue>>,
        out: Vec<ZerxValue>,
    },
    Object {
        entries: std::iter::Enumerate<std::slice::Iter<'a, (LuaValue, LuaValue)>>,
        out: Map,
    },
}

impl<'a> FreeFrame<'a> {
    fn open(t: &'a LuaTable, ctx: &mut TransformCtx) -> Result<Self, ZerxError> {
        ctx.enter_table()?;
        let has_array = !t.array.is_empty();
        let has_hash = !t.hash.is_empty();
        if has_array && has_hash {
            return Err(ZerxError::new(
                ErrorCode::LUA_SHAPE_MISMATCH,
                "mixed table (non-empty array and hash parts) cannot be represented as a single value",
            ));
        }
        Ok(if has_hash {
            FreeFrame::Object {
                entries: t.hash.iter().enumerate(),
                out: Map::new(),
            }
        } else {
            FreeFrame::Array {
                items: t.array.iter().enumerate(),
                out: Vec::with_capacity(t.array.len()),
            }
        })
    }

    fn next_child(&mut self, path: &[String]) -> Result<Option<(String, &'a LuaValue)>, ZerxError> {
        match self {
            FreeFrame::Array { items, .. } => Ok(items.next().map(|(i, v)| (i.to_string(), v))),
            FreeFrame::Object { entries, .. } => match entries.next() {
                None => Ok(None),
                Some((i, (k, v))) => match decode_key(k) {
                    Ok(key) => Ok(Some((key, v))),
                    Err(e) => Err(at_path(e, path, Some(i.to_string()))),
                },
            },
        }
    }

    fn push(&mut self, segment: String, value: ZerxValue) {
        match self {
            FreeFrame::Array { out, .. } => out.push(value),
            FreeFrame::Object { out, .. } => {
                out.insert(segment, value);
            }
        }
    }

    fn finish(self) -> ZerxValue {
        match self {
            FreeFrame::Array { out, .. } => ZerxValue::Array(out),
            FreeFrame::Object { out, .. } => ZerxValue::Object(out),
        }
    }
}

fn free_convert_tree(root: &LuaTable, ctx: &mut TransformCtx) -> Result<ZerxValue, ZerxError> {
    let mut stack = vec![FreeFrame::open(root, ctx)?];
    let mut path: Vec<String> = Vec::new();
    loop {
        let top = stack.last_mut().expect("walk keeps at least one frame");
        match top.next_child(&path)? {
            Some((segment, LuaValue::Table(t))) => {
                path.push(segment);
                let frame = FreeFrame::open(t, ctx).map_err(|e| at_path(e, &path, None))?;
                stack.push(frame);
            }
            Some((segment, leaf)) => top.push(segment, free_scalar(leaf)),
            None => {
                let done = stack.pop().expect("top frame present").finish();
                ctx.exit_table();
                match stack.last_mut() {
                    None => return Ok(done),
                    Some(parent) => {
                        let segment = path.pop().expect("one segment per child frame");
                        parent.push(segment, done);
                    }
                }
            }
        }
    }
}

fn free_scalar(lua: &LuaValue) -> ZerxValue {
    match lua {
        LuaValue::Nil => ZerxValue::Null,
        LuaValue::Boolean(b) => ZerxValue::Bool(*b),
        LuaValue::Integer(n) => ZerxValue::I64(*n),
        LuaValue::Float(f) => ZerxValue::F64(*f),
        LuaValue::Bytes(b) => bytes_to_string_or_bytes(b),
        LuaValue::Table(_) => unreachable!("tables are walked by free_convert_tree"),
    }
}

fn at_path(mut e: ZerxError, path: &[String], entry: Option<String>) -> ZerxError {
    let mut full: Vec<String> = path.to_vec();
    full.extend(entry);
    full.append(&mut e.path);
    e.path = full;
    e
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn bytes_to_string_or_bytes(b: &[u8]) -> ZerxValue {
    match std::str::from_utf8(b) {
        Ok(s) => ZerxValue::String(s.to_string()),
        Err(_) => ZerxValue::Bytes(b.to_vec()),
    }
}

fn prepend(mut e: ZerxError, segment: impl Into<String>) -> ZerxError {
    e.path.insert(0, segment.into());
    e
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        any, array, boolean, buffer, discriminated_union, json, literal, null, number, object,
        record, string, tuple, union, Modify, Schema, MAX_PARSE_DEPTH,
    };

    fn bytes(b: &[u8]) -> LuaValue {
        LuaValue::Bytes(b.to_vec())
    }

    fn table(array: Vec<LuaValue>, hash: Vec<(LuaValue, LuaValue)>) -> LuaValue {
        LuaValue::Table(LuaTable { array, hash })
    }

    fn hash_entry(key: &str, val: LuaValue) -> (LuaValue, LuaValue) {
        (LuaValue::Bytes(key.as_bytes().to_vec()), val)
    }

    // --- string vs buffer disambiguation ---

    #[test]
    fn string_accepts_utf8_bytes() {
        let schema: Schema = string().into();
        let result = schema
            .compile()
            .unwrap()
            .validate_lua(&bytes(b"hello"))
            .unwrap();
        assert!(
            result.is_identical(&ZerxValue::String("hello".to_string())),
            "expected identical representation"
        );
    }

    #[test]
    fn string_on_non_utf8_bytes_yields_type_mismatch() {
        let schema: Schema = string().into();
        let result = schema
            .compile()
            .unwrap()
            .validate_lua(&bytes(&[0xFF, 0xFE]));
        let err = result.unwrap_err();
        assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
        assert_eq!(err.received.as_deref(), Some("bytes"));
    }

    #[test]
    fn buffer_accepts_non_utf8_bytes() {
        let schema: Schema = buffer().into();
        let raw = vec![0xFF, 0xFE, 0x00];
        let result = schema
            .compile()
            .unwrap()
            .validate_lua(&bytes(&raw))
            .unwrap();
        assert!(
            result.is_identical(&ZerxValue::Bytes(raw)),
            "expected identical representation"
        );
    }

    #[test]
    fn buffer_accepts_utf8_bytes_unchanged() {
        let schema: Schema = buffer().into();
        let raw = b"hello".to_vec();
        let result = schema
            .compile()
            .unwrap()
            .validate_lua(&bytes(&raw))
            .unwrap();
        assert!(
            result.is_identical(&ZerxValue::Bytes(raw)),
            "expected identical representation"
        );
    }

    // --- table → array ---

    #[test]
    fn array_from_pure_sequence() {
        let schema: Schema = array(number()).into();
        let t = table(vec![LuaValue::Integer(1), LuaValue::Integer(2)], vec![]);
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        assert!(
            result.is_identical(&ZerxValue::Array(vec![
                ZerxValue::I64(1),
                ZerxValue::I64(2)
            ])),
            "expected identical representation"
        );
    }

    #[test]
    fn unique_items_rejects_integer_and_float_duplicates() {
        let schema: Schema = array(number()).unique_items().into();
        let t = table(vec![LuaValue::Integer(1), LuaValue::Float(1.0)], vec![]);
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(err.code, ErrorCode::ARRAY_NOT_UNIQUE);

        let duplicate = table(vec![LuaValue::Float(1.0), LuaValue::Float(1.0)], vec![]);
        let err = schema
            .compile()
            .unwrap()
            .validate_lua(&duplicate)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::ARRAY_NOT_UNIQUE);
    }

    #[test]
    fn array_with_hash_part_yields_shape_mismatch() {
        let schema: Schema = array(number()).into();
        let t = table(
            vec![LuaValue::Integer(1)],
            vec![hash_entry("x", LuaValue::Integer(2))],
        );
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(err.code, ErrorCode::LUA_SHAPE_MISMATCH);
        assert!(
            err.path.is_empty(),
            "shape mismatch at root has empty path, got {:?}",
            err.path
        );
    }

    // --- table → object / record ---

    #[test]
    fn object_from_hash_only_table() {
        let schema: Schema = object([("x", number().into())]).into();
        let t = table(vec![], vec![hash_entry("x", LuaValue::Integer(42))]);
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        let mut expected = crate::Map::new();
        expected.insert("x".to_string(), ZerxValue::I64(42));
        assert!(
            result.is_identical(&ZerxValue::Object(expected)),
            "expected identical representation"
        );
    }

    #[test]
    fn object_with_array_part_yields_shape_mismatch() {
        let schema: Schema = object([("x", number().into())]).into();
        let t = table(
            vec![LuaValue::Integer(1)],
            vec![hash_entry("x", LuaValue::Integer(2))],
        );
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(err.code, ErrorCode::LUA_SHAPE_MISMATCH);
        assert!(
            err.path.is_empty(),
            "shape mismatch at root has empty path, got {:?}",
            err.path
        );
    }

    #[test]
    fn object_non_string_hash_key_yields_invalid_key() {
        let schema: Schema = object([("x", number().into())]).into();
        let t = table(vec![], vec![(LuaValue::Integer(1), LuaValue::Integer(42))]);
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(err.code, ErrorCode::LUA_INVALID_KEY);
        // Position 0 in the hash is prepended as the path segment.
        assert_eq!(
            err.path,
            vec!["0"],
            "invalid key at hash[0] has path [\"0\"], got {:?}",
            err.path
        );
    }

    #[test]
    fn object_non_utf8_hash_key_yields_invalid_key() {
        let schema: Schema = object([("x", number().into())]).into();
        let t = table(
            vec![],
            vec![(LuaValue::Bytes(vec![0xFF, 0xFE]), LuaValue::Integer(42))],
        );
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(err.code, ErrorCode::LUA_INVALID_KEY);
        assert_eq!(
            err.path,
            vec!["0"],
            "invalid key at hash[0] has path [\"0\"], got {:?}",
            err.path
        );
    }

    #[test]
    fn record_from_hash_only_table() {
        let schema: Schema = record(number()).into();
        let t = table(
            vec![],
            vec![
                hash_entry("a", LuaValue::Integer(1)),
                hash_entry("b", LuaValue::Integer(2)),
            ],
        );
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        let mut expected = crate::Map::new();
        expected.insert("a".to_string(), ZerxValue::I64(1));
        expected.insert("b".to_string(), ZerxValue::I64(2));
        assert!(
            result.is_identical(&ZerxValue::Object(expected)),
            "expected identical representation"
        );
    }

    #[test]
    fn record_with_array_part_yields_shape_mismatch() {
        let schema: Schema = record(number()).into();
        let t = table(vec![LuaValue::Integer(1)], vec![]);
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(err.code, ErrorCode::LUA_SHAPE_MISMATCH);
    }

    // --- object semantics via parse flow ---

    #[test]
    fn unknown_key_strict_yields_unknown_property() {
        let schema: Schema = object([("x", number().into())]).into();
        let t = table(vec![], vec![hash_entry("y", LuaValue::Integer(1))]);
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(err.code, ErrorCode::UNKNOWN_PROPERTY);
        assert_eq!(err.path, vec!["y"]);
    }

    #[test]
    fn missing_optional_field_omitted() {
        let schema: Schema = object([("x", number().optional().into())]).into();
        let t = table(vec![], vec![]);
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        assert!(
            result.is_identical(&ZerxValue::Object(crate::Map::new())),
            "expected identical representation"
        );
    }

    #[test]
    fn missing_defaulted_field_gets_default() {
        let schema: Schema =
            object([("x", number().optional().default(ZerxValue::I64(99)).into())]).into();
        let t = table(vec![], vec![]);
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        let mut expected = crate::Map::new();
        expected.insert("x".to_string(), ZerxValue::I64(99));
        assert!(
            result.is_identical(&ZerxValue::Object(expected)),
            "expected identical representation"
        );
    }

    // --- precedence: unknown key beats nested value error ---

    #[test]
    fn precedence_unknown_key_beats_nested_value_error() {
        // Strict object with field "a" (inner object) and unknown key "x".
        // The value of "a" is a mixed table (unrepresentable), but "x" is unknown.
        // UNKNOWN_PROPERTY on "x" must win.
        let inner = object([("z", number().into())]).into();
        let schema: Schema = object([("a", inner)]).into();
        let mixed_table = table(
            vec![LuaValue::Integer(1)],
            vec![hash_entry("z", LuaValue::Integer(2))],
        );
        let t = table(
            vec![],
            vec![
                hash_entry("x", LuaValue::Integer(99)), // unknown key
                hash_entry("a", mixed_table),           // value is unrepresentable
            ],
        );
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(
            err.code,
            ErrorCode::UNKNOWN_PROPERTY,
            "expected UNKNOWN_PROPERTY on 'x', got {:?}",
            err
        );
        assert_eq!(err.path, vec!["x"]);
    }

    // --- precedence: tuple length beats element error ---

    #[test]
    fn precedence_tuple_length_beats_element_error() {
        // tuple([string(), number()]) fed a 3-element array — TUPLE_LENGTH_MISMATCH,
        // even though one element is a Table (which might error in element conversion).
        let schema: Schema = tuple([string().into(), number().into()]).into();
        let t = table(
            vec![
                bytes(b"hello"),
                LuaValue::Integer(1),
                table(
                    vec![LuaValue::Integer(1)],
                    vec![hash_entry("x", LuaValue::Integer(2))],
                ), // mixed — unrepresentable
            ],
            vec![],
        );
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(
            err.code,
            ErrorCode::TUPLE_LENGTH_MISMATCH,
            "expected TUPLE_LENGTH_MISMATCH, got {:?}",
            err
        );
    }

    // --- precedence: discriminator beats body error ---

    #[test]
    fn precedence_discriminator_beats_body_error() {
        // discriminated_union fed a table with an absent discriminator AND an
        // unrepresentable (mixed) field value — INVALID_DISCRIMINANT must win.
        let schema: Schema = discriminated_union(
            "kind",
            [object([("kind", literal("a").into()), ("data", number().into())]).into()],
        )
        .into();
        let mixed = table(
            vec![LuaValue::Integer(1)],
            vec![hash_entry("x", LuaValue::Integer(2))],
        );
        let t = table(
            vec![],
            vec![
                // "kind" is absent; "data" has an unrepresentable value
                hash_entry("data", mixed),
            ],
        );
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(
            err.code,
            ErrorCode::INVALID_DISCRIMINANT,
            "expected INVALID_DISCRIMINANT, got {:?}",
            err
        );
    }

    // --- scalars ---

    #[test]
    fn integer_to_number() {
        let schema: Schema = number().into();
        let result = schema
            .compile()
            .unwrap()
            .validate_lua(&LuaValue::Integer(7))
            .unwrap();
        assert!(
            result.is_identical(&ZerxValue::I64(7)),
            "expected identical representation"
        );
    }

    #[test]
    fn integer_to_number_int() {
        let schema: Schema = number().int().into();
        let result = schema
            .compile()
            .unwrap()
            .validate_lua(&LuaValue::Integer(7))
            .unwrap();
        assert!(
            result.is_identical(&ZerxValue::I64(7)),
            "expected identical representation"
        );
    }

    #[test]
    fn float_with_fract_under_int_constraint_fails() {
        let schema: Schema = number().int().into();
        let err = schema
            .compile()
            .unwrap()
            .validate_lua(&LuaValue::Float(1.5))
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::NOT_INTEGER);
    }

    #[test]
    fn boolean_value() {
        let schema: Schema = boolean().into();
        let result = schema
            .compile()
            .unwrap()
            .validate_lua(&LuaValue::Boolean(true))
            .unwrap();
        assert!(
            result.is_identical(&ZerxValue::Bool(true)),
            "expected identical representation"
        );
    }

    #[test]
    fn nil_under_nullable_string() {
        let schema: Schema = string().nullable().into();
        let result = schema
            .compile()
            .unwrap()
            .validate_lua(&LuaValue::Nil)
            .unwrap();
        assert!(
            result.is_identical(&ZerxValue::Null),
            "expected identical representation"
        );
    }

    #[test]
    fn nil_under_non_nullable_string_fails() {
        let schema: Schema = string().into();
        let err = schema
            .compile()
            .unwrap()
            .validate_lua(&LuaValue::Nil)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
    }

    #[test]
    fn nil_under_nullable_object() {
        let schema: Schema = object([("a", string().into())]).nullable().into();
        assert!(
            schema
                .compile()
                .unwrap()
                .validate_lua(&LuaValue::Nil)
                .unwrap()
                .is_identical(&ZerxValue::Null),
            "expected identical representation"
        );

        let plain: Schema = object([("a", string().into())]).into();
        assert_eq!(
            plain
                .compile()
                .unwrap()
                .validate_lua(&LuaValue::Nil)
                .unwrap_err()
                .code,
            ErrorCode::TYPE_MISMATCH
        );
    }

    // --- nested: object containing buffer and string fields ---

    #[test]
    fn nested_buffer_and_string_fields() {
        let schema: Schema = object([("name", string().into()), ("data", buffer().into())]).into();
        let raw = vec![0xFF, 0xFE];
        let t = table(
            vec![],
            vec![
                hash_entry("name", bytes(b"alice")),
                (
                    LuaValue::Bytes(b"data".to_vec()),
                    LuaValue::Bytes(raw.clone()),
                ),
            ],
        );
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        let mut expected = crate::Map::new();
        expected.insert("name".to_string(), ZerxValue::String("alice".to_string()));
        expected.insert("data".to_string(), ZerxValue::Bytes(raw));
        assert!(
            result.is_identical(&ZerxValue::Object(expected)),
            "expected identical representation"
        );
    }

    // --- union ---

    #[test]
    fn union_utf8_bytes_resolves_string_first() {
        let schema: Schema = union([string().into(), buffer().into()]).into();
        let result = schema
            .compile()
            .unwrap()
            .validate_lua(&bytes(b"hello"))
            .unwrap();
        assert!(
            result.is_identical(&ZerxValue::String("hello".to_string())),
            "expected identical representation"
        );
    }

    #[test]
    fn union_non_utf8_bytes_falls_through_to_buffer() {
        let schema: Schema = union([string().into(), buffer().into()]).into();
        let raw = vec![0xFF, 0xFE];
        let result = schema
            .compile()
            .unwrap()
            .validate_lua(&bytes(&raw))
            .unwrap();
        assert!(
            result.is_identical(&ZerxValue::Bytes(raw)),
            "expected identical representation"
        );
    }

    // --- oneOf ---

    #[test]
    fn one_of_counts_matches_exactly() {
        let s = crate::types::one_of([string().into(), number().into()]);
        assert!(
            s.compile()
                .unwrap()
                .validate_lua(&bytes(b"hi"))
                .unwrap()
                .is_identical(&ZerxValue::String("hi".to_string())),
            "expected identical representation"
        );
        assert_eq!(
            s.compile()
                .unwrap()
                .validate_lua(&LuaValue::Boolean(true))
                .unwrap_err()
                .code,
            ErrorCode::UNION_MISMATCH
        );

        let two = crate::types::one_of([number().into(), number().int().into()]);
        assert_eq!(
            two.compile()
                .unwrap()
                .validate_lua(&LuaValue::Integer(1))
                .unwrap_err()
                .code,
            ErrorCode::ONE_OF_AMBIGUOUS
        );
    }

    // --- union / oneOf error precedence matches native validation ---

    #[test]
    fn union_failure_in_later_field_does_not_preempt_earlier_field() {
        let schema: Schema = object([
            ("a", number().into()),
            ("b", union([string().into(), boolean().into()]).into()),
        ])
        .into();
        let lua = table(
            vec![],
            vec![
                hash_entry("a", bytes(b"x")),
                hash_entry("b", table(vec![], vec![])),
            ],
        );
        let err = schema.compile().unwrap().validate_lua(&lua).unwrap_err();
        let native = schema
            .compile()
            .unwrap()
            .validate(&serde_json::json!({"a": "x", "b": []}))
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
        assert_eq!(err.path, vec!["a".to_string()]);
        assert_eq!((err.code, err.path), (native.code, native.path));
    }

    #[test]
    fn one_of_failure_in_later_field_does_not_preempt_earlier_field() {
        let schema: Schema = object([
            ("a", number().into()),
            (
                "b",
                crate::types::one_of([number().into(), number().int().into()]),
            ),
        ])
        .into();
        let lua = table(
            vec![],
            vec![
                hash_entry("a", bytes(b"x")),
                hash_entry("b", LuaValue::Integer(1)),
            ],
        );
        let err = schema.compile().unwrap().validate_lua(&lua).unwrap_err();
        assert_eq!(err.code, ErrorCode::TYPE_MISMATCH);
        assert_eq!(err.path, vec!["a".to_string()]);
    }

    #[test]
    fn union_only_failure_still_reports_union_mismatch_with_inner_errors() {
        let schema: Schema =
            object([("b", union([string().into(), boolean().into()]).into())]).into();
        let lua = table(vec![], vec![hash_entry("b", table(vec![], vec![]))]);
        let err = schema.compile().unwrap().validate_lua(&lua).unwrap_err();
        assert_eq!(err.code, ErrorCode::UNION_MISMATCH);
        assert_eq!(err.path, vec!["b".to_string()]);
        assert_eq!(err.inner_errors.len(), 2);
    }

    #[test]
    fn one_of_ambiguity_in_field_still_reported() {
        let schema: Schema = object([(
            "b",
            crate::types::one_of([number().into(), number().int().into()]),
        )])
        .into();
        let lua = table(vec![], vec![hash_entry("b", LuaValue::Integer(1))]);
        let err = schema.compile().unwrap().validate_lua(&lua).unwrap_err();
        assert_eq!(err.code, ErrorCode::ONE_OF_AMBIGUOUS);
        assert_eq!(err.path, vec!["b".to_string()]);
    }

    #[test]
    fn union_variant_selection_output_unchanged() {
        // The directed transform still selects the variant: bytes stay raw
        // under `buffer`, and decode under `string`.
        let s: Schema = union([buffer().into(), string().into()]).into();
        assert!(
            s.compile()
                .unwrap()
                .validate_lua(&bytes(b"ab"))
                .unwrap()
                .is_identical(&ZerxValue::Bytes(b"ab".to_vec())),
            "expected identical representation"
        );
        let s: Schema = union([number().into(), string().into()]).into();
        assert!(
            s.compile()
                .unwrap()
                .validate_lua(&bytes(b"ab"))
                .unwrap()
                .is_identical(&ZerxValue::String("ab".to_string())),
            "expected identical representation"
        );
    }

    #[test]
    fn union_rejects_value_only_its_free_form_would_satisfy() {
        // Fail closed: a free conversion that some variant would accept must
        // not turn a directed-transform rejection into acceptance.
        // `array(string())` rejects a non-UTF-8 byte element under the
        // directed transform (it stays bytes); free conversion keeps it bytes
        // too, so both reject — the union stays rejected.
        let s: Schema = union([array(string()).into(), boolean().into()]).into();
        let lua = table(vec![bytes(&[0xFF])], vec![]);
        assert_eq!(
            s.compile().unwrap().validate_lua(&lua).unwrap_err().code,
            ErrorCode::UNION_MISMATCH
        );
    }

    // --- discriminated_union with all key kinds ---

    #[test]
    fn discriminated_union_bytes_string_discriminator() {
        let schema: Schema = discriminated_union(
            "kind",
            [
                object([("kind", literal("foo").into()), ("val", number().into())]).into(),
                object([("kind", literal("bar").into()), ("val", string().into())]).into(),
            ],
        )
        .into();
        let t = table(
            vec![],
            vec![
                hash_entry("kind", bytes(b"foo")),
                hash_entry("val", LuaValue::Integer(42)),
            ],
        );
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        let mut expected = crate::Map::new();
        expected.insert("kind".to_string(), ZerxValue::String("foo".to_string()));
        expected.insert("val".to_string(), ZerxValue::I64(42));
        assert!(
            result.is_identical(&ZerxValue::Object(expected)),
            "expected identical representation"
        );
    }

    #[test]
    fn discriminated_union_boolean_discriminator() {
        let schema: Schema = discriminated_union(
            "active",
            [
                object([("active", literal(true).into()), ("val", number().into())]).into(),
                object([("active", literal(false).into()), ("val", string().into())]).into(),
            ],
        )
        .into();
        let t = table(
            vec![],
            vec![
                (LuaValue::Bytes(b"active".to_vec()), LuaValue::Boolean(true)),
                hash_entry("val", LuaValue::Integer(99)),
            ],
        );
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        let mut expected = crate::Map::new();
        expected.insert("active".to_string(), ZerxValue::Bool(true));
        expected.insert("val".to_string(), ZerxValue::I64(99));
        assert!(
            result.is_identical(&ZerxValue::Object(expected)),
            "expected identical representation"
        );
    }

    #[test]
    fn discriminated_union_integer_discriminator() {
        let schema: Schema = discriminated_union(
            "code",
            [
                object([("code", literal(1i64).into()), ("msg", string().into())]).into(),
                object([("code", literal(2i64).into()), ("msg", string().into())]).into(),
            ],
        )
        .into();
        let t = table(
            vec![],
            vec![
                (LuaValue::Bytes(b"code".to_vec()), LuaValue::Integer(2)),
                hash_entry("msg", bytes(b"ok")),
            ],
        );
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        let mut expected = crate::Map::new();
        expected.insert("code".to_string(), ZerxValue::I64(2));
        expected.insert("msg".to_string(), ZerxValue::String("ok".to_string()));
        assert!(
            result.is_identical(&ZerxValue::Object(expected)),
            "expected identical representation"
        );
    }

    #[test]
    fn discriminated_union_integral_float_discriminator() {
        let schema: Schema = discriminated_union(
            "code",
            [
                object([("code", literal(1i64).into()), ("msg", string().into())]).into(),
                object([("code", literal(2i64).into()), ("msg", string().into())]).into(),
            ],
        )
        .into();

        let t = table(
            vec![],
            vec![
                (LuaValue::Bytes(b"code".to_vec()), LuaValue::Float(1.0)),
                hash_entry("msg", bytes(b"ok")),
            ],
        );
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        let mut expected = crate::Map::new();
        expected.insert("code", ZerxValue::F64(1.0));
        expected.insert("msg", ZerxValue::String("ok".to_string()));
        assert!(result.is_identical(&ZerxValue::Object(expected)));

        for f in [3.0, 1.5] {
            let t = table(
                vec![],
                vec![
                    (LuaValue::Bytes(b"code".to_vec()), LuaValue::Float(f)),
                    hash_entry("msg", bytes(b"ok")),
                ],
            );
            let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
            assert_eq!(err.code, ErrorCode::INVALID_DISCRIMINANT, "float {f}");
        }

        let t = table(
            vec![],
            vec![
                (LuaValue::Bytes(b"code".to_vec()), LuaValue::Integer(1)),
                hash_entry("msg", bytes(b"ok")),
            ],
        );
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        let mut expected = crate::Map::new();
        expected.insert("code", ZerxValue::I64(1));
        expected.insert("msg", ZerxValue::String("ok".to_string()));
        assert!(result.is_identical(&ZerxValue::Object(expected)));
    }

    #[test]
    fn literal_object_accepts_reordered_lua_table() {
        let mut constant = crate::Map::new();
        constant.insert("a", ZerxValue::I64(1));
        constant.insert("b", ZerxValue::String("x".to_string()));
        let schema: Schema = literal(ZerxValue::Object(constant)).into();

        let t = table(
            vec![],
            vec![
                hash_entry("b", bytes(b"x")),
                hash_entry("a", LuaValue::Integer(1)),
            ],
        );
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        let keys: Vec<&str> = result.as_object().unwrap().iter().map(|(k, _)| k).collect();
        assert_eq!(keys, vec!["b", "a"]);
    }

    #[test]
    fn discriminated_union_wrong_discriminator_yields_invalid_discriminant() {
        let schema: Schema = discriminated_union(
            "kind",
            [object([("kind", literal("foo").into()), ("val", number().into())]).into()],
        )
        .into();
        let t = table(
            vec![],
            vec![
                hash_entry("kind", bytes(b"bar")),
                hash_entry("val", LuaValue::Integer(1)),
            ],
        );
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_DISCRIMINANT);
    }

    #[test]
    fn discriminated_union_absent_discriminator_yields_invalid_discriminant() {
        let schema: Schema =
            discriminated_union("kind", [object([("kind", literal("foo").into())]).into()]).into();
        let t = table(vec![], vec![]);
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_DISCRIMINANT);
    }

    // --- discriminator Miss path cannot fail with representability error ---

    #[test]
    fn discriminator_mixed_table_value_yields_invalid_discriminant_not_shape_mismatch() {
        let schema: Schema = discriminated_union(
            "kind",
            [object([("kind", literal("foo").into()), ("val", number().into())]).into()],
        )
        .into();
        // The discriminator field value is a mixed Table — non-keyable → Null placeholder.
        let mixed = table(
            vec![LuaValue::Integer(1)],
            vec![hash_entry("x", LuaValue::Integer(2))],
        );
        let t = table(vec![], vec![(LuaValue::Bytes(b"kind".to_vec()), mixed)]);
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(
            err.code,
            ErrorCode::INVALID_DISCRIMINANT,
            "expected INVALID_DISCRIMINANT, got {:?}",
            err
        );
    }

    #[test]
    fn discriminator_float_value_yields_invalid_discriminant() {
        let schema: Schema =
            discriminated_union("kind", [object([("kind", literal("foo").into())]).into()]).into();
        let t = table(
            vec![],
            vec![(LuaValue::Bytes(b"kind".to_vec()), LuaValue::Float(1.5))],
        );
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(err.code, ErrorCode::INVALID_DISCRIMINANT);
    }

    // --- compiled validation + depth ---

    #[test]
    fn object_validates() {
        let schema: Schema = object([("x", number().into())]).into();
        let t = table(vec![], vec![hash_entry("x", LuaValue::Integer(5))]);
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        let mut expected = crate::Map::new();
        expected.insert("x".to_string(), ZerxValue::I64(5));
        assert!(
            result.is_identical(&ZerxValue::Object(expected)),
            "expected identical representation"
        );
    }

    #[test]
    fn depth_exceeded_yields_parse_depth_exceeded() {
        // Build a schema: array(array(array(...))) nested MAX_PARSE_DEPTH + 2 deep.
        // Build a matching nested Lua table the same depth deep.
        let mut schema: Schema = null().into();
        for _ in 0..=(MAX_PARSE_DEPTH + 1) {
            schema = array(schema).into();
        }

        let mut val = LuaValue::Nil;
        for _ in 0..=(MAX_PARSE_DEPTH + 1) {
            val = table(vec![val], vec![]);
        }

        let err = schema.compile().unwrap().validate_lua(&val).unwrap_err();
        assert_eq!(
            err.code,
            ErrorCode::PARSE_DEPTH_EXCEEDED,
            "expected PARSE_DEPTH_EXCEEDED, got {:?}",
            err
        );
    }

    // --- any / json free-convert ---

    #[test]
    fn any_hash_only_nested_table_free_converts() {
        let schema: Schema = json().into();
        let inner = table(vec![], vec![hash_entry("n", LuaValue::Integer(1))]);
        let t = table(vec![], vec![hash_entry("inner", inner)]);
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        let mut inner_expected = crate::Map::new();
        inner_expected.insert("n".to_string(), ZerxValue::I64(1));
        let mut expected = crate::Map::new();
        expected.insert("inner".to_string(), ZerxValue::Object(inner_expected));
        assert!(
            result.is_identical(&ZerxValue::Object(expected)),
            "expected identical representation"
        );
    }

    #[test]
    fn any_bytes_key_table_yields_invalid_key() {
        let schema: Schema = json().into();
        let t = table(vec![], vec![(LuaValue::Integer(1), LuaValue::Integer(2))]);
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(err.code, ErrorCode::LUA_INVALID_KEY);
        assert_eq!(
            err.path,
            vec!["0"],
            "invalid key at hash[0] has path [\"0\"], got {:?}",
            err.path
        );
    }

    #[test]
    fn any_mixed_table_yields_shape_mismatch() {
        let schema: Schema = json().into();
        let t = table(
            vec![LuaValue::Integer(1)],
            vec![hash_entry("x", LuaValue::Integer(2))],
        );
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(err.code, ErrorCode::LUA_SHAPE_MISMATCH);
        assert!(
            err.path.is_empty(),
            "shape mismatch at root has empty path, got {:?}",
            err.path
        );
    }

    #[test]
    fn any_empty_table_yields_empty_array() {
        let schema: Schema = json().into();
        let t = table(vec![], vec![]);
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        assert!(
            result.is_identical(&ZerxValue::Array(vec![])),
            "expected identical representation"
        );
    }

    // --- Zex port: string/buffer disambiguation (R1 stricter expectations) ---

    #[test]
    fn port_bytes_decode_utf8_for_string_schema() {
        let schema: Schema = string().into();
        assert!(schema
            .compile()
            .unwrap()
            .validate_lua(&bytes(b"zerx"))
            .is_ok());
    }

    #[test]
    fn port_buffer_keeps_raw_bytes() {
        let schema: Schema = buffer().into();
        let raw = b"\x00\x01\x02".to_vec();
        let result = schema
            .compile()
            .unwrap()
            .validate_lua(&bytes(&raw))
            .unwrap();
        assert!(
            result.is_identical(&ZerxValue::Bytes(raw)),
            "expected identical representation"
        );
    }

    #[test]
    fn port_discriminant_bytes_selects_string_literal_variant() {
        // Zex: lua-union-literal-discriminant-bytes
        let schema: Schema = discriminated_union(
            "t",
            [
                object([("t", literal("ok").into()), ("v", number().into())]).into(),
                object([("t", literal("err").into()), ("v", string().into())]).into(),
            ],
        )
        .into();
        let t = table(
            vec![],
            vec![
                hash_entry("t", bytes(b"err")),
                hash_entry("v", bytes(b"bad")),
            ],
        );
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        let mut expected = crate::Map::new();
        expected.insert("t".to_string(), ZerxValue::String("err".to_string()));
        expected.insert("v".to_string(), ZerxValue::String("bad".to_string()));
        assert!(
            result.is_identical(&ZerxValue::Object(expected)),
            "expected identical representation"
        );
    }

    #[test]
    fn port_strict_rejects_non_string_key() {
        // R1: zerx errors on non-string keys; Zex silently ignores them
        let schema: Schema = object([("x", number().into())]).into();
        let t = table(vec![], vec![(LuaValue::Integer(1), LuaValue::Integer(42))]);
        let err = schema.compile().unwrap().validate_lua(&t).unwrap_err();
        assert_eq!(err.code, ErrorCode::LUA_INVALID_KEY);
    }

    // --- Zex port: 0-/1-based array tables ---

    #[test]
    fn port_1based_array_maps_to_zerx_array() {
        // Zex: lua arrays are 1-indexed; the array part (contiguous 1..=n) maps
        // directly to a ZerxValue::Array preserving element order.
        let schema: Schema = array(number()).into();
        let t = table(
            vec![
                LuaValue::Integer(10),
                LuaValue::Integer(20),
                LuaValue::Integer(30),
            ],
            vec![],
        );
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        assert!(
            result.is_identical(&ZerxValue::Array(vec![
                ZerxValue::I64(10),
                ZerxValue::I64(20),
                ZerxValue::I64(30)
            ])),
            "expected identical representation"
        );
    }

    // --- Zex port: strict-vs-strip under Lua ---

    #[test]
    fn port_strip_drops_unknown_keys() {
        // Zex: strict-vs-strip — strip mode silently removes unknown keys
        let schema: Schema = object([("x", number().into())]).strip().into();
        let t = table(
            vec![],
            vec![
                hash_entry("x", LuaValue::Integer(5)),
                hash_entry("unknown", LuaValue::Integer(99)),
            ],
        );
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        let mut expected = crate::Map::new();
        expected.insert("x".to_string(), ZerxValue::I64(5));
        assert!(
            result.is_identical(&ZerxValue::Object(expected)),
            "expected identical representation"
        );
    }

    #[test]
    fn port_passthrough_keeps_unknown_keys() {
        // Zex: strict-vs-strip — passthrough mode preserves unknown keys via free-convert
        let schema: Schema = object([("x", number().into())]).passthrough().into();
        let t = table(
            vec![],
            vec![
                hash_entry("x", LuaValue::Integer(5)),
                hash_entry("extra", LuaValue::Integer(99)),
            ],
        );
        let result = schema.compile().unwrap().validate_lua(&t).unwrap();
        let mut expected = crate::Map::new();
        expected.insert("x".to_string(), ZerxValue::I64(5));
        expected.insert("extra".to_string(), ZerxValue::I64(99));
        assert!(
            result.is_identical(&ZerxValue::Object(expected)),
            "expected identical representation"
        );
    }

    #[test]
    fn free_convert_is_depth_guarded() {
        // No schema bounds the recursion under any/json or at an unknown
        // passthrough key; the table tree itself must hit the depth limit.
        fn nest(depth: usize) -> LuaValue {
            let mut v = LuaValue::Integer(1);
            for _ in 0..depth {
                v = table(vec![v], vec![]);
            }
            v
        }
        let deep = nest(MAX_PARSE_DEPTH + 50);
        for schema in [Schema::from(any()), Schema::from(json())] {
            let err = schema.compile().unwrap().validate_lua(&deep).unwrap_err();
            assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            assert!(schema.compile().unwrap().validate_lua(&nest(10)).is_ok());
        }
        let obj: Schema = object([("x", number().into())]).passthrough().into();
        let input = table(
            vec![],
            vec![
                hash_entry("x", LuaValue::Integer(1)),
                hash_entry("extra", deep),
            ],
        );
        let err = obj.compile().unwrap().validate_lua(&input).unwrap_err();
        assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
    }

    #[test]
    fn non_progressing_reference_cycle_compile_error() {
        let schema: Schema =
            crate::reference("loop").with_definitions([("loop", crate::reference("loop"))]);
        let err = schema.compile().unwrap_err();
        assert_eq!(err.code, ErrorCode::NON_PROGRESS_CYCLE);
    }

    #[test]
    fn free_convert_extreme_table_is_depth_guarded() {
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let mut v = LuaValue::Integer(1);
                for _ in 0..100_000 {
                    v = table(vec![v], vec![]);
                }
                let schema: Schema = any().into();
                let err = schema.compile().unwrap().validate_lua(&v).unwrap_err();
                assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
                std::mem::forget(v);
            })
            .expect("spawn deep-test thread")
            .join()
            .expect("deep-test thread panicked");
    }

    // --- depth boundary: Lua route vs serde route ---

    // `depth` nested singleton containers around a boolean leaf, built the same
    // way for both routes: as Lua tables and as serde_json values.
    fn lua_seqs(depth: usize) -> LuaValue {
        let mut v = LuaValue::Boolean(true);
        for _ in 0..depth {
            v = table(vec![v], vec![]);
        }
        v
    }

    fn lua_maps(depth: usize) -> LuaValue {
        let mut v = LuaValue::Boolean(true);
        for _ in 0..depth {
            v = table(vec![], vec![hash_entry("k", v)]);
        }
        v
    }

    fn json_seqs(depth: usize) -> serde_json::Value {
        let mut v = serde_json::json!(true);
        for _ in 0..depth {
            v = serde_json::json!([v]);
        }
        v
    }

    fn json_maps(depth: usize) -> serde_json::Value {
        let mut v = serde_json::json!(true);
        for _ in 0..depth {
            v = serde_json::json!({ "k": v });
        }
        v
    }

    // The error position is not compared: serde input is refused by
    // `from_serialize` before any schema step runs, so it carries no path,
    // while the Lua transform refuses at the table or step where it stops.
    fn outcome(r: Result<ZerxValue, ZerxError>) -> Result<ZerxValue, ErrorCode> {
        r.map_err(|e| e.code)
    }

    #[test]
    fn free_conversion_depth_boundary_matches_serde() {
        for schema in [Schema::from(any()), Schema::from(json())] {
            let lua = schema
                .compile()
                .unwrap()
                .validate_lua(&lua_seqs(MAX_PARSE_DEPTH))
                .unwrap();
            let serde = schema
                .compile()
                .unwrap()
                .validate(&json_seqs(MAX_PARSE_DEPTH))
                .unwrap();
            assert_eq!(lua, serde);
            let lua = schema
                .compile()
                .unwrap()
                .validate_lua(&lua_maps(MAX_PARSE_DEPTH))
                .unwrap();
            let serde = schema
                .compile()
                .unwrap()
                .validate(&json_maps(MAX_PARSE_DEPTH))
                .unwrap();
            assert_eq!(lua, serde);

            for deep in [lua_seqs(MAX_PARSE_DEPTH + 1), lua_maps(MAX_PARSE_DEPTH + 1)] {
                let err = schema.compile().unwrap().validate_lua(&deep).unwrap_err();
                assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            }
            for deep in [
                json_seqs(MAX_PARSE_DEPTH + 1),
                json_maps(MAX_PARSE_DEPTH + 1),
            ] {
                let err = schema.compile().unwrap().validate(&deep).unwrap_err();
                assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            }
        }
    }

    #[test]
    fn passthrough_value_depth_counts_schema_directed_tables() {
        // One object level plus `extra` free tables: the containers along the
        // path count together, on both routes.
        let schema: Schema = object([("x", number().into())]).passthrough().into();
        for (extra, ok) in [(MAX_PARSE_DEPTH - 1, true), (MAX_PARSE_DEPTH, false)] {
            let lua = table(
                vec![],
                vec![
                    hash_entry("x", LuaValue::Integer(1)),
                    hash_entry("e", lua_seqs(extra)),
                ],
            );
            let json = serde_json::json!({ "x": 1, "e": json_seqs(extra) });
            let lua = schema.compile().unwrap().validate_lua(&lua);
            let serde = schema.compile().unwrap().validate(&json);
            assert_eq!(lua.is_ok(), ok, "lua at {extra}: {lua:?}");
            assert_eq!(serde.is_ok(), ok, "serde at {extra}: {serde:?}");
            if !ok {
                assert_eq!(lua.unwrap_err().code, ErrorCode::PARSE_DEPTH_EXCEEDED);
                assert_eq!(serde.unwrap_err().code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            }
        }
    }

    #[test]
    fn typed_depth_boundary_matches_serde() {
        // Typed schemas nest one schema step per container plus the leaf step,
        // so they reach the schema-step limit first; both routes must agree on
        // every depth around the boundary.
        for depth in [
            MAX_PARSE_DEPTH - 2,
            MAX_PARSE_DEPTH - 1,
            MAX_PARSE_DEPTH,
            MAX_PARSE_DEPTH + 1,
        ] {
            let mut seq: Schema = boolean().into();
            let mut map: Schema = boolean().into();
            for _ in 0..depth {
                seq = array(seq).into();
                map = object([("k", map)]).into();
            }
            let seq_compiled = seq.compile().unwrap();
            assert_eq!(
                outcome(seq_compiled.validate_lua(&lua_seqs(depth))),
                outcome(seq_compiled.validate(&json_seqs(depth))),
                "array depth {depth}"
            );
            let map_compiled = map.compile().unwrap();
            assert_eq!(
                outcome(map_compiled.validate_lua(&lua_maps(depth))),
                outcome(map_compiled.validate(&json_maps(depth))),
                "object depth {depth}"
            );
        }
    }

    #[test]
    fn schema_steps_and_free_tables_together_stay_on_a_small_stack() {
        // Same-value schema steps and free-converted table depth are separate
        // bounds. The union wrappers stay within the same-value budget, while
        // the input tables are checked against the public container bound.
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let mut schema: Schema = any().into();
                for _ in 0..(MAX_PARSE_DEPTH - 1) {
                    schema = union([schema, null().into()]).into();
                }
                assert!(schema
                    .compile()
                    .unwrap()
                    .validate_lua(&lua_seqs(MAX_PARSE_DEPTH))
                    .is_ok());
                let err = schema
                    .compile()
                    .unwrap()
                    .validate_lua(&lua_seqs(MAX_PARSE_DEPTH + 1))
                    .unwrap_err();
                assert_eq!(err.code, ErrorCode::PARSE_DEPTH_EXCEEDED);
            })
            .expect("spawn deep-test thread")
            .join()
            .expect("deep-test thread panicked");
    }

    fn lua_recursive_node_doc(root: &str, aliases: usize, anyof_extra: usize) -> serde_json::Value {
        let mut defs = serde_json::Map::new();
        for i in 0..aliases {
            let target = if i == 0 {
                "#/$defs/node".to_string()
            } else {
                format!("#/$defs/alias{}", i - 1)
            };
            defs.insert(format!("alias{i}"), serde_json::json!({"$ref": target}));
        }
        let mut child = if aliases == 0 {
            serde_json::json!({"$ref": "#/$defs/node"})
        } else {
            serde_json::json!({"$ref": format!("#/$defs/alias{}", aliases - 1)})
        };
        for _ in 0..anyof_extra {
            child = serde_json::json!({"anyOf": [child]});
        }
        let child = serde_json::json!({"anyOf": [child]});
        defs.insert(
            "node".to_string(),
            serde_json::json!({"type": "object", "properties": {"c": child}}),
        );
        match root {
            "ref" => serde_json::json!({"$ref": "#/$defs/node", "$defs": defs}),
            "anyof_open" => serde_json::json!({
                "anyOf": [
                    {"$ref": "#/$defs/node"},
                    {"type": "object", "additionalProperties": true}
                ],
                "$defs": defs
            }),
            "oneof_open" => serde_json::json!({
                "oneOf": [
                    {"$ref": "#/$defs/node"},
                    {"type": "object", "additionalProperties": true}
                ],
                "$defs": defs
            }),
            other => panic!("unknown recursive node root {other}"),
        }
    }

    fn lua_nested_node_table(wrappers: usize) -> LuaValue {
        let mut value = table(vec![], vec![]);
        for _ in 0..wrappers {
            value = table(vec![], vec![hash_entry("c", value)]);
        }
        value
    }

    fn lua_nested_arrays(wrappers: usize) -> LuaValue {
        let mut value = table(vec![], vec![]);
        for _ in 0..wrappers {
            value = table(vec![value], vec![]);
        }
        value
    }

    fn lua_long_chain_defs(length: usize) -> serde_json::Map<String, serde_json::Value> {
        let mut defs = serde_json::Map::new();
        for i in 0..length {
            let node = if i + 1 == length {
                serde_json::json!({"type": "string"})
            } else {
                serde_json::json!({"$ref": format!("#/$defs/d{}", i + 1)})
            };
            defs.insert(format!("d{i}"), node);
        }
        defs
    }

    #[test]
    fn commissioned_lua_recursive_node_and_boundaries_stay_inside_2mb_stack() {
        std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let plain = crate::from_json_schema(&lua_recursive_node_doc("ref", 3, 2))
                    .unwrap()
                    .compile()
                    .unwrap();
                for depth in [32, 33, 34, 64, 99] {
                    let lua = lua_nested_node_table(depth);
                    let converted = plain.validate_lua(&lua).unwrap();
                    assert!(matches!(converted, ZerxValue::Object(_)));
                }
                let too_deep = lua_nested_node_table(100);
                assert_eq!(
                    plain.validate_lua(&too_deep).unwrap_err().code,
                    ErrorCode::PARSE_DEPTH_EXCEEDED
                );

                let array_doc = serde_json::json!({
                    "$defs": {
                        "node": {"type": "array", "items": {"$ref": "#/$defs/node"}}
                    },
                    "$ref": "#/$defs/node"
                });
                let array_compiled = crate::from_json_schema(&array_doc)
                    .unwrap()
                    .compile()
                    .unwrap();
                array_compiled
                    .validate_lua(&lua_nested_arrays(99))
                    .unwrap();
                assert_eq!(
                    array_compiled
                        .validate_lua(&lua_nested_arrays(100))
                        .unwrap_err()
                        .code,
                    ErrorCode::PARSE_DEPTH_EXCEEDED
                );

                let anyof_open =
                    crate::from_json_schema(&lua_recursive_node_doc("anyof_open", 3, 2))
                        .unwrap()
                        .compile()
                        .unwrap();
                for depth in [32, 33, 34, 64] {
                    anyof_open
                        .validate_lua(&lua_nested_node_table(depth))
                        .unwrap();
                }
                let too_deep = lua_nested_node_table(100);
                assert_eq!(
                    anyof_open.validate_lua(&too_deep).unwrap_err().code,
                    ErrorCode::PARSE_DEPTH_EXCEEDED,
                    "Lua anyOf must propagate a variant resource error instead of accepting the open alternative"
                );

                let oneof_open =
                    crate::from_json_schema(&lua_recursive_node_doc("oneof_open", 3, 2))
                        .unwrap()
                        .compile()
                        .unwrap();
                for depth in [32, 33, 34, 64] {
                    let lua = lua_nested_node_table(depth);
                    let err = oneof_open.validate_lua(&lua).unwrap_err();
                    assert_eq!(
                        err.code,
                        ErrorCode::ONE_OF_AMBIGUOUS,
                        "Lua oneOf open alternative must remain ambiguous at depth {depth}"
                    );
                }
                let too_deep = lua_nested_node_table(100);
                assert_eq!(
                    oneof_open.validate_lua(&too_deep).unwrap_err().code,
                    ErrorCode::PARSE_DEPTH_EXCEEDED
                );

                let chain_anyof = serde_json::json!({
                    "$defs": lua_long_chain_defs(1200),
                    "anyOf": [{"$ref": "#/$defs/d0"}, {"type": "string"}]
                });
                let chain_anyof = crate::from_json_schema(&chain_anyof)
                    .unwrap()
                    .compile()
                    .unwrap();
                assert_eq!(
                    chain_anyof.validate_lua(&bytes(b"x")).unwrap_err().code,
                    ErrorCode::PARSE_DEPTH_EXCEEDED
                );

                let chain_oneof = serde_json::json!({
                    "$defs": lua_long_chain_defs(1200),
                    "oneOf": [{"$ref": "#/$defs/d0"}, {"type": "string"}]
                });
                let chain_oneof = crate::from_json_schema(&chain_oneof)
                    .unwrap()
                    .compile()
                    .unwrap();
                assert_eq!(
                    chain_oneof.validate_lua(&bytes(b"x")).unwrap_err().code,
                    ErrorCode::PARSE_DEPTH_EXCEEDED
                );
            })
            .expect("spawn 2 MiB Lua deep-test thread")
            .join()
            .expect("2 MiB Lua deep-test thread panicked");
    }

    // A plain integer schema evaluates one schema node per table element;
    // anyOf[string,integer] evaluates the union and both variants. Both large
    // tables sit past the removed 1,000,000-evaluation cap.
    const LUA_PLAIN_VALUES: usize = 1_100_000;
    const LUA_ANYOF_VALUES: usize = 400_000;
    const LUA_SHORT_CHAIN: usize = 32;
    const LUA_CHAIN_SIBLINGS: usize = 2048;

    fn lua_short_chain_defs(length: usize) -> Vec<(String, Schema)> {
        let mut defs = Vec::with_capacity(length);
        for i in 0..length {
            let node: Schema = if i + 1 == length {
                number().int().into()
            } else {
                crate::reference(format!("c{}", i + 1))
            };
            defs.push((format!("c{}", i), node));
        }
        defs
    }

    #[test]
    fn large_lua_tables_and_short_sibling_chains_validate() {
        let plain: Schema = array(number().int()).into();
        let plain = plain.compile().unwrap();
        let lua = table(vec![LuaValue::Integer(7); LUA_PLAIN_VALUES], vec![]);
        let result = plain.validate_lua(&lua).unwrap();
        let items = result.as_array().unwrap();
        assert_eq!(items.len(), LUA_PLAIN_VALUES);
        assert_eq!(items[LUA_PLAIN_VALUES - 1], ZerxValue::I64(7));
        drop(result);
        drop(lua);

        let choice: Schema = array(union([string().into(), number().int().into()])).into();
        let choice = choice.compile().unwrap();
        let lua = table(vec![LuaValue::Integer(7); LUA_ANYOF_VALUES], vec![]);
        let result = choice.validate_lua(&lua).unwrap();
        assert_eq!(result.as_array().unwrap().len(), LUA_ANYOF_VALUES);
        drop(result);
        drop(lua);

        // Each array element carries a short ref chain inside a union candidate
        // pair; steps must restart for every sibling value.
        let chain = crate::reference("c0").with_definitions(lua_short_chain_defs(LUA_SHORT_CHAIN));
        let schema: Schema = array(union([string().into(), chain])).into();
        let compiled = schema.compile().unwrap();
        let lua = table(vec![LuaValue::Integer(7); LUA_CHAIN_SIBLINGS], vec![]);
        let result = compiled.validate_lua(&lua).unwrap();
        let items = result.as_array().unwrap();
        assert_eq!(items.len(), LUA_CHAIN_SIBLINGS);
        assert_eq!(items[LUA_CHAIN_SIBLINGS - 1], ZerxValue::I64(7));
    }
}
