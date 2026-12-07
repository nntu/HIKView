# HikView Delivery Progress

> Follow delivery gates strictly in order (`G0 → G1 → G2 → G3 → G4`). Never advance a gate without meeting its exit criteria or recording an explicit user-approved exception.

---

## Gate Summary

| Gate | Scope | Status | Notes |
|---|---|---|---|
| **G0 Technical POC** | `eframe`/`glow` + `libmpv` 1/4/9/16 RTSP, HW decode, texture path, clean shutdown, ISAPI discovery/playback seek test | `IN PROGRESS` | Cargo scaffold, `migrations/0001_initial.sql`, `config/example.json`, `examples/media_poc.rs` compiled & unit-tested; pending `brew install mpv` + live NVR/RTSP runtime test |
| **G1 Core** | Multi-NVR CRUD, test connection, ISAPI discovery, Camera Registry/reconcile, offline Device Tree, SQLite + AES-256-GCM | `NOT RUN` | Blocked on G0 |
| **G2 Live** | Saved Views CRUD, draft editor 1/4/9/16, drag/drop/swap/resize, stream diff/budget, fullscreen, adaptive Main/Sub, reconnect, diagnostics | `NOT RUN` | Blocked on G1 |
| **G3 Playback** | Single-camera Playback from Saved View, calendar, 24h DST-aware timeline, ISAPI search/seek, gap/error states, Live ↔ Playback restore | `NOT RUN` | Blocked on G2 |
| **G4 Release** | 24–72h soak test, network loss / view switch stress, CI Windows/macOS, packaging, license audit, README & benchmarks | `NOT RUN` | Blocked on G3 |

---

## Gate Exit Criteria Checklists

### G0: Technical POC
- [x] Minimal Cargo project scaffolded (`Cargo.toml`, `rust-toolchain.toml`, `migrations/`, `config/example.json`)
- [x] `examples/media_poc.rs` implemented & compiled (`egui`/`glow` + dynamic `libmpv` FFI, runtime credentials, clean GL teardown)
- [ ] Runtime verification with `libmpv` installed (`brew install mpv`) and 1 / 4 / 9 / 16+ concurrent RTSP streams (H.264/H.265)
- [ ] Verified actual hardware decode (`hwdec-current`) and GL texture path
- [ ] Verified ISAPI discovery (`deviceInfo`, `InputProxy`, `Streaming/channels`) and playback search/seek on real NVR (or documented mock/blocker)
- [ ] Baseline benchmarks recorded in [benchmark.md](./benchmark.md)

### G1: Core
- [ ] SQLite migrations, `PRAGMA foreign_keys=ON`, WAL mode, single DB worker
- [ ] AES-256-GCM + `master.key` (Automatic Mode) roundtrip, tamper, wrong/missing key recovery, zero plaintext leaks
- [ ] Multi-NVR CRUD, connection/auth test, ISAPI discovery, manual channels, identity-preserving reconciliation
- [ ] Offline-first Device Tree from cached Camera Registry

### G2: Live
- [ ] Saved Views CRUD, independent draft editor, transaction save, unsaved-change prompts
- [ ] `StreamKey` diff/refcount, 16-stream budget cap, adaptive 9/16 `Sub` vs fullscreen `Main`
- [ ] Backoff reconnect with jitter, generation IDs, monotonic stale-frame detection
- [ ] All 4B acceptance scenarios passing

### G3: Playback
- [ ] ISAPI `POST /ISAPI/ContentMgmt/search` with pagination, merge, and `playbackURI` host validation
- [ ] UTC storage, local-day 24h timeline (23h/25h DST-safe), TTL calendar cache
- [ ] Debounced latest-wins seek, `NoRecording`/`SearchFailed`/`Gap`/`Ended` states
- [ ] Live → Playback stops Live streams; Playback → Live restores exact View & slots

### G4: Release
- [ ] 24–72h soak test passed without continuous RSS/VRAM growth
- [ ] CI passing on Windows x64, macOS ARM64/x64
- [ ] Clean-machine installer smoke test, `libmpv`/FFmpeg LGPL/GPL license audit, checksums

---

## Gate Report Log

*(Append a report using the template below after each gate or major milestone.)*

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
