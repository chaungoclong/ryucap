use std::borrow::Cow;
use std::sync::{Arc, Mutex};

use arboard::{Clipboard, ImageData};
use eframe::egui::{
    self, Align2, Color32, ColorImage, CornerRadius, FontId, Key, Pos2, Rect, Stroke, StrokeKind,
    TextureHandle, TextureOptions, Vec2,
};
use image::RgbaImage;
use thiserror::Error;

use crate::annotations::{
    AnnotationDocument, AnnotationKind, BlurMode, GradientPreset, NormRect, Point, RgbaColor,
};
use crate::config::ThemeMode;
use crate::rasterizer::{render_document, RasterError};
use crate::theme::{apply_theme, ResolvedTheme, ThemePalette};

#[derive(Debug, Error)]
pub enum EditorError {
    #[error("editor window error: {0}")]
    Window(String),
    #[error(transparent)]
    Raster(#[from] RasterError),
    #[error("clipboard error: {0}")]
    Clipboard(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorTool {
    Select,
    Arrow,
    Rect,
    Ellipse,
    Text,
    StepNumber,
    Blur,
}

impl EditorTool {
    const ALL: [Self; 7] = [
        Self::Select,
        Self::Arrow,
        Self::Rect,
        Self::Ellipse,
        Self::Text,
        Self::StepNumber,
        Self::Blur,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Select => "Select",
            Self::Arrow => "Arrow",
            Self::Rect => "Rect",
            Self::Ellipse => "Ellipse",
            Self::Text => "Text",
            Self::StepNumber => "1-2-3",
            Self::Blur => "Blur",
        }
    }
}

#[derive(Debug)]
pub enum EditorAction {
    SaveAndUpload { rendered: RgbaImage },
    CopiedAndClosed { rendered: RgbaImage },
    Cancelled,
}

pub fn copy_image_to_clipboard(img: &RgbaImage) -> Result<(), EditorError> {
    let mut clipboard = Clipboard::new().map_err(|e| EditorError::Clipboard(e.to_string()))?;
    let image_data = ImageData {
        width: img.width() as usize,
        height: img.height() as usize,
        bytes: Cow::Borrowed(img.as_raw()),
    };
    clipboard
        .set_image(image_data)
        .map_err(|e| EditorError::Clipboard(e.to_string()))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CanvasTransform {
    pub origin_x: f32,
    pub origin_y: f32,
    pub scale: f32,
}

impl CanvasTransform {
    pub fn fit(
        viewport: (f32, f32),
        origin: (f32, f32),
        img_size: (u32, u32),
        margin: f32,
    ) -> Self {
        let iw = img_size.0.max(1) as f32;
        let ih = img_size.1.max(1) as f32;
        let avail_w = (viewport.0 - margin * 2.0).max(1.0);
        let avail_h = (viewport.1 - margin * 2.0).max(1.0);
        let scale = (avail_w / iw).min(avail_h / ih).clamp(0.05, 1.5);
        let drawn_w = iw * scale;
        let drawn_h = ih * scale;
        let origin_x = origin.0 + (viewport.0 - drawn_w) * 0.5;
        let origin_y = origin.1 + (viewport.1 - drawn_h) * 0.5;
        Self {
            origin_x,
            origin_y,
            scale,
        }
    }

    pub fn image_to_screen(&self, pt: Point) -> (f32, f32) {
        (
            self.origin_x + pt.x * self.scale,
            self.origin_y + pt.y * self.scale,
        )
    }

    pub fn screen_to_image(&self, sx: f32, sy: f32) -> Point {
        Point::new(
            (sx - self.origin_x) / self.scale,
            (sy - self.origin_y) / self.scale,
        )
    }
}

fn to_egui_color(c: RgbaColor) -> Color32 {
    Color32::from_rgba_unmultiplied(c.0[0], c.0[1], c.0[2], c.0[3])
}

struct PendingText {
    pos: Point,
    buffer: String,
    focus_requested: bool,
}

struct EditorApp {
    base_image: RgbaImage,
    texture: Option<TextureHandle>,
    doc: AnnotationDocument,
    theme: ResolvedTheme,
    tool: EditorTool,
    active_color: RgbaColor,
    stroke_width: f32,
    blur_mode: BlurMode,
    blur_strength: u32,
    selected_id: Option<u64>,
    drag_start: Option<Point>,
    drag_current: Option<Point>,
    moving_id: Option<u64>,
    pending_text: Option<PendingText>,
    auto_copy_on_save: bool,
    status_message: Option<String>,
    result: Arc<Mutex<Option<EditorAction>>>,
    closing: bool,
}

impl EditorApp {
    fn new(
        image: RgbaImage,
        theme: ThemeMode,
        auto_copy_on_save: bool,
        result: Arc<Mutex<Option<EditorAction>>>,
    ) -> Self {
        Self {
            base_image: image,
            texture: None,
            doc: AnnotationDocument::new(),
            theme: ResolvedTheme::resolve(theme),
            tool: EditorTool::Arrow,
            active_color: RgbaColor::RED,
            stroke_width: 4.0,
            blur_mode: BlurMode::Pixelate,
            blur_strength: 10,
            selected_id: None,
            drag_start: None,
            drag_current: None,
            moving_id: None,
            pending_text: None,
            auto_copy_on_save,
            status_message: None,
            result,
            closing: false,
        }
    }

    fn ensure_texture(&mut self, ctx: &egui::Context) -> &TextureHandle {
        self.texture.get_or_insert_with(|| {
            let (w, h) = self.base_image.dimensions();
            let color_img = ColorImage::from_rgba_unmultiplied(
                [w as usize, h as usize],
                self.base_image.as_raw(),
            );
            ctx.load_texture("ryucap_editor_base", color_img, TextureOptions::LINEAR)
        })
    }

    fn close_with(&mut self, ctx: &egui::Context, action: EditorAction) {
        if let Ok(mut guard) = self.result.lock() {
            *guard = Some(action);
        }
        self.closing = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn trigger_copy_and_close(&mut self, ctx: &egui::Context) {
        match render_document(&self.base_image, &self.doc) {
            Ok(rendered) => {
                if let Err(err) = copy_image_to_clipboard(&rendered) {
                    self.status_message = Some(format!("Clipboard failed: {err}"));
                    return;
                }
                self.close_with(ctx, EditorAction::CopiedAndClosed { rendered });
            }
            Err(err) => self.status_message = Some(format!("Render failed: {err}")),
        }
    }

    fn trigger_save_and_close(&mut self, ctx: &egui::Context) {
        match render_document(&self.base_image, &self.doc) {
            Ok(rendered) => {
                if self.auto_copy_on_save {
                    let _ = copy_image_to_clipboard(&rendered);
                }
                self.close_with(ctx, EditorAction::SaveAndUpload { rendered });
            }
            Err(err) => self.status_message = Some(format!("Render failed: {err}")),
        }
    }

    fn commit_pending_text(&mut self) {
        if let Some(pending) = self.pending_text.take() {
            let trimmed = pending.buffer.trim();
            if !trimmed.is_empty() {
                let id = self.doc.add_annotation(AnnotationKind::Text {
                    pos: pending.pos,
                    content: trimmed.to_string(),
                    color: self.active_color,
                    font_size: (self.stroke_width * 5.0).max(18.0),
                });
                self.selected_id = Some(id);
            }
        }
    }

    fn draw_annotation_preview(
        &self,
        painter: &egui::Painter,
        tf: &CanvasTransform,
        kind: &AnnotationKind,
        is_selected: bool,
    ) {
        let p = |pt: Point| {
            let (sx, sy) = tf.image_to_screen(pt);
            Pos2::new(sx, sy)
        };
        let r = |rect: &NormRect| {
            let min = p(Point::new(rect.x, rect.y));
            let max = p(Point::new(rect.right(), rect.bottom()));
            Rect::from_min_max(min, max)
        };

        match kind {
            AnnotationKind::Arrow {
                start,
                end,
                color,
                stroke_width,
            } => {
                let s = p(*start);
                let e = p(*end);
                let w = (*stroke_width * tf.scale).max(1.5);
                let c = to_egui_color(*color);
                let d = e - s;
                let len = d.length();
                if len > 1.0 {
                    let u = d / len;
                    let head_len = (w * 4.0).max(12.0).min(len * 0.55);
                    let head_w = head_len * 0.55;
                    let perp = Vec2::new(-u.y, u.x);
                    painter.line_segment([s, e - u * head_len * 0.7], Stroke::new(w, c));
                    let base = e - u * head_len;
                    painter.add(egui::Shape::convex_polygon(
                        vec![e, base + perp * head_w, base - perp * head_w],
                        c,
                        Stroke::NONE,
                    ));
                }
            }
            AnnotationKind::Rect {
                rect,
                color,
                stroke_width,
                fill,
                corner_radius,
            } => {
                let sr = r(rect);
                let cr = CornerRadius::same((*corner_radius * tf.scale).clamp(0.0, 64.0) as u8);
                if let Some(fc) = fill {
                    painter.rect_filled(sr, cr, to_egui_color(*fc));
                }
                painter.rect_stroke(
                    sr,
                    cr,
                    Stroke::new((*stroke_width * tf.scale).max(1.0), to_egui_color(*color)),
                    StrokeKind::Middle,
                );
            }
            AnnotationKind::Ellipse {
                rect,
                color,
                stroke_width,
                fill,
            } => {
                let sr = r(rect);
                let stroke =
                    Stroke::new((*stroke_width * tf.scale).max(1.0), to_egui_color(*color));
                let radius = Vec2::new(sr.width() * 0.5, sr.height() * 0.5);
                let fill_c = fill.map(to_egui_color).unwrap_or(Color32::TRANSPARENT);
                painter.add(egui::Shape::ellipse_filled(sr.center(), radius, fill_c));
                painter.add(egui::Shape::ellipse_stroke(sr.center(), radius, stroke));
            }
            AnnotationKind::Text {
                pos,
                content,
                color,
                font_size,
            } => {
                painter.text(
                    p(*pos),
                    Align2::LEFT_TOP,
                    content,
                    FontId::proportional((*font_size * tf.scale).max(10.0)),
                    to_egui_color(*color),
                );
            }
            AnnotationKind::StepNumber {
                center,
                number,
                color,
                radius,
            } => {
                let sc = p(*center);
                let sr = (*radius * tf.scale).max(6.0);
                painter.circle_filled(sc, sr, to_egui_color(*color));
                painter.circle_stroke(sc, sr, Stroke::new(2.0_f32, Color32::WHITE));
                painter.text(
                    sc,
                    Align2::CENTER_CENTER,
                    number.to_string(),
                    FontId::proportional(sr * 1.1),
                    Color32::WHITE,
                );
            }
            AnnotationKind::BlurRegion { rect, mode, .. } => {
                let sr = r(rect);
                let fill = match mode {
                    BlurMode::Pixelate => Color32::from_rgba_unmultiplied(15, 23, 42, 130),
                    BlurMode::Blur => Color32::from_rgba_unmultiplied(30, 41, 59, 115),
                };
                painter.rect_filled(sr, CornerRadius::same(4), fill);
                painter.rect_stroke(
                    sr,
                    CornerRadius::same(4),
                    Stroke::new(1.5_f32, Color32::from_rgb(56, 189, 248)),
                    StrokeKind::Inside,
                );
                let tag = match mode {
                    BlurMode::Pixelate => "PIXELATE",
                    BlurMode::Blur => "BLUR",
                };
                painter.text(
                    sr.center(),
                    Align2::CENTER_CENTER,
                    tag,
                    FontId::monospace(10.5),
                    Color32::WHITE,
                );
            }
        }

        if is_selected {
            let bbox = match kind {
                AnnotationKind::Arrow { start, end, .. } => NormRect::from_points(*start, *end),
                AnnotationKind::Rect { rect, .. }
                | AnnotationKind::Ellipse { rect, .. }
                | AnnotationKind::BlurRegion { rect, .. } => *rect,
                AnnotationKind::StepNumber { center, radius, .. } => NormRect {
                    x: center.x - radius,
                    y: center.y - radius,
                    width: radius * 2.0,
                    height: radius * 2.0,
                },
                AnnotationKind::Text {
                    pos,
                    content,
                    font_size,
                    ..
                } => NormRect {
                    x: pos.x,
                    y: pos.y,
                    width: (content.chars().count().max(1) as f32 * font_size * 0.6)
                        .max(*font_size),
                    height: *font_size * 1.3,
                },
            };
            let sr = r(&bbox).expand(4.0);
            painter.rect_stroke(
                sr,
                CornerRadius::same(3),
                Stroke::new(1.5_f32, Color32::from_rgb(99, 102, 241)),
                StrokeKind::Outside,
            );
        }
    }

    fn render_toolbar(&mut self, ctx: &egui::Context, palette: &ThemePalette) {
        egui::TopBottomPanel::top("editor_toolbar")
            .frame(
                egui::Frame::NONE
                    .fill(palette.bg_surface)
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .stroke(Stroke::new(1.0_f32, palette.border)),
            )
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    // Tool pills.
                    for tool in EditorTool::ALL {
                        let active = self.tool == tool;
                        let btn =
                            egui::Button::new(egui::RichText::new(tool.label()).color(if active {
                                Color32::WHITE
                            } else {
                                palette.text_primary
                            }))
                            .fill(if active {
                                palette.accent
                            } else {
                                palette.bg_pill
                            })
                            .corner_radius(CornerRadius::same(10));
                        if ui.add(btn).clicked() {
                            self.commit_pending_text();
                            self.tool = tool;
                        }
                    }

                    ui.separator();

                    // Color swatches.
                    for swatch in RgbaColor::PRESETS {
                        let selected = self.active_color == swatch;
                        let (rect, resp) =
                            ui.allocate_exact_size(Vec2::splat(20.0), egui::Sense::click());
                        ui.painter()
                            .circle_filled(rect.center(), 8.0, to_egui_color(swatch));
                        if selected {
                            ui.painter().circle_stroke(
                                rect.center(),
                                10.0,
                                Stroke::new(2.0_f32, palette.accent),
                            );
                        }
                        if resp.clicked() {
                            self.active_color = swatch;
                        }
                    }

                    ui.separator();

                    // Stroke / Blur control.
                    if self.tool == EditorTool::Blur {
                        ui.selectable_value(&mut self.blur_mode, BlurMode::Pixelate, "Pixel");
                        ui.selectable_value(&mut self.blur_mode, BlurMode::Blur, "Blur");
                        ui.add(
                            egui::Slider::new(&mut self.blur_strength, 2..=24)
                                .show_value(false)
                                .text("Str"),
                        );
                    } else {
                        ui.add(
                            egui::Slider::new(&mut self.stroke_width, 1.5..=14.0)
                                .show_value(false)
                                .text("Size"),
                        );
                    }

                    ui.separator();

                    // Beautify toggle.
                    let beautify_on = self.doc.beautify.enabled;
                    let b_btn =
                        egui::Button::new(egui::RichText::new("Beautify").color(if beautify_on {
                            Color32::WHITE
                        } else {
                            palette.text_primary
                        }))
                        .fill(if beautify_on {
                            palette.accent
                        } else {
                            palette.bg_pill
                        })
                        .corner_radius(CornerRadius::same(10));
                    if ui.add(b_btn).clicked() {
                        let mut cfg = self.doc.beautify.clone();
                        cfg.enabled = !cfg.enabled;
                        self.doc.set_beautify(cfg);
                    }

                    // Undo / Redo.
                    if ui
                        .add_enabled(self.doc.can_undo(), egui::Button::new("Undo"))
                        .clicked()
                    {
                        self.doc.undo();
                    }
                    if ui
                        .add_enabled(self.doc.can_redo(), egui::Button::new("Redo"))
                        .clicked()
                    {
                        self.doc.redo();
                    }

                    // Theme toggle.
                    if ui.button(self.theme.toggle().label()).clicked() {
                        self.theme = self.theme.toggle();
                    }

                    // Action buttons.
                    if ui.button("Copy").clicked() {
                        self.trigger_copy_and_close(ctx);
                    }
                    let save_btn = egui::Button::new(
                        egui::RichText::new("Save").color(Color32::WHITE).strong(),
                    )
                    .fill(palette.accent)
                    .corner_radius(CornerRadius::same(10));
                    if ui.add(save_btn).clicked() {
                        self.trigger_save_and_close(ctx);
                    }
                });

                // Compact Beautify sub-bar.
                if self.doc.beautify.enabled {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        let mut cfg = self.doc.beautify.clone();
                        let mut changed = false;
                        for preset in GradientPreset::ALL {
                            let active = cfg.gradient == preset;
                            let btn = egui::Button::new(preset.label())
                                .fill(if active {
                                    palette.accent
                                } else {
                                    palette.bg_pill
                                })
                                .corner_radius(CornerRadius::same(8));
                            if ui.add(btn).clicked() {
                                cfg.gradient = preset;
                                changed = true;
                            }
                        }
                        if ui
                            .add(egui::Slider::new(&mut cfg.padding, 0..=120).text("Pad"))
                            .changed()
                        {
                            changed = true;
                        }
                        if ui
                            .add(
                                egui::Slider::new(&mut cfg.corner_radius, 0.0..=40.0)
                                    .text("Radius"),
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        if changed {
                            self.doc.set_beautify(cfg);
                        }
                    });
                }

                if let Some(ref msg) = self.status_message {
                    ui.colored_label(palette.danger, msg);
                }
            });
    }
}

