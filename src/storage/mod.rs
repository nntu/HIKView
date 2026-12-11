//! SQLite storage bootstrap, PRAGMA verification, versioned migrations, backup, and DB worker.

pub mod repositories;

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rusqlite::backup::Backup;
use rusqlite::{Connection, ErrorCode, OpenFlags};
use thiserror::Error;
use uuid::Uuid;

use crate::core::{CoreError, Device, DeviceUpsert};
use crate::security::crypto::{CryptoError, DataEncryptionKey};
use crate::security::key_manager::KeyManagerError;

pub const MIGRATION_0001: &str = include_str!("../../migrations/0001_initial.sql");
pub const MIGRATION_0002: &str = include_str!("../../migrations/0002_ui_language.sql");
pub const MIGRATION_0003: &str = include_str!("../../migrations/0003_telemetry_metrics.sql");
pub const MIGRATION_0004: &str = include_str!("../../migrations/0004_performance_indexes.sql");

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("domain error: {0}")]
    Core(#[from] CoreError),

    #[error("crypto error: {0}")]
    Crypto(#[from] CryptoError),

    #[error("key manager error: {0}")]
    KeyManager(#[from] KeyManagerError),

    #[error("database schema version {found} is newer than supported version {supported}")]
    SchemaTooNew { found: i64, supported: i64 },

    #[error("{0} not found")]
    NotFound(&'static str),

    #[error("missing credentials for device {0}")]
    MissingCredentials(Uuid),

    #[error("corrupt database data: {0}")]
    CorruptData(String),

    #[error("database worker channel closed")]
    WorkerClosed,

    #[error("database is opened in read-only shared mode")]
    ReadOnly,
}

const LATEST_SCHEMA_VERSION: i64 = 4;

/// Opens a local SQLite database, enforces required PRAGMAs, and applies pending migrations.
pub fn open_and_migrate(path: &Path) -> Result<Connection, StorageError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| StorageError::CorruptData(format!("create db dir: {e}")))?;
    }
    let mut conn = Connection::open(path)?;
    configure_connection(&conn)?;
    apply_migrations(&mut conn)?;
    tracing::info!(db = %path.display(), "SQLite database opened and migrated");
    Ok(conn)
}

/// Opens an existing SQLite database in read-only mode (for shared multi-viewer deployments).
pub fn open_read_only(path: &Path) -> Result<Connection, StorageError> {
    let conn = open_read_only_conn(path)?;
    let version = read_schema_version(&conn)?;
    if version == 0 {
        return Err(StorageError::CorruptData(
            "database schema is not initialized (cannot initialize in read-only mode)".to_string(),
        ));
    }
    if version > LATEST_SCHEMA_VERSION {
        return Err(StorageError::SchemaTooNew {
            found: version,
            supported: LATEST_SCHEMA_VERSION,
        });
    }
    tracing::info!(db = %path.display(), schema_version = version, "SQLite database opened in read-only shared mode");
    Ok(conn)
}

fn open_read_only_conn(path: &Path) -> Result<Connection, StorageError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.execute_batch(
        "PRAGMA busy_timeout = 10000;
         PRAGMA foreign_keys = ON;
         PRAGMA query_only = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -8192;",
    )?;
    Ok(conn)
}

/// Opens an in-memory SQLite database (for deterministic tests) and applies migrations.
pub fn open_in_memory_and_migrate() -> Result<Connection, StorageError> {
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;",
    )?;
    apply_migrations(&mut conn)?;
    Ok(conn)
}

/// Performs a consistent online backup using SQLite's Backup API (safe under WAL mode).
pub fn backup_database(src: &Connection, dest_path: &Path) -> Result<(), StorageError> {
    if let Some(parent) = dest_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|e| StorageError::CorruptData(format!("create backup dir: {e}")))?;
    }
    let mut dest = Connection::open(dest_path)?;
    let backup = Backup::new(src, &mut dest)?;
    backup.run_to_completion(100, std::time::Duration::from_millis(10), None)?;
    tracing::info!(dest = %dest_path.display(), "SQLite backup completed");
    Ok(())
}

