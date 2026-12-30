use image::{Rgba, RgbaImage};
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::Foundation::{GlobalFree, HANDLE};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

const DARK_LUMA_THRESHOLD: f32 = 115.0;
const UNEVEN_LUMA_SPREAD: f32 = 45.0;
const ADAPTIVE_RETRY_MIN_CHARS: usize = 8;
const CF_UNICODETEXT: u32 = 13;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OcrOutput {
    pub text: String,
    pub language_tag: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ImageLighting {
    avg_luma: f32,
    is_dark: bool,
    is_uneven: bool,
}

pub fn normalize_ocr_text(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_ended_sentence = false;

    for raw_line in raw.lines() {
        let Some(line) = clean_ocr_line(raw_line) else {
            continue;
        };

        if !out.is_empty() {
            if prev_ended_sentence || starts_with_bullet(&line) {
                out.push('\n');
                out.push_str(&line);
            } else if ends_with_ascii_hyphen(&out)
                && line.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            {
                out.pop();
                out.push_str(&line);
            } else if out.chars().last().is_some_and(is_cjk_char)
                && line.chars().next().is_some_and(is_cjk_char)
            {
                out.push_str(&line);
            } else {
                out.push(' ');
                out.push_str(&line);
            }
        } else {
            out.push_str(&line);
        }

        prev_ended_sentence = ends_with_sentence_break(&line);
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
        let inv = 255u8.saturating_sub(rgb_luma(src));
        *dst = Rgba([inv, inv, inv, 255]);
    }
    out
}

pub fn invert_contrast_stretched_for_ocr(img: &RgbaImage) -> RgbaImage {
    let (w, h) = img.dimensions();
    let total = (w as usize) * (h as usize);
    if total == 0 {
        return RgbaImage::new(w, h);
    }

    let mut hist = [0usize; 256];
    let mut lumas = Vec::with_capacity(total);
    for px in img.pixels() {
        let g = rgb_luma(px);
        hist[g as usize] += 1;
        lumas.push(g);
    }

    let low_idx = total * 2 / 100;
    let high_idx = total.saturating_sub(1) * 98 / 100;
    let mut cum = 0usize;
    let mut p2 = 0u8;
    let mut p98 = 255u8;
    let mut found_low = false;
    for (val, &count) in hist.iter().enumerate() {
        cum += count;
        if !found_low && cum > low_idx {
            p2 = val as u8;
            found_low = true;
        }
        if cum > high_idx {
            p98 = val as u8;
            break;
        }
    }

    if p98 <= p2.saturating_add(10) {
        return invert_grayscale_for_ocr(img);
    }

    let span = (p98 - p2) as f32;
    let mut out = RgbaImage::new(w, h);
    for (dst, g) in out.pixels_mut().zip(lumas) {
        let stretched = (((g as f32 - p2 as f32) / span) * 255.0)
            .round()
            .clamp(0.0, 255.0) as u8;
        let inv = 255u8.saturating_sub(stretched);
        *dst = Rgba([inv, inv, inv, 255]);
    }
    out
}

pub fn adaptive_threshold_bradley(
    img: &RgbaImage,
    window_radius: usize,
    t_ratio: f32,
    min_diff: u8,
) -> RgbaImage {
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w == 0 || h == 0 {
        return RgbaImage::new(img.width(), img.height());
    }

    let stride = w + 1;
    let mut luma = vec![0u8; w * h];
    let mut integral = vec![0u64; stride * (h + 1)];
    let raw = img.as_raw();

    for y in 0..h {
        let mut row_sum = 0u64;
        let prev_row = y * stride;
        let curr_row = (y + 1) * stride;
        let src_row = y * w * 4;
        let luma_row = y * w;
        for x in 0..w {
            let p = src_row + x * 4;
            let g = rgb_luma_bytes(raw[p], raw[p + 1], raw[p + 2]);
            luma[luma_row + x] = g;
            row_sum += g as u64;
            integral[curr_row + x + 1] = integral[prev_row + x + 1] + row_sum;
        }
    }

    let mut out = vec![255u8; w * h * 4];
    let keep_ratio = 1.0 - t_ratio;
    let min_diff_f = min_diff as f32;

    for y in 0..h {
        let y0 = y.saturating_sub(window_radius);
        let y1 = (y + window_radius).min(h - 1);
        let top_row = y0 * stride;
        let bot_row = (y1 + 1) * stride;
        let luma_row = y * w;
        let out_row = y * w * 4;

        for x in 0..w {
            let x0 = x.saturating_sub(window_radius);
            let x1 = (x + window_radius).min(w - 1);

            let sum = integral[bot_row + x1 + 1] + integral[top_row + x0]
                - integral[top_row + x1 + 1]
                - integral[bot_row + x0];
            let count = ((x1 - x0 + 1) * (y1 - y0 + 1)) as f32;
            let local_mean = sum as f32 / count;
            let g = luma[luma_row + x] as f32;

            if g < local_mean * keep_ratio && (local_mean - g) >= min_diff_f {
                let p = out_row + x * 4;
                out[p] = 0;
                out[p + 1] = 0;
                out[p + 2] = 0;
            }
        }
    }

    RgbaImage::from_raw(img.width(), img.height(), out)
        .expect("adaptive threshold buffer matches image dimensions")
}

fn adaptive_threshold_for_ocr(img: &RgbaImage) -> RgbaImage {
    let radius = ((img.width().min(img.height()) as usize) / 14).clamp(10, 28);
    adaptive_threshold_bradley(img, radius, 0.15, 10)
}

fn analyze_image_lighting(img: &RgbaImage) -> ImageLighting {
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w == 0 || h == 0 {
        return ImageLighting {
            avg_luma: 255.0,
            is_dark: false,
            is_uneven: false,
        };
    }
    if w < 2 && h < 2 {
        let avg_luma = average_luminance(img);
        return ImageLighting {
            avg_luma,
            is_dark: avg_luma < DARK_LUMA_THRESHOLD,
            is_uneven: false,
        };
    }

    let cols = w.min(4);
    let rows = h.min(4);
    let mut block_sum = [0.0_f64; 16];
    let mut block_cnt = [0u64; 16];
    let mut total_sum = 0.0_f64;
    let raw = img.as_raw();

    for y in 0..h {
        let by = (y * rows) / h;
        let row_off = y * w * 4;
        for x in 0..w {
            let bx = (x * cols) / w;
            let p = row_off + x * 4;
            let luma = 0.299 * raw[p] as f64 + 0.587 * raw[p + 1] as f64 + 0.114 * raw[p + 2] as f64;
            let idx = by * cols + bx;
            block_sum[idx] += luma;
            block_cnt[idx] += 1;
            total_sum += luma;
        }
    }

    let avg_luma = (total_sum / (w * h) as f64) as f32;
    let mut min_mean = f32::INFINITY;
    let mut max_mean = f32::NEG_INFINITY;
    for i in 0..(rows * cols) {
        if block_cnt[i] > 0 {
            let mean = (block_sum[i] / block_cnt[i] as f64) as f32;
            min_mean = min_mean.min(mean);
            max_mean = max_mean.max(mean);
        }
    }

    ImageLighting {
        avg_luma,
        is_dark: avg_luma < DARK_LUMA_THRESHOLD,
        is_uneven: (max_mean - min_mean) >= UNEVEN_LUMA_SPREAD,
    }
}

pub fn score_ocr_text(text: &str) -> i32 {
    let mut score = 0i32;

    for ch in text.chars() {
        if ch.is_whitespace() {
            continue;
        }
        if is_cjk_letter(ch) {
            score += 4;
        } else if ch.is_alphanumeric() {
            score += 2;
        } else if is_ocr_noise_char(ch) {
            score -= 6;
        } else if !is_common_ocr_punct(ch) {
            score -= 2;
        }
    }

    let mut isolated_single_count = 0i32;
    for token in text.split_whitespace() {
        let core = trim_token_punct(token);
        let alnum_len = token.chars().filter(|c| c.is_alphanumeric()).count();
        let cjk_len = token.chars().filter(|c| is_cjk_letter(*c)).count();
        let has_noise = token.chars().any(is_ocr_noise_char);

        if alnum_len == 0 {
            score -= 4;
        } else if cjk_len >= 2 {
            score += 3 * (cjk_len as i32 - 1);
        } else if (alnum_len >= 2 || is_valid_single_english_word(token)) && !has_noise {
            score += 3;
        } else if core.chars().count() == 1 && cjk_len == 0 {
            isolated_single_count += 1;
            score -= 3;
        }
    }

    if isolated_single_count >= 2 {
        score -= isolated_single_count * 2;
    }

    score
}

fn is_noisy_ocr_text(text: &str) -> bool {
    let mut effective_non_ws = 0usize;
    let mut alnum = 0usize;
    let mut total_tokens = 0usize;
    let mut noisy_tokens = 0usize;

    for token in text.split_whitespace() {
        total_tokens += 1;
        let has_alnum = token.chars().any(|c| c.is_alphanumeric());
        for ch in token.chars() {
            if ch.is_alphanumeric() {
                alnum += 1;
                effective_non_ws += 1;
            } else if !(has_alnum && is_adjacent_standard_punct(ch)) {
                effective_non_ws += 1;
            }
        }

        let core = trim_token_punct(token);
        let is_isolated_single = !core.is_empty()
            && core.chars().count() == 1
            && !core.chars().all(is_cjk_letter)
            && !is_valid_single_english_word(token);
        if token.chars().any(is_ocr_noise_char) || !has_alnum || is_isolated_single {
            noisy_tokens += 1;
        }
    }

    if effective_non_ws == 0 {
        return false;
    }
    if (alnum as f32 / effective_non_ws as f32) < 0.65 {
        return true;
    }

    total_tokens > 0 && noisy_tokens * 10 > total_tokens * 3
}

pub fn recognize_image(img: &RgbaImage) -> Result<OcrOutput, String> {
    let (en_engine, ja_engine) = resolve_ocr_engines()?;
    let lighting = analyze_image_lighting(img);

    // Pass 1: original upscaled image (fast path for clean uniform light UI).
    let mut best = recognize_with_engines(img, &en_engine, &ja_engine)?;
    let mut best_score = score_ocr_text(&best.text);

    let need_adaptive = meaningful_char_count(&best.text) < ADAPTIVE_RETRY_MIN_CHARS
        || is_noisy_ocr_text(&best.text)
        || lighting.is_dark
        || lighting.is_uneven;

    // Pass 2: local Bradley adaptive threshold for outlined text on dark/uneven backgrounds.
    if need_adaptive {
        let adaptive = adaptive_threshold_for_ocr(img);
        if let Ok(cand) = recognize_with_engines(&adaptive, &en_engine, &ja_engine) {
            let cand_score = score_ocr_text(&cand.text);
            if cand_score > best_score {
                best = cand;
                best_score = cand_score;
            }
        }
    }

    // Pass 3: contrast-stretched inverted grayscale for dark-mode captures without white halos.
    if lighting.is_dark {
        let inverted = invert_contrast_stretched_for_ocr(img);
        if let Ok(cand) = recognize_with_engines(&inverted, &en_engine, &ja_engine) {
            let cand_score = score_ocr_text(&cand.text);
            if cand_score > best_score {
                best = cand;
            }
        }
    }

    Ok(best)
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
                        && score_ocr_text(&ja_text) >= score_ocr_text(&en_text)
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

fn rgb_luma(p: &Rgba<u8>) -> u8 {
    rgb_luma_bytes(p[0], p[1], p[2])
}

fn rgb_luma_bytes(r: u8, g: u8, b: u8) -> u8 {
    (0.299 * r as f32 + 0.587 * g as f32 + 0.114 * b as f32)
        .round()
        .clamp(0.0, 255.0) as u8
}

fn clean_ocr_line(raw_line: &str) -> Option<String> {
    let trimmed = raw_line.trim();
    if trimmed.is_empty() {
        return None;
    }

    if !trimmed.chars().any(|c| c.is_alphanumeric())
        && trimmed.chars().all(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '|' | '_' | '~' | '=' | '/' | '\\' | '.' | '-' | '^' | '`' | '¦'
                )
        })
    {
        return None;
    }

    let mut collapsed = String::with_capacity(trimmed.len());
    let mut prev_ws = false;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                collapsed.push(' ');
                prev_ws = true;
            }
        } else {
            collapsed.push(ch);
            prev_ws = false;
        }
    }

    let stripped = strip_detached_edge_noise(&collapsed);
    if stripped.is_empty() {
        return None;
    }

    let cjk_cleaned = remove_cjk_inner_spaces(&stripped);
    let mut ellipsis_fixed = cjk_cleaned;
    while ellipsis_fixed.contains(". . .") {
        ellipsis_fixed = ellipsis_fixed.replace(". . .", "...");
    }

    let mut tokens: Vec<String> = ellipsis_fixed
        .split(' ')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    if tokens.is_empty() {
        return None;
    }

    tokens = merge_split_contractions(tokens);
    let joined = remove_spaces_before_punct(&tokens.join(" "));
    let fixed_tokens: Vec<String> = joined.split(' ').map(str::to_string).collect();
    let final_tokens = fix_comic_pronoun_and_digits(fixed_tokens);
    let out = final_tokens.join(" ");
    let out = out.trim();

    if out.is_empty() {
        None
    } else {
        Some(out.to_string())
    }
}

