---
trigger: model_decision
description: Apply when implementing or modifying SQLite storage, migrations, database worker, credential encryption (AES-256-GCM, Argon2id), key management, redaction, TLS, XML parsing, or security controls.
---

# Storage, Credential Encryption & Security Rules

## 1. SQLite Storage Rules (MUST)

- **Driver & concurrency**: Use `rusqlite` with `bundled` feature; pin compatible stable version and commit `Cargo.lock`. No SQLx, ORM, or DB server in P0. A single database worker owns the connection and communicates via bounded commands; never block UI or async executor. Never hold a transaction across network/FFI calls.
- **Migrations**: Sequential transactional SQL migrations with upgrade tests; never edit released migrations. Initialize DB on first run. If schema version is newer than app or migration fails, report clearly and preserve data—never auto-reset.
- **Pragmas & location**: Local database `hikview.db`; enable `PRAGMA foreign_keys=ON` and `busy_timeout=5000` on every connection; WAL mode for local filesystem, `synchronous=FULL`. Never run DB over a network share. Verify PRAGMAs at runtime.
- **Queries & transactions**: Use parameterized SQL, query-aligned indexes, and transactions for discovery reconciliation, saving View + slots, deleting NVR, and updating `startup_view_id`. Never store video, frames, or continuous FPS/bitrate in SQLite; runtime state stays in RAM. `recording_cache` uses TTL if needed.
- **Backups**: Consistent backup via SQLite Backup API—never copy an open WAL-mode DB file directly. Restore must verify schema and matching key. Exclude DB, keys, backups, and logs from git and release packages.

### Minimum Logical Schema

| Table | Columns / Constraints |
|---|---|
| `devices` | `id` TEXT PK, `name`, `host`, `http_scheme`, `http_port`, `rtsp_port`, `username`, `password_ciphertext` BLOB, `password_nonce` BLOB, `encryption_version`, `key_id`, optional `model`/`serial`/`firmware`, `enabled`, timestamps |
| `cameras` | `id` TEXT PK, `device_id` FK, `channel_id`, `name`, optional `alias`, main/sub stream metadata, `availability`, `last_seen`; `UNIQUE(device_id, channel_id)` |
| `views` | `id` TEXT PK, `name`, `layout` CHECK IN (1,4,9,16), `sort_order`, timestamps |
| `view_slots` | `view_id` FK ON DELETE CASCADE, `position`, `camera_id` nullable FK ON DELETE SET NULL, `quality` CHECK IN (`auto`,`main`,`sub`); `PK(view_id, position)` |
| `app_settings` | singleton settings, `startup_view_id` nullable FK ON DELETE SET NULL, preferences |
| `schema_migrations` | `version` PK, `applied_at` |
| `recording_cache` | optional in G3; `camera_id`, UTC intervals, expiry; no credential-bearing URI |
| `crypto_metadata` | format version, mode, `active_key_id`, wrapped DEK/nonce and KDF salt/parameters when applicable |

- Validate slot range against parent layout in service transaction (and optionally trigger). Cascade device deletion to cameras only after user confirmation; preserve slot positions. Missing camera from discovery is NOT a delete.
- `password_ciphertext`, `password_nonce`, and `key_id` must be all present for saved credentials, or all absent for an explicitly unconfigured device. Never store placeholder plaintext.
- JSON import/export excludes passwords, keys, credential-bearing URLs, and ciphertext by default; imported NVRs require credential entry.

## 2. Independent Credential Storage (MUST)

No mandatory OS Keyring, external service, or user account. Store NVR username and encrypted password in SQLite using audited Rust crates `aes-gcm`, `argon2`, `secrecy`, `zeroize`, and OS CSPRNG (`Cargo.lock` pinned). Never implement custom cryptography.

### Modes (Pragmatic P0 Scope)

- **Automatic Mode (default, P0)**: Generate a random 256-bit DEK at initial setup and store in `master.key` in the user's app data directory (Unix `0600` permissions; standard user-profile isolation on Windows—no heavy custom Win32 DACL or key-rotation UI required in P0). Create atomically with exclusive creation; never overwrite an existing key. Auto-unlock on startup for unattended monitoring.
- **Secure Mode (P1, deferred)**: Master Password + Argon2id-wrapped DEK, key rotation, and advanced recovery flows are deferred to P1 so P0 stays lightweight and focused on viewing/playback. Do not ship an unimplemented security mode as functional.

### Encryption & Lifecycle

- **AES-256-GCM**: Fresh random 96-bit nonce for every encryption under a key; retain auth tag in ciphertext. AAD uses canonical encoding of application/domain label, immutable Device UUID, credential field, and format version. Reject tampered ciphertext/AAD or unknown version. Never derive keys from IP, serial, username, or fixed app strings.
- **Zero-leakage**: Encrypt before INSERT/UPDATE; plaintext password must never enter SQL, WAL, backups, exported JSON, or logs. Decrypt only when connecting; keep secret lifetime short and zeroize where feasible. Redact mpv errors and RTSP userinfo; never pass passwords via CLI.
- **Key missing/corrupt**: If DB exists but required key is missing/corrupt, never silently generate a replacement or overwrite ciphertext. Show recovery / re-enter credentials workflow and allow browsing metadata offline. Failed decrypt must never be treated as an empty password. Explicit reset requires confirmation and preserves View mappings.
- **Data locations**: Default to OS app data directory; explicit portable mode uses `data/hikview.db`, `data/master.key` (Automatic only), and protected backups. Reject or warn if permissions cannot be secured.
- **G1 acceptance**: Save/restart/reconnect with encrypted credentials; wrong key, missing key, tampered nonce/tag/AAD; password update preserving camera/view IDs; verify DB/WAL/log/export contain no plaintext test password; delete NVR transaction; backup/restore.

## 3. General Security Rules (MUST)

- Use NVR accounts with minimum viewer privileges; never write configuration to NVRs in P0.
- Prefer HTTPS when supported; never disable TLS verification globally. For self-signed certs, support explicit trust/pinning or report error. RTSP is typically unencrypted (LAN/VPN only; do not recommend exposing ports 554/8000 publicly).
- Never log passwords, `Authorization` headers, URL userinfo, tokens, or raw requests/responses containing secrets. Redact native engine errors before logging.
- XML parser must enforce size limits and disable external entity resolution. Enforce timeouts, bounded queues, and max response sizes on all network inputs.
- Never execute shell commands with data from NVRs. Never download binaries at runtime. Verify provenance, checksums, and licenses of native dependencies when packaging.
