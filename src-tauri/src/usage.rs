use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::config::AppConfig;

pub const CF_DAILY_NEURON_LIMIT: f64 = 10_000.0;
pub const CF_INPUT_NEURONS_PER_1M: f64 = 9.091;
pub const CF_OUTPUT_NEURONS_PER_1M: f64 = 27.273;
pub const CF_FALLBACK_TEXT_NEURONS: f64 = 3.64;
pub const CF_FALLBACK_VISION_NEURONS: f64 = 6.55;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelUsage {
    #[serde(default)]
    pub requests: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CloudflareUsage {
    #[serde(default)]
    pub text_requests: u64,
    #[serde(default)]
    pub vision_requests: u64,
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub estimated_neurons: f64,
    #[serde(default)]
    pub text_neurons: f64,
    #[serde(default)]
    pub vision_neurons: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UsageStore {
    #[serde(default)]
    pub gemini_primary: ModelUsage,
    #[serde(default)]
    pub gemini_fallback: ModelUsage,
    #[serde(default)]
    pub cloudflare: CloudflareUsage,
    #[serde(default)]
    pub ocr_offline_copies: u64,
    #[serde(default)]
    pub google_translate_requests: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GeminiModelSummary {
    pub model_name: String,
    pub requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub remaining_estimate: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudflareSummary {
    pub text_requests: u64,
    pub vision_requests: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub estimated_neurons: f64,
    pub daily_neuron_limit: f64,
    pub remaining_neurons: f64,
    pub remaining_text_estimate: u64,
    pub remaining_vision_estimate: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageSummary {
    pub gemini_daily_limit_estimate: u32,
    pub cooldown_remaining_secs: u64,
    pub gemini_primary: GeminiModelSummary,
    pub gemini_fallback: GeminiModelSummary,
    pub cloudflare: CloudflareSummary,
    pub ocr_offline_copies: u64,
    pub google_translate_requests: u64,
}

pub fn usage_path() -> Result<PathBuf, String> {
    let appdata = std::env::var_os("APPDATA")
        .ok_or_else(|| "Không tìm thấy biến môi trường APPDATA.".to_string())?;
    Ok(PathBuf::from(appdata).join("Velingo").join("usage.json"))
}

pub fn load_or_default() -> UsageStore {
    usage_path()
        .map(|p| load_or_default_at(&p))
        .unwrap_or_default()
}

pub fn save(store: &UsageStore) -> Result<(), String> {
    let path = usage_path()?;
    save_at(&path, store)
}

pub fn load_or_default_at(path: &Path) -> UsageStore {
    let Ok(raw) = fs::read_to_string(path) else {
        return UsageStore::default();
    };
    serde_json::from_str(raw.trim_start_matches('\u{feff}')).unwrap_or_default()
}

pub fn save_at(path: &Path, store: &UsageStore) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("Không thể tạo thư mục lưu usage.json: {e}"))?;
    }
    let body = serde_json::to_string(store)
        .map_err(|e| format!("Lỗi tuần tự hóa usage.json: {e}"))?;

    let tmp_name = format!(
        ".usage.tmp.{}.json",
        std::process::id()
    );
    let tmp_path = path.with_file_name(tmp_name);
    fs::write(&tmp_path, body)
        .map_err(|e| format!("Không thể ghi file tạm usage.json: {e}"))?;
    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("Không thể thay thế file usage.json: {e}"));
    }
    Ok(())
}

pub fn estimate_cf_neurons(
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    used_vision: bool,
) -> f64 {
    let in_tok = input_tokens.unwrap_or(0);
    let out_tok = output_tokens.unwrap_or(0);
    if in_tok > 0 || out_tok > 0 {
        (in_tok as f64 / 1_000_000.0) * CF_INPUT_NEURONS_PER_1M
            + (out_tok as f64 / 1_000_000.0) * CF_OUTPUT_NEURONS_PER_1M
    } else if used_vision {
        CF_FALLBACK_VISION_NEURONS
    } else {
        CF_FALLBACK_TEXT_NEURONS
    }
}

impl UsageStore {
    pub fn record_gemini(
        &mut self,
        is_fallback: bool,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
    ) {
        let target = if is_fallback {
            &mut self.gemini_fallback
        } else {
            &mut self.gemini_primary
        };
        target.requests = target.requests.saturating_add(1);
        target.input_tokens = target
            .input_tokens
            .saturating_add(input_tokens.unwrap_or(0));
        target.output_tokens = target
            .output_tokens
            .saturating_add(output_tokens.unwrap_or(0));
    }

