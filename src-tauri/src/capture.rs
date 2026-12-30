use base64::{engine::general_purpose::STANDARD, Engine};
use image::{
    codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder},
    imageops::{self, FilterType},
    ColorType, GenericImage, ImageEncoder, Rgba, RgbaImage,
};
use xcap::Monitor;

pub const MIN_SELECTION_PX: u32 = 12;
const PADDING_PX: u32 = 12;
const VISION_UPSCALE_HEIGHT_THRESHOLD: u32 = 80;
const MAX_VISION_LONG_EDGE_PX: u32 = 1024;

const OCR_PADDING_PX: u32 = 12;
const OCR_MAX_LONG_EDGE_PX: u32 = 2400;
const OCR_UNSHARP_AMOUNT: f32 = 0.4;
const OCR_UNSHARP_THRESHOLD: u8 = 6;

pub struct CapturedScreen {
    pub monitor_x: i32,
    pub monitor_y: i32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
    pub image: RgbaImage,
    pub overlay_png: Vec<u8>,
}

pub fn capture_monitor_at(cursor_x: i32, cursor_y: i32) -> Result<CapturedScreen, String> {
    let monitor = Monitor::from_point(cursor_x, cursor_y)
        .or_else(|_| {
            Monitor::all()
                .and_then(|mut all| all.drain(..).next().ok_or_else(|| xcap::XCapError::new("No monitor found")))
        })
        .map_err(|e| format!("Failed to find monitor: {e}"))?;

    let monitor_x = monitor.x().map_err(|e| format!("Monitor x error: {e}"))?;
    let monitor_y = monitor.y().map_err(|e| format!("Monitor y error: {e}"))?;
    let scale_factor = monitor
        .scale_factor()
        .map(|s| s as f64)
        .ok()
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(1.0);
    let image = monitor
        .capture_image()
        .map_err(|e| format!("Failed to capture screen: {e}"))?;
    let width = image.width();
    let height = image.height();
    let overlay_png = encode_png(&image, CompressionType::Fast, PngFilter::NoFilter)?;

    Ok(CapturedScreen {
        monitor_x,
        monitor_y,
        width,
        height,
        scale_factor,
        image,
        overlay_png,
    })
}

/// Maps CSS viewport coordinates to clamped physical image pixels using the exact
/// `img_size / view_size` ratio so mixed-DPI monitors stay pixel-accurate.
pub fn viewport_rect_to_physical(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    view_width: f64,
    view_height: f64,
    img_width: u32,
    img_height: u32,
) -> Option<(u32, u32, u32, u32)> {
    if !x.is_finite()
        || !y.is_finite()
        || !width.is_finite()
        || !height.is_finite()
        || !view_width.is_finite()
        || !view_height.is_finite()
        || view_width <= 0.0
        || view_height <= 0.0
        || width <= 0.0
        || height <= 0.0
        || img_width == 0
        || img_height == 0
    {
        return None;
    }

    let scale_x = img_width as f64 / view_width;
    let scale_y = img_height as f64 / view_height;

    let max_w = img_width as f64;
    let max_h = img_height as f64;
    let x1 = (x * scale_x).round().clamp(0.0, max_w) as u32;
    let y1 = (y * scale_y).round().clamp(0.0, max_h) as u32;
    let x2 = ((x + width) * scale_x).round().clamp(0.0, max_w) as u32;
    let y2 = ((y + height) * scale_y).round().clamp(0.0, max_h) as u32;

    let crop_w = x2.saturating_sub(x1);
    let crop_h = y2.saturating_sub(y1);

    if crop_w < MIN_SELECTION_PX || crop_h < MIN_SELECTION_PX {
        return None;
    }

    Some((x1, y1, crop_w, crop_h))
}

pub struct CropOutcome {
    pub ocr_image: RgbaImage,
    pub png_bytes: Vec<u8>,
    pub png_base64: String,
    pub crop_x: u32,
    pub crop_y: u32,
    pub crop_width: u32,
    pub crop_height: u32,
}

