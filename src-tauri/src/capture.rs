use base64::{engine::general_purpose::STANDARD, Engine};
use image::{
    codecs::png::{CompressionType, FilterType as PngFilter, PngEncoder},
    imageops::{self, FilterType},
    ColorType, GenericImage, ImageEncoder, Rgba, RgbaImage,
};
use xcap::Monitor;

pub const MIN_SELECTION_PX: u32 = 12;
const PADDING_PX: u32 = 12;
const UPSCALE_HEIGHT_THRESHOLD: u32 = 80;
const MAX_LONG_EDGE_PX: u32 = 1024;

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
    pub png_base64: String,
    pub png_bytes: Vec<u8>,
    pub image: RgbaImage,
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
    let processed = preprocess_for_ocr(cropped);
    let png_bytes = encode_png(&processed, CompressionType::Default, PngFilter::Adaptive)?;
    let png_base64 = STANDARD.encode(&png_bytes);

    Ok(Some(CropOutcome {
        png_base64,
        png_bytes,
        image: processed,
        crop_x: px,
        crop_y: py,
        crop_width: crop_w,
        crop_height: crop_h,
    }))
}

pub fn preprocess_for_ocr(cropped: RgbaImage) -> RgbaImage {
    let mut img = add_border_padding(&cropped, PADDING_PX);

    if img.height() < UPSCALE_HEIGHT_THRESHOLD {
        img = imageops::resize(&img, img.width() * 2, img.height() * 2, FilterType::Lanczos3);
    }

    let long_edge = img.width().max(img.height());
    if long_edge > MAX_LONG_EDGE_PX {
        let scale = MAX_LONG_EDGE_PX as f64 / long_edge as f64;
        let new_w = ((img.width() as f64 * scale).round() as u32).max(1);
        let new_h = ((img.height() as f64 * scale).round() as u32).max(1);
        img = imageops::resize(&img, new_w, new_h, FilterType::Lanczos3);
    }

    img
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
    fn preprocess_pads_with_border_color_and_upscales_short_crops() {
        let mut src = RgbaImage::from_pixel(40, 20, Rgba([240, 242, 245, 255]));
        src.put_pixel(0, 0, Rgba([0, 0, 0, 255]));

        // 40x20 -> pad 12 -> 64x44 (<80) -> 2x -> 128x88
        let out = preprocess_for_ocr(src);
        assert_eq!(out.dimensions(), (128, 88));
        assert_eq!(*out.get_pixel(2, 2), Rgba([240, 242, 245, 255]));
    }

    #[test]
    fn preprocess_downscales_long_edge_to_1024() {
        let src = RgbaImage::from_pixel(1600, 400, Rgba([20, 30, 40, 255]));
        // 1600x400 -> pad 12 -> 1624x424 -> long edge capped to 1024
        let out = preprocess_for_ocr(src);
        assert_eq!(out.width(), 1024);
        assert_eq!(out.height(), 267);
    }
}
