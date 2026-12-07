---
trigger: model_decision
description: Apply when implementing or modifying Live View, stream lifecycle, reconnect/backoff, libmpv/OpenGL FFI, renderer, Playback search/timeline/seek, open-source reuse, or benchmarks.
---

# Live View, Media/OpenGL FFI, Playback & Benchmark Rules

## 1. Live View Rules (MUST)

- **`StreamKey = (device_id, channel_id, quality, mode)`**: Share Live sessions only for identical source and quality in matching context. Never share Playback based solely on `camera_id`.
- **Desired-set reconciliation**: On View change, compute desired stream set, diff against active set, keep overlapping streams, stop excess streams, and open missing ones. Use reference counting or owner sets; never create players for hidden cameras.
- **Stream budget**: Configurable `max_active_streams` with a safe default of **16** active streams (including `Connecting` / `Reconnecting`)—never hard-code 16 as an unchangeable engine ceiling. Never exceed the configured budget on View or Main/Sub switches—release old slots or acquire reservation before opening new streams.
- **Adaptive quality**: Under `Auto`, `Grid 1` and `Fullscreen` use `Main`, while `Grid 4/9/16` use `Sub` by default; returning from fullscreen to `Grid 4/9/16` restores `Sub`. Allow explicit per-slot or benchmark-mode `Main`/`Sub` overrides with a clear warning when opening multiple `Main` streams; if `Sub` is unavailable, report clearly and allow `Main` fallback per config/budget—never silently open 16 Main streams.
- **RTSP & concurrency**: RTSP TCP default, configurable latency/buffer, audio disabled by default. Never hardcode one low-latency profile for all networks. Verify actual RTSP path mapping (e.g. `/Streaming/channels/101`, `102`) against model/firmware. Run ISAPI/connections off UI thread with finite timeouts and bounded concurrency (initial target: 4 global / 2 per NVR).
- **Lifecycle & backoff**: `Idle → Connecting → Playing → Reconnecting/Error → Idle`. Backoff `1/2/4/8/15/30s` with jitter; reset on stable playback; do not retry auth errors infinitely; `stop` must cancel pending retries. Use session generation IDs to discard stale callbacks/events. One camera/NVR error must not halt the grid.
- **Stale detection**: Track last decoded/presented frame using monotonic clock; distinguish `Connecting`, `Playing`, `Stale`, `Offline`, and `AuthError`. Never rely solely on identical pixels to detect frozen streams. Never report `Online` when only stale frames exist; show warning overlay with last frame timestamp.

## 2. Media / OpenGL / FFI Rules (MUST)

- **Player & GL affinity**: One `mpv` core per active unique stream, one render context per core. Initialize players outside the repaint loop; GUI render must never block on I/O or events.
- **Render pipeline**: `libmpv OpenGL Render API → FBO → texture → egui/glow`. Ensure current GL context on the correct thread for create/render/free; restore GL state as required by backend; never assume `wgpu` texture compatibility with OpenGL.
- **Callbacks**: `mpv` callbacks may only signal events / set atomic flags and request repaint—never call `mpv` or render APIs synchronously from a callback, and never hold locks across FFI calls. Wakeup must be shutdown-safe.
- **Unsafe boundary**: Confine `unsafe` to `src/media/`, document `SAFETY` invariants for ownership, callback `userdata`, pointer lifetime, and thread affinity. Never unwind across C ABI. Use RAII for handles, textures, and FBOs.
- **Shutdown**: Cancel commands/retries, prevent new callbacks and ensure in-flight callbacks finish per API contract, free render context on GL thread before destroying `mpv` core, and release resources on their owning thread. Never unload native library while handles/callbacks are alive.
- **Zero-copy discipline**: No app-level `GPU → CPU → GPU` frame copies or per-frame RGB uploads. Hardware decoders may require copies depending on backend: measure, document fallback, and never claim zero-copy without verification.
- **Redraw efficiency**: Repaint on new frames, coalesce notifications, avoid infinite redraws when idle. Resize FBOs only when needed (no per-frame allocation). Respect aspect ratio; skip rendering hidden tiles.
- **mpv baseline config**: `hwdec=auto`, `audio=no`, `osc=no`, `osd-level=0`, `input-default-bindings=no`, `terminal=no`, RTSP TCP. Verify options per libmpv version; measure actual decoder (`hwdec-current`) rather than assuming config took effect.