pub fn crop_and_preprocess(
    screen: &RgbaImage,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    view_width: f64,
    view_height: f64,
) -> Result<Option<CropOutcome>, String> {
    let Some((px, py, crop_w, crop_h)) = viewport_rect_to_physical(
        x,
        y,
        width,
        height,
        view_width,
        view_height,
        screen.width(),
        screen.height(),
    ) else {
        return Ok(None);
    };

    let cropped = imageops::crop_imm(screen, px, py, crop_w, crop_h).to_image();
    let ocr_image = preprocess_for_ocr(&cropped);
    let vision_img = preprocess_for_vision(&cropped);
    drop(cropped);

    let png_bytes = encode_png(&vision_img, CompressionType::Default, PngFilter::Adaptive)?;
    drop(vision_img);
    let png_base64 = STANDARD.encode(&png_bytes);

    Ok(Some(CropOutcome {
        ocr_image,
        png_bytes,
        png_base64,
        crop_x: px,
        crop_y: py,
        crop_width: crop_w,
        crop_height: crop_h,
    }))
}

pub fn preprocess_for_vision(cropped: &RgbaImage) -> RgbaImage {
    let mut img = add_border_padding(cropped, PADDING_PX);

    if img.height() < VISION_UPSCALE_HEIGHT_THRESHOLD {
        img = imageops::resize(&img, img.width() * 2, img.height() * 2, FilterType::Lanczos3);
    }

    let long_edge = img.width().max(img.height());
    if long_edge > MAX_VISION_LONG_EDGE_PX {
        let scale = MAX_VISION_LONG_EDGE_PX as f64 / long_edge as f64;
        let new_w = ((img.width() as f64 * scale).round() as u32).max(1);
        let new_h = ((img.height() as f64 * scale).round() as u32).max(1);
        img = imageops::resize(&img, new_w, new_h, FilterType::Lanczos3);
    }

    img
}

pub fn preprocess_for_ocr(cropped: &RgbaImage) -> RgbaImage {
    let (crop_w, crop_h) = cropped.dimensions();
    let target_scale = if crop_h <= 48 {
        3.0_f64
    } else if crop_h <= 320 || crop_w.max(crop_h) <= 640 {
        2.0_f64
    } else {
        1.0_f64
    };

    let padded = add_border_padding(cropped, OCR_PADDING_PX);
    let (pad_w, pad_h) = padded.dimensions();
    let long_edge = pad_w.max(pad_h);
    if long_edge == 0 {
        return padded;
    }

    let max_scale = OCR_MAX_LONG_EDGE_PX as f64 / long_edge as f64;
    let scale = target_scale.min(max_scale);
    let new_w = ((pad_w as f64 * scale).round() as u32).clamp(1, OCR_MAX_LONG_EDGE_PX);
    let new_h = ((pad_h as f64 * scale).round() as u32).clamp(1, OCR_MAX_LONG_EDGE_PX);

    let mut img = if new_w != pad_w || new_h != pad_h {
        imageops::resize(&padded, new_w, new_h, FilterType::Lanczos3)
    } else {
        padded
    };

    if scale > 1.0 {
        img = mild_unsharp_mask(&img, OCR_UNSHARP_AMOUNT, OCR_UNSHARP_THRESHOLD);
    }

    img
}