fn is_edge_graphic_noise_char(c: char) -> bool {
    matches!(c, '|' | '/' | '\\' | '~' | '_' | '=' | '^' | '¦')
}

fn is_edge_graphic_noise_token(token: &str) -> bool {
    !token.is_empty() && token.chars().all(is_edge_graphic_noise_char)
}

fn strip_detached_edge_noise(line: &str) -> String {
    let mut tokens: Vec<&str> = line.split(' ').filter(|t| !t.is_empty()).collect();

    while let Some(&first) = tokens.first() {
        if !is_edge_graphic_noise_token(first) {
            break;
        }
        // Keep a single leading "|" when directly before an ASCII-letter word so it becomes "I".
        if first == "|"
            && tokens
                .get(1)
                .and_then(|next| next.chars().next())
                .is_some_and(|c| c.is_ascii_alphabetic())
        {
            break;
        }
        tokens.remove(0);
    }

    while let Some(&last) = tokens.last() {
        if is_edge_graphic_noise_token(last) {
            tokens.pop();
        } else {
            break;
        }
    }

    tokens.join(" ")
}

fn remove_cjk_inner_spaces(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for (i, &ch) in chars.iter().enumerate() {
        if ch == ' '
            && i > 0
            && i + 1 < chars.len()
            && is_cjk_char(chars[i - 1])
            && is_cjk_char(chars[i + 1])
        {
            continue;
        }
        out.push(ch);
    }
    out
}

