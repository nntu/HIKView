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

### Run 2026-12-08 — G0 Media POC (`media_poc.log`, 16 / 4 / 1 Sub-Stream RTSP TCP)
- **Environment:**
  - **OS & Arch:** Windows x64 (`x86_64-pc-windows-msvc`)
  - **GPU / OpenGL:** `Intel(R) UHD Graphics 770`, OpenGL `3.3.0 - Build 32.0.101.6881`
  - **`libmpv` `hwdec-current`:** `d3d11va-copy` (all active channels)
  - **NVR / Network:** LAN `10.141.7.200:554` (channels 1–16)
  - **Stream Profile:** `Sub` (`*02`), `rtsp_tcp=true`
- **Iterations / Duration:**
  - Phase 1: 16 streams (`01:03:30` → `01:03:41`, ~11s)
  - Phase 2: 4 streams (`01:03:42` → `01:03:46`, ~4s)
  - Phase 3: 1 stream (`01:03:46` → `01:03:58`, ~12s)
- **Results:**
  - **16-stream run:** 11/16 channels active (`channels/102..602`, `802..1002`, `1302..1402`), stabilizing at **`20.0 fps`** per channel (157–158 frames rendered in ~11s) with `hwdec=d3d11va-copy`. 5/16 channels (`702, 1102, 1202, 1502, 1602`) returned `mpv END_FILE Error: mpv error (-17): unrecognized file format` (no camera/sub-stream on those NVR channels).
  - **4-stream run:** 4/4 channels active (`102..402`), 58–59 frames/channel in ~4.1s, `hwdec=d3d11va-copy`.
  - **1-stream run:** 1/1 channel active (`102`), **`25.0 fps`** steady (260 frames in ~12s), `hwdec=d3d11va-copy`.
  - **CPU / RAM / VRAM:** Not captured in this run (process CPU %, system CPU %, and RAM Working Set/Peak/Commit telemetry added to `examples/media_poc.rs` for subsequent runs).
  - **First-frame / Codec / Res:** Logged as `codec=unknown` / `0x0` in this run because `media_poc.rs` triggered `first_frame_logged` on initial blank GL redraw before `mpv` populated `video-params/w|h` (fixed in `examples/media_poc.rs` to wait for `w > 0 && h > 0`).
- **Conclusion / Blockers:** `eframe`/`glow` + `libmpv` multi-stream FBO rendering, `d3d11va-copy` hardware decode, layout switching (`16 -> 4 -> 1`), and clean teardown verified on real NVR RTSP streams. Next: re-run with `config_poc.ini` telemetry + `isapi_poc` against `10.141.7.200`.

### Run 2026-12-08 (Run 2) — G0 Media POC Multi-NVR Telemetry (`10.141.7.200` & `10.141.7.201`, H.264 + H.265)
- **Environment:**
  - **OS & Arch:** Windows x64 (`x86_64-pc-windows-msvc`), 12 logical CPU cores
  - **GPU / OpenGL:** `Intel(R) UHD Graphics 770`, OpenGL `3.3.0 - Build 32.0.101.6881`
  - **`libmpv` / `FFmpeg`:** `mpv v0.42.0-269-gafd386480`, `ffmpeg N-129635-g8f9c58449`, `hwdec-current = d3d11va-copy`
  - **NVRs / Network:** LAN `10.141.7.200:554` (H.264 `352x288` + H.265 `640x360` on Ch 5) and `10.141.7.201:554` (H.264 `640x480` & `352x288`, up to `1308 kbps`)
  - **Stream Profile:** `Sub` (`*02`), `rtsp_tcp=true`
- **Results (`media_poc.log`, `01:16:57` → `01:18:03Z`):**
  - **NVR `.200` · 16 slots (`11` playing, `5` empty `-17`, `10.5s`):**
    - Connect `p50 / p95 / max`: `1844 ms / 2402 ms / 2402 ms`
    - FPS: `15.5–15.7 avg fps/ch` (`171.6 total_avg_fps`; steady `20.0 fps`), H.265 `640x360` (`~86 kbps`, `7` drops) + H.264 `352x288` (`33–168 kbps`)
    - Process CPU (avg / peak): **`3.8% / 5.8%`** (system CPU avg `15.3%`)
    - RAM (Working Set / Peak / Commit): **`613.7 MB / 613.7 MB / 598.9 MB`**
  - **NVR `.200` · 1 slot (`1` playing, `12.5s`):**
    - Connect: `1353 ms`; steady **`25.0 fps`**, `0` drops
    - Process CPU (avg / peak): **`0.6% / 0.7%`**; RAM WS: **`213.5 MB`**
  - **NVR `.200` · 25 slots (`11` playing, `14` empty `-17`, `13.9s`):**
    - Connect `p50 / p95 / max`: `2233 ms / 3234 ms / 3234 ms`; `169.7 total_avg_fps`
    - Process CPU (avg / peak): **`4.0% / 5.7%`**; RAM WS / Peak: **`803.5 MB / 865.2 MB`**
  - **NVR `.201` · 16 slots (`11` playing, `5` empty `-17`, `6.2s`):**
    - Connect `p50 / p95 / max`: `2193 ms / 2624 ms / 2624 ms`; `128.8 total_avg_fps`
    - Process CPU (avg / peak): **`3.7% / 4.9%`**; RAM WS / Peak: **`821.8 MB / 865.2 MB`**
  - **NVR `.201` · 9 slots (`8` playing, `1` empty `-17`, `10.0s`):**
    - Connect `p50 / p95 / max`: `2220 ms / 2499 ms / 2499 ms`; `119.1 total_avg_fps`
    - Process CPU (avg / peak): **`1.7% / 3.6%`**; RAM WS: **`720.1 MB`**
- **Conclusion / Blockers:** Hardware decode (`d3d11va-copy`) works reliably across both older and newer Hikvision NVRs with mixed H.264 (`352x288` / `640x480`) and H.265 (`640x360`) streams at ~3.7–4.0% process CPU for 11 concurrent streams. Unconfigured NVR channels return `mpv error (-17)` cleanly without crashing; ISAPI discovery in the main app filters active channels automatically. Pending: 24–72h G4 soak test & live `isapi_poc` playback seek benchmark.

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
