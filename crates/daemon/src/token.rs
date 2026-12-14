use rand::random;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Token(u128);

impl Token {
    pub fn generate() -> Self {
        Self(random())
    }

    pub fn from_hex(s: &str) -> Option<Self> {
        if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        u128::from_str_radix(s, 16).ok().map(Token)
    }

    fn as_hex(&self) -> String {
        format!("{:032x}", self.0)
    }
}

impl Serialize for Token {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.as_hex())
    }
}

impl<'de> Deserialize<'de> for Token {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Token::from_hex(&s).ok_or_else(|| serde::de::Error::custom("invalid token hex"))
    }
}

impl fmt::Display for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_hex())
    }
}

pub const TITLE_PREFIX: &str = "den:";

/// The window title carrying `token`. The display part is sanitized: it
/// ends up inside an OSC 0 sequence, where a BEL or ESC from a directory
/// or tool name would end the sequence and inject terminal escapes.
pub fn title_for(token: &Token, display: &str) -> String {
    format!("{TITLE_PREFIX}{token} {}", sanitize(display))
}

pub fn token_from_title(title: &str) -> Option<Token> {
    let rest = title.strip_prefix(TITLE_PREFIX)?;
    let hex = rest.split_whitespace().next()?;
    Token::from_hex(hex)
}

pub fn sanitize(display: &str) -> String {
    display
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_round_trip() {
        let t = Token(0xdead_beef);
        let title = title_for(&t, "my proj");
        assert_eq!(token_from_title(&title), Some(t));
    }

    #[test]
    fn titles_never_carry_control_characters() {
        let title = title_for(&Token(1), "x\x07\x1b]52;c;cHduZWQ=\x07\u{9b}y");
        assert!(!title.chars().any(char::is_control), "{title:?}");
        assert!(title.ends_with("y"));
    }

    #[test]
    fn token_is_hex_32() {
        assert_eq!(Token::generate().to_string().len(), 32);
    }

    #[test]
    fn rejects_lookalikes() {
        assert_eq!(token_from_title("den:xyz"), None);
        assert_eq!(token_from_title("nvim: deadbeef"), None);
        assert_eq!(
            token_from_title("den:zzz45678901234567890123456789012 x"),
            None
        );
    }

    #[test]
    fn strips_control_chars_from_display() {
        assert_eq!(sanitize("a\u{1b}]7501;b\u{7}"), "a ]7501;b");
    }

    #[test]
    fn tokens_are_random() {
        assert_ne!(Token::generate(), Token::generate());
    }

    #[test]
    fn serde_round_trip() {
        let t = Token::generate();
        let s = serde_json::to_string(&t).unwrap();
        let back: Token = serde_json::from_str(&s).unwrap();
        assert_eq!(t, back);
    }
}
