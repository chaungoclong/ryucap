use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread;

use arboard::Clipboard;
use image::RgbaImage;
use tokio::sync::mpsc;
use tracing::{error, info, warn};

use crate::config::{DriverConfig, ImageFormat, StorageProfile};
use crate::history::{CaptureRecord, HistoryStore, UploadStatus};
use crate::rasterizer;
use crate::secrets::SecretStore;
use crate::storage::{generate_remote_key, StorageRegistry, UploadRequest};

const THUMBNAIL_MAX_DIM: u32 = 256;

#[derive(Debug, Clone)]
pub struct UploadJob {
    pub record_id: String,
    pub created_at: i64,
    pub image: RgbaImage,
    pub profile: StorageProfile,
    pub format: ImageFormat,
    pub jpeg_quality: u8,
    pub auto_copy_url: bool,
    pub local_backup_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadOutcome {
    Uploaded {
        record_id: String,
        remote_key: String,
        url: Option<String>,
    },
    Failed {
        record_id: String,
        error: String,
    },
}

pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    let mut clipboard = Clipboard::new().map_err(|e| e.to_string())?;
    clipboard
        .set_text(text.to_string())
        .map_err(|e| e.to_string())
}

fn write_local_backup(
    dir: &Path,
    remote_key: &str,
    bytes: &[u8],
) -> Result<PathBuf, std::io::Error> {
    let path = dir.join(remote_key);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&path, bytes)?;
    Ok(path)
}

fn record_pending(history_path: &Path, record: &CaptureRecord) {
    match HistoryStore::open(history_path) {
        Ok(store) => {
            if let Err(err) = store.insert(record) {
                warn!("failed to insert pending history record: {err}");
            }
        }
        Err(err) => warn!("failed to open history store for insert: {err}"),
    }
}

fn record_status(
    history_path: &Path,
    record_id: &str,
    status: UploadStatus,
    url: Option<&str>,
    error_message: Option<&str>,
) {
    match HistoryStore::open(history_path) {
        Ok(store) => {
            if let Err(err) = store.update_status(record_id, status, url, error_message) {
                warn!("failed to update history status for {record_id}: {err}");
            }
        }
        Err(err) => warn!("failed to open history store for update: {err}"),
    }
}

pub async fn process_job(
    job: UploadJob,
    history_path: &Path,
    secrets: Arc<dyn SecretStore>,
) -> UploadOutcome {
    let remote_key = generate_remote_key(&job.record_id, job.format.extension(), job.created_at);
    let (width, height) = job.image.dimensions();

    let encoded = match rasterizer::encode_image(&job.image, job.format, job.jpeg_quality) {
        Ok(bytes) => bytes,
        Err(err) => {
            let msg = err.to_string();
            return UploadOutcome::Failed {
                record_id: job.record_id,
                error: msg,
            };
        }
    };

    let thumbnail_webp = match rasterizer::generate_thumbnail_webp(&job.image, THUMBNAIL_MAX_DIM) {
        Ok(bytes) => Some(bytes),
        Err(err) => {
            warn!("failed to generate WebP thumbnail: {err}");
            None
        }
    };

    let local_backup_path = match job.local_backup_dir.as_deref() {
        Some(dir) => match write_local_backup(dir, &remote_key, &encoded) {
            Ok(path) => Some(path.display().to_string()),
            Err(err) => {
                warn!("failed to write local backup: {err}");
                None
            }
        },
        None => None,
    };

    let pending_record = CaptureRecord {
        id: job.record_id.clone(),
        created_at: job.created_at,
        profile_id: job.profile.id.clone(),
        driver_type: job.profile.driver.driver_type_name().to_string(),
        remote_key: remote_key.clone(),
        url: None,
        local_path: local_backup_path,
        width,
        height,
        size_bytes: encoded.len() as u64,
        format: job.format.extension().to_string(),
        status: UploadStatus::Pending,
        error_message: None,
        thumbnail_webp,
    };
    // HistoryStore is dropped immediately before any `.await`.
    record_pending(history_path, &pending_record);

    let driver = match StorageRegistry::build_driver(&job.profile, secrets.as_ref()) {
        Ok(d) => d,
        Err(err) => {
            let msg = err.to_string();
            record_status(
                history_path,
                &job.record_id,
                UploadStatus::Failed,
                None,
                Some(&msg),
            );
            return UploadOutcome::Failed {
                record_id: job.record_id,
                error: msg,
            };
        }
    };

    let cache_control = match &job.profile.driver {
        DriverConfig::S3 { cache_control, .. } => cache_control.clone(),
        DriverConfig::Local { .. } | DriverConfig::GoogleDrive { .. } => None,
    };

    let upload_req = UploadRequest {
        key: remote_key.clone(),
        bytes: encoded,
        content_type: job.format.mime_type().to_string(),
        cache_control,
    };

    match driver.upload(upload_req).await {
        Ok(res) => {
            record_status(
                history_path,
                &job.record_id,
                UploadStatus::Uploaded,
                res.url.as_deref(),
                None,
            );
            if job.auto_copy_url {
                if let Some(ref url) = res.url {
                    if let Err(err) = copy_text_to_clipboard(url) {
                        warn!("failed to copy uploaded URL to clipboard: {err}");
                    }
                }
            }
            info!(
                id = %job.record_id,
                key = %res.remote_key,
                url = res.url.as_deref().unwrap_or("<none>"),
                "background upload finished"
            );
            UploadOutcome::Uploaded {
                record_id: job.record_id,
                remote_key: res.remote_key,
                url: res.url,
            }
        }
        Err(err) => {
            let msg = err.to_string();
            error!(id = %job.record_id, error = %msg, "background upload failed");
            record_status(
                history_path,
                &job.record_id,
                UploadStatus::Failed,
                None,
                Some(&msg),
            );
            UploadOutcome::Failed {
                record_id: job.record_id,
                error: msg,
            }
        }
    }
}

