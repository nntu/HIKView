# HikView Architecture

> Living architecture reference derived from [AGENTS.md](../AGENTS.md) and `.agents/rules/`. Update via ADRs in [decisions.md](./decisions.md) whenever boundaries change.

---

## 1. Architectural Style

HikView is a **single-crate modular monolith** in Rust. It avoids external databases, embedded web servers, WebViews, or transcoding pipelines in P0.

### Dependency Direction

```text
ui ──▶ app ──▶ devices ──▶ providers (isapi / digest / manual)
        │
        ├──▶ views
        ├──▶ live ──────▶ providers / media (mpv / renderer)
        ├──▶ playback ──▶ providers / media
        └──▶ storage ───▶ core ◀── security
```

- `core`: Pure domain models (`Device`, `Camera`, `View`, `ViewSlot`, typed errors). No UI, FFI, or network dependencies.
- `ui`: Sends commands to `app` and renders immutable snapshots/events. Never opens RTSP streams or calls ISAPI directly.
- `media`: Isolates all `unsafe` FFI (`libmpv`) and OpenGL/FBO texture management. Raw pointers never leak into domain models.

---

## 2. Threading & Execution Model

| Thread / Executor | Responsibilities | Rules |
|---|---|---|
| **UI / GL Thread (`eframe`/`egui`)** | Event loop, layout, rendering FBO textures via `glow`, user input | Never block on I/O, DB, or locks held across FFI. Create/render/free GL render contexts only on this thread. |
| **Tokio Async Runtime** | ISAPI HTTP Digest requests, discovery orchestration, health checks, stream lifecycle coordination, reconnect backoff | Bounded channels, explicit cancellation, finite timeouts, bounded concurrency (initial target: 4 global / 2 per NVR). |
| **SQLite Worker Thread** | Owns single `rusqlite` connection (`hikview.db`), runs transactions and migrations | Communicates via bounded command channel. Never holds a transaction across network or FFI calls. |
| **mpv Internal Threads** | Demuxing, hardware/software decoding, frame timing | Callbacks only set atomic flags / push lightweight events and request repaint. Never call `mpv` APIs synchronously from a callback. |

---

## 3. Media & OpenGL Render Pipeline

```text
RTSP (TCP) ──▶ libmpv core (1 per unique active stream)
                   │
                   ▼ (mpv OpenGL Render API, on UI/GL thread)
               OpenGL FBO ──▶ GL Texture ──▶ egui/glow tile
```

- **No app-level `GPU → CPU → GPU` copies** or per-frame RGB uploads.
- **Native library resolution:** `MpvLibrary::load()` resolves `libmpv` from `<exe_dir>/libs/`, `./libs/`, and standard platform paths; OpenGL symbols resolve via `wglGetProcAddress` / `opengl32.dll` on Windows and `dlsym(RTLD_DEFAULT)` on Unix.
- **Coalesced repaints**: Wake UI only on new frames; skip hidden tiles; resize FBOs only when dimensions change.
- **Clean shutdown**: Cancel retries/commands → disable callbacks & wait for in-flight callbacks → free GL render context on GL thread → destroy `mpv` core.

---

## 4. Live Stream Budget & Reconciliation

- **Identity:** `StreamKey = (device_id, channel_id, quality, mode)`
- **Budget:** Maximum **16 active unique streams** by default (including `Connecting` and `Reconnecting`).
- **Reconciliation:** On View switch, diff `desired_streams` vs `active_streams`:
  1. Keep overlapping streams (increment/maintain refcount).
  2. Stop excess streams (release budget slots first).
  3. Open missing streams up to budget.
- **Adaptive Quality:** Under `Auto`, `Grid 1` and `Fullscreen` use `Main`; `Grid 4/9/16` default to `Sub` (with per-slot/manual override supported); exiting fullscreen restores `Sub`.
- **Stale Detection:** Monotonic clock tracks last decoded/presented frame to distinguish `Connecting`, `Playing`, `Stale`, `Offline`, and `AuthError`.

---

## 5. Persistence & Credential Security

- **SQLite (`hikview.db`):** `PRAGMA foreign_keys=ON`, `busy_timeout=5000`, `journal_mode=WAL`, `synchronous=FULL`.
- **Late Binding:** `ViewSlot` stores only `(view_id, position, camera_id, quality)`. Host, port, credentials, and stream IDs are resolved at playback time via `Camera Registry → Device`.
- **Encryption (AES-256-GCM):**
  - **Automatic Mode (P0):** Random 256-bit DEK stored in `master.key` (`0600` on Unix, user ACL on Windows), created atomically without overwriting existing keys.
  - **Secure Mode (P1):** Master Password derives a KEK via `Argon2id` to wrap the same DEK.
  - Fresh 96-bit random nonce per encryption; AAD binds domain label, immutable `device_id`, field name, and format version.
  - Plaintext passwords never enter SQL, WAL, logs, exports, or CLI arguments.
