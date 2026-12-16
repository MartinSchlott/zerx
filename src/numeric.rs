// ZerxError is intentionally structured for rich diagnostics; boxing it
// everywhere would worsen ergonomics for callers that always handle the Ok path.
#![allow(clippy::result_large_err)]

// Shared numeric conversion for the serde payload bridge and the JSON Schema
// importer. Both paths must agree on retained-lexeme rounding and on which
// lexemes are valid JSON numbers, while preserving native feature-off floats.

use crate::{ErrorCode, ZerxError, ZerxValue};

pub(crate) fn json_numbers_have_arbitrary_precision() -> bool {
    // Probe resolved serde_json features without exposing a production switch.
    static ARBITRARY_PRECISION: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ARBITRARY_PRECISION.get_or_init(|| serde_json::Number::from_u128(u128::MAX).is_some())
}

/// Strict RFC 8259 JSON number grammar for retained lexemes. This rejects
/// whitespace, a leading plus or redundant leading zero, `.5`, `1.`, `NaN`,
/// infinities and trailing data before either float path reaches `str::parse`.
pub(crate) fn is_strict_json_number_lexeme(lexeme: &str) -> bool {
    let bytes = lexeme.as_bytes();
    let len = bytes.len();
    if len == 0 {
        return false;
    }
    let mut i = 0;
    if bytes[i] == b'-' {
        i += 1;
        if i == len {
            return false;
        }
    }
    match bytes[i] {
        b'0' => {
            i += 1;
            if i < len && bytes[i].is_ascii_digit() {
                return false;
            }
        }
        b'1'..=b'9' => {
            i += 1;
            while i < len && bytes[i].is_ascii_digit() {
                i += 1;
            }
        }
        _ => return false,
    }
    if i < len && bytes[i] == b'.' {
        i += 1;
        let start = i;
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    if i < len && matches!(bytes[i], b'e' | b'E') {
        i += 1;
        if i < len && matches!(bytes[i], b'+' | b'-') {
            i += 1;
        }
        let start = i;
        while i < len && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    i == len
}

#[derive(Clone, Copy)]
enum LexemeFloatError {
    Grammar,
    Unrepresentable,
    NonFinite,
}

impl LexemeFloatError {
    fn message(self) -> &'static str {
        match self {
            LexemeFloatError::Grammar => "invalid JSON number lexeme",
            LexemeFloatError::Unrepresentable => "JSON number is not representable",
            LexemeFloatError::NonFinite => "JSON number is out of finite range",
        }
    }
}

fn parse_gated_float(lexeme: &str) -> Result<f64, LexemeFloatError> {
    if !is_strict_json_number_lexeme(lexeme) {
        return Err(LexemeFloatError::Grammar);
    }
    let float = lexeme
        .parse::<f64>()
        .map_err(|_| LexemeFloatError::Unrepresentable)?;
    if !float.is_finite() {
        return Err(LexemeFloatError::NonFinite);
    }
    Ok(float)
}

/// Convert a retained arbitrary-precision lexeme to a correctly rounded finite
/// f64 using the strict JSON grammar gate and std parsing.
pub(crate) fn parse_retained_json_float(lexeme: &str) -> Result<f64, ZerxError> {
    parse_gated_float(lexeme)
        .map_err(|e| ZerxError::new(ErrorCode::SERIALIZATION_FAILED, e.message().to_owned()))
}

pub(crate) fn reserved_number_protocol_error(detail: impl std::fmt::Display) -> ZerxError {
    ZerxError::new(
        ErrorCode::SERIALIZATION_FAILED,
        format!("serde_json reserved number protocol `$serde_json::private::Number`: {detail}"),
    )
}

pub(crate) fn reserved_number_non_string_error() -> ZerxError {
    reserved_number_protocol_error(
        "payload must emit a string lexeme directly through serialize_str",
    )
}

/// Convert the lexeme of a confirmed reserved number-protocol payload. The
/// strict grammar gate runs before integer classification so the payload
/// accepts only canonical JSON numbers, unlike the importer's pre-existing
/// unchecked integer classification.
pub(crate) fn reserved_number_from_lexeme(lexeme: &str) -> Result<ZerxValue, ZerxError> {
    if !is_strict_json_number_lexeme(lexeme) {
        return Err(reserved_number_protocol_error(format!(
            "invalid JSON number lexeme {lexeme:?}"
        )));
    }
    if !lexeme.contains(['.', 'e', 'E']) && lexeme != "-0" {
        if lexeme.starts_with('-') {
            if let Ok(v) = lexeme.parse::<i64>() {
                return Ok(ZerxValue::I64(v));
            }
        } else if let Ok(v) = lexeme.parse::<u64>() {
            return Ok(ZerxValue::U64(v));
        }
    }
    let float = lexeme.parse::<f64>().map_err(|_| {
        reserved_number_protocol_error(format!("number lexeme {lexeme:?} is not representable"))
    })?;
    if !float.is_finite() {
        return Err(reserved_number_protocol_error(format!(
            "number lexeme {lexeme:?} is out of finite range"
        )));
    }
    Ok(ZerxValue::F64(float))
}

/// Importer-side conversion from a serde_json Number. Integer classification
/// keeps its historical unchecked-lexeme behaviour; only the retained-lexeme
/// float fallback is gated by the shared strict grammar.
pub(crate) fn json_number_to_zerx(number: &serde_json::Number) -> Result<ZerxValue, ZerxError> {
    let lexeme = number.to_string();
    if !lexeme.contains(['.', 'e', 'E']) && lexeme != "-0" {
        if lexeme.starts_with('-') {
            if let Ok(v) = lexeme.parse::<i64>() {
                return Ok(ZerxValue::I64(v));
            }
        } else if let Ok(v) = lexeme.parse::<u64>() {
            return Ok(ZerxValue::U64(v));
        }
    }

    let float = if json_numbers_have_arbitrary_precision() {
        parse_retained_json_float(&lexeme)?
    } else {
        let float = number.as_f64().ok_or_else(|| {
            ZerxError::new(
                ErrorCode::SERIALIZATION_FAILED,
                "JSON number is not representable",
            )
        })?;
        if !float.is_finite() {
            return Err(ZerxError::new(
                ErrorCode::SERIALIZATION_FAILED,
                "JSON number is out of finite range",
            ));
        }
        float
    };
    Ok(ZerxValue::F64(float))
}
