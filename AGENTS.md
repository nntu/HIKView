# AGENTS.md — HikView

> Quy tắc triển khai dành cho coding agent. Phiên bản 0.4 (đã tách rule chi tiết sang `.agents/rules/` để tránh vượt giới hạn 24KB). Đọc toàn bộ trước khi thay đổi code. Các từ MUST / MUST NOT là yêu cầu bắt buộc; SHOULD là mặc định có thể thay đổi nếu giải thích được.

## Rule & Documentation Map

- `.agents/rules/01-nvr-and-views.md` — Domain invariants, NVR Management, ISAPI discovery, Camera Registry, reconciliation, Custom View Management & acceptance scenarios (Mục 4, 4A, 4B).
- `.agents/rules/02-storage-and-security.md` — SQLite storage, migrations, schema, Independent credential storage (Automatic/Secure modes, AES-256-GCM, Argon2id), redaction, TLS & security (Mục 4C, 4D, 8).
- `.agents/rules/03-media-live-playback.md` — Live View stream lifecycle/budget/backoff, Media/OpenGL/FFI/libmpv safety, Playback search/timeline/seek, Open-source reuse & Benchmarks (Mục 5, 6, 7, 9, 13).
- `.agents/rules/04-changelog.md` — Quy tắc bắt buộc lưu trữ changelog theo ngày tại `changelog/<YYYY-MM-DD>.md` sau mỗi lần cập nhật mới.
- `docs/architecture.md` — Kiến trúc module, luồng dữ liệu, mô hình thread & GL context.
- `docs/decisions.md` — Architecture Decision Records (ADR).
- `docs/progress.md` — Theo dõi Delivery Gates (G0–G4) và báo cáo tiến độ.
- `docs/benchmark.md` — Kịch bản đo, thông số môi trường và log kết quả POC/soak.

---

## 1. Product contract

HikView là ứng dụng desktop **Lightweight Multi-NVR Live & Playback Viewer** cho Hikvision qua LAN/VPN, không phải VMS. Ưu tiên ổn định 24/7, ít tài nguyên, không transcoding.

- **P0**: CRUD NVR, kiểm tra xác thực, discovery ISAPI, đồng bộ lại và cache danh sách camera, khai báo thủ công, Device Tree; Custom View 1/4/9/16 ô, camera từ NVR bất kỳ, drag/drop, lưu và khôi phục View; fullscreen; Main/Sub; reconnect; Playback một camera, calendar, timeline 24h, seek theo thời gian.
- **P1**: playback đồng bộ 4 camera, export clip, auto-rotate, kiosk, Secure Mode (Master Password).
- **P2**: playback 9/16, PTZ, nhiều màn hình, Android TV.
- **Đích desktop**: Windows x64 và macOS ARM64/x64. Android TV không thuộc MVP.
- Không mở rộng phạm vi P1/P2 trước khi P0 đạt hoặc có yêu cầu rõ ràng.

## 2. Stack và quyết định kiến trúc

| Thành phần | Quyết định |
|---|---|
| Language | Rust stable, edition 2024 nếu dependencies tương thích |
| GUI | `eframe` / `egui`, `glow` backend |
| Video | `libmpv` qua binding đã kiểm chứng hoặc FFI mỏng |
| Protocol | RTSP TCP mặc định; ISAPI HTTP Digest cho discovery/recording search |
| Async | `tokio`; bounded channels; cancellation |
| HTTP/XML | `reqwest` + Digest adapter; `quick-xml` |
| Data | SQLite + `rusqlite` (`bundled`), versioned SQL migrations, `uuid`; JSON chỉ import/export |
| Secrets | AES-256-GCM (`aes-gcm`), Argon2id (`argon2`), `secrecy`, `zeroize`, application-managed key; không phụ thuộc OS keyring |
| Diagnostics | `tracing`, `thiserror` |
| Build | Cargo, GitHub Actions, native `libmpv` package |

