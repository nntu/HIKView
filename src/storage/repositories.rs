//! Transactional SQLite repositories for devices, cameras, views, and settings.

use std::collections::{HashMap, HashSet};

use chrono::Utc;
use rusqlite::{Connection, OptionalExtension, params};
use secrecy::SecretString;
use uuid::Uuid;

use crate::core::{
    AppSettings, Availability, Camera, CameraSource, Device, DeviceUpsert, GridLayout, HttpScheme,
    RtspTransport, StreamQuality, View, ViewSlot,
};
use crate::providers::isapi::{DeviceInfo, DiscoveredCamera};
use crate::providers::manual::ManualChannelSpec;
use crate::security::crypto::{
    DataEncryptionKey, EncryptedCredential, WrappedDek, decrypt_device_password,
    encrypt_device_password,
};
use crate::storage::StorageError;

fn now_rfc3339() -> String {
    Utc::now().to_rfc3339()
}

pub fn has_any_encrypted_credentials(conn: &Connection) -> Result<bool, StorageError> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM devices WHERE password_ciphertext IS NOT NULL)",
        [],
        |r| r.get(0),
    )?;
    Ok(exists)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CryptoMode {
    Automatic,
    Secure,
}

#[derive(Debug, Clone)]
pub struct StoredCryptoMetadata {
    pub mode: CryptoMode,
    pub active_key_id: String,
    pub wrapped_dek: Option<Vec<u8>>,
    pub wrapping_nonce: Option<Vec<u8>>,
    pub kdf_salt: Option<Vec<u8>>,
    pub kdf_params: Option<String>,
}

pub fn get_crypto_metadata(
    conn: &Connection,
) -> Result<Option<StoredCryptoMetadata>, StorageError> {
    let row = conn
        .query_row(
            "SELECT mode, active_key_id, wrapped_dek, wrapping_nonce, kdf_salt, kdf_params
             FROM crypto_metadata WHERE id = 1",
            [],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Option<Vec<u8>>>(2)?,
                    r.get::<_, Option<Vec<u8>>>(3)?,
                    r.get::<_, Option<Vec<u8>>>(4)?,
                    r.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .optional()?;

    let Some((mode_raw, active_key_id, wrapped_dek, wrapping_nonce, kdf_salt, kdf_params)) = row
    else {
        return Ok(None);
    };

    let mode = if mode_raw.eq_ignore_ascii_case("secure") {
        CryptoMode::Secure
    } else {
        CryptoMode::Automatic
    };

    Ok(Some(StoredCryptoMetadata {
        mode,
        active_key_id,
        wrapped_dek,
        wrapping_nonce,
        kdf_salt,
        kdf_params,
    }))
}

pub fn upsert_crypto_metadata_automatic(
    conn: &Connection,
    dek: &DataEncryptionKey,
) -> Result<(), StorageError> {
    let now = now_rfc3339();
    conn.execute(
        "INSERT INTO crypto_metadata (
            id, format_version, mode, active_key_id,
            wrapped_dek, wrapping_nonce, kdf_salt, kdf_params, updated_at
         )
         VALUES (1, 1, 'automatic', ?1, NULL, NULL, NULL, NULL, ?2)
         ON CONFLICT(id) DO UPDATE SET
           format_version = excluded.format_version,
           mode = excluded.mode,
           active_key_id = excluded.active_key_id,
           wrapped_dek = NULL,
           wrapping_nonce = NULL,
           kdf_salt = NULL,
           kdf_params = NULL,
           updated_at = excluded.updated_at",
        params![dek.key_id(), now],
    )?;
    Ok(())
}

pub fn upsert_crypto_metadata_secure(
    conn: &Connection,
    key_id: &str,
    wrapped: &WrappedDek,
) -> Result<(), StorageError> {
    let now = now_rfc3339();
    conn.execute(
        "INSERT INTO crypto_metadata (
            id, format_version, mode, active_key_id,
            wrapped_dek, wrapping_nonce, kdf_salt, kdf_params, updated_at
         )
         VALUES (1, 1, 'secure', ?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(id) DO UPDATE SET
           format_version = excluded.format_version,
           mode = excluded.mode,
           active_key_id = excluded.active_key_id,
           wrapped_dek = excluded.wrapped_dek,
           wrapping_nonce = excluded.wrapping_nonce,
           kdf_salt = excluded.kdf_salt,
           kdf_params = excluded.kdf_params,
           updated_at = excluded.updated_at",
        params![
            key_id,
            wrapped.wrapped_dek,
            wrapped.wrapping_nonce,
            wrapped.kdf_salt,
            wrapped.kdf_params_json,
            now,
        ],
    )?;
    Ok(())
}