fn is_contraction_sep_char(c: char) -> bool {
    matches!(c, '\'' | '’' | '`' | '´' | ',')
}

fn is_contraction_suffix_token(token: &str) -> bool {
    let core = token.trim_end_matches(|c: char| {
        matches!(c, '.' | ',' | '?' | '!' | ':' | ';' | '"' | ')')
    });
    matches!(
        core.to_ascii_lowercase().as_str(),
        "t" | "ll" | "re" | "ve" | "m" | "d" | "s"
    )
}

fn is_valid_contraction_lhs(lhs: &str, sep: char) -> bool {
    let trimmed = lhs.trim_start_matches(|c: char| matches!(c, '"' | '(' | '['));
    if trimmed.is_empty() {
        return false;
    }
    if sep == ',' {
        let alpha_count = trimmed.chars().filter(|c| c.is_ascii_alphabetic()).count();
        return trimmed.chars().last().is_some_and(|c| c.is_ascii_alphabetic())
            && (alpha_count >= 2 || trimmed.eq_ignore_ascii_case("i"));
    }
    trimmed.chars().last().is_some_and(|c| c.is_ascii_alphabetic())
        || matches!(trimmed, "1" | "|" | "l" | "]")
}

fn normalize_inline_contraction(token: &str) -> String {
    let chars: Vec<char> = token.chars().collect();
    for (i, &ch) in chars.iter().enumerate() {
        if i == 0 || i + 1 >= chars.len() || !is_contraction_sep_char(ch) {
            continue;
        }
        let lhs: String = chars[..i].iter().collect();
        let rhs: String = chars[i + 1..].iter().collect();
        if is_valid_contraction_lhs(&lhs, ch) && is_contraction_suffix_token(&rhs) {
            return format!("{lhs}'{rhs}");
        }
    }
    token.to_string()
}