MUST giữ một crate ứng dụng, modular monolith. Không cần DB server, WebView, HTTP server cục bộ, HCNetSDK, GStreamer, libVLC, broker, transcoding hoặc plugin system trong P0. Không thêm dependency nếu thư viện hiện có đã đáp ứng. Pin toolchain đã kiểm thử và commit `Cargo.lock`; không tự nâng dependency hàng loạt. Không đoán phiên bản crate/API: kiểm tra tài liệu và compile POC.

## 3. Cấu trúc repository mục tiêu

```text
hikview/
├── AGENTS.md
├── .agents/rules/
│   ├── 01-nvr-and-views.md
│   ├── 02-storage-and-security.md
│   └── 03-media-live-playback.md
├── README.md
├── Cargo.toml
├── Cargo.lock
├── rust-toolchain.toml
├── .gitignore
├── .github/workflows/
│   ├── ci.yml
│   └── release.yml
├── src/
│   ├── main.rs                 # bootstrap, runtime, native library check
│   ├── lib.rs                  # modules phục vụ test
│   ├── app.rs                  # app state, commands/events, mode switching
│   ├── core/                   # device, camera, view, error (no UI/FFI/network)
│   ├── storage/                # database worker, migration, repositories/
│   ├── security/               # crypto, key_manager, credentials, redaction
│   ├── providers/              # isapi, digest, manual
│   ├── devices/                # manager, discovery, registry, health
│   ├── views/                  # manager, layout
│   ├── media/                  # mpv (FFI), renderer (GL/FBO/texture), events
│   ├── live/                   # manager, registry, reconnect
│   ├── playback/               # manager, search, timeline
│   ├── ui/                     # sidebar, dialogs, device_tree, view_editor, camera_grid, playback_view, settings
│   └── diagnostics/            # metrics
├── examples/media_poc.rs
├── tests/                      # fixtures/, unit & integration tests
├── assets/
├── migrations/                 # 0001_initial.sql, 0002_indexes.sql, ...
├── config/example.json         # import/export sample, no secrets
├── scripts/                    # platform build/package/benchmark scripts
└── docs/
    ├── architecture.md
    ├── decisions.md
    ├── benchmark.md
    └── progress.md
```

Không tạo hàng loạt file Rust rỗng trước khi gate cần. `providers/hikvision.rs`, `media/stream_adapter.rs`, `playback/clock.rs`, `playback/sync.rs`, `playback/export.rs` chỉ thêm khi POC/phase tương ứng yêu cầu.

### Dependency direction

`ui -> app -> devices/views/live/playback`; `devices -> providers`; `live/playback -> providers/media`; `core` độc lập UI/FFI/network; `storage` phụ thuộc `core`; `security` quản lý key và mã hóa. UI gửi command và nhận snapshot/event, không trực tiếp mở RTSP hoặc gọi ISAPI. Media renderer chỉ tương tác với GL qua API hẹp; không để raw pointer lan sang domain models. Không xây abstraction đa backend quá sớm; chỉ tách boundary cần thiết cho test và thay thế.

## 4. Coding rules (MUST)

- Rust idiomatic, tên code tiếng Anh; UI tiếng Việt/Anh có thể mở rộng, tránh hardcode chuỗi rải rác. Không tạo framework i18n lớn trong P0.
- Dùng `Result`, typed errors và context; không `unwrap`/`expect`/`panic` trên input mạng, config, GUI hay FFI runtime. Test có thể dùng `expect` với thông báo rõ. Không bỏ qua `Result` quan trọng.
- Không block async runtime/UI. Không giữ lock qua `await` hoặc FFI; tránh global mutable state; bounded channel/queue, cancellation, shutdown rõ ràng. Không spawn task vô hạn hoặc bỏ quên `JoinHandle`.
- Không dùng `sleep` để đồng bộ test; ưu tiên fake clock/mock và deterministic tests. Không test trực tiếp NVR thật trong CI mặc định.
- Thay đổi nhỏ theo gate, không refactor ngoài phạm vi, không tự thay renderer/media engine. Mọi thay đổi kiến trúc đáng kể phải có ADR ngắn (`problem`/`options`/`decision`/`evidence`) trong `docs/decisions.md`.
- Trước khi sửa: đọc code hiện tại, `git status`, `docs/progress.md`; không ghi đè thay đổi người dùng. Sau khi sửa: cập nhật test/docs liên quan, báo files changed, commands, kết quả thực tế, blockers và next gate. Không báo test pass nếu chưa chạy.

