use std::collections::HashMap;
use std::sync::RwLock;

use thiserror::Error;

pub const SERVICE_NAME: &str = "ryucap";

#[derive(Debug, Error)]
pub enum SecretError {
    #[error("keyring error: {0}")]
    Keyring(String),
    #[error("secret store lock poisoned")]
    LockPoisoned,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretKey {
    S3AccessKey { profile_id: String },
    S3SecretKey { profile_id: String },
    GDriveRefreshToken { profile_id: String },
    GDriveClientSecret { profile_id: String },
}

impl SecretKey {
    pub fn account_name(&self) -> String {
        match self {
            Self::S3AccessKey { profile_id } => format!("profile:{profile_id}:s3_access_key"),
            Self::S3SecretKey { profile_id } => format!("profile:{profile_id}:s3_secret_key"),
            Self::GDriveRefreshToken { profile_id } => {
                format!("profile:{profile_id}:gdrive_refresh_token")
            }
            Self::GDriveClientSecret { profile_id } => {
                format!("profile:{profile_id}:gdrive_client_secret")
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S3Credentials {
    pub access_key: String,
    pub secret_key: String,
}

pub trait SecretStore: Send + Sync {
    fn set_secret(&self, key: &SecretKey, value: &str) -> Result<(), SecretError>;
    fn get_secret(&self, key: &SecretKey) -> Result<Option<String>, SecretError>;
    fn delete_secret(&self, key: &SecretKey) -> Result<(), SecretError>;

    fn set_s3_credentials(
        &self,
        profile_id: &str,
        creds: &S3Credentials,
    ) -> Result<(), SecretError> {
        self.set_secret(
            &SecretKey::S3AccessKey {
                profile_id: profile_id.to_string(),
            },
            &creds.access_key,
        )?;
        self.set_secret(
            &SecretKey::S3SecretKey {
                profile_id: profile_id.to_string(),
            },
            &creds.secret_key,
        )
    }

    fn get_s3_credentials(&self, profile_id: &str) -> Result<Option<S3Credentials>, SecretError> {
        let access_key = self.get_secret(&SecretKey::S3AccessKey {
            profile_id: profile_id.to_string(),
        })?;
        let secret_key = self.get_secret(&SecretKey::S3SecretKey {
            profile_id: profile_id.to_string(),
        })?;
        match (access_key, secret_key) {
            (Some(access_key), Some(secret_key)) => Ok(Some(S3Credentials {
                access_key,
                secret_key,
            })),
            _ => Ok(None),
        }
    }

    fn delete_profile_secrets(&self, profile_id: &str) -> Result<(), SecretError> {
        let pid = profile_id.to_string();
        self.delete_secret(&SecretKey::S3AccessKey {
            profile_id: pid.clone(),
        })?;
        self.delete_secret(&SecretKey::S3SecretKey {
            profile_id: pid.clone(),
        })?;
        self.delete_secret(&SecretKey::GDriveRefreshToken {
            profile_id: pid.clone(),
        })?;
        self.delete_secret(&SecretKey::GDriveClientSecret { profile_id: pid })
    }
}

/// OS keychain-backed secret store (`keyring`).
#[derive(Debug, Default)]
pub struct KeyringSecretStore;

impl KeyringSecretStore {
    pub fn new() -> Self {
        Self
    }

    fn entry(key: &SecretKey) -> Result<keyring::Entry, SecretError> {
        keyring::Entry::new(SERVICE_NAME, &key.account_name())
            .map_err(|e| SecretError::Keyring(e.to_string()))
    }
}

impl SecretStore for KeyringSecretStore {
    fn set_secret(&self, key: &SecretKey, value: &str) -> Result<(), SecretError> {
        let entry = Self::entry(key)?;
        entry
            .set_password(value)
            .map_err(|e| SecretError::Keyring(e.to_string()))
    }

    fn get_secret(&self, key: &SecretKey) -> Result<Option<String>, SecretError> {
        let entry = Self::entry(key)?;
        match entry.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(SecretError::Keyring(err.to_string())),
        }
    }

    fn delete_secret(&self, key: &SecretKey) -> Result<(), SecretError> {
        let entry = Self::entry(key)?;
        match entry.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => Err(SecretError::Keyring(err.to_string())),
        }
    }
}

/// Deterministic in-memory secret store for tests.
#[derive(Debug, Default)]
pub struct InMemorySecretStore {
    inner: RwLock<HashMap<String, String>>,
}

impl InMemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }
}

impl SecretStore for InMemorySecretStore {
    fn set_secret(&self, key: &SecretKey, value: &str) -> Result<(), SecretError> {
        let mut guard = self.inner.write().map_err(|_| SecretError::LockPoisoned)?;
        guard.insert(key.account_name(), value.to_string());
        Ok(())
    }

