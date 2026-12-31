use std::sync::{Arc, Mutex};

use eframe::egui::{
    self, Align2, Color32, ColorImage, CornerRadius, CursorIcon, FontId, Pos2, Rect, Stroke,
    StrokeKind, TextureHandle, TextureOptions, Vec2,
};
use image::RgbaImage;
use thiserror::Error;

use crate::capture::{CaptureError, CapturedFrame, PixelRect};

const ACCENT_COLOR: Color32 = Color32::from_rgb(56, 189, 248); // #38BDF8
const MAG_RADIUS: u32 = 5; // 11 x 11 pixels
const MAG_CELL_PX: f32 = 12.0;
const MAG_FOOTER_H: f32 = 28.0;
const MAG_OFFSET: f32 = 20.0;
const MIN_SELECTION_PX: u32 = 2;

fn dim_overlay_color() -> Color32 {
    Color32::from_black_alpha(128)
}

fn badge_bg_color() -> Color32 {
    Color32::from_rgba_unmultiplied(15, 23, 42, 224)
}

#[derive(Debug, Error)]
pub enum OverlayError {
    #[error("overlay window error: {0}")]
    Window(String),
    #[error(transparent)]
    Capture(#[from] CaptureError),
}

#[derive(Debug)]
pub enum OverlayResult {
    Selected { rect: PixelRect, image: RgbaImage },
    Cancelled,
}

#[derive(Debug, Clone, Default)]
pub struct SelectionState {
    pub drag_start: Option<(f32, f32)>,
    pub drag_current: Option<(f32, f32)>,
    pub is_dragging: bool,
}

impl SelectionState {
    pub fn begin_drag(&mut self, x: f32, y: f32) {
        self.drag_start = Some((x, y));
        self.drag_current = Some((x, y));
        self.is_dragging = true;
    }

    pub fn update_drag(&mut self, x: f32, y: f32) {
        if self.is_dragging {
            self.drag_current = Some((x, y));
        }
    }

    pub fn finish_drag(&mut self) -> Option<(f32, f32, f32, f32)> {
        let rect = self.current_rect();
        self.cancel();
        rect
    }

    pub fn current_rect(&self) -> Option<(f32, f32, f32, f32)> {
        match (self.drag_start, self.drag_current) {
            (Some((x0, y0)), Some((x1, y1))) => Some((x0, y0, x1, y1)),
            _ => None,
        }
    }

    pub fn cancel(&mut self) {
        self.drag_start = None;
        self.drag_current = None;
        self.is_dragging = false;
    }
}

/// Computes the top-left anchor for the pixel magnifier panel, flipping left/up
/// if placing it bottom-right of the cursor would overflow the viewport.
pub fn compute_magnifier_anchor(
    cursor: (f32, f32),
    viewport: (f32, f32),
    box_size: (f32, f32),
    offset: f32,
) -> (f32, f32) {
    let (cx, cy) = cursor;
    let (vw, vh) = viewport;
    let (bw, bh) = box_size;

    let mut ax = cx + offset;
    if ax + bw > vw - 4.0 {
        ax = (cx - offset - bw).max(4.0);
    }

    let mut ay = cy + offset;
    if ay + bh > vh - 4.0 {
        ay = (cy - offset - bh).max(4.0);
    }

    (ax, ay)
}

pub fn format_hex_rgb(rgba: [u8; 4]) -> String {
    format!("#{:02X}{:02X}{:02X}", rgba[0], rgba[1], rgba[2])
}

struct SelectionOverlayApp {
    frame: CapturedFrame,
    texture: Option<TextureHandle>,
    selection: SelectionState,
    result: Arc<Mutex<Option<OverlayResult>>>,
    closing: bool,
}

impl SelectionOverlayApp {
    fn new(frame: CapturedFrame, result: Arc<Mutex<Option<OverlayResult>>>) -> Self {
        Self {
            frame,
            texture: None,
            selection: SelectionState::default(),
            result,
            closing: false,
        }
    }

