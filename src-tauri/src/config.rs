use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const DEFAULT_PRIMARY_MODEL: &str = "gemini-3.1-flash-lite";
pub const DEFAULT_FALLBACK_MODEL: &str = "gemini-3.5-flash-lite";
pub const DEFAULT_CF_TEXT_MODEL: &str = "@cf/google/gemma-4-26b-a4b-it";
pub const DEFAULT_CF_VISION_MODEL: &str = "@cf/google/gemma-4-26b-a4b-it";
pub const DEFAULT_HOTKEY_TRANSLATE: &str = "Alt+Q";
pub const DEFAULT_HOTKEY_VISION: &str = "Alt+W";
pub const DEFAULT_HOTKEY_OCR_COPY: &str = "Alt+C";
pub const DEFAULT_GEMINI_DAILY_LIMIT: u32 = 500;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureMode {
    #[default]
    OcrFirst,
    OcrGoogle,
    VisionDirect,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EndpointMode {
    #[default]
    Auto,
    VertexExpress,
    AiStudio,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_primary_model")]
    pub primary_model: String,
    #[serde(default = "default_fallback_model")]
    pub fallback_model: String,
    #[serde(default)]
    pub mode: CaptureMode,
    #[serde(default)]
    pub endpoint_mode: EndpointMode,
    #[serde(default = "default_cf_enabled")]
    pub cf_enabled: bool,
    #[serde(default)]
    pub cf_account_id: String,
    #[serde(default)]
    pub cf_api_token: String,
    #[serde(default = "default_cf_text_model")]
    pub cf_text_model: String,
    #[serde(default = "default_cf_vision_model")]
    pub cf_vision_model: String,
    #[serde(default = "default_confirm_before_capture")]
    pub confirm_before_capture: bool,
    #[serde(default = "default_hotkey_translate")]
    pub hotkey_translate: String,
    #[serde(default = "default_hotkey_vision")]
    pub hotkey_vision: String,
    #[serde(default = "default_hotkey_ocr_copy")]
    pub hotkey_ocr_copy: String,
    #[serde(default = "default_gemini_daily_limit")]
    pub gemini_daily_limit_estimate: u32,
}

fn default_primary_model() -> String {
    DEFAULT_PRIMARY_MODEL.to_string()
}

fn default_fallback_model() -> String {
    DEFAULT_FALLBACK_MODEL.to_string()
}

fn default_cf_enabled() -> bool {
    true
}

fn default_cf_text_model() -> String {
    DEFAULT_CF_TEXT_MODEL.to_string()
}

fn default_cf_vision_model() -> String {
    DEFAULT_CF_VISION_MODEL.to_string()
}

fn default_confirm_before_capture() -> bool {
    true
}

fn default_hotkey_translate() -> String {
    DEFAULT_HOTKEY_TRANSLATE.to_string()
}

fn default_hotkey_vision() -> String {
    DEFAULT_HOTKEY_VISION.to_string()
}

fn default_hotkey_ocr_copy() -> String {
    DEFAULT_HOTKEY_OCR_COPY.to_string()
}

fn default_gemini_daily_limit() -> u32 {
    DEFAULT_GEMINI_DAILY_LIMIT
}

impl AppConfig {
    pub fn has_cloudflare(&self) -> bool {
        self.cf_enabled
            && !self.cf_account_id.trim().is_empty()
            && !self.cf_api_token.trim().is_empty()
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            api_key: String::new(),
            primary_model: default_primary_model(),
            fallback_model: default_fallback_model(),
            mode: CaptureMode::OcrFirst,
            endpoint_mode: EndpointMode::Auto,
            cf_enabled: default_cf_enabled(),
            cf_account_id: String::new(),
            cf_api_token: String::new(),
            cf_text_model: default_cf_text_model(),
            cf_vision_model: default_cf_vision_model(),
            confirm_before_capture: default_confirm_before_capture(),
            hotkey_translate: default_hotkey_translate(),
            hotkey_vision: default_hotkey_vision(),
            hotkey_ocr_copy: default_hotkey_ocr_copy(),
            gemini_daily_limit_estimate: default_gemini_daily_limit(),
        }
    }
}

