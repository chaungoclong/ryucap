use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use eframe::egui::{self, Color32, CornerRadius, Stroke, Vec2};
use thiserror::Error;

use crate::config::{
    AppConfig, ConfigError, DriverConfig, ImageFormat, StorageProfile, ThemeMode,
    DEFAULT_PRESIGN_EXPIRY_SECS,
};
use crate::history::CaptureRecord;
use crate::hotkey::parse_hotkey;
use crate::oauth_gdrive;
use crate::secrets::{S3Credentials, SecretError, SecretKey, SecretStore};
use crate::storage::StorageRegistry;
use crate::theme::{apply_theme, ResolvedTheme, ThemePalette};

#[derive(Debug, Error)]
pub enum SettingsUiError {
    #[error("settings window error: {0}")]
    Window(String),
    #[error(transparent)]
    Config(#[from] ConfigError),
    #[error(transparent)]
    Secret(#[from] SecretError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProfileKind {
    Local,
    S3,
    GoogleDrive,
}

impl ProfileKind {
    fn tag(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::S3 => "s3",
            Self::GoogleDrive => "gdrive",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileDraft {
    pub id: String,
    pub name: String,
    pub kind: ProfileKind,
    // Local
    pub root_dir: String,
    pub local_public_base_url: String,
    // S3 / R2 / MinIO
    pub bucket: String,
    pub region: String,
    pub endpoint: String,
    pub prefix: String,
    pub s3_public_base_url: String,
    pub presign_expiry_secs: u64,
    pub cache_control: String,
    pub s3_access_key: String,
    pub s3_secret_key: String,
    // Google Drive
    pub gdrive_client_id: String,
    pub gdrive_client_secret: String,
    pub gdrive_folder_id: String,
    pub gdrive_make_public: bool,
    pub gdrive_connected: bool,
}

fn opt_trimmed(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

impl ProfileDraft {
    pub fn new_blank(kind: ProfileKind) -> Self {
        let name = match kind {
            ProfileKind::Local => "New Local Profile",
            ProfileKind::S3 => "New S3 / MinIO Profile",
            ProfileKind::GoogleDrive => "New Google Drive Profile",
        };
        Self {
            id: CaptureRecord::new_id(),
            name: name.to_string(),
            kind,
            root_dir: "./captures".to_string(),
            local_public_base_url: String::new(),
            bucket: String::new(),
            region: "us-east-1".to_string(),
            endpoint: String::new(),
            prefix: String::new(),
            s3_public_base_url: String::new(),
            presign_expiry_secs: DEFAULT_PRESIGN_EXPIRY_SECS,
            cache_control: "public, max-age=31536000".to_string(),
            s3_access_key: String::new(),
            s3_secret_key: String::new(),
            gdrive_client_id: String::new(),
            gdrive_client_secret: String::new(),
            gdrive_folder_id: String::new(),
            gdrive_make_public: true,
            gdrive_connected: false,
        }
    }

    pub fn from_profile(profile: &StorageProfile, secrets: &dyn SecretStore) -> Self {
        let mut draft = Self::new_blank(ProfileKind::Local);
        draft.id = profile.id.clone();
        draft.name = profile.name.clone();

        match &profile.driver {
            DriverConfig::Local {
                root_dir,
                public_base_url,
            } => {
                draft.kind = ProfileKind::Local;
                draft.root_dir = root_dir.display().to_string();
                draft.local_public_base_url = public_base_url.clone().unwrap_or_default();
            }
            DriverConfig::S3 {
                bucket,
                region,
                endpoint,
                prefix,
                public_base_url,
                presign_expiry_secs,
                cache_control,
            } => {
                draft.kind = ProfileKind::S3;
                draft.bucket = bucket.clone();
                draft.region = region.clone();
                draft.endpoint = endpoint.clone().unwrap_or_default();
                draft.prefix = prefix.clone().unwrap_or_default();
                draft.s3_public_base_url = public_base_url.clone().unwrap_or_default();
                draft.presign_expiry_secs = *presign_expiry_secs;
                draft.cache_control = cache_control.clone().unwrap_or_default();
                if let Ok(Some(creds)) = secrets.get_s3_credentials(&profile.id) {
                    draft.s3_access_key = creds.access_key;
                    draft.s3_secret_key = creds.secret_key;
                }
            }
            DriverConfig::GoogleDrive {
                folder_id,
                client_id,
                make_public,
            } => {
                draft.kind = ProfileKind::GoogleDrive;
                draft.gdrive_folder_id = folder_id.clone().unwrap_or_default();
                draft.gdrive_client_id = client_id.clone();
                draft.gdrive_make_public = *make_public;
                draft.gdrive_client_secret = secrets
                    .get_secret(&SecretKey::GDriveClientSecret {
                        profile_id: profile.id.clone(),
                    })
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                draft.gdrive_connected = secrets
                    .get_secret(&SecretKey::GDriveRefreshToken {
                        profile_id: profile.id.clone(),
                    })
                    .ok()
                    .flatten()
                    .is_some();
            }
        }
        draft
    }

    /// Converts non-secret configuration fields into a `StorageProfile` safe for `settings.toml`.
    pub fn to_profile(&self) -> StorageProfile {
        let driver = match self.kind {
            ProfileKind::Local => DriverConfig::Local {
                root_dir: PathBuf::from(self.root_dir.trim()),
                public_base_url: opt_trimmed(&self.local_public_base_url),
            },
            ProfileKind::S3 => DriverConfig::S3 {
                bucket: self.bucket.trim().to_string(),
                region: self.region.trim().to_string(),
                endpoint: opt_trimmed(&self.endpoint),
                prefix: opt_trimmed(&self.prefix),
                public_base_url: opt_trimmed(&self.s3_public_base_url),
                presign_expiry_secs: self.presign_expiry_secs.max(60),
                cache_control: opt_trimmed(&self.cache_control),
            },
            ProfileKind::GoogleDrive => DriverConfig::GoogleDrive {
                folder_id: opt_trimmed(&self.gdrive_folder_id),
                client_id: self.gdrive_client_id.trim().to_string(),
                make_public: self.gdrive_make_public,
            },
        };
        StorageProfile {
            id: self.id.clone(),
            name: self.name.trim().to_string(),
            driver,
        }
    }

    /// Saves secret fields exclusively into the `SecretStore` (OS Keychain).
    pub fn save_secrets(&self, secrets: &dyn SecretStore) -> Result<(), SecretError> {
        match self.kind {
            ProfileKind::Local => Ok(()),
            ProfileKind::S3 => {
                if !self.s3_access_key.trim().is_empty() && !self.s3_secret_key.trim().is_empty() {
                    secrets.set_s3_credentials(
                        &self.id,
                        &S3Credentials {
                            access_key: self.s3_access_key.trim().to_string(),
                            secret_key: self.s3_secret_key.trim().to_string(),
                        },
                    )?;
                }
                Ok(())
            }
            ProfileKind::GoogleDrive => {
                if !self.gdrive_client_secret.trim().is_empty() {
                    secrets.set_secret(
                        &SecretKey::GDriveClientSecret {
                            profile_id: self.id.clone(),
                        },
                        self.gdrive_client_secret.trim(),
                    )?;
                }
                Ok(())
            }
        }
    }
}

pub fn validate_profile_draft(draft: &ProfileDraft) -> Result<(), String> {
    if draft.name.trim().is_empty() {
        return Err("Profile name is required".to_string());
    }
    match draft.kind {
        ProfileKind::Local => {
            if draft.root_dir.trim().is_empty() {
                return Err("Root directory is required".to_string());
            }
        }
        ProfileKind::S3 => {
            if draft.bucket.trim().is_empty() {
                return Err("S3 bucket is required".to_string());
            }
            if draft.region.trim().is_empty() {
                return Err("S3 region is required".to_string());
            }
        }
        ProfileKind::GoogleDrive => {
            if draft.gdrive_client_id.trim().is_empty() {
                return Err("Google OAuth Client ID is required".to_string());
            }
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SettingsTab {
    General,
    Profiles,
}

enum AsyncTaskResult {
    TestConnection {
        profile_name: String,
        result: Result<(), String>,
    },
    GDriveConnected {
        profile_id: String,
        result: Result<(), String>,
    },
}

struct SettingsApp {
    config: AppConfig,
    config_path: PathBuf,
    secrets: Arc<dyn SecretStore>,
    tab: SettingsTab,
    drafts: Vec<ProfileDraft>,
    selected_idx: usize,
    backup_dir_input: String,
    status: Option<(bool, String)>,
    task_rx: Option<Receiver<AsyncTaskResult>>,
    busy_label: Option<String>,
    saved_output: Arc<Mutex<AppConfig>>,
}

impl SettingsApp {
    fn new(
        config: AppConfig,
        config_path: PathBuf,
        secrets: Arc<dyn SecretStore>,
        saved_output: Arc<Mutex<AppConfig>>,
    ) -> Self {
        let drafts: Vec<ProfileDraft> = config
            .profiles
            .iter()
            .map(|p| ProfileDraft::from_profile(p, secrets.as_ref()))
            .collect();
        let selected_idx = config
            .profiles
            .iter()
            .position(|p| p.id == config.active_profile_id)
            .unwrap_or(0);
        let backup_dir_input = config
            .general
            .local_backup_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_default();

        Self {
            config,
            config_path,
            secrets,
            tab: SettingsTab::General,
            drafts,
            selected_idx,
            backup_dir_input,
            status: None,
            task_rx: None,
            busy_label: None,
            saved_output,
        }
    }

    fn poll_async_task(&mut self) {
        let Some(ref rx) = self.task_rx else {
            return;
        };
        if let Ok(msg) = rx.try_recv() {
            self.task_rx = None;
            self.busy_label = None;
            match msg {
                AsyncTaskResult::TestConnection {
                    profile_name,
                    result,
                } => match result {
                    Ok(()) => {
                        self.status = Some((true, format!("Connection OK: {profile_name}")));
                    }
                    Err(err) => {
                        self.status = Some((false, format!("Connection failed: {err}")));
                    }
                },
                AsyncTaskResult::GDriveConnected { profile_id, result } => match result {
                    Ok(()) => {
                        if let Some(d) = self.drafts.iter_mut().find(|d| d.id == profile_id) {
                            d.gdrive_connected = true;
                        }
                        self.status =
                            Some((true, "Google Drive connected successfully".to_string()));
                    }
                    Err(err) => {
                        self.status = Some((false, format!("Google Drive OAuth failed: {err}")));
                    }
                },
            }
        }
    }

    fn start_test_connection(&mut self) {
        let Some(draft) = self.drafts.get(self.selected_idx).cloned() else {
            return;
        };
        if let Err(err) = validate_profile_draft(&draft) {
            self.status = Some((false, err));
            return;
        }
        if let Err(err) = draft.save_secrets(self.secrets.as_ref()) {
            self.status = Some((false, format!("Failed to save secrets: {err}")));
            return;
        }

        let profile = draft.to_profile();
        let profile_name = profile.name.clone();
        let secrets = Arc::clone(&self.secrets);
        let (tx, rx) = mpsc::channel();
        self.task_rx = Some(rx);
        self.busy_label = Some(format!("Testing {profile_name}..."));

        thread::spawn(move || {
            let result = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt.block_on(async move {
                    let driver = StorageRegistry::build_driver(&profile, secrets.as_ref())
                        .map_err(|e| e.to_string())?;
                    driver.test_connection().await.map_err(|e| e.to_string())
                }),
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(AsyncTaskResult::TestConnection {
                profile_name,
                result,
            });
        });
    }

    fn start_gdrive_oauth(&mut self) {
        let Some(draft) = self.drafts.get(self.selected_idx).cloned() else {
            return;
        };
        if draft.gdrive_client_id.trim().is_empty() {
            self.status = Some((false, "Enter Google OAuth Client ID first".to_string()));
            return;
        }
        let profile_id = draft.id.clone();
        let client_id = draft.gdrive_client_id.trim().to_string();
        let client_secret = opt_trimmed(&draft.gdrive_client_secret);
        let secrets = Arc::clone(&self.secrets);
        let (tx, rx) = mpsc::channel();
        self.task_rx = Some(rx);
        self.busy_label = Some("Waiting for Google OAuth in browser...".to_string());

        thread::spawn(move || {
            let result = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt.block_on(async move {
                    let tokens = oauth_gdrive::authorize_google_drive(
                        &client_id,
                        client_secret.as_deref(),
                        Duration::from_secs(180),
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                    if let Some(rt_val) = tokens.refresh_token {
                        secrets
                            .set_secret(
                                &SecretKey::GDriveRefreshToken {
                                    profile_id: profile_id.clone(),
                                },
                                &rt_val,
                            )
                            .map_err(|e| e.to_string())?;
                    }
                    if let Some(secret) = client_secret {
                        let _ = secrets.set_secret(
                            &SecretKey::GDriveClientSecret {
                                profile_id: profile_id.clone(),
                            },
                            &secret,
                        );
                    }
                    Ok(())
                }),
                Err(e) => Err(e.to_string()),
            };
            let _ = tx.send(AsyncTaskResult::GDriveConnected {
                profile_id: draft.id,
                result,
            });
        });
    }

    fn save_all(&mut self) {
        if let Err(err) = parse_hotkey(&self.config.hotkeys.capture_region) {
            self.status = Some((false, format!("Region hotkey invalid: {err}")));
            return;
        }
        if let Err(err) = parse_hotkey(&self.config.hotkeys.capture_fullscreen) {
            self.status = Some((false, format!("Fullscreen hotkey invalid: {err}")));
            return;
        }

        for draft in &self.drafts {
            if let Err(err) = validate_profile_draft(draft) {
                self.status = Some((false, format!("Profile `{}`: {err}", draft.name)));
                return;
            }
        }

        self.config.general.local_backup_dir =
            opt_trimmed(&self.backup_dir_input).map(PathBuf::from);
        let mut profiles = Vec::with_capacity(self.drafts.len());
        for draft in &self.drafts {
            if let Err(err) = draft.save_secrets(self.secrets.as_ref()) {
                self.status = Some((false, format!("Keychain error for `{}`: {err}", draft.name)));
                return;
            }
            profiles.push(draft.to_profile());
        }
        self.config.profiles = profiles;
        if !self
            .config
            .profiles
            .iter()
            .any(|p| p.id == self.config.active_profile_id)
        {
            self.config.active_profile_id = self
                .config
                .profiles
                .first()
                .map(|p| p.id.clone())
                .unwrap_or_default();
        }

        if let Err(err) = self.config.save_to(&self.config_path) {
            self.status = Some((false, format!("Failed to save settings: {err}")));
            return;
        }
        if let Ok(mut guard) = self.saved_output.lock() {
            *guard = self.config.clone();
        }
        self.status = Some((true, "Settings saved".to_string()));
    }

    fn render_general_tab(&mut self, ui: &mut egui::Ui, palette: &ThemePalette) {
        egui::Grid::new("general_grid")
            .num_columns(2)
            .spacing([16.0, 10.0])
            .show(ui, |ui| {
                ui.label("Theme");
                egui::ComboBox::from_id_salt("theme_mode")
                    .selected_text(format!("{:?}", self.config.general.theme))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.config.general.theme,
                            ThemeMode::System,
                            "System",
                        );
                        ui.selectable_value(
                            &mut self.config.general.theme,
                            ThemeMode::Dark,
                            "Dark",
                        );
                        ui.selectable_value(
                            &mut self.config.general.theme,
                            ThemeMode::Light,
                            "Light",
                        );
                    });
                ui.end_row();

                ui.label("Default format");
                egui::ComboBox::from_id_salt("img_format")
                    .selected_text(
                        self.config
                            .general
                            .default_format
                            .extension()
                            .to_uppercase(),
                    )
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut self.config.general.default_format,
                            ImageFormat::Png,
                            "PNG",
                        );
                        ui.selectable_value(
                            &mut self.config.general.default_format,
                            ImageFormat::Jpeg,
                            "JPEG",
                        );
                        ui.selectable_value(
                            &mut self.config.general.default_format,
                            ImageFormat::Webp,
                            "WebP",
                        );
                    });
                ui.end_row();

                ui.label("JPEG quality");
                ui.add(egui::Slider::new(
                    &mut self.config.general.jpeg_quality,
                    1..=100,
                ));
                ui.end_row();

                ui.label("Local backup dir");
                ui.add(
                    egui::TextEdit::singleline(&mut self.backup_dir_input)
                        .hint_text("Optional backup folder")
                        .desired_width(280.0),
                );
                ui.end_row();
            });

        ui.add_space(10.0);
        ui.checkbox(
            &mut self.config.general.auto_copy_image,
            "Auto-copy image to clipboard on Save",
        );
        ui.checkbox(
            &mut self.config.general.auto_copy_url,
            "Auto-copy uploaded URL to clipboard",
        );
        ui.checkbox(
            &mut self.config.general.keep_local_backup,
            "Keep local backup copy when uploading",
        );

        ui.add_space(14.0);
        ui.separator();
        ui.add_space(6.0);
        ui.strong("Global Hotkeys");
        egui::Grid::new("hotkey_grid")
            .num_columns(3)
            .spacing([12.0, 8.0])
            .show(ui, |ui| {
                ui.label("Capture Region");
                ui.text_edit_singleline(&mut self.config.hotkeys.capture_region);
                if parse_hotkey(&self.config.hotkeys.capture_region).is_ok() {
                    ui.colored_label(palette.success, "Valid");
                } else {
                    ui.colored_label(palette.danger, "Invalid");
                }
                ui.end_row();

                ui.label("Capture Fullscreen");
                ui.text_edit_singleline(&mut self.config.hotkeys.capture_fullscreen);
                if parse_hotkey(&self.config.hotkeys.capture_fullscreen).is_ok() {
                    ui.colored_label(palette.success, "Valid");
                } else {
                    ui.colored_label(palette.danger, "Invalid");
                }
                ui.end_row();
            });
    }

    fn render_profiles_tab(&mut self, ui: &mut egui::Ui, palette: &ThemePalette) {
        ui.horizontal_top(|ui| {
            // Left profile list.
            ui.vertical(|ui| {
                ui.set_width(210.0);
                ui.strong("Profiles");
                ui.add_space(4.0);

                egui::ScrollArea::vertical()
                    .max_height(300.0)
                    .show(ui, |ui| {
                        for (idx, draft) in self.drafts.iter().enumerate() {
                            let is_active = self.config.active_profile_id == draft.id;
                            let selected = self.selected_idx == idx;
                            let label = if is_active {
                                format!("★ {} [{}]", draft.name, draft.kind.tag())
                            } else {
                                format!("{} [{}]", draft.name, draft.kind.tag())
                            };
                            if ui.selectable_label(selected, label).clicked() {
                                self.selected_idx = idx;
                            }
                        }
                    });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.button("+ Local").clicked() {
                        self.drafts
                            .push(ProfileDraft::new_blank(ProfileKind::Local));
                        self.selected_idx = self.drafts.len() - 1;
                    }
                    if ui.button("+ S3").clicked() {
                        self.drafts.push(ProfileDraft::new_blank(ProfileKind::S3));
                        self.selected_idx = self.drafts.len() - 1;
                    }
                    if ui.button("+ GDrive").clicked() {
                        self.drafts
                            .push(ProfileDraft::new_blank(ProfileKind::GoogleDrive));
                        self.selected_idx = self.drafts.len() - 1;
                    }
                });
            });

            ui.separator();

            // Right profile detail editor.
            let mut action_set_active = None;
            let mut action_delete = None;
            let mut action_test = false;
            let mut action_connect = false;
            let is_busy = self.busy_label.is_some();

            ui.vertical(|ui| {
                let can_delete = self.drafts.len() > 1;
                if let Some(draft) = self.drafts.get_mut(self.selected_idx) {
                    let is_active = self.config.active_profile_id == draft.id;
                    ui.horizontal(|ui| {
                        ui.strong(format!("Edit {} Profile", draft.kind.tag().to_uppercase()));
                        if is_active {
                            ui.colored_label(palette.success, "Active");
                        } else if ui.button("Set Active").clicked() {
                            action_set_active = Some(draft.id.clone());
                        }
                        if can_delete && ui.button("Delete").clicked() {
                            action_delete = Some((self.selected_idx, draft.id.clone()));
                        }
                    });

                    ui.add_space(6.0);
                    egui::Grid::new("profile_form")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            ui.label("Name");
                            ui.add(
                                egui::TextEdit::singleline(&mut draft.name).desired_width(280.0),
                            );
                            ui.end_row();

                            match draft.kind {
                                ProfileKind::Local => {
                                    ui.label("Root Dir");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut draft.root_dir)
                                            .desired_width(280.0),
                                    );
                                    ui.end_row();
                                    ui.label("Public Base URL");
                                    ui.add(
                                        egui::TextEdit::singleline(
                                            &mut draft.local_public_base_url,
                                        )
                                        .hint_text("Optional")
                                        .desired_width(280.0),
                                    );
                                    ui.end_row();
                                }
                                ProfileKind::S3 => {
                                    ui.label("Bucket");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut draft.bucket)
                                            .desired_width(280.0),
                                    );
                                    ui.end_row();
                                    ui.label("Region");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut draft.region)
                                            .desired_width(280.0),
                                    );
                                    ui.end_row();
                                    ui.label("Endpoint");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut draft.endpoint)
                                            .hint_text("http://localhost:9000 for MinIO")
                                            .desired_width(280.0),
                                    );
                                    ui.end_row();
                                    ui.label("Prefix");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut draft.prefix)
                                            .hint_text("Optional path prefix")
                                            .desired_width(280.0),
                                    );
                                    ui.end_row();
                                    ui.label("Public Base URL");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut draft.s3_public_base_url)
                                            .hint_text("Leave empty to use presigned URL")
                                            .desired_width(280.0),
                                    );
                                    ui.end_row();
                                    ui.label("Cache-Control");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut draft.cache_control)
                                            .desired_width(280.0),
                                    );
                                    ui.end_row();
                                    ui.label("Access Key (Keychain)");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut draft.s3_access_key)
                                            .password(true)
                                            .desired_width(280.0),
                                    );
                                    ui.end_row();
                                    ui.label("Secret Key (Keychain)");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut draft.s3_secret_key)
                                            .password(true)
                                            .desired_width(280.0),
                                    );
                                    ui.end_row();
                                }
                                ProfileKind::GoogleDrive => {
                                    ui.label("OAuth Client ID");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut draft.gdrive_client_id)
                                            .desired_width(280.0),
                                    );
                                    ui.end_row();
                                    ui.label("Client Secret (Keychain)");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut draft.gdrive_client_secret)
                                            .password(true)
                                            .hint_text("Optional for PKCE desktop clients")
                                            .desired_width(280.0),
                                    );
                                    ui.end_row();
                                    ui.label("Folder ID");
                                    ui.add(
                                        egui::TextEdit::singleline(&mut draft.gdrive_folder_id)
                                            .hint_text("Optional root folder")
                                            .desired_width(280.0),
                                    );
                                    ui.end_row();
                                    ui.label("Public Link");
                                    ui.checkbox(
                                        &mut draft.gdrive_make_public,
                                        "Share as anyone/reader",
                                    );
                                    ui.end_row();
                                    ui.label("OAuth Status");
                                    if draft.gdrive_connected {
                                        ui.colored_label(palette.success, "Connected");
                                    } else {
                                        ui.colored_label(palette.text_muted, "Not connected");
                                    }
                                    ui.end_row();
                                }
                            }
                        });

                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui
                            .add_enabled(!is_busy, egui::Button::new("Test Connection"))
                            .clicked()
                        {
                            action_test = true;
                        }
                        if draft.kind == ProfileKind::GoogleDrive
                            && ui
                                .add_enabled(!is_busy, egui::Button::new("Connect Google Drive"))
                                .clicked()
                        {
                            action_connect = true;
                        }
                        if let Some(ref label) = self.busy_label {
                            ui.spinner();
                            ui.label(label);
                        }
                    });
                } else {
                    ui.label("Select or create a storage profile.");
                }
            });

            if let Some(id) = action_set_active {
                self.config.active_profile_id = id;
            }
            if let Some((idx, id)) = action_delete {
                self.drafts.remove(idx);
                let _ = self.secrets.delete_profile_secrets(&id);
                if self.config.active_profile_id == id {
                    self.config.active_profile_id = self
                        .drafts
                        .first()
                        .map(|d| d.id.clone())
                        .unwrap_or_default();
                }
                self.selected_idx = self.selected_idx.min(self.drafts.len().saturating_sub(1));
            }
            if action_test {
                self.start_test_connection();
            }
            if action_connect {
                self.start_gdrive_oauth();
            }
        });
    }
}

