#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use tracing::{error, info, warn};
use tracing_subscriber::EnvFilter;

use ryucap::capture;
use ryucap::config::AppConfig;
use ryucap::editor::{self, EditorAction};
use ryucap::gallery_ui;
use ryucap::history::{CaptureRecord, HistoryStore};
use ryucap::hotkey::{HotkeyAction, HotkeyController};
use ryucap::overlay::{self, OverlayResult};
use ryucap::secrets::{KeyringSecretStore, SecretStore};
use ryucap::settings_ui;
use ryucap::single_instance::SingleInstanceGuard;
use ryucap::tray::{TrayAction, TrayController};
use ryucap::upload_queue::{self, UploadJob};

const IDLE_POLL_INTERVAL: Duration = Duration::from_millis(25);
const CONFIG_RELOAD_INTERVAL: Duration = Duration::from_secs(1);

fn init_tracing() {
    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("ryucap=info"));

    #[cfg(all(target_os = "windows", not(debug_assertions)))]
    {
        if let Ok(history_path) = HistoryStore::default_path() {
            if let Some(parent) = history_path.parent() {
                let _ = fs::create_dir_all(parent);
                let log_path = parent.join("ryucap.log");
                if let Ok(file) = fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(log_path)
                {
                    let _ = tracing_subscriber::fmt()
                        .with_env_filter(filter)
                        .with_ansi(false)
                        .with_writer(std::sync::Mutex::new(file))
                        .try_init();
                    return;
                }
            }
        }
    }

    let _ = tracing_subscriber::fmt().with_env_filter(filter).try_init();
}

fn print_version() {
    println!("ryucap {}", env!("CARGO_PKG_VERSION"));
}

fn print_check(config: &AppConfig, history_count: Option<usize>) {
    let config_path = AppConfig::default_path()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "<unavailable>".to_string());
    let history_path = HistoryStore::default_path()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "<unavailable>".to_string());
    let active_profile = config
        .active_profile()
        .map(|p| format!("{} ({})", p.name, p.driver.driver_type_name()))
        .unwrap_or_else(|| "<none>".to_string());

    println!("RyuCap {}", env!("CARGO_PKG_VERSION"));
    println!("Config path:    {config_path}");
    println!("History DB:     {history_path}");
    println!("Active profile: {active_profile}");
    println!(
        "Hotkeys:        region={}, fullscreen={}",
        config.hotkeys.capture_region, config.hotkeys.capture_fullscreen
    );
    match history_count {
        Some(n) => println!("History count:  {n}"),
        None => println!("History count:  <unavailable>"),
    }
}

#[cfg(target_os = "windows")]
fn show_windows_error(title: &str, message: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};
    let wide_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    let wide_msg: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            wide_msg.as_ptr(),
            wide_title.as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[cfg(target_os = "windows")]
fn pump_windows_messages() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
    };
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn spawn_self(args: &[&str]) {
    let exe = match env::current_exe() {
        Ok(p) => p,
        Err(err) => {
            error!("failed to locate current executable: {err}");
            return;
        }
    };
    if let Err(err) = Command::new(exe).args(args).spawn() {
        error!("failed to spawn subprocess {args:?}: {err}");
    }
}

fn file_mtime(path: &Path) -> Option<SystemTime> {
    fs::metadata(path).ok()?.modified().ok()
}