pub fn config_path() -> Result<PathBuf, String> {
    let appdata = std::env::var_os("APPDATA")
        .ok_or_else(|| "Không tìm thấy biến môi trường APPDATA.".to_string())?;
    Ok(PathBuf::from(appdata).join("Velingo").join("config.json"))
}

pub fn load_or_create_default() -> Result<AppConfig, String> {
    let path = config_path()?;
    load_or_create_at(&path)
}

pub fn save(cfg: &AppConfig) -> Result<AppConfig, String> {
    let path = config_path()?;
    save_at(&path, cfg)
}

pub fn normalize_and_validate_hotkey(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Phím tắt không được để trống.".to_string());
    }

    let mut has_ctrl = false;
    let mut has_alt = false;
    let mut has_shift = false;
    let mut has_super = false;
    let mut main_key: Option<String> = None;

    for part in trimmed.split('+') {
        let token = part.trim();
        if token.is_empty() {
            return Err(format!("Phím tắt \"{trimmed}\" không hợp lệ."));
        }
        let lower = token.to_ascii_lowercase();
        match lower.as_str() {
            "ctrl" | "control" => has_ctrl = true,
            "alt" => has_alt = true,
            "shift" => has_shift = true,
            "super" | "win" | "meta" | "cmd" | "command" => has_super = true,
            _ => {
                if main_key.is_some() {
                    return Err(format!(
                        "Phím tắt \"{trimmed}\" chỉ được chứa 1 phím chính (A-Z, 0-9, F1-F12)."
                    ));
                }
                let normalized_key = normalize_main_key(token).ok_or_else(|| {
                    format!(
                        "Phím \"{token}\" trong \"{trimmed}\" không được hỗ trợ (chỉ hỗ trợ A-Z, 0-9, F1-F12)."
                    )
                })?;
                main_key = Some(normalized_key);
            }
        }
    }

    if !(has_ctrl || has_alt || has_shift || has_super) {
        return Err(format!(
            "Phím tắt \"{trimmed}\" phải có ít nhất 1 phím bổ trợ (Alt, Ctrl, Shift hoặc Win)."
        ));
    }
    let key = main_key.ok_or_else(|| {
        format!("Phím tắt \"{trimmed}\" thiếu phím chính (A-Z, 0-9 hoặc F1-F12).")
    })?;

    let mut parts = Vec::with_capacity(5);
    if has_ctrl {
        parts.push("Ctrl");
    }
    if has_alt {
        parts.push("Alt");
    }
    if has_shift {
        parts.push("Shift");
    }
    if has_super {
        parts.push("Super");
    }
    parts.push(&key);
    Ok(parts.join("+"))
}

fn normalize_main_key(token: &str) -> Option<String> {
    let upper = token.to_ascii_uppercase();
    let bytes = upper.as_bytes();
    if bytes.len() == 1 && (bytes[0].is_ascii_uppercase() || bytes[0].is_ascii_digit()) {
        return Some(upper);
    }
    if let Some(rest) = upper.strip_prefix('F') {
        if let Ok(num) = rest.parse::<u8>() {
            if (1..=12).contains(&num) && rest == num.to_string() {
                return Some(format!("F{num}"));
            }
        }
    }
    None
}

pub fn validate_hotkey_set(
    translate: &str,
    vision: &str,
    ocr_copy: &str,
) -> Result<(String, String, String), String> {
    let t = normalize_and_validate_hotkey(translate)?;
    let v = normalize_and_validate_hotkey(vision)?;
    let c = normalize_and_validate_hotkey(ocr_copy)?;

    if t.eq_ignore_ascii_case(&v) {
        return Err(format!(
            "Phím tắt Dịch ({t}) và AI Vision ({v}) không được trùng nhau."
        ));
    }
    if t.eq_ignore_ascii_case(&c) {
        return Err(format!(
            "Phím tắt Dịch ({t}) và Chép OCR ({c}) không được trùng nhau."
        ));
    }
    if v.eq_ignore_ascii_case(&c) {
        return Err(format!(
            "Phím tắt AI Vision ({v}) và Chép OCR ({c}) không được trùng nhau."
        ));
    }

    Ok((t, v, c))
}

