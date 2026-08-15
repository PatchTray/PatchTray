//! PatchTray Launcher Verification Sentinel Library
//!
//! Provides strictly bounded challenge parsing and report formatting for the
//! inert verification sentinel used in launcher execution validation.

use std::io::Read;

/// Maximum allowable size for the challenge file in bytes.
pub const MAX_CHALLENGE_SIZE_BYTES: usize = 4096;

/// Reads up to `MAX_CHALLENGE_SIZE_BYTES + 1` bytes from a reader into a bounded buffer.
///
/// This prevents unbounded memory allocation or unbounded stream consumption
/// when reading challenge files of arbitrary size before rejection by the parser.
pub fn read_bounded_challenge_bytes<R: Read>(mut reader: R) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(MAX_CHALLENGE_SIZE_BYTES + 1);
    reader
        .by_ref()
        .take((MAX_CHALLENGE_SIZE_BYTES + 1) as u64)
        .read_to_end(&mut buf)?;
    Ok(buf)
}

/// Parsed verification challenge containing a 64-lowercase-hex nonce and decimal event handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    pub nonce: String,
    pub handle: u64,
}

/// Errors that can occur when parsing a challenge file.
#[derive(Debug, PartialEq, Eq)]
pub enum ChallengeParseError {
    ExceedsMaxSize(usize),
    InvalidUtf8,
    MalformedLine(String),
    UnknownField(String),
    DuplicateField(String),
    MissingNonce,
    MissingHandle,
    InvalidNonceLength(usize),
    InvalidNonceChar(char),
    InvalidHandle(String),
}

impl std::fmt::Display for ChallengeParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChallengeParseError::ExceedsMaxSize(size) => {
                write!(f, "Challenge size ({size} bytes) exceeds maximum limit of {MAX_CHALLENGE_SIZE_BYTES} bytes")
            }
            ChallengeParseError::InvalidUtf8 => write!(f, "Challenge contains invalid UTF-8 data"),
            ChallengeParseError::MalformedLine(line) => {
                write!(f, "Malformed challenge line: {line:?}")
            }
            ChallengeParseError::UnknownField(field) => {
                write!(f, "Unknown field in challenge: {field:?}")
            }
            ChallengeParseError::DuplicateField(field) => {
                write!(f, "Duplicate field in challenge: {field:?}")
            }
            ChallengeParseError::MissingNonce => write!(f, "Missing required NONCE field"),
            ChallengeParseError::MissingHandle => write!(f, "Missing required HANDLE field"),
            ChallengeParseError::InvalidNonceLength(len) => {
                write!(f, "Invalid NONCE length ({len} chars, expected 64)")
            }
            ChallengeParseError::InvalidNonceChar(c) => {
                write!(
                    f,
                    "Invalid NONCE character: {c:?} (only lowercase hex '0'-'9', 'a'-'f' allowed)"
                )
            }
            ChallengeParseError::InvalidHandle(val) => {
                write!(
                    f,
                    "Invalid HANDLE value: {val:?} (must be a valid decimal u64)"
                )
            }
        }
    }
}

impl std::error::Error for ChallengeParseError {}

/// Parses raw challenge bytes with strict size, encoding, and syntax checks.
pub fn parse_challenge_bytes(bytes: &[u8]) -> Result<Challenge, ChallengeParseError> {
    if bytes.len() > MAX_CHALLENGE_SIZE_BYTES {
        return Err(ChallengeParseError::ExceedsMaxSize(bytes.len()));
    }
    let s = std::str::from_utf8(bytes).map_err(|_| ChallengeParseError::InvalidUtf8)?;
    parse_challenge(s)
}

/// Parses challenge string contents into a structured [`Challenge`].
pub fn parse_challenge(content: &str) -> Result<Challenge, ChallengeParseError> {
    if content.len() > MAX_CHALLENGE_SIZE_BYTES {
        return Err(ChallengeParseError::ExceedsMaxSize(content.len()));
    }

    let mut nonce_opt: Option<String> = None;
    let mut handle_opt: Option<u64> = None;

    // Reject entirely empty content
    if content.trim().is_empty() {
        return Err(ChallengeParseError::MissingNonce);
    }

    for raw_line in content.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            return Err(ChallengeParseError::MalformedLine(raw_line.to_string()));
        }

        let Some((key, val)) = line.split_once('=') else {
            return Err(ChallengeParseError::MalformedLine(line.to_string()));
        };

        match key {
            "NONCE" => {
                if nonce_opt.is_some() {
                    return Err(ChallengeParseError::DuplicateField("NONCE".to_string()));
                }
                validate_nonce(val)?;
                nonce_opt = Some(val.to_string());
            }
            "HANDLE" => {
                if handle_opt.is_some() {
                    return Err(ChallengeParseError::DuplicateField("HANDLE".to_string()));
                }
                let handle_val = parse_handle(val)?;
                handle_opt = Some(handle_val);
            }
            unknown => {
                return Err(ChallengeParseError::UnknownField(unknown.to_string()));
            }
        }
    }

    let nonce = nonce_opt.ok_or(ChallengeParseError::MissingNonce)?;
    let handle = handle_opt.ok_or(ChallengeParseError::MissingHandle)?;

    Ok(Challenge { nonce, handle })
}

