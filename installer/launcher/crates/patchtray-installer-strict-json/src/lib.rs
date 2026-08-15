#![deny(unsafe_op_in_unsafe_fn)]
#![deny(missing_docs)]

//! Strict JSON structural and semantic validation for the PatchTray installer pipeline.
//!
//! Enforces decoded property name duplicate-key rejection, caller-configurable container
//! depth limits, absence of control/NUL characters in strings (including escaped tabs/newlines),
//! and exact byte-level envelope constraints (no BOM, no CRLF, exact single trailing LF).

extern crate alloc;

use alloc::collections::BTreeSet;
use alloc::format;
use alloc::string::{String, ToString};
use core::fmt;
use serde::de::{self, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};

/// Maximum allowable JSON nesting depth for general policy and build artifacts.
pub const MAX_JSON_DEPTH: usize = 128;

/// Maximum allowable container depth for manifest schema v1 documents (root object + payload container).
pub const MAX_MANIFEST_CONTAINER_DEPTH: usize = 1;

/// Errors arising from strict JSON structural or semantic validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StrictJsonError {
    /// Input is not valid UTF-8.
    InvalidUtf8(String),
    /// Input starts with a forbidden UTF-8 Byte Order Mark (BOM).
    ByteOrderMarkDetected,
    /// Input contains forbidden carriage returns (CR / CRLF).
    CarriageReturnDetected,
    /// Input does not end with exactly one trailing newline (LF).
    MissingOrExcessTrailingNewline,
    /// Container depth exceeds allowable maximum.
    MaxDepthExceeded(usize),
    /// Duplicate object property name detected after unicode escape decoding.
    DuplicateKey(String),
    /// String contains forbidden NUL or control characters.
    ControlCharacterInString(String),
    /// JSON parsing or syntax error.
    SyntaxError(String),
    /// Extraneous data found after root JSON value.
    ExtraneousData(String),
}

impl fmt::Display for StrictJsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StrictJsonError::InvalidUtf8(e) => write!(f, "Invalid UTF-8 encoding: {e}"),
            StrictJsonError::ByteOrderMarkDetected => {
                write!(f, "Byte Order Mark (BOM) detected in JSON")
            }
            StrictJsonError::CarriageReturnDetected => write!(
                f,
                "Carriage return (CR) detected in JSON; exact LF required"
            ),
            StrictJsonError::MissingOrExcessTrailingNewline => {
                write!(f, "Input must end with exactly one trailing LF (0x0A)")
            }
            StrictJsonError::MaxDepthExceeded(max) => {
                write!(
                    f,
                    "JSON container depth exceeds maximum allowed depth of {max}"
                )
            }
            StrictJsonError::DuplicateKey(key) => {
                write!(f, "Duplicate key '{key}' found in JSON object")
            }
            StrictJsonError::ControlCharacterInString(msg) => {
                write!(f, "Forbidden control character in string: {msg}")
            }
            StrictJsonError::SyntaxError(msg) => write!(f, "JSON syntax error: {msg}"),
            StrictJsonError::ExtraneousData(msg) => {
                write!(f, "Extraneous data after JSON root value: {msg}")
            }
        }
    }
}

impl std::error::Error for StrictJsonError {}

struct StrictVisitor {
    depth: usize,
    max_container_depth: usize,
    check_string_controls: bool,
}

impl<'de> Visitor<'de> for StrictVisitor {
    type Value = ();

    fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
        formatter.write_str("any valid JSON value")
    }

    fn visit_bool<E>(self, _v: bool) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(())
    }

    fn visit_i64<E>(self, _v: i64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(())
    }

    fn visit_u64<E>(self, _v: u64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(())
    }

    fn visit_f64<E>(self, _v: f64) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(())
    }

    fn visit_str<E>(self, v: &str) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        if self.check_string_controls {
            for c in v.chars() {
                if c.is_control() {
                    return Err(de::Error::custom(format!(
                        "Control character U+{:04X} in JSON string",
                        c as u32
                    )));
                }
            }
        }
        Ok(())
    }

    fn visit_string<E>(self, v: String) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        self.visit_str(&v)
    }

    fn visit_unit<E>(self) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(())
    }

    fn visit_none<E>(self) -> Result<Self::Value, E>
    where
        E: de::Error,
    {
        Ok(())
    }

    fn visit_some<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(self)
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
    where
        A: SeqAccess<'de>,
    {
        if self.depth > self.max_container_depth {
            return Err(de::Error::custom(format!(
                "JSON container depth {} exceeds maximum allowed depth of {}",
                self.depth, self.max_container_depth
            )));
        }
        while let Some(()) = seq.next_element_seed(StrictSeed {
            depth: self.depth + 1,
            max_container_depth: self.max_container_depth,
            check_string_controls: self.check_string_controls,
        })? {}
        Ok(())
    }

    fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
    where
        A: MapAccess<'de>,
    {
        if self.depth > self.max_container_depth {
            return Err(de::Error::custom(format!(
                "JSON container depth {} exceeds maximum allowed depth of {}",
                self.depth, self.max_container_depth
            )));
        }
        let mut seen_keys = BTreeSet::new();
        while let Some(key) = map.next_key::<String>()? {
            if self.check_string_controls {
                for c in key.chars() {
                    if c.is_control() {
                        return Err(de::Error::custom(format!(
                            "Control character U+{:04X} in property name",
                            c as u32
                        )));
                    }
                }
            }
            if !seen_keys.insert(key.clone()) {
                return Err(de::Error::custom(format!(
                    "Duplicate key '{key}' found in JSON object"
                )));
            }
            map.next_value_seed(StrictSeed {
                depth: self.depth + 1,
                max_container_depth: self.max_container_depth,
                check_string_controls: self.check_string_controls,
            })?;
        }
        Ok(())
    }
}