fn merge_split_contractions(tokens: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;

    while i < tokens.len() {
        // Case 1: "<lhs> <sep> <suffix>" (e.g. "DON ' T", "CAN , T", "1 ' LL")
        if i + 2 < tokens.len() {
            let mut sep_chars = tokens[i + 1].chars();
            if let (Some(sep), None) = (sep_chars.next(), sep_chars.next()) {
                if is_contraction_sep_char(sep)
                    && is_valid_contraction_lhs(&tokens[i], sep)
                    && is_contraction_suffix_token(&tokens[i + 2])
                {
                    out.push(format!("{}'{}", tokens[i], tokens[i + 2]));
                    i += 3;
                    continue;
                }
            }
        }

        // Case 2: "<lhs><sep> <suffix>" (e.g. "DON' T", "CAN, T")
        if i + 1 < tokens.len() {
            if let Some(sep) = tokens[i].chars().last() {
                if is_contraction_sep_char(sep) {
                    let lhs = &tokens[i][..tokens[i].len() - sep.len_utf8()];
                    if is_valid_contraction_lhs(lhs, sep)
                        && is_contraction_suffix_token(&tokens[i + 1])
                    {
                        out.push(format!("{lhs}'{}", tokens[i + 1]));
                        i += 2;
                        continue;
                    }
                }
            }

            // Case 3: "<lhs> <sep><suffix>" (e.g. "DON 'T", "I 'LL", "1 'LL")
            if let Some(sep) = tokens[i + 1].chars().next() {
                if is_contraction_sep_char(sep) {
                    let rhs = &tokens[i + 1][sep.len_utf8()..];
                    if is_valid_contraction_lhs(&tokens[i], sep)
                        && is_contraction_suffix_token(rhs)
                    {
                        out.push(format!("{}'{rhs}", tokens[i]));
                        i += 2;
                        continue;
                    }
                }
            }
        }

        out.push(normalize_inline_contraction(&tokens[i]));
        i += 1;
    }

    out
}

