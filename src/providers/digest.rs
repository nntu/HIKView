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

        if !algorithm.eq_ignore_ascii_case("MD5")
            && !algorithm.eq_ignore_ascii_case("MD5-sess")
            && !algorithm.eq_ignore_ascii_case("SHA-256")
            && !algorithm.eq_ignore_ascii_case("SHA-256-sess")
        {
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
        let use_sha256 = self.algorithm.to_ascii_uppercase().starts_with("SHA-256");
        let is_sess = self.algorithm.to_ascii_lowercase().ends_with("-sess");
        let hash = |s: &str| -> String {
            if use_sha256 {
                sha256_hex(s)
            } else {
                md5_hex(s)
            }
        };

        let ha1_base = hash(&format!(
            "{}:{}:{}",
            username,
            self.realm,
            password.expose_secret()
        ));
        let ha1 = if is_sess {
            hash(&format!("{ha1_base}:{}:{cnonce}", self.nonce))
        } else {
            ha1_base
        };

        let ha2 = hash(&format!("{method}:{uri}"));
        let nc_str = format!("{nc:08x}");

        let response = if let Some(qop) = &self.qop {
            hash(&format!(
                "{ha1}:{}:{nc_str}:{cnonce}:{qop}:{ha2}",
                self.nonce
            ))
        } else {
            hash(&format!("{ha1}:{}:{ha2}", self.nonce))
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

fn sha256_hex(input: &str) -> String {
    hex_lower(&sha256(input.as_bytes()))
}

/// Pure-Rust RFC 6234 SHA-256 digest for `algorithm=SHA-256` / `SHA-256-sess`.
fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while (padded.len() % 64) != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in padded.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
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

    #[test]
    fn supports_sha256_digest_challenge() {
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let header = r#"Digest realm="HikNVR", nonce="dcd98b7102dd2f0e8b11d0f600bfb0c093", qop="auth", algorithm=SHA-256"#;
        let challenge = DigestChallenge::parse(header).expect("parse sha256");
        assert_eq!(challenge.algorithm, "SHA-256");

        let pw = SecretString::from("Secret123".to_string());
        let auth = challenge.authorize_with_cnonce(
            "GET",
            "/ISAPI/System/deviceInfo",
            "admin",
            &pw,
            1,
            "0a4f113b",
        );
        assert!(auth.contains("algorithm=SHA-256"));
        assert!(!auth.contains("Secret123"));
    }
}