## 5. Build, test và CI

Lệnh chuẩn sau khi project được scaffold và native dependencies được cài theo `README.md`:

```sh
cargo fmt --all -- --check
cargo check --all-targets --locked
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --release --locked
```

Dùng `cargo fmt --all` để format trước khi kiểm tra. Nếu native lib không có trên runner, không giả vờ build thành công: ghi blocker, thiết lập dependencies hoặc tách job pure domain có test thật. CI Windows x64, macOS ARM64 và macOS x64 nếu runner/toolchain hỗ trợ; kiểm tra native ABI đúng kiến trúc. Không tuyên bố support platform chỉ dựa vào cross-compile.

Test tối thiểu: SQLite migration/transaction/FK, encryption roundtrip/tamper/wrong key/nonce uniqueness, slot validation, stream diff/refcount/budget, cancellation/backoff, stale frame, XML discovery/search pagination, timezone, seek generation, missing recording, credential redaction. Integration dùng fixtures/mock; real NVR tests opt-in. Release cần smoke test bộ cài trên máy sạch, native library load, license notices và checksums; không dùng secrets trong workflow logs.

## 6. Delivery gates — bắt buộc theo thứ tự

| Gate | Deliverables / exit criteria |
|---|---|
| **G0 Technical POC** | Một cửa sổ egui chạy 1/4/9/16 RTSP từ nhiều NVR; H.264/H.265, xác minh HW decode, texture path, reconnect/cleanup; thử ISAPI discovery/search và playback seek thật; đối chứng `hikvision-rs` trên Windows nếu khả thi. Ghi benchmark và blockers. Không xây full UI trước gate này. |
| **G1 Core** | CRUD/test connection nhiều NVR, Camera Registry/cache/reconcile, Device Tree, domain models, SQLite + encrypted credentials, discovery/manual; tests CRUD, offline startup, identity stability, SQLite migrations, encrypted credential persistence và recovery. |
| **G2 Live** | Saved Views CRUD, draft editor 1/4/9/16, drag/drop/swap/clear/resize, camera từ nhiều NVR, save/restart restore, stream diff, fullscreen, adaptive stream, reconnect, diagnostics; pass acceptance scenarios 4B liên quan Live. |
| **G3 Playback** | Một camera chọn từ Saved View, calendar, timeline, search/seek, timezone, gap/error, mode switching và restore Live View. |
| **G4 Release** | Soak 24–72h, kiểm tra mất mạng/đổi View, CI, package Windows/macOS, license audit, README và benchmark. |

Không tự chuyển gate nếu exit criteria chưa đạt; ghi rõ `PASS`/`FAIL`/`BLOCKED`/`NOT RUN`. Nếu thiếu thiết bị thật, vẫn có thể làm unit/mock tests nhưng G0 thực tế chưa được xác nhận; không gắn nhãn production-ready.

## 7. Agent first task & report format

1. Scaffold Cargo project tối thiểu, `README.md` build prerequisites, schema SQL và mẫu import/export không secrets, `docs/progress.md` / `docs/decisions.md`.
2. Implement `examples/media_poc.rs`: một cửa sổ `eframe`/`egui` (`glow`), một RTSP player, credentials nhập lúc chạy, render đúng context, shutdown sạch.
3. Mở rộng 4/9/16 streams, bounded lifecycle và diagnostics; thực hiện POC search/playback/seek riêng.
4. Báo cáo G0 theo mẫu dưới đây trong `docs/progress.md`. Chỉ bắt đầu G1 khi kết quả cho phép hoặc người dùng chấp nhận ngoại lệ.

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

**Definition of done:** code compile trên môi trường được hỗ trợ, test liên quan pass, không secret leak, lifecycle cleanup được kiểm tra, tài liệu cập nhật, không có tuyên bố hiệu năng chưa đo. Mọi ngoại lệ phải ghi rõ.