pub fn upsert_device(
    conn: &mut Connection,
    input: &DeviceUpsert,
    dek: &DataEncryptionKey,
) -> Result<Device, StorageError> {
    input.validate()?;
    let now = now_rfc3339();
    let id_str = input.id.to_string();

    let encrypted = match &input.password {
        Some(pw) => Some(encrypt_device_password(dek, input.id, pw)?),
        None => None,
    };

    let tx = conn.transaction()?;
    let exists: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM devices WHERE id = ?1)",
        [&id_str],
        |r| r.get(0),
    )?;

    if exists {
        if let Some(enc) = encrypted {
            tx.execute(
                "UPDATE devices SET
                    name = ?2, host = ?3, http_scheme = ?4, http_port = ?5, rtsp_port = ?6,
                    username = ?7, password_ciphertext = ?8, password_nonce = ?9,
                    encryption_version = ?10, key_id = ?11, enabled = ?12, updated_at = ?13
                 WHERE id = ?1",
                params![
                    id_str,
                    input.name.trim(),
                    input.host.trim(),
                    input.http_scheme.as_str(),
                    i64::from(input.http_port),
                    i64::from(input.rtsp_port),
                    input.username.trim(),
                    enc.ciphertext,
                    enc.nonce,
                    enc.encryption_version,
                    enc.key_id,
                    i64::from(input.enabled),
                    now,
                ],
            )?;
        } else {
            tx.execute(
                "UPDATE devices SET
                    name = ?2, host = ?3, http_scheme = ?4, http_port = ?5, rtsp_port = ?6,
                    username = ?7, enabled = ?8, updated_at = ?9
                 WHERE id = ?1",
                params![
                    id_str,
                    input.name.trim(),
                    input.host.trim(),
                    input.http_scheme.as_str(),
                    i64::from(input.http_port),
                    i64::from(input.rtsp_port),
                    input.username.trim(),
                    i64::from(input.enabled),
                    now,
                ],
            )?;
        }
    } else {
        let (ct, nonce, ver, kid) = match encrypted {
            Some(enc) => (
                Some(enc.ciphertext),
                Some(enc.nonce),
                Some(enc.encryption_version),
                Some(enc.key_id),
            ),
            None => (None, None, None, None),
        };
        tx.execute(
            "INSERT INTO devices (
                id, name, host, http_scheme, http_port, rtsp_port, username,
                password_ciphertext, password_nonce, encryption_version, key_id,
                enabled, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)",
            params![
                id_str,
                input.name.trim(),
                input.host.trim(),
                input.http_scheme.as_str(),
                i64::from(input.http_port),
                i64::from(input.rtsp_port),
                input.username.trim(),
                ct,
                nonce,
                ver,
                kid,
                i64::from(input.enabled),
                now,
            ],
        )?;
    }

    tx.commit()?;
    get_device(conn, input.id)?.ok_or(StorageError::NotFound("device"))
}

pub fn get_device(conn: &Connection, device_id: Uuid) -> Result<Option<Device>, StorageError> {
    conn.query_row(
        "SELECT id, name, host, http_scheme, http_port, rtsp_port, username,
                password_ciphertext IS NOT NULL, model, serial, firmware,
                channel_count, enabled, last_successful_sync, created_at, updated_at
         FROM devices WHERE id = ?1",
        [device_id.to_string()],
        row_to_device,
    )
    .optional()
    .map_err(StorageError::from)
}

pub fn list_devices(conn: &Connection) -> Result<Vec<Device>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT id, name, host, http_scheme, http_port, rtsp_port, username,
                password_ciphertext IS NOT NULL, model, serial, firmware,
                channel_count, enabled, last_successful_sync, created_at, updated_at
         FROM devices ORDER BY name COLLATE NOCASE ASC",
    )?;
    let rows = stmt.query_map([], row_to_device)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

struct RawCredentialRow {
    ciphertext: Option<Vec<u8>>,
    nonce: Option<Vec<u8>>,
    encryption_version: Option<i64>,
    key_id: Option<String>,
}

