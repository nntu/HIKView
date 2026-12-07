//! Pure domain models, errors, and secret-redaction helpers.
//!
//! This module MUST remain independent of UI, FFI, and network crates.

use thiserror::Error;

/// Canonical errors for core domain operations.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("invalid layout {0}; expected 1, 4, 9, or 16")]
    InvalidLayout(u8),

    #[error("invalid slot position {position} for layout {layout}")]
    InvalidSlotPosition { position: u8, layout: u8 },

    #[error("invalid port {0}; expected 1..=65535")]
    InvalidPort(u16),

    #[error("empty host")]
    EmptyHost,
}

/// Supported grid layouts in P0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum GridLayout {
    One = 1,
    Four = 4,
    Nine = 9,
    Sixteen = 16,
}

impl GridLayout {
    pub fn try_from_u8(value: u8) -> Result<Self, CoreError> {
        match value {
            1 => Ok(Self::One),
            4 => Ok(Self::Four),
            9 => Ok(Self::Nine),
            16 => Ok(Self::Sixteen),
            other => Err(CoreError::InvalidLayout(other)),
        }
    }

    pub fn count(self) -> u8 {
        self as u8
    }

    pub fn cols(self) -> usize {
        match self {
            Self::One => 1,
            Self::Four => 2,
            Self::Nine => 3,
            Self::Sixteen => 4,
        }
    }
}

/// Stream quality preference for a View slot or POC stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamQuality {
    Auto,
    Main,
    Sub,
}

impl StreamQuality {
    /// Resolves `Auto` according to HikView adaptive quality rules:
    /// `Grid 1` and `Fullscreen` -> `Main`; `Grid 4/9/16` -> `Sub`.
    pub fn resolve(self, layout: GridLayout, fullscreen: bool) -> ResolvedQuality {
        match self {
            Self::Main => ResolvedQuality::Main,
            Self::Sub => ResolvedQuality::Sub,
            Self::Auto => {
                if fullscreen || layout == GridLayout::One {
                    ResolvedQuality::Main
                } else {
                    ResolvedQuality::Sub
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedQuality {
    Main,
    Sub,
}

/// Redacts `username:password@` userinfo from URLs before logging or displaying errors.
pub fn redact_url_userinfo(input: &str) -> String {
    let Some(scheme_end) = input.find("://") else {
        return input.to_string();
    };
    let after_scheme = &input[scheme_end + 3..];
    let authority_end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..authority_end];
    if let Some(at_pos) = authority.rfind('@') {
        let mut out = String::with_capacity(input.len());
        out.push_str(&input[..scheme_end + 3]);
        out.push_str("***:***@");
        out.push_str(&after_scheme[at_pos + 1..]);
        out
    } else {
        input.to_string()
    }
}

/// Percent-encodes RTSP userinfo (username/password) per RFC 3986 unreserved set.
pub fn percent_encode_userinfo(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char);
            }
            _ => {
                out.push('%');
                out.push(hex_digit(byte >> 4));
                out.push(hex_digit(byte & 0x0f));
            }
        }
    }
    out
}

fn hex_digit(nibble: u8) -> char {
    match nibble {
        0..=9 => (b'0' + nibble) as char,
        10..=15 => (b'A' + (nibble - 10)) as char,
        _ => '0',
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adaptive_quality_matches_contract() {
        assert_eq!(
            StreamQuality::Auto.resolve(GridLayout::One, false),
            ResolvedQuality::Main
        );
        assert_eq!(
            StreamQuality::Auto.resolve(GridLayout::Four, false),
            ResolvedQuality::Sub
        );
        assert_eq!(
            StreamQuality::Auto.resolve(GridLayout::Nine, false),
            ResolvedQuality::Sub
        );
        assert_eq!(
            StreamQuality::Auto.resolve(GridLayout::Sixteen, false),
            ResolvedQuality::Sub
        );
        assert_eq!(
            StreamQuality::Auto.resolve(GridLayout::Sixteen, true),
            ResolvedQuality::Main
        );
        assert_eq!(
            StreamQuality::Sub.resolve(GridLayout::One, true),
            ResolvedQuality::Sub
        );
    }

    #[test]
    fn redacts_rtsp_credentials() {
        let url = "rtsp://admin:P@ss:word1@192.168.1.64:554/Streaming/channels/102";
        assert_eq!(
            redact_url_userinfo(url),
            "rtsp://***:***@192.168.1.64:554/Streaming/channels/102"
        );
        assert_eq!(
            redact_url_userinfo("rtsp://192.168.1.64:554/Streaming/channels/102"),
            "rtsp://192.168.1.64:554/Streaming/channels/102"
        );
    }

    #[test]
    fn percent_encodes_special_password_chars() {
        assert_eq!(percent_encode_userinfo("P@ss:/#%1"), "P%40ss%3A%2F%23%251");
    }
}