struct StrictSeed {
    depth: usize,
    max_container_depth: usize,
    check_string_controls: bool,
}

impl<'de> DeserializeSeed<'de> for StrictSeed {
    type Value = ();

    fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
    where
        D: Deserializer<'de>,
    {
        deserializer.deserialize_any(StrictVisitor {
            depth: self.depth,
            max_container_depth: self.max_container_depth,
            check_string_controls: self.check_string_controls,
        })
    }
}

/// Recursively verifies that a JSON string contains no duplicate keys in any object,
/// decoded property names match (e.g. "x" vs "\\u0078" and surrogate pairs),
/// nesting depth is bounded, and no trailing content exists.
pub fn validate_no_duplicate_keys(json_str: &str) -> Result<(), StrictJsonError> {
    let mut deserializer = serde_json::Deserializer::from_str(json_str);
    let seed = StrictSeed {
        depth: 0,
        max_container_depth: MAX_JSON_DEPTH,
        check_string_controls: false,
    };
    seed.deserialize(&mut deserializer).map_err(|e| {
        let s = e.to_string();
        if s.contains("Duplicate key") {
            StrictJsonError::DuplicateKey(s)
        } else if s.contains("exceeds maximum allowed depth") {
            StrictJsonError::MaxDepthExceeded(MAX_JSON_DEPTH)
        } else {
            StrictJsonError::SyntaxError(s)
        }
    })?;
    deserializer
        .end()
        .map_err(|e| StrictJsonError::ExtraneousData(e.to_string()))?;
    Ok(())
}

/// Validates complete byte-level constraints and structural invariants for a manifest JSON document
/// using default maximum container depth of 1 (root object plus payload container):
/// - Valid UTF-8 encoding
/// - Absence of Byte Order Mark (BOM)
/// - Absence of carriage returns (CRLF / CR)
/// - Exactly one trailing newline (LF, 0x0A) and no multiple trailing newlines
/// - Absence of all control/NUL characters in property names and string values (including escaped tabs/newlines)
/// - Absence of duplicate property names at any level (including escaped equivalents)
/// - Maximum container depth of 1 (root object and direct child objects/arrays only)
/// - Absence of trailing non-whitespace data
pub fn validate_manifest_json_structure(raw_bytes: &[u8]) -> Result<&str, StrictJsonError> {
    validate_manifest_json_structure_with_max_depth(raw_bytes, MAX_MANIFEST_CONTAINER_DEPTH)
}