pub fn get_device_password(
    conn: &Connection,
    device_id: Uuid,
    dek: &DataEncryptionKey,
) -> Result<SecretString, StorageError> {
    let row: Option<RawCredentialRow> = conn
        .query_row(
            "SELECT password_ciphertext, password_nonce, encryption_version, key_id
             FROM devices WHERE id = ?1",
            [device_id.to_string()],
            |r| {
                Ok(RawCredentialRow {
                    ciphertext: r.get(0)?,
                    nonce: r.get(1)?,
                    encryption_version: r.get(2)?,
                    key_id: r.get(3)?,
                })
            },
        )
        .optional()?;

    let Some(RawCredentialRow {
        ciphertext: Some(ct),
        nonce: Some(nonce),
        encryption_version: Some(ver),
        key_id: Some(key_id),
    }) = row
    else {
        return Err(StorageError::MissingCredentials(device_id));
    };

    let enc = EncryptedCredential {
        ciphertext: ct,
        nonce,
        encryption_version: ver,
        key_id,
    };
    Ok(decrypt_device_password(dek, device_id, &enc)?)
}

pub fn update_device_sync_metadata(
    conn: &Connection,
    device_id: Uuid,
    info: &DeviceInfo,
    channel_count: usize,
) -> Result<(), StorageError> {
    let now = now_rfc3339();
    conn.execute(
        "UPDATE devices SET
            model = COALESCE(?2, model),
            serial = COALESCE(?3, serial),
            firmware = COALESCE(?4, firmware),
            channel_count = ?5,
            last_successful_sync = ?6,
            updated_at = ?6
         WHERE id = ?1",
        params![
            device_id.to_string(),
            info.model,
            info.serial_number,
            info.firmware_version,
            channel_count as i64,
            now,
        ],
    )?;
    Ok(())
}

/// Lists `(view_id, view_name)` for any Views that reference a camera belonging to `device_id`.
pub fn affected_views_for_device(
    conn: &Connection,
    device_id: Uuid,
) -> Result<Vec<(Uuid, String)>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT DISTINCT v.id, v.name
         FROM views v
         JOIN view_slots vs ON vs.view_id = v.id
         JOIN cameras c ON c.id = vs.camera_id
         WHERE c.device_id = ?1
         ORDER BY v.name COLLATE NOCASE ASC",
    )?;
    let rows = stmt.query_map([device_id.to_string()], |r| {
        let id_str: String = r.get(0)?;
        let name: String = r.get(1)?;
        Ok((id_str, name))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (id_str, name) = row?;
        let id = Uuid::parse_str(&id_str).map_err(|e| StorageError::CorruptData(e.to_string()))?;
        out.push((id, name));
    }
    Ok(out)
}

/// Deletes a device, its cameras, and its encrypted credentials in one transaction.
/// `view_slots.camera_id` is set to NULL via `ON DELETE SET NULL` without altering other slots.
pub fn delete_device_transactional(
    conn: &mut Connection,
    device_id: Uuid,
) -> Result<bool, StorageError> {
    let tx = conn.transaction()?;
    let affected = tx.execute("DELETE FROM devices WHERE id = ?1", [device_id.to_string()])?;
    tx.commit()?;
    Ok(affected > 0)
}

