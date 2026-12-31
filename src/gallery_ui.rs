use std::collections::HashMap;
use std::path::PathBuf;

use chrono::{DateTime, Utc};
use eframe::egui::{self, ColorImage, CornerRadius, Stroke, TextureHandle, TextureOptions, Vec2};
use thiserror::Error;

use crate::config::ThemeMode;
use crate::history::{CaptureRecord, HistoryError, HistoryStore, UploadStatus};
use crate::theme::{apply_theme, ResolvedTheme, ThemePalette};
use crate::upload_queue::copy_text_to_clipboard;

const MAX_GALLERY_ITEMS: usize = 200;

#[derive(Debug, Error)]
pub enum GalleryUiError {
    #[error("gallery window error: {0}")]
    Window(String),
    #[error(transparent)]
    History(#[from] HistoryError),
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

pub fn format_timestamp(timestamp_ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(timestamp_ms)
        .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_else(|| "unknown".to_string())
}

pub fn filter_records<'a>(
    records: &'a [CaptureRecord],
    query: &str,
    status: Option<UploadStatus>,
) -> Vec<&'a CaptureRecord> {
    let q = query.trim().to_ascii_lowercase();
    records
        .iter()
        .filter(|rec| {
            if let Some(target_status) = status {
                if rec.status != target_status {
                    return false;
                }
            }
            if q.is_empty() {
                return true;
            }
            rec.remote_key.to_ascii_lowercase().contains(&q)
                || rec.driver_type.to_ascii_lowercase().contains(&q)
                || rec.format.to_ascii_lowercase().contains(&q)
                || rec
                    .url
                    .as_deref()
                    .is_some_and(|u| u.to_ascii_lowercase().contains(&q))
        })
        .collect()
}

struct GalleryApp {
    history_path: PathBuf,
    theme: ResolvedTheme,
    records: Vec<CaptureRecord>,
    textures: HashMap<String, TextureHandle>,
    search_query: String,
    status_filter: Option<UploadStatus>,
    status_msg: Option<(bool, String)>,
}

impl GalleryApp {
    fn new(history_path: PathBuf, theme: ThemeMode) -> Self {
        let mut app = Self {
            history_path,
            theme: ResolvedTheme::resolve(theme),
            records: Vec::new(),
            textures: HashMap::new(),
            search_query: String::new(),
            status_filter: None,
            status_msg: None,
        };
        app.reload();
        app
    }

    fn reload(&mut self) {
        match HistoryStore::open(&self.history_path) {
            Ok(store) => match store.list(MAX_GALLERY_ITEMS, 0) {
                Ok(items) => {
                    self.records = items;
                }
                Err(err) => {
                    self.status_msg = Some((false, format!("Failed to load history: {err}")));
                }
            },
            Err(err) => {
                self.status_msg = Some((false, format!("Failed to open DB: {err}")));
            }
        }
    }

    fn ensure_thumb(
        &mut self,
        ctx: &egui::Context,
        rec: &CaptureRecord,
    ) -> Option<egui::TextureId> {
        if let Some(handle) = self.textures.get(&rec.id) {
            return Some(handle.id());
        }
        let bytes = rec.thumbnail_webp.as_deref()?;
        let decoded = image::load_from_memory(bytes).ok()?.to_rgba8();
        let (w, h) = decoded.dimensions();
        let color_img =
            ColorImage::from_rgba_unmultiplied([w as usize, h as usize], decoded.as_raw());
        let handle = ctx.load_texture(
            format!("thumb_{}", rec.id),
            color_img,
            TextureOptions::LINEAR,
        );
        let id = handle.id();
        self.textures.insert(rec.id.clone(), handle);
        Some(id)
    }

    fn delete_record(&mut self, id: &str) {
        match HistoryStore::open(&self.history_path) {
            Ok(store) => match store.delete(id) {
                Ok(_) => {
                    self.records.retain(|r| r.id != id);
                    self.textures.remove(id);
                    self.status_msg = Some((true, "Entry deleted".to_string()));
                }
                Err(err) => {
                    self.status_msg = Some((false, format!("Delete failed: {err}")));
                }
            },
            Err(err) => {
                self.status_msg = Some((false, format!("DB error: {err}")));
            }
        }
    }

