# HikView Benchmarks & Acceptance Measurements

> Never claim performance without measured evidence under documented conditions. Compare runs only under identical machine, NVR, codec, FPS, bitrate, transport, and buffer settings.

---

## 1. POC Target Metrics (Reference Only, Not Guarantees)

| Metric | POC Target |
|---|---|
| **Live grid** | 16 Sub Streams (e.g., `640x360`, `15fps`, `512Kbps`); no crash or UI freeze. Also stress-test configurable counts (`1 / 4 / 9 / 16 / 25+`) and `Main` vs `Sub` in G0 POC to find real `hwdec`, VRAM, CPU, and LAN ceilings |
| **CPU / RAM** | System CPU `< 20%`, app RSS / working set `< 500 MB` on test machine; also record VRAM, GPU decode %, thread count |
| **Latency** | LAN `< 1s`; open 16 cameras `< 10s`; record per-camera time-to-first-frame |
| **Reconnect** | `< 15s` after network recovery without impacting other active sources |
| **Playback** | Accurate recording interval search, seek within keyframe tolerance, clear `NoRecording`/`Error` states |
| **Soak (G4)** | `24–72h` continuous run with no unbounded RSS/VRAM growth across View switches, fullscreen toggles, and Live ↔ Playback transitions |

---

## 2. Environment Template

Record for every benchmark run:
- **Date / Commit:**
- **OS & Arch:** (e.g. macOS 15.x ARM64 / Windows 11 x64)
- **CPU / RAM / GPU / Driver:**
- **`libmpv` Version & `hwdec-current`:**
- **NVR Model / Firmware / Network:** (LAN/VPN, RTT)
- **Stream Profile:** (Count, codec H.264/H.265, resolution, FPS, bitrate, RTSP TCP, buffer settings)

---

## 3. Benchmark Runs

*(No runs recorded yet. First measurements will be captured during **G0 Technical POC**.)*

```markdown
### Run YYYY-MM-DD — <Description>
- **Environment:** ...
- **Iterations / Duration:** ...
- **Results:**
  - Time-to-first-frame (p50 / p95): ...
  - CPU (steady / peak): ...
  - RSS / Working Set (steady / peak): ...
  - VRAM / GPU Decode: ...
  - Dropped frames / Reconnects / Errors: ...
- **Conclusion / Blockers:** ...
```
