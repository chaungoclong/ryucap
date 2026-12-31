use std::collections::HashMap;

use thiserror::Error;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

#[derive(Debug, Error)]
pub enum TrayError {
    #[error("tray icon error: {0}")]
    Icon(String),
    #[error("tray menu error: {0}")]
    Menu(String),
    #[error("tray build error: {0}")]
    Tray(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    CaptureRegion,
    CaptureFullscreen,
    OpenHistory,
    OpenSettings,
    Quit,
}

/// Generates a minimal rounded-square RGBA tray icon with a camera lens ring.
pub fn generate_tray_icon_rgba(size: u32) -> Vec<u8> {
    let mut buf = vec![0u8; (size * size * 4) as usize];
    if size == 0 {
        return buf;
    }

    let s = size as f32;
    let center = (s - 1.0) * 0.5;
    let half = s * 0.44;
    let corner_r = s * 0.22;
    let lens_outer = s * 0.24;
    let lens_inner = s * 0.12;

    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - center;
            let dy = y as f32 - center;

            // Signed distance to rounded box.
            let qx = dx.abs() - (half - corner_r);
            let qy = dy.abs() - (half - corner_r);
            let box_dist = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - corner_r;

            let idx = ((y * size + x) * 4) as usize;
            if box_dist > 0.5 {
                continue;
            }

            let dist = dx.hypot(dy);
            let (r, g, b) = if dist <= lens_inner {
                (248u8, 250u8, 252u8)
            } else if dist <= lens_outer {
                (99u8, 102u8, 241u8)
            } else {
                // Subtle diagonal indigo-to-slate fill.
                let t = ((x + y) as f32 / (2.0 * s)).clamp(0.0, 1.0);
                let r = (30.0 + t * 22.0) as u8;
                let g = (41.0 + t * 18.0) as u8;
                let b = (59.0 + t * 40.0) as u8;
                (r, g, b)
            };

            let alpha = ((0.5 - box_dist).clamp(0.0, 1.0) * 255.0) as u8;
            buf[idx] = r;
            buf[idx + 1] = g;
            buf[idx + 2] = b;
            buf[idx + 3] = alpha;
        }
    }

    buf
}

/// Returns the app icon suitable for `egui::ViewportBuilder::with_icon`.
pub fn app_window_icon() -> eframe::egui::IconData {
    let size = 64;
    eframe::egui::IconData {
        rgba: generate_tray_icon_rgba(size),
        width: size,
        height: size,
    }
}

pub struct TrayController {
    _tray_icon: TrayIcon,
    menu_actions: HashMap<MenuId, TrayAction>,
}

impl TrayController {
    pub fn new() -> Result<Self, TrayError> {
        let icon_size = 32;
        let rgba = generate_tray_icon_rgba(icon_size);
        let icon = Icon::from_rgba(rgba, icon_size, icon_size)
            .map_err(|e| TrayError::Icon(e.to_string()))?;

        let capture_region = MenuItem::new("Capture Region", true, None);
        let capture_fullscreen = MenuItem::new("Capture Fullscreen", true, None);
        let history = MenuItem::new("History", true, None);
        let settings = MenuItem::new("Settings", true, None);
        let quit = MenuItem::new("Quit", true, None);

        let mut menu_actions = HashMap::new();
        menu_actions.insert(capture_region.id().clone(), TrayAction::CaptureRegion);
        menu_actions.insert(
            capture_fullscreen.id().clone(),
            TrayAction::CaptureFullscreen,
        );
        menu_actions.insert(history.id().clone(), TrayAction::OpenHistory);
        menu_actions.insert(settings.id().clone(), TrayAction::OpenSettings);
        menu_actions.insert(quit.id().clone(), TrayAction::Quit);

        let menu = Menu::new();
        menu.append(&capture_region)
            .map_err(|e| TrayError::Menu(e.to_string()))?;
        menu.append(&capture_fullscreen)
            .map_err(|e| TrayError::Menu(e.to_string()))?;
        menu.append(&PredefinedMenuItem::separator())
            .map_err(|e| TrayError::Menu(e.to_string()))?;
        menu.append(&history)
            .map_err(|e| TrayError::Menu(e.to_string()))?;
        menu.append(&settings)
            .map_err(|e| TrayError::Menu(e.to_string()))?;
        menu.append(&PredefinedMenuItem::separator())
            .map_err(|e| TrayError::Menu(e.to_string()))?;
        menu.append(&quit)
            .map_err(|e| TrayError::Menu(e.to_string()))?;

        let tray_icon = TrayIconBuilder::new()
            .with_tooltip("RyuCap")
            .with_menu(Box::new(menu))
            .with_icon(icon)
            .build()
            .map_err(|e| TrayError::Tray(e.to_string()))?;

        Ok(Self {
            _tray_icon: tray_icon,
            menu_actions,
        })
    }

    pub fn poll_action(&self) -> Option<TrayAction> {
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if let Some(action) = self.menu_actions.get(&event.id) {
                return Some(*action);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_dimensions_and_alpha() {
        let size = 32;
        let rgba = generate_tray_icon_rgba(size);
        assert_eq!(rgba.len(), (size * size * 4) as usize);

        // Top-left corner pixel is transparent.
        assert_eq!(rgba[3], 0);
        // Center pixel is opaque.
        let center = (size / 2) as usize;
        let center_alpha = rgba[(center * size as usize + center) * 4 + 3];
        assert_eq!(center_alpha, 255);
    }
}