/// Validates complete byte-level constraints and structural invariants with caller-specified maximum container depth.
pub fn validate_manifest_json_structure_with_max_depth(
    raw_bytes: &[u8],
    max_container_depth: usize,
) -> Result<&str, StrictJsonError> {
    if raw_bytes.starts_with(b"\xEF\xBB\xBF") {
        return Err(StrictJsonError::ByteOrderMarkDetected);
    }
    if raw_bytes.contains(&b'\r') {
        return Err(StrictJsonError::CarriageReturnDetected);
    }
    if raw_bytes.is_empty() || !raw_bytes.ends_with(b"\n") {
        return Err(StrictJsonError::MissingOrExcessTrailingNewline);
    }
    if raw_bytes.len() >= 2 && raw_bytes[raw_bytes.len() - 2] == b'\n' {
        return Err(StrictJsonError::MissingOrExcessTrailingNewline);
    }

    let text =
        core::str::from_utf8(raw_bytes).map_err(|e| StrictJsonError::InvalidUtf8(e.to_string()))?;

    let mut deserializer = serde_json::Deserializer::from_str(text);
    let seed = StrictSeed {
        depth: 0,
        max_container_depth,
        check_string_controls: true,
    };
    seed.deserialize(&mut deserializer).map_err(|e| {
        let s = e.to_string();
        if s.contains("Duplicate key") {
            StrictJsonError::DuplicateKey(s)
        } else if s.contains("Control character") || s.contains("control character") {
            StrictJsonError::ControlCharacterInString(s)
        } else if s.contains("exceeds maximum allowed depth") {
            StrictJsonError::MaxDepthExceeded(max_container_depth)
        } else {
            StrictJsonError::SyntaxError(s)
        }
    })?;
    deserializer
        .end()
        .map_err(|e| StrictJsonError::ExtraneousData(e.to_string()))?;

    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_duplicate_key_simple() {
        let json = r#"{"a": 1, "b": {"c": 2, "c": 3}}"#;
        assert!(matches!(
            validate_no_duplicate_keys(json),
            Err(StrictJsonError::DuplicateKey(_))
        ));

        let valid_json = r#"{"a": 1, "b": {"c": 2, "d": 3}}"#;
        assert!(validate_no_duplicate_keys(valid_json).is_ok());
    }

    #[test]
    fn test_escaped_name_duplicates() {
        let json = r#"{"x": 1, "\u0078": 2}"#;
        assert!(matches!(
            validate_no_duplicate_keys(json),
            Err(StrictJsonError::DuplicateKey(_))
        ));
    }

    #[test]
    fn test_surrogate_escape_duplicates() {
        let json = r#"{"\uD83D\uDE00": 1, "😀": 2}"#;
        assert!(matches!(
            validate_no_duplicate_keys(json),
            Err(StrictJsonError::DuplicateKey(_))
        ));
    }

    #[test]
    fn test_manifest_byte_structure_bom() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(b"{\"a\": 1}\n");
        assert_eq!(
            validate_manifest_json_structure(&bytes),
            Err(StrictJsonError::ByteOrderMarkDetected)
        );
    }

    #[test]
    fn test_manifest_byte_structure_crlf() {
        let bytes = b"{\r\n  \"a\": 1\r\n}\r\n";
        assert_eq!(
            validate_manifest_json_structure(bytes),
            Err(StrictJsonError::CarriageReturnDetected)
        );
    }

    #[test]
    fn test_manifest_byte_structure_double_lf() {
        let bytes = b"{\"a\": 1}\n\n";
        assert_eq!(
            validate_manifest_json_structure(bytes),
            Err(StrictJsonError::MissingOrExcessTrailingNewline)
        );
    }

    #[test]
    fn test_manifest_byte_structure_missing_lf() {
        let bytes = b"{\"a\": 1}";
        assert_eq!(
            validate_manifest_json_structure(bytes),
            Err(StrictJsonError::MissingOrExcessTrailingNewline)
        );
    }

    #[test]
    fn test_manifest_byte_structure_control_char_in_string() {
        // Literal NUL
        let bytes = b"{\"a\": \"hello\x00world\"}\n";
        assert!(matches!(
            validate_manifest_json_structure(bytes),
            Err(StrictJsonError::ControlCharacterInString(_))
        ));

        // Escaped tab
        let bytes_tab = b"{\"a\": \"hello\\tworld\"}\n";
        assert!(matches!(
            validate_manifest_json_structure(bytes_tab),
            Err(StrictJsonError::ControlCharacterInString(_))
        ));

        // Escaped newline
        let bytes_nl = b"{\"a\": \"hello\\nworld\"}\n";
        assert!(matches!(
            validate_manifest_json_structure(bytes_nl),
            Err(StrictJsonError::ControlCharacterInString(_))
        ));

        // Escaped carriage return
        let bytes_cr = b"{\"a\": \"hello\\rworld\"}\n";
        assert!(matches!(
            validate_manifest_json_structure(bytes_cr),
            Err(StrictJsonError::ControlCharacterInString(_))
        ));
    }

    #[test]
    fn test_manifest_container_depth_limits() {
        // Root (0) + payload (1): allowed
        let valid = b"{\n  \"payload\": {\n    \"version\": \"0.5.6\"\n  }\n}\n";
        assert!(validate_manifest_json_structure(valid).is_ok());

        // Root (0) + payload (1) + nested object (2): rejected!
        let nested_obj =
            b"{\n  \"payload\": {\n    \"nested\": {\n      \"val\": 1\n    }\n  }\n}\n";
        assert_eq!(
            validate_manifest_json_structure(nested_obj),
            Err(StrictJsonError::MaxDepthExceeded(1))
        );

        // Root (0) + payload (1) + nested array (2): rejected!
        let nested_arr = b"{\n  \"payload\": {\n    \"items\": [1, 2]\n  }\n}\n";
        assert_eq!(
            validate_manifest_json_structure(nested_arr),
            Err(StrictJsonError::MaxDepthExceeded(1))
        );

        // Root (0) + unknown container (1) + nested container (2): rejected!
        let unknown_deep = b"{\n  \"unknown\": [\n    [1, 2]\n  ]\n}\n";
        assert_eq!(
            validate_manifest_json_structure(unknown_deep),
            Err(StrictJsonError::MaxDepthExceeded(1))
        );
    }
}