fn mild_unsharp_mask(img: &RgbaImage, amount: f32, threshold: u8) -> RgbaImage {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 || amount <= 0.0 {
        return img.clone();
    }

    let w_us = w as usize;
    let h_us = h as usize;
    let src = img.as_raw();
    let mut out = src.clone();
    let thresh = threshold as i32;

    // Separable 3x3 binomial blur [1, 2, 1] / 4 per axis with a 3-row sliding window to avoid full-image temp buffers.
    let horiz_row = |y: usize, dst: &mut [u16]| {
        let row = &src[y * w_us * 4..(y + 1) * w_us * 4];
        for x in 0..w_us {
            let xm = x.saturating_sub(1) * 4;
            let xc = x * 4;
            let xp = (x + 1).min(w_us - 1) * 4;
            let base = x * 3;
            for c in 0..3 {
                dst[base + c] = row[xm + c] as u16 + 2 * row[xc + c] as u16 + row[xp + c] as u16;
            }
        }
    };

    let mut rows = [
        vec![0u16; w_us * 3],
        vec![0u16; w_us * 3],
        vec![0u16; w_us * 3],
    ];
    horiz_row(0, &mut rows[0]);
    horiz_row(0, &mut rows[1]);
    horiz_row(1.min(h_us - 1), &mut rows[2]);

    for y in 0..h_us {
        let top = &rows[y % 3];
        let mid = &rows[(y + 1) % 3];
        let bot = &rows[(y + 2) % 3];
        let row_off = y * w_us * 4;

        for x in 0..w_us {
            let b = x * 3;
            let p = row_off + x * 4;
            for c in 0..3 {
                let orig = src[p + c] as i32;
                let blur =
                    (top[b + c] as i32 + 2 * mid[b + c] as i32 + bot[b + c] as i32 + 8) >> 4;
                let diff = orig - blur;
                if diff.abs() >= thresh {
                    let sharp = (orig as f32 + amount * diff as f32).round();
                    out[p + c] = sharp.clamp(0.0, 255.0) as u8;
                }
            }
        }

        if y + 1 < h_us {
            let next_y = (y + 2).min(h_us - 1);
            horiz_row(next_y, &mut rows[y % 3]);
        }
    }

    RgbaImage::from_raw(w, h, out).expect("unsharp buffer size matches dimensions")
}

fn add_border_padding(src: &RgbaImage, pad: u32) -> RgbaImage {
    let fill = median_border_color(src);
    let mut padded = RgbaImage::from_pixel(src.width() + pad * 2, src.height() + pad * 2, fill);
    let _ = padded.copy_from(src, pad, pad);
    padded
}

// Median perimeter color resists stray glyphs touching the crop edge better than edge-pixel clamping.
fn median_border_color(img: &RgbaImage) -> Rgba<u8> {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return Rgba([255, 255, 255, 255]);
    }

    let capacity = ((w + h) * 2) as usize;
    let mut rs = Vec::with_capacity(capacity);
    let mut gs = Vec::with_capacity(capacity);
    let mut bs = Vec::with_capacity(capacity);

    let mut push = |p: &Rgba<u8>| {
        rs.push(p[0]);
        gs.push(p[1]);
        bs.push(p[2]);
    };

    for x in 0..w {
        push(img.get_pixel(x, 0));
        if h > 1 {
            push(img.get_pixel(x, h - 1));
        }
    }
    for y in 1..h.saturating_sub(1) {
        push(img.get_pixel(0, y));
        if w > 1 {
            push(img.get_pixel(w - 1, y));
        }
    }

    rs.sort_unstable();
    gs.sort_unstable();
    bs.sort_unstable();
    let mid = rs.len() / 2;
    Rgba([rs[mid], gs[mid], bs[mid], 255])
}

