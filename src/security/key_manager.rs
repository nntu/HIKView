//! Automatic-mode `master.key` lifecycle (atomic creation, load, and missing/corrupt detection).

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use thiserror::Error;
use uuid::Uuid;
use zeroize::Zeroize;

use crate::security::crypto::{DEK_LEN, DataEncryptionKey};

const KEY_FILE_MAGIC: &[u8; 8] = b"HIKVKEY1";
const KEY_FILE_LEN: usize = 8 + 16 + DEK_LEN; // 56 bytes

#[derive(Debug, Error)]
pub enum KeyManagerError {
    #[error("master.key is missing at {0}; existing encrypted credentials cannot be unlocked")]
    KeyMissing(PathBuf),

    #[error("master.key is corrupt or unreadable at {0}: {1}")]
    KeyCorrupt(PathBuf, String),

    #[error("I/O error accessing key at {0}: {1}")]
    Io(PathBuf, String),
}

/// Loads an existing `master.key` or creates one on fresh install.
///
/// If `has_existing_encrypted_credentials` is `true` and `master.key` is missing,
/// this NEVER generates a replacement key; it returns `KeyManagerError::KeyMissing`.
pub fn load_or_create_automatic_key(
    key_path: &Path,
    has_existing_encrypted_credentials: bool,
) -> Result<DataEncryptionKey, KeyManagerError> {
    if key_path.exists() {
        return load_key_file(key_path);
    }

    if has_existing_encrypted_credentials {
        return Err(KeyManagerError::KeyMissing(key_path.to_path_buf()));
    }

    if let Some(parent) = key_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| KeyManagerError::Io(key_path.to_path_buf(), e.to_string()))?;
    }

    let dek = DataEncryptionKey::generate();
    write_key_file_exclusive(key_path, &dek)?;
    Ok(dek)
}

/// Replaces `master.key` ONLY after explicit user confirmation of credential reset.
pub fn reset_automatic_key_explicit(key_path: &Path) -> Result<DataEncryptionKey, KeyManagerError> {
    let dek = DataEncryptionKey::generate();
    save_automatic_key_from_dek(key_path, &dek)?;
    Ok(dek)
}

/// Persists an existing `DataEncryptionKey` to `master.key` (used when switching Secure -> Automatic).
pub fn save_automatic_key_from_dek(
    key_path: &Path,
    dek: &DataEncryptionKey,
) -> Result<(), KeyManagerError> {
    if let Some(parent) = key_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|e| KeyManagerError::Io(key_path.to_path_buf(), e.to_string()))?;
    }
    if key_path.exists() {
        fs::remove_file(key_path)
            .map_err(|e| KeyManagerError::Io(key_path.to_path_buf(), e.to_string()))?;
    }
    write_key_file_exclusive(key_path, dek)
}

/// Deletes `master.key` when switching from Automatic Mode to Secure Mode (Master Password).
pub fn remove_key_file_if_exists(key_path: &Path) -> Result<(), KeyManagerError> {
    if key_path.exists() {
        fs::remove_file(key_path)
            .map_err(|e| KeyManagerError::Io(key_path.to_path_buf(), e.to_string()))?;
    }
    Ok(())
}

pub fn load_key_file(key_path: &Path) -> Result<DataEncryptionKey, KeyManagerError> {
    let mut file = File::open(key_path)
        .map_err(|e| KeyManagerError::Io(key_path.to_path_buf(), e.to_string()))?;
    let mut buf = Vec::with_capacity(KEY_FILE_LEN);
    file.read_to_end(&mut buf)
        .map_err(|e| KeyManagerError::Io(key_path.to_path_buf(), e.to_string()))?;

    if buf.len() != KEY_FILE_LEN || &buf[..8] != KEY_FILE_MAGIC {
        buf.zeroize();
        return Err(KeyManagerError::KeyCorrupt(
            key_path.to_path_buf(),
            "invalid magic or length".to_string(),
        ));
    }

    let mut uuid_bytes = [0u8; 16];
    uuid_bytes.copy_from_slice(&buf[8..24]);
    let key_id = Uuid::from_bytes(uuid_bytes).to_string();

    let mut dek_bytes = [0u8; DEK_LEN];
    dek_bytes.copy_from_slice(&buf[24..KEY_FILE_LEN]);
    buf.zeroize();

    Ok(DataEncryptionKey::from_parts(key_id, dek_bytes))
}

fn write_key_file_exclusive(
    key_path: &Path,
    dek: &DataEncryptionKey,
) -> Result<(), KeyManagerError> {
    let key_uuid = Uuid::parse_str(dek.key_id())
        .map_err(|e| KeyManagerError::KeyCorrupt(key_path.to_path_buf(), e.to_string()))?;

    let mut payload = [0u8; KEY_FILE_LEN];
    payload[..8].copy_from_slice(KEY_FILE_MAGIC);
    payload[8..24].copy_from_slice(key_uuid.as_bytes());
    payload[24..KEY_FILE_LEN].copy_from_slice(dek.as_bytes());

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    let mut file = opts
        .open(key_path)
        .map_err(|e| KeyManagerError::Io(key_path.to_path_buf(), e.to_string()))?;
    let write_res = file.write_all(&payload).and_then(|()| file.sync_all());
    payload.zeroize();
    write_res.map_err(|e| KeyManagerError::Io(key_path.to_path_buf(), e.to_string()))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn creates_loads_and_refuses_silent_overwrite_when_missing() {
        let dir = TempDir::new().expect("temp dir");
        let key_path = dir.path().join("master.key");

        let created = load_or_create_automatic_key(&key_path, false).expect("create key");
        let loaded = load_or_create_automatic_key(&key_path, true).expect("load existing key");
        assert_eq!(created.key_id(), loaded.key_id());
        assert_eq!(created.as_bytes(), loaded.as_bytes());

        fs::remove_file(&key_path).expect("remove key");
        let err = load_or_create_automatic_key(&key_path, true)
            .err()
            .expect("must refuse generating replacement when credentials exist");
        assert!(matches!(err, KeyManagerError::KeyMissing(_)));
    }

    #[test]
    fn detects_corrupt_key_file() {
        let dir = TempDir::new().expect("temp dir");
        let key_path = dir.path().join("master.key");
        fs::write(&key_path, b"corrupt-bytes").expect("write corrupt");

        let err = load_or_create_automatic_key(&key_path, true)
            .err()
            .expect("must detect corruption");
        assert!(matches!(err, KeyManagerError::KeyCorrupt(_, _)));
    }
}