    fn status_badge_color(palette: &ThemePalette, status: UploadStatus) -> egui::Color32 {
        match status {
            UploadStatus::Uploaded => palette.success,
            UploadStatus::Pending => palette.accent,
            UploadStatus::Failed => palette.danger,
        }
    }
}

impl eframe::App for GalleryApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let palette = apply_theme(ctx, self.theme);

        egui::TopBottomPanel::top("gallery_header")
            .frame(
                egui::Frame::NONE
                    .fill(palette.bg_surface)
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .stroke(Stroke::new(1.0_f32, palette.border)),
            )
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.strong("RyuCap History");
                    ui.separator();
                    ui.add(
                        egui::TextEdit::singleline(&mut self.search_query)
                            .hint_text("Search key, URL, driver...")
                            .desired_width(220.0),
                    );
                    ui.selectable_value(&mut self.status_filter, None, "All");
                    ui.selectable_value(
                        &mut self.status_filter,
                        Some(UploadStatus::Uploaded),
                        "Uploaded",
                    );
                    ui.selectable_value(
                        &mut self.status_filter,
                        Some(UploadStatus::Pending),
                        "Pending",
                    );
                    ui.selectable_value(
                        &mut self.status_filter,
                        Some(UploadStatus::Failed),
                        "Failed",
                    );
                    if ui.button("Refresh").clicked() {
                        self.reload();
                    }
                    ui.label(
                        egui::RichText::new(format!("{} items", self.records.len()))
                            .color(palette.text_muted),
                    );
                });
                if let Some((ok, ref msg)) = self.status_msg {
                    ui.colored_label(if ok { palette.success } else { palette.danger }, msg);
                }
            });

        egui::CentralPanel::default()
            .frame(
                egui::Frame::NONE
                    .fill(palette.bg_canvas)
                    .inner_margin(egui::Margin::same(14)),
            )
            .show(ctx, |ui| {
                let filtered_ids: Vec<CaptureRecord> =
                    filter_records(&self.records, &self.search_query, self.status_filter)
                        .into_iter()
                        .cloned()
                        .collect();

                if filtered_ids.is_empty() {
                    ui.centered_and_justified(|ui| {
                        ui.label(
                            egui::RichText::new("No captures match the current filter.")
                                .color(palette.text_muted),
                        );
                    });
                    return;
                }

                let mut copy_url_req: Option<String> = None;
                let mut open_req: Option<String> = None;
                let mut delete_req: Option<String> = None;

                let card_w = 240.0;
                let cols = ((ui.available_width() / (card_w + 12.0)).floor() as usize).max(1);

                egui::ScrollArea::vertical().show(ui, |ui| {
                    for chunk in filtered_ids.chunks(cols) {
                        ui.horizontal(|ui| {
                            for rec in chunk {
                                let thumb_id = self.ensure_thumb(ctx, rec);
                                egui::Frame::NONE
                                    .fill(palette.bg_surface)
                                    .corner_radius(CornerRadius::same(10))
                                    .stroke(Stroke::new(1.0_f32, palette.border))
                                    .inner_margin(egui::Margin::same(10))
                                    .show(ui, |ui| {
                                        ui.set_width(card_w - 20.0);

                                        if let Some(tid) = thumb_id {
                                            ui.add(
                                                egui::Image::new((
                                                    tid,
                                                    Vec2::new(card_w - 24.0, 128.0),
                                                ))
                                                .corner_radius(CornerRadius::same(6)),
                                            );
                                        } else {
                                            let (rect, _) = ui.allocate_exact_size(
                                                Vec2::new(card_w - 24.0, 128.0),
                                                egui::Sense::hover(),
                                            );
                                            ui.painter().rect_filled(
                                                rect,
                                                CornerRadius::same(6),
                                                palette.bg_pill,
                                            );
                                            ui.painter().text(
                                                rect.center(),
                                                egui::Align2::CENTER_CENTER,
                                                "No preview",
                                                egui::FontId::proportional(12.0),
                                                palette.text_muted,
                                            );
                                        }

                                        ui.add_space(6.0);
                                        ui.horizontal(|ui| {
                                            ui.colored_label(
                                                Self::status_badge_color(&palette, rec.status),
                                                rec.status.as_str().to_uppercase(),
                                            );
                                            ui.label(
                                                egui::RichText::new(&rec.driver_type)
                                                    .color(palette.text_muted)
                                                    .small(),
                                            );
                                        });
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{}×{} · {} · {}",
                                                rec.width,
                                                rec.height,
                                                format_bytes(rec.size_bytes),
                                                rec.format.to_uppercase()
                                            ))
                                            .small(),
                                        );
                                        ui.label(
                                            egui::RichText::new(format_timestamp(rec.created_at))
                                                .color(palette.text_muted)
                                                .small(),
                                        );

                                        ui.add_space(4.0);
                                        ui.horizontal(|ui| {
                                            if let Some(ref url) = rec.url {
                                                if ui.small_button("Copy URL").clicked() {
                                                    copy_url_req = Some(url.clone());
                                                }
                                                if ui.small_button("Open").clicked() {
                                                    open_req = Some(url.clone());
                                                }
                                            } else if let Some(ref path) = rec.local_path {
                                                if ui.small_button("Open").clicked() {
                                                    open_req = Some(path.clone());
                                                }
                                            }
                                            if ui.small_button("Delete").clicked() {
                                                delete_req = Some(rec.id.clone());
                                            }
                                        });
                                    });
                            }
                        });
                        ui.add_space(10.0);
                    }
                });

                if let Some(url) = copy_url_req {
                    match copy_text_to_clipboard(&url) {
                        Ok(()) => {
                            self.status_msg = Some((true, "URL copied to clipboard".to_string()))
                        }
                        Err(err) => {
                            self.status_msg = Some((false, format!("Clipboard error: {err}")))
                        }
                    }
                }
                if let Some(target) = open_req {
                    if let Err(err) = open::that(&target) {
                        self.status_msg = Some((false, format!("Failed to open: {err}")));
                    }
                }
                if let Some(id) = delete_req {
                    self.delete_record(&id);
                }
            });
    }
}

