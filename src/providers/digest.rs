//! HTTP Digest authentication (RFC 2617 / RFC 7616 MD5) for Hikvision ISAPI.

use md5::{Digest as Md5Digest, Md5};
use rand::RngCore;
use secrecy::{ExposeSecret, SecretString};
use std::collections::HashMap;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DigestError {
    #[error("missing or non-Digest WWW-Authenticate challenge")]
    NotDigestChallenge,

    #[error("missing required Digest challenge field: {0}")]
    MissingField(&'static str),

    #[error("unsupported Digest algorithm: {0}")]
    UnsupportedAlgorithm(String),
}

#[derive(Debug, Clone)]
pub struct DigestChallenge {
    pub realm: String,
    pub nonce: String,
    pub qop: Option<String>,
    pub opaque: Option<String>,
    pub algorithm: String,
    pub stale: bool,
}

impl DigestChallenge {
    /// Parses a `WWW-Authenticate: Digest ...` header value.
    pub fn parse(header_value: &str) -> Result<Self, DigestError> {
        let trimmed = header_value.trim();
        let rest = trimmed
            .strip_prefix("Digest ")
            .or_else(|| trimmed.strip_prefix("digest "))
            .ok_or(DigestError::NotDigestChallenge)?;

        let params = parse_auth_params(rest);

        let realm = params
            .get("realm")
            .cloned()
            .ok_or(DigestError::MissingField("realm"))?;
        let nonce = params
            .get("nonce")
            .cloned()
            .ok_or(DigestError::MissingField("nonce"))?;
        let algorithm = params
            .get("algorithm")
            .cloned()
            .unwrap_or_else(|| "MD5".to_string());

        if !algorithm.eq_ignore_ascii_case("MD5") && !algorithm.eq_ignore_ascii_case("MD5-sess") {
            return Err(DigestError::UnsupportedAlgorithm(algorithm));
        }

        let qop = params.get("qop").and_then(|raw| {
            let options: Vec<&str> = raw.split(',').map(str::trim).collect();
            if options.iter().any(|o| o.eq_ignore_ascii_case("auth")) {
                Some("auth".to_string())
            } else {
                None
            }
        });

        let stale = params
            .get("stale")
            .is_some_and(|s| s.eq_ignore_ascii_case("true"));

        Ok(Self {
            realm,
            nonce,
            qop,
            opaque: params.get("opaque").cloned(),
            algorithm,
            stale,
        })
    }

    /// Builds an `Authorization: Digest ...` header value without exposing secrets in errors.
    pub fn authorize(
        &self,
        method: &str,
        uri: &str,
        username: &str,
        password: &SecretString,
        nc: u32,
    ) -> String {
        let mut cnonce_bytes = [0u8; 8];
        rand::thread_rng().fill_bytes(&mut cnonce_bytes);
        let cnonce = hex_lower(&cnonce_bytes);
        self.authorize_with_cnonce(method, uri, username, password, nc, &cnonce)
    }

    /// Deterministic variant for unit tests.
    pub(crate) fn authorize_with_cnonce(
        &self,
        method: &str,
        uri: &str,
        username: &str,
        password: &SecretString,
        nc: u32,
        cnonce: &str,
    ) -> String {
        let ha1_base = md5_hex(&format!(
            "{}:{}:{}",
            username,
            self.realm,
            password.expose_secret()
        ));
        let ha1 = if self.algorithm.eq_ignore_ascii_case("MD5-sess") {
            md5_hex(&format!("{ha1_base}:{}:{cnonce}", self.nonce))
        } else {
            ha1_base
        };

        let ha2 = md5_hex(&format!("{method}:{uri}"));
        let nc_str = format!("{nc:08x}");

        let response = if let Some(qop) = &self.qop {
            md5_hex(&format!(
                "{ha1}:{}:{nc_str}:{cnonce}:{qop}:{ha2}",
                self.nonce
            ))
        } else {
            md5_hex(&format!("{ha1}:{}:{ha2}", self.nonce))
        };

        let mut parts = vec![
            format!("username=\"{}\"", escape_quoted(username)),
            format!("realm=\"{}\"", escape_quoted(&self.realm)),
            format!("nonce=\"{}\"", escape_quoted(&self.nonce)),
            format!("uri=\"{}\"", escape_quoted(uri)),
            format!("algorithm={}", self.algorithm),
            format!("response=\"{response}\""),
        ];

        if let Some(qop) = &self.qop {
            parts.push(format!("qop={qop}"));
            parts.push(format!("nc={nc_str}"));
            parts.push(format!("cnonce=\"{cnonce}\""));
        }
        if let Some(opaque) = &self.opaque {
            parts.push(format!("opaque=\"{}\"", escape_quoted(opaque)));
        }

        format!("Digest {}", parts.join(", "))
    }
}

fn parse_auth_params(input: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut chars = input.char_indices().peekable();

    while let Some(&(start, _)) = chars.peek() {
        // Skip commas and whitespace
        let mut key_start = start;
        while let Some(&(idx, ch)) = chars.peek() {
            if ch == ',' || ch.is_whitespace() {
                chars.next();
                key_start = idx + ch.len_utf8();
            } else {
                break;
            }
        }
        if chars.peek().is_none() {
            break;
        }

        // Read key up to '='
        let mut key_end = key_start;
        while let Some(&(idx, ch)) = chars.peek() {
            if ch == '=' {
                key_end = idx;
                chars.next();
                break;
            }
            key_end = idx + ch.len_utf8();
            chars.next();
        }
        let key = input[key_start..key_end].trim().to_ascii_lowercase();
        if key.is_empty() {
            continue;
        }

        // Skip whitespace before value
        while let Some(&(_, ch)) = chars.peek() {
            if ch.is_whitespace() {
                chars.next();
            } else {
                break;
            }
        }

        let value = if let Some(&(_, '"')) = chars.peek() {
            chars.next(); // consume opening quote
            let mut val = String::new();
            while let Some((_, ch)) = chars.next() {
                if ch == '\\' {
                    if let Some((_, escaped)) = chars.next() {
                        val.push(escaped);
                    }
                } else if ch == '"' {
                    break;
                } else {
                    val.push(ch);
                }
            }
            val
        } else {
            let mut val = String::new();
            while let Some(&(_, ch)) = chars.peek() {
                if ch == ',' {
                    break;
                }
                val.push(ch);
                chars.next();
            }
            val.trim().to_string()
        };

        map.insert(key, value);
    }

    map
}

fn escape_quoted(input: &str) -> String {
    input.replace('\\', "\\\\").replace('"', "\\\"")
}

fn md5_hex(input: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(input.as_bytes());
    let digest = hasher.finalize();
    hex_lower(&digest)
}

fn hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hikvision_digest_challenge_and_computes_response() {
        let header = r#"Digest qop="auth", realm="IP Camera(12345)", nonce="4d5631393a30303a31", stale="FALSE""#;
        let challenge = DigestChallenge::parse(header).expect("parse digest challenge");
        assert_eq!(challenge.realm, "IP Camera(12345)");
        assert_eq!(challenge.nonce, "4d5631393a30303a31");
        assert_eq!(challenge.qop.as_deref(), Some("auth"));
        assert!(!challenge.stale);

        let pw = SecretString::from("Admin12345".to_string());
        let auth = challenge.authorize_with_cnonce(
            "GET",
            "/ISAPI/System/deviceInfo",
            "admin",
            &pw,
            1,
            "0a4f113b",
        );

        assert!(auth.starts_with("Digest "));
        assert!(auth.contains("username=\"admin\""));
        assert!(auth.contains("qop=auth"));
        assert!(auth.contains("nc=00000001"));
        assert!(auth.contains("cnonce=\"0a4f113b\""));
        assert!(!auth.contains("Admin12345"));
    }

    #[test]
    fn rejects_non_digest_challenge() {
        let err = DigestChallenge::parse("Basic realm=\"test\"").expect_err("must reject basic");
        assert!(matches!(err, DigestError::NotDigestChallenge));
    }
}
