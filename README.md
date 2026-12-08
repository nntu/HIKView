# HikView

> **Ngôn ngữ:** Tiếng Việt | [English](./README.EN.md)

Ứng dụng desktop nhẹ **Multi-NVR Live & Playback Viewer** dành cho thiết bị Hikvision qua mạng LAN/VPN, được xây dựng bằng Rust với `eframe`/`egui` (`glow`) và `libmpv`.

> **Mục tiêu thiết kế:** Hoạt động ổn định 24/7, tiêu tốn ít CPU/RAM, không transcoding, giải mã phần cứng qua `libmpv`, và lưu trữ thông tin đăng nhập mã hóa độc lập không phụ thuộc OS keyring hay server ngoài.

---

## Tính năng

### Đã triển khai (P0 / G0–G3)
- **Quản lý nhiều NVR & Khám phá thiết bị (Discovery)**
  - Thêm, sửa, xóa và kiểm tra kết nối/xác thực tới nhiều đầu ghi Hikvision NVR.
  - Quét danh sách camera qua ISAPI HTTP Digest (`/ISAPI/ContentMgmt/InputProxy/channels` & `/ISAPI/Streaming/channels`, có cơ chế fallback khi thiếu quyền) hoặc khai báo kênh thủ công.
  - Đối soát Camera Registry bảo toàn định danh và giao diện Cây thiết bị (Device Tree) + bảng Quản lý thiết bị (Device Management) hoạt động offline-first.
- **Custom Live View (Lưới `1 / 4 / 9 / 16` ô)**
  - Phối hợp camera từ nhiều NVR khác nhau vào các View đã lưu; tự động tải View mặc định đã cấu hình (hoặc View đầu tiên) ngay khi khởi động.
  - Kéo-thả camera từ Device Tree trực tiếp vào ô Live View, kéo-thả để hoán đổi vị trí giữa các ô, lưu hoặc hủy thay đổi bố cục.
  - Nhấn đúp chuột hoặc bấm **Full** để phóng to toàn màn hình một ô; tự động chuyển luồng `Main`/`Sub`, cơ chế reconnect có giới hạn kèm backoff và thống kê chẩn đoán từng luồng.
- **Xem lại một camera (Playback)**
  - Mở Playback trực tiếp từ ô trong Saved View.
  - Lịch hiển thị các ngày có bản ghi, timeline 24 giờ theo múi giờ địa phương (hỗ trợ DST), tìm kiếm bản ghi ISAPI có phân trang và tua (seek) có debounce.
  - Chuyển đổi mượt mà giữa Live ↔ Playback và khôi phục nguyên trạng View/vị trí ô trước đó.
- **Bảo mật, Lưu trữ & Đa ngôn ngữ**
  - Cơ sở dữ liệu SQLite cục bộ (`rusqlite` bundled, chế độ WAL, migration theo phiên bản) kết hợp mã hóa thông tin đăng nhập bằng **AES-256-GCM** (`master.key`).
  - Giao diện nền tối (Dark theme) hỗ trợ tiếng Việt (`language/vi.json`) và tiếng Anh (`language/en.json`).

### Lộ trình tiếp theo (P1 / P2)
- **P1:** Xem lại đồng bộ 4 camera, xuất clip (remux), tự động xoay vòng View (auto-rotate), chế độ Kiosk, Secure Mode (Master Password với Argon2id).
- **P2:** Xem lại 9/16 camera, điều khiển PTZ, hỗ trợ đa màn hình, Android TV.

**Nền tảng desktop mục tiêu:** Windows x64 và macOS (ARM64 / x64).

---

## Công nghệ sử dụng

| Thành phần | Lựa chọn |
|---|---|
| Ngôn ngữ | Rust (edition 2024, toolchain `1.100.1`) |
| Giao diện (GUI) | `eframe` / `egui` (`0.38.0`, backend OpenGL `glow`) |
| Video | `libmpv` (FFI động qua `libloading`) |
| Giao thức | RTSP (mặc định TCP) & ISAPI HTTP Digest |
| Async / HTTP / XML | `tokio`, `reqwest` (`rustls-tls`), `quick-xml` |
| Lưu trữ | SQLite (`rusqlite` bundled, WAL, SQL migration theo phiên bản) |
| Bảo mật | `aes-gcm`, `argon2`, `secrecy`, `zeroize` |

---

