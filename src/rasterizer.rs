use std::io::Cursor;

use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use eframe::egui::FontDefinitions;
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::codecs::webp::WebPEncoder;
use image::imageops::{self, FilterType};
use image::{ColorType, ImageEncoder, Rgba, RgbaImage};
use thiserror::Error;
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Mask, Paint, Path,
    PathBuilder, Pixmap, PixmapPaint, Point as SkPoint, Rect as SkRect, Shader, SpreadMode, Stroke,
    Transform,
};

use crate::annotations::{
    AnnotationDocument, AnnotationKind, BeautifyConfig, BlurMode, NormRect, RgbaColor,
};
use crate::config::ImageFormat;

#[derive(Debug, Error)]
pub enum RasterError {
    #[error("failed to allocate rendering surface")]
    PixmapAllocation,
    #[error("image encoding error: {0}")]
    ImageEncode(String),
}

fn premultiply_to_pixmap(img: &RgbaImage) -> Result<Pixmap, RasterError> {
    let (w, h) = img.dimensions();
    let mut pixmap = Pixmap::new(w, h).ok_or(RasterError::PixmapAllocation)?;
    let src = img.as_raw();
    let dst = pixmap.data_mut();
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0.iter_mut())
    {
        let a = s[3] as u16;
        d[0] = ((s[0] as u16 * a + 127) / 255) as u8;
        d[1] = ((s[1] as u16 * a + 127) / 255) as u8;
        d[2] = ((s[2] as u16 * a + 127) / 255) as u8;
        d[3] = s[3];
    }
    Ok(pixmap)
}

fn unpremultiply_from_pixmap(pixmap: &Pixmap) -> RgbaImage {
    let w = pixmap.width();
    let h = pixmap.height();
    let src = pixmap.data();
    let mut out = vec![0u8; src.len()];
    for (s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(out.as_chunks_mut::<4>().0.iter_mut())
    {
        let a = s[3];
        if a == 0 {
            d[0] = 0;
            d[1] = 0;
            d[2] = 0;
            d[3] = 0;
        } else if a == 255 {
            d[0] = s[0];
            d[1] = s[1];
            d[2] = s[2];
            d[3] = 255;
        } else {
            let af = a as f32 / 255.0;
            d[0] = (s[0] as f32 / af).round().clamp(0.0, 255.0) as u8;
            d[1] = (s[1] as f32 / af).round().clamp(0.0, 255.0) as u8;
            d[2] = (s[2] as f32 / af).round().clamp(0.0, 255.0) as u8;
            d[3] = a;
        }
    }
    RgbaImage::from_raw(w, h, out).unwrap_or_else(|| RgbaImage::new(w, h))
}

fn sk_color(c: RgbaColor) -> Color {
    Color::from_rgba8(c.0[0], c.0[1], c.0[2], c.0[3])
}

fn solid_paint(c: RgbaColor) -> Paint<'static> {
    Paint {
        shader: Shader::SolidColor(sk_color(c)),
        anti_alias: true,
        ..Paint::default()
    }
}