impl eframe::App for SettingsApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_async_task();
        if self.busy_label.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }

        let palette = apply_theme(ctx, ResolvedTheme::resolve(self.config.general.theme));

        egui::TopBottomPanel::top("settings_tabs")
            .frame(
                egui::Frame::NONE
                    .fill(palette.bg_surface)
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .stroke(Stroke::new(1.0_f32, palette.border)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.strong("RyuCap Settings");
                    ui.separator();
                    ui.selectable_value(&mut self.tab, SettingsTab::General, "General");
                    ui.selectable_value(&mut self.tab, SettingsTab::Profiles, "Storage Profiles");
                });
            });

        egui::TopBottomPanel::bottom("settings_footer")
            .frame(
                egui::Frame::NONE
                    .fill(palette.bg_surface)
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .stroke(Stroke::new(1.0_f32, palette.border)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if let Some((ok, ref msg)) = self.status {
                        ui.colored_label(if ok { palette.success } else { palette.danger }, msg);
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let save_btn = egui::Button::new(
                            egui::RichText::new("Save Settings")
                                .color(Color32::WHITE)
                                .strong(),
                        )
                        .fill(palette.accent)
                        .corner_radius(CornerRadius::same(10));
                        if ui.add(save_btn).clicked() {
                            self.save_all();
                        }
                        if ui.button("Close").clicked() {
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                    });
                });
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(palette.bg_canvas)
                    .inner_margin(egui::Margin::same(16)),
            )
            .show(ctx, |ui| match self.tab {
                SettingsTab::General => self.render_general_tab(ui, &palette),
                SettingsTab::Profiles => self.render_profiles_tab(ui, &palette),
            });
    }
}