pub fn normalize_config(cfg: &AppConfig) -> Result<AppConfig, String> {
    let raw_t = non_empty_or(&cfg.hotkey_translate, DEFAULT_HOTKEY_TRANSLATE);
    let raw_v = non_empty_or(&cfg.hotkey_vision, DEFAULT_HOTKEY_VISION);
    let raw_c = non_empty_or(&cfg.hotkey_ocr_copy, DEFAULT_HOTKEY_OCR_COPY);
    let (hotkey_translate, hotkey_vision, hotkey_ocr_copy) =
        validate_hotkey_set(&raw_t, &raw_v, &raw_c)?;

    Ok(AppConfig {
        api_key: cfg.api_key.trim().to_string(),
        primary_model: non_empty_or(&cfg.primary_model, DEFAULT_PRIMARY_MODEL),
        fallback_model: non_empty_or(&cfg.fallback_model, DEFAULT_FALLBACK_MODEL),
        mode: cfg.mode,
        endpoint_mode: cfg.endpoint_mode,
        cf_enabled: cfg.cf_enabled,
        cf_account_id: cfg.cf_account_id.trim().to_string(),
        cf_api_token: cfg.cf_api_token.trim().to_string(),
        cf_text_model: non_empty_or(&cfg.cf_text_model, DEFAULT_CF_TEXT_MODEL),
        cf_vision_model: non_empty_or(&cfg.cf_vision_model, DEFAULT_CF_VISION_MODEL),
        confirm_before_capture: cfg.confirm_before_capture,
        hotkey_translate,
        hotkey_vision,
        hotkey_ocr_copy,
        gemini_daily_limit_estimate: if cfg.gemini_daily_limit_estimate == 0 {
            DEFAULT_GEMINI_DAILY_LIMIT
        } else {
            cfg.gemini_daily_limit_estimate
        },
    })
}

pub fn save_at(path: &Path, cfg: &AppConfig) -> Result<AppConfig, String> {
    let normalized = normalize_config(cfg)?;

    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Không thể tạo thư mục cấu hình: {e}"))?;
    }
    let body = serde_json::to_string_pretty(&normalized)
        .map_err(|e| format!("Lỗi tuần tự hóa cấu hình: {e}"))?;
    fs::write(path, body).map_err(|e| format!("Không thể ghi file config.json: {e}"))?;
    Ok(normalized)
}

