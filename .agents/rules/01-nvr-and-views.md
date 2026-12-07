---
trigger: model_decision
description: Apply when implementing or modifying domain models, NVR CRUD, ISAPI discovery, Camera Registry reconciliation, Custom Views, View Editor, or acceptance tests for NVR/View management.
---

# NVR Management, Camera Registry & Custom View Rules

## 1. Domain & Persistence Invariants (MUST)

- **Device**: UUID (`device_id`), name, host, HTTP scheme/port, RTSP port, username, encrypted credential metadata.
- **Camera**: Stable UUID (`camera_id`), `device_id`, actual `channel_id` from discovery; unique `(device_id, channel_id)` in current inventory; name, actual main/sub stream IDs or URL metadata without secrets.
- **View**: UUID (`view_id`), name, layout (`1 | 4 | 9 | 16`), slots by zero-based row-major position (`camera_id | null`, quality `Auto | Main | Sub`). Views do NOT belong to a single NVR; one camera may appear in multiple Views or multiple slots.
- Validate UUID, layout, slot index, duplicate positions, port, and host. Never assume sequential channel IDs; keep actual IDs from discovery.
- When a camera disappears during discovery, keep its reference and mark it `unavailable`; only clear slots when the user confirms permanent deletion of the NVR/camera. Never panic.
- SQLite is the single source of truth; JSON is only for secret-free import/export. Do not write to the database every frame.
- CRUD operations must have validation, pending/error states, and must not lose the current View on error.

## 2. NVR Management & Camera Registry (MUST)

Mandatory flow: **Add NVR → Test Connection → Authenticate → Device Info → Discover Cameras → Persist Registry → Device Tree → Custom View → Save → Play**.

- **Independent NVR identity**: Internal UUID stays constant when changing IP, port, name, or password. Store `name`, `host`, `http_scheme`, `http_port`, `rtsp_port`, `username`, encrypted credential metadata, plus optional `model`, `serial`, `firmware`, `channel_count`, `last_successful_sync`, status/capabilities. Port 8000 is optional provider only, not required in P0.
- **Add/Edit NVR form**: Must support Test Connection, Discover/Refresh Cameras, Save, and Cancel. Distinguish DNS/network, timeout, TLS, authentication, permission, and unsupported API errors. Only report authentication success when actually verified; discovery may fail even if auth succeeds. Allow saving unverified config or manual channels if user confirms, with clear status.
- **ISAPI discovery**: Probe `GET /ISAPI/System/deviceInfo`, `/ISAPI/ContentMgmt/InputProxy/channels`, `/ISAPI/ContentMgmt/InputProxy/channels/status`, `/ISAPI/Streaming/channels`; verify endpoints for DVR/analog and real firmware. Use HTTP Digest adapter. Never assume `InputProxy` always has data or that channel/stream IDs follow `101/102`.
- **Camera Registry**: Single source of truth for all Views. Each camera has `camera_id` UUID, `device_id`, `channel_id`, `name`, main/sub stream metadata, `enabled`/`availability` status, `last_seen`, and `source` (`discovered | manual`). Codec, resolution, bitrate are optional—never fabricate missing data.
- **Reconciliation**: Reconcile by NVR and verified `channel_id`; preserve `camera_id` UUID for the same channel/camera. If device replacement or uncertain channel identity is detected, warn for confirmation—never auto-assign a new camera into an old View. Never merge by camera name. Never overwrite user `alias` with discovery name.
- **Safe refresh**: Failed or partial discovery MUST NOT delete existing inventory. Only mark missing after a complete, trustworthy inventory result; preserve `camera_id` and `ViewSlot`. Refresh must support cancellation, generation ID, timeout, and bounded concurrency; discard stale responses after NVR edit/delete.
- **Offline-first Device Tree**: Persist cached inventory and render Device Tree immediately on startup, even when NVRs are offline. Separate NVR `reachable/authenticated`, camera `availability`, and stream `Playing/Stale`. `Unknown` ≠ `Offline`. Never open RTSP to probe all cameras.
- **Multi-NVR concurrency**: Manage multiple NVRs concurrently without holding idle sessions/heartbeats if ISAPI/RTSP does not need them. Health checks are on-demand and rate-limited; never block startup/UI. Open streams only for the active View; discovery must not consume video decoders.
- **NVR deletion & updates**: On NVR delete, list affected Views, require confirmation, stop related sessions, clear affected slots, and delete ciphertext in the same transaction without altering other slots. Changing IP/password must preserve Views and invalidate old connections.

## 3. Custom View Management (MUST)

- **Multi-NVR Views**: Multiple Saved Views independent of NVRs. View UUID, name, layout `1/4/9/16`, slots, optional single `startup_view_id` in `app_settings`. One View may hold 16 cameras from 16 different NVRs.
- **UI & Editor**: Saved Views list, Device Tree with search/filter, View Editor, Live Grid. Editor supports create, edit, rename, duplicate, delete, drag/drop camera to slot, select slot then assign, swap/move, replace, clear. Empty slots are valid; partial layouts can be saved.
- **Draft isolation**: Editor edits an independent draft. Save validates and commits in a single SQLite transaction; Cancel discards draft; switching Views with unsaved edits prompts Save/Discard/Cancel. Save errors preserve both draft and saved config. Editing must not open video for the entire Device Tree; any preview must obey the stream budget.
- **Slot rules**: Zero-based, row-major positions, unique within layout. When shrinking layout size, if cameras lie outside the new bounds, require confirmation before removing them from draft; Cancel keeps them. Never auto-compact or reorder cameras. Duplicate View assigns a new UUID and preserves slot mapping.
- **Late binding**: `ViewSlot` stores only `camera_id` and `quality` (`Auto | Main | Sub`)—never host, username, password, or RTSP URL. Resolve `ViewSlot → Camera Registry → NVR → credentials/stream metadata` at playback time. Never serialize runtime/player state into View.
- **View activation**: Restore exact slot order and reconcile desired streams; offline/missing cameras show a placeholder in their original slot without auto-replacement. Cameras with identical source/quality share session/texture when feasible; only one View is active by default. Stop streams with zero remaining consumers on View close/switch.
- **Startup & Playback return**: Restore saved config on startup before network discovery. If `startup_view_id` is missing, show View list or empty grid—never pick randomly. Deleting the default View must clear or re-select `startup_view_id`. P0 Playback uses one camera from Saved View without altering Live View layout; returning to Live restores the exact View and slots.

## 4. Acceptance Scenarios (MUST Test)

| Scenario | Expected Result |
|---|---|
| Add 2 NVRs with identical `channel_id` or camera name | Distinct `camera_id`s; Device Tree grouped correctly |
| Create View 9 & View 16 with multi-NVR cameras | Save/restart restores exact slots including empty ones |
| Assign 16 cameras from 16 NVRs | Max 16 unique active streams; no off-View streams opened |
| Refresh renames camera or changes NVR IP | View preserves mapping; metadata & connection update |
| Refresh timeout or partial response | Cache and View are preserved |
| Camera disappears or NVR goes offline | Placeholder in original slot; other tiles keep playing |
| Swap/replace/clear, resize, duplicate, cancel | Mapping accurate; original View untouched on cancel |
| Delete NVR or default View | Confirmation, consistent reference cleanup, no orphan credentials/sessions |
| Switch View with overlapping cameras | Reuse valid streams, stop excess streams |
| Save error or restart while NVR offline | Valid saved config remains readable; no View loss |
| Live → Playback → Live | Restores previous View and slots; no background Live streams |
