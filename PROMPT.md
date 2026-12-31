Xây dựng ứng dụng desktop đa nền tảng (Windows, macOS, Linux) tên **RyuCap** (package/repo: `ryucap`) — công cụ chụp màn hình, chỉnh sửa ảnh và lưu trữ đa driver viết **100% bằng Rust Native** (không Electron/WebView). Tham chiếu `PLAN.md` nếu có.

## Tiêu chí

* **Nhanh**: Overlay mở < 150ms, chụp thẳng vào RAM, upload nền không chặn UI.
* **Nhỏ**: Release binary < 12 MB (`opt-level = "z"`, `lto = true`, `codegen-units = 1`, `strip = true`, `panic = "abort"`).
* **Nhẹ**: Idle System Tray < 20 MB RAM, 0% CPU.
* **Đẹp**: Custom `egui` Visuals tối giản (Dark/Light, pill toolbar, HiDPI/Retina, Beautify gradient + bo góc + đổ bóng).

## Tech Stack

* GUI/Overlay: `eframe`, `egui`, `egui_extras`
* Capture: `xcap`
* Render/Nén: `tiny-skia`, `image`
* OS: `tray-icon`, `global-hotkey`, `arboard`, `keyring`, `open`
* Storage/Cloud: `opendal` (`services-fs`, `services-s3`, `services-gdrive`, `layers-retry`, `layers-timeout`), `tokio`, `async-trait`, `oauth2`, `reqwest` (`rustls-tls`), `ulid`
* Config/History: `serde`, `toml`, `directories`, `rusqlite` (`bundled`)

## Yêu cầu bắt buộc

1. **Docker Dev**: Tạo `Dockerfile.dev` (Rust + system libs Linux cho `xcap`/`egui`/`tray-icon`, cài `clippy` & `rustfmt`) và `docker-compose.yml` (service `dev` mount source + cache Cargo volumes, và `minio` giả lập S3 cục bộ để test). Ghi chú trong README rằng GUI/capture/tray thật cần test trên OS native.
2. **Storage & Security**:
   * Tạo trait `StorageDriver` bọc OpenDAL (`TimeoutLayer` 30s, `RetryLayer` 3 lần), quản lý đa profile qua `StorageRegistry`. Đặt tên file: `YYYY/MM/{ULID}.{ext}`.
   * Secrets (`access_key`, `secret_key`, `refresh_token`) bắt buộc lưu qua `keyring`, không lưu vào `settings.toml`.
   * S3/R2/MinIO: set `Content-Type` + `Cache-Control`; trả link qua `public_base_url` hoặc `presign_read()`.
   * Google Drive: scope `https://www.googleapis.com/auth/drive.file`, OAuth2 PKCE + loopback `127.0.0.1:0` (`access_type=offline`, `prompt=consent`); khi `make_public`, cấp quyền `anyone/reader` qua Drive API v3 và trả `webViewLink`.
3. **Optimistic UX**: Khi Lưu/Upload → copy ảnh vào clipboard (hoặc lưu backup local), đóng editor ngay, đẩy job vào Tokio queue chạy nền; xong thì tự ghi đè URL vào clipboard và lưu lịch sử SQLite (kèm thumbnail WebP).
4. **Editor**: Vector non-destructive (Undo/Redo): Select/Move, Arrow, Rect, Ellipse, Text, Step Number (1, 2, 3...), Blur/Pixelate, Beautify (padding, gradient, bo góc, bóng). Phím tắt: `Ctrl/Cmd+Z`, `Ctrl/Cmd+Shift+Z`, `Ctrl/Cmd+C`, `Ctrl/Cmd+S`, `Esc`.

## Quy trình triển khai (lần lượt từng Phase)

* **Phase 1**: Scaffold Cargo, Docker dev (`Dockerfile.dev`, `docker-compose.yml` + MinIO), config, keychain, SQLite history, `tray-icon` + `global-hotkey`.
* **Phase 2**: `xcap` capture (HiDPI, đa màn hình) + fullscreen selection overlay (nền mờ, `W × H`, kính lúp pixel).
* **Phase 3**: Annotation model (Undo/Redo), `tiny-skia` rasterizer, editor UI + custom theme Dark/Light.
* **Phase 4**: `StorageDriver` (Local, S3/R2/MinIO, Google Drive), OAuth2 PKCE, upload queue.
* **Phase 5**: Settings UI (CRUD profile, Test Connection, Connect Google Drive), Gallery lịch sử, tối ưu build release.

**Quy tắc kiểm chứng**: Không dùng `todo!()`/`unimplemented!()`. Sau mỗi Phase, chạy `cargo check`, `cargo clippy --all-targets` và `cargo test` trong container `dev`, báo cáo ngắn gọn rồi mới sang Phase tiếp. Bắt đầu ngay **Phase 1**.