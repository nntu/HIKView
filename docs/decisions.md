# Architecture Decision Records (ADRs)

Record all significant architectural decisions here using the format: **Problem / Options / Decision / Evidence**.

---

## ADR-001: Single-Crate Modular Monolith in Rust (`eframe`/`egui` + `glow` + `libmpv`)

- **Status:** Accepted (Baseline)
- **Problem:** Need a lightweight, 24/7 stable Windows/macOS desktop viewer for up to 16 concurrent RTSP H.264/H.265 streams without transcoding or heavy WebView/server overhead.
- **Options:**
  1. Electron/Tauri + WebRTC/HLS transcoding server (`go2rtc` embedded).
  2. Rust + `eframe`/`egui` (`glow`) + `libmpv` OpenGL Render API.
  3. Rust + GStreamer / libVLC / HCNetSDK.
- **Decision:** Use Rust single-crate modular monolith with `eframe`/`egui` (`glow`) and `libmpv` via thin FFI / verified binding.
- **Evidence / Validation:** Pending **G0 Technical POC** (`examples/media_poc.rs` with 1/4/9/16 streams and `hwdec-current` measurement).

---

## ADR-002: SQLite (`rusqlite` bundled) with Single Database Worker

- **Status:** Accepted (Baseline)
- **Problem:** Need zero-config local persistence for NVRs, cached Camera Registry, Saved Views, and settings with strict transactional integrity and no UI/async blocking.
- **Options:**
  1. JSON files for config + cache.
  2. SQLx / ORM / external DB.
  3. `rusqlite` (`bundled`) owned by a dedicated DB worker thread with sequential SQL migrations.
- **Decision:** `rusqlite` (`bundled`) + single DB worker + `WAL` + `foreign_keys=ON`. JSON is restricted to secret-free import/export.
- **Evidence / Validation:** Verified via **G1 Core** migration, FK, and transaction tests.

---

## ADR-003: Independent Credential Storage (AES-256-GCM + Application-Managed Key)

- **Status:** Accepted (Baseline)
- **Problem:** Store NVR passwords securely without relying on OS Keyring availability/prompts, while supporting unattended 24/7 startup (P0) and optional Master Password (P1).
- **Options:**
  1. OS Keyring (`keyring` crate).
  2. Application-managed 256-bit DEK (`master.key` in P0 Automatic Mode; Argon2id-wrapped DEK in P1 Secure Mode) + AES-256-GCM in SQLite.
- **Decision:** Application-managed DEK with `aes-gcm`, `argon2`, `secrecy`, `zeroize`, and OS CSPRNG.
- **Evidence / Validation:** Verified via **G1 Core** roundtrip, tamper/AAD, missing-key recovery, and redaction tests.

---

## ADR-004: RTSP TCP Default + ISAPI HTTP Digest (No Mandatory Port 8000 SDK)

- **Status:** Accepted (Baseline)
- **Problem:** Discover NVR channels and stream Live/Playback from Hikvision NVRs across LAN/VPN without proprietary SDKs (`HCNetSDK`).
- **Options:**
  1. Proprietary `HCNetSDK` / port 8000 only.
  2. Standard ISAPI over HTTP/HTTPS (Digest auth) + RTSP over TCP.
- **Decision:** Use ISAPI HTTP Digest + RTSP TCP by default. Study `hikvision-rs` for reference; only introduce a TCP 8000 / MPEG-PS adapter if G0 real-NVR testing proves ISAPI/RTSP insufficient for playback.
- **Evidence / Validation:** Pending **G0 Technical POC** real-NVR ISAPI discovery & playback seek test.

---

## Template for New ADRs

```markdown
## ADR-XXX: Title

- **Status:** Proposed | Accepted | Superseded
- **Problem:** ...
- **Options:** ...
- **Decision:** ...
- **Evidence:** ...
```
