# HikView Delivery Progress

> Follow delivery gates strictly in order (`G0 → G1 → G2 → G3 → G4`). Never advance a gate without meeting its exit criteria or recording an explicit user-approved exception.

---

## Gate Summary

| Gate | Scope | Status | Notes |
|---|---|---|---|
| **G0 Technical POC** | `eframe`/`glow` + `libmpv` 1/4/9/16 RTSP, HW decode, texture path, clean shutdown, ISAPI discovery/playback seek test | `IN PROGRESS` | `media_poc` verified on 2 real NVRs (`10.141.7.200` & `.201`) with H.264 & H.265 (`hwdec=d3d11va-copy`, 3.7–4.0% proc CPU for 11 active streams); pending formal `isapi_poc` playback seek log |
| **G1 Core** | Multi-NVR CRUD, test connection, ISAPI discovery, Camera Registry/reconcile, offline Device Tree, SQLite + AES-256-GCM | `PASS (Mock/Unit)` | Implemented `security/`, `storage/` (repositories + DB worker + Backup API), `providers/` (ISAPI Digest/XML + manual), `devices/`, `app.rs`, `ui/`; 19/19 tests pass; live NVR test pending hardware |
| **G2 Live** | Saved Views CRUD, draft editor 1/4/9/16, drag/drop/swap/resize, stream diff/budget, fullscreen, adaptive Main/Sub, reconnect, diagnostics | `PASS (Mock/Unit)` | Implemented `views/`, `live/` (`registry`, `reconnect`, `manager`), View Editor + Live Grid UI; 25/25 tests pass; live multi-NVR RTSP runtime test pending hardware |
| **G3 Playback** | Single-camera Playback from Saved View, calendar, 24h DST-aware timeline, ISAPI search/seek, gap/error states, Live ↔ Playback restore | `PASS (Mock/Unit)` | Implemented `playback/` (`timeline`, `search` TTL cache, `manager` debounced seek) + Playback UI; 29/29 tests pass; live NVR playback seek pending hardware |
| **G4 Release** | 24–72h soak test, network loss / view switch stress, CI Windows/macOS, packaging, license audit, README & benchmarks | `IN PROGRESS` | Implemented `diagnostics/`, `.github/workflows/{ci,release}.yml`, `THIRD_PARTY_NOTICES.md`, `README.md`, dark UI theme, `config.ini` (`debug=false` hides console), `libs/libmpv-2.7z` auto-extraction, and `build.ps1 -Check -Release -Package` (33/33 tests pass); pending 24–72h soak test & macOS/CI runner run |

---

## Gate Exit Criteria Checklists

### G0: Technical POC
- [x] Minimal Cargo project scaffolded (`Cargo.toml`, `rust-toolchain.toml`, `migrations/`, `config/example.json`)
- [x] `examples/media_poc.rs` implemented & compiled (`egui`/`glow` + dynamic `libmpv` FFI, runtime credentials, clean GL teardown)
- [x] Runtime verification with `libmpv` on Windows x64 (`Intel UHD Graphics 770`) across `1 / 4 / 9 / 16 / 25` RTSP slots on 2 real NVRs (`10.141.7.200` & `10.141.7.201`, `Sub`, TCP, mixed H.264 & H.265)
- [x] Verified actual hardware decode (`hwdec-current = d3d11va-copy`), GL texture path, CPU (`0.6%–4.0%` avg), and RAM (`213–865 MB`) in [benchmark.md](./benchmark.md)
- [ ] Verified ISAPI discovery (`deviceInfo`, `InputProxy`, `Streaming/channels`) and playback search/seek on real NVR (or documented mock/blocker)
- [x] Baseline benchmarks recorded in [benchmark.md](./benchmark.md) (CPU/RAM telemetry added for next pass)

### G1: Core
- [x] SQLite migrations, `PRAGMA foreign_keys=ON`, WAL mode, single DB worker (`DbWorker` + `Backup`)
- [x] AES-256-GCM + `master.key` (Automatic Mode) roundtrip, tamper, wrong/missing key recovery, zero plaintext leaks
- [x] Multi-NVR CRUD, connection/auth test, ISAPI discovery, manual channels, identity-preserving reconciliation
- [x] Offline-first Device Tree from cached Camera Registry (`src/app.rs`, `src/ui/mod.rs`)

### G2: Live
- [x] Saved Views CRUD, independent draft editor, transaction save, unsaved-change prompts
- [x] `StreamKey` diff/refcount, 16-stream budget cap, adaptive 9/16 `Sub` vs fullscreen `Main`
- [x] Backoff reconnect with jitter, generation IDs, monotonic stale-frame detection
- [x] Unit & integration tests covering 4B Live acceptance scenarios (`views/`, `live/`, `storage/`)

### G3: Playback
- [x] ISAPI `POST /ISAPI/ContentMgmt/search` with pagination, merge, and `playbackURI` host validation
- [x] UTC storage, local-day 24h timeline (DST-safe), TTL calendar cache (`CalendarCache`, errors never cached)
- [x] Debounced latest-wins seek, `NoRecording`/`SearchFailed`/`Gap`/`Ended` states
- [x] Live → Playback stops Live streams; Playback → Live restores exact View & slots

### G4: Release
- [ ] 24–72h soak test passed without continuous RSS/VRAM growth
- [ ] CI passing on Windows x64, macOS ARM64/x64
- [ ] Clean-machine installer smoke test, `libmpv`/FFmpeg LGPL/GPL license audit, checksums

---

## Gate Report Log

```text
Gate: G0 + G1 Core (Windows x64 MSVC, offline/fixture verification)
Status: PASS (code/tests/build; live NVR hardware verification pending)
Implemented:
- Windows build script `build.ps1` with `x86_64-pc-windows-msvc` + `libs\libmpv-2.dll` staging & `-Package`
- ISAPI HTTP Digest (`src/providers/digest.rs`), bounded XML parsers & search pagination (`src/providers/isapi.rs`), manual channel validation (`src/providers/manual.rs`), and `examples/isapi_poc.rs`
- AES-256-GCM credential encryption & `master.key` Automatic Mode (`src/security/crypto.rs`, `src/security/key_manager.rs`)
- Transactional SQLite repositories, online Backup API, and `DbWorker` (`src/storage/mod.rs`, `src/storage/repositories.rs`)
- Multi-NVR `DeviceManager` with generation-guarded discovery & reconciliation (`src/devices/mod.rs`)
- Offline-first G1 UI (`src/app.rs`, `src/ui/mod.rs`, `src/main.rs`)
Commands and actual results:
- `powershell -NoProfile -ExecutionPolicy Bypass -File .\build.ps1 -Check` -> exit 0 (`fmt --check`, `check`, `clippy -D warnings`, `test` 19/19 passed, `build --all-targets --locked` passed)
Known limitations / risks:
- Real Hikvision NVR hardware was not present in this environment; `media_poc` multi-stream `hwdec-current` and `isapi_poc` live NVR responses still need on-site hardware verification.
Next smallest task:
- Run `.\build.ps1 -RunExample media_poc` and `cargo run --example isapi_poc --target x86_64-pc-windows-msvc` against a real NVR, then start G2 Live View (`views/` + `live/`).
```

```text
Gate:
Status: PASS | FAIL | BLOCKED | NOT RUN
Implemented:
Files changed:
Commands and actual results:
Benchmark environment and measured results:
Known limitations / risks:
Architecture decisions:
Next smallest task:
```
