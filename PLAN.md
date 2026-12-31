# RyuCap — Plan (100% Rust Native Screenshot Tool)

App chụp màn hình đa nền tảng (Windows, macOS, Linux), chỉnh sửa non-destructive, lưu trữ đa driver (Local, S3/R2/MinIO, Google Drive).

## 1. Mục tiêu

* **Nhanh**: Mở overlay < 150ms, chụp thẳng vào RAM, upload chạy nền.
* **Nhỏ**: Binary release < 12 MB (`opt-level = "z"`, `lto = true`, `codegen-units = 1`, `strip = true`, `panic = "abort"`).
* **Nhẹ**: Idle ở System Tray < 20 MB RAM, 0% CPU (chỉ mở cửa sổ GPU khi dùng).
* **Đẹp**: Custom `egui` Visuals tối giản (Dark/Light, pill toolbar, HiDPI/Retina, Beautify gradient + bo góc + đổ bóng).

## 2. Tech Stack

* **GUI/Overlay**: `eframe`, `egui`, `egui_extras`
* **Capture**: `xcap`
* **Render/Nén ảnh**: `tiny-skia`, `image`
* **OS**: `tray-icon`, `global-hotkey`, `arboard`, `keyring`, `open`
* **Storage/Cloud**: `opendal` (chỉ bật `services-fs`, `services-s3`, `services-gdrive`, `layers-retry`, `layers-timeout`), `tokio`, `async-trait`, `oauth2`, `reqwest` (`rustls-tls`), `ulid`
* **Config/History**: `serde`, `toml`, `directories`, `rusqlite` (`bundled`)

## 3. Yêu cầu kiến trúc & kỹ thuật

* **StorageDriver & Multi-Profile**: Tách config (`settings.toml`) khỏi secrets (OS Keychain qua `keyring`). Mọi OpenDAL `Operator` gắn `TimeoutLayer` (30s) và `RetryLayer` (3 lần). Đặt tên file theo chuẩn `YYYY/MM/{ULID}.{ext}`.
  * **S3/R2/MinIO**: Set `Content-Type` + `Cache-Control`; trả link qua `public_base_url` hoặc `op.presign_read()`.
  * **Google Drive**: Dùng scope `drive.file`, luồng OAuth2 PKCE + loopback `127.0.0.1:0` (`access_type=offline`, `prompt=consent`), lưu `refresh_token` vào `keyring`. Khi `make_public`, set quyền `anyone/reader` qua Drive API v3 và trả `webViewLink`.
* **Optimistic UX**: Khi Lưu/Upload → copy ảnh vào clipboard (hoặc lưu backup local), đóng editor ngay, upload nền qua Tokio queue, xong thì tự ghi đè URL vào clipboard và lưu lịch sử SQLite (kèm thumbnail WebP).
* **Editor**: Non-destructive vector (Undo/Redo), gồm Select/Move, Arrow, Rect, Ellipse, Text, Step Number (1, 2, 3...), Blur/Pixelate, Beautify (padding, gradient, bo góc, bóng). Phím tắt: `Ctrl/Cmd+Z`, `Ctrl/Cmd+Shift+Z`, `Ctrl/Cmd+C`, `Ctrl/Cmd+S`, `Esc`.
* **Docker Dev**: Tạo `Dockerfile.dev` (Rust stable + system libs Linux cho `xcap`/`egui`/`tray-icon`) và `docker-compose.yml` (service `dev` có cache Cargo + `minio` test S3 cục bộ). Test GUI/capture/tray thực tế chạy trên máy native.

## 4. Lộ trình 5 Phase

1. **Phase 1**: Scaffold Cargo, Docker dev (`Dockerfile.dev`, `docker-compose.yml` + MinIO), config, keychain, SQLite history, `tray-icon` + `global-hotkey`.
2. **Phase 2**: Capture engine (`xcap`, HiDPI) + fullscreen selection overlay (làm tối nền, kích thước `W × H`, kính lúp pixel).
3. **Phase 3**: Annotation model (Undo/Redo), rasterizer (`tiny-skia` + `image`), editor UI + custom theme Dark/Light.
4. **Phase 4**: `StorageDriver` (Local, S3/R2/MinIO, Google Drive), OAuth2 PKCE, upload queue bất đồng bộ.
5. **Phase 5**: Màn hình Settings (CRUD profile, Test Connection, Connect Google Drive), Gallery lịch sử, tối ưu build release.