    fn ensure_texture(&mut self, ctx: &egui::Context) -> &TextureHandle {
        self.texture.get_or_insert_with(|| {
            let (w, h) = self.frame.pixel_size();
            let color_img = ColorImage::from_rgba_unmultiplied(
                [w as usize, h as usize],
                self.frame.image.as_raw(),
            );
            ctx.load_texture("ryucap_overlay_backdrop", color_img, TextureOptions::LINEAR)
        })
    }

    fn close_with(&mut self, ctx: &egui::Context, outcome: OverlayResult) {
        if let Ok(mut guard) = self.result.lock() {
            *guard = Some(outcome);
        }
        self.closing = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn logical_to_screen_rect(&self, viewport: Rect, x0: f32, y0: f32, x1: f32, y1: f32) -> Rect {
        let min_x = x0.min(x1).clamp(viewport.left(), viewport.right());
        let max_x = x0.max(x1).clamp(viewport.left(), viewport.right());
        let min_y = y0.min(y1).clamp(viewport.top(), viewport.bottom());
        let max_y = y0.max(y1).clamp(viewport.top(), viewport.bottom());
        Rect::from_min_max(Pos2::new(min_x, min_y), Pos2::new(max_x, max_y))
    }

    fn screen_rect_to_pixel_rect(&self, viewport: Rect, sel: Rect) -> Option<PixelRect> {
        let (pw, ph) = self.frame.pixel_size();
        if viewport.width() <= 0.0 || viewport.height() <= 0.0 {
            return None;
        }
        let sx = pw as f32 / viewport.width();
        let sy = ph as f32 / viewport.height();
        let x0 = (sel.left() - viewport.left()) * sx;
        let y0 = (sel.top() - viewport.top()) * sy;
        let x1 = (sel.right() - viewport.left()) * sx;
        let y1 = (sel.bottom() - viewport.top()) * sy;
        PixelRect::from_points(x0, y0, x1, y1, pw, ph)
    }

    fn paint_dimmed_backdrop(&self, painter: &egui::Painter, viewport: Rect, sel: Option<Rect>) {
        match sel {
            None => {
                painter.rect_filled(viewport, CornerRadius::ZERO, dim_overlay_color());
            }
            Some(r) => {
                let top = Rect::from_min_max(viewport.min, Pos2::new(viewport.right(), r.top()));
                let bottom =
                    Rect::from_min_max(Pos2::new(viewport.left(), r.bottom()), viewport.max);
                let left = Rect::from_min_max(
                    Pos2::new(viewport.left(), r.top()),
                    Pos2::new(r.left(), r.bottom()),
                );
                let right = Rect::from_min_max(
                    Pos2::new(r.right(), r.top()),
                    Pos2::new(viewport.right(), r.bottom()),
                );
                for strip in [top, bottom, left, right] {
                    if strip.width() > 0.0 && strip.height() > 0.0 {
                        painter.rect_filled(strip, CornerRadius::ZERO, dim_overlay_color());
                    }
                }
            }
        }
    }

    fn paint_selection_chrome(
        &self,
        painter: &egui::Painter,
        viewport: Rect,
        sel: Rect,
        pixel_rect: Option<PixelRect>,
    ) {
        let stroke = Stroke::new(1.5_f32, ACCENT_COLOR);
        painter.rect_stroke(sel, CornerRadius::ZERO, stroke, StrokeKind::Outside);

        // Corner L-handles.
        let handle_len = 10.0f32.min(sel.width() * 0.4).min(sel.height() * 0.4);
        let handle_stroke = Stroke::new(2.5_f32, Color32::WHITE);
        let corners = [
            (sel.left_top(), 1.0, 1.0),
            (sel.right_top(), -1.0, 1.0),
            (sel.left_bottom(), 1.0, -1.0),
            (sel.right_bottom(), -1.0, -1.0),
        ];
        for (corner, dx, dy) in corners {
            painter.line_segment(
                [corner, Pos2::new(corner.x + dx * handle_len, corner.y)],
                handle_stroke,
            );
            painter.line_segment(
                [corner, Pos2::new(corner.x, corner.y + dy * handle_len)],
                handle_stroke,
            );
        }

        // Dimension badge (W x H).
        if let Some(pr) = pixel_rect {
            let label = if self.frame.scale_factor > 1.01 {
                format!(
                    "{} × {} (@{:.1}x)",
                    pr.width, pr.height, self.frame.scale_factor
                )
            } else {
                format!("{} × {}", pr.width, pr.height)
            };
            let font = FontId::monospace(12.0);
            let galley = painter.layout_no_wrap(label, font, Color32::WHITE);
            let pad = Vec2::new(8.0, 4.0);
            let badge_size = galley.size() + pad * 2.0;

            let badge_y = if sel.top() - badge_size.y - 6.0 >= viewport.top() {
                sel.top() - badge_size.y - 6.0
            } else {
                sel.top() + 6.0
            };
            let badge_x = sel.left().clamp(
                viewport.left() + 4.0,
                (viewport.right() - badge_size.x - 4.0).max(4.0),
            );
            let badge_rect = Rect::from_min_size(Pos2::new(badge_x, badge_y), badge_size);

            painter.rect_filled(badge_rect, CornerRadius::same(6), badge_bg_color());
            painter.rect_stroke(
                badge_rect,
                CornerRadius::same(6),
                Stroke::new(1.0_f32, Color32::from_white_alpha(36)),
                StrokeKind::Inside,
            );
            painter.galley(badge_rect.min + pad, galley, Color32::WHITE);
        }
    }

    fn paint_crosshair(&self, painter: &egui::Painter, viewport: Rect, cursor: Pos2) {
        let guide = Stroke::new(1.0_f32, Color32::from_white_alpha(90));
        painter.line_segment(
            [
                Pos2::new(cursor.x, viewport.top()),
                Pos2::new(cursor.x, viewport.bottom()),
            ],
            guide,
        );
        painter.line_segment(
            [
                Pos2::new(viewport.left(), cursor.y),
                Pos2::new(viewport.right(), cursor.y),
            ],
            guide,
        );
    }

    fn paint_magnifier(&self, painter: &egui::Painter, viewport: Rect, cursor: Pos2) {
        let (pw, ph) = self.frame.pixel_size();
        if pw == 0 || ph == 0 || viewport.width() <= 0.0 || viewport.height() <= 0.0 {
            return;
        }
        let lx = (cursor.x - viewport.left()) / viewport.width() * self.frame.logical_size.0 as f32;
        let ly = (cursor.y - viewport.top()) / viewport.height() * self.frame.logical_size.1 as f32;
        let (px, py) = self.frame.logical_to_pixel(lx, ly);

        let side = MAG_RADIUS * 2 + 1;
        let grid_size = side as f32 * MAG_CELL_PX;
        let box_size = (grid_size, grid_size + MAG_FOOTER_H);
        let (ax, ay) = compute_magnifier_anchor(
            (cursor.x, cursor.y),
            (viewport.width(), viewport.height()),
            box_size,
            MAG_OFFSET,
        );

        let panel_rect = Rect::from_min_size(Pos2::new(ax, ay), Vec2::new(box_size.0, box_size.1));
        painter.rect_filled(panel_rect, CornerRadius::same(8), badge_bg_color());

        let patch = self.frame.extract_magnifier_patch(px, py, MAG_RADIUS);
        let grid_line = Stroke::new(0.5_f32, Color32::from_white_alpha(28));
        for row in 0..side {
            for col in 0..side {
                let p = patch.get_pixel(col, row).0;
                let cell = Rect::from_min_size(
                    Pos2::new(ax + col as f32 * MAG_CELL_PX, ay + row as f32 * MAG_CELL_PX),
                    Vec2::splat(MAG_CELL_PX),
                );
                painter.rect_filled(
                    cell,
                    CornerRadius::ZERO,
                    Color32::from_rgba_unmultiplied(p[0], p[1], p[2], p[3]),
                );
                painter.rect_stroke(cell, CornerRadius::ZERO, grid_line, StrokeKind::Inside);
            }
        }

        // Highlight center pixel.
        let center_cell = Rect::from_min_size(
            Pos2::new(
                ax + MAG_RADIUS as f32 * MAG_CELL_PX,
                ay + MAG_RADIUS as f32 * MAG_CELL_PX,
            ),
            Vec2::splat(MAG_CELL_PX),
        );
        painter.rect_stroke(
            center_cell,
            CornerRadius::ZERO,
            Stroke::new(2.0_f32, ACCENT_COLOR),
            StrokeKind::Inside,
        );

        // Footer with coordinates, swatch, and hex RGB.
        let center_rgba = self.frame.sample_pixel(px, py).unwrap_or([0, 0, 0, 255]);
        let hex = format_hex_rgb(center_rgba);
        let footer_y = ay + grid_size + MAG_FOOTER_H * 0.5;
        let swatch = Rect::from_center_size(Pos2::new(ax + 12.0, footer_y), Vec2::splat(10.0));
        painter.rect_filled(
            swatch,
            CornerRadius::same(2),
            Color32::from_rgb(center_rgba[0], center_rgba[1], center_rgba[2]),
        );
        painter.rect_stroke(
            swatch,
            CornerRadius::same(2),
            Stroke::new(1.0_f32, Color32::from_white_alpha(120)),
            StrokeKind::Inside,
        );
        painter.text(
            Pos2::new(ax + 22.0, footer_y),
            Align2::LEFT_CENTER,
            format!("{px},{py}  {hex}"),
            FontId::monospace(10.5),
            Color32::WHITE,
        );

        painter.rect_stroke(
            panel_rect,
            CornerRadius::same(8),
            Stroke::new(1.0_f32, Color32::from_white_alpha(64)),
            StrokeKind::Outside,
        );
    }
}

impl eframe::App for SelectionOverlayApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.closing {
            return;
        }

