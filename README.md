# RyuCap

Cross-platform desktop screenshot, annotation, and multi-cloud storage tool written **100% in native Rust** (no Electron/WebView).

## Development Environment (Docker)

Start the development container and local MinIO S3-compatible server:

```bash
docker compose up -d --build dev
```

Run checks and tests inside the `dev` container:

```bash
docker compose exec -T dev cargo check
docker compose exec -T dev cargo clippy --all-targets -- -D warnings
docker compose exec -T dev cargo test
```

### Local MinIO S3 Console

- **S3 API Endpoint**: `http://localhost:9000` (inside `dev` container: `http://minio:9000`)
- **Web Console**: `http://localhost:9001`
- **Credentials**: `minioadmin` / `minioadmin`
- **Default dev bucket**: `ryucap-dev`

> **Note:** Real GUI rendering, screen capture, system tray icons, OS keychain access, and global hotkeys must be tested on a native desktop OS (Windows, macOS, or Linux with an active X11/Wayland session).

## Release & Packaging

Push a version tag (e.g. `v0.1.0`) or manually trigger the **Release** workflow ([.github/workflows/release.yml](.github/workflows/release.yml)) to build and publish platform assets (currently Linux & Windows; macOS builds will be re-enabled after Linux/Windows verification):

- `ryucap-vX.Y.Z-x86_64-linux.tar.gz` (Linux portable)
- `ryucap_X.Y.Z_amd64.deb` (Debian / Ubuntu package)
- `ryucap-vX.Y.Z-x86_64-setup.exe` (Windows Inno Setup installer)
- `ryucap-vX.Y.Z-x86_64-windows.exe` (Windows standalone portable, static CRT)
- `ryucap-vX.Y.Z-x86_64-windows.zip` (Windows portable zip)
- `SHA256SUMS.txt`

Optimized local release profile (`opt-level = "z"`, `lto = true`, `codegen-units = 1`, `strip = true`, `panic = "abort"`):

```bash
cargo build --release
```

## CLI Smoke Check

```bash
cargo run -- --check
cargo run -- --version
```
