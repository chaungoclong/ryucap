use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use opendal::layers::{RetryLayer, TimeoutLayer};
use opendal::{services, Builder, Operator};
use serde::Deserialize;
use thiserror::Error;

use crate::config::{AppConfig, DriverConfig, StorageProfile};
use crate::oauth_gdrive::{self, OAuthError};
use crate::secrets::{SecretError, SecretKey, SecretStore};

pub const OPENDAL_TIMEOUT: Duration = Duration::from_secs(30);
pub const OPENDAL_MAX_RETRIES: usize = 3;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("storage backend error: {0}")]
    OpenDal(String),
    #[error(transparent)]
    Secret(#[from] SecretError),
    #[error(transparent)]
    OAuth(#[from] OAuthError),
    #[error("missing credentials for profile `{0}`")]
    MissingCredentials(String),
    #[error("storage profile `{0}` not found")]
    ProfileNotFound(String),
    #[error("Google Drive API error: {0}")]
    DriveApi(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone)]
pub struct UploadRequest {
    pub key: String,
    pub bytes: Vec<u8>,
    pub content_type: String,
    pub cache_control: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadResult {
    pub remote_key: String,
    pub url: Option<String>,
    pub local_path: Option<String>,
}

/// Formats object keys as `YYYY/MM/{id}.{ext}` in UTC.
pub fn generate_remote_key(id: &str, ext: &str, timestamp_ms: i64) -> String {
    let dt = DateTime::<Utc>::from_timestamp_millis(timestamp_ms).unwrap_or_else(Utc::now);
    let clean_ext = ext.trim_start_matches('.');
    format!("{}/{}/{id}.{clean_ext}", dt.format("%Y"), dt.format("%m"))
}

pub fn apply_standard_layers<B: Builder>(builder: B) -> Result<Operator, StorageError> {
    let op = Operator::new(builder)
        .map_err(|e| StorageError::OpenDal(e.to_string()))?
        .layer(
            TimeoutLayer::new()
                .with_timeout(OPENDAL_TIMEOUT)
                .with_io_timeout(OPENDAL_TIMEOUT),
        )
        .layer(RetryLayer::new().with_max_times(OPENDAL_MAX_RETRIES))
        .finish();
    Ok(op)
}

fn join_url(base: &str, key: &str) -> String {
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        key.trim_start_matches('/')
    )
}

#[async_trait]
pub trait StorageDriver: Send + Sync {
    fn driver_type(&self) -> &'static str;
    async fn upload(&self, req: UploadRequest) -> Result<UploadResult, StorageError>;
    async fn test_connection(&self) -> Result<(), StorageError>;
}

pub struct LocalFsDriver {
    root_dir: PathBuf,
    public_base_url: Option<String>,
    operator: Operator,
}

impl LocalFsDriver {
    pub fn new(root_dir: PathBuf, public_base_url: Option<String>) -> Result<Self, StorageError> {
        std::fs::create_dir_all(&root_dir)?;
        let builder = services::Fs::default().root(&root_dir.to_string_lossy());
        let operator = apply_standard_layers(builder)?;
        Ok(Self {
            root_dir,
            public_base_url,
            operator,
        })
    }
}

#[async_trait]
impl StorageDriver for LocalFsDriver {
    fn driver_type(&self) -> &'static str {
        "local"
    }

    async fn upload(&self, req: UploadRequest) -> Result<UploadResult, StorageError> {
        self.operator
            .write(&req.key, req.bytes)
            .await
            .map_err(|e| StorageError::OpenDal(e.to_string()))?;

        let local_path = self.root_dir.join(&req.key);
        let url = self
            .public_base_url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|base| join_url(base, &req.key))
            .or_else(|| Some(format!("file://{}", local_path.display())));

        Ok(UploadResult {
            remote_key: req.key,
            url,
            local_path: Some(local_path.display().to_string()),
        })
    }

    async fn test_connection(&self) -> Result<(), StorageError> {
        let probe_key = ".ryucap_probe";
        self.operator
            .write(probe_key, "ok")
            .await
            .map_err(|e| StorageError::OpenDal(e.to_string()))?;
        let _ = self.operator.delete(probe_key).await;
        Ok(())
    }
}