fn build_rounded_rect_path(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = radius.clamp(0.0, (w * 0.5).min(h * 0.5));
    if r <= 0.5 {
        let rect = SkRect::from_xywh(x, y, w, h)?;
        return Some(PathBuilder::from_rect(rect));
    }

    // Cubic Bezier approximation of a quarter circle.
    let k = 0.552_284_8 * r;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn clamp_region(rect: &NormRect, img_w: u32, img_h: u32) -> Option<(u32, u32, u32, u32)> {
    let x0 = rect.x.floor().max(0.0) as u32;
    let y0 = rect.y.floor().max(0.0) as u32;
    let x1 = rect.right().ceil().max(0.0) as u32;
    let y1 = rect.bottom().ceil().max(0.0) as u32;
    let x0 = x0.min(img_w);
    let y0 = y0.min(img_h);
    let x1 = x1.min(img_w);
    let y1 = y1.min(img_h);
    if x1 <= x0 || y1 <= y0 {
        None
    } else {
        Some((x0, y0, x1, y1))
    }
}

fn apply_pixelate(img: &mut RgbaImage, rect: &NormRect, strength: u32) {
    let (w, h) = img.dimensions();
    let Some((x0, y0, x1, y1)) = clamp_region(rect, w, h) else {
        return;
    };
    let block = strength.max(2);

    let mut by = y0;
    while by < y1 {
        let end_y = (by + block).min(y1);
        let mut bx = x0;
        while bx < x1 {
            let end_x = (bx + block).min(x1);
            let mut sum = [0u64; 4];
            let mut count = 0u64;
            for py in by..end_y {
                for px in bx..end_x {
                    let p = img.get_pixel(px, py).0;
                    sum[0] += p[0] as u64;
                    sum[1] += p[1] as u64;
                    sum[2] += p[2] as u64;
                    sum[3] += p[3] as u64;
                    count += 1;
                }
            }
            if let Some(avg_r) = sum[0].checked_div(count) {
                let avg = Rgba([
                    avg_r as u8,
                    (sum[1] / count) as u8,
                    (sum[2] / count) as u8,
                    (sum[3] / count) as u8,
                ]);
                for py in by..end_y {
                    for px in bx..end_x {
                        img.put_pixel(px, py, avg);
                    }
                }
            }
            bx = end_x;
        }
        by = end_y;
    }
}

fn apply_box_blur(img: &mut RgbaImage, rect: &NormRect, strength: u32) {
    let (w, h) = img.dimensions();
    let Some((x0, y0, x1, y1)) = clamp_region(rect, w, h) else {
        return;
    };
    let radius = strength.clamp(1, 32) as i32;
    let rw = (x1 - x0) as usize;
    let rh = (y1 - y0) as usize;
    let mut temp = vec![[0u8; 4]; rw * rh];

    // Pass 1: horizontal.
    for ry in 0..rh {
        let py = y0 + ry as u32;
        for rx in 0..rw {
            let mut sum = [0u32; 4];
            let mut count = 0u32;
            let start_x = (rx as i32 - radius).max(0) as u32;
            let end_x = (rx as i32 + radius).min(rw as i32 - 1) as u32;
            for kx in start_x..=end_x {
                let p = img.get_pixel(x0 + kx, py).0;
                sum[0] += p[0] as u32;
                sum[1] += p[1] as u32;
                sum[2] += p[2] as u32;
                sum[3] += p[3] as u32;
                count += 1;
            }
            temp[ry * rw + rx] = [
                (sum[0] / count) as u8,
                (sum[1] / count) as u8,
                (sum[2] / count) as u8,
                (sum[3] / count) as u8,
            ];
        }
    }

    // Pass 2: vertical.
    for ry in 0..rh {
        let py = y0 + ry as u32;
        let start_y = (ry as i32 - radius).max(0) as usize;
        let end_y = (ry as i32 + radius).min(rh as i32 - 1) as usize;
        for rx in 0..rw {
            let mut sum = [0u32; 4];
            let mut count = 0u32;
            for ky in start_y..=end_y {
                let p = temp[ky * rw + rx];
                sum[0] += p[0] as u32;
                sum[1] += p[1] as u32;
                sum[2] += p[2] as u32;
                sum[3] += p[3] as u32;
                count += 1;
            }
            img.put_pixel(
                x0 + rx as u32,
                py,
                Rgba([
                    (sum[0] / count) as u8,
                    (sum[1] / count) as u8,
                    (sum[2] / count) as u8,
                    (sum[3] / count) as u8,
                ]),
            );
        }
    }
}

fn load_default_font_bytes() -> Option<std::borrow::Cow<'static, [u8]>> {
    let defs = FontDefinitions::default();
    defs.font_data
        .get("Ubuntu-Light")
        .or_else(|| defs.font_data.values().next())
        .map(|data| data.font.clone())
}