fn remove_spaces_before_punct(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    for (i, &ch) in chars.iter().enumerate() {
        if ch == ' '
            && i > 0
            && i + 1 < chars.len()
            && matches!(chars[i + 1], ',' | '.' | '?' | '!' | ':' | ';')
        {
            continue;
        }
        out.push(ch);
    }
    out
}

fn fix_comic_pronoun_and_digits(tokens: Vec<String>) -> Vec<String> {
    let len = tokens.len();
    let mut out = Vec::with_capacity(len);

    for i in 0..len {
        let tok = &tokens[i];
        if tok == "|"
            && tokens
                .get(i + 1)
                .and_then(|next| next.chars().next())
                .is_some_and(|c| c.is_ascii_alphabetic())
        {
            out.push("I".to_string());
            continue;
        }

        let step1 = fix_comic_i_contraction_token(tok);
        let step2 = fix_in_word_zero_one(&step1);
        out.push(step2);
    }

    out
}

fn fix_comic_i_contraction_token(token: &str) -> String {
    let lead_end = token
        .char_indices()
        .find(|(_, c)| !matches!(c, '"' | '(' | '['))
        .map(|(idx, _)| idx)
        .unwrap_or(token.len());
    let prefix = &token[..lead_end];
    let rest = &token[lead_end..];

    // Missing leading "I" before "'LL", "'M", "'VE" (e.g. "'LL" -> "I'LL")
    if let Some(first) = rest.chars().next() {
        if matches!(first, '\'' | '’') {
            let after_apos = &rest[first.len_utf8()..];
            let core = after_apos.trim_end_matches(|c: char| {
                matches!(c, '.' | ',' | '?' | '!' | ':' | ';' | '"' | ')')
            });
            if matches!(core.to_ascii_lowercase().as_str(), "ll" | "m" | "ve") {
                return format!("{prefix}I'{after_apos}");
            }
        }
    }

    // Misread leading "I" as 1 / | / l / ] before apostrophe contraction (e.g. "1'LL" -> "I'LL")
    let mut chars = rest.chars();
    if let (Some(lead), Some(apos)) = (chars.next(), chars.next()) {
        if matches!(lead, '1' | '|' | 'l' | ']') && matches!(apos, '\'' | '’') {
            let after_apos = &rest[lead.len_utf8() + apos.len_utf8()..];
            let core = after_apos.trim_end_matches(|c: char| {
                matches!(c, '.' | ',' | '?' | '!' | ':' | ';' | '"' | ')')
            });
            if matches!(core.to_ascii_lowercase().as_str(), "ll" | "m" | "ve" | "d") {
                return format!("{prefix}I'{after_apos}");
            }
        }
    }

    token.to_string()
}