pub fn run_settings_window(
    config: AppConfig,
    config_path: PathBuf,
    secrets: Arc<dyn SecretStore>,
) -> Result<AppConfig, SettingsUiError> {
    let saved_output = Arc::new(Mutex::new(config.clone()));
    let saved_ref = Arc::clone(&saved_output);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RyuCap Settings")
            .with_icon(Arc::new(crate::tray::app_window_icon()))
            .with_inner_size(Vec2::new(760.0, 520.0)),
        ..Default::default()
    };

    eframe::run_native(
        "RyuCap Settings",
        options,
        Box::new(move |_cc| {
            Ok(Box::new(SettingsApp::new(
                config,
                config_path,
                secrets,
                saved_ref,
            )))
        }),
    )
    .map_err(|e| SettingsUiError::Window(e.to_string()))?;

    let latest = saved_output.lock().map(|g| g.clone()).unwrap_or_default();
    Ok(latest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::InMemorySecretStore;

    #[test]
    fn profile_draft_s3_separates_secrets_from_config() {
        let secrets = InMemorySecretStore::new();
        let mut draft = ProfileDraft::new_blank(ProfileKind::S3);
        draft.name = "MinIO Dev".to_string();
        draft.bucket = "ryucap-dev".to_string();
        draft.region = "us-east-1".to_string();
        draft.endpoint = "http://localhost:9000".to_string();
        draft.s3_access_key = "minioadmin".to_string();
        draft.s3_secret_key = "miniosecret".to_string();

        validate_profile_draft(&draft).expect("valid s3 draft");
        draft.save_secrets(&secrets).expect("save secrets");

        let profile = draft.to_profile();
        let toml_str = toml::to_string_pretty(&profile).expect("serialize");
        assert!(!toml_str.contains("minioadmin"));
        assert!(!toml_str.contains("miniosecret"));

        let reloaded = ProfileDraft::from_profile(&profile, &secrets);
        assert_eq!(reloaded.s3_access_key, "minioadmin");
        assert_eq!(reloaded.s3_secret_key, "miniosecret");
    }

    #[test]
    fn validate_profile_draft_checks_required_fields() {
        let mut local = ProfileDraft::new_blank(ProfileKind::Local);
        local.name = "  ".to_string();
        assert!(validate_profile_draft(&local).is_err());
        local.name = "Local".to_string();
        assert!(validate_profile_draft(&local).is_ok());

        let mut s3 = ProfileDraft::new_blank(ProfileKind::S3);
        assert!(validate_profile_draft(&s3).is_err());
        s3.bucket = "my-bucket".to_string();
        assert!(validate_profile_draft(&s3).is_ok());

        let mut gd = ProfileDraft::new_blank(ProfileKind::GoogleDrive);
        assert!(validate_profile_draft(&gd).is_err());
        gd.gdrive_client_id = "123.apps.googleusercontent.com".to_string();
        assert!(validate_profile_draft(&gd).is_ok());
    }
}