        ctx.set_cursor_icon(CursorIcon::Crosshair);

        let tex_id = self.ensure_texture(ctx).id();

        let (esc_pressed, enter_pressed, right_clicked, press_pos, pointer_pos, released) = ctx
            .input(|i| {
                let esc = i.key_pressed(egui::Key::Escape);
                let enter = i.key_pressed(egui::Key::Enter);
                let right = i.pointer.secondary_clicked();
                let press = if i.pointer.primary_pressed() {
                    i.pointer.interact_pos()
                } else {
                    None
                };
                let pos = i.pointer.hover_pos().or_else(|| i.pointer.interact_pos());
                let rel = i.pointer.primary_released();
                (esc, enter, right, press, pos, rel)
            });

        if esc_pressed || right_clicked {
            self.close_with(ctx, OverlayResult::Cancelled);
            return;
        }

        if enter_pressed {
            let (pw, ph) = self.frame.pixel_size();
            let full = PixelRect {
                x: 0,
                y: 0,
                width: pw,
                height: ph,
            };
            let image = self.frame.image.clone();
            self.close_with(ctx, OverlayResult::Selected { rect: full, image });
            return;
        }

        let central = egui::CentralPanel::default().frame(egui::Frame::NONE);
        central.show(ctx, |ui| {
            let viewport = ui.max_rect();
            let painter = ui.painter();

            // Paint captured screenshot edge-to-edge.
            painter.image(
                tex_id,
                viewport,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );

            if let Some(pos) = press_pos {
                self.selection.begin_drag(pos.x, pos.y);
            }
            if self.selection.is_dragging {
                if let Some(pos) = pointer_pos {
                    self.selection.update_drag(pos.x, pos.y);
                }
            }

            if released && self.selection.is_dragging {
                if let Some((x0, y0, x1, y1)) = self.selection.finish_drag() {
                    let sel = self.logical_to_screen_rect(viewport, x0, y0, x1, y1);
                    if let Some(pr) = self.screen_rect_to_pixel_rect(viewport, sel) {
                        if pr.width >= MIN_SELECTION_PX && pr.height >= MIN_SELECTION_PX {
                            if let Ok(cropped) = self.frame.crop_pixels(pr) {
                                self.close_with(
                                    ctx,
                                    OverlayResult::Selected {
                                        rect: pr,
                                        image: cropped,
                                    },
                                );
                                return;
                            }
                        }
                    }
                }
            }

            let active_sel = self
                .selection
                .current_rect()
                .map(|(x0, y0, x1, y1)| self.logical_to_screen_rect(viewport, x0, y0, x1, y1));

            self.paint_dimmed_backdrop(painter, viewport, active_sel);

            if let Some(sel) = active_sel {
                let pr = self.screen_rect_to_pixel_rect(viewport, sel);
                self.paint_selection_chrome(painter, viewport, sel, pr);
            } else if let Some(cursor) = pointer_pos {
                self.paint_crosshair(painter, viewport, cursor);
            }

            if let Some(cursor) = pointer_pos {
                self.paint_magnifier(painter, viewport, cursor);
            }
        });
    }
}