fn is_sqlite_busy(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(e, _)
            if e.code == ErrorCode::DatabaseBusy || e.code == ErrorCode::DatabaseLocked
    )
}

fn retry_on_busy<T, F>(mut op: F) -> Result<T, StorageError>
where
    F: FnMut() -> Result<T, rusqlite::Error>,
{
    let mut attempts = 0_u32;
    loop {
        match op() {
            Ok(v) => return Ok(v),
            Err(e) if is_sqlite_busy(&e) && attempts < 10 => {
                attempts += 1;
                thread::sleep(Duration::from_millis(25 * u64::from(attempts)));
            }
            Err(e) => return Err(StorageError::Sqlite(e)),
        }
    }
}

fn configure_connection(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "PRAGMA busy_timeout = 10000;
         PRAGMA foreign_keys = ON;",
    )?;

    let current_mode: String =
        retry_on_busy(|| conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)))?;
    if !current_mode.eq_ignore_ascii_case("wal") {
        retry_on_busy(|| conn.execute_batch("PRAGMA journal_mode = WAL;"))?;
    }

    conn.execute_batch(
        "PRAGMA synchronous = NORMAL;
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -16384;
         PRAGMA mmap_size = 67108864;",
    )?;
    Ok(())
}

fn read_schema_version(conn: &Connection) -> Result<i64, StorageError> {
    let has_migrations_table: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations')",
        [],
        |row| row.get(0),
    )?;

    if has_migrations_table {
        Ok(conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )?)
    } else {
        Ok(0)
    }
}

fn apply_migrations(conn: &mut Connection) -> Result<(), StorageError> {
    let initial_version = retry_on_busy(|| {
        read_schema_version(conn).map_err(|e| match e {
            StorageError::Sqlite(se) => se,
            other => rusqlite::Error::ToSqlConversionFailure(Box::new(other)),
        })
    })?;

    if initial_version > LATEST_SCHEMA_VERSION {
        return Err(StorageError::SchemaTooNew {
            found: initial_version,
            supported: LATEST_SCHEMA_VERSION,
        });
    }
    if initial_version == LATEST_SCHEMA_VERSION {
        return Ok(());
    }

    // Acquire IMMEDIATE lock only when migrations are actually needed so concurrent viewers don't contend.
    retry_on_busy(|| conn.execute_batch("BEGIN IMMEDIATE;"))?;

    let migration_result: Result<(), StorageError> = (|| {
        let current_version = read_schema_version(conn)?;
        if current_version > LATEST_SCHEMA_VERSION {
            return Err(StorageError::SchemaTooNew {
                found: current_version,
                supported: LATEST_SCHEMA_VERSION,
            });
        }

        if current_version < 1 {
            conn.execute_batch(MIGRATION_0001)?;
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, datetime('now'))",
                [1_i64],
            )?;
        }

        if current_version < 2 {
            conn.execute_batch(MIGRATION_0002)?;
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, datetime('now'))",
                [2_i64],
            )?;
        }

        if current_version < 3 {
            conn.execute_batch(MIGRATION_0003)?;
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, datetime('now'))",
                [3_i64],
            )?;
        }

        if current_version < 4 {
            conn.execute_batch(MIGRATION_0004)?;
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, datetime('now'))",
                [4_i64],
            )?;
        }

        Ok(())
    })();

    match migration_result {
        Ok(()) => {
            conn.execute_batch("COMMIT;")?;
            Ok(())
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(err)
        }
    }
}

type DbTask = Box<dyn FnOnce(&mut Connection) + Send + 'static>;

enum WorkerMsg {
    Run(DbTask),
    Shutdown,
}

/// Pool of read-only SQLite connections for concurrent non-blocking reads under WAL/shared mode.
struct ReadPool {
    slots: Vec<Mutex<Connection>>,
    next_idx: AtomicUsize,
}

impl ReadPool {
    fn open(path: &Path, size: usize) -> Result<Self, StorageError> {
        let count = size.clamp(1, 16);
        let mut slots = Vec::with_capacity(count);
        for _ in 0..count {
            slots.push(Mutex::new(open_read_only_conn(path)?));
        }
        Ok(Self {
            slots,
            next_idx: AtomicUsize::new(0),
        })
    }