fn validate_nonce(nonce: &str) -> Result<(), ChallengeParseError> {
    if nonce.len() != 64 {
        return Err(ChallengeParseError::InvalidNonceLength(nonce.len()));
    }
    for c in nonce.chars() {
        match c {
            '0'..='9' | 'a'..='f' => {}
            _ => return Err(ChallengeParseError::InvalidNonceChar(c)),
        }
    }
    Ok(())
}

fn parse_handle(val: &str) -> Result<u64, ChallengeParseError> {
    if val.is_empty() {
        return Err(ChallengeParseError::InvalidHandle(val.to_string()));
    }
    if !val.chars().all(|c| c.is_ascii_digit()) {
        return Err(ChallengeParseError::InvalidHandle(val.to_string()));
    }
    val.parse::<u64>()
        .map_err(|_| ChallengeParseError::InvalidHandle(val.to_string()))
}

/// Generates the deterministic report file body without timestamps, machine identifiers, or secrets, echoing the caller-supplied nonce.
pub fn format_report(
    argv0: &str,
    cwd: &str,
    path_val: &str,
    custom_var_present: bool,
    profiler_present: bool,
    set_event_succeeded: bool,
    nonce: &str,
    env_keys_sorted: &[String],
) -> String {
    let env_keys_str = env_keys_sorted.join(",");
    format!(
        "ARGV0={argv0}\n\
         ARGV_COUNT=1\n\
         CWD={cwd}\n\
         PATH={path_val}\n\
         CUSTOM_TEST_VAR_PRESENT={custom_var_present}\n\
         CUSTOM_VAR_PRESENT={custom_var_present}\n\
         COR_ENABLE_PROFILING_PRESENT={profiler_present}\n\
         PROFILER_PRESENT={profiler_present}\n\
         SET_EVENT_SUCCEEDED={set_event_succeeded}\n\
         NONCE={nonce}\n\
         CHALLENGE_NONCE={nonce}\n\
         ENV_KEYS={env_keys_str}\n"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_NONCE: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn test_valid_challenge_lf() {
        let content = format!("NONCE={VALID_NONCE}\nHANDLE=12345\n");
        let challenge = parse_challenge(&content).expect("valid challenge should parse");
        assert_eq!(challenge.nonce, VALID_NONCE);
        assert_eq!(challenge.handle, 12345);
    }

    #[test]
    fn test_valid_challenge_crlf() {
        let content = format!("NONCE={VALID_NONCE}\r\nHANDLE=9876543210\r\n");
        let challenge = parse_challenge(&content).expect("valid challenge should parse");
        assert_eq!(challenge.nonce, VALID_NONCE);
        assert_eq!(challenge.handle, 9876543210);
    }

    #[test]
    fn test_valid_challenge_reverse_order() {
        let content = format!("HANDLE=42\nNONCE={VALID_NONCE}\n");
        let challenge = parse_challenge(&content).expect("reversed fields should parse");
        assert_eq!(challenge.nonce, VALID_NONCE);
        assert_eq!(challenge.handle, 42);
    }

    #[test]
    fn test_valid_challenge_bytes() {
        let content = format!("NONCE={VALID_NONCE}\nHANDLE=0\n");
        let challenge =
            parse_challenge_bytes(content.as_bytes()).expect("valid challenge bytes should parse");
        assert_eq!(challenge.nonce, VALID_NONCE);
        assert_eq!(challenge.handle, 0);
    }

    #[test]
    fn test_reject_empty_input() {
        let err = parse_challenge("").unwrap_err();
        assert_eq!(err, ChallengeParseError::MissingNonce);
    }

    #[test]
    fn test_reject_whitespace_only_input() {
        let err = parse_challenge("   \n\r\n  ").unwrap_err();
        assert_eq!(err, ChallengeParseError::MissingNonce);
    }

    #[test]
    fn test_reject_missing_nonce() {
        let content = "HANDLE=12345\n";
        let err = parse_challenge(content).unwrap_err();
        assert_eq!(err, ChallengeParseError::MissingNonce);
    }

    #[test]
    fn test_reject_missing_handle() {
        let content = format!("NONCE={VALID_NONCE}\n");
        let err = parse_challenge(&content).unwrap_err();
        assert_eq!(err, ChallengeParseError::MissingHandle);
    }

    #[test]
    fn test_reject_duplicate_nonce() {
        let content = format!("NONCE={VALID_NONCE}\nNONCE={VALID_NONCE}\nHANDLE=123\n");
        let err = parse_challenge(&content).unwrap_err();
        assert_eq!(
            err,
            ChallengeParseError::DuplicateField("NONCE".to_string())
        );
    }

    #[test]
    fn test_reject_duplicate_handle() {
        let content = format!("NONCE={VALID_NONCE}\nHANDLE=123\nHANDLE=456\n");
        let err = parse_challenge(&content).unwrap_err();
        assert_eq!(
            err,
            ChallengeParseError::DuplicateField("HANDLE".to_string())
        );
    }

    #[test]
    fn test_reject_unknown_field() {
        let content = format!("NONCE={VALID_NONCE}\nHANDLE=123\nEXTRA=value\n");
        let err = parse_challenge(&content).unwrap_err();
        assert_eq!(err, ChallengeParseError::UnknownField("EXTRA".to_string()));
    }

    #[test]
    fn test_reject_malformed_line_no_equals() {
        let content = format!("NONCE={VALID_NONCE}\nINVALID_LINE_WITHOUT_EQUALS\nHANDLE=123\n");
        let err = parse_challenge(&content).unwrap_err();
        assert_eq!(
            err,
            ChallengeParseError::MalformedLine("INVALID_LINE_WITHOUT_EQUALS".to_string())
        );
    }

    #[test]
    fn test_reject_blank_lines_in_middle() {
        let content = format!("NONCE={VALID_NONCE}\n\nHANDLE=123\n");
        let err = parse_challenge(&content).unwrap_err();
        assert_eq!(err, ChallengeParseError::MalformedLine("".to_string()));
    }

    #[test]
    fn test_reject_nonce_too_short() {
        let short_nonce = "0123456789abcdef";
        let content = format!("NONCE={short_nonce}\nHANDLE=123\n");
        let err = parse_challenge(&content).unwrap_err();
        assert_eq!(err, ChallengeParseError::InvalidNonceLength(16));
    }

    #[test]
    fn test_reject_nonce_too_long() {
        let long_nonce = format!("{VALID_NONCE}00");
        let content = format!("NONCE={long_nonce}\nHANDLE=123\n");
        let err = parse_challenge(&content).unwrap_err();
        assert_eq!(err, ChallengeParseError::InvalidNonceLength(66));
    }

    #[test]
    fn test_reject_nonce_uppercase() {
        let upper_nonce = "0123456789ABCDEF0123456789abcdef0123456789abcdef0123456789abcdef";
        let content = format!("NONCE={upper_nonce}\nHANDLE=123\n");
        let err = parse_challenge(&content).unwrap_err();
        assert_eq!(err, ChallengeParseError::InvalidNonceChar('A'));
    }

    #[test]
    fn test_reject_nonce_invalid_char() {
        let invalid_nonce = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdeg";
        let content = format!("NONCE={invalid_nonce}\nHANDLE=123\n");
        let err = parse_challenge(&content).unwrap_err();
        assert_eq!(err, ChallengeParseError::InvalidNonceChar('g'));
    }

    #[test]
    fn test_reject_empty_handle() {
        let content = format!("NONCE={VALID_NONCE}\nHANDLE=\n");
        let err = parse_challenge(&content).unwrap_err();
        assert_eq!(err, ChallengeParseError::InvalidHandle("".to_string()));
    }

    #[test]
    fn test_reject_non_numeric_handle() {
        let content = format!("NONCE={VALID_NONCE}\nHANDLE=0x123\n");
        let err = parse_challenge(&content).unwrap_err();
        assert_eq!(err, ChallengeParseError::InvalidHandle("0x123".to_string()));
    }

    #[test]
    fn test_reject_negative_handle() {
        let content = format!("NONCE={VALID_NONCE}\nHANDLE=-10\n");
        let err = parse_challenge(&content).unwrap_err();
        assert_eq!(err, ChallengeParseError::InvalidHandle("-10".to_string()));
    }

    #[test]
    fn test_reject_handle_with_spaces() {
        let content = format!("NONCE={VALID_NONCE}\nHANDLE= 123 \n");
        let err = parse_challenge(&content).unwrap_err();
        assert_eq!(err, ChallengeParseError::InvalidHandle(" 123 ".to_string()));
    }

    #[test]
    fn test_reject_handle_overflow() {
        let content = format!("NONCE={VALID_NONCE}\nHANDLE=18446744073709551616\n");
        let err = parse_challenge(&content).unwrap_err();
        assert_eq!(
            err,
            ChallengeParseError::InvalidHandle("18446744073709551616".to_string())
        );
    }

    #[test]
    fn test_reject_size_exceeded() {
        let mut large = format!("NONCE={VALID_NONCE}\nHANDLE=123\n");
        large.push_str(&"X".repeat(MAX_CHALLENGE_SIZE_BYTES + 10));
        let err = parse_challenge(&large).unwrap_err();
        assert!(matches!(err, ChallengeParseError::ExceedsMaxSize(_)));
    }

    #[test]
    fn test_reject_invalid_utf8_bytes() {
        let invalid_utf8 = vec![0xFF, 0xFE, 0xFD];
        let err = parse_challenge_bytes(&invalid_utf8).unwrap_err();
        assert_eq!(err, ChallengeParseError::InvalidUtf8);
    }

    #[test]
    fn test_read_bounded_challenge_bytes_small() {
        let content = format!("NONCE={VALID_NONCE}\nHANDLE=12345\n");
        let bytes =
            read_bounded_challenge_bytes(content.as_bytes()).expect("bounded read succeeds");
        assert_eq!(bytes, content.as_bytes());
        let challenge = parse_challenge_bytes(&bytes).expect("challenge should parse");
        assert_eq!(challenge.nonce, VALID_NONCE);
        assert_eq!(challenge.handle, 12345);
    }

    #[test]
    fn test_read_bounded_challenge_bytes_exact_limit() {
        let mut content = format!("NONCE={VALID_NONCE}\nHANDLE=12345\n");
        while content.len() < MAX_CHALLENGE_SIZE_BYTES {
            content.push(' ');
        }
        let bytes =
            read_bounded_challenge_bytes(content.as_bytes()).expect("bounded read succeeds");
        assert_eq!(bytes.len(), MAX_CHALLENGE_SIZE_BYTES);
    }

    #[test]
    fn test_read_bounded_challenge_bytes_exceeds_limit() {
        let large_data = vec![b'A'; MAX_CHALLENGE_SIZE_BYTES + 5000];
        let bytes = read_bounded_challenge_bytes(&large_data[..]).expect("bounded read succeeds");
        assert_eq!(bytes.len(), MAX_CHALLENGE_SIZE_BYTES + 1);
        let err = parse_challenge_bytes(&bytes).unwrap_err();
        assert_eq!(
            err,
            ChallengeParseError::ExceedsMaxSize(MAX_CHALLENGE_SIZE_BYTES + 1)
        );
    }

    #[test]
    fn test_read_bounded_challenge_infinite_stream() {
        let infinite_reader = std::io::repeat(b'X');
        let bytes = read_bounded_challenge_bytes(infinite_reader).expect("bounded read terminates");
        assert_eq!(bytes.len(), MAX_CHALLENGE_SIZE_BYTES + 1);
        assert_eq!(bytes.capacity(), MAX_CHALLENGE_SIZE_BYTES + 1);
        let err = parse_challenge_bytes(&bytes).unwrap_err();
        assert_eq!(
            err,
            ChallengeParseError::ExceedsMaxSize(MAX_CHALLENGE_SIZE_BYTES + 1)
        );
    }

    #[test]
    fn test_format_report_deterministic() {
        let keys = vec![
            "PATH".to_string(),
            "SYSTEMROOT".to_string(),
            "USER".to_string(),
        ];
        let report = format_report(
            r"C:\test\sentinel.exe",
            r"C:\test",
            r"C:\Windows\System32",
            true,
            false,
            true,
            VALID_NONCE,
            &keys,
        );

        assert!(report.contains("ARGV0=C:\\test\\sentinel.exe\n"));
        assert!(report.contains("ARGV_COUNT=1\n"));
        assert!(report.contains("CWD=C:\\test\n"));
        assert!(report.contains("PATH=C:\\Windows\\System32\n"));
        assert!(report.contains("CUSTOM_TEST_VAR_PRESENT=true\n"));
        assert!(report.contains("CUSTOM_VAR_PRESENT=true\n"));
        assert!(report.contains("COR_ENABLE_PROFILING_PRESENT=false\n"));
        assert!(report.contains("PROFILER_PRESENT=false\n"));
        assert!(report.contains("SET_EVENT_SUCCEEDED=true\n"));
        assert!(report.contains(&format!("NONCE={VALID_NONCE}\n")));
        assert!(report.contains(&format!("CHALLENGE_NONCE={VALID_NONCE}\n")));
        assert!(report.contains("ENV_KEYS=PATH,SYSTEMROOT,USER\n"));
    }
}