pub fn run_selection_overlay(frame: CapturedFrame) -> Result<OverlayResult, OverlayError> {
    let origin = frame.logical_origin;
    let size = frame.logical_size;
    let result_slot = Arc::new(Mutex::new(None));
    let result_ref = Arc::clone(&result_slot);

    let viewport = egui::ViewportBuilder::default()
        .with_title("RyuCap Selection")
        .with_decorations(false)
        .with_always_on_top()
        .with_resizable(false)
        .with_position(Pos2::new(origin.0 as f32, origin.1 as f32))
        .with_inner_size(Vec2::new(size.0.max(1) as f32, size.1.max(1) as f32));

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "RyuCap Selection",
        options,
        Box::new(move |_cc| Ok(Box::new(SelectionOverlayApp::new(frame, result_ref)))),
    )
    .map_err(|e| OverlayError::Window(e.to_string()))?;

    let outcome = result_slot
        .lock()
        .ok()
        .and_then(|mut guard| guard.take())
        .unwrap_or(OverlayResult::Cancelled);
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_state_drag_lifecycle() {
        let mut s = SelectionState::default();
        assert_eq!(s.current_rect(), None);

        s.begin_drag(10.0, 20.0);
        assert!(s.is_dragging);
        s.update_drag(120.0, 240.0);
        assert_eq!(s.current_rect(), Some((10.0, 20.0, 120.0, 240.0)));

        let finished = s.finish_drag();
        assert_eq!(finished, Some((10.0, 20.0, 120.0, 240.0)));
        assert!(!s.is_dragging);
        assert_eq!(s.current_rect(), None);

        s.begin_drag(5.0, 5.0);
        s.cancel();
        assert!(!s.is_dragging);
        assert_eq!(s.current_rect(), None);
    }

    #[test]
    fn magnifier_anchor_flips_in_all_quadrants() {
        let vp = (1000.0, 800.0);
        let size = (132.0, 160.0);
        let off = 20.0;

        // Top-left: bottom-right of cursor.
        assert_eq!(
            compute_magnifier_anchor((100.0, 100.0), vp, size, off),
            (120.0, 120.0)
        );
        // Top-right: flips left.
        assert_eq!(
            compute_magnifier_anchor((950.0, 100.0), vp, size, off),
            (798.0, 120.0)
        );
        // Bottom-left: flips up.
        assert_eq!(
            compute_magnifier_anchor((100.0, 750.0), vp, size, off),
            (120.0, 570.0)
        );
        // Bottom-right: flips left and up.
        assert_eq!(
            compute_magnifier_anchor((950.0, 750.0), vp, size, off),
            (798.0, 570.0)
        );
    }

    #[test]
    fn format_hex_rgb_uppercase() {
        assert_eq!(format_hex_rgb([0, 0, 0, 255]), "#000000");
        assert_eq!(format_hex_rgb([56, 189, 248, 255]), "#38BDF8");
        assert_eq!(format_hex_rgb([255, 10, 171, 128]), "#FF0AAB");
    }
}
