//! SQLite storage bootstrap, PRAGMA verification, and versioned migrations.

use std::path::Path;

use rusqlite::Connection;
use thiserror::Error;

pub const MIGRATION_0001: &str = include_str!("../../migrations/0001_initial.sql");

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("database schema version {found} is newer than supported version {supported}")]
    SchemaTooNew { found: i64, supported: i64 },
}

const LATEST_SCHEMA_VERSION: i64 = 1;

/// Opens a local SQLite database, enforces required PRAGMAs, and applies pending migrations.
pub fn open_and_migrate(path: &Path) -> Result<Connection, StorageError> {
    let mut conn = Connection::open(path)?;
    configure_connection(&conn)?;
    apply_migrations(&mut conn)?;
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

fn configure_connection(conn: &Connection) -> Result<(), StorageError> {
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         PRAGMA busy_timeout = 5000;
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = FULL;",
    )?;
    Ok(())
}

fn apply_migrations(conn: &mut Connection) -> Result<(), StorageError> {
    let has_migrations_table: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations')",
        [],
        |row| row.get(0),
    )?;

    let current_version: i64 = if has_migrations_table {
        conn.query_row(
            "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
            [],
            |row| row.get(0),
        )?
    } else {
        0
    };

    if current_version > LATEST_SCHEMA_VERSION {
        return Err(StorageError::SchemaTooNew {
            found: current_version,
            supported: LATEST_SCHEMA_VERSION,
        });
    }

    if current_version < 1 {
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_0001)?;
        tx.execute(
            "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, datetime('now'))",
            [1_i64],
        )?;
        tx.commit()?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::NamedTempFile;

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
        assert_eq!(version, 1);

        // Invalid layout (5) must be rejected by CHECK constraint.
        let bad_layout = conn.execute(
            "INSERT INTO views (id, name, layout, sort_order, created_at, updated_at)
             VALUES ('v1', 'Bad', 5, 0, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
            [],
        );
        assert!(bad_layout.is_err());

        // Orphan camera insert must be rejected by FK constraint.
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
                supported: 1
            }
        ));
    }
}