## Build & Chạy ứng dụng

### 1. Rust Toolchain
- Cài đặt Rust qua [rustup](https://rustup.rs/).
- [rust-toolchain.toml](./rust-toolchain.toml) cố định phiên bản Rust `1.100.1` kèm `rustfmt` và `clippy` (trên Windows sử dụng target `x86_64-pc-windows-msvc`).

### 2. Thư viện `libmpv` & Lệnh theo nền tảng

#### Windows (x64)
Thư viện `libs/libmpv-2.7z` đã được đóng gói sẵn trong repository. Script [build.ps1](./build.ps1) sẽ tự động giải nén `libmpv-2.dll` (qua `7z` hoặc `tar` có sẵn trên Windows) và đặt cạnh file thực thi cũng như trong thư mục `dist\windows-x64\`.

```powershell
# Kiểm tra format, check, clippy (-D warnings), chạy toàn bộ test và build
.\build.ps1 -Check

# Build bản release và đóng gói vào dist\windows-x64\
.\build.ps1 -Check -Release -Package

# Chạy ứng dụng chính
.\build.ps1 -Run

# Chạy bản POC đa luồng RTSP (G0)
.\build.ps1 -RunExample media_poc
```

Có thể chỉ định đường dẫn `libmpv` khác bằng tham số `-MpvDir <path>` hoặc biến môi trường `$env:MPV_LIB_DIR`.

#### macOS (ARM64 / x64)
```sh
brew install mpv
```
Đảm bảo header và thư viện động `libmpv` có thể được linker tìm thấy (ví dụ `/opt/homebrew/lib` trên Apple Silicon hoặc `/usr/local/lib` trên Intel), sau đó chạy các lệnh Cargo chuẩn:

```sh
cargo fmt --all -- --check
cargo check --all-targets --locked
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo build --release --locked
```

---

## Cấu hình khi chạy

### `config.ini`
Đặt file `config.ini` cạnh `hikview.exe` (được `build.ps1` tự động copy khi build/package):

```ini
[logging]
# Đặt debug=true để mở cửa sổ console Windows; debug=false sẽ ẩn console
debug=false
level=hikview=debug,warn
file=hikview.log
```

Biến môi trường `RUST_LOG` sẽ ghi đè cấu hình `level` khi được thiết lập.

### `config_poc.ini`
Dùng cho `examples/media_poc.rs` để cấu hình sẵn các profile test luồng (`[profile.sub_16]`, `[profile.sub_4]`, `[profile.main_4]`, `[profile.main_1]`, v.v.) mà không lưu mật khẩu NVR trong repository.

---

## Tài liệu tham khảo

- [AGENTS.md](./AGENTS.md) — Quy tắc kỹ thuật, cấu trúc module và các Delivery Gates
- [docs/architecture.md](./docs/architecture.md) — Ranh giới module, mô hình luồng (threading), GL context và kiến trúc bảo mật
- [docs/decisions.md](./docs/decisions.md) — Nhật ký quyết định kiến trúc (ADR)
- [docs/progress.md](./docs/progress.md) — Tiến độ Delivery Gates (`G0`–`G4`)
- [docs/benchmark.md](./docs/benchmark.md) — Kịch bản đo hiệu năng POC và kết quả thực tế

---

## Bảo mật & Quyền riêng tư

- Thông tin đăng nhập NVR được mã hóa bằng **AES-256-GCM** với khóa DEK 256-bit do ứng dụng quản lý (`master.key`).
- Không bao giờ commit cơ sở dữ liệu runtime (`hikview.db`), `master.key`, bản sao lưu hay file log lên git hoặc đưa vào gói phát hành.

---

## Giấy phép (License)

HikView được phát hành theo giấy phép **MIT License**. Xem toàn văn tại [LICENSE](./LICENSE).

### Thông báo bên thứ ba (Third-Party Notices)
HikView nạp động `libmpv` / FFmpeg tại thời điểm chạy (`libmpv-2.dll` trên Windows, `libmpv.2.dylib` trên macOS). Xem [THIRD_PARTY_NOTICES.md](./THIRD_PARTY_NOTICES.md) để biết chi tiết về giấy phép và tuân thủ khi phân phối bản nhị phân.

---

## Tác giả

- **Nguyễn Ngọc Tú**
- Email: <ngoctuct@gmail.com>
- GitHub: <https://github.com/nntu/HIKView>
