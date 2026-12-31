use std::fs;
use std::path::{Path, PathBuf};

use directories::{ProjectDirs, UserDirs};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const APP_QUALIFIER: &str = "com";
pub const APP_ORGANIZATION: &str = "ryucap";
pub const APP_NAME: &str = "RyuCap";
pub const DEFAULT_LOCAL_PROFILE_ID: &str = "default-local";
pub const DEFAULT_PRESIGN_EXPIRY_SECS: u64 = 3600;
pub const DEFAULT_JPEG_QUALITY: u8 = 90;

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("failed to serialize config: {0}")]
    Serialize(#[from] toml::ser::Error),
    #[error("failed to deserialize config: {0}")]
    Deserialize(#[from] toml::de::Error),
    #[error("could not determine OS project directory")]
    NoProjectDir,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Dark,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    #[default]
    Png,
    Jpeg,
    Webp,
}

impl ImageFormat {
    pub fn extension(&self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Webp => "webp",
        }
    }

    pub fn mime_type(&self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    pub theme: ThemeMode,
    pub auto_copy_image: bool,
    pub auto_copy_url: bool,
    pub keep_local_backup: bool,
    pub local_backup_dir: Option<PathBuf>,
    pub default_format: ImageFormat,
    pub jpeg_quality: u8,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            auto_copy_image: true,
            auto_copy_url: true,
            keep_local_backup: true,
            local_backup_dir: None,
            default_format: ImageFormat::Png,
            jpeg_quality: DEFAULT_JPEG_QUALITY,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeyConfig {
    pub capture_region: String,
    pub capture_fullscreen: String,
}

impl Default for HotkeyConfig {
    fn default() -> Self {
        Self {
            capture_region: "Ctrl+Shift+4".to_string(),
            capture_fullscreen: "Ctrl+Shift+3".to_string(),
        }
    }
}

/// Non-secret storage driver configuration.
///
/// Security invariant: credentials (`access_key`, `secret_key`, `refresh_token`,
/// `client_secret`) MUST be stored via OS keychain (`crate::secrets`) and never
/// embedded in this enum or serialized into `settings.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DriverConfig {
    Local {
        root_dir: PathBuf,
        #[serde(default)]
        public_base_url: Option<String>,
    },
    S3 {
        bucket: String,
        region: String,
        #[serde(default)]
        endpoint: Option<String>,
        #[serde(default)]
        prefix: Option<String>,
        #[serde(default)]
        public_base_url: Option<String>,
        #[serde(default = "default_presign_expiry")]
        presign_expiry_secs: u64,
        #[serde(default)]
        cache_control: Option<String>,
    },
    GoogleDrive {
        #[serde(default)]
        folder_id: Option<String>,
        client_id: String,
        #[serde(default = "default_true")]
        make_public: bool,
    },
}

fn default_presign_expiry() -> u64 {
    DEFAULT_PRESIGN_EXPIRY_SECS
}

fn default_true() -> bool {
    true
}

impl DriverConfig {
    pub fn driver_type_name(&self) -> &'static str {
        match self {
            Self::Local { .. } => "local",
            Self::S3 { .. } => "s3",
            Self::GoogleDrive { .. } => "google_drive",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageProfile {
    pub id: String,
    pub name: String,
    pub driver: DriverConfig,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub general: GeneralConfig,
    pub hotkeys: HotkeyConfig,
    pub active_profile_id: String,
    pub profiles: Vec<StorageProfile>,
}

impl Default for AppConfig {
    fn default() -> Self {
        let default_dir = UserDirs::new()
            .and_then(|dirs| dirs.picture_dir().map(|p| p.join(APP_NAME)))
            .unwrap_or_else(|| PathBuf::from("./captures"));

        Self {
            general: GeneralConfig::default(),
            hotkeys: HotkeyConfig::default(),
            active_profile_id: DEFAULT_LOCAL_PROFILE_ID.to_string(),
            profiles: vec![StorageProfile {
                id: DEFAULT_LOCAL_PROFILE_ID.to_string(),
                name: "Local Captures".to_string(),
                driver: DriverConfig::Local {
                    root_dir: default_dir,
                    public_base_url: None,
                },
            }],
        }
    }
}

impl AppConfig {
    pub fn default_path() -> Result<PathBuf, ConfigError> {
        let proj = ProjectDirs::from(APP_QUALIFIER, APP_ORGANIZATION, APP_NAME)
            .ok_or(ConfigError::NoProjectDir)?;
        Ok(proj.config_dir().join("settings.toml"))
    }

    pub fn load_default() -> Result<Self, ConfigError> {
        let path = Self::default_path()?;
        Self::load_from(&path)
    }

    pub fn load_from(path: &Path) -> Result<Self, ConfigError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let content = fs::read_to_string(path)?;
        let cfg = toml::from_str(&content)?;
        Ok(cfg)
    }

    pub fn save_to(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let serialized = toml::to_string_pretty(self)?;
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("settings.toml");
        let tmp_path = path.with_file_name(format!("{file_name}.tmp"));
        fs::write(&tmp_path, serialized)?;
        fs::rename(&tmp_path, path)?;
        Ok(())
    }

    pub fn active_profile(&self) -> Option<&StorageProfile> {
        self.profiles
            .iter()
            .find(|p| p.id == self.active_profile_id)
    }

    pub fn upsert_profile(&mut self, profile: StorageProfile) {
        if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == profile.id) {
            *existing = profile;
        } else {
            self.profiles.push(profile);
        }
    }

    pub fn remove_profile(&mut self, id: &str) -> bool {
        let before = self.profiles.len();
        self.profiles.retain(|p| p.id != id);
        let removed = self.profiles.len() < before;
        if removed && self.active_profile_id == id {
            self.active_profile_id = self
                .profiles
                .first()
                .map(|p| p.id.clone())
                .unwrap_or_default();
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn missing_file_returns_default() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("nonexistent.toml");
        let cfg = AppConfig::load_from(&path).expect("load default");
        assert_eq!(cfg, AppConfig::default());
        assert_eq!(cfg.active_profile_id, DEFAULT_LOCAL_PROFILE_ID);
        assert!(cfg.active_profile().is_some());
    }

    #[test]
    fn roundtrip_save_and_load_without_secrets() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("nested").join("settings.toml");

        let mut cfg = AppConfig::default();
        cfg.general.theme = ThemeMode::Dark;
        cfg.general.default_format = ImageFormat::Webp;
        cfg.upsert_profile(StorageProfile {
            id: "s3-minio".to_string(),
            name: "Local MinIO".to_string(),
            driver: DriverConfig::S3 {
                bucket: "ryucap-dev".to_string(),
                region: "us-east-1".to_string(),
                endpoint: Some("http://localhost:9000".to_string()),
                prefix: Some("shots".to_string()),
                public_base_url: None,
                presign_expiry_secs: 600,
                cache_control: Some("public, max-age=31536000".to_string()),
            },
        });
        cfg.upsert_profile(StorageProfile {
            id: "gdrive-main".to_string(),
            name: "Google Drive".to_string(),
            driver: DriverConfig::GoogleDrive {
                folder_id: Some("folder-123".to_string()),
                client_id: "client-id.apps.googleusercontent.com".to_string(),
                make_public: true,
            },
        });
        cfg.active_profile_id = "s3-minio".to_string();

        cfg.save_to(&path).expect("save config");
        let raw = fs::read_to_string(&path).expect("read raw toml");
        for forbidden in ["access_key", "secret_key", "refresh_token", "client_secret"] {
            assert!(
                !raw.contains(forbidden),
                "settings.toml must not contain secret field `{forbidden}`"
            );
        }

        let loaded = AppConfig::load_from(&path).expect("reload config");
        assert_eq!(loaded, cfg);
    }

    #[test]
    fn upsert_and_remove_profile_updates_active() {
        let mut cfg = AppConfig::default();
        let second = StorageProfile {
            id: "p2".to_string(),
            name: "Second".to_string(),
            driver: DriverConfig::Local {
                root_dir: PathBuf::from("/tmp/p2"),
                public_base_url: Some("https://cdn.example.com".to_string()),
            },
        };
        cfg.upsert_profile(second.clone());
        assert_eq!(cfg.profiles.len(), 2);

        let mut updated = second;
        updated.name = "Second Updated".to_string();
        cfg.upsert_profile(updated);
        assert_eq!(cfg.profiles.len(), 2);
        assert_eq!(cfg.profiles[1].name, "Second Updated");

        cfg.active_profile_id = "p2".to_string();
        assert!(cfg.remove_profile("p2"));
        assert!(!cfg.remove_profile("p2"));
        assert_eq!(cfg.profiles.len(), 1);
        assert_eq!(cfg.active_profile_id, DEFAULT_LOCAL_PROFILE_ID);
    }

    #[test]
    fn image_format_metadata() {
        assert_eq!(ImageFormat::Png.extension(), "png");
        assert_eq!(ImageFormat::Png.mime_type(), "image/png");
        assert_eq!(ImageFormat::Jpeg.extension(), "jpg");
        assert_eq!(ImageFormat::Jpeg.mime_type(), "image/jpeg");
        assert_eq!(ImageFormat::Webp.extension(), "webp");
        assert_eq!(ImageFormat::Webp.mime_type(), "image/webp");
    }
}