fn non_empty_or(value: &str, fallback: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn load_or_create_at(path: &Path) -> Result<AppConfig, String> {
    if !path.exists() {
        let cfg = AppConfig::default();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Không thể tạo thư mục cấu hình: {e}"))?;
        }
        let body = serde_json::to_string_pretty(&cfg)
            .map_err(|e| format!("Lỗi tuần tự hóa cấu hình mặc định: {e}"))?;
        fs::write(path, body).map_err(|e| format!("Không thể ghi file config.json: {e}"))?;
        return Ok(cfg);
    }

    let raw = fs::read_to_string(path)
        .map_err(|e| format!("Không thể đọc {}: {e}", path.display()))?;
    // Strip UTF-8 BOM added by Windows Notepad / PowerShell 5.1 Set-Content.
    serde_json::from_str(raw.trim_start_matches('\u{feff}'))
        .map_err(|e| format!("File config.json sai định dạng JSON: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn creates_default_config_file_when_missing() {
        let dir = std::env::temp_dir().join(format!("velingo_cfg_test_{}", std::process::id()));
        let path = dir.join("config.json");
        let _ = fs::remove_dir_all(&dir);

        let cfg = load_or_create_at(&path).expect("should create default config");
        assert!(path.exists());
        assert_eq!(cfg.api_key, "");
        assert_eq!(cfg.primary_model, "gemini-3.1-flash-lite");
        assert_eq!(cfg.fallback_model, "gemini-3.5-flash-lite");
        assert_eq!(cfg.mode, CaptureMode::OcrFirst);
        assert_eq!(cfg.endpoint_mode, EndpointMode::Auto);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_partial_config_with_defaults() {
        let parsed: AppConfig = serde_json::from_str(r#"{"api_key":"AQ.test","mode":"vision_direct"}"#)
            .expect("should parse partial json");
        assert_eq!(parsed.api_key, "AQ.test");
        assert_eq!(parsed.primary_model, "gemini-3.1-flash-lite");
        assert_eq!(parsed.fallback_model, "gemini-3.5-flash-lite");
        assert_eq!(parsed.mode, CaptureMode::VisionDirect);
        assert_eq!(parsed.endpoint_mode, EndpointMode::Auto);
    }

    #[test]
    fn handles_utf8_bom_in_config_file() {
        let dir = std::env::temp_dir().join(format!("velingo_bom_test_{}", std::process::id()));
        let path = dir.join("config.json");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(&path, "\u{feff}{\"api_key\":\"AIzaBom\"}").unwrap();

        let cfg = load_or_create_at(&path).expect("should parse UTF-8 BOM config");
        assert_eq!(cfg.api_key, "AIzaBom");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn saves_and_reloads_config_with_trimmed_values() {
        let dir = std::env::temp_dir().join(format!("velingo_save_test_{}", std::process::id()));
        let path = dir.join("config.json");
        let _ = fs::remove_dir_all(&dir);

        let saved = save_at(
            &path,
            &AppConfig {
                api_key: "  AIzaKey  ".into(),
                primary_model: "  gemini-2.5-flash-lite ".into(),
                fallback_model: "   ".into(),
                mode: CaptureMode::VisionDirect,
                endpoint_mode: EndpointMode::AiStudio,
                cf_enabled: true,
                cf_account_id: "  acct-1 ".into(),
                cf_api_token: "  tok-1 ".into(),
                cf_text_model: " ".into(),
                cf_vision_model: "  @cf/custom/vision  ".into(),
                confirm_before_capture: false,
                hotkey_translate: "ctrl+shift+q".into(),
                hotkey_vision: " ".into(),
                hotkey_ocr_copy: "win+c".into(),
                gemini_daily_limit_estimate: 0,
            },
        )
        .expect("should save config");

        assert_eq!(saved.api_key, "AIzaKey");
        assert_eq!(saved.primary_model, "gemini-2.5-flash-lite");
        assert_eq!(saved.fallback_model, DEFAULT_FALLBACK_MODEL);
        assert_eq!(saved.cf_account_id, "acct-1");
        assert_eq!(saved.cf_api_token, "tok-1");
        assert_eq!(saved.cf_text_model, DEFAULT_CF_TEXT_MODEL);
        assert_eq!(saved.cf_vision_model, "@cf/custom/vision");
        assert!(!saved.confirm_before_capture);
        assert_eq!(saved.hotkey_translate, "Ctrl+Shift+Q");
        assert_eq!(saved.hotkey_vision, DEFAULT_HOTKEY_VISION);
        assert_eq!(saved.hotkey_ocr_copy, "Super+C");
        assert_eq!(saved.gemini_daily_limit_estimate, DEFAULT_GEMINI_DAILY_LIMIT);

        let reloaded = load_or_create_at(&path).expect("should reload");
        assert_eq!(reloaded, saved);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn deserializes_legacy_config_without_cloudflare_fields() {
        let legacy = r#"{
            "api_key": "AIzaLegacy",
            "primary_model": "gemini-3.1-flash-lite",
            "fallback_model": "gemini-3.5-flash-lite",
            "mode": "ocr_first",
            "endpoint_mode": "auto"
        }"#;
        let parsed: AppConfig = serde_json::from_str(legacy).expect("legacy json should parse");
        assert!(parsed.cf_enabled);
        assert_eq!(parsed.cf_account_id, "");
        assert_eq!(parsed.cf_api_token, "");
        assert_eq!(parsed.cf_text_model, "@cf/google/gemma-4-26b-a4b-it");
        assert_eq!(parsed.cf_vision_model, "@cf/google/gemma-4-26b-a4b-it");
        assert!(parsed.confirm_before_capture);
        assert!(!parsed.has_cloudflare());

        let with_cf = AppConfig {
            cf_enabled: true,
            cf_account_id: "acct123".into(),
            cf_api_token: "tok456".into(),
            ..parsed
        };
        assert!(with_cf.has_cloudflare());

        let disabled_cf = AppConfig {
            cf_enabled: false,
            ..with_cf
        };
        assert!(!disabled_cf.has_cloudflare());
    }

    #[test]
    fn deserializes_legacy_config_missing_confirm_before_capture_and_preserves_keys() {
        let legacy = r#"{
            "api_key": "AIzaKeepMe",
            "primary_model": "gemini-3.1-flash-lite",
            "fallback_model": "gemini-3.5-flash-lite",
            "mode": "vision_direct",
            "endpoint_mode": "ai_studio",
            "cf_enabled": true,
            "cf_account_id": "acct-keep",
            "cf_api_token": "tok-keep"
        }"#;
        let parsed: AppConfig = serde_json::from_str(legacy).expect("legacy json should parse");
        assert_eq!(parsed.api_key, "AIzaKeepMe");
        assert_eq!(parsed.mode, CaptureMode::VisionDirect);
        assert_eq!(parsed.endpoint_mode, EndpointMode::AiStudio);
        assert_eq!(parsed.cf_account_id, "acct-keep");
        assert_eq!(parsed.cf_api_token, "tok-keep");
        assert_eq!(parsed.cf_text_model, "@cf/google/gemma-4-26b-a4b-it");
        assert!(parsed.confirm_before_capture);
        assert_eq!(parsed.hotkey_translate, "Alt+Q");
        assert_eq!(parsed.hotkey_vision, "Alt+W");
        assert_eq!(parsed.hotkey_ocr_copy, "Alt+C");
        assert_eq!(parsed.gemini_daily_limit_estimate, 500);
        assert_eq!(DEFAULT_CF_TEXT_MODEL, "@cf/google/gemma-4-26b-a4b-it");
    }

    #[test]
    fn validates_and_normalizes_hotkeys_and_rejects_invalid_or_duplicate() {
        assert_eq!(normalize_and_validate_hotkey("alt+q").unwrap(), "Alt+Q");
        assert_eq!(
            normalize_and_validate_hotkey("shift + ctrl + f12").unwrap(),
            "Ctrl+Shift+F12"
        );
        assert_eq!(normalize_and_validate_hotkey("win+1").unwrap(), "Super+1");

        // Reject bare keys without modifiers and unsupported keys.
        assert!(normalize_and_validate_hotkey("A").is_err());
        assert!(normalize_and_validate_hotkey("Enter").is_err());
        assert!(normalize_and_validate_hotkey("Esc").is_err());
        assert!(normalize_and_validate_hotkey("Ctrl+Alt").is_err());
        assert!(normalize_and_validate_hotkey("Alt+F13").is_err());
        assert!(normalize_and_validate_hotkey("Alt+Enter").is_err());

        // Reject duplicates case-insensitively and regardless of modifier order.
        let ok = validate_hotkey_set("alt+q", "ctrl+shift+w", "win+c").unwrap();
        assert_eq!(
            ok,
            (
                "Alt+Q".to_string(),
                "Ctrl+Shift+W".to_string(),
                "Super+C".to_string()
            )
        );
        assert!(validate_hotkey_set("Alt+Q", "alt+q", "Alt+C").is_err());
        assert!(validate_hotkey_set("Shift+Alt+Q", "Alt+Shift+q", "Alt+C").is_err());
    }

    #[test]
    fn supports_ocr_google_mode_roundtrip_and_keeps_legacy_default() {
        let parsed: AppConfig =
            serde_json::from_str(r#"{"mode":"ocr_google"}"#).expect("should parse ocr_google");
        assert_eq!(parsed.mode, CaptureMode::OcrGoogle);

        let legacy: AppConfig =
            serde_json::from_str(r#"{"api_key":"AIzaOld"}"#).expect("should parse legacy");
        assert_eq!(legacy.mode, CaptureMode::OcrFirst);

        let dir = std::env::temp_dir().join(format!(
            "velingo_cfg_ocr_google_test_{}",
            std::process::id()
        ));
        let path = dir.join("config.json");
        let _ = fs::remove_dir_all(&dir);

        let saved = save_at(&path, &parsed).expect("should save ocr_google config");
        assert_eq!(saved.mode, CaptureMode::OcrGoogle);
        let reloaded = load_or_create_at(&path).expect("should reload ocr_google config");
        assert_eq!(reloaded.mode, CaptureMode::OcrGoogle);

        let _ = fs::remove_dir_all(&dir);
    }
}
