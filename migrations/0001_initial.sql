-- HikView Initial Schema (Migration 0001)
-- Enforces PRAGMA foreign_keys = ON at connection initialization.

CREATE TABLE IF NOT EXISTS schema_migrations (
    version INTEGER PRIMARY KEY,
    applied_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS crypto_metadata (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    format_version INTEGER NOT NULL,
    mode TEXT NOT NULL CHECK (mode IN ('automatic', 'secure')),
    active_key_id TEXT NOT NULL,
    wrapped_dek BLOB,
    wrapping_nonce BLOB,
    kdf_salt BLOB,
    kdf_params TEXT,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS devices (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    host TEXT NOT NULL,
    http_scheme TEXT NOT NULL CHECK (http_scheme IN ('http', 'https')),
    http_port INTEGER NOT NULL CHECK (http_port BETWEEN 1 AND 65535),
    rtsp_port INTEGER NOT NULL CHECK (rtsp_port BETWEEN 1 AND 65535),
    username TEXT NOT NULL,
    password_ciphertext BLOB,
    password_nonce BLOB,
    encryption_version INTEGER,
    key_id TEXT,
    model TEXT,
    serial TEXT,
    firmware TEXT,
    channel_count INTEGER,
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    last_successful_sync TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    CHECK (
        (password_ciphertext IS NULL AND password_nonce IS NULL AND encryption_version IS NULL AND key_id IS NULL)
        OR
        (password_ciphertext IS NOT NULL AND password_nonce IS NOT NULL AND encryption_version IS NOT NULL AND key_id IS NOT NULL)
    )
);

CREATE TABLE IF NOT EXISTS cameras (
    id TEXT PRIMARY KEY,
    device_id TEXT NOT NULL REFERENCES devices(id) ON DELETE CASCADE,
    channel_id TEXT NOT NULL,
    name TEXT NOT NULL,
    alias TEXT,
    main_stream_id TEXT,
    sub_stream_id TEXT,
    source TEXT NOT NULL CHECK (source IN ('discovered', 'manual')),
    availability TEXT NOT NULL CHECK (availability IN ('unknown', 'available', 'unavailable')),
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    last_seen TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (device_id, channel_id)
);

CREATE TABLE IF NOT EXISTS views (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    layout INTEGER NOT NULL CHECK (layout IN (1, 4, 9, 16)),
    sort_order INTEGER NOT NULL DEFAULT 0,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS view_slots (
    view_id TEXT NOT NULL REFERENCES views(id) ON DELETE CASCADE,
    position INTEGER NOT NULL CHECK (position >= 0 AND position < 16),
    camera_id TEXT REFERENCES cameras(id) ON DELETE SET NULL,
    quality TEXT NOT NULL DEFAULT 'auto' CHECK (quality IN ('auto', 'main', 'sub')),
    PRIMARY KEY (view_id, position)
);

CREATE TABLE IF NOT EXISTS app_settings (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    startup_view_id TEXT REFERENCES views(id) ON DELETE SET NULL,
    max_active_streams INTEGER NOT NULL DEFAULT 16 CHECK (max_active_streams >= 1),
    rtsp_transport TEXT NOT NULL DEFAULT 'tcp' CHECK (rtsp_transport IN ('tcp', 'udp')),
    updated_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_cameras_device_id ON cameras(device_id);
CREATE INDEX IF NOT EXISTS idx_view_slots_camera_id ON view_slots(camera_id);