pub fn run_gallery_window(history_path: PathBuf, theme: ThemeMode) -> Result<(), GalleryUiError> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RyuCap History")
            .with_icon(std::sync::Arc::new(crate::tray::app_window_icon()))
            .with_inner_size(Vec2::new(820.0, 580.0)),
        ..Default::default()
    };

    eframe::run_native(
        "RyuCap History",
        options,
        Box::new(move |_cc| Ok(Box::new(GalleryApp::new(history_path, theme)))),
    )
    .map_err(|e| GalleryUiError::Window(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(id: &str, key: &str, url: Option<&str>, status: UploadStatus) -> CaptureRecord {
        CaptureRecord {
            id: id.to_string(),
            created_at: 1_798_693_200_000,
            profile_id: "p1".to_string(),
            driver_type: if key.contains("s3") { "s3" } else { "local" }.to_string(),
            remote_key: key.to_string(),
            url: url.map(|s| s.to_string()),
            local_path: None,
            width: 1280,
            height: 720,
            size_bytes: 2048,
            format: "png".to_string(),
            status,
            error_message: None,
            thumbnail_webp: None,
        }
    }

    #[test]
    fn format_bytes_and_timestamp() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_bytes(3 * 1024 * 1024), "3.0 MB");
        assert_eq!(format_timestamp(1_798_693_200_000), "2026-12-31 05:00");
    }

    #[test]
    fn filter_records_by_query_and_status() {
        let records = vec![
            rec(
                "1",
                "2026/12/local.png",
                Some("file:///a.png"),
                UploadStatus::Uploaded,
            ),
            rec(
                "2",
                "2026/12/s3_shot.png",
                Some("https://cdn.example.com/2.png"),
                UploadStatus::Uploaded,
            ),
            rec("3", "2026/12/s3_fail.png", None, UploadStatus::Failed),
        ];

        assert_eq!(filter_records(&records, "", None).len(), 3);
        assert_eq!(
            filter_records(&records, "", Some(UploadStatus::Uploaded)).len(),
            2
        );
        assert_eq!(
            filter_records(&records, "", Some(UploadStatus::Failed)).len(),
            1
        );
        assert_eq!(filter_records(&records, "cdn.example", None).len(), 1);
        assert_eq!(
            filter_records(&records, "s3", Some(UploadStatus::Uploaded)).len(),
            1
        );
    }
}
