use image::imageops::{self, FilterType};
use image::{Rgba, RgbaImage};
use thiserror::Error;
use xcap::Monitor;

const MAGNIFIER_PAD_PIXEL: Rgba<u8> = Rgba([18, 18, 22, 255]);

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("screen capture error: {0}")]
    XCap(String),
    #[error("no monitors detected")]
    NoMonitors,
    #[error("invalid capture region x={x}, y={y}, width={width}, height={height}")]
    InvalidRegion {
        x: u32,
        y: u32,
        width: u32,
        height: u32,
    },
    #[error("failed to stitch multi-monitor frame: {0}")]
    Stitching(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct MonitorInfo {
    pub id: u32,
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f32,
    pub is_primary: bool,
}

fn sanitize_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn monitor_info_from_xcap(monitor: &Monitor) -> Result<MonitorInfo, CaptureError> {
    let map_err = |e: xcap::XCapError| CaptureError::XCap(e.to_string());
    Ok(MonitorInfo {
        id: monitor.id().map_err(map_err)?,
        name: monitor.name().map_err(map_err)?,
        x: monitor.x().map_err(map_err)?,
        y: monitor.y().map_err(map_err)?,
        width: monitor.width().map_err(map_err)?,
        height: monitor.height().map_err(map_err)?,
        scale_factor: sanitize_scale(monitor.scale_factor().map_err(map_err)?),
        is_primary: monitor.is_primary().map_err(map_err)?,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl PixelRect {
    /// Normalizes two corner points (in any drag direction), clamps to `[0, bounds]`,
    /// and returns `None` if the resulting width or height is zero.
    pub fn from_points(
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        bounds_w: u32,
        bounds_h: u32,
    ) -> Option<Self> {
        if bounds_w == 0 || bounds_h == 0 {
            return None;
        }
        let max_x = bounds_w as f32;
        let max_y = bounds_h as f32;

        let min_x = x0.min(x1).clamp(0.0, max_x).floor() as u32;
        let min_y = y0.min(y1).clamp(0.0, max_y).floor() as u32;
        let end_x = x0.max(x1).clamp(0.0, max_x).ceil() as u32;
        let end_y = y0.max(y1).clamp(0.0, max_y).ceil() as u32;

        let width = end_x.saturating_sub(min_x);
        let height = end_y.saturating_sub(min_y);
        if width == 0 || height == 0 {
            return None;
        }

        Some(Self {
            x: min_x,
            y: min_y,
            width,
            height,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VirtualDesktopBounds {
    pub min_x: i32,
    pub min_y: i32,
    pub width: u32,
    pub height: u32,
    pub max_scale: f32,
}

#[derive(Debug, Clone)]
pub struct CapturedFrame {
    pub image: RgbaImage,
    pub logical_origin: (i32, i32),
    pub logical_size: (u32, u32),
    pub scale_factor: f32,
    pub monitors: Vec<MonitorInfo>,
}

impl CapturedFrame {
    pub fn pixel_size(&self) -> (u32, u32) {
        self.image.dimensions()
    }

    pub fn logical_to_pixel(&self, lx: f32, ly: f32) -> (u32, u32) {
        let (pw, ph) = self.pixel_size();
        if pw == 0 || ph == 0 || self.logical_size.0 == 0 || self.logical_size.1 == 0 {
            return (0, 0);
        }
        let sx = pw as f32 / self.logical_size.0 as f32;
        let sy = ph as f32 / self.logical_size.1 as f32;
        let px = (lx * sx).round().clamp(0.0, (pw - 1) as f32) as u32;
        let py = (ly * sy).round().clamp(0.0, (ph - 1) as f32) as u32;
        (px, py)
    }

    pub fn crop_pixels(&self, rect: PixelRect) -> Result<RgbaImage, CaptureError> {
        let (pw, ph) = self.pixel_size();
        if rect.width == 0
            || rect.height == 0
            || rect.x.checked_add(rect.width).is_none_or(|end| end > pw)
            || rect.y.checked_add(rect.height).is_none_or(|end| end > ph)
        {
            return Err(CaptureError::InvalidRegion {
                x: rect.x,
                y: rect.y,
                width: rect.width,
                height: rect.height,
            });
        }
        Ok(imageops::crop_imm(&self.image, rect.x, rect.y, rect.width, rect.height).to_image())
    }

    pub fn crop_logical(
        &self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
    ) -> Result<RgbaImage, CaptureError> {
        let (pw, ph) = self.pixel_size();
        if self.logical_size.0 == 0 || self.logical_size.1 == 0 {
            return Err(CaptureError::InvalidRegion {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            });
        }
        let sx = pw as f32 / self.logical_size.0 as f32;
        let sy = ph as f32 / self.logical_size.1 as f32;
        let rect = PixelRect::from_points(x0 * sx, y0 * sy, x1 * sx, y1 * sy, pw, ph).ok_or(
            CaptureError::InvalidRegion {
                x: x0.max(0.0) as u32,
                y: y0.max(0.0) as u32,
                width: 0,
                height: 0,
            },
        )?;
        self.crop_pixels(rect)
    }

    pub fn sample_pixel(&self, px: u32, py: u32) -> Option<[u8; 4]> {
        let (pw, ph) = self.pixel_size();
        if px >= pw || py >= ph {
            return None;
        }
        Some(self.image.get_pixel(px, py).0)
    }

    /// Extracts a `(2 * radius + 1) x (2 * radius + 1)` patch centered at `(center_px, center_py)`.
    /// Pixels outside the image bounds are padded with a dark neutral color.
    pub fn extract_magnifier_patch(
        &self,
        center_px: u32,
        center_py: u32,
        radius: u32,
    ) -> RgbaImage {
        let side = radius.saturating_mul(2).saturating_add(1);
        let mut patch = RgbaImage::from_pixel(side, side, MAGNIFIER_PAD_PIXEL);
        let (pw, ph) = self.pixel_size();
        let cx = center_px as i64;
        let cy = center_py as i64;
        let r = radius as i64;

        for dy in -r..=r {
            let sy = cy + dy;
            if sy < 0 || sy >= ph as i64 {
                continue;
            }
            for dx in -r..=r {
                let sx = cx + dx;
                if sx < 0 || sx >= pw as i64 {
                    continue;
                }
                let pixel = *self.image.get_pixel(sx as u32, sy as u32);
                patch.put_pixel((dx + r) as u32, (dy + r) as u32, pixel);
            }
        }
        patch
    }
}

pub fn compute_virtual_bounds(
    monitors: &[MonitorInfo],
) -> Result<VirtualDesktopBounds, CaptureError> {
    if monitors.is_empty() {
        return Err(CaptureError::NoMonitors);
    }

    let mut min_x = i32::MAX;
    let mut min_y = i32::MAX;
    let mut max_x = i32::MIN;
    let mut max_y = i32::MIN;
    let mut max_scale = 1.0f32;

    for m in monitors {
        min_x = min_x.min(m.x);
        min_y = min_y.min(m.y);
        let right = m
            .x
            .checked_add(m.width as i32)
            .ok_or_else(|| CaptureError::Stitching("monitor right edge overflow".to_string()))?;
        let bottom = m
            .y
            .checked_add(m.height as i32)
            .ok_or_else(|| CaptureError::Stitching("monitor bottom edge overflow".to_string()))?;
        max_x = max_x.max(right);
        max_y = max_y.max(bottom);
        max_scale = max_scale.max(sanitize_scale(m.scale_factor));
    }

    let width = (max_x - min_x).max(0) as u32;
    let height = (max_y - min_y).max(0) as u32;
    if width == 0 || height == 0 {
        return Err(CaptureError::Stitching(
            "virtual desktop bounds have zero area".to_string(),
        ));
    }

    Ok(VirtualDesktopBounds {
        min_x,
        min_y,
        width,
        height,
        max_scale,
    })
}

pub fn stitch_monitors(
    mut entries: Vec<(MonitorInfo, RgbaImage)>,
) -> Result<CapturedFrame, CaptureError> {
    if entries.is_empty() {
        return Err(CaptureError::NoMonitors);
    }

    // Single monitor fast path: move image directly with zero extra copy.
    if entries.len() == 1 {
        let (info, image) = entries.remove(0);
        let scale = sanitize_scale(info.scale_factor);
        let logical_size = (info.width, info.height);
        let logical_origin = (info.x, info.y);
        return Ok(CapturedFrame {
            image,
            logical_origin,
            logical_size,
            scale_factor: scale,
            monitors: vec![info],
        });
    }

    let monitors: Vec<MonitorInfo> = entries.iter().map(|(info, _)| info.clone()).collect();
    let bounds = compute_virtual_bounds(&monitors)?;

    let canvas_w = ((bounds.width as f32) * bounds.max_scale).round().max(1.0) as u32;
    let canvas_h = ((bounds.height as f32) * bounds.max_scale).round().max(1.0) as u32;
    let mut canvas = RgbaImage::from_pixel(canvas_w, canvas_h, Rgba([0, 0, 0, 255]));

    for (info, img) in entries {
        let offset_x = ((info.x - bounds.min_x) as f32 * bounds.max_scale).round() as i64;
        let offset_y = ((info.y - bounds.min_y) as f32 * bounds.max_scale).round() as i64;
        let target_w = ((info.width as f32) * bounds.max_scale).round().max(1.0) as u32;
        let target_h = ((info.height as f32) * bounds.max_scale).round().max(1.0) as u32;

        let prepared = if img.width() == target_w && img.height() == target_h {
            img
        } else {
            imageops::resize(&img, target_w, target_h, FilterType::Triangle)
        };

        let max_blit_x = offset_x.max(0) as u32;
        let max_blit_y = offset_y.max(0) as u32;
        if max_blit_x >= canvas_w || max_blit_y >= canvas_h {
            continue;
        }
        let copy_w = prepared.width().min(canvas_w - max_blit_x);
        let copy_h = prepared.height().min(canvas_h - max_blit_y);
        if copy_w == prepared.width() && copy_h == prepared.height() {
            imageops::replace(&mut canvas, &prepared, offset_x, offset_y);
        } else {
            let sub = imageops::crop_imm(&prepared, 0, 0, copy_w, copy_h).to_image();
            imageops::replace(&mut canvas, &sub, offset_x, offset_y);
        }
    }

    Ok(CapturedFrame {
        image: canvas,
        logical_origin: (bounds.min_x, bounds.min_y),
        logical_size: (bounds.width, bounds.height),
        scale_factor: bounds.max_scale,
        monitors,
    })
}

pub fn list_monitors() -> Result<Vec<MonitorInfo>, CaptureError> {
    let monitors = Monitor::all().map_err(|e| CaptureError::XCap(e.to_string()))?;
    let mut infos = Vec::with_capacity(monitors.len());
    for monitor in &monitors {
        infos.push(monitor_info_from_xcap(monitor)?);
    }
    Ok(infos)
}

pub fn capture_primary() -> Result<CapturedFrame, CaptureError> {
    let monitors = Monitor::all().map_err(|e| CaptureError::XCap(e.to_string()))?;
    if monitors.is_empty() {
        return Err(CaptureError::NoMonitors);
    }

    let mut chosen_index = 0usize;
    for (idx, monitor) in monitors.iter().enumerate() {
        if monitor.is_primary().unwrap_or(false) {
            chosen_index = idx;
            break;
        }
    }

    let monitor = &monitors[chosen_index];
    let info = monitor_info_from_xcap(monitor)?;
    let image = monitor
        .capture_image()
        .map_err(|e| CaptureError::XCap(e.to_string()))?;
    stitch_monitors(vec![(info, image)])
}

pub fn capture_monitor(monitor_id: u32) -> Result<CapturedFrame, CaptureError> {
    let monitors = Monitor::all().map_err(|e| CaptureError::XCap(e.to_string()))?;
    for monitor in &monitors {
        if monitor
            .id()
            .map_err(|e| CaptureError::XCap(e.to_string()))?
            == monitor_id
        {
            let info = monitor_info_from_xcap(monitor)?;
            let image = monitor
                .capture_image()
                .map_err(|e| CaptureError::XCap(e.to_string()))?;
            return stitch_monitors(vec![(info, image)]);
        }
    }
    Err(CaptureError::XCap(format!(
        "monitor id {monitor_id} not found"
    )))
}

pub fn capture_all_monitors() -> Result<CapturedFrame, CaptureError> {
    let monitors = Monitor::all().map_err(|e| CaptureError::XCap(e.to_string()))?;
    if monitors.is_empty() {
        return Err(CaptureError::NoMonitors);
    }

    let mut entries = Vec::with_capacity(monitors.len());
    for monitor in &monitors {
        let info = monitor_info_from_xcap(monitor)?;
        let image = monitor
            .capture_image()
            .map_err(|e| CaptureError::XCap(e.to_string()))?;
        entries.push((info, image));
    }
    stitch_monitors(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(id: u32, x: i32, y: i32, w: u32, h: u32, scale: f32, primary: bool) -> MonitorInfo {
        MonitorInfo {
            id,
            name: format!("Display-{id}"),
            x,
            y,
            width: w,
            height: h,
            scale_factor: scale,
            is_primary: primary,
        }
    }

    #[test]
    fn virtual_bounds_handles_empty_single_and_negative_offsets() {
        assert!(matches!(
            compute_virtual_bounds(&[]),
            Err(CaptureError::NoMonitors)
        ));

        let single = vec![mon(1, 0, 0, 1440, 900, 2.0, true)];
        let b1 = compute_virtual_bounds(&single).expect("single bounds");
        assert_eq!(
            b1,
            VirtualDesktopBounds {
                min_x: 0,
                min_y: 0,
                width: 1440,
                height: 900,
                max_scale: 2.0,
            }
        );

        let dual = vec![
            mon(1, -1920, -100, 1920, 1080, 1.0, false),
            mon(2, 0, 0, 1440, 900, 2.0, true),
        ];
        let b2 = compute_virtual_bounds(&dual).expect("dual bounds");
        assert_eq!(b2.min_x, -1920);
        assert_eq!(b2.min_y, -100);
        assert_eq!(b2.width, 3360);
        assert_eq!(b2.height, 1080);
        assert_eq!(b2.max_scale, 2.0);
    }

    #[test]
    fn stitch_single_monitor_is_zero_copy() {
        let info = mon(1, 10, 20, 100, 80, 2.0, true);
        let img = RgbaImage::from_pixel(200, 160, Rgba([10, 20, 30, 255]));
        let ptr_before = img.as_raw().as_ptr();

        let frame = stitch_monitors(vec![(info.clone(), img)]).expect("stitch single");
        assert_eq!(frame.image.as_raw().as_ptr(), ptr_before);
        assert_eq!(frame.logical_origin, (10, 20));
        assert_eq!(frame.logical_size, (100, 80));
        assert_eq!(frame.scale_factor, 2.0);
        assert_eq!(frame.monitors, vec![info]);
    }

    #[test]
    fn stitch_dual_mixed_hidpi_monitors() {
        // Left monitor: 1x logical 100x100 (100x100 px), red.
        // Right monitor: 2x logical 100x100 (200x200 px), blue.
        let left = mon(1, -100, 0, 100, 100, 1.0, false);
        let right = mon(2, 0, 0, 100, 100, 2.0, true);
        let left_img = RgbaImage::from_pixel(100, 100, Rgba([255, 0, 0, 255]));
        let right_img = RgbaImage::from_pixel(200, 200, Rgba([0, 0, 255, 255]));

        let frame = stitch_monitors(vec![(left, left_img), (right, right_img)]).expect("stitch");
        assert_eq!(frame.logical_origin, (-100, 0));
        assert_eq!(frame.logical_size, (200, 100));
        assert_eq!(frame.scale_factor, 2.0);
        assert_eq!(frame.pixel_size(), (400, 200));

        assert_eq!(frame.sample_pixel(50, 50), Some([255, 0, 0, 255]));
        assert_eq!(frame.sample_pixel(300, 100), Some([0, 0, 255, 255]));
    }

    #[test]
    fn pixel_rect_normalizes_clamps_and_rejects_empty() {
        assert_eq!(
            PixelRect::from_points(10.0, 10.0, 10.0, 50.0, 100, 100),
            None
        );
        assert_eq!(PixelRect::from_points(0.0, 0.0, 10.0, 10.0, 0, 100), None);

        let fwd = PixelRect::from_points(10.2, 20.8, 50.1, 60.2, 100, 100).expect("fwd");
        assert_eq!(
            fwd,
            PixelRect {
                x: 10,
                y: 20,
                width: 41,
                height: 41
            }
        );

        let rev = PixelRect::from_points(80.0, 90.0, -15.0, 10.0, 100, 100).expect("rev");
        assert_eq!(
            rev,
            PixelRect {
                x: 0,
                y: 10,
                width: 80,
                height: 80
            }
        );
    }

    #[test]
    fn crop_logical_hidpi_uses_physical_pixels() {
        let info = mon(1, 0, 0, 200, 100, 2.0, true);
        let mut img = RgbaImage::from_pixel(400, 200, Rgba([0, 0, 0, 255]));
        // Paint target physical region (100..200, 40..100) green.
        for y in 40..100 {
            for x in 100..200 {
                img.put_pixel(x, y, Rgba([0, 255, 0, 255]));
            }
        }
        let frame = stitch_monitors(vec![(info, img)]).expect("frame");
        let cropped = frame.crop_logical(50.0, 20.0, 100.0, 50.0).expect("crop");
        assert_eq!(cropped.dimensions(), (100, 60));
        assert_eq!(cropped.get_pixel(0, 0).0, [0, 255, 0, 255]);
        assert_eq!(cropped.get_pixel(99, 59).0, [0, 255, 0, 255]);
    }

    #[test]
    fn magnifier_patch_center_and_corner_padding() {
        let info = mon(1, 0, 0, 10, 10, 1.0, true);
        let mut img = RgbaImage::from_pixel(10, 10, Rgba([100, 150, 200, 255]));
        img.put_pixel(0, 0, Rgba([255, 10, 20, 255]));
        let frame = stitch_monitors(vec![(info, img)]).expect("frame");

        let center_patch = frame.extract_magnifier_patch(5, 5, 2);
        assert_eq!(center_patch.dimensions(), (5, 5));
        assert_eq!(center_patch.get_pixel(2, 2).0, [100, 150, 200, 255]);

        let corner_patch = frame.extract_magnifier_patch(0, 0, 2);
        assert_eq!(corner_patch.dimensions(), (5, 5));
        assert_eq!(corner_patch.get_pixel(0, 0), &MAGNIFIER_PAD_PIXEL);
        assert_eq!(corner_patch.get_pixel(2, 2).0, [255, 10, 20, 255]);
        assert_eq!(corner_patch.get_pixel(3, 3).0, [100, 150, 200, 255]);
    }
}