    fn len(&self) -> usize {
        self.slots.len()
    }

    fn with_conn<F, T>(&self, f: F) -> Result<T, StorageError>
    where
        F: FnOnce(&Connection) -> Result<T, StorageError>,
    {
        let len = self.slots.len();
        let start = self.next_idx.fetch_add(1, Ordering::Relaxed) % len;
        for offset in 0..len {
            let idx = (start + offset) % len;
            if let Ok(guard) = self.slots[idx].try_lock() {
                return f(&guard);
            }
        }
        let guard = self.slots[start]
            .lock()
            .map_err(|_| StorageError::CorruptData("read pool mutex poisoned".to_string()))?;
        f(&guard)
    }
}

/// Database worker with a single serialized writer and an optional concurrent multi-reader pool.
pub struct DbWorker {
    tx: SyncSender<WorkerMsg>,
    handle: Option<JoinHandle<()>>,
    read_pool: Option<Arc<ReadPool>>,
    read_only: bool,
}

impl DbWorker {
    /// Starts a single-connection worker (used for in-memory test DBs without a file path).
    pub fn start(conn: Connection) -> Self {
        Self::start_internal(conn, None, false)
    }

    /// Starts a database worker backed by a concurrent multi-reader pool for file-based DBs.
    pub fn start_with_pool(
        conn: Connection,
        db_path: &Path,
        read_pool_size: usize,
        read_only: bool,
    ) -> Result<Self, StorageError> {
        let pool = Arc::new(ReadPool::open(db_path, read_pool_size)?);
        tracing::info!(
            db = %db_path.display(),
            readers = pool.len(),
            read_only,
            "SQLite multi-reader pool initialized"
        );
        Ok(Self::start_internal(conn, Some(pool), read_only))
    }

    fn start_internal(
        mut conn: Connection,
        read_pool: Option<Arc<ReadPool>>,
        read_only: bool,
    ) -> Self {
        let (tx, rx): (SyncSender<WorkerMsg>, Receiver<WorkerMsg>) = mpsc::sync_channel(64);
        let handle = thread::Builder::new()
            .name("hikview-db-worker".to_string())
            .spawn(move || {
                while let Ok(msg) = rx.recv() {
                    match msg {
                        WorkerMsg::Run(task) => task(&mut conn),
                        WorkerMsg::Shutdown => break,
                    }
                }
            })
            .expect("spawn db worker thread");

        Self {
            tx,
            handle: Some(handle),
            read_pool,
            read_only,
        }
    }

    pub fn is_read_only(&self) -> bool {
        self.read_only
    }

    pub fn read_pool_size(&self) -> usize {
        self.read_pool.as_ref().map_or(1, |p| p.len())
    }

    /// Executes a read-only closure concurrently using the multi-reader pool (non-blocking for writers).
    pub async fn read<F, T>(&self, f: F) -> Result<T, StorageError>
    where
        F: FnOnce(&Connection) -> Result<T, StorageError> + Send + 'static,
        T: Send + 'static,
    {
        if let Some(pool) = &self.read_pool {
            let pool = Arc::clone(pool);
            return tokio::task::spawn_blocking(move || pool.with_conn(f))
                .await
                .map_err(|_| StorageError::WorkerClosed)?;
        }
        self.execute(move |conn| f(conn)).await
    }

    /// Blocking read-only helper using the multi-reader pool when available.
    pub fn read_blocking<F, T>(&self, f: F) -> Result<T, StorageError>
    where
        F: FnOnce(&Connection) -> Result<T, StorageError> + Send + 'static,
        T: Send + 'static,
    {
        if let Some(pool) = &self.read_pool {
            return pool.with_conn(f);
        }
        self.execute_blocking(move |conn| f(conn))
    }