/// Clears all stored device ciphertexts after explicit user confirmation (preserves devices/cameras/views).
pub fn clear_all_device_credentials(conn: &mut Connection) -> Result<(), StorageError> {
    let now = now_rfc3339();
    let tx = conn.transaction()?;
    tx.execute(
        "UPDATE devices SET
            password_ciphertext = NULL,
            password_nonce = NULL,
            encryption_version = NULL,
            key_id = NULL,
            updated_at = ?1",
        [now],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn delete_view_transactional(
    conn: &mut Connection,
    view_id: Uuid,
) -> Result<bool, StorageError> {
    let tx = conn.transaction()?;
    let affected = tx.execute("DELETE FROM views WHERE id = ?1", [view_id.to_string()])?;
    tx.commit()?;
    Ok(affected > 0)
}

/// Identity-preserving Camera Registry reconciliation.
///
/// - Matches by `(device_id, channel_id)` and preserves `camera_id` UUID and user `alias`.
/// - Only marks missing discovered cameras `unavailable` when `complete == true`.
/// - Never deletes existing cameras or ViewSlot bindings.
pub fn reconcile_discovered_cameras(
    conn: &mut Connection,
    device_id: Uuid,
    discovered: &[DiscoveredCamera],
    complete: bool,
) -> Result<Vec<Camera>, StorageError> {
    let now = now_rfc3339();
    let dev_str = device_id.to_string();

    let tx = conn.transaction()?;

    let mut existing_by_channel: HashMap<String, (String, CameraSource)> = HashMap::new();
    {
        let mut stmt =
            tx.prepare("SELECT id, channel_id, source FROM cameras WHERE device_id = ?1")?;
        let rows = stmt.query_map([&dev_str], |r| {
            let id: String = r.get(0)?;
            let ch: String = r.get(1)?;
            let src: String = r.get(2)?;
            Ok((id, ch, src))
        })?;
        for row in rows {
            let (id, ch, src_raw) = row?;
            let src = CameraSource::parse(&src_raw).unwrap_or(CameraSource::Discovered);
            existing_by_channel.insert(ch, (id, src));
        }
    }

    let mut seen_channels = HashSet::with_capacity(discovered.len());
    for cam in discovered {
        seen_channels.insert(cam.channel_id.clone());
        let availability = match cam.online {
            Some(true) => Availability::Available,
            Some(false) => Availability::Unavailable,
            None => Availability::Available,
        };

        if let Some((existing_id, _)) = existing_by_channel.get(&cam.channel_id) {
            tx.execute(
                "UPDATE cameras SET
                    name = ?2,
                    main_stream_id = COALESCE(?3, main_stream_id),
                    sub_stream_id = COALESCE(?4, sub_stream_id),
                    availability = ?5,
                    last_seen = ?6,
                    updated_at = ?6
                 WHERE id = ?1",
                params![
                    existing_id,
                    cam.name,
                    cam.main_stream_id,
                    cam.sub_stream_id,
                    availability.as_str(),
                    now,
                ],
            )?;
        } else {
            let new_id = Uuid::new_v4().to_string();
            tx.execute(
                "INSERT INTO cameras (
                    id, device_id, channel_id, name, main_stream_id, sub_stream_id,
                    source, availability, enabled, last_seen, created_at, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'discovered', ?7, 1, ?8, ?8, ?8)",
                params![
                    new_id,
                    dev_str,
                    cam.channel_id,
                    cam.name,
                    cam.main_stream_id,
                    cam.sub_stream_id,
                    availability.as_str(),
                    now,
                ],
            )?;
        }
    }

    if complete {
        for (channel_id, (cam_id, source)) in existing_by_channel {
            if source == CameraSource::Discovered && !seen_channels.contains(&channel_id) {
                tx.execute(
                    "UPDATE cameras SET availability = 'unavailable', updated_at = ?2 WHERE id = ?1",
                    params![cam_id, now],
                )?;
            }
        }
    }

    tx.commit()?;
    list_cameras_for_device(conn, device_id)
}

pub fn upsert_manual_camera(
    conn: &mut Connection,
    device_id: Uuid,
    spec: &ManualChannelSpec,
) -> Result<Camera, StorageError> {
    let now = now_rfc3339();
    let dev_str = device_id.to_string();

    let tx = conn.transaction()?;
    let existing_id: Option<String> = tx
        .query_row(
            "SELECT id FROM cameras WHERE device_id = ?1 AND channel_id = ?2",
            params![dev_str, spec.channel_id],
            |r| r.get(0),
        )
        .optional()?;

    let cam_id = if let Some(id) = existing_id {
        tx.execute(
            "UPDATE cameras SET
                name = ?2, main_stream_id = ?3, sub_stream_id = ?4,
                source = 'manual', availability = 'unknown', updated_at = ?5
             WHERE id = ?1",
            params![id, spec.name, spec.main_stream_id, spec.sub_stream_id, now,],
        )?;
        id
    } else {
        let id = Uuid::new_v4().to_string();
        tx.execute(
            "INSERT INTO cameras (
                id, device_id, channel_id, name, main_stream_id, sub_stream_id,
                source, availability, enabled, created_at, updated_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'manual', 'unknown', 1, ?7, ?7)",
            params![
                id,
                dev_str,
                spec.channel_id,
                spec.name,
                spec.main_stream_id,
                spec.sub_stream_id,
                now,
            ],
        )?;
        id
    };
    tx.commit()?;

    let uuid = Uuid::parse_str(&cam_id).map_err(|e| StorageError::CorruptData(e.to_string()))?;
    get_camera(conn, uuid)?.ok_or(StorageError::NotFound("camera"))
}

pub fn get_camera(conn: &Connection, camera_id: Uuid) -> Result<Option<Camera>, StorageError> {
    conn.query_row(
        "SELECT id, device_id, channel_id, name, alias, main_stream_id, sub_stream_id,
                source, availability, enabled, last_seen, created_at, updated_at
         FROM cameras WHERE id = ?1",
        [camera_id.to_string()],
        row_to_camera,
    )
    .optional()
    .map_err(StorageError::from)
}

