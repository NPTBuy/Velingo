use image::{Rgba, RgbaImage};
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::Foundation::{GlobalFree, HANDLE};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

const DARK_LUMA_THRESHOLD: f32 = 90.0;
const DARK_RETRY_MIN_CHARS: usize = 4;
const CF_UNICODETEXT: u32 = 13;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OcrOutput {
    pub text: String,
    pub language_tag: String,
}

pub fn normalize_ocr_text(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_ended_sentence = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if !out.is_empty() {
            if prev_ended_sentence || starts_with_bullet(trimmed) {
                out.push('\n');
            } else {
                out.push(' ');
            }
        }

        out.push_str(trimmed);
        prev_ended_sentence = ends_with_sentence_break(trimmed);
    }

    out
}

pub fn is_usable_ocr_text(text: &str) -> bool {
    meaningful_char_count(text) >= 2
}

pub fn average_luminance(img: &RgbaImage) -> f32 {
    let total = (img.width() as u64) * (img.height() as u64);
    if total == 0 {
        return 255.0;
    }
    let sum: f64 = img
        .pixels()
        .map(|p| 0.299 * p[0] as f64 + 0.587 * p[1] as f64 + 0.114 * p[2] as f64)
        .sum();
    (sum / total as f64) as f32
}

pub fn invert_grayscale_for_ocr(img: &RgbaImage) -> RgbaImage {
    let mut out = RgbaImage::new(img.width(), img.height());
    for (dst, src) in out.pixels_mut().zip(img.pixels()) {
        let luma = (0.299 * src[0] as f32 + 0.587 * src[1] as f32 + 0.114 * src[2] as f32)
            .round()
            .clamp(0.0, 255.0) as u8;
        let inv = 255u8.saturating_sub(luma);
        *dst = Rgba([inv, inv, inv, 255]);
    }
    out
}

pub fn recognize_image(img: &RgbaImage) -> Result<OcrOutput, String> {
    let (en_engine, ja_engine) = resolve_ocr_engines()?;
    let first = recognize_with_engines(img, &en_engine, &ja_engine)?;

    // Retry dark UI captures with an inverted grayscale copy in RAM; original color image stays intact for Vision.
    if average_luminance(img) < DARK_LUMA_THRESHOLD
        && meaningful_char_count(&first.text) < DARK_RETRY_MIN_CHARS
    {
        let inverted = invert_grayscale_for_ocr(img);
        if let Ok(second) = recognize_with_engines(&inverted, &en_engine, &ja_engine) {
            if meaningful_char_count(&second.text) > meaningful_char_count(&first.text) {
                return Ok(second);
            }
        }
    }

    Ok(first)
}

pub fn copy_text_to_clipboard(text: &str) -> Result<(), String> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();

    unsafe {
        OpenClipboard(None).map_err(|e| format!("Không thể mở Clipboard: {e}"))?;
        let res = (|| -> Result<(), String> {
            EmptyClipboard().map_err(|e| format!("Không thể xóa Clipboard: {e}"))?;
            let hmem = GlobalAlloc(GMEM_MOVEABLE, byte_len)
                .map_err(|e| format!("Lỗi cấp phát bộ nhớ Clipboard: {e}"))?;
            let ptr = GlobalLock(hmem);
            if ptr.is_null() {
                let _ = GlobalFree(Some(hmem));
                return Err("Không thể khóa bộ nhớ Clipboard.".to_string());
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr as *mut u16, wide.len());
            let _ = GlobalUnlock(hmem);

            if let Err(e) = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))) {
                let _ = GlobalFree(Some(hmem));
                return Err(format!("Không thể ghi vào Clipboard: {e}"));
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        res
    }
}

fn recognize_with_engines(
    img: &RgbaImage,
    en_engine: &Option<(String, OcrEngine)>,
    ja_engine: &Option<(String, OcrEngine)>,
) -> Result<OcrOutput, String> {
    let bitmap = rgba_to_software_bitmap(img)?;

    if let Some((en_tag, engine)) = en_engine {
        let en_raw = run_engine(engine, &bitmap)?;
        let en_text = normalize_ocr_text(&en_raw);

        if let Some((ja_tag, ja_eng)) = ja_engine {
            if should_try_japanese(&en_text) {
                if let Ok(ja_raw) = run_engine(ja_eng, &bitmap) {
                    let ja_text = normalize_ocr_text(&ja_raw);
                    if contains_japanese_script(&ja_text)
                        && meaningful_char_count(&ja_text) >= meaningful_char_count(&en_text)
                    {
                        return Ok(OcrOutput {
                            text: ja_text,
                            language_tag: ja_tag.clone(),
                        });
                    }
                }
            }
        }

        return Ok(OcrOutput {
            text: en_text,
            language_tag: en_tag.clone(),
        });
    }

    if let Some((ja_tag, ja_eng)) = ja_engine {
        let ja_raw = run_engine(ja_eng, &bitmap)?;
        return Ok(OcrOutput {
            text: normalize_ocr_text(&ja_raw),
            language_tag: ja_tag.clone(),
        });
    }

    let fallback = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| format!("Không thể khởi tạo Windows OCR: {e}"))?;
    let raw = run_engine(&fallback, &bitmap)?;
    Ok(OcrOutput {
        text: normalize_ocr_text(&raw),
        language_tag: "user-profile".to_string(),
    })
}

fn ends_with_sentence_break(line: &str) -> bool {
    matches!(
        line.chars().last(),
        Some('.' | '?' | '!' | '。' | ':' | '？' | '！' | '：')
    )
}

