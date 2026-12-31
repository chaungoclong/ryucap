use std::collections::HashMap;

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use thiserror::Error;

use crate::config::HotkeyConfig;

#[derive(Debug, Error)]
pub enum HotkeyError {
    #[error("invalid shortcut `{0}`")]
    InvalidShortcut(String),
    #[error("hotkey manager error: {0}")]
    Manager(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    CaptureRegion,
    CaptureFullscreen,
}

pub fn parse_hotkey(spec: &str) -> Result<HotKey, HotkeyError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(HotkeyError::InvalidShortcut(spec.to_string()));
    }

    let mut modifiers = Modifiers::empty();
    let mut key_code: Option<Code> = None;

    for raw_part in trimmed.split('+') {
        let part = raw_part.trim().to_ascii_lowercase();
        if part.is_empty() {
            return Err(HotkeyError::InvalidShortcut(spec.to_string()));
        }

        match part.as_str() {
            "ctrl" | "control" => modifiers |= Modifiers::CONTROL,
            "shift" => modifiers |= Modifiers::SHIFT,
            "alt" | "option" => modifiers |= Modifiers::ALT,
            "super" | "cmd" | "command" | "meta" | "win" => modifiers |= Modifiers::SUPER,
            other => {
                if key_code.is_some() {
                    return Err(HotkeyError::InvalidShortcut(spec.to_string()));
                }
                key_code = Some(
                    parse_code(other)
                        .ok_or_else(|| HotkeyError::InvalidShortcut(spec.to_string()))?,
                );
            }
        }
    }

    let code = key_code.ok_or_else(|| HotkeyError::InvalidShortcut(spec.to_string()))?;
    let mods = if modifiers.is_empty() {
        None
    } else {
        Some(modifiers)
    };
    Ok(HotKey::new(mods, code))
}

fn parse_code(token: &str) -> Option<Code> {
    match token {
        "a" => Some(Code::KeyA),
        "b" => Some(Code::KeyB),
        "c" => Some(Code::KeyC),
        "d" => Some(Code::KeyD),
        "e" => Some(Code::KeyE),
        "f" => Some(Code::KeyF),
        "g" => Some(Code::KeyG),
        "h" => Some(Code::KeyH),
        "i" => Some(Code::KeyI),
        "j" => Some(Code::KeyJ),
        "k" => Some(Code::KeyK),
        "l" => Some(Code::KeyL),
        "m" => Some(Code::KeyM),
        "n" => Some(Code::KeyN),
        "o" => Some(Code::KeyO),
        "p" => Some(Code::KeyP),
        "q" => Some(Code::KeyQ),
        "r" => Some(Code::KeyR),
        "s" => Some(Code::KeyS),
        "t" => Some(Code::KeyT),
        "u" => Some(Code::KeyU),
        "v" => Some(Code::KeyV),
        "w" => Some(Code::KeyW),
        "x" => Some(Code::KeyX),
        "y" => Some(Code::KeyY),
        "z" => Some(Code::KeyZ),
        "0" => Some(Code::Digit0),
        "1" => Some(Code::Digit1),
        "2" => Some(Code::Digit2),
        "3" => Some(Code::Digit3),
        "4" => Some(Code::Digit4),
        "5" => Some(Code::Digit5),
        "6" => Some(Code::Digit6),
        "7" => Some(Code::Digit7),
        "8" => Some(Code::Digit8),
        "9" => Some(Code::Digit9),
        "f1" => Some(Code::F1),
        "f2" => Some(Code::F2),
        "f3" => Some(Code::F3),
        "f4" => Some(Code::F4),
        "f5" => Some(Code::F5),
        "f6" => Some(Code::F6),
        "f7" => Some(Code::F7),
        "f8" => Some(Code::F8),
        "f9" => Some(Code::F9),
        "f10" => Some(Code::F10),
        "f11" => Some(Code::F11),
        "f12" => Some(Code::F12),
        "space" => Some(Code::Space),
        "printscreen" | "prtsc" => Some(Code::PrintScreen),
        _ => None,
    }
}

pub struct HotkeyController {
    _manager: GlobalHotKeyManager,
    actions: HashMap<u32, HotkeyAction>,
}

impl HotkeyController {
    pub fn new(cfg: &HotkeyConfig) -> Result<Self, HotkeyError> {
        let manager =
            GlobalHotKeyManager::new().map_err(|e| HotkeyError::Manager(e.to_string()))?;
        let mut actions = HashMap::new();

        let region = parse_hotkey(&cfg.capture_region)?;
        manager
            .register(region)
            .map_err(|e| HotkeyError::Manager(e.to_string()))?;
        actions.insert(region.id(), HotkeyAction::CaptureRegion);

        let fullscreen = parse_hotkey(&cfg.capture_fullscreen)?;
        manager
            .register(fullscreen)
            .map_err(|e| HotkeyError::Manager(e.to_string()))?;
        actions.insert(fullscreen.id(), HotkeyAction::CaptureFullscreen);

        Ok(Self {
            _manager: manager,
            actions,
        })
    }

    pub fn poll_action(&self) -> Option<HotkeyAction> {
        while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
            if event.state == HotKeyState::Pressed {
                if let Some(action) = self.actions.get(&event.id) {
                    return Some(*action);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_valid_shortcuts() {
        let hk1 = parse_hotkey("Ctrl+Shift+4").expect("Ctrl+Shift+4");
        assert_eq!(hk1.mods, Modifiers::CONTROL | Modifiers::SHIFT);
        assert_eq!(hk1.key, Code::Digit4);

        let hk2 = parse_hotkey("alt + shift + s").expect("alt + shift + s");
        assert_eq!(hk2.mods, Modifiers::ALT | Modifiers::SHIFT);
        assert_eq!(hk2.key, Code::KeyS);

        let hk3 = parse_hotkey("Cmd+Shift+F5").expect("Cmd+Shift+F5");
        assert_eq!(hk3.mods, Modifiers::SUPER | Modifiers::SHIFT);
        assert_eq!(hk3.key, Code::F5);

        let hk4 = parse_hotkey("PrtSc").expect("PrtSc");
        assert_eq!(hk4.mods, Modifiers::empty());
        assert_eq!(hk4.key, Code::PrintScreen);
    }

    #[test]
    fn reject_invalid_shortcuts() {
        for bad in [
            "",
            "   ",
            "Ctrl+Shift",
            "Ctrl+Shift+UnknownKey",
            "Ctrl+A+B",
            "Ctrl++A",
        ] {
            assert!(
                parse_hotkey(bad).is_err(),
                "expected `{bad}` to be rejected"
            );
        }
    }
}