    /// Executes a synchronous write/mutation closure on the dedicated DB writer thread.
    pub async fn execute<F, T>(&self, f: F) -> Result<T, StorageError>
    where
        F: FnOnce(&mut Connection) -> Result<T, StorageError> + Send + 'static,
        T: Send + 'static,
    {
        if self.read_only {
            return Err(StorageError::ReadOnly);
        }
        let (resp_tx, resp_rx) = tokio::sync::oneshot::channel();
        let task: DbTask = Box::new(move |conn| {
            let _ = resp_tx.send(f(conn));
        });
        self.tx
            .send(WorkerMsg::Run(task))
            .map_err(|_| StorageError::WorkerClosed)?;
        resp_rx.await.map_err(|_| StorageError::WorkerClosed)?
    }

    /// Blocking write/mutation helper for synchronous startup/teardown paths.
    pub fn execute_blocking<F, T>(&self, f: F) -> Result<T, StorageError>
    where
        F: FnOnce(&mut Connection) -> Result<T, StorageError> + Send + 'static,
        T: Send + 'static,
    {
        if self.read_only {
            return Err(StorageError::ReadOnly);
        }
        let (resp_tx, resp_rx) = mpsc::sync_channel(1);
        let task: DbTask = Box::new(move |conn| {
            let _ = resp_tx.send(f(conn));
        });
        self.tx
            .send(WorkerMsg::Run(task))
            .map_err(|_| StorageError::WorkerClosed)?;
        resp_rx.recv().map_err(|_| StorageError::WorkerClosed)?
    }

    pub fn upsert_device_blocking(
        &self,
        input: DeviceUpsert,
        dek: DataEncryptionKey,
    ) -> Result<Device, StorageError> {
        self.execute_blocking(move |conn| repositories::upsert_device(conn, &input, &dek))
    }
}