pub struct S3DriverConfig {
    pub bucket: String,
    pub region: String,
    pub endpoint: Option<String>,
    pub prefix: Option<String>,
    pub public_base_url: Option<String>,
    pub presign_expiry_secs: u64,
    pub cache_control: Option<String>,
    pub access_key: String,
    pub secret_key: String,
}

pub struct S3Driver {
    public_base_url: Option<String>,
    presign_expiry: Duration,
    default_cache_control: Option<String>,
    operator: Operator,
}

impl S3Driver {
    pub fn new(cfg: S3DriverConfig) -> Result<Self, StorageError> {
        let mut builder = services::S3::default()
            .bucket(&cfg.bucket)
            .region(&cfg.region)
            .access_key_id(&cfg.access_key)
            .secret_access_key(&cfg.secret_key);

        if let Some(ref endpoint) = cfg.endpoint {
            if !endpoint.trim().is_empty() {
                builder = builder.endpoint(endpoint);
            }
        }
        if let Some(ref prefix) = cfg.prefix {
            if !prefix.trim().is_empty() {
                builder = builder.root(prefix);
            }
        }

        let operator = apply_standard_layers(builder)?;
        Ok(Self {
            public_base_url: cfg.public_base_url,
            presign_expiry: Duration::from_secs(cfg.presign_expiry_secs.max(60)),
            default_cache_control: cfg.cache_control,
            operator,
        })
    }
}

#[async_trait]
impl StorageDriver for S3Driver {
    fn driver_type(&self) -> &'static str {
        "s3"
    }

    async fn upload(&self, req: UploadRequest) -> Result<UploadResult, StorageError> {
        let mut writer = self
            .operator
            .write_with(&req.key, req.bytes)
            .content_type(&req.content_type);

        let cc = req
            .cache_control
            .as_deref()
            .or(self.default_cache_control.as_deref());
        if let Some(cache_control) = cc {
            if !cache_control.trim().is_empty() {
                writer = writer.cache_control(cache_control);
            }
        }

        writer
            .await
            .map_err(|e| StorageError::OpenDal(e.to_string()))?;

        let url = if let Some(base) = self
            .public_base_url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            Some(join_url(base, &req.key))
        } else {
            let presigned = self
                .operator
                .presign_read(&req.key, self.presign_expiry)
                .await
                .map_err(|e| StorageError::OpenDal(e.to_string()))?;
            Some(presigned.uri().to_string())
        };

        Ok(UploadResult {
            remote_key: req.key,
            url,
            local_path: None,
        })
    }

    async fn test_connection(&self) -> Result<(), StorageError> {
        self.operator
            .check()
            .await
            .map_err(|e| StorageError::OpenDal(e.to_string()))
    }
}

#[derive(Debug, Deserialize)]
struct DriveFileEntry {
    id: String,
    #[serde(rename = "webViewLink")]
    web_view_link: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DriveFilesListResponse {
    files: Vec<DriveFileEntry>,
}

pub struct GoogleDriveDriver {
    folder_id: Option<String>,
    client_id: String,
    client_secret: Option<String>,
    refresh_token: String,
    make_public: bool,
    http: reqwest::Client,
}

impl GoogleDriveDriver {
    pub fn new(
        folder_id: Option<String>,
        client_id: String,
        client_secret: Option<String>,
        refresh_token: String,
        make_public: bool,
    ) -> Result<Self, StorageError> {
        let http = reqwest::Client::builder()
            .timeout(OPENDAL_TIMEOUT)
            .build()
            .map_err(|e| StorageError::DriveApi(e.to_string()))?;
        Ok(Self {
            folder_id,
            client_id,
            client_secret,
            refresh_token,
            make_public,
            http,
        })
    }

    async fn build_operator(&self) -> Result<(Operator, String), StorageError> {
        let access_token = oauth_gdrive::refresh_access_token(
            &self.client_id,
            self.client_secret.as_deref(),
            &self.refresh_token,
        )
        .await?;

        let mut builder = services::Gdrive::default()
            .access_token(&access_token)
            .refresh_token(&self.refresh_token)
            .client_id(&self.client_id);

        if let Some(ref secret) = self.client_secret {
            if !secret.trim().is_empty() {
                builder = builder.client_secret(secret);
            }
        }
        if let Some(ref folder) = self.folder_id {
            if !folder.trim().is_empty() {
                builder = builder.root(folder);
            }
        }

        let op = apply_standard_layers(builder)?;
        Ok((op, access_token))
    }