impl eframe::App for EditorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.closing {
            return;
        }

        let palette = apply_theme(ctx, self.theme);
        let tex_id = self.ensure_texture(ctx).id();

        // Keyboard shortcuts (suppress main shortcuts while typing inline text).
        let typing = self.pending_text.is_some();
        let (esc, cmd_z, cmd_shift_z, cmd_y, cmd_c, cmd_s, del) = ctx.input(|i| {
            let cmd = i.modifiers.command || i.modifiers.ctrl;
            (
                i.key_pressed(Key::Escape),
                cmd && !i.modifiers.shift && i.key_pressed(Key::Z),
                cmd && i.modifiers.shift && i.key_pressed(Key::Z),
                cmd && i.key_pressed(Key::Y),
                cmd && i.key_pressed(Key::C),
                cmd && i.key_pressed(Key::S),
                i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace),
            )
        });

        if typing {
            if esc {
                self.pending_text = None;
            }
        } else {
            if esc {
                self.close_with(ctx, EditorAction::Cancelled);
                return;
            }
            if cmd_z {
                self.doc.undo();
            } else if cmd_shift_z || cmd_y {
                self.doc.redo();
            } else if cmd_c {
                self.trigger_copy_and_close(ctx);
                return;
            } else if cmd_s {
                self.trigger_save_and_close(ctx);
                return;
            } else if del {
                if let Some(id) = self.selected_id.take() {
                    self.doc.delete_annotation(id);
                }
            }
        }

        self.render_toolbar(ctx, &palette);

        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(palette.bg_canvas))
            .show(ctx, |ui| {
                let avail = ui.available_rect_before_wrap();
                let (iw, ih) = self.base_image.dimensions();
                let pad = if self.doc.beautify.enabled {
                    self.doc.beautify.padding
                } else {
                    0
                };
                let frame_w = iw + pad * 2;
                let frame_h = ih + pad * 2;
                let outer_tf = CanvasTransform::fit(
                    (avail.width(), avail.height()),
                    (avail.left(), avail.top()),
                    (frame_w, frame_h),
                    24.0,
                );
                let img_tf = CanvasTransform {
                    origin_x: outer_tf.origin_x + pad as f32 * outer_tf.scale,
                    origin_y: outer_tf.origin_y + pad as f32 * outer_tf.scale,
                    scale: outer_tf.scale,
                };

                let response = ui.allocate_rect(avail, egui::Sense::click_and_drag());
                let painter = ui.painter_at(avail);

                // Beautify preview frame.
                if self.doc.beautify.enabled {
                    let frame_rect = Rect::from_min_size(
                        Pos2::new(outer_tf.origin_x, outer_tf.origin_y),
                        Vec2::new(
                            frame_w as f32 * outer_tf.scale,
                            frame_h as f32 * outer_tf.scale,
                        ),
                    );
                    let (c1, c2) = self.doc.beautify.gradient.colors();
                    let mix = Color32::from_rgb(
                        ((c1.0[0] as u16 + c2.0[0] as u16) / 2) as u8,
                        ((c1.0[1] as u16 + c2.0[1] as u16) / 2) as u8,
                        ((c1.0[2] as u16 + c2.0[2] as u16) / 2) as u8,
                    );
                    painter.rect_filled(frame_rect, CornerRadius::same(10), mix);
                }

                let img_rect = Rect::from_min_size(
                    Pos2::new(img_tf.origin_x, img_tf.origin_y),
                    Vec2::new(iw as f32 * img_tf.scale, ih as f32 * img_tf.scale),
                );
                painter.image(
                    tex_id,
                    img_rect,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );

                // Draw committed annotations.
                for ann in &self.doc.annotations {
                    self.draw_annotation_preview(
                        &painter,
                        &img_tf,
                        &ann.kind,
                        self.selected_id == Some(ann.id),
                    );
                }

                // Draw live drag preview.
                if let (Some(start), Some(cur)) = (self.drag_start, self.drag_current) {
                    if let Some(kind) = self.build_drag_kind(start, cur) {
                        self.draw_annotation_preview(&painter, &img_tf, &kind, false);
                    }
                }

                // Pointer interactions.
                if let Some(pos) = response.interact_pointer_pos() {
                    let img_pt = img_tf.screen_to_image(pos.x, pos.y);
                    if response.drag_started() {
                        if self.tool == EditorTool::Select {
                            let hit = self.doc.hit_test_topmost(img_pt, 8.0 / img_tf.scale);
                            self.selected_id = hit;
                            if hit.is_some() {
                                self.doc.push_undo_checkpoint();
                                self.moving_id = hit;
                            }
                        } else if !matches!(self.tool, EditorTool::StepNumber | EditorTool::Text) {
                            self.drag_start = Some(img_pt);
                            self.drag_current = Some(img_pt);
                        }
                    } else if response.dragged() {
                        if let Some(id) = self.moving_id {
                            let delta = response.drag_delta();
                            self.doc.move_annotation(
                                id,
                                delta.x / img_tf.scale,
                                delta.y / img_tf.scale,
                            );
                        } else if self.drag_start.is_some() {
                            self.drag_current = Some(img_pt);
                        }
                    }
                }

                if response.drag_stopped() {
                    self.moving_id = None;
                    if let (Some(start), Some(end)) =
                        (self.drag_start.take(), self.drag_current.take())
                    {
                        if (end.x - start.x).hypot(end.y - start.y) >= 3.0 {
                            if let Some(kind) = self.build_drag_kind(start, end) {
                                let id = self.doc.add_annotation(kind);
                                self.selected_id = Some(id);
                            }
                        }
                    }
                }

                if response.clicked() {
                    if let Some(pos) = response.interact_pointer_pos() {
                        let img_pt = img_tf.screen_to_image(pos.x, pos.y);
                        match self.tool {
                            EditorTool::Select => {
                                self.selected_id =
                                    self.doc.hit_test_topmost(img_pt, 8.0 / img_tf.scale);
                            }
                            EditorTool::StepNumber => {
                                let num = self.doc.next_step();
                                let id = self.doc.add_annotation(AnnotationKind::StepNumber {
                                    center: img_pt,
                                    number: num,
                                    color: self.active_color,
                                    radius: (self.stroke_width * 4.0).max(14.0),
                                });
                                self.selected_id = Some(id);
                            }
                            EditorTool::Text => {
                                self.commit_pending_text();
                                self.pending_text = Some(PendingText {
                                    pos: img_pt,
                                    buffer: String::new(),
                                    focus_requested: false,
                                });
                            }
                            _ => {}
                        }
                    }
                }

                // Inline floating text input.
                let mut should_commit = false;
                if let Some(ref mut pending) = self.pending_text {
                    let (sx, sy) = img_tf.image_to_screen(pending.pos);
                    egui::Area::new(egui::Id::new("editor_inline_text"))
                        .fixed_pos(Pos2::new(sx, sy))
                        .show(ctx, |ui| {
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut pending.buffer)
                                    .desired_width(180.0)
                                    .hint_text("Type text + Enter"),
                            );
                            if !pending.focus_requested {
                                resp.request_focus();
                                pending.focus_requested = true;
                            }
                            if resp.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                                should_commit = true;
                            }
                        });
                }
                if should_commit {
                    self.commit_pending_text();
                }
            });
    }
}