fn starts_with_bullet(line: &str) -> bool {
    line.starts_with("- ")
        || line.starts_with("* ")
        || line.starts_with("– ")
        || line.starts_with("— ")
        || line.starts_with('•')
        || line.starts_with('・')
}

fn rgba_to_software_bitmap(img: &RgbaImage) -> Result<SoftwareBitmap, String> {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Err("Ảnh OCR rỗng.".to_string());
    }

    // Windows.Media.Ocr works natively with BGRA8 pixel layout.
    let mut bgra = Vec::with_capacity((w as usize) * (h as usize) * 4);
    for px in img.pixels() {
        bgra.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
    }

    let writer = DataWriter::new().map_err(|e| format!("Lỗi tạo DataWriter: {e}"))?;
    writer
        .WriteBytes(&bgra)
        .map_err(|e| format!("Lỗi ghi buffer OCR: {e}"))?;
    let buffer = writer
        .DetachBuffer()
        .map_err(|e| format!("Lỗi tách buffer OCR: {e}"))?;

    SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        w as i32,
        h as i32,
        BitmapAlphaMode::Premultiplied,
    )
    .map_err(|e| format!("Lỗi tạo SoftwareBitmap: {e}"))
}

fn resolve_ocr_engines() -> Result<(Option<(String, OcrEngine)>, Option<(String, OcrEngine)>), String> {
    let langs = OcrEngine::AvailableRecognizerLanguages()
        .map_err(|e| format!("Không thể liệt kê gói ngôn ngữ OCR: {e}"))?;

    let mut en_engine: Option<(String, OcrEngine)> = None;
    let mut ja_engine: Option<(String, OcrEngine)> = None;

    for lang in langs {
        let Ok(tag_h) = lang.LanguageTag() else {
            continue;
        };
        let tag = tag_h.to_string();
        let lower = tag.to_ascii_lowercase();

        if en_engine.is_none() && (lower == "en" || lower.starts_with("en-")) {
            if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang) {
                en_engine = Some((tag, engine));
            }
        } else if ja_engine.is_none() && (lower == "ja" || lower.starts_with("ja-")) {
            if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang) {
                ja_engine = Some((tag, engine));
            }
        }
    }

    Ok((en_engine, ja_engine))
}

fn run_engine(engine: &OcrEngine, bitmap: &SoftwareBitmap) -> Result<String, String> {
    let result = engine
        .RecognizeAsync(bitmap)
        .map_err(|e| format!("Lỗi gọi RecognizeAsync: {e}"))?
        .join()
        .map_err(|e| format!("Lỗi thực thi OCR: {e}"))?;

    let lines = result
        .Lines()
        .map_err(|e| format!("Lỗi đọc dòng OCR: {e}"))?;

    let mut out = Vec::new();
    for line in lines {
        if let Ok(text) = line.Text() {
            out.push(text.to_string());
        }
    }
    Ok(out.join("\n"))
}

fn should_try_japanese(en_text: &str) -> bool {
    let non_ws = en_text.chars().filter(|c| !c.is_whitespace()).count();
    if non_ws == 0 {
        return true;
    }
    let ascii_letters = en_text.chars().filter(|c| c.is_ascii_alphabetic()).count();
    ascii_letters < 4 || (ascii_letters as f32 / non_ws as f32) < 0.55
}

fn contains_japanese_script(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(
            c as u32,
            0x3040..=0x309F |
            0x30A0..=0x30FF |
            0x4E00..=0x9FFF
        )
    })
}

fn meaningful_char_count(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphanumeric()).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn joins_hard_wrapped_mid_sentence_lines_with_space() {
        let raw = "Rust is a systems programming\nlanguage focused on safety\nand performance.";
        assert_eq!(
            normalize_ocr_text(raw),
            "Rust is a systems programming language focused on safety and performance."
        );
    }

    #[test]
    fn preserves_newlines_after_sentence_breaks_and_before_bullets() {
        let raw = "First sentence.\nSecond line?\nThird!\n日本語の文。\nNote:\n- Bullet one\ncontinues here\n• Bullet two";
        let expected = "First sentence.\nSecond line?\nThird!\n日本語の文。\nNote:\n- Bullet one continues here\n• Bullet two";
        assert_eq!(normalize_ocr_text(raw), expected);
    }

    #[test]
    fn skips_blank_lines_and_trims_whitespace() {
        let raw = "   Hello   \n\n   world.  \n   \nNext line  ";
        assert_eq!(normalize_ocr_text(raw), "Hello world.\nNext line");
    }

    #[test]
    fn usable_ocr_text_requires_at_least_two_alphanumeric_chars() {
        assert!(!is_usable_ocr_text(""));
        assert!(!is_usable_ocr_text("a"));
        assert!(!is_usable_ocr_text(" -- ! ? "));
        assert!(is_usable_ocr_text("OK"));
        assert!(is_usable_ocr_text("東京"));
    }

    #[test]
    fn dark_mode_helper_detects_dark_bg_and_inverts_to_light_grayscale() {
        let mut dark = RgbaImage::from_pixel(10, 10, Rgba([20, 20, 25, 255]));
        dark.put_pixel(5, 5, Rgba([240, 240, 240, 255]));

        assert!(average_luminance(&dark) < DARK_LUMA_THRESHOLD);

        let inverted = invert_grayscale_for_ocr(&dark);
        assert_eq!(*inverted.get_pixel(0, 0), Rgba([234, 234, 234, 255]));
        assert_eq!(*inverted.get_pixel(5, 5), Rgba([15, 15, 15, 255]));
        // Original pixel remains unchanged for Vision path.
        assert_eq!(*dark.get_pixel(0, 0), Rgba([20, 20, 25, 255]));
    }
}
