# HikView

Lightweight Multi-NVR Live & Playback Desktop Viewer for Hikvision devices over LAN/VPN, built in Rust with `eframe`/`egui` (`glow`) and `libmpv`.

> **Design goals:** 24/7 stability, low CPU/RAM footprint, zero transcoding, hardware-accelerated decoding via `libmpv`, and independent encrypted credential storage without mandatory OS keyring or external servers.

---

## Features

### Implemented (P0 / G0–G3)
- **Multi-NVR Management & Discovery**
  - Add, edit, delete, and test connections to multiple Hikvision NVRs.
  - ISAPI HTTP Digest camera discovery (`/ISAPI/ContentMgmt/InputProxy/channels` & `/ISAPI/Streaming/channels` with partial-permission fallback) and manual channel entry.
  - Identity-preserving Camera Registry reconciliation and offline-first Device Tree + Device Management table.
- **Custom Live Views (`1 / 4 / 9 / 16` Grid)**
  - Mix cameras from any NVR into saved Views; auto-load a configured default View (or first saved View) on startup.
  - Drag-and-drop cameras from the Device Tree directly into Live View tiles, swap tiles via drag-and-drop, and save or discard layout changes.
  - Double-click or click **Full** for single-tile fullscreen; adaptive `Main`/`Sub` stream switching, bounded reconnect with backoff, and per-stream diagnostics.
- **Single-Camera Playback**
  - Launch Playback directly from a Saved View tile.
  - Recording-day calendar, 24-hour local-day timeline (DST-aware), ISAPI recording search with pagination, and debounced seek.
  - Clean Live ↔ Playback transitions that restore the previous View and tile layout.
- **Security, Storage & Localization**
  - Local SQLite (`rusqlite` bundled, WAL mode, versioned migrations) with **AES-256-GCM** credential encryption (`master.key`).
  - Dark UI theme with English (`language/en.json`) and Vietnamese (`language/vi.json`) localization.

### Roadmap (P1 / P2)
- **P1:** 4-camera synchronized playback, clip export (remux), auto-rotate views, kiosk mode, Secure Mode (Master Password with Argon2id).
- **P2:** 9/16-camera playback, PTZ control, multi-monitor support, Android TV.

**Target desktop platforms:** Windows x64 and macOS (ARM64 / x64).

---

## Tech Stack

| Component | Choice |
|---|---|
| Language | Rust (edition 2024, toolchain `1.100.1`) |
| GUI | `eframe` / `egui` (`0.38.0`, `glow` OpenGL backend) |
| Video | `libmpv` (dynamic FFI via `libloading`) |
| Protocols | RTSP (TCP default) & ISAPI HTTP Digest |
| Async / HTTP / XML | `tokio`, `reqwest` (`rustls-tls`), `quick-xml` |
| Storage | SQLite (`rusqlite` bundled, WAL, versioned SQL migrations) |
| Security | `aes-gcm`, `argon2`, `secrecy`, `zeroize` |

---

## Build & Run

### 1. Rust Toolchain
- Install Rust via [rustup](https://rustup.rs/).
- [rust-toolchain.toml](./rust-toolchain.toml) pins Rust `1.100.1` with `rustfmt` and `clippy` (on Windows, use `x86_64-pc-windows-msvc`).

### 2. Native `libmpv` & Platform Commands

#### Windows (x64)
`libs/libmpv-2.7z` is included in the repository. [build.ps1](./build.ps1) automatically extracts `libmpv-2.dll` (via `7z` or Windows `tar`) and stages it alongside the built binaries and `dist\windows-x64\`.

```powershell
# Format check, check, clippy (-D warnings), unit/integration tests, and build
.\build.ps1 -Check

# Build release and package into dist\windows-x64\
.\build.ps1 -Check -Release -Package

# Run the main application
.\build.ps1 -Run

# Run the G0 RTSP multi-stream POC
.\build.ps1 -RunExample media_poc
```

You can override the `libmpv` directory with `-MpvDir <path>` or `$env:MPV_LIB_DIR`.

#### macOS (ARM64 / x64)
```sh
brew install mpv
```
Ensure `libmpv` headers and dynamic library are discoverable by the linker (e.g. `/opt/homebrew/lib` on Apple Silicon or `/usr/local/lib` on Intel), then run standard Cargo commands:

```sh
cargo fmt --all -- --check
cargo check --all-targets --locked
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --release --locked
```

---

## Runtime Configuration

### `config.ini`
Place `config.ini` next to `hikview.exe` (automatically staged by `build.ps1`):

```ini
[logging]
# Set debug=true to attach/open a Windows console window; debug=false hides the console
debug=false
level=hikview=debug,warn
file=hikview.log
```

The `RUST_LOG` environment variable overrides `level` when set.

### `config_poc.ini`
Used by `examples/media_poc.rs` to define stream profiles (`[profile.sub_16]`, `[profile.sub_4]`, `[profile.main_4]`, `[profile.main_1]`, etc.) without committing NVR passwords.

---

## Documentation

- [AGENTS.md](./AGENTS.md) — Engineering rules, module layout, and delivery gates
- [docs/architecture.md](./docs/architecture.md) — Module boundaries, threading, GL context, and security architecture
- [docs/decisions.md](./docs/decisions.md) — Architecture Decision Records (ADRs)
- [docs/progress.md](./docs/progress.md) — Delivery gates (`G0`–`G4`) and status log
- [docs/benchmark.md](./docs/benchmark.md) — POC targets, measurement protocol, and benchmark logs

---

## Security & Privacy

- NVR credentials are encrypted at rest with **AES-256-GCM** using an application-managed 256-bit DEK (`master.key`).
- Runtime databases (`hikview.db`), `master.key`, backups, and log files must never be committed to git or included in release archives.

---

## License

HikView is licensed under the **MIT License**. See [LICENSE](./LICENSE) for the full license text.

### Third-Party Notices
HikView dynamically loads `libmpv` / FFmpeg at runtime (`libmpv-2.dll` on Windows, `libmpv.2.dylib` on macOS). See [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md) for third-party licensing and binary distribution compliance details.

---

## Author

- **Nguyễn Ngọc Tú**
- Email: <ngoctuct@gmail.com>
- GitHub: <https://github.com/nntu/HIKView>