pub fn update_camera_alias(
    conn: &Connection,
    camera_id: Uuid,
    alias: Option<&str>,
) -> Result<(), StorageError> {
    let clean = alias.map(str::trim).filter(|s| !s.is_empty());
    let now = now_rfc3339();
    let affected = conn.execute(
        "UPDATE cameras SET alias = ?2, updated_at = ?3 WHERE id = ?1",
        params![camera_id.to_string(), clean, now],
    )?;
    if affected == 0 {
        return Err(StorageError::NotFound("camera"));
    }
    Ok(())
}

pub fn list_cameras_for_device(
    conn: &Connection,
    device_id: Uuid,
) -> Result<Vec<Camera>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT id, device_id, channel_id, name, alias, main_stream_id, sub_stream_id,
                source, availability, enabled, last_seen, created_at, updated_at
         FROM cameras WHERE device_id = ?1
         ORDER BY CAST(channel_id AS INTEGER) ASC, channel_id ASC",
    )?;
    let rows = stmt.query_map([device_id.to_string()], row_to_camera)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn list_all_cameras(conn: &Connection) -> Result<Vec<Camera>, StorageError> {
    let mut stmt = conn.prepare(
        "SELECT id, device_id, channel_id, name, alias, main_stream_id, sub_stream_id,
                source, availability, enabled, last_seen, created_at, updated_at
         FROM cameras
         ORDER BY device_id ASC, CAST(channel_id AS INTEGER) ASC, channel_id ASC",
    )?;
    let rows = stmt.query_map([], row_to_camera)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn save_view_transactional(conn: &mut Connection, view: &View) -> Result<(), StorageError> {
    view.validate()?;
    let now = now_rfc3339();
    let view_id = view.id.to_string();

    let tx = conn.transaction()?;
    tx.execute(
        "INSERT INTO views (id, name, layout, sort_order, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5)
         ON CONFLICT(id) DO UPDATE SET
           name = excluded.name,
           layout = excluded.layout,
           sort_order = excluded.sort_order,
           updated_at = excluded.updated_at",
        params![
            view_id,
            view.name.trim(),
            i64::from(view.layout.count()),
            view.sort_order,
            now,
        ],
    )?;

    tx.execute("DELETE FROM view_slots WHERE view_id = ?1", [&view_id])?;
    for slot in &view.slots {
        tx.execute(
            "INSERT INTO view_slots (view_id, position, camera_id, quality)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                view_id,
                i64::from(slot.position),
                slot.camera_id.map(|id| id.to_string()),
                slot.quality.as_str(),
            ],
        )?;
    }

    tx.commit()?;
    Ok(())
}

pub fn list_views(conn: &Connection) -> Result<Vec<View>, StorageError> {
    let mut view_stmt = conn.prepare(
        "SELECT id, name, layout, sort_order, created_at, updated_at
         FROM views ORDER BY sort_order ASC, name COLLATE NOCASE ASC",
    )?;
    let view_rows = view_stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, String>(5)?,
        ))
    })?;

    let mut views = Vec::new();
    for row in view_rows {
        let (id_str, name, layout_raw, sort_order, created_at, updated_at) = row?;
        let id = Uuid::parse_str(&id_str).map_err(|e| StorageError::CorruptData(e.to_string()))?;
        let layout = GridLayout::try_from_u8(u8::try_from(layout_raw).unwrap_or(0))?;

        let mut slot_stmt = conn.prepare(
            "SELECT position, camera_id, quality
             FROM view_slots WHERE view_id = ?1 ORDER BY position ASC",
        )?;
        let slot_rows = slot_stmt.query_map([&id_str], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        let mut slots = Vec::new();
        for s_row in slot_rows {
            let (pos_raw, cam_raw, qual_raw) = s_row?;
            let position = u8::try_from(pos_raw)
                .map_err(|_| StorageError::CorruptData("invalid slot position".to_string()))?;
            let camera_id = match cam_raw {
                Some(s) => Some(
                    Uuid::parse_str(&s).map_err(|e| StorageError::CorruptData(e.to_string()))?,
                ),
                None => None,
            };
            let quality = StreamQuality::parse(&qual_raw)
                .ok_or_else(|| StorageError::CorruptData(format!("invalid quality {qual_raw}")))?;
            slots.push(ViewSlot {
                position,
                camera_id,
                quality,
            });
        }

        views.push(View {
            id,
            name,
            layout,
            sort_order,
            slots,
            created_at,
            updated_at,
        });
    }

    Ok(views)
}

