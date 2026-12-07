//! AES-256-GCM credential encryption with canonical AAD and zeroization.

use aes_gcm::aead::{Aead, KeyInit, OsRng, Payload};
use aes_gcm::{Aes256Gcm, Key, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use rand::RngCore;
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

pub const CURRENT_ENCRYPTION_VERSION: i64 = 1;
pub const NONCE_LEN: usize = 12;
pub const DEK_LEN: usize = 32;
pub const KDF_SALT_LEN: usize = 16;
const APP_AAD_LABEL: &str = "hikview-cred";
const WRAP_AAD_LABEL: &str = "hikview-dek-wrap";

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

    #[error("key derivation failed: {0}")]
    KdfFailed(String),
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Argon2idParams {
    pub m_cost_kib: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl Default for Argon2idParams {
    fn default() -> Self {
        Self {
            m_cost_kib: 65_536,
            t_cost: 3,
            p_cost: 1,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WrappedDek {
    pub wrapped_dek: Vec<u8>,
    pub wrapping_nonce: Vec<u8>,
    pub kdf_salt: Vec<u8>,
    pub kdf_params_json: String,
}

fn derive_kek_argon2id(
    master_password: &SecretString,
    salt: &[u8],
    params: &Argon2idParams,
) -> Result<Zeroizing<[u8; DEK_LEN]>, CryptoError> {
    let a2_params = Params::new(
        params.m_cost_kib,
        params.t_cost,
        params.p_cost,
        Some(DEK_LEN),
    )
    .map_err(|e| CryptoError::KdfFailed(e.to_string()))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, a2_params);
    let mut kek = Zeroizing::new([0u8; DEK_LEN]);
    argon2
        .hash_password_into(master_password.expose_secret().as_bytes(), salt, &mut *kek)
        .map_err(|e| CryptoError::KdfFailed(e.to_string()))?;
    Ok(kek)
}

/// Wraps the active 256-bit DEK with a KEK derived from `master_password` via Argon2id.
pub fn wrap_dek_with_password(
    dek: &DataEncryptionKey,
    master_password: &SecretString,
) -> Result<WrappedDek, CryptoError> {
    let mut salt = [0u8; KDF_SALT_LEN];
    OsRng.fill_bytes(&mut salt);
    let params = Argon2idParams::default();
    let kek = derive_kek_argon2id(master_password, &salt, &params)?;

    let key = Key::<Aes256Gcm>::from_slice(&*kek);
    let cipher = Aes256Gcm::new(key);

    let mut nonce_bytes = [0u8; NONCE_LEN];
    OsRng.fill_bytes(&mut nonce_bytes);
    let nonce = Nonce::from_slice(&nonce_bytes);
    let aad = format!("{WRAP_AAD_LABEL}|v1|{}", dek.key_id()).into_bytes();

    let wrapped_dek = cipher
        .encrypt(
            nonce,
            Payload {
                msg: dek.as_bytes().as_slice(),
                aad: &aad,
            },
        )
        .map_err(|_| CryptoError::EncryptFailed)?;

    let kdf_params_json =
        serde_json::to_string(&params).map_err(|e| CryptoError::KdfFailed(e.to_string()))?;

    Ok(WrappedDek {
        wrapped_dek,
        wrapping_nonce: nonce_bytes.to_vec(),
        kdf_salt: salt.to_vec(),
        kdf_params_json,
    })
}

/// Unwraps a `WrappedDek` using `master_password`; fails on wrong password or tampered data.
pub fn unwrap_dek_with_password(
    key_id: &str,
    wrapped_dek: &[u8],
    wrapping_nonce: &[u8],
    kdf_salt: &[u8],
    kdf_params_json: &str,
    master_password: &SecretString,
) -> Result<DataEncryptionKey, CryptoError> {
    if wrapping_nonce.len() != NONCE_LEN {
        return Err(CryptoError::InvalidNonceLength(wrapping_nonce.len()));
    }
    let params: Argon2idParams =
        serde_json::from_str(kdf_params_json).map_err(|e| CryptoError::KdfFailed(e.to_string()))?;
    let kek = derive_kek_argon2id(master_password, kdf_salt, &params)?;

    let key = Key::<Aes256Gcm>::from_slice(&*kek);
    let cipher = Aes256Gcm::new(key);
    let nonce = Nonce::from_slice(wrapping_nonce);
    let aad = format!("{WRAP_AAD_LABEL}|v1|{key_id}").into_bytes();

    let dek_plain = Zeroizing::new(
        cipher
            .decrypt(
                nonce,
                Payload {
                    msg: wrapped_dek,
                    aad: &aad,
                },
            )
            .map_err(|_| CryptoError::DecryptFailed)?,
    );
    if dek_plain.len() != DEK_LEN {
        return Err(CryptoError::DecryptFailed);
    }
    let mut raw = [0u8; DEK_LEN];
    raw.copy_from_slice(&dek_plain);
    Ok(DataEncryptionKey::from_parts(key_id.to_string(), raw))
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

    #[test]
    fn argon2id_dek_wrap_unwrap_and_wrong_password_rejected() {
        let dek = DataEncryptionKey::generate();
        let master = SecretString::from("MyStr0ngMaster!".to_string());
        let wrong = SecretString::from("WrongMaster".to_string());

        let wrapped = wrap_dek_with_password(&dek, &master).expect("wrap dek");
        let unwrapped = unwrap_dek_with_password(
            dek.key_id(),
            &wrapped.wrapped_dek,
            &wrapped.wrapping_nonce,
            &wrapped.kdf_salt,
            &wrapped.kdf_params_json,
            &master,
        )
        .expect("unwrap dek");

        assert_eq!(unwrapped.key_id(), dek.key_id());
        assert_eq!(unwrapped.as_bytes(), dek.as_bytes());

        assert!(matches!(
            unwrap_dek_with_password(
                dek.key_id(),
                &wrapped.wrapped_dek,
                &wrapped.wrapping_nonce,
                &wrapped.kdf_salt,
                &wrapped.kdf_params_json,
                &wrong,
            ),
            Err(CryptoError::DecryptFailed)
        ));
    }
}