fn encode_png(
    img: &RgbaImage,
    compression: CompressionType,
    filter: PngFilter,
) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    let encoder = PngEncoder::new_with_quality(&mut buf, compression, filter);
    encoder
        .write_image(img.as_raw(), img.width(), img.height(), ColorType::Rgba8.into())
        .map_err(|e| format!("PNG encode failed: {e}"))?;
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_crop_scales_accurately_across_dpis_and_clamps_edges() {
        // 100% DPI (1920x1080 viewport -> 1920x1080 image)
        assert_eq!(
            viewport_rect_to_physical(100.0, 200.0, 300.0, 120.0, 1920.0, 1080.0, 1920, 1080),
            Some((100, 200, 300, 120))
        );
        // 125% DPI (1536x864 viewport -> 1920x1080 image)
        assert_eq!(
            viewport_rect_to_physical(100.0, 80.0, 200.0, 40.0, 1536.0, 864.0, 1920, 1080),
            Some((125, 100, 250, 50))
        );
        // 150% DPI (1280x720 viewport -> 1920x1080 image)
        assert_eq!(
            viewport_rect_to_physical(1200.0, 680.0, 200.0, 100.0, 1280.0, 720.0, 1920, 1080),
            Some((1800, 1020, 120, 60))
        );
        // Minimum 12x12 CSS px at 100% DPI is accepted; below 12px is rejected.
        assert_eq!(
            viewport_rect_to_physical(0.0, 0.0, 12.0, 12.0, 1920.0, 1080.0, 1920, 1080),
            Some((0, 0, 12, 12))
        );
        assert_eq!(
            viewport_rect_to_physical(10.0, 10.0, 7.0, 7.0, 1280.0, 720.0, 1920, 1080),
            None
        );
        // Negative origin & right/bottom edge clamping never overflows or panics.
        assert_eq!(
            viewport_rect_to_physical(-20.0, -10.0, 120.0, 110.0, 1920.0, 1080.0, 1920, 1080),
            Some((0, 0, 100, 100))
        );
        assert_eq!(
            viewport_rect_to_physical(1260.0, 700.0, 40.0, 40.0, 1280.0, 720.0, 1920, 1080),
            Some((1890, 1050, 30, 30))
        );
        assert_eq!(
            viewport_rect_to_physical(1920.0, 1080.0, 50.0, 50.0, 1920.0, 1080.0, 1920, 1080),
            None
        );
        assert_eq!(
            viewport_rect_to_physical(10.0, 10.0, 50.0, 50.0, 0.0, 1080.0, 1920, 1080),
            None
        );
        assert_eq!(
            viewport_rect_to_physical(f64::NAN, 10.0, 50.0, 50.0, 1920.0, 1080.0, 1920, 1080),
            None
        );
    }

    #[test]
    fn preprocess_for_vision_pads_upscales_short_crops_and_caps_at_1024() {
        let mut short = RgbaImage::from_pixel(40, 20, Rgba([240, 242, 245, 255]));
        short.put_pixel(0, 0, Rgba([0, 0, 0, 255]));

        // 40x20 -> pad 12 -> 64x44 (<80) -> 2x -> 128x88
        let out_short = preprocess_for_vision(&short);
        assert_eq!(out_short.dimensions(), (128, 88));
        assert_eq!(*out_short.get_pixel(2, 2), Rgba([240, 242, 245, 255]));

        let wide = RgbaImage::from_pixel(1600, 400, Rgba([20, 30, 40, 255]));
        // 1600x400 -> pad 12 -> 1624x424 -> long edge capped to 1024
        let out_wide = preprocess_for_vision(&wide);
        assert_eq!(out_wide.width(), 1024);
        assert_eq!(out_wide.height(), 267);
    }

    #[test]
    fn preprocess_for_ocr_scales_by_crop_size_and_caps_at_2400() {
        // 1. Single-line very small crop (120x30): target 3x on padded 144x54 -> 432x162
        let tiny_line = RgbaImage::from_pixel(120, 30, Rgba([250, 250, 250, 255]));
        let out_tiny = preprocess_for_ocr(&tiny_line);
        assert_eq!(out_tiny.dimensions(), (432, 162));
        assert!(out_tiny.width() > (120 + OCR_PADDING_PX * 2) * 2);

        // 2. Multi-line small dialogue bubble (280x200): target 2x on padded 304x224 -> 608x448
        let bubble = RgbaImage::from_pixel(280, 200, Rgba([245, 245, 245, 255]));
        let out_bubble = preprocess_for_ocr(&bubble);
        assert_eq!(out_bubble.dimensions(), (608, 448));
        assert!(out_bubble.width().max(out_bubble.height()) <= OCR_MAX_LONG_EDGE_PX);

        // 3. Wide text paragraph (1500x120): NOT shrunk to 1024, capped cleanly at 2400
        let wide_para = RgbaImage::from_pixel(1500, 120, Rgba([255, 255, 255, 255]));
        let out_wide = preprocess_for_ocr(&wide_para);
        assert_eq!(out_wide.width(), OCR_MAX_LONG_EDGE_PX);
        assert!(out_wide.width() > MAX_VISION_LONG_EDGE_PX);
        assert!(out_wide.height() > 120);

        // 4. Huge 4K region (3840x2160): safely downscaled to long edge 2400
        let huge = RgbaImage::from_pixel(3840, 2160, Rgba([30, 30, 30, 255]));
        let out_huge = preprocess_for_ocr(&huge);
        assert_eq!(out_huge.width().max(out_huge.height()), OCR_MAX_LONG_EDGE_PX);
        assert_eq!(out_huge.width(), 2400);
        assert_eq!(out_huge.height(), 1357);
    }

    #[test]
    fn mild_unsharp_mask_preserves_flat_regions_sharpens_edges_and_never_overflows() {
        // Uniform region & gentle gradient below threshold stay pixel-identical.
        let mut flat = RgbaImage::new(12, 12);
        for y in 0..12 {
            for x in 0..12 {
                let v = (100 + x * 2) as u8;
                flat.put_pixel(x, y, Rgba([v, v, v, 255]));
            }
        }
        let flat_out = mild_unsharp_mask(&flat, OCR_UNSHARP_AMOUNT, OCR_UNSHARP_THRESHOLD);
        assert_eq!(flat_out.dimensions(), flat.dimensions());
        assert_eq!(flat_out.as_raw(), flat.as_raw());

        // High-contrast vertical edge sharpens dark side darker and light side brighter.
        let mut edge = RgbaImage::new(12, 12);
        for y in 0..12 {
            for x in 0..12 {
                let v = if x < 6 { 40 } else { 210 };
                edge.put_pixel(x, y, Rgba([v, v, v, 255]));
            }
        }
        let edge_out = mild_unsharp_mask(&edge, OCR_UNSHARP_AMOUNT, OCR_UNSHARP_THRESHOLD);
        assert_eq!(edge_out.dimensions(), (12, 12));
        assert!(edge_out.get_pixel(5, 6)[0] < 40);
        assert!(edge_out.get_pixel(6, 6)[0] > 210);
        assert_eq!(edge_out.get_pixel(1, 6)[0], 40);
        assert_eq!(edge_out.get_pixel(10, 6)[0], 210);

        // Extreme black/white edge clamps cleanly within 0..=255 without overflow/panic.
        let mut extreme = RgbaImage::new(8, 8);
        for y in 0..8 {
            for x in 0..8 {
                let v = if x < 4 { 0 } else { 255 };
                extreme.put_pixel(x, y, Rgba([v, v, v, 255]));
            }
        }
        let extreme_out = mild_unsharp_mask(&extreme, 0.45, 6);
        assert_eq!(extreme_out.get_pixel(3, 4)[0], 0);
        assert_eq!(extreme_out.get_pixel(4, 4)[0], 255);
    }

    #[test]
    fn crop_and_preprocess_separates_high_res_ocr_from_1024_vision_png() {
        let screen = RgbaImage::from_pixel(1920, 1080, Rgba([240, 240, 240, 255]));
        let outcome = crop_and_preprocess(&screen, 100.0, 100.0, 1600.0, 400.0, 1920.0, 1080.0)
            .expect("crop should succeed")
            .expect("crop should be accepted");

        // OCR image preserves full padded resolution (> 1024px) for Windows OCR.
        assert_eq!(outcome.ocr_image.dimensions(), (1624, 424));
        assert!(outcome.ocr_image.width() > MAX_VISION_LONG_EDGE_PX);

        // Encoded PNG bytes for Vision stay strictly capped at <= 1024px.
        let decoded_vision = image::load_from_memory_with_format(
            &outcome.png_bytes,
            image::ImageFormat::Png,
        )
        .expect("vision PNG should decode");
        assert_eq!(decoded_vision.width(), MAX_VISION_LONG_EDGE_PX);
        assert_eq!(decoded_vision.height(), 267);
    }
}