pub fn get_app_settings(conn: &Connection) -> Result<AppSettings, StorageError> {
    let row = conn
        .query_row(
            "SELECT startup_view_id, max_active_streams, rtsp_transport, ui_language FROM app_settings WHERE id = 1",
            [],
            |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .optional()?;

    let Some((startup_raw, max_streams, transport_raw, lang_raw)) = row else {
        return Ok(AppSettings::default());
    };

    let startup_view_id = match startup_raw {
        Some(s) => Some(Uuid::parse_str(&s).map_err(|e| StorageError::CorruptData(e.to_string()))?),
        None => None,
    };
    let rtsp_transport = RtspTransport::parse(&transport_raw).unwrap_or(RtspTransport::Tcp);
    let ui_language = {
        let trimmed = lang_raw.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            crate::core::DEFAULT_UI_LANGUAGE.to_string()
        } else {
            trimmed
        }
    };

    Ok(AppSettings {
        startup_view_id,
        max_active_streams: usize::try_from(max_streams).unwrap_or(16).max(1),
        rtsp_transport,
        ui_language,
    })
}

pub fn save_app_settings(conn: &Connection, settings: &AppSettings) -> Result<(), StorageError> {
    let now = now_rfc3339();
    let lang = settings.ui_language.trim().to_ascii_lowercase();
    let lang = if lang.is_empty() {
        crate::core::DEFAULT_UI_LANGUAGE
    } else {
        lang.as_str()
    };
    conn.execute(
        "INSERT INTO app_settings (id, startup_view_id, max_active_streams, rtsp_transport, ui_language, updated_at)
         VALUES (1, ?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(id) DO UPDATE SET
           startup_view_id = excluded.startup_view_id,
           max_active_streams = excluded.max_active_streams,
           rtsp_transport = excluded.rtsp_transport,
           ui_language = excluded.ui_language,
           updated_at = excluded.updated_at",
        params![
            settings.startup_view_id.map(|id| id.to_string()),
            settings.max_active_streams.max(1) as i64,
            settings.rtsp_transport.as_str(),
            lang,
            now,
        ],
    )?;
    Ok(())
}

fn row_to_device(r: &rusqlite::Row<'_>) -> rusqlite::Result<Device> {
    let id_str: String = r.get(0)?;
    let id = Uuid::parse_str(&id_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let scheme_raw: String = r.get(3)?;
    let http_scheme = HttpScheme::parse(&scheme_raw).unwrap_or(HttpScheme::Http);
    let http_port: i64 = r.get(4)?;
    let rtsp_port: i64 = r.get(5)?;
    let enabled_int: i64 = r.get(12)?;

    Ok(Device {
        id,
        name: r.get(1)?,
        host: r.get(2)?,
        http_scheme,
        http_port: u16::try_from(http_port).unwrap_or(80),
        rtsp_port: u16::try_from(rtsp_port).unwrap_or(554),
        username: r.get(6)?,
        has_credentials: r.get(7)?,
        model: r.get(8)?,
        serial: r.get(9)?,
        firmware: r.get(10)?,
        channel_count: r.get(11)?,
        enabled: enabled_int != 0,
        last_successful_sync: r.get(13)?,
        created_at: r.get(14)?,
        updated_at: r.get(15)?,
    })
}

fn row_to_camera(r: &rusqlite::Row<'_>) -> rusqlite::Result<Camera> {
    let id_str: String = r.get(0)?;
    let dev_str: String = r.get(1)?;
    let id = Uuid::parse_str(&id_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let device_id = Uuid::parse_str(&dev_str).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e))
    })?;
    let src_raw: String = r.get(7)?;
    let avail_raw: String = r.get(8)?;
    let enabled_int: i64 = r.get(9)?;

    Ok(Camera {
        id,
        device_id,
        channel_id: r.get(2)?,
        name: r.get(3)?,
        alias: r.get(4)?,
        main_stream_id: r.get(5)?,
        sub_stream_id: r.get(6)?,
        source: CameraSource::parse(&src_raw).unwrap_or(CameraSource::Discovered),
        availability: Availability::parse(&avail_raw).unwrap_or(Availability::Unknown),
        enabled: enabled_int != 0,
        last_seen: r.get(10)?,
        created_at: r.get(11)?,
        updated_at: r.get(12)?,
    })
}
