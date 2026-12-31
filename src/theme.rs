use eframe::egui::{self, Color32, CornerRadius, Stroke, Visuals};

use crate::config::ThemeMode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedTheme {
    Dark,
    Light,
}

impl ResolvedTheme {
    pub fn resolve(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::System | ThemeMode::Dark => Self::Dark,
            ThemeMode::Light => Self::Light,
        }
    }

    pub fn toggle(self) -> Self {
        match self {
            Self::Dark => Self::Light,
            Self::Light => Self::Dark,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Dark => "Dark",
            Self::Light => "Light",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemePalette {
    pub bg_canvas: Color32,
    pub bg_surface: Color32,
    pub bg_pill: Color32,
    pub bg_pill_hover: Color32,
    pub bg_pill_active: Color32,
    pub border: Color32,
    pub text_primary: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub danger: Color32,
    pub success: Color32,
}

impl ThemePalette {
    pub fn for_theme(theme: ResolvedTheme) -> Self {
        match theme {
            ResolvedTheme::Dark => Self {
                bg_canvas: Color32::from_rgb(15, 23, 42),
                bg_surface: Color32::from_rgb(24, 33, 52),
                bg_pill: Color32::from_rgb(36, 46, 68),
                bg_pill_hover: Color32::from_rgb(51, 65, 92),
                bg_pill_active: Color32::from_rgb(79, 70, 229),
                border: Color32::from_rgb(56, 68, 96),
                text_primary: Color32::from_rgb(241, 245, 249),
                text_muted: Color32::from_rgb(148, 163, 184),
                accent: Color32::from_rgb(99, 102, 241),
                danger: Color32::from_rgb(248, 113, 113),
                success: Color32::from_rgb(52, 211, 153),
            },
            ResolvedTheme::Light => Self {
                bg_canvas: Color32::from_rgb(241, 245, 249),
                bg_surface: Color32::from_rgb(255, 255, 255),
                bg_pill: Color32::from_rgb(241, 245, 249),
                bg_pill_hover: Color32::from_rgb(226, 232, 240),
                bg_pill_active: Color32::from_rgb(79, 70, 229),
                border: Color32::from_rgb(203, 213, 225),
                text_primary: Color32::from_rgb(15, 23, 42),
                text_muted: Color32::from_rgb(100, 116, 139),
                accent: Color32::from_rgb(79, 70, 229),
                danger: Color32::from_rgb(220, 38, 38),
                success: Color32::from_rgb(5, 150, 105),
            },
        }
    }
}

/// Applies minimalist rounded-pill `egui` visuals for the resolved theme.
pub fn apply_theme(ctx: &egui::Context, theme: ResolvedTheme) -> ThemePalette {
    let palette = ThemePalette::for_theme(theme);
    let mut visuals = match theme {
        ResolvedTheme::Dark => Visuals::dark(),
        ResolvedTheme::Light => Visuals::light(),
    };

    let pill_radius = CornerRadius::same(10);
    visuals.window_fill = palette.bg_surface;
    visuals.panel_fill = palette.bg_canvas;
    visuals.faint_bg_color = palette.bg_surface;
    visuals.extreme_bg_color = palette.bg_canvas;
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.window_stroke = Stroke::new(1.0_f32, palette.border);

    visuals.selection.bg_fill = palette.accent;
    visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);

    visuals.widgets.noninteractive.bg_fill = palette.bg_surface;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, palette.text_primary);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, palette.border);
    visuals.widgets.noninteractive.corner_radius = pill_radius;

    visuals.widgets.inactive.bg_fill = palette.bg_pill;
    visuals.widgets.inactive.weak_bg_fill = palette.bg_pill;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, palette.text_primary);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, palette.border);
    visuals.widgets.inactive.corner_radius = pill_radius;

    visuals.widgets.hovered.bg_fill = palette.bg_pill_hover;
    visuals.widgets.hovered.weak_bg_fill = palette.bg_pill_hover;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, palette.text_primary);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, palette.accent);
    visuals.widgets.hovered.corner_radius = pill_radius;

    visuals.widgets.active.bg_fill = palette.bg_pill_active;
    visuals.widgets.active.weak_bg_fill = palette.bg_pill_active;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, palette.accent);
    visuals.widgets.active.corner_radius = pill_radius;

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(6.0, 6.0);
    style.spacing.button_padding = egui::vec2(10.0, 5.0);
    ctx.set_style(style);

    palette
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_resolution_and_toggle() {
        assert_eq!(
            ResolvedTheme::resolve(ThemeMode::System),
            ResolvedTheme::Dark
        );
        assert_eq!(ResolvedTheme::resolve(ThemeMode::Dark), ResolvedTheme::Dark);
        assert_eq!(
            ResolvedTheme::resolve(ThemeMode::Light),
            ResolvedTheme::Light
        );
        assert_eq!(ResolvedTheme::Dark.toggle(), ResolvedTheme::Light);
        assert_eq!(ResolvedTheme::Light.toggle(), ResolvedTheme::Dark);
    }

    #[test]
    fn dark_and_light_palettes_are_distinct() {
        let dark = ThemePalette::for_theme(ResolvedTheme::Dark);
        let light = ThemePalette::for_theme(ResolvedTheme::Light);
        assert_ne!(dark.bg_canvas, light.bg_canvas);
        assert_ne!(dark.bg_surface, light.bg_surface);
        assert_ne!(dark.text_primary, light.text_primary);
    }
}