    async fn share_file_and_get_link(
        &self,
        access_token: &str,
        key: &str,
    ) -> Result<Option<String>, StorageError> {
        let file_name = key.rsplit('/').next().unwrap_or(key).replace('\'', "\\'");
        let query = format!("name = '{file_name}' and trashed = false");
        let list_resp: DriveFilesListResponse = self
            .http
            .get("https://www.googleapis.com/drive/v3/files")
            .bearer_auth(access_token)
            .query(&[
                ("q", query.as_str()),
                ("fields", "files(id,webViewLink)"),
                ("orderBy", "createdTime desc"),
                ("pageSize", "1"),
            ])
            .send()
            .await
            .map_err(|e| StorageError::DriveApi(e.to_string()))?
            .error_for_status()
            .map_err(|e| StorageError::DriveApi(e.to_string()))?
            .json()
            .await
            .map_err(|e| StorageError::DriveApi(e.to_string()))?;

        let Some(entry) = list_resp.files.into_iter().next() else {
            return Ok(None);
        };

        if self.make_public {
            let perm_url = format!(
                "https://www.googleapis.com/drive/v3/files/{}/permissions",
                entry.id
            );
            self.http
                .post(perm_url)
                .bearer_auth(access_token)
                .json(&serde_json::json!({
                    "role": "reader",
                    "type": "anyone"
                }))
                .send()
                .await
                .map_err(|e| StorageError::DriveApi(e.to_string()))?
                .error_for_status()
                .map_err(|e| StorageError::DriveApi(e.to_string()))?;
        }

        Ok(entry
            .web_view_link
            .or_else(|| Some(format!("https://drive.google.com/file/d/{}/view", entry.id))))
    }
}

#[async_trait]
impl StorageDriver for GoogleDriveDriver {
    fn driver_type(&self) -> &'static str {
        "google_drive"
    }

    async fn upload(&self, req: UploadRequest) -> Result<UploadResult, StorageError> {
        let (op, access_token) = self.build_operator().await?;
        op.write(&req.key, req.bytes)
            .await
            .map_err(|e| StorageError::OpenDal(e.to_string()))?;

        let url = if self.make_public {
            self.share_file_and_get_link(&access_token, &req.key)
                .await?
        } else {
            None
        };

        Ok(UploadResult {
            remote_key: req.key,
            url,
            local_path: None,
        })
    }

    async fn test_connection(&self) -> Result<(), StorageError> {
        let (op, _) = self.build_operator().await?;
        op.check()
            .await
            .map_err(|e| StorageError::OpenDal(e.to_string()))
    }
}

pub struct StorageRegistry;

impl StorageRegistry {
    pub fn build_driver(
        profile: &StorageProfile,
        secrets: &dyn SecretStore,
    ) -> Result<Arc<dyn StorageDriver>, StorageError> {
        match &profile.driver {
            DriverConfig::Local {
                root_dir,
                public_base_url,
            } => Ok(Arc::new(LocalFsDriver::new(
                root_dir.clone(),
                public_base_url.clone(),
            )?)),
            DriverConfig::S3 {
                bucket,
                region,
                endpoint,
                prefix,
                public_base_url,
                presign_expiry_secs,
                cache_control,
            } => {
                let creds = secrets
                    .get_s3_credentials(&profile.id)?
                    .ok_or_else(|| StorageError::MissingCredentials(profile.id.clone()))?;
                Ok(Arc::new(S3Driver::new(S3DriverConfig {
                    bucket: bucket.clone(),
                    region: region.clone(),
                    endpoint: endpoint.clone(),
                    prefix: prefix.clone(),
                    public_base_url: public_base_url.clone(),
                    presign_expiry_secs: *presign_expiry_secs,
                    cache_control: cache_control.clone(),
                    access_key: creds.access_key,
                    secret_key: creds.secret_key,
                })?))
            }
            DriverConfig::GoogleDrive {
                folder_id,
                client_id,
                make_public,
            } => {
                let refresh_token = secrets
                    .get_secret(&SecretKey::GDriveRefreshToken {
                        profile_id: profile.id.clone(),
                    })?
                    .ok_or_else(|| StorageError::MissingCredentials(profile.id.clone()))?;
                let client_secret = secrets.get_secret(&SecretKey::GDriveClientSecret {
                    profile_id: profile.id.clone(),
                })?;
                Ok(Arc::new(GoogleDriveDriver::new(
                    folder_id.clone(),
                    client_id.clone(),
                    client_secret,
                    refresh_token,
                    *make_public,
                )?))
            }
        }
    }