fn blend_premultiplied_pixel(pixmap: &mut Pixmap, x: i32, y: i32, color: RgbaColor, coverage: f32) {
    let w = pixmap.width() as i32;
    let h = pixmap.height() as i32;
    if x < 0 || y < 0 || x >= w || y >= h || coverage <= 0.0 {
        return;
    }
    let src_a = (color.0[3] as f32 / 255.0) * coverage.clamp(0.0, 1.0);
    let src_r = (color.0[0] as f32 / 255.0) * src_a;
    let src_g = (color.0[1] as f32 / 255.0) * src_a;
    let src_b = (color.0[2] as f32 / 255.0) * src_a;

    let idx = ((y * w + x) * 4) as usize;
    let data = pixmap.data_mut();
    let dst_r = data[idx] as f32 / 255.0;
    let dst_g = data[idx + 1] as f32 / 255.0;
    let dst_b = data[idx + 2] as f32 / 255.0;
    let dst_a = data[idx + 3] as f32 / 255.0;

    let inv = 1.0 - src_a;
    data[idx] = ((src_r + dst_r * inv) * 255.0).round().clamp(0.0, 255.0) as u8;
    data[idx + 1] = ((src_g + dst_g * inv) * 255.0).round().clamp(0.0, 255.0) as u8;
    data[idx + 2] = ((src_b + dst_b * inv) * 255.0).round().clamp(0.0, 255.0) as u8;
    data[idx + 3] = ((src_a + dst_a * inv) * 255.0).round().clamp(0.0, 255.0) as u8;
}

struct TextDrawStyle<'a> {
    font_bytes: Option<&'a [u8]>,
    font_size: f32,
    color: RgbaColor,
    center_at_origin: bool,
}

fn draw_text_on_pixmap(pixmap: &mut Pixmap, text: &str, x: f32, y: f32, style: TextDrawStyle<'_>) {
    let Some(bytes) = style.font_bytes else {
        return;
    };
    let Ok(font) = FontRef::try_from_slice(bytes) else {
        return;
    };
    let scale = PxScale::from(style.font_size.max(8.0));
    let scaled = font.as_scaled(scale);
    let line_height = scaled.ascent() - scaled.descent() + scaled.line_gap();

    let lines: Vec<&str> = text.lines().collect();
    let total_height = if lines.is_empty() {
        line_height
    } else {
        lines.len() as f32 * line_height
    };

    for (line_idx, line) in lines.iter().enumerate() {
        let mut line_width = 0.0f32;
        let mut prev_id = None;
        for ch in line.chars() {
            let id = scaled.glyph_id(ch);
            if let Some(prev) = prev_id {
                line_width += scaled.kern(prev, id);
            }
            line_width += scaled.h_advance(id);
            prev_id = Some(id);
        }

        let mut cursor_x = if style.center_at_origin {
            x - line_width * 0.5
        } else {
            x
        };
        let baseline_y = if style.center_at_origin {
            y - total_height * 0.5 + scaled.ascent() + line_idx as f32 * line_height
                - scaled.descent().abs() * 0.15
        } else {
            y + scaled.ascent() + line_idx as f32 * line_height
        };

        let mut prev_id = None;
        for ch in line.chars() {
            let id = scaled.glyph_id(ch);
            if let Some(prev) = prev_id {
                cursor_x += scaled.kern(prev, id);
            }
            let glyph = id.with_scale_and_position(scale, ab_glyph::point(cursor_x, baseline_y));
            if let Some(outlined) = font.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                outlined.draw(|gx, gy, cov| {
                    blend_premultiplied_pixel(
                        pixmap,
                        bounds.min.x as i32 + gx as i32,
                        bounds.min.y as i32 + gy as i32,
                        style.color,
                        cov,
                    );
                });
            }
            cursor_x += scaled.h_advance(id);
            prev_id = Some(id);
        }
    }
}

