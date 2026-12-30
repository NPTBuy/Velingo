# Velingo

[Tiếng Việt](#tiếng-việt) · [English](#english)

---

## Tiếng Việt

**Velingo** là tiện ích desktop gọn nhẹ, chạy portable trên Windows 10/11 x64 (xây dựng bằng Rust + Tauri v2 và HTML/CSS/JS thuần, đóng gói thành 1 tệp `.exe` duy nhất). Ứng dụng chụp nhanh bất kỳ vùng màn hình nào ngay trong RAM, nhận diện văn bản cục bộ bằng **Windows OCR** và dịch tức thì sang tiếng Việt với khả năng kiểm soát chặt chi phí token — có thể dùng ngay chế độ **0 token AI** mà không cần API key.

### Tính năng nổi bật (v1.1.0)

- **3 chế độ tiết kiệm token linh hoạt:**
  - `ocr_google` (**Siêu tiết kiệm — 0 token AI**): Windows OCR cục bộ → **Google Translate** (`POST application/x-www-form-urlencoded` thuần Rust, tự tách đoạn dài an toàn UTF-8, chuẩn hóa đoạn Latin viết hoa toàn bộ sang Sentence case và chọn ngôn ngữ nguồn `sl=` thông minh). Cam kết **không gọi AI ngầm** khi OCR không đọc được chữ hoặc Google giới hạn tốc độ (`429`/`403`).
  - `ocr_first` (**Cân bằng — mặc định**): Windows OCR cục bộ → dịch văn bản bằng AI Text (tiết kiệm ~60–80% token), tự động chuyển sang AI Vision khi ảnh khó đọc hoặc thiếu gói OCR.
  - `vision_direct` (**Chuẩn xác**): Gửi trực tiếp ảnh chụp lên AI Vision.
- **Tối ưu độ chính xác OCR không tốn thêm token:**
  - Tách riêng 2 pipeline xử lý ảnh: bản ảnh gửi AI Vision giữ nguyên giới hạn `<= 1024px` (không tăng token), trong khi bản ảnh đưa vào Windows OCR được phóng to thông minh theo kích thước vùng chụp (`3x`/`2x`/`1x`) kèm làm nét nhẹ, tối đa `2400px`.
  - OCR đa lượt có chấm điểm chất lượng: kết hợp ảnh gốc, **Adaptive Thresholding Bradley** (tách chữ viền trắng trên nền tối và ánh sáng không đều) và đảo màu kéo giãn tương phản cho **Dark Mode**; tự động dọn văn bản chuẩn tiếng Anh & CJK (nối gạch nối ngắt dòng, xóa dấu cách thừa CJK, sửa lỗi chữ `I`/từ viết tắt/`0`/`1` thường gặp ở font truyện tranh, lọc dòng nhiễu đồ họa).
- **Overlay 5 nút & Sửa OCR ngay trên Popup:**
  - Kéo chọn vùng chụp có thể tinh chỉnh 8 điểm góc/cạnh, chuẩn tọa độ trên đa màn hình khác DPI (100%/125%/150%), xác nhận bằng thanh công cụ 5 nút (**GG (0đ)**, **AI**, **Vision**, **Chép OCR**, **Hủy**), `Enter` hoặc nhấp đúp (có thể tắt bước xác nhận trong Cài đặt).
  - Popup kết quả hỗ trợ nâng cấp 1 chạm **`Dịch lại bằng AI`** / **`Dịch lại bằng Ảnh`**, cùng nút **`Sửa`** gọn trên thanh tiêu đề để chỉnh nhanh 1–2 ký tự OCR đọc nhầm rồi dịch lại ngay bằng **GG (0đ)** hoặc **AI** (`Ctrl+Enter` dịch nhanh, `Esc` thoát khung sửa) mà không cần chụp lại màn hình.
- **Cache RAM tách biệt, Dự phòng Cloudflare & Thống kê cục bộ:**
  - Bộ đệm RAM 30 mục tách riêng 3 không gian khóa (`ocr_gg:`, `ocr_ai:`, `img:`) để kết quả từng chế độ không ghi đè nhau.
  - Hỗ trợ tùy chỉnh 3 phím tắt toàn cục (mặc định `Alt+Q`, `Alt+W`, `Alt+C`), dự phòng tự động **Cloudflare Workers AI** (`@cf/google/gemma-4-26b-a4b-it`, miễn phí 10.000 Neurons/ngày) khi Gemini gặp `429`/`503`, và theo dõi lượt gọi 0 token / ước tính hạn mức tại `%APPDATA%\Velingo\usage.json` (< 1 KB).

### Tải về, Cài đặt nhanh & Hướng dẫn sử dụng

#### Cách 1: Tải bản portable sẵn (khuyên dùng)

1. Mở mục **Releases** trên GitHub và tải `velingo-v1.1.0-win-x64.zip` (giải nén để lấy `velingo.exe`) hoặc tải trực tiếp `velingo.exe`.
2. Chạy thẳng `velingo.exe` (yêu cầu Windows 10/11 có sẵn WebView2 Runtime). Ứng dụng ẩn gọn trong khay hệ thống (System Tray) và tự giới hạn 1 tiến trình chạy nền duy nhất.
3. Dùng ngay phím tắt mặc định:
   - `Alt+Q`: Chụp dịch theo chế độ mặc định (hoặc chọn nút **GG (0đ)** ngay trên Overlay mà **không cần API key**).
   - `Alt+W`: Chụp thẳng bằng AI Vision.
   - `Alt+C`: Chụp lấy chữ OCR vào Clipboard (offline, 0 token).
4. Để dùng AI Text / AI Vision, nhấp biểu tượng **Velingo** ở khay hệ thống → **Cài đặt...** → chọn chế độ mặc định và dán **Gemini API Key** (hỗ trợ cả AI Studio lẫn Vertex AI Express) và/hoặc **Cloudflare Account ID + API Token** rồi bấm **Lưu cài đặt**.

> **Lưu ý Windows SmartScreen:** Velingo là dự án mã nguồn mở cá nhân chưa ký chứng chỉ số thương mại, nên Edge/Windows có thể cảnh báo ở lần tải hoặc mở đầu tiên.
> - **Trên trình duyệt (Edge/Chrome):** bấm `…` cạnh tệp tải xuống → **Giữ lại (Keep)** → **Hiển thị thêm (Show more)** → **Vẫn giữ lại (Keep anyway)**.
> - **Khi mở `velingo.exe` lần đầu:** bấm **More info (Thông tin thêm)** → **Run anyway (Vẫn chạy)**.

#### Cách 2: Tự build từ mã nguồn

Yêu cầu: Windows 10/11 và Rust toolchain (`cargo`).

```powershell
# Chạy toàn bộ unit test
cargo test --manifest-path src-tauri/Cargo.toml

# Build bản release tối ưu (LTO + strip)
cargo build --release --manifest-path src-tauri/Cargo.toml
```

Tệp thực thi xuất ra tại `src-tauri\target\release\velingo.exe`. Cấu hình cá nhân được lưu cục bộ tại `%APPDATA%\Velingo\config.json` (xem mẫu tại [config.example.json](config.example.json), không bao giờ đẩy khóa API lên Git). Để bật Windows OCR tiếng Nhật, bạn có thể cài thêm gói ngôn ngữ *Japanese* (kèm *Optical character recognition*) trong **Windows Settings → Time & language → Language & region**.

### Tự do tùy biến & Đóng góp cho dự án

Velingo được xây dựng theo tinh thần tối giản và cởi mở: bạn hoàn toàn có thể tải mã nguồn về tự build, chỉnh sửa giao diện, phím tắt hay bộ lọc OCR theo thói quen sử dụng riêng của mình. Nếu bạn phát hiện lỗi, gặp trường hợp OCR/dịch chưa chuẩn hoặc có ý tưởng giúp Velingo gọn gàng và hữu ích hơn, rất hoan nghênh bạn mở **Issue** hoặc gửi **Pull Request** để cùng hoàn thiện dự án trong tương lai.

### Kiểm tra toàn vẹn tệp (SHA-256 — v1.1.0)

Kiểm tra nhanh bằng PowerShell: `Get-FileHash <tên-tệp> -Algorithm SHA256`.

| File | SHA-256 |
| --- | --- |
| `velingo.exe` | `bba544aa1f37cdabc1816bd6119ea2a685aa73fa208ea4b0cc7d0a01994c8492` |
| `velingo-v1.1.0-win-x64.zip` | `08f284ae4a84b8607c8f4cd52468783d946b4360cadcf6e9fc571c3e4e9f4528` |

---

## English

**Velingo** is a lightweight, portable Windows 10/11 x64 desktop utility (built with Rust, Tauri v2, and vanilla HTML/CSS/JS as a single standalone `.exe`). Capture any region on your screen in RAM, recognize text locally via **Windows OCR**, and translate immediately into Vietnamese while keeping strict control over AI token usage — including a ready-to-use **0-token AI mode** that requires no API key.

### Key Features (v1.1.0)

- **3 Token-Saving Translation Modes:**
  - `ocr_google` (**Ultra-Saver — 0 AI tokens**): Local Windows OCR → **Google Translate** (pure-Rust `POST application/x-www-form-urlencoded` with UTF-8 safe chunking for long passages, ALL CAPS to Sentence case normalization, and smart `sl=` language detection). Strictly **never falls back to AI silently** if OCR misses or Google rate-limits (`429`/`403`).
  - `ocr_first` (**Balanced — default**): Local Windows OCR → AI Text translation (~60–80% token savings), automatically falling back to AI Vision for hard-to-read captures or missing OCR language packs.
  - `vision_direct` (**Accurate**): Sends the cropped image directly to AI Vision.
- **Higher OCR Accuracy at Zero Extra Token Cost:**
  - Separate image pipelines: AI Vision stays capped at `<= 1024px` (zero extra Vision tokens), while Windows OCR receives smart crop-aware upscaling (`3x`/`2x`/`1x`, up to `2400px`) with mild unsharp masking.
  - Multi-pass scored OCR combining the upscaled capture, **Bradley Adaptive Thresholding** (white-outlined text on dark or uneven backgrounds), and contrast-stretched inversion for **Dark Mode**, followed by EN/CJK text cleanup (hyphenated line joining, CJK spacing cleanup, comic-font `I`/contraction/`0`/`1` fixes, and graphic noise removal).
- **5-Button Overlay & Inline OCR Editor:**
  - Adjustable 8-handle selection overlay with accurate mixed-DPI multi-monitor coordinates and a 5-button toolbar (**GG (0đ)**, **AI**, **Vision**, **Chép OCR**, **Hủy**), plus `Enter` or double-click confirmation (optional in Settings).
  - One-click **`Dịch lại bằng AI`** / **`Dịch lại bằng Ảnh`** upgrades in the popup, and a compact **`Sửa`** (Edit) button on the popup header to fix misread OCR characters inline and re-translate via **GG (0đ)** or **AI** (`Ctrl+Enter` to submit, `Esc` to exit edit mode) without recapturing.
- **Isolated RAM Cache, Cloudflare Failover & Local Usage Stats:**
  - 30-entry in-memory LRU cache with 3 isolated key namespaces (`ocr_gg:`, `ocr_ai:`, `img:`).
  - Customizable global hotkeys (`Alt+Q`, `Alt+W`, `Alt+C`), automatic **Cloudflare Workers AI** failover (`@cf/google/gemma-4-26b-a4b-it`, 10,000 free Neurons/day) on Gemini `429`/`503`, and lightweight local counters in `%APPDATA%\Velingo\usage.json` (< 1 KB).

### Download & Quick Start

1. Download `velingo-v1.1.0-win-x64.zip` (extract `velingo.exe`) or `velingo.exe` directly from GitHub **Releases**.
2. Run `velingo.exe` (Windows 10/11 with WebView2 Runtime). Velingo runs quietly in the System Tray as a single background instance.
3. Default hotkeys:
   - `Alt+Q`: Capture & translate using your default mode (or click **GG (0đ)** on the overlay right away — **no API key needed**).
   - `Alt+W`: Capture directly with AI Vision.
   - `Alt+C`: Offline Windows OCR to Clipboard (0 tokens).
4. To enable AI Text / AI Vision, open **Velingo** from the System Tray → **Cài đặt...** (Settings) and enter your **Gemini API Key** (AI Studio or Vertex AI Express) and/or **Cloudflare Account ID + API Token**. Settings are stored locally at `%APPDATA%\Velingo\config.json` (see [config.example.json](config.example.json)).

> **Windows SmartScreen Note:** Because Velingo is an independent open-source app without a commercial code-signing certificate, Edge or Windows Defender SmartScreen may warn on first download/run. Choose **Keep → Show more → Keep anyway** in the browser, and **More info → Run anyway** on Windows, and verify the binary against the [SHA-256 table above](#kiểm-tra-toàn-vẹn-tệp-sha-256--v110).

To build from source on Windows (requires Rust/`cargo`):

```powershell
cargo test --manifest-path src-tauri/Cargo.toml
cargo build --release --manifest-path src-tauri/Cargo.toml
```

### Customize & Contributions

Velingo is built to be simple, hackable, and community-friendly. You are welcome to download the source code, build it yourself, and customize the UI, shortcuts, or OCR rules to match your own workflow. If you run into a bug, spot an OCR/translation edge case, or have ideas to make Velingo better, please feel free to open an **Issue** or submit a **Pull Request** — contributions and feedback are always appreciated!

### License & Author

- **License:** [MIT License](LICENSE)
- **Author:** Phạm Ngọc Trí