fn fix_in_word_zero_one(token: &str) -> String {
    let lead_end = token
        .char_indices()
        .find(|(_, c)| !matches!(c, '"' | '(' | '[' | '\'' | '’'))
        .map(|(idx, _)| idx)
        .unwrap_or(token.len());
    let trail_start = token[lead_end..]
        .char_indices()
        .rev()
        .find(|(_, c)| !matches!(c, '.' | ',' | '?' | '!' | ':' | ';' | '"' | ')' | ']'))
        .map(|(idx, ch)| lead_end + idx + ch.len_utf8())
        .unwrap_or(lead_end);

    if trail_start <= lead_end {
        return token.to_string();
    }

    let prefix = &token[..lead_end];
    let core = &token[lead_end..trail_start];
    let suffix = &token[trail_start..];

    if core.contains('_') || core.contains('/') || core.contains('.') {
        return token.to_string();
    }

    let mut has_zero = false;
    let mut has_one = false;
    let mut has_other_digit = false;
    let mut alpha_count = 0usize;
    let mut all_upper = true;
    for ch in core.chars() {
        if ch == '0' {
            has_zero = true;
        } else if ch == '1' {
            has_one = true;
        } else if ch.is_ascii_digit() {
            has_other_digit = true;
        } else if ch.is_ascii_alphabetic() {
            alpha_count += 1;
            if !ch.is_ascii_uppercase() {
                all_upper = false;
            }
        }
    }

    if has_other_digit || alpha_count < 2 {
        return token.to_string();
    }

    let chars: Vec<char> = core.chars().collect();
    let mut fixed = String::with_capacity(core.len());
    for (i, &ch) in chars.iter().enumerate() {
        let prev = i.checked_sub(1).and_then(|p| chars.get(p)).copied();
        let next = chars.get(i + 1).copied();

        if ch == '0'
            && has_zero
            && !has_one
            && prev.is_some_and(|c| c.is_ascii_alphabetic())
            && next.is_some_and(|c| c.is_ascii_alphabetic())
        {
            fixed.push(if all_upper { 'O' } else { 'o' });
        } else if ch == '1'
            && has_one
            && !has_zero
            && all_upper
            && prev.is_some_and(|c| c.is_ascii_uppercase())
            && next.is_some_and(|c| c.is_ascii_uppercase())
        {
            fixed.push('I');
        } else {
            fixed.push(ch);
        }
    }

    format!("{prefix}{fixed}{suffix}")
}

fn trim_token_punct(token: &str) -> &str {
    token.trim_matches(|c: char| {
        matches!(
            c,
            '.' | ',' | '?' | '!' | '"' | '\'' | '’' | '(' | ')' | ':' | ';' | '-' | '…'
        )
    })
}

fn is_valid_single_english_word(token: &str) -> bool {
    matches!(trim_token_punct(token), "I" | "a" | "A")
}

fn is_adjacent_standard_punct(c: char) -> bool {
    matches!(
        c,
        ',' | '.' | '?' | '!' | '\'' | '’' | ':' | ';' | '-' | '…'
    )
}

fn ends_with_ascii_hyphen(s: &str) -> bool {
    let mut rev = s.chars().rev();
    rev.next() == Some('-') && rev.next().is_some_and(|c| c.is_ascii_alphabetic())
}

fn is_ocr_noise_char(c: char) -> bool {
    matches!(c, '|' | '~' | '_' | '^' | '`' | '\\' | '¦')
}

