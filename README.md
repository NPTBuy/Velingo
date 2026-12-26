# Velingo

Ứng dụng desktop Windows siêu nhẹ (Rust + Tauri v2, HTML/CSS/JS thuần) chụp vùng màn hình trong RAM, nhận diện chữ cục bộ bằng **Windows OCR** và dịch tiết kiệm token qua **Gemini API**, kèm dự phòng tự động sang **Cloudflare Workers AI** khi chạm hạn mức.

## Tính năng nổi bật

- **Chụp dịch ưu tiên OCR cục bộ:** Đọc chữ trực tiếp bằng `Windows.Media.Ocr` (tiết kiệm token, có nhánh **OCR Copy** offline 0 token và bộ đệm RAM 30 lần dịch gần nhất), tự chuyển sang AI Vision khi ảnh khó đọc.
- **Tinh chỉnh vùng chọn trực quan & chuẩn đa màn hình DPI:** Kéo chọn xong có thể chỉnh lại 8 chấm góc/cạnh, di chuyển khung, xác nhận bằng thanh công cụ nổi (**Dịch**, **Vision**, **Chép OCR**, **Hủy** — tự tránh Taskbar), `Enter` hoặc nhấp đúp; chuẩn tọa độ trên đa màn hình khác DPI (100% / 125% / 150%). Có thể tắt bước xác nhận trong Cài đặt để thả chuột chụp ngay.
- **Tự đổi 3 phím tắt toàn cục:** Tùy chỉnh trực tiếp trong Cài đặt và áp dụng ngay không cần khởi động lại app (mặc định `Alt+Q`, `Alt+W`, `Alt+C`).
- **Dự phòng tự động Cloudflare Workers AI:** Khi Gemini trả `429`/`503` (hoặc chưa cấu hình Gemini Key), tự chuyển sang Cloudflare Workers AI (`@cf/google/gemma-4-26b-a4b-it`, miễn phí 10.000 Neurons/ngày) và tạm nghỉ Gemini 15 phút trong RAM sau lỗi `429`.
- **Ước tính lượt gọi & hạn mức trong Cài đặt:** Theo dõi cục bộ số lượt gọi, token Gemini (Primary/Fallback), Neurons Cloudflare và lượt OCR Offline tiết kiệm được tại `%APPDATA%\Velingo\usage.json` (< 1 KB).

## Cài đặt & Sử dụng

### Cách 1: Tải bản phát hành sẵn (khuyên dùng)

1. Vào mục **Releases** trên GitHub của repo và tải file `velingo-v1.0.2-win-x64.zip` (giải nén để lấy `velingo.exe`) hoặc tải trực tiếp `velingo.exe`.
2. Chạy trực tiếp `velingo.exe` (ứng dụng ẩn gọn ở khay hệ thống / System Tray, tự giới hạn 1 tiến trình chạy nền duy nhất mỗi phiên Windows, yêu cầu Windows 10/11 có sẵn WebView2 Runtime).
3. Nhấp biểu tượng **Velingo** ở khay hệ thống → **Cài đặt...** → dán **Gemini API Key** và/hoặc **Cloudflare Account ID + API Token** rồi bấm **Lưu cài đặt**.

#### Lưu ý cảnh báo Windows SmartScreen

Velingo là phần mềm mã nguồn mở cá nhân chưa mua chứng chỉ ký số thương mại (Code Signing Certificate), nên Microsoft Edge và Windows Defender SmartScreen có thể hiển thị cảnh báo ở lần tải hoặc mở đầu tiên:

- **Khi tải bằng trình duyệt (Edge/Chrome):** bấm vào biểu tượng dấu `…` cạnh file tải xuống → **Giữ lại (Keep)** → **Hiển thị thêm (Show more)** → **Vẫn giữ lại (Keep anyway)**.
- **Khi mở `velingo.exe` lần đầu trên Windows:** bấm **More info (Thông tin thêm)** → **Run anyway (Vẫn chạy)**.

Bạn có thể đối chiếu mã **SHA-256** (`Get-FileHash <tên-file> -Algorithm SHA256`) cho bản phát hành `v1.0.2`:

| File | SHA-256 |
| --- | --- |
| `velingo.exe` | `47a0da35eafc5302cd7416222844910a68946625fb2d0ab86dee7a7a6ce99ad3` |
| `velingo-v1.0.2-win-x64.zip` | `6d28c731f938bc0579b5950c0beed0ad137a2b78a7cd44aa102826798441a3a7` |

### Cách 2: Tự build từ mã nguồn

Yêu cầu: Windows 10/11 và Rust toolchain (`cargo`).

```powershell
# Chạy toàn bộ unit test
cargo test --manifest-path src-tauri/Cargo.toml

# Build bản phát hành tối ưu (LTO + strip)
cargo build --release --manifest-path src-tauri/Cargo.toml
```

File thực thi xuất ra tại `src-tauri\target\release\velingo.exe`.

## Cấu hình cục bộ & Bảo mật

- Cấu hình được lưu cục bộ trên máy bạn tại `%APPDATA%\Velingo\config.json` (và bộ đếm tại `%APPDATA%\Velingo\usage.json`), **tuyệt đối không lưu khóa API trong mã nguồn và không đẩy lên Git** (`.gitignore` đã chặn sẵn `config.json`, `usage.json`, `.env`, `*.key`, `*.pem`).
- Xem mẫu cấu trúc đầy đủ tại [config.example.json](config.example.json):
  - **Gemini API:** Hỗ trợ cả khóa Google AI Studio và Vertex AI Express Mode (`endpoint_mode: "auto"` tự nhận diện).
  - **Cloudflare Workers AI:** Điền `cf_account_id` và `cf_api_token` (quyền `Workers AI Read`) để bật dự phòng tự động.
  - **Windows OCR tiếng Nhật (tùy chọn):** Cài thêm gói ngôn ngữ *Japanese* (kèm *Optical character recognition*) trong **Windows Settings → Time & language → Language & region**; nếu chưa cài, Velingo vẫn tự chuyển sang AI Vision.

## Giấy phép

Phát hành theo giấy phép [MIT](LICENSE).
