//! Host codes: the short name a viewer types to reach a host.
//!
//! A code is 8 characters of Crockford base32 (40 random bits), shown as
//! `XXXX-XXXX`. Parsing ignores case, dashes and spaces, and reads `I`/`L`
//! as `1` and `O` as `0`, so a code read aloud or retyped still works.
//!
//! A host keeps its code in `<state dir>/host-code`, beside `host-id`, so it
//! stays the same across restarts.

use std::fmt;
use std::io;
use std::path::Path;
use std::str::FromStr;

use thiserror::Error;

/// Crockford base32 alphabet (no I, L, O or U).
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Characters in a code, without the dash.
pub const CODE_LEN: usize = 8;

/// File name of the stored code inside the state directory.
pub const CODE_FILE: &str = "host-code";

/// Why a string is not a host code.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CodeError {
    /// The code does not have exactly eight characters.
    #[error("a host code has 8 characters, not {0}")]
    Length(usize),
    /// The code has a character outside Crockford base32.
    #[error("{0:?} is not allowed in a host code")]
    Character(char),
}

/// A host code, stored as its eight canonical upper-case characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct HostCode([u8; CODE_LEN]);

impl HostCode {
    /// Makes a new random code.
    ///
    /// # Errors
    /// An I/O error if the system has no random source.
    pub fn generate() -> io::Result<Self> {
        let mut bytes = [0_u8; 5];
        getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
        Ok(Self::from_bits(bytes))
    }

    /// Builds the code for 40 bits of input.
    fn from_bits(bytes: [u8; 5]) -> Self {
        let mut bits = bytes
            .iter()
            .fold(0_u64, |acc, &b| (acc << 8) | u64::from(b));
        let mut out = [0_u8; CODE_LEN];
        for slot in out.iter_mut().rev() {
            // The mask keeps the index below 32.
            #[allow(clippy::cast_possible_truncation)]
            let index = (bits & 0x1f) as usize;
            *slot = ALPHABET[index];
            bits >>= 5;
        }
        Self(out)
    }

    /// Parses a code typed by a person. Case, dashes and spaces are ignored.
    ///
    /// # Errors
    /// [`CodeError`] if the text is not eight Crockford base32 characters.
    pub fn parse(text: &str) -> Result<Self, CodeError> {
        let mut out = [0_u8; CODE_LEN];
        let mut len = 0;
        for c in text.chars() {
            if c == '-' || c.is_whitespace() {
                continue;
            }
            let canonical = match c.to_ascii_uppercase() {
                'I' | 'L' => '1',
                'O' => '0',
                other => other,
            };
            let byte = u8::try_from(canonical)
                .ok()
                .filter(|b| ALPHABET.contains(b))
                .ok_or(CodeError::Character(c))?;
            if len < CODE_LEN {
                out[len] = byte;
            }
            len += 1;
        }
        if len == CODE_LEN {
            Ok(Self(out))
        } else {
            Err(CodeError::Length(len))
        }
    }
}

impl fmt::Display for HostCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (a, b) = self.0.split_at(CODE_LEN / 2);
        // Both halves are ASCII from ALPHABET.
        let a = std::str::from_utf8(a).map_err(|_| fmt::Error)?;
        let b = std::str::from_utf8(b).map_err(|_| fmt::Error)?;
        write!(f, "{a}-{b}")
    }
}

impl FromStr for HostCode {
    type Err = CodeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

/// Loads this machine's host code from the state directory, creating and
/// saving one the first time.
///
/// # Errors
/// An I/O error if there is no state directory or the file cannot be read
/// or written.
pub fn load_or_create_code() -> io::Result<HostCode> {
    let dir = renderd_config::identity::state_dir()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no home or APPDATA directory"))?;
    load_or_create_code_in(&dir)
}

/// [`load_or_create_code`] in a given directory.
///
/// # Errors
/// An I/O error if the file cannot be read or written.
pub fn load_or_create_code_in(dir: &Path) -> io::Result<HostCode> {
    let path = dir.join(CODE_FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => {
            if let Ok(code) = HostCode::parse(text.trim()) {
                return Ok(code);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    replace_code_in(dir)
}

/// Makes and saves a new host code in `dir`, replacing any old one.
///
/// A host calls this when its user wants to stop old viewers from finding it.
///
/// # Errors
/// An I/O error if the file cannot be written.
pub fn replace_code_in(dir: &Path) -> io::Result<HostCode> {
    std::fs::create_dir_all(dir)?;
    let code = HostCode::generate()?;
    std::fs::write(dir.join(CODE_FILE), format!("{code}\n"))?;
    Ok(code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_generated_codes_format_and_parse_back() {
        for _ in 0..64 {
            let code = HostCode::generate().unwrap();
            let text = code.to_string();
            assert_eq!(text.len(), 9);
            assert_eq!(text.as_bytes()[4], b'-');
            assert_eq!(HostCode::parse(&text).unwrap(), code);
        }
    }

    #[test]
    fn test_known_bits_encode_to_known_code() {
        assert_eq!(HostCode::from_bits([0; 5]).to_string(), "0000-0000");
        assert_eq!(HostCode::from_bits([0xff; 5]).to_string(), "ZZZZ-ZZZZ");
        assert_eq!(
            HostCode::from_bits([0, 0, 0, 0, 33]).to_string(),
            "0000-0011"
        );
    }

    #[test]
    fn test_parse_ignores_case_dashes_and_spaces() {
        let code = HostCode::parse("AB12-CD34").unwrap();
        assert_eq!(HostCode::parse("ab12cd34").unwrap(), code);
        assert_eq!(HostCode::parse(" ab12 - cd34 ").unwrap(), code);
        assert_eq!(HostCode::parse("a-b-1-2-c-d-3-4").unwrap(), code);
        assert_eq!("ab12-cd34".parse::<HostCode>().unwrap(), code);
    }

    #[test]
    fn test_parse_reads_look_alike_letters_as_digits() {
        assert_eq!(
            HostCode::parse("IL0O-0000").unwrap(),
            HostCode::parse("1100-0000").unwrap()
        );
    }

    #[test]
    fn test_parse_rejects_bad_codes() {
        assert_eq!(HostCode::parse("ABC"), Err(CodeError::Length(3)));
        assert_eq!(HostCode::parse("ABCD-EFGH-J"), Err(CodeError::Length(9)));
        assert_eq!(HostCode::parse("ABCD-EFGU"), Err(CodeError::Character('U')));
        assert_eq!(HostCode::parse("ABCD-EF*H"), Err(CodeError::Character('*')));
        assert_eq!(HostCode::parse(""), Err(CodeError::Length(0)));
    }

    #[test]
    fn test_code_is_created_once_then_reused() {
        let dir = tempfile::tempdir().unwrap();
        let first = load_or_create_code_in(dir.path()).unwrap();
        assert_eq!(load_or_create_code_in(dir.path()).unwrap(), first);
        let stored = std::fs::read_to_string(dir.path().join(CODE_FILE)).unwrap();
        assert_eq!(stored.trim(), first.to_string());
    }

    #[test]
    fn test_corrupt_code_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(CODE_FILE), "not a code").unwrap();
        let code = load_or_create_code_in(dir.path()).unwrap();
        assert_eq!(load_or_create_code_in(dir.path()).unwrap(), code);
    }
}