fn is_cjk_letter(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x309F
            | 0x30A0..=0x30FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xFF66..=0xFF9F
    )
}

fn is_cjk_punct(c: char) -> bool {
    matches!(
        c,
        '。' | '、' | '？' | '！' | '：' | '（' | '）' | '「' | '」' | '『' | '』'
    )
}

fn is_cjk_char(c: char) -> bool {
    is_cjk_letter(c) || is_cjk_punct(c)
}

fn is_common_ocr_punct(c: char) -> bool {
    is_cjk_punct(c)
        || matches!(
            c,
            '.' | ','
                | '?'
                | '!'
                | ':'
                | ';'
                | '\''
                | '"'
                | '-'
                | '('
                | ')'
                | '['
                | ']'
                | '/'
                | '%'
                | '+'
                | '='
                | '&'
                | '@'
                | '#'
                | '$'
                | '*'
                | '–'
                | '—'
                | '•'
                | '・'
        )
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

    #[test]
    fn adaptive_threshold_bradley_handles_white_halo_on_dark_bg_and_uneven_gradient() {
        // 1. Dark background [25], white halo [245] around a black text stroke [15].
        let mut outlined = RgbaImage::from_pixel(64, 64, Rgba([25, 25, 25, 255]));
        for y in 20..44 {
            for x in 20..44 {
                outlined.put_pixel(x, y, Rgba([245, 245, 245, 255]));
            }
        }
        for y in 28..36 {
            for x in 30..34 {
                outlined.put_pixel(x, y, Rgba([15, 15, 15, 255]));
            }
        }

        let bin_outlined = adaptive_threshold_bradley(&outlined, 10, 0.15, 10);
        // Black stroke stays black; both white halo and uniform dark bg turn white.
        assert_eq!(*bin_outlined.get_pixel(32, 32), Rgba([0, 0, 0, 255]));
        assert_eq!(*bin_outlined.get_pixel(24, 32), Rgba([255, 255, 255, 255]));
        assert_eq!(*bin_outlined.get_pixel(4, 4), Rgba([255, 255, 255, 255]));

        // 2. Uneven left-to-right gradient [110..240] with darker text strokes on both sides.
        let mut grad = RgbaImage::new(100, 40);
        for y in 0..40 {
            for x in 0..100 {
                let bg = (110 + (x * 130) / 99) as u8;
                grad.put_pixel(x, y, Rgba([bg, bg, bg, 255]));
            }
        }
        // Dark stroke on dim left side (bg ~125, stroke 40) and bright right side (bg ~225, stroke 90).
        for y in 16..24 {
            for x in 12..15 {
                grad.put_pixel(x, y, Rgba([40, 40, 40, 255]));
            }
            for x in 86..89 {
                grad.put_pixel(x, y, Rgba([90, 90, 90, 255]));
            }
        }

        let bin_grad = adaptive_threshold_bradley(&grad, 10, 0.15, 10);
        assert_eq!(*bin_grad.get_pixel(13, 20), Rgba([0, 0, 0, 255]));
        assert_eq!(*bin_grad.get_pixel(87, 20), Rgba([0, 0, 0, 255]));
        assert_eq!(*bin_grad.get_pixel(5, 5), Rgba([255, 255, 255, 255]));
        assert_eq!(*bin_grad.get_pixel(95, 5), Rgba([255, 255, 255, 255]));
    }

    #[test]
    fn invert_contrast_stretched_turns_low_contrast_dark_mode_into_crisp_black_on_white() {
        let mut dark = RgbaImage::from_pixel(20, 20, Rgba([45, 45, 45, 255]));
        for y in 6..14 {
            for x in 6..11 {
                dark.put_pixel(x, y, Rgba([140, 140, 140, 255]));
            }
        }

        let out = invert_contrast_stretched_for_ocr(&dark);
        assert!(out.get_pixel(0, 0)[0] >= 245);
        assert!(out.get_pixel(8, 10)[0] <= 10);
    }

    #[test]
    fn analyze_image_lighting_classifies_light_dark_and_uneven_captures() {
        let light = RgbaImage::from_pixel(40, 40, Rgba([235, 235, 235, 255]));
        let l_light = analyze_image_lighting(&light);
        assert!(!l_light.is_dark);
        assert!(!l_light.is_uneven);
        assert!(l_light.avg_luma > 200.0);

        let dark = RgbaImage::from_pixel(40, 40, Rgba([35, 35, 40, 255]));
        let l_dark = analyze_image_lighting(&dark);
        assert!(l_dark.is_dark);
        assert!(!l_dark.is_uneven);

        let mut uneven = RgbaImage::from_pixel(40, 40, Rgba([230, 230, 230, 255]));
        for y in 0..40 {
            for x in 0..20 {
                uneven.put_pixel(x, y, Rgba([50, 50, 50, 255]));
            }
        }
        let l_uneven = analyze_image_lighting(&uneven);
        assert!(l_uneven.is_uneven);
    }

    #[test]
    fn score_and_noise_detector_prefer_clean_english_and_japanese_over_garbage() {
        let clean_en = "Settings were saved successfully.";
        let clean_ja = "今日は良い天気です。";
        let garbage = "| ~ _ 1 l ^ \\ o .";

        assert!(score_ocr_text(clean_en) > score_ocr_text(garbage));
        assert!(score_ocr_text(clean_ja) > score_ocr_text(garbage));
        assert!(!is_noisy_ocr_text(clean_en));
        assert!(!is_noisy_ocr_text(clean_ja));
        assert!(!is_noisy_ocr_text("I have a pen."));
        assert!(is_noisy_ocr_text(garbage));
        // Clean Japanese beats short Latin garbage hallucination.
        assert!(score_ocr_text("東京") > score_ocr_text("l1 |"));
    }

    #[test]
    fn normalize_ocr_text_joins_hyphens_cleans_cjk_spaces_and_drops_noise_lines() {
        assert_eq!(normalize_ocr_text("infor-\nmation"), "information");
        assert_eq!(normalize_ocr_text("keep --\ndashes"), "keep -- dashes");
        assert_eq!(
            normalize_ocr_text("今日 は 良い 天気 です 。"),
            "今日は良い天気です。"
        );
        assert_eq!(
            normalize_ocr_text("これは日本語の\nテストです。"),
            "これは日本語のテストです。"
        );
        assert_eq!(
            normalize_ocr_text("| ~ __\n  Hello\t\t   world  \n  === / \\ ^  \nnext   line"),
            "Hello world next line"
        );
    }

    #[test]
    fn score_and_postprocess_fix_comic_font_i_contractions_digits_and_edge_noise() {
        // Complete "I" sentence beats missing-"I" variant and isn't flagged noisy.
        let full = "I DON'T MIND, I'LL GUIDE YOU.";
        let missing_i = "DON'T MIND, 'LL GUIDE YOU.";
        assert!(score_ocr_text(full) > score_ocr_text(missing_i));
        assert!(!is_noisy_ocr_text(full));
        assert!(!is_noisy_ocr_text("WAIT... WHAT?!"));

        // Comic-font I, split contractions, 0/1 in-word fixes, and space before punct.
        assert_eq!(
            normalize_ocr_text("| D0N ' T M1ND , 1 ' LL GU1DE YOU ."),
            "I DON'T MIND, I'LL GUIDE YOU."
        );
        assert_eq!(
            normalize_ocr_text("/ FIRST , I SH0ULD TRY TALKING . . . \\"),
            "FIRST, I SHOULD TRY TALKING..."
        );
        assert_eq!(
            normalize_ocr_text("NOW... ? CAN , T WE`RE |'m l've ]'D"),
            "NOW...? CAN'T WE'RE I'm I've I'D"
        );
        assert_eq!(normalize_ocr_text("MIND, 'LL GUIDE"), "MIND, I'LL GUIDE");
        // Never invent "I" when nothing precedes the verb.
        assert_eq!(normalize_ocr_text("DON'T MIND ME."), "DON'T MIND ME.");
        // Preserve code, version numbers, identifiers, and mixed-case digits untouched.
        assert_eq!(
            normalize_ocr_text("H2O 0x1F v1.0.2 F12 user_01 p1ay"),
            "H2O 0x1F v1.0.2 F12 user_01 p1ay"
        );
    }
}