fn run_editor_and_upload(
    image: image::RgbaImage,
    config: &AppConfig,
    history_path: &Path,
    secrets: Arc<dyn SecretStore>,
) -> ExitCode {
    match editor::run_editor(image, config.general.theme, config.general.auto_copy_image) {
        Ok(EditorAction::SaveAndUpload { rendered }) => {
            let Some(profile) = config.active_profile().cloned() else {
                error!("no active storage profile configured");
                return ExitCode::FAILURE;
            };
            let local_backup_dir = if config.general.keep_local_backup {
                config.general.local_backup_dir.clone()
            } else {
                None
            };
            let job = UploadJob {
                record_id: CaptureRecord::new_id(),
                created_at: CaptureRecord::now_ms(),
                image: rendered,
                profile,
                format: config.general.default_format,
                jpeg_quality: config.general.jpeg_quality,
                auto_copy_url: config.general.auto_copy_url,
                local_backup_dir,
            };
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    error!("failed to create upload runtime: {err}");
                    return ExitCode::FAILURE;
                }
            };
            let outcome = rt.block_on(upload_queue::process_job(job, history_path, secrets));
            info!(?outcome, "upload finished");
            ExitCode::SUCCESS
        }
        Ok(EditorAction::CopiedAndClosed { rendered }) => {
            info!(
                width = rendered.width(),
                height = rendered.height(),
                "editor completed: copied to clipboard"
            );
            ExitCode::SUCCESS
        }
        Ok(EditorAction::Cancelled) => {
            info!("editor cancelled");
            ExitCode::SUCCESS
        }
        Err(err) => {
            error!("editor error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_capture_region_mode() -> ExitCode {
    let frame = match capture::capture_all_monitors() {
        Ok(f) => f,
        Err(err) => {
            error!("region capture failed: {err}");
            return ExitCode::FAILURE;
        }
    };
    let (fw, fh) = frame.pixel_size();
    info!(
        width = fw,
        height = fh,
        "captured frame, opening selection overlay"
    );

    match overlay::run_selection_overlay(frame) {
        Ok(OverlayResult::Selected { rect, image }) => {
            info!(
                x = rect.x,
                y = rect.y,
                width = image.width(),
                height = image.height(),
                "region selected, launching editor"
            );
            let tmp_path = env::temp_dir().join(format!("ryucap-{}.png", CaptureRecord::new_id()));
            if let Err(err) = image.save(&tmp_path) {
                error!("failed to save temp capture PNG: {err}");
                return ExitCode::FAILURE;
            }
            let tmp_str = tmp_path.to_string_lossy().into_owned();
            spawn_self(&["--editor", &tmp_str]);
            ExitCode::SUCCESS
        }
        Ok(OverlayResult::Cancelled) => {
            info!("selection cancelled");
            ExitCode::SUCCESS
        }
        Err(err) => {
            error!("selection overlay error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_editor_from_file(
    path: &Path,
    config: &AppConfig,
    history_path: &Path,
    secrets: Arc<dyn SecretStore>,
) -> ExitCode {
    let img = match image::open(path) {
        Ok(i) => i.to_rgba8(),
        Err(err) => {
            error!("failed to load temp capture {}: {err}", path.display());
            return ExitCode::FAILURE;
        }
    };
    let _ = fs::remove_file(path);
    run_editor_and_upload(img, config, history_path, secrets)
}

fn main() -> ExitCode {
    init_tracing();

    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        print_version();
        return ExitCode::SUCCESS;
    }

    let config_path = AppConfig::default_path().unwrap_or_else(|_| PathBuf::from("settings.toml"));
    let history_path = HistoryStore::default_path().unwrap_or_else(|_| PathBuf::from("history.db"));

    let mut config = match AppConfig::load_from(&config_path) {
        Ok(cfg) => cfg,
        Err(err) => {
            warn!("failed to load config, falling back to defaults: {err}");
            AppConfig::default()
        }
    };

    let secrets: Arc<dyn SecretStore> = Arc::new(KeyringSecretStore::new());

    if args.iter().any(|a| a == "--check") {
        let count = HistoryStore::open(&history_path)
            .ok()
            .and_then(|h| h.count().ok());
        print_check(&config, count);
        return ExitCode::SUCCESS;
    }

    // Subprocess GUI modes: each runs in its own process with its own winit EventLoop.
    match args.first().map(String::as_str) {
        Some("--capture-region") => return run_capture_region_mode(),
        Some("--capture-fullscreen") => {
            return match capture::capture_primary() {
                Ok(frame) => run_editor_and_upload(frame.image, &config, &history_path, secrets),
                Err(err) => {
                    error!("fullscreen capture failed: {err}");
                    ExitCode::FAILURE
                }
            };
        }
        Some("--editor") => {
            let Some(path_str) = args.get(1) else {
                error!("--editor requires an image file path");
                return ExitCode::FAILURE;
            };
            return run_editor_from_file(Path::new(path_str), &config, &history_path, secrets);
        }
        Some("--gallery") => {
            return match gallery_ui::run_gallery_window(history_path, config.general.theme) {
                Ok(()) => ExitCode::SUCCESS,
                Err(err) => {
                    error!("failed to open history gallery: {err}");
                    ExitCode::FAILURE
                }
            };
        }
        Some("--settings") => {
            return match settings_ui::run_settings_window(config, config_path, secrets) {
                Ok(_) => ExitCode::SUCCESS,
                Err(err) => {
                    error!("failed to open settings: {err}");
                    ExitCode::FAILURE
                }
            };
        }
        _ => {}
    }

    let lock_path = history_path
        .parent()
        .map(|p| p.join("ryucap.lock"))
        .unwrap_or_else(|| PathBuf::from("ryucap.lock"));
    let _instance_guard = match SingleInstanceGuard::acquire(&lock_path) {
        Ok(Some(guard)) => guard,
        Ok(None) => {
            info!("RyuCap is already running in system tray; exiting duplicate instance");
            return ExitCode::SUCCESS;
        }
        Err(err) => {
            warn!("could not acquire single-instance lock: {err}");
            #[cfg(target_os = "windows")]
            show_windows_error(
                "RyuCap Error",
                &format!("Failed to acquire single-instance lock:\n{err}"),
            );
            return ExitCode::FAILURE;
        }
    };

    #[cfg(target_os = "linux")]
    if let Err(err) = gtk::init() {
        warn!(
            "GTK could not initialize (headless session or missing display): {err}. \
             Use `--check` for non-GUI verification."
        );
        return ExitCode::SUCCESS;
    }

    let tray = match TrayController::new() {
        Ok(t) => t,
        Err(err) => {
            error!("failed to initialize system tray: {err}");
            #[cfg(target_os = "windows")]
            show_windows_error(
                "RyuCap Error",
                &format!("Failed to initialize system tray:\n{err}"),
            );
            return ExitCode::FAILURE;
        }
    };

    let mut hotkeys = match HotkeyController::new(&config.hotkeys) {
        Ok(h) => Some(h),
        Err(err) => {
            warn!("global hotkeys unavailable (continuing with tray only): {err}");
            None
        }
    };

    let history_count = HistoryStore::open(&history_path)
        .ok()
        .and_then(|h| h.count().ok())
        .unwrap_or(0);
    info!(
        version = env!("CARGO_PKG_VERSION"),
        profiles = config.profiles.len(),
        history_records = history_count,
        "RyuCap running in system tray"
    );

    let mut last_config_mtime = file_mtime(&config_path);
    let mut last_reload_check = Instant::now();

    loop {
        #[cfg(target_os = "linux")]
        while gtk::events_pending() {
            gtk::main_iteration_do(false);
        }

        #[cfg(target_os = "windows")]
        pump_windows_messages();

        if let Some(action) = tray.poll_action() {
            match action {
                TrayAction::CaptureRegion => spawn_self(&["--capture-region"]),
                TrayAction::CaptureFullscreen => spawn_self(&["--capture-fullscreen"]),
                TrayAction::OpenHistory => spawn_self(&["--gallery"]),
                TrayAction::OpenSettings => spawn_self(&["--settings"]),
                TrayAction::Quit => {
                    info!("tray action: quit");
                    break;
                }
            }
        }

        if let Some(ref hk) = hotkeys {
            if let Some(action) = hk.poll_action() {
                match action {
                    HotkeyAction::CaptureRegion => spawn_self(&["--capture-region"]),
                    HotkeyAction::CaptureFullscreen => spawn_self(&["--capture-fullscreen"]),
                }
            }
        }

        if last_reload_check.elapsed() >= CONFIG_RELOAD_INTERVAL {
            last_reload_check = Instant::now();
            let current_mtime = file_mtime(&config_path);
            if current_mtime != last_config_mtime {
                last_config_mtime = current_mtime;
                if let Ok(updated) = AppConfig::load_from(&config_path) {
                    let prev_hotkeys = config.hotkeys.clone();
                    config = updated;
                    if config.hotkeys != prev_hotkeys {
                        hotkeys = match HotkeyController::new(&config.hotkeys) {
                            Ok(h) => Some(h),
                            Err(err) => {
                                warn!("failed to re-register hotkeys: {err}");
                                None
                            }
                        };
                    }
                    info!("reloaded updated settings.toml");
                }
            }
        }

        thread::sleep(IDLE_POLL_INTERVAL);
    }

    ExitCode::SUCCESS
}