    fn get_secret(&self, key: &SecretKey) -> Result<Option<String>, SecretError> {
        let guard = self.inner.read().map_err(|_| SecretError::LockPoisoned)?;
        Ok(guard.get(&key.account_name()).cloned())
    }

    fn delete_secret(&self, key: &SecretKey) -> Result<(), SecretError> {
        let mut guard = self.inner.write().map_err(|_| SecretError::LockPoisoned)?;
        guard.remove(&key.account_name());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_name_formatting() {
        assert_eq!(
            SecretKey::S3AccessKey {
                profile_id: "minio".to_string()
            }
            .account_name(),
            "profile:minio:s3_access_key"
        );
        assert_eq!(
            SecretKey::S3SecretKey {
                profile_id: "minio".to_string()
            }
            .account_name(),
            "profile:minio:s3_secret_key"
        );
        assert_eq!(
            SecretKey::GDriveRefreshToken {
                profile_id: "gd".to_string()
            }
            .account_name(),
            "profile:gd:gdrive_refresh_token"
        );
        assert_eq!(
            SecretKey::GDriveClientSecret {
                profile_id: "gd".to_string()
            }
            .account_name(),
            "profile:gd:gdrive_client_secret"
        );
    }

    #[test]
    fn in_memory_crud_and_overwrite() {
        let store = InMemorySecretStore::new();
        let key = SecretKey::GDriveRefreshToken {
            profile_id: "work".to_string(),
        };

        assert_eq!(store.get_secret(&key).expect("get"), None);
        store.set_secret(&key, "token-v1").expect("set");
        assert_eq!(
            store.get_secret(&key).expect("get").as_deref(),
            Some("token-v1")
        );
        store.set_secret(&key, "token-v2").expect("overwrite");
        assert_eq!(
            store.get_secret(&key).expect("get").as_deref(),
            Some("token-v2")
        );
        store.delete_secret(&key).expect("delete");
        assert_eq!(store.get_secret(&key).expect("get after delete"), None);
        // Deleting missing entry is a no-op.
        store.delete_secret(&key).expect("delete missing");
    }

    #[test]
    fn s3_helpers_and_delete_profile_secrets() {
        let store = InMemorySecretStore::new();
        let creds = S3Credentials {
            access_key: "ak-123".to_string(),
            secret_key: "sk-456".to_string(),
        };

        store.set_s3_credentials("p1", &creds).expect("set s3");
        store
            .set_secret(
                &SecretKey::GDriveRefreshToken {
                    profile_id: "p1".to_string(),
                },
                "rt-789",
            )
            .expect("set rt");
        store
            .set_s3_credentials("p2", &creds)
            .expect("set p2 creds");

        assert_eq!(
            store.get_s3_credentials("p1").expect("get s3"),
            Some(creds.clone())
        );
        assert_eq!(store.get_s3_credentials("missing").expect("get"), None);

        store.delete_profile_secrets("p1").expect("delete p1");
        assert_eq!(store.get_s3_credentials("p1").expect("get p1"), None);
        assert_eq!(
            store
                .get_secret(&SecretKey::GDriveRefreshToken {
                    profile_id: "p1".to_string()
                })
                .expect("get rt"),
            None
        );
        // Unrelated profile remains intact.
        assert_eq!(store.get_s3_credentials("p2").expect("get p2"), Some(creds));
    }
}