pub struct UploadQueue {
    tx: mpsc::UnboundedSender<UploadJob>,
}

impl UploadQueue {
    pub fn new(history_path: PathBuf, secrets: Arc<dyn SecretStore>) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel::<UploadJob>();
        thread::Builder::new()
            .name("ryucap-upload-worker".to_string())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_multi_thread()
                    .worker_threads(2)
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        error!("failed to create Tokio upload runtime: {err}");
                        return;
                    }
                };
                runtime.block_on(async move {
                    while let Some(job) = rx.recv().await {
                        let _ = process_job(job, &history_path, Arc::clone(&secrets)).await;
                    }
                });
            })
            .ok();
        Self { tx }
    }

    pub fn enqueue(&self, job: UploadJob) -> Result<(), String> {
        self.tx
            .send(job)
            .map_err(|e| format!("upload queue unavailable: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::InMemorySecretStore;
    use image::Rgba;
    use tempfile::tempdir;

    #[tokio::test]
    async fn process_job_local_writes_files_and_updates_sqlite() {
        let dir = tempdir().expect("tempdir");
        let storage_root = dir.path().join("storage");
        let backup_root = dir.path().join("backup");
        let db_path = dir.path().join("history.db");

        let profile = StorageProfile {
            id: "local-1".to_string(),
            name: "Local".to_string(),
            driver: DriverConfig::Local {
                root_dir: storage_root.clone(),
                public_base_url: Some("https://cdn.local".to_string()),
            },
        };
        let img = RgbaImage::from_pixel(320, 180, Rgba([56, 189, 248, 255]));
        let job = UploadJob {
            record_id: "01JQUEUE000000000000000001".to_string(),
            created_at: 1_798_693_200_000, // 2026-12-31
            image: img,
            profile,
            format: ImageFormat::Png,
            jpeg_quality: 90,
            auto_copy_url: false,
            local_backup_dir: Some(backup_root.clone()),
        };

        let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
        let outcome = process_job(job, &db_path, secrets).await;
        match outcome {
            UploadOutcome::Uploaded {
                record_id,
                remote_key,
                url,
            } => {
                assert_eq!(record_id, "01JQUEUE000000000000000001");
                assert_eq!(remote_key, "2026/12/01JQUEUE000000000000000001.png");
                assert_eq!(
                    url.as_deref(),
                    Some("https://cdn.local/2026/12/01JQUEUE000000000000000001.png")
                );
                assert!(storage_root.join(&remote_key).exists());
                assert!(backup_root.join(&remote_key).exists());
            }
            UploadOutcome::Failed { error, .. } => panic!("unexpected failure: {error}"),
        }

        let store = HistoryStore::open(&db_path).expect("open db");
        let rec = store
            .get("01JQUEUE000000000000000001")
            .expect("query")
            .expect("record exists");
        assert_eq!(rec.status, UploadStatus::Uploaded);
        assert!(rec
            .thumbnail_webp
            .as_deref()
            .is_some_and(|b| b.starts_with(b"RIFF")));
    }

    #[tokio::test]
    async fn process_job_missing_s3_creds_marks_failed() {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("history.db");

        let profile = StorageProfile {
            id: "s3-missing".to_string(),
            name: "S3 Missing".to_string(),
            driver: DriverConfig::S3 {
                bucket: "bucket".to_string(),
                region: "us-east-1".to_string(),
                endpoint: None,
                prefix: None,
                public_base_url: None,
                presign_expiry_secs: 600,
                cache_control: None,
            },
        };
        let job = UploadJob {
            record_id: "01JQUEUE000000000000000002".to_string(),
            created_at: 1_798_693_200_000,
            image: RgbaImage::from_pixel(64, 64, Rgba([20, 20, 20, 255])),
            profile,
            format: ImageFormat::Png,
            jpeg_quality: 90,
            auto_copy_url: false,
            local_backup_dir: None,
        };

        let secrets: Arc<dyn SecretStore> = Arc::new(InMemorySecretStore::new());
        let outcome = process_job(job, &db_path, secrets).await;
        assert!(matches!(outcome, UploadOutcome::Failed { .. }));

        let store = HistoryStore::open(&db_path).expect("open db");
        let rec = store
            .get("01JQUEUE000000000000000002")
            .expect("query")
            .expect("record exists");
        assert_eq!(rec.status, UploadStatus::Failed);
        assert!(rec.error_message.is_some());
    }
}