fn draw_arrow(
    pixmap: &mut Pixmap,
    start: (f32, f32),
    end: (f32, f32),
    color: RgbaColor,
    stroke_width: f32,
) {
    let dx = end.0 - start.0;
    let dy = end.1 - start.1;
    let len = dx.hypot(dy);
    if len <= 1.0 {
        return;
    }
    let ux = dx / len;
    let uy = dy / len;
    let head_len = (stroke_width * 4.0).max(14.0).min(len * 0.55);
    let head_w = head_len * 0.55;
    let shaft_end = (end.0 - ux * head_len * 0.7, end.1 - uy * head_len * 0.7);

    let paint = solid_paint(color);
    let stroke = Stroke {
        width: stroke_width.max(1.0),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };

    let mut shaft = PathBuilder::new();
    shaft.move_to(start.0, start.1);
    shaft.line_to(shaft_end.0, shaft_end.1);
    if let Some(path) = shaft.finish() {
        pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }

    let base_x = end.0 - ux * head_len;
    let base_y = end.1 - uy * head_len;
    let perp_x = -uy;
    let perp_y = ux;

    let mut head = PathBuilder::new();
    head.move_to(end.0, end.1);
    head.line_to(base_x + perp_x * head_w, base_y + perp_y * head_w);
    head.line_to(base_x - perp_x * head_w, base_y - perp_y * head_w);
    head.close();
    if let Some(path) = head.finish() {
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn apply_beautify(src: &Pixmap, cfg: &BeautifyConfig) -> Result<Pixmap, RasterError> {
    let pad = cfg.padding;
    let out_w = src.width().saturating_add(pad.saturating_mul(2));
    let out_h = src.height().saturating_add(pad.saturating_mul(2));
    let mut canvas = Pixmap::new(out_w, out_h).ok_or(RasterError::PixmapAllocation)?;

    let (c1, c2) = cfg.gradient.colors();
    if let Some(shader) = LinearGradient::new(
        SkPoint::from_xy(0.0, 0.0),
        SkPoint::from_xy(out_w as f32, out_h as f32),
        vec![
            GradientStop::new(0.0, sk_color(c1)),
            GradientStop::new(1.0, sk_color(c2)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        let paint = Paint {
            shader,
            anti_alias: true,
            ..Paint::default()
        };
        if let Some(rect) = SkRect::from_xywh(0.0, 0.0, out_w as f32, out_h as f32) {
            let path = PathBuilder::from_rect(rect);
            canvas.fill_path(
                &path,
                &paint,
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    // Soft multi-layer rounded drop shadow.
    if cfg.shadow_alpha > 0 && cfg.shadow_blur > 0.0 {
        let layers = 8u32;
        let max_spread = cfg.shadow_blur;
        let per_layer_alpha = (cfg.shadow_alpha as f32 / layers as f32).round().max(1.0) as u8;
        let shadow_paint = solid_paint(RgbaColor([0, 0, 0, per_layer_alpha]));
        for i in 1..=layers {
            let t = i as f32 / layers as f32;
            let spread = t * max_spread;
            let sx = pad as f32 - spread * 0.5;
            let sy = pad as f32 + cfg.shadow_offset_y - spread * 0.5;
            let sw = src.width() as f32 + spread;
            let sh = src.height() as f32 + spread;
            if let Some(path) =
                build_rounded_rect_path(sx, sy, sw, sh, cfg.corner_radius + spread * 0.3)
            {
                canvas.fill_path(
                    &path,
                    &shadow_paint,
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
        }
    }

    // Rounded-corner clip mask for the screenshot.
    let mut mask = Mask::new(out_w, out_h).ok_or(RasterError::PixmapAllocation)?;
    if let Some(path) = build_rounded_rect_path(
        pad as f32,
        pad as f32,
        src.width() as f32,
        src.height() as f32,
        cfg.corner_radius,
    ) {
        mask.fill_path(&path, FillRule::Winding, true, Transform::identity());
    }

    canvas.draw_pixmap(
        pad as i32,
        pad as i32,
        src.as_ref(),
        &PixmapPaint::default(),
        Transform::identity(),
        Some(&mask),
    );
    Ok(canvas)
}

/// Renders a base screenshot together with all non-destructive annotations and optional Beautify framing.
pub fn render_document(
    base: &RgbaImage,
    doc: &AnnotationDocument,
) -> Result<RgbaImage, RasterError> {
    let mut working = base.clone();

    // 1. Apply raster effects (pixelate / blur) first.
    for ann in &doc.annotations {
        if let AnnotationKind::BlurRegion {
            rect,
            mode,
            strength,
        } = &ann.kind
        {
            match mode {
                BlurMode::Pixelate => apply_pixelate(&mut working, rect, *strength),
                BlurMode::Blur => apply_box_blur(&mut working, rect, *strength),
            }
        }
    }

    // 2. Render vector annotations onto premultiplied tiny-skia Pixmap.
    let mut pixmap = premultiply_to_pixmap(&working)?;
    let font_bytes = load_default_font_bytes();

    for ann in &doc.annotations {
        match &ann.kind {
            AnnotationKind::Arrow {
                start,
                end,
                color,
                stroke_width,
            } => draw_arrow(
                &mut pixmap,
                (start.x, start.y),
                (end.x, end.y),
                *color,
                *stroke_width,
            ),
            AnnotationKind::Rect {
                rect,
                color,
                stroke_width,
                fill,
                corner_radius,
            } => {
                if let Some(path) =
                    build_rounded_rect_path(rect.x, rect.y, rect.width, rect.height, *corner_radius)
                {
                    if let Some(fill_color) = fill {
                        pixmap.fill_path(
                            &path,
                            &solid_paint(*fill_color),
                            FillRule::Winding,
                            Transform::identity(),
                            None,
                        );
                    }
                    let stroke = Stroke {
                        width: stroke_width.max(1.0),
                        line_join: LineJoin::Round,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(
                        &path,
                        &solid_paint(*color),
                        &stroke,
                        Transform::identity(),
                        None,
                    );
                }
            }
            AnnotationKind::Ellipse {
                rect,
                color,
                stroke_width,
                fill,
            } => {
                if let Some(sk_rect) = SkRect::from_xywh(rect.x, rect.y, rect.width, rect.height) {
                    if let Some(path) = PathBuilder::from_oval(sk_rect) {
                        if let Some(fill_color) = fill {
                            pixmap.fill_path(
                                &path,
                                &solid_paint(*fill_color),
                                FillRule::Winding,
                                Transform::identity(),
                                None,
                            );
                        }
                        let stroke = Stroke {
                            width: stroke_width.max(1.0),
                            ..Stroke::default()
                        };
                        pixmap.stroke_path(
                            &path,
                            &solid_paint(*color),
                            &stroke,
                            Transform::identity(),
                            None,
                        );
                    }
                }
            }
            AnnotationKind::StepNumber {
                center,
                number,
                color,
                radius,
            } => {
                if let Some(path) = PathBuilder::from_circle(center.x, center.y, radius.max(4.0)) {
                    pixmap.fill_path(
                        &path,
                        &solid_paint(*color),
                        FillRule::Winding,
                        Transform::identity(),
                        None,
                    );
                    let ring = Stroke {
                        width: 2.5,
                        ..Stroke::default()
                    };
                    pixmap.stroke_path(
                        &path,
                        &solid_paint(RgbaColor::WHITE),
                        &ring,
                        Transform::identity(),
                        None,
                    );
                }
                draw_text_on_pixmap(
                    &mut pixmap,
                    &number.to_string(),
                    center.x,
                    center.y,
                    TextDrawStyle {
                        font_bytes: font_bytes.as_deref(),
                        font_size: radius * 1.15,
                        color: RgbaColor::WHITE,
                        center_at_origin: true,
                    },
                );
            }
            AnnotationKind::Text {
                pos,
                content,
                color,
                font_size,
            } => {
                draw_text_on_pixmap(
                    &mut pixmap,
                    content,
                    pos.x,
                    pos.y,
                    TextDrawStyle {
                        font_bytes: font_bytes.as_deref(),
                        font_size: *font_size,
                        color: *color,
                        center_at_origin: false,
                    },
                );
            }
            AnnotationKind::BlurRegion { .. } => {}
        }
    }

    // 3. Optional Beautify framing (gradient backdrop, shadow, rounded corners).
    let final_pixmap = if doc.beautify.enabled {
        apply_beautify(&pixmap, &doc.beautify)?
    } else {
        pixmap
    };

    Ok(unpremultiply_from_pixmap(&final_pixmap))
}

pub fn encode_image(
    img: &RgbaImage,
    format: ImageFormat,
    jpeg_quality: u8,
) -> Result<Vec<u8>, RasterError> {
    let (w, h) = img.dimensions();
    let mut buf = Vec::new();
    match format {
        ImageFormat::Png => {
            let encoder = PngEncoder::new(Cursor::new(&mut buf));
            encoder
                .write_image(img.as_raw(), w, h, ColorType::Rgba8.into())
                .map_err(|e| RasterError::ImageEncode(e.to_string()))?;
        }
        ImageFormat::Jpeg => {
            let rgb = image::DynamicImage::ImageRgba8(img.clone()).to_rgb8();
            let encoder =
                JpegEncoder::new_with_quality(Cursor::new(&mut buf), jpeg_quality.clamp(1, 100));
            encoder
                .write_image(rgb.as_raw(), w, h, ColorType::Rgb8.into())
                .map_err(|e| RasterError::ImageEncode(e.to_string()))?;
        }
        ImageFormat::Webp => {
            let encoder = WebPEncoder::new_lossless(Cursor::new(&mut buf));
            encoder
                .write_image(img.as_raw(), w, h, ColorType::Rgba8.into())
                .map_err(|e| RasterError::ImageEncode(e.to_string()))?;
        }
    }
    Ok(buf)
}

pub fn generate_thumbnail_webp(img: &RgbaImage, max_dim: u32) -> Result<Vec<u8>, RasterError> {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 || max_dim == 0 {
        return encode_image(img, ImageFormat::Webp, 80);
    }
    let resized = if w > max_dim || h > max_dim {
        let scale = (max_dim as f32 / w as f32).min(max_dim as f32 / h as f32);
        let tw = ((w as f32 * scale).round() as u32).max(1);
        let th = ((h as f32 * scale).round() as u32).max(1);
        imageops::resize(img, tw, th, FilterType::Triangle)
    } else {
        img.clone()
    };
    encode_image(&resized, ImageFormat::Webp, 80)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotations::{GradientPreset, Point};

    #[test]
    fn empty_document_preserves_image() {
        let base = RgbaImage::from_pixel(64, 48, Rgba([40, 80, 120, 255]));
        let doc = AnnotationDocument::new();
        let out = render_document(&base, &doc).expect("render");
        assert_eq!(out, base);
    }

    #[test]
    fn vector_annotations_modify_target_pixels() {
        let base = RgbaImage::from_pixel(240, 160, Rgba([20, 20, 24, 255]));
        let mut doc = AnnotationDocument::new();
        doc.add_annotation(AnnotationKind::Arrow {
            start: Point::new(10.0, 20.0),
            end: Point::new(100.0, 20.0),
            color: RgbaColor::RED,
            stroke_width: 4.0,
        });
        doc.add_annotation(AnnotationKind::Rect {
            rect: NormRect {
                x: 120.0,
                y: 10.0,
                width: 60.0,
                height: 40.0,
            },
            color: RgbaColor::EMERALD,
            stroke_width: 3.0,
            fill: None,
            corner_radius: 6.0,
        });
        doc.add_annotation(AnnotationKind::Ellipse {
            rect: NormRect {
                x: 10.0,
                y: 60.0,
                width: 60.0,
                height: 40.0,
            },
            color: RgbaColor::SKY,
            stroke_width: 3.0,
            fill: None,
        });
        doc.add_annotation(AnnotationKind::StepNumber {
            center: Point::new(120.0, 90.0),
            number: 1,
            color: RgbaColor::INDIGO,
            radius: 16.0,
        });
        doc.add_annotation(AnnotationKind::Text {
            pos: Point::new(10.0, 120.0),
            content: "RyuCap".to_string(),
            color: RgbaColor::WHITE,
            font_size: 20.0,
        });

        let out = render_document(&base, &doc).expect("render");
        assert_eq!(out.dimensions(), base.dimensions());
        assert_ne!(out.get_pixel(50, 20), base.get_pixel(50, 20)); // Arrow
        assert_ne!(out.get_pixel(150, 10), base.get_pixel(150, 10)); // Rect top edge
        assert_ne!(out.get_pixel(40, 60), base.get_pixel(40, 60)); // Ellipse top edge
        assert_ne!(out.get_pixel(120, 90), base.get_pixel(120, 90)); // StepNumber center
        assert_ne!(out, base);
    }

    #[test]
    fn pixelate_and_blur_modify_only_target_region() {
        let mut base = RgbaImage::new(80, 40);
        for y in 0..40 {
            for x in 0..80 {
                let c = if (x + y) % 2 == 0 {
                    Rgba([255, 255, 255, 255])
                } else {
                    Rgba([0, 0, 0, 255])
                };
                base.put_pixel(x, y, c);
            }
        }

        let mut doc = AnnotationDocument::new();
        doc.add_annotation(AnnotationKind::BlurRegion {
            rect: NormRect {
                x: 4.0,
                y: 4.0,
                width: 24.0,
                height: 24.0,
            },
            mode: BlurMode::Pixelate,
            strength: 8,
        });
        doc.add_annotation(AnnotationKind::BlurRegion {
            rect: NormRect {
                x: 40.0,
                y: 4.0,
                width: 24.0,
                height: 24.0,
            },
            mode: BlurMode::Blur,
            strength: 4,
        });

        let out = render_document(&base, &doc).expect("render");
        // Pixels outside blur regions stay unchanged.
        assert_eq!(out.get_pixel(0, 0), base.get_pixel(0, 0));
        assert_eq!(out.get_pixel(79, 39), base.get_pixel(79, 39));
        // Inside pixelated & blurred regions values are averaged toward gray.
        let p_pix = out.get_pixel(10, 10).0;
        let p_blur = out.get_pixel(50, 15).0;
        assert!(p_pix[0] > 50 && p_pix[0] < 200);
        assert!(p_blur[0] > 50 && p_blur[0] < 200);
    }

    #[test]
    fn beautify_expands_canvas_and_fills_gradient_corner() {
        let base = RgbaImage::from_pixel(100, 60, Rgba([20, 20, 20, 255]));
        let mut doc = AnnotationDocument::new();
        let mut b = doc.beautify.clone();
        b.enabled = true;
        b.padding = 20;
        b.gradient = GradientPreset::Sunset;
        doc.set_beautify(b);

        let out = render_document(&base, &doc).expect("render");
        assert_eq!(out.dimensions(), (140, 100));
        let corner = out.get_pixel(0, 0).0;
        let (c1, _) = GradientPreset::Sunset.colors();
        assert!((corner[0] as i32 - c1.0[0] as i32).abs() <= 4);
        assert!((corner[1] as i32 - c1.0[1] as i32).abs() <= 4);
    }

    #[test]
    fn encode_formats_and_thumbnail_webp() {
        let img = RgbaImage::from_pixel(400, 200, Rgba([12, 120, 220, 255]));

        let png = encode_image(&img, ImageFormat::Png, 90).expect("png");
        assert!(png.starts_with(b"\x89PNG"));

        let jpg = encode_image(&img, ImageFormat::Jpeg, 85).expect("jpg");
        assert!(jpg.starts_with(&[0xFF, 0xD8]));

        let webp = encode_image(&img, ImageFormat::Webp, 90).expect("webp");
        assert!(webp.starts_with(b"RIFF"));

        let thumb = generate_thumbnail_webp(&img, 128).expect("thumb");
        assert!(thumb.starts_with(b"RIFF"));
        let decoded = image::load_from_memory(&thumb).expect("decode thumb");
        assert!(decoded.width() <= 128 && decoded.height() <= 128);
        assert_eq!(decoded.width(), 128);
        assert_eq!(decoded.height(), 64);
    }
}
