//! AES-256-GCM credential encryption with canonical AAD and zeroization.

use aes_gcm::aead::{Aead, KeyInit, OsRng, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use rand::RngCore;
use secrecy::{ExposeSecret, SecretString};
use thiserror::Error;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

pub const CURRENT_ENCRYPTION_VERSION: i64 = 1;
pub const NONCE_LEN: usize = 12;
pub const DEK_LEN: usize = 32;
const APP_AAD_LABEL: &str = "hikview-cred";

#[derive(Debug, Error)]
pub enum CryptoError {
    #[error("unsupported encryption version {0}")]
    UnsupportedVersion(i64),

    #[error("invalid nonce length {0}; expected {NONCE_LEN}")]
    InvalidNonceLength(usize),

    #[error("key id mismatch (expected '{expected}', found '{found}')")]
    KeyMismatch { expected: String, found: String },

    #[error("encryption failed")]
    EncryptFailed,

    #[error("decryption failed (wrong key, tampered ciphertext, or AAD mismatch)")]
    DecryptFailed,
}

/// 256-bit Data Encryption Key with automatic zeroization on drop.
#[derive(Clone)]
pub struct DataEncryptionKey {
    key_id: String,
    bytes: Zeroizing<[u8; DEK_LEN]>,
}

impl DataEncryptionKey {
    pub fn from_parts(key_id: String, raw: [u8; DEK_LEN]) -> Self {
        Self {
            key_id,
            bytes: Zeroizing::new(raw),
        }
    }

    pub fn generate() -> Self {
        let mut raw = [0u8; DEK_LEN];
        OsRng.fill_bytes(&mut raw);
        Self {
            key_id: Uuid::new_v4().to_string(),
            bytes: Zeroizing::new(raw),
        }
    }

    pub fn key_id(&self) -> &str {
        &self.key_id
    }

    pub fn as_bytes(&self) -> &[u8; DEK_LEN] {
        &self.bytes
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncryptedCredential {
    pub ciphertext: Vec<u8>,
    pub nonce: Vec<u8>,
    pub encryption_version: i64,
    pub key_id: String,
}

/// Builds canonical AAD binding app label, immutable device UUID, field name, and format version.
pub fn build_credential_aad(device_id: Uuid, field_name: &str, version: i64) -> Vec<u8> {
    format!("{APP_AAD_LABEL}|v{version}|{device_id}|{field_name}").into_bytes()
}

/// Encrypts a secret password with AES-256-GCM using a fresh random 96-bit nonce.
pub fn encrypt_device_password(
    dek: &DataEncryptionKey,
    device_id: Uuid,
    password: &SecretString,
) -> Result<EncryptedCredential, CryptoError> {
    let key = Key::<Aes256Gcm>::from_slice(dek.as_bytes());
    let cipher = Aes256Gcm::new(key);

    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let aad = build_credential_aad(device_id, "password", CURRENT_ENCRYPTION_VERSION);

    let mut plaintext = Zeroizing::new(password.expose_secret().as_bytes().to_vec());
    let ciphertext = cipher
        .encrypt(
            nonce,
            Payload {
                msg: plaintext.as_slice(),
                aad: &aad,
            },
        )
        .map_err(|_| CryptoError::EncryptFailed)?;
    plaintext.zeroize();

    Ok(EncryptedCredential {
        ciphertext,
        nonce: nonce_bytes.to_vec(),
        encryption_version: CURRENT_ENCRYPTION_VERSION,
        key_id: dek.key_id().to_string(),
    })
}

/// Decrypts an encrypted device password, verifying version, key_id, nonce, auth tag, and AAD.
pub fn decrypt_device_password(
    dek: &DataEncryptionKey,
    device_id: Uuid,
    cred: &EncryptedCredential,
) -> Result<SecretString, CryptoError> {
    if cred.encryption_version != CURRENT_ENCRYPTION_VERSION {
        return Err(CryptoError::UnsupportedVersion(cred.encryption_version));
    }
    if cred.key_id != dek.key_id() {
        return Err(CryptoError::KeyMismatch {
            expected: dek.key_id().to_string(),
            found: cred.key_id.clone(),
        });
    }
    if cred.nonce.len() != NONCE_LEN {
        return Err(CryptoError::InvalidNonceLength(cred.nonce.len()));
    }

    let key = Key::<Aes256Gcm>::from_slice(dek.as_bytes());
    let cipher = Aes256Gcm::new(key);
    let nonce = Nonce::from_slice(&cred.nonce);
    let aad = build_credential_aad(device_id, "password", cred.encryption_version);

    let plaintext = Zeroizing::new(
        cipher
            .decrypt(
                nonce,
                Payload {
                    msg: &cred.ciphertext,
                    aad: &aad,
                },
            )
            .map_err(|_| CryptoError::DecryptFailed)?,
    );

    let s = String::from_utf8(plaintext.to_vec()).map_err(|_| CryptoError::DecryptFailed)?;
    Ok(SecretString::from(s))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn roundtrip_and_nonce_uniqueness() {
        let dek = DataEncryptionKey::generate();
        let dev_id = Uuid::new_v4();
        let secret = SecretString::from("S3cur3!NVR#Pass".to_string());

        let mut nonces = HashSet::new();
        for _ in 0..32 {
            let enc = encrypt_device_password(&dek, dev_id, &secret).expect("encrypt");
            assert!(nonces.insert(enc.nonce.clone()), "nonce must be unique");
            let dec = decrypt_device_password(&dek, dev_id, &enc).expect("decrypt");
            assert_eq!(dec.expose_secret(), "S3cur3!NVR#Pass");
        }
    }

    #[test]
    fn rejects_tamper_wrong_key_and_wrong_device_aad() {
        let dek1 = DataEncryptionKey::generate();
        let dek2 = DataEncryptionKey::generate();
        let dev1 = Uuid::new_v4();
        let dev2 = Uuid::new_v4();
        let secret = SecretString::from("AdminPass123".to_string());

        let enc = encrypt_device_password(&dek1, dev1, &secret).expect("encrypt");

        // Wrong key
        assert!(matches!(
            decrypt_device_password(&dek2, dev1, &enc),
            Err(CryptoError::KeyMismatch { .. })
        ));

        // Wrong device_id (AAD mismatch)
        assert!(matches!(
            decrypt_device_password(&dek1, dev2, &enc),
            Err(CryptoError::DecryptFailed)
        ));

        // Tampered ciphertext
        let mut tampered = enc.clone();
        tampered.ciphertext[0] ^= 0xFF;
        assert!(matches!(
            decrypt_device_password(&dek1, dev1, &tampered),
            Err(CryptoError::DecryptFailed)
        ));

        // Tampered nonce
        let mut bad_nonce = enc.clone();
        bad_nonce.nonce[0] ^= 0x01;
        assert!(matches!(
            decrypt_device_password(&dek1, dev1, &bad_nonce),
            Err(CryptoError::DecryptFailed)
        ));

        // Unknown version
        let mut bad_ver = enc;
        bad_ver.encryption_version = 99;
        assert!(matches!(
            decrypt_device_password(&dek1, dev1, &bad_ver),
            Err(CryptoError::UnsupportedVersion(99))
        ));
    }
}