    pub fn record_cloudflare(
        &mut self,
        used_vision: bool,
        input_tokens: Option<u64>,
        output_tokens: Option<u64>,
    ) {
        let neurons = estimate_cf_neurons(input_tokens, output_tokens, used_vision);
        if used_vision {
            self.cloudflare.vision_requests = self.cloudflare.vision_requests.saturating_add(1);
            self.cloudflare.vision_neurons += neurons;
        } else {
            self.cloudflare.text_requests = self.cloudflare.text_requests.saturating_add(1);
            self.cloudflare.text_neurons += neurons;
        }
        self.cloudflare.input_tokens = self
            .cloudflare
            .input_tokens
            .saturating_add(input_tokens.unwrap_or(0));
        self.cloudflare.output_tokens = self
            .cloudflare
            .output_tokens
            .saturating_add(output_tokens.unwrap_or(0));
        self.cloudflare.estimated_neurons += neurons;
    }

    pub fn record_ocr_offline(&mut self) {
        self.ocr_offline_copies = self.ocr_offline_copies.saturating_add(1);
    }

    pub fn record_google_translate(&mut self) {
        self.google_translate_requests = self.google_translate_requests.saturating_add(1);
    }

    pub fn build_summary(&self, cfg: &AppConfig, cooldown_remaining_secs: u64) -> UsageSummary {
        let limit = cfg.gemini_daily_limit_estimate.max(1) as u64;
        let remaining_neurons = (CF_DAILY_NEURON_LIMIT - self.cloudflare.estimated_neurons).max(0.0);

        let avg_text = if self.cloudflare.text_requests > 0 && self.cloudflare.text_neurons > 0.0 {
            (self.cloudflare.text_neurons / self.cloudflare.text_requests as f64).max(0.01)
        } else {
            CF_FALLBACK_TEXT_NEURONS
        };
        let avg_vision =
            if self.cloudflare.vision_requests > 0 && self.cloudflare.vision_neurons > 0.0 {
                (self.cloudflare.vision_neurons / self.cloudflare.vision_requests as f64).max(0.01)
            } else {
                CF_FALLBACK_VISION_NEURONS
            };

        let remaining_text_estimate = (remaining_neurons / avg_text).floor().max(0.0) as u64;
        let remaining_vision_estimate = (remaining_neurons / avg_vision).floor().max(0.0) as u64;

        UsageSummary {
            gemini_daily_limit_estimate: cfg.gemini_daily_limit_estimate.max(1),
            cooldown_remaining_secs,
            gemini_primary: GeminiModelSummary {
                model_name: cfg.primary_model.clone(),
                requests: self.gemini_primary.requests,
                input_tokens: self.gemini_primary.input_tokens,
                output_tokens: self.gemini_primary.output_tokens,
                remaining_estimate: limit.saturating_sub(self.gemini_primary.requests),
            },
            gemini_fallback: GeminiModelSummary {
                model_name: cfg.fallback_model.clone(),
                requests: self.gemini_fallback.requests,
                input_tokens: self.gemini_fallback.input_tokens,
                output_tokens: self.gemini_fallback.output_tokens,
                remaining_estimate: limit.saturating_sub(self.gemini_fallback.requests),
            },
            cloudflare: CloudflareSummary {
                text_requests: self.cloudflare.text_requests,
                vision_requests: self.cloudflare.vision_requests,
                input_tokens: self.cloudflare.input_tokens,
                output_tokens: self.cloudflare.output_tokens,
                estimated_neurons: self.cloudflare.estimated_neurons,
                daily_neuron_limit: CF_DAILY_NEURON_LIMIT,
                remaining_neurons,
                remaining_text_estimate,
                remaining_vision_estimate,
            },
            ocr_offline_copies: self.ocr_offline_copies,
            google_translate_requests: self.google_translate_requests,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calculates_cloudflare_neurons_from_tokens_and_fallbacks() {
        let exact = estimate_cf_neurons(Some(1_000_000), Some(1_000_000), false);
        assert!((exact - (9.091 + 27.273)).abs() < 1e-6);

        let fallback_text = estimate_cf_neurons(None, None, false);
        assert!((fallback_text - CF_FALLBACK_TEXT_NEURONS).abs() < 1e-6);

        let fallback_vision = estimate_cf_neurons(None, None, true);
        assert!((fallback_vision - CF_FALLBACK_VISION_NEURONS).abs() < 1e-6);
    }

    #[test]
    fn remaining_estimates_never_go_negative() {
        let mut store = UsageStore::default();
        store.gemini_primary.requests = 750;
        store.cloudflare.text_requests = 10;
        store.cloudflare.estimated_neurons = 12_500.0;
        store.cloudflare.text_neurons = 12_500.0;
        store.record_ocr_offline();

        let cfg = AppConfig::default();
        let summary = store.build_summary(&cfg, 95);
        assert_eq!(summary.gemini_primary.remaining_estimate, 0);
        assert_eq!(summary.gemini_fallback.remaining_estimate, 500);
        assert_eq!(summary.cooldown_remaining_secs, 95);
        assert_eq!(summary.cloudflare.remaining_neurons, 0.0);
        assert_eq!(summary.cloudflare.remaining_text_estimate, 0);
        assert_eq!(summary.cloudflare.remaining_vision_estimate, 0);
        assert_eq!(summary.ocr_offline_copies, 1);
    }

    #[test]
    fn saves_atomically_reloads_and_recovers_from_corrupt_json() {
        let dir = std::env::temp_dir().join(format!("velingo_usage_test_{}", std::process::id()));
        let path = dir.join("usage.json");
        let _ = fs::remove_dir_all(&dir);

        // Missing file -> empty default without error.
        assert_eq!(load_or_default_at(&path), UsageStore::default());

        let mut store = UsageStore::default();
        store.record_gemini(false, Some(100), Some(40));
        store.record_gemini(true, Some(50), Some(20));
        store.record_cloudflare(false, Some(400_000), Some(100_000));
        store.record_cloudflare(true, None, None);
        store.record_ocr_offline();

        save_at(&path, &store).expect("atomic save should succeed");
        let bytes = fs::read(&path).expect("usage.json should exist");
        assert!(bytes.len() < 1024, "usage.json must stay under 1 KB");

        // Ensure no leftover temp files exist in the directory.
        let entries: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .collect();
        assert_eq!(entries.len(), 1);

        let reloaded = load_or_default_at(&path);
        assert_eq!(reloaded.gemini_primary.requests, 1);
        assert_eq!(reloaded.gemini_primary.input_tokens, 100);
        assert_eq!(reloaded.gemini_fallback.requests, 1);
        assert_eq!(reloaded.cloudflare.text_requests, 1);
        assert_eq!(reloaded.cloudflare.vision_requests, 1);
        assert_eq!(reloaded.ocr_offline_copies, 1);

        // Corrupted JSON -> recovers cleanly to default without panic.
        fs::write(&path, "{broken json!!!").unwrap();
        assert_eq!(load_or_default_at(&path), UsageStore::default());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn tracks_google_translate_requests_under_1kb_and_recovers_legacy_usage_json() {
        let dir = std::env::temp_dir().join(format!(
            "velingo_usage_gg_test_{}",
            std::process::id()
        ));
        let path = dir.join("usage.json");
        let _ = fs::remove_dir_all(&dir);

        let mut store = UsageStore::default();
        store.record_google_translate();
        store.record_google_translate();
        assert_eq!(store.google_translate_requests, 2);

        let summary = store.build_summary(&AppConfig::default(), 0);
        assert_eq!(summary.google_translate_requests, 2);
        let summary_json = serde_json::to_value(&summary).expect("summary should serialize");
        assert_eq!(summary_json["googleTranslateRequests"], 2);

        save_at(&path, &store).expect("should save usage with google_translate_requests");
        let bytes = fs::read(&path).expect("usage.json should exist");
        assert!(bytes.len() < 1024, "usage.json must stay under 1 KB");
        assert_eq!(load_or_default_at(&path).google_translate_requests, 2);

        // Legacy usage.json without google_translate_requests recovers to 0 while keeping old data.
        let legacy_json = r#"{"gemini_primary":{"requests":5,"input_tokens":100,"output_tokens":50},"gemini_fallback":{"requests":0,"input_tokens":0,"output_tokens":0},"cloudflare":{"text_requests":1,"vision_requests":0,"input_tokens":10,"output_tokens":5,"estimated_neurons":3.64,"text_neurons":3.64,"vision_neurons":0.0},"ocr_offline_copies":3}"#;
        fs::write(&path, legacy_json).unwrap();
        let legacy = load_or_default_at(&path);
        assert_eq!(legacy.gemini_primary.requests, 5);
        assert_eq!(legacy.ocr_offline_copies, 3);
        assert_eq!(legacy.google_translate_requests, 0);

        let _ = fs::remove_dir_all(&dir);
    }
}
