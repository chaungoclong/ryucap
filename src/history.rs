use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use directories::ProjectDirs;
use rusqlite::{params, Connection, OptionalExtension, Row};
use thiserror::Error;

use crate::config::{APP_NAME, APP_ORGANIZATION, APP_QUALIFIER};

#[derive(Debug, Error)]
pub enum HistoryError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("could not determine OS project directory")]
    NoProjectDir,
    #[error("invalid upload status: {0}")]
    InvalidStatus(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadStatus {
    Pending,
    Uploaded,
    Failed,
}

impl UploadStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Uploaded => "uploaded",
            Self::Failed => "failed",
        }
    }
}

impl FromStr for UploadStatus {
    type Err = HistoryError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "pending" => Ok(Self::Pending),
            "uploaded" => Ok(Self::Uploaded),
            "failed" => Ok(Self::Failed),
            other => Err(HistoryError::InvalidStatus(other.to_string())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureRecord {
    pub id: String,
    pub created_at: i64,
    pub profile_id: String,
    pub driver_type: String,
    pub remote_key: String,
    pub url: Option<String>,
    pub local_path: Option<String>,
    pub width: u32,
    pub height: u32,
    pub size_bytes: u64,
    pub format: String,
    pub status: UploadStatus,
    pub error_message: Option<String>,
    pub thumbnail_webp: Option<Vec<u8>>,
}

impl CaptureRecord {
    pub fn new_id() -> String {
        ulid::Ulid::new().to_string()
    }

    pub fn now_ms() -> i64 {
        chrono::Utc::now().timestamp_millis()
    }
}

pub struct HistoryStore {
    conn: Connection,
}

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS captures (
    id             TEXT PRIMARY KEY,
    created_at     INTEGER NOT NULL,
    profile_id     TEXT NOT NULL,
    driver_type    TEXT NOT NULL,
    remote_key     TEXT NOT NULL,
    url            TEXT,
    local_path     TEXT,
    width          INTEGER NOT NULL,
    height         INTEGER NOT NULL,
    size_bytes     INTEGER NOT NULL,
    format         TEXT NOT NULL,
    status         TEXT NOT NULL,
    error_message  TEXT,
    thumbnail_webp BLOB
);
CREATE INDEX IF NOT EXISTS idx_captures_created_at ON captures(created_at DESC);
";

impl HistoryStore {
    pub fn default_path() -> Result<PathBuf, HistoryError> {
        let proj = ProjectDirs::from(APP_QUALIFIER, APP_ORGANIZATION, APP_NAME)
            .ok_or(HistoryError::NoProjectDir)?;
        Ok(proj.data_local_dir().join("history.db"))
    }

    pub fn open_default() -> Result<Self, HistoryError> {
        let path = Self::default_path()?;
        Self::open(&path)
    }

    pub fn open(path: &Path) -> Result<Self, HistoryError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    pub fn open_in_memory() -> Result<Self, HistoryError> {
        let conn = Connection::open_in_memory()?;
        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<(), HistoryError> {
        self.conn.execute_batch(SCHEMA_SQL)?;
        Ok(())
    }

    pub fn insert(&self, record: &CaptureRecord) -> Result<(), HistoryError> {
        self.conn.execute(
            "INSERT INTO captures (
                id, created_at, profile_id, driver_type, remote_key,
                url, local_path, width, height, size_bytes,
                format, status, error_message, thumbnail_webp
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            params![
                record.id,
                record.created_at,
                record.profile_id,
                record.driver_type,
                record.remote_key,
                record.url,
                record.local_path,
                record.width as i64,
                record.height as i64,
                record.size_bytes as i64,
                record.format,
                record.status.as_str(),
                record.error_message,
                record.thumbnail_webp,
            ],
        )?;
        Ok(())
    }

    pub fn update_status(
        &self,
        id: &str,
        status: UploadStatus,
        url: Option<&str>,
        error_message: Option<&str>,
    ) -> Result<bool, HistoryError> {
        let rows = self.conn.execute(
            "UPDATE captures
             SET status = ?1, url = COALESCE(?2, url), error_message = ?3
             WHERE id = ?4",
            params![status.as_str(), url, error_message, id],
        )?;
        Ok(rows > 0)
    }

    pub fn get(&self, id: &str) -> Result<Option<CaptureRecord>, HistoryError> {
        let row = self
            .conn
            .query_row(
                "SELECT id, created_at, profile_id, driver_type, remote_key,
                        url, local_path, width, height, size_bytes,
                        format, status, error_message, thumbnail_webp
                 FROM captures
                 WHERE id = ?1",
                params![id],
                Self::row_to_record,
            )
            .optional()?;
        match row {
            Some(Ok(record)) => Ok(Some(record)),
            Some(Err(err)) => Err(err),
            None => Ok(None),
        }
    }

    pub fn list(&self, limit: usize, offset: usize) -> Result<Vec<CaptureRecord>, HistoryError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, created_at, profile_id, driver_type, remote_key,
                    url, local_path, width, height, size_bytes,
                    format, status, error_message, thumbnail_webp
             FROM captures
             ORDER BY created_at DESC, id DESC
             LIMIT ?1 OFFSET ?2",
        )?;
        let rows = stmt.query_map(params![limit as i64, offset as i64], Self::row_to_record)?;
        let mut results = Vec::new();
        for row in rows {
            results.push(row??);
        }
        Ok(results)
    }

    pub fn delete(&self, id: &str) -> Result<bool, HistoryError> {
        let rows = self
            .conn
            .execute("DELETE FROM captures WHERE id = ?1", params![id])?;
        Ok(rows > 0)
    }

    pub fn count(&self) -> Result<usize, HistoryError> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM captures", [], |row| row.get(0))?;
        Ok(count.max(0) as usize)
    }