## 3. Playback Rules (MUST)

P0 plays one camera at a time. Share View definitions but separate Live/Playback sessions: stop Live streams when entering Playback (do not keep 16 cameras running in background) and restore the previous Live View on return.

- **ISAPI Search**: `POST /ISAPI/ContentMgmt/search` with HTTP Digest, bounded pagination, deduplication, sorting/merging valid recording intervals, and error/empty handling. Verify XML and `trackID` against real firmware; fixtures do not replace real tests.
- **URI safety**: Prefer returned `playbackURI`; validate scheme and host/port against configured device or user-approved endpoint before attaching credentials; never follow redirects carrying secrets to another host.
- **Time & DST**: Store UTC timestamps; display timezone clearly (default local); handle offsets, DST, and NVR clock skew. Render 24h timeline by local day (DST days may be 23h or 25h—never assume 86400s).
- **Calendar cache**: Mark days with recordings; cache per `(device, camera, day, timezone)` with finite TTL; invalidate on refresh or device edit; never cache errors as "no recording".
- **Seek**: Debounce timeline scrubbing, latest-request-wins, cancel superseded seeks. If direct seek is unsupported, reopen session at target timestamp; show loading state and keyframe offset if known.
- **Controls & states**: Base pause/resume/speed on tested capabilities; never show unsupported controls as fully working. Do not treat mpv `time-pos` as absolute wall-clock time without verified mapping. Distinguish `NoRecording`, `SearchFailed`, `Connecting`, `Playing`, `Gap`, `Ended`—never fake gaps as live frames or jump time silently.
- **P1/Export notes**: P1 sync uses UTC master clock + monotonic elapsed; export prefers remux without transcoding when compatible.

## 4. Open-Source Reuse Policy

- `pccr10001/hikvision-rs`: Study session/pacing/queue/mock NVR and TCP 8000 playback (`hik-mft` for Windows reference). Do not import whole repo into P0. Only add MPEG-PS/encoded stream adapter if ISAPI/RTSP fails and decision is recorded in `docs/decisions.md`.
- `AlexxIT/go2rtc`: Study on-demand producer/consumer lifecycle; do not embed Go server.
- `mpv-player/mpv` & `mpv-examples`: Reference API and FFI/render lifecycle.
- `emilk/egui`: GUI integration.
- MUST verify source at a specific commit, record link/commit/license, and preserve notices. READMEs do not prove functionality. Audit LGPL/GPL obligations of distributed `libmpv`/FFmpeg binaries.

## 5. Benchmark & Acceptance Targets

Compare under identical machine, NVR, codec, FPS, bitrate, transport, and buffer; record OS, CPU, GPU, driver, RAM, `libmpv` version, and actual `hwdec`.

| Metric | POC Target (not a guarantee) |
|---|---|
| Live grid | 16 Sub Streams (e.g. 640x360 / 15fps / 512Kbps); no crash or UI freeze |
| CPU / RAM | System CPU < 20%, app RSS/working set < 500 MB on test machine; record VRAM, GPU decode, threads |
| Latency | LAN < 1s; open 16 cameras < 10s; record per-camera time-to-first-frame |
| Reconnect | Target < 15s after network recovery without affecting other sources |
| Playback | Accurate interval search, seek within keyframe tolerance, clear no-recording/error states |
| Soak | 24–72h without continuous RSS/VRAM growth across View/fullscreen/Live-Playback cycles |