    pub fn build_active_driver(
        config: &AppConfig,
        secrets: &dyn SecretStore,
    ) -> Result<(StorageProfile, Arc<dyn StorageDriver>), StorageError> {
        let profile = config
            .active_profile()
            .cloned()
            .ok_or_else(|| StorageError::ProfileNotFound(config.active_profile_id.clone()))?;
        let driver = Self::build_driver(&profile, secrets)?;
        Ok((profile, driver))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::{InMemorySecretStore, S3Credentials};
    use tempfile::tempdir;

    #[test]
    fn remote_key_uses_utc_year_month_ulid_ext() {
        // 2026-12-31T05:00:00Z = 1798693200000 ms
        let key = generate_remote_key("01JTEST123", "png", 1_798_693_200_000);
        assert_eq!(key, "2026/12/01JTEST123.png");
        let key2 = generate_remote_key("01JTEST456", ".webp", 1_798_693_200_000);
        assert_eq!(key2, "2026/12/01JTEST456.webp");
    }

    #[tokio::test]
    async fn local_fs_driver_upload_and_test_connection() {
        let dir = tempdir().expect("tempdir");
        let driver = LocalFsDriver::new(
            dir.path().to_path_buf(),
            Some("https://files.example.com/shots".to_string()),
        )
        .expect("driver");

        driver.test_connection().await.expect("probe ok");

        let res = driver
            .upload(UploadRequest {
                key: "2026/12/abc.png".to_string(),
                bytes: b"png-data".to_vec(),
                content_type: "image/png".to_string(),
                cache_control: None,
            })
            .await
            .expect("upload ok");

        assert_eq!(res.remote_key, "2026/12/abc.png");
        assert_eq!(
            res.url.as_deref(),
            Some("https://files.example.com/shots/2026/12/abc.png")
        );
        let saved = std::fs::read(dir.path().join("2026/12/abc.png")).expect("read back");
        assert_eq!(saved, b"png-data");
    }

    #[test]
    fn registry_checks_credentials_for_s3_and_gdrive() {
        let secrets = InMemorySecretStore::new();
        let s3_profile = StorageProfile {
            id: "s3-test".to_string(),
            name: "MinIO".to_string(),
            driver: DriverConfig::S3 {
                bucket: "ryucap-dev".to_string(),
                region: "us-east-1".to_string(),
                endpoint: Some("http://localhost:9000".to_string()),
                prefix: None,
                public_base_url: None,
                presign_expiry_secs: 600,
                cache_control: None,
            },
        };

        assert!(matches!(
            StorageRegistry::build_driver(&s3_profile, &secrets),
            Err(StorageError::MissingCredentials(_))
        ));

        secrets
            .set_s3_credentials(
                "s3-test",
                &S3Credentials {
                    access_key: "minioadmin".to_string(),
                    secret_key: "minioadmin".to_string(),
                },
            )
            .expect("set creds");
        let driver = StorageRegistry::build_driver(&s3_profile, &secrets).expect("build s3");
        assert_eq!(driver.driver_type(), "s3");

        let gd_profile = StorageProfile {
            id: "gd-test".to_string(),
            name: "GDrive".to_string(),
            driver: DriverConfig::GoogleDrive {
                folder_id: None,
                client_id: "client-id".to_string(),
                make_public: true,
            },
        };
        assert!(matches!(
            StorageRegistry::build_driver(&gd_profile, &secrets),
            Err(StorageError::MissingCredentials(_))
        ));
    }
}