impl Drop for DbWorker {
    fn drop(&mut self) {
        let _ = self.tx.send(WorkerMsg::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{
        Availability, CameraSource, GridLayout, HttpScheme, StreamQuality, View, ViewSlot,
    };
    use crate::providers::isapi::DiscoveredCamera;
    use crate::providers::manual::ManualChannelSpec;
    use crate::storage::repositories::*;
    use secrecy::{ExposeSecret, SecretString};
    use tempfile::{NamedTempFile, TempDir};

    #[test]
    fn migration_enforces_foreign_keys_and_constraints() {
        let tmp = NamedTempFile::new().expect("create temp db file");
        let conn = open_and_migrate(tmp.path()).expect("open and migrate temp db");

        let fk_enabled: i64 = conn
            .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
            .expect("read foreign_keys pragma");
        assert_eq!(fk_enabled, 1);

        let version: i64 = conn
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                r.get(0)
            })
            .expect("read schema version");
        assert_eq!(version, LATEST_SCHEMA_VERSION);

        let bad_layout = conn.execute(
            "INSERT INTO views (id, name, layout, sort_order, created_at, updated_at)
             VALUES ('v1', 'Bad', 5, 0, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [],
        );
        assert!(bad_layout.is_err());

        let orphan_cam = conn.execute(
            "INSERT INTO cameras (id, device_id, channel_id, name, source, availability, created_at, updated_at)
             VALUES ('c1', 'missing-dev', '1', 'Cam', 'discovered', 'unknown', '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [],
        );
        assert!(orphan_cam.is_err());
    }

    #[test]
    fn rejects_newer_schema_without_resetting_data() {
        let mut conn = open_in_memory_and_migrate().expect("init in-memory db");
        conn.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (99, '2026-01-01T00:00:00Z')",
            [],
        )
        .expect("insert future version");

        let err = apply_migrations(&mut conn).expect_err("must reject newer schema");
        assert!(matches!(
            err,
            StorageError::SchemaTooNew {
                found: 99,
                supported: LATEST_SCHEMA_VERSION
            }
        ));
    }

    #[test]
    fn encrypted_credentials_never_leak_plaintext_to_db_and_backup_restores() {
        let dir = TempDir::new().expect("temp dir");
        let db_path = dir.path().join("hikview.db");
        let backup_path = dir.path().join("hikview.backup.db");
        let dek = DataEncryptionKey::generate();
        let dev_id = Uuid::new_v4();
        let secret_text = "SuperSecretNVR!987654";

        {
            let mut conn = open_and_migrate(&db_path).expect("open db");
            upsert_crypto_metadata_automatic(&conn, &dek).expect("crypto meta");

            upsert_device(
                &mut conn,
                &DeviceUpsert {
                    id: dev_id,
                    name: "HQ NVR".to_string(),
                    host: "192.168.1.64".to_string(),
                    http_scheme: HttpScheme::Http,
                    http_port: 80,
                    rtsp_port: 554,
                    username: "admin".to_string(),
                    password: Some(SecretString::from(secret_text.to_string())),
                    enabled: true,
                },
                &dek,
            )
            .expect("insert device");

            let pw = get_device_password(&conn, dev_id, &dek).expect("decrypt password");
            assert_eq!(pw.expose_secret(), secret_text);

            backup_database(&conn, &backup_path).expect("backup db");
        }

        // Verify raw DB file does not contain plaintext password
        let raw_bytes = std::fs::read(&db_path).expect("read db bytes");
        assert!(
            !raw_bytes
                .windows(secret_text.len())
                .any(|w| w == secret_text.as_bytes()),
            "plaintext password must never appear in SQLite file"
        );

        // Verify backup restores cleanly and decrypts with same DEK
        let restored = open_and_migrate(&backup_path).expect("open backup");
        let pw = get_device_password(&restored, dev_id, &dek).expect("decrypt from backup");
        assert_eq!(pw.expose_secret(), secret_text);
    }

    #[test]
    fn reconciliation_preserves_ids_and_nvr_delete_clears_only_affected_slots() {
        let mut conn = open_in_memory_and_migrate().expect("open mem db");
        let dek = DataEncryptionKey::generate();
        let dev1 = Uuid::new_v4();
        let dev2 = Uuid::new_v4();

        for (id, name, host) in [(dev1, "NVR-1", "10.0.0.1"), (dev2, "NVR-2", "10.0.0.2")] {
            upsert_device(
                &mut conn,
                &DeviceUpsert {
                    id,
                    name: name.to_string(),
                    host: host.to_string(),
                    http_scheme: HttpScheme::Http,
                    http_port: 80,
                    rtsp_port: 554,
                    username: "admin".to_string(),
                    password: Some(SecretString::from("pass".to_string())),
                    enabled: true,
                },
                &dek,
            )
            .expect("upsert dev");
        }

        // Both NVRs have channel_id "1" -> must get distinct camera_ids
        let cams1 = reconcile_discovered_cameras(
            &mut conn,
            dev1,
            &[DiscoveredCamera {
                channel_id: "1".to_string(),
                name: "Gate".to_string(),
                main_stream_id: Some("101".to_string()),
                sub_stream_id: Some("102".to_string()),
                online: Some(true),
                codec: None,
                resolution: None,
            }],
            true,
        )
        .expect("reconcile dev1");
        let cams2 = reconcile_discovered_cameras(
            &mut conn,
            dev2,
            &[DiscoveredCamera {
                channel_id: "1".to_string(),
                name: "Gate".to_string(),
                main_stream_id: Some("101".to_string()),
                sub_stream_id: Some("102".to_string()),
                online: Some(true),
                codec: None,
                resolution: None,
            }],
            true,
        )
        .expect("reconcile dev2");

        assert_ne!(cams1[0].id, cams2[0].id);

        // Partial discovery with empty list must NOT mark camera unavailable
        let partial = reconcile_discovered_cameras(&mut conn, dev1, &[], false).expect("partial");
        assert_eq!(partial[0].availability, Availability::Available);

        // Complete discovery with empty list marks discovered camera unavailable, preserving UUID
        let missing = reconcile_discovered_cameras(&mut conn, dev1, &[], true).expect("missing");
        assert_eq!(missing[0].id, cams1[0].id);
        assert_eq!(missing[0].availability, Availability::Unavailable);

        // Manual camera on dev1
        let manual = upsert_manual_camera(
            &mut conn,
            dev1,
            &ManualChannelSpec::validate("9", "Manual Cam", Some("901"), None).expect("spec"),
        )
        .expect("manual cam");
        assert_eq!(manual.source, CameraSource::Manual);

        // Save View referencing cams1[0] and cams2[0]
        let view_id = Uuid::new_v4();
        save_view_transactional(
            &mut conn,
            &View {
                id: view_id,
                name: "Multi-NVR".to_string(),
                layout: GridLayout::Four,
                sort_order: 0,
                slots: vec![
                    ViewSlot {
                        position: 0,
                        camera_id: Some(cams1[0].id),
                        quality: StreamQuality::Auto,
                    },
                    ViewSlot {
                        position: 1,
                        camera_id: Some(cams2[0].id),
                        quality: StreamQuality::Main,
                    },
                ],
                created_at: String::new(),
                updated_at: String::new(),
            },
        )
        .expect("save view");

        let affected = affected_views_for_device(&conn, dev1).expect("affected views");
        assert_eq!(affected.len(), 1);
        assert_eq!(affected[0].0, view_id);

        // Delete dev1 -> slot 0 becomes NULL, slot 1 remains cams2[0].id
        assert!(delete_device_transactional(&mut conn, dev1).expect("delete dev1"));
        let views = list_views(&conn).expect("list views");
        assert_eq!(views[0].slots[0].camera_id, None);
        assert_eq!(views[0].slots[1].camera_id, Some(cams2[0].id));
    }

    #[test]
    fn telemetry_rollup_preserves_totals_before_purging_details() {
        let mut conn = open_in_memory_and_migrate().expect("init in-memory db");
        let dek = DataEncryptionKey::generate();
        let dev_id = Uuid::new_v4();
        upsert_device(
            &mut conn,
            &DeviceUpsert {
                id: dev_id,
                name: "NVR-Eval".to_string(),
                host: "10.141.7.200".to_string(),
                http_scheme: HttpScheme::Http,
                http_port: 80,
                rtsp_port: 554,
                username: "admin".to_string(),
                password: Some(SecretString::from("pass".to_string())),
                enabled: true,
            },
            &dek,
        )
        .expect("insert dev");

        let cam_samples_1 = vec![repositories::CameraTelemetrySampleInput {
            device_id: dev_id,
            camera_id: None,
            channel_id: "1".to_string(),
            quality: "sub".to_string(),
            codec: "H.264".to_string(),
            resolution: "640x480".to_string(),
            hwdec: "d3d11va-copy".to_string(),
            bitrate_kbps: 400,
            fps: 20.0,
            state: "Playing".to_string(),
        }];
        let cam_samples_2 = vec![repositories::CameraTelemetrySampleInput {
            device_id: dev_id,
            camera_id: None,
            channel_id: "1".to_string(),
            quality: "sub".to_string(),
            codec: "H.264".to_string(),
            resolution: "640x480".to_string(),
            hwdec: "d3d11va-copy".to_string(),
            bitrate_kbps: 800,
            fps: 20.0,
            state: "Playing".to_string(),
        }];

        // Two old samples on 2026-12-01, one recent sample on 2026-12-08
        repositories::insert_telemetry_batch(
            &mut conn,
            "2026-12-01T10:00:00Z",
            30,
            1,
            400,
            0.4,
            0.05,
            &cam_samples_1,
        )
        .expect("insert old sample 1");
        repositories::insert_telemetry_batch(
            &mut conn,
            "2026-12-01T10:00:30Z",
            30,
            1,
            800,
            0.8,
            0.10,
            &cam_samples_2,
        )
        .expect("insert old sample 2");
        repositories::insert_telemetry_batch(
            &mut conn,
            "2026-12-08T08:00:00Z",
            30,
            1,
            600,
            0.6,
            0.075,
            &cam_samples_1,
        )
        .expect("insert recent sample");

        let (cam_deleted, sys_deleted) =
            repositories::rollup_and_purge_telemetry_before(&mut conn, "2026-12-05T00:00:00Z")
                .expect("rollup and purge");
        assert_eq!(cam_deleted, 2);
        assert_eq!(sys_deleted, 2);

        let raw_left: i64 = conn
            .query_row("SELECT COUNT(*) FROM camera_telemetry_samples", [], |r| {
                r.get(0)
            })
            .expect("count raw");
        assert_eq!(raw_left, 1);

        let (sys_summary, cam_evals) =
            repositories::query_telemetry_evaluation(&conn, "2026-11-30T00:00:00Z")
                .expect("evaluate combined raw+daily");
        assert_eq!(sys_summary.sample_count, 3);
        assert_eq!(sys_summary.peak_bitrate_kbps, 800);
        assert!((sys_summary.avg_bitrate_kbps - 600.0).abs() < 0.01);
        assert_eq!(cam_evals.len(), 1);
        assert_eq!(cam_evals[0].sample_count, 3);
        assert_eq!(cam_evals[0].peak_bitrate_kbps, 800);
        assert_eq!(cam_evals[0].min_bitrate_kbps, 400);
        assert!((cam_evals[0].uptime_pct - 100.0).abs() < 0.01);

        let nvr_evals = repositories::summarize_nvr_evaluations(&cam_evals);
        assert_eq!(nvr_evals.len(), 1);
        assert_eq!(nvr_evals[0].device_id, dev_id);
        assert_eq!(nvr_evals[0].stream_count, 1);
        assert_eq!(nvr_evals[0].total_samples, 3);
        assert_eq!(nvr_evals[0].peak_sum_bitrate_kbps, 800);
        assert!((nvr_evals[0].uptime_pct - 100.0).abs() < 0.01);
    }

    #[test]
    fn query_plans_use_covering_indexes_for_telemetry() {
        let mut conn = open_in_memory_and_migrate().expect("init in-memory db");
        let dek = DataEncryptionKey::generate();
        let dev_id = Uuid::new_v4();
        upsert_device(
            &mut conn,
            &DeviceUpsert {
                id: dev_id,
                name: "NVR-Plan".to_string(),
                host: "10.0.0.1".to_string(),
                http_scheme: HttpScheme::Http,
                http_port: 80,
                rtsp_port: 554,
                username: "admin".to_string(),
                password: Some(SecretString::from("pass".to_string())),
                enabled: true,
            },
            &dek,
        )
        .expect("insert dev");
        let cam = vec![repositories::CameraTelemetrySampleInput {
            device_id: dev_id,
            camera_id: None,
            channel_id: "1".to_string(),
            quality: "sub".to_string(),
            codec: "H.264".to_string(),
            resolution: "640x480".to_string(),
            hwdec: "d3d11va-copy".to_string(),
            bitrate_kbps: 400,
            fps: 20.0,
            state: "Playing".to_string(),
        }];
        for i in 0..40 {
            let day = if i < 35 { "2026-12-01" } else { "2026-12-08" };
            let ts = format!("{day}T00:{:02}:00Z", i % 60);
            repositories::insert_telemetry_batch(&mut conn, &ts, 30, 1, 400, 0.4, 0.05, &cam)
                .expect("insert sample");
        }
        conn.execute_batch("ANALYZE;").expect("analyze");

        let sys_plan: String = conn
            .query_row(
                "EXPLAIN QUERY PLAN
                 SELECT COUNT(*), COALESCE(SUM(total_bitrate_kbps), 0), COALESCE(SUM(est_mb_per_s * CAST(interval_secs AS REAL)), 0.0)
                 FROM system_traffic_samples
                 WHERE sampled_at >= '2026-12-08T00:00:00Z'",
                [],
                |r| r.get(3),
            )
            .expect("explain sys query");
        assert!(
            sys_plan.contains("COVERING INDEX")
                && sys_plan.contains("idx_sys_traffic_sampled_covering"),
            "expected covering index on system_traffic_samples, got: {sys_plan}"
        );

        let cam_plan: String = conn
            .query_row(
                "EXPLAIN QUERY PLAN
                 SELECT device_id, channel_id, quality, MAX(camera_id), MAX(codec), MAX(resolution), COUNT(*)
                 FROM camera_telemetry_samples
                 WHERE sampled_at >= '2026-12-08T00:00:00Z'
                 GROUP BY device_id, channel_id, quality",
                [],
                |r| r.get(3),
            )
            .expect("explain cam query");
        assert!(
            cam_plan.contains("COVERING INDEX")
                && cam_plan.contains("idx_cam_telemetry_eval_covering"),
            "expected covering index on camera_telemetry_samples, got: {cam_plan}"
        );
    }

    #[test]
    fn multi_reader_pool_allows_concurrent_reads_while_writer_exists() {
        let dir = TempDir::new().expect("temp dir");
        let db_path = dir.path().join("hikview.db");
        let conn = open_and_migrate(&db_path).expect("open and migrate");
        let dek = DataEncryptionKey::generate();
        let db = Arc::new(
            DbWorker::start_with_pool(conn, &db_path, 4, false).expect("start with read pool"),
        );
        assert_eq!(db.read_pool_size(), 4);
        assert!(!db.is_read_only());

        let dev_id = Uuid::new_v4();
        db.upsert_device_blocking(
            DeviceUpsert {
                id: dev_id,
                name: "Shared NVR".to_string(),
                host: "10.0.0.10".to_string(),
                http_scheme: HttpScheme::Http,
                http_port: 80,
                rtsp_port: 554,
                username: "viewer".to_string(),
                password: Some(SecretString::from("pw123".to_string())),
                enabled: true,
            },
            dek,
        )
        .expect("seed device");

        let mut handles = Vec::new();
        for _ in 0..8 {
            let db_clone = Arc::clone(&db);
            handles.push(thread::spawn(move || {
                for _ in 0..20 {
                    let devs = db_clone
                        .read_blocking(repositories::list_devices)
                        .expect("concurrent read");
                    assert_eq!(devs.len(), 1);
                    assert_eq!(devs[0].id, dev_id);
                }
            }));
        }
        for h in handles {
            h.join().expect("reader thread join");
        }
    }

    #[test]
    fn read_only_mode_allows_reads_and_blocks_writes() {
        let dir = TempDir::new().expect("temp dir");
        let db_path = dir.path().join("hikview.db");
        {
            let conn = open_and_migrate(&db_path).expect("init db");
            let dek = DataEncryptionKey::generate();
            let db = DbWorker::start_with_pool(conn, &db_path, 2, false).expect("rw worker");
            db.upsert_device_blocking(
                DeviceUpsert {
                    id: Uuid::new_v4(),
                    name: "NVR-RO".to_string(),
                    host: "10.0.0.20".to_string(),
                    http_scheme: HttpScheme::Http,
                    http_port: 80,
                    rtsp_port: 554,
                    username: "viewer".to_string(),
                    password: None,
                    enabled: true,
                },
                dek,
            )
            .expect("seed device");
        }

        let ro_conn = open_read_only(&db_path).expect("open read-only");
        let ro_db = DbWorker::start_with_pool(ro_conn, &db_path, 4, true).expect("ro worker");
        assert!(ro_db.is_read_only());

        let devs = ro_db
            .read_blocking(repositories::list_devices)
            .expect("read in read-only mode");
        assert_eq!(devs.len(), 1);

        let write_err = ro_db
            .execute_blocking(|c| {
                c.execute("DELETE FROM devices", [])?;
                Ok(())
            })
            .expect_err("write must fail in read-only mode");
        assert!(matches!(write_err, StorageError::ReadOnly));
    }

    #[test]
    fn multi_instance_open_and_migrate_concurrent_startup() {
        let dir = TempDir::new().expect("temp dir");
        let db_path = dir.path().join("hikview.db");

        let mut handles = Vec::new();
        for _ in 0..4 {
            let p = db_path.clone();
            handles.push(thread::spawn(move || {
                let conn = open_and_migrate(&p).expect("concurrent open_and_migrate");
                let devs = repositories::list_devices(&conn).expect("query after migrate");
                assert!(devs.is_empty());
            }));
        }
        for h in handles {
            h.join().expect("startup thread join");
        }
    }
}
