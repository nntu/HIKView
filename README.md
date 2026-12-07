# HikView

Lightweight Multi-NVR Live & Playback Desktop Viewer for Hikvision devices over LAN/VPN, built in Rust with `eframe`/`egui` (`glow`) and `libmpv`.

> **Design goal:** 24/7 stability, low CPU/RAM footprint, zero transcoding, and independent encrypted credential storage without mandatory OS Keyring or external servers.

---

## Scope

- **P0 (MVP):**
  - Multi-NVR CRUD, connection/auth testing, ISAPI camera discovery, cached Camera Registry, manual channel entry, offline-first Device Tree.
  - Custom Views (`1 / 4 / 9 / 16` grid), cameras from any NVR, drag/drop/swap/resize/duplicate, persistent Views, fullscreen, adaptive `Main/Sub` streams, bounded reconnect.
  - Single-camera Playback from Saved Views, calendar with recording days, 24h local-day timeline (DST-aware), ISAPI search & seek.
- **P1 (Post-MVP):** 4-camera synchronized playback, clip export (remux), auto-rotate, kiosk mode, Secure Mode (Master Password with Argon2id).
- **P2 (Future):** 9/16 playback, PTZ, multi-monitor, Android TV.

**Target desktop platforms:** Windows x64 and macOS (ARM64 / x64).

---

## Build Prerequisites

> **Note:** Verify exact native library versions and crate bindings during **G0 Technical POC** before locking `Cargo.lock`.

### 1. Rust Toolchain
- Install Rust via [rustup](https://rustup.rs/).
- [rust-toolchain.toml](./rust-toolchain.toml) pins Rust `1.99.1` with `rustfmt` and `clippy` (on Windows, use target `x86_64-pc-windows-msvc`).

### 2. Native `libmpv`
- **macOS (Homebrew):**
  ```sh
  brew install mpv
  ```
  Ensure `libmpv` headers and dynamic library are discoverable by `pkg-config` / linker (e.g., `/opt/homebrew/lib` on Apple Silicon or `/usr/local/lib` on Intel).
- **Windows (x64):**
  - `libs/libmpv-2.7z` is included in the repository; [build.ps1](./build.ps1) automatically extracts `libmpv-2.dll` (via `7z` or Windows `tar`) and stages it into `libs/` alongside the built executables and `dist\windows-x64\libs\`.
  - You can also override the DLL location with `-MpvDir <path>` or `$env:MPV_LIB_DIR`.
  - Run `.\build.ps1 -Check` to format-check, lint, test, and build, or `.\build.ps1 -Check -Release -Package` to build and package `dist\windows-x64\`.
  - Run `.\build.ps1 -Run` for the main app or `.\build.ps1 -RunExample media_poc` for the G0 RTSP POC.

---

## Runtime Configuration (`config.ini`)

Place `config.ini` next to `hikview.exe` (automatically staged by `build.ps1`):

```ini
[logging]
# Set debug=true to attach/open a Windows console window; debug=false hides the console
debug=false
level=hikview=debug,warn
file=hikview.log
```

`RUST_LOG` environment variable overrides `level` when set.

---

## Standard Commands

Once the Cargo project is scaffolded:

```sh
cargo fmt --all -- --check
cargo check --all-targets --locked
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --release --locked
```

Run `cargo fmt --all` to format before checking.

---

## Repository Structure

See [AGENTS.md](./AGENTS.md) for the full target layout and rules, and:
- [docs/architecture.md](./docs/architecture.md) — Module boundaries, threading, GL context, and security architecture
- [docs/decisions.md](./docs/decisions.md) — Architecture Decision Records (ADRs)
- [docs/progress.md](./docs/progress.md) — Delivery gates (`G0`–`G4`) and status log
- [docs/benchmark.md](./docs/benchmark.md) — POC targets, measurement protocol, and benchmark logs

---

## Security & Licensing Notes

- Credentials are encrypted with **AES-256-GCM** using an application-managed 256-bit DEK (`master.key` with `0600` / user ACL in Automatic Mode; Argon2id-wrapped DEK in P1 Secure Mode).
- Runtime databases (`hikview.db`), `master.key`, backups, and logs must never be committed to git or included in release archives.
- Audit LGPL/GPL obligations of distributed `libmpv` / FFmpeg binaries before `G4 Release` (see [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md)).

---

## Author

- **Nguyễn Ngọc Tú**
- Email: <ngoctuct@gmail.com>
- GitHub: <https://github.com/nntu/>