    fn row_to_record(row: &Row<'_>) -> rusqlite::Result<Result<CaptureRecord, HistoryError>> {
        let status_str: String = row.get(11)?;
        let status = match UploadStatus::from_str(&status_str) {
            Ok(s) => s,
            Err(e) => return Ok(Err(e)),
        };
        Ok(Ok(CaptureRecord {
            id: row.get(0)?,
            created_at: row.get(1)?,
            profile_id: row.get(2)?,
            driver_type: row.get(3)?,
            remote_key: row.get(4)?,
            url: row.get(5)?,
            local_path: row.get(6)?,
            width: row.get::<_, i64>(7)?.max(0) as u32,
            height: row.get::<_, i64>(8)?.max(0) as u32,
            size_bytes: row.get::<_, i64>(9)?.max(0) as u64,
            format: row.get(10)?,
            status,
            error_message: row.get(12)?,
            thumbnail_webp: row.get(13)?,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_record(id: &str, created_at: i64) -> CaptureRecord {
        CaptureRecord {
            id: id.to_string(),
            created_at,
            profile_id: "default-local".to_string(),
            driver_type: "local".to_string(),
            remote_key: format!("2026/12/{id}.png"),
            url: None,
            local_path: Some(format!("/tmp/{id}.png")),
            width: 1920,
            height: 1080,
            size_bytes: 245_760,
            format: "png".to_string(),
            status: UploadStatus::Pending,
            error_message: None,
            thumbnail_webp: Some(vec![0x52, 0x49, 0x46, 0x46]),
        }
    }

    #[test]
    fn insert_get_and_blob_roundtrip() {
        let store = HistoryStore::open_in_memory().expect("open");
        let rec = sample_record("01JTEST0000000000000000001", 1_700_000_000_000);
        store.insert(&rec).expect("insert");

        let loaded = store.get(&rec.id).expect("get").expect("record exists");
        assert_eq!(loaded, rec);
        assert_eq!(store.get("missing").expect("get missing"), None);
    }

    #[test]
    fn update_status_transitions() {
        let store = HistoryStore::open_in_memory().expect("open");
        let rec = sample_record("01JTEST0000000000000000002", 1_700_000_000_000);
        store.insert(&rec).expect("insert");

        assert!(store
            .update_status(
                &rec.id,
                UploadStatus::Uploaded,
                Some("https://cdn.example.com/2026/12/shot.png"),
                None
            )
            .expect("update uploaded"));
        let uploaded = store.get(&rec.id).expect("get").expect("exists");
        assert_eq!(uploaded.status, UploadStatus::Uploaded);
        assert_eq!(
            uploaded.url.as_deref(),
            Some("https://cdn.example.com/2026/12/shot.png")
        );
        assert_eq!(uploaded.error_message, None);

        assert!(store
            .update_status(&rec.id, UploadStatus::Failed, None, Some("network timeout"))
            .expect("update failed"));
        let failed = store.get(&rec.id).expect("get").expect("exists");
        assert_eq!(failed.status, UploadStatus::Failed);
        assert_eq!(failed.error_message.as_deref(), Some("network timeout"));
        // Existing URL is preserved when None is passed.
        assert_eq!(
            failed.url.as_deref(),
            Some("https://cdn.example.com/2026/12/shot.png")
        );

        assert!(!store
            .update_status("missing", UploadStatus::Failed, None, Some("x"))
            .expect("update missing"));
    }

    #[test]
    fn list_ordering_pagination_and_delete() {
        let store = HistoryStore::open_in_memory().expect("open");
        store.insert(&sample_record("id-1", 100)).expect("insert 1");
        store.insert(&sample_record("id-2", 300)).expect("insert 2");
        store.insert(&sample_record("id-3", 200)).expect("insert 3");
        assert_eq!(store.count().expect("count"), 3);

        let page1 = store.list(2, 0).expect("page1");
        assert_eq!(page1.len(), 2);
        assert_eq!(page1[0].id, "id-2");
        assert_eq!(page1[1].id, "id-3");

        let page2 = store.list(2, 2).expect("page2");
        assert_eq!(page2.len(), 1);
        assert_eq!(page2[0].id, "id-1");

        assert!(store.delete("id-3").expect("delete"));
        assert!(!store.delete("id-3").expect("delete again"));
        assert_eq!(store.count().expect("count after delete"), 2);
    }

    #[test]
    fn new_id_and_timestamp_helpers() {
        let id1 = CaptureRecord::new_id();
        let id2 = CaptureRecord::new_id();
        assert_eq!(id1.len(), 26);
        assert_ne!(id1, id2);
        assert!(CaptureRecord::now_ms() > 0);
    }
}
