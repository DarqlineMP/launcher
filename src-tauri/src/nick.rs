//! The nickname rule a server applies to `ClientHello`, checked before it is saved or sent. See
//! https://github.com/DarqlineMP/server/blob/main/docs/protocol/connection.md#clienthello-0x01

use serde::Serialize;

/// The nickname field is 64 bytes of UTF-8; a name has 3..=32 characters (Unicode scalar values).
pub const MAX_BYTES: usize = 64;
pub const MAX_CHARS: usize = 32;
const MIN_CHARS: usize = 3;

/// One broken rule; the UI words each one.
#[derive(Serialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NickError {
    Empty,
    Invisible,
    EdgeSpace,
    /// Two spaces in a row, or a space other than the plain one: names that look alike are one name.
    Spacing,
    TooShort,
    TooLong,
    /// Within 32 characters, but some take 3 or 4 bytes and the whole is past 64.
    TooManyBytes,
}

/// Every rule `nick` breaks, in display order; empty means a server accepts its form.
pub fn check(nick: &str) -> Vec<NickError> {
    if nick.is_empty() {
        return vec![NickError::Empty];
    }
    let mut errors = Vec::new();
    if nick.chars().any(|c| c.is_control() || is_format_char(c)) {
        errors.push(NickError::Invisible);
    }
    if nick.trim() != nick {
        errors.push(NickError::EdgeSpace);
    }
    if nick.contains("  ") || nick.chars().any(|c| c.is_whitespace() && c != ' ' && !c.is_control()) {
        errors.push(NickError::Spacing);
    }
    let chars = nick.chars().count();
    if chars < MIN_CHARS {
        errors.push(NickError::TooShort);
    }
    if chars > MAX_CHARS {
        errors.push(NickError::TooLong);
    } else if nick.len() > MAX_BYTES {
        errors.push(NickError::TooManyBytes);
    }
    errors
}

/// Unicode general category Cf, the same table the server rejects names by.
fn is_format_char(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{0600}'..='\u{0605}'
            | '\u{061C}'
            | '\u{06DD}'
            | '\u{070F}'
            | '\u{0890}'..='\u{0891}'
            | '\u{08E2}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206F}'
            | '\u{FEFF}'
            | '\u{FFF9}'..='\u{FFFB}'
            | '\u{110BD}'
            | '\u{110CD}'
            | '\u{13430}'..='\u{1343F}'
            | '\u{1BCA0}'..='\u{1BCA3}'
            | '\u{1D173}'..='\u{1D17A}'
            | '\u{E0001}'
            | '\u{E0020}'..='\u{E007F}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_latin_and_cyrillic_within_the_field() {
        assert!(check("darkstussy").is_empty());
        assert!(check("Иван_Иванов").is_empty());
        assert!(check("Александр_Смирнов").is_empty());
        assert!(check("Иван Иванов").is_empty());
        assert!(check("abc").is_empty());
        assert!(
            check(&"Я".repeat(MAX_CHARS)).is_empty(),
            "32 Cyrillic letters are 64 bytes"
        );
    }

    #[test]
    fn counts_characters_and_then_bytes() {
        assert_eq!(check("аб"), vec![NickError::TooShort]); // 4 bytes, 2 characters
        assert!(check(&"x".repeat(MAX_CHARS)).is_empty());
        assert_eq!(check(&"x".repeat(MAX_CHARS + 1)), vec![NickError::TooLong]);
        assert_eq!(
            check(&"Я".repeat(MAX_CHARS + 1)),
            vec![NickError::TooLong],
            "characters first"
        );
        assert_eq!(check(&"€".repeat(22)), vec![NickError::TooManyBytes]); // 22 characters, 66 bytes
    }

    #[test]
    fn reports_every_broken_rule() {
        assert_eq!(check(""), vec![NickError::Empty]);
        assert_eq!(check(" a"), vec![NickError::EdgeSpace, NickError::TooShort]);
        assert_eq!(check("ab\u{200B}c"), vec![NickError::Invisible]);
        assert_eq!(check("ab\tc"), vec![NickError::Invisible]);
        assert_eq!(check("abc "), vec![NickError::EdgeSpace]);
        assert_eq!(check("Иван  Иванов"), vec![NickError::Spacing]);
        assert_eq!(check("Иван\u{A0}Иванов"), vec![NickError::Spacing]);
    }
}