impl EditorApp {
    fn build_drag_kind(&self, start: Point, end: Point) -> Option<AnnotationKind> {
        match self.tool {
            EditorTool::Arrow => Some(AnnotationKind::Arrow {
                start,
                end,
                color: self.active_color,
                stroke_width: self.stroke_width,
            }),
            EditorTool::Rect => Some(AnnotationKind::Rect {
                rect: NormRect::from_points(start, end),
                color: self.active_color,
                stroke_width: self.stroke_width,
                fill: None,
                corner_radius: 4.0,
            }),
            EditorTool::Ellipse => Some(AnnotationKind::Ellipse {
                rect: NormRect::from_points(start, end),
                color: self.active_color,
                stroke_width: self.stroke_width,
                fill: None,
            }),
            EditorTool::Blur => Some(AnnotationKind::BlurRegion {
                rect: NormRect::from_points(start, end),
                mode: self.blur_mode,
                strength: self.blur_strength,
            }),
            EditorTool::Select | EditorTool::Text | EditorTool::StepNumber => None,
        }
    }
}

pub fn run_editor(
    image: RgbaImage,
    theme: ThemeMode,
    auto_copy_on_save: bool,
) -> Result<EditorAction, EditorError> {
    let win_w = (image.width() as f32 + 160.0).clamp(860.0, 1400.0);
    let win_h = (image.height() as f32 + 160.0).clamp(560.0, 920.0);
    let result_slot = Arc::new(Mutex::new(None));
    let result_ref = Arc::clone(&result_slot);

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RyuCap Editor")
            .with_icon(Arc::new(crate::tray::app_window_icon()))
            .with_inner_size(Vec2::new(win_w, win_h)),
        ..Default::default()
    };

    eframe::run_native(
        "RyuCap Editor",
        options,
        Box::new(move |_cc| {
            Ok(Box::new(EditorApp::new(
                image,
                theme,
                auto_copy_on_save,
                result_ref,
            )))
        }),
    )
    .map_err(|e| EditorError::Window(e.to_string()))?;

    let outcome = result_slot
        .lock()
        .ok()
        .and_then(|mut g| g.take())
        .unwrap_or(EditorAction::Cancelled);
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canvas_transform_fit_and_roundtrip() {
        let tf = CanvasTransform::fit((1000.0, 800.0), (0.0, 60.0), (2000, 1000), 50.0);
        // Available 900x700 -> scale limited by width: 900/2000 = 0.45.
        assert!((tf.scale - 0.45).abs() < 1e-4);

        let orig = Point::new(420.0, 250.0);
        let (sx, sy) = tf.image_to_screen(orig);
        let back = tf.screen_to_image(sx, sy);
        assert!((back.x - orig.x).abs() < 1e-3);
        assert!((back.y - orig.y).abs() < 1e-3);
    }
}
