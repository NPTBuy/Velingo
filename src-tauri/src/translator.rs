use std::future::Future;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};

use crate::config::{
    AppConfig, CaptureMode, EndpointMode, DEFAULT_CF_TEXT_MODEL, DEFAULT_CF_VISION_MODEL,
};
use crate::ocr;

pub const GEMINI_COOLDOWN: Duration = Duration::from_secs(15 * 60);

pub const SYSTEM_PROMPT: &str = "Translate accurately to Vietnamese. Return ONLY compact JSON: {\"l\":\"en|ja|other\",\"r\":[...]}. Rules: 1) Split into logical sentences/lines. 2) If source is English, each item in r is [source, vietnamese]. If source is a short 1-3 word English term, give part of speech and concise contextual Vietnamese meanings. 3) If source is Japanese or any other non-English/non-Vietnamese language, each item in r is [source, english, vietnamese]. 4) If input is an image, read all visible text accurately first, then apply the rules above. No extra text.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThinkingPolicy {
    Minimal,
    Low,
    Omit,
}

impl ThinkingPolicy {
    fn next_fallback(self) -> Option<Self> {
        match self {
            Self::Minimal => Some(Self::Low),
            Self::Low => Some(Self::Omit),
            Self::Omit => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TranslateInput<'a> {
    Text(&'a str),
    ImagePngBase64(&'a str),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslationRow {
    pub source: String,
    pub english: Option<String>,
    pub vietnamese: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedTranslation {
    pub language: String,
    pub rows: Vec<TranslationRow>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Gemini,
    Cloudflare,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TokenUsage {
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranslationResult {
    pub language: String,
    pub rows: Vec<TranslationRow>,
    pub model_used: String,
    pub provider: Provider,
    pub used_vision: bool,
    pub ocr_text: Option<String>,
    pub cached: bool,
    #[serde(skip)]
    pub token_usage: TokenUsage,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FailoverOutcome {
    parsed: ParsedTranslation,
    model_used: String,
    provider: Provider,
    token_usage: TokenUsage,
}

#[derive(Debug)]
struct GeminiAttemptError {
    message: String,
    saw_429: bool,
    saw_503: bool,
}

#[derive(Clone, Debug)]
struct HttpOutcome {
    status: u16,
    body: String,
}

pub fn build_endpoint_url(model: &str, api_key: &str, endpoint_mode: EndpointMode) -> String {
    let key = api_key.trim();
    let model = model.trim();
    let use_vertex = match endpoint_mode {
        EndpointMode::VertexExpress => true,
        EndpointMode::AiStudio => false,
        EndpointMode::Auto => key.starts_with("AQ."),
    };

    if use_vertex {
        format!(
            "https://aiplatform.googleapis.com/v1/publishers/google/models/{model}:generateContent?key={key}"
        )
    } else {
        format!(
            "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent?key={key}"
        )
    }
}

pub fn build_request_body(input: TranslateInput<'_>, thinking: ThinkingPolicy) -> Value {
    let parts = match input {
        TranslateInput::Text(text) => json!([{ "text": text }]),
        TranslateInput::ImagePngBase64(b64) => json!([{
            "inlineData": {
                "mimeType": "image/png",
                "data": b64
            }
        }]),
    };

    let mut generation_config = serde_json::Map::new();
    generation_config.insert("responseMimeType".to_string(), json!("application/json"));
    match thinking {
        ThinkingPolicy::Minimal => {
            generation_config.insert(
                "thinkingConfig".to_string(),
                json!({ "thinkingLevel": "MINIMAL" }),
            );
        }
        ThinkingPolicy::Low => {
            generation_config.insert(
                "thinkingConfig".to_string(),
                json!({ "thinkingLevel": "LOW" }),
            );
        }
        ThinkingPolicy::Omit => {}
    }

    json!({
        "systemInstruction": {
            "parts": [{ "text": SYSTEM_PROMPT }]
        },
        "contents": [{
            "role": "user",
            "parts": parts
        }],
        "generationConfig": Value::Object(generation_config)
    })
}

pub fn build_cf_endpoint_url(account_id: &str) -> String {
    format!(
        "https://api.cloudflare.com/client/v4/accounts/{}/ai/v1/chat/completions",
        account_id.trim()
    )
}

pub fn build_cf_request_body(
    model: &str,
    input: TranslateInput<'_>,
    include_optional_params: bool,
) -> Value {
    let user_content = match input {
        TranslateInput::Text(text) => json!(text),
        TranslateInput::ImagePngBase64(b64) => json!([
            {
                "type": "image_url",
                "image_url": { "url": format!("data:image/png;base64,{b64}") }
            },
            {
                "type": "text",
                "text": "Read all visible text in this image and translate per system rules."
            }
        ]),
    };

    let mut body = serde_json::Map::new();
    body.insert("model".to_string(), json!(model.trim()));
    body.insert(
        "messages".to_string(),
        json!([
            { "role": "system", "content": SYSTEM_PROMPT },
            { "role": "user", "content": user_content }
        ]),
    );
    body.insert("max_tokens".to_string(), json!(768));
    body.insert("temperature".to_string(), json!(0.1));
    if include_optional_params {
        body.insert(
            "response_format".to_string(),
            json!({ "type": "json_object" }),
        );
        body.insert("reasoning_effort".to_string(), json!("none"));
    }

    Value::Object(body)
}

pub fn parse_compact_json(raw: &str) -> Result<ParsedTranslation, String> {
    let without_think = strip_think_blocks(raw);
    let cleaned = strip_markdown_fence(&without_think);
    let json_slice = extract_json_object(cleaned).unwrap_or(cleaned);

    let value: Value = serde_json::from_str(json_slice)
        .map_err(|e| format!("Không thể đọc JSON trả về từ AI: {e}"))?;

    let language = value
        .get("l")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "other".to_string());

    let mut rows = Vec::new();
    if let Some(items) = value.get("r").and_then(Value::as_array) {
        for item in items {
            let Some(arr) = item.as_array() else {
                continue;
            };
            let cols: Vec<String> = arr.iter().filter_map(value_to_string).collect();
            match cols.len() {
                0 => continue,
                1 => rows.push(TranslationRow {
                    source: String::new(),
                    english: None,
                    vietnamese: cols[0].clone(),
                }),
                2 => rows.push(TranslationRow {
                    source: cols[0].clone(),
                    english: None,
                    vietnamese: cols[1].clone(),
                }),
                _ => rows.push(TranslationRow {
                    source: cols[0].clone(),
                    english: Some(cols[1].clone()),
                    vietnamese: cols[2].clone(),
                }),
            }
        }
    }

    Ok(ParsedTranslation { language, rows })
}

pub async fn translate_capture(
    config: &AppConfig,
    png_base64: &str,
    ocr_text: Option<&str>,
    force_vision: bool,
    gemini_cooldown_until: &Mutex<Option<Instant>>,
) -> Result<TranslationResult, String> {
    let trimmed_ocr = ocr_text.map(str::trim).filter(|s| !s.is_empty());
    let use_ocr_text = !force_vision
        && config.mode == CaptureMode::OcrFirst
        && trimmed_ocr.is_some_and(ocr::is_usable_ocr_text);

    let (input, used_vision) = if use_ocr_text {
        (TranslateInput::Text(trimmed_ocr.unwrap()), false)
    } else {
        (TranslateInput::ImagePngBase64(png_base64), true)
    };

    let client = shared_http_client()?;
    let mut cooldown_snapshot = gemini_cooldown_until.lock().ok().and_then(|g| *g);
    let token = config.cf_api_token.trim().to_string();

    let outcome = execute_with_failover(
        config,
        input,
        Instant::now(),
        &mut cooldown_snapshot,
        |url, body| post_gemini_http(client.clone(), url, body),
        |url, body| post_cf_http(client.clone(), url, token.clone(), body),
    )
    .await;

    if let Ok(mut guard) = gemini_cooldown_until.lock() {
        *guard = cooldown_snapshot;
    }

    let outcome = outcome?;
    Ok(TranslationResult {
        language: outcome.parsed.language,
        rows: outcome.parsed.rows,
        model_used: outcome.model_used,
        provider: outcome.provider,
        used_vision,
        ocr_text: trimmed_ocr.map(str::to_string),
        cached: false,
        token_usage: outcome.token_usage,
    })
}

pub async fn test_connection(config: &AppConfig) -> Result<String, String> {
    let client = shared_http_client()?;
    let (_parsed, model_used) =
        send_gemini_request(client, config, TranslateInput::Text("Hello")).await?;
    Ok(format!("Kết nối thành công (model: {model_used})."))
}

pub async fn test_cloudflare_connection(config: &AppConfig) -> Result<String, String> {
    if config.cf_account_id.trim().is_empty() || config.cf_api_token.trim().is_empty() {
        return Err("Thiếu Account ID hoặc API Token của Cloudflare Workers AI.".to_string());
    }
    let client = shared_http_client()?;
    let token = config.cf_api_token.trim().to_string();
    let (_parsed, model_used, _usage) =
        execute_cf(config, TranslateInput::Text("Hi"), |url, body| {
            post_cf_http(client.clone(), url, token.clone(), body)
        })
        .await?;
    Ok(format!(
        "Kết nối Cloudflare thành công (model: {model_used})."
    ))
}

fn shared_http_client() -> Result<&'static reqwest::Client, String> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(30))
                .build()
                .map_err(|e| format!("Không thể khởi tạo HTTP client: {e}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

async fn post_gemini_http(
    client: reqwest::Client,
    url: String,
    body: Value,
) -> Result<HttpOutcome, String> {
    let resp = client.post(&url).json(&body).send().await.map_err(|e| {
        let reason = short_reason(&e.to_string());
        format!("Không thể kết nối tới Gemini API (mất mạng hoặc quá thời gian chờ): {reason}")
    })?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    Ok(HttpOutcome { status, body: text })
}

async fn post_cf_http(
    client: reqwest::Client,
    url: String,
    api_token: String,
    body: Value,
) -> Result<HttpOutcome, String> {
    let resp = client
        .post(&url)
        .bearer_auth(api_token)
        .json(&body)
        .send()
        .await
        .map_err(|e| {
            let reason = short_reason(&e.to_string());
            format!("Không thể kết nối tới Cloudflare Workers AI: {reason}")
        })?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    Ok(HttpOutcome { status, body: text })
}

async fn send_gemini_request(
    client: &reqwest::Client,
    config: &AppConfig,
    input: TranslateInput<'_>,
) -> Result<(ParsedTranslation, String), String> {
    execute_with_retry(config, input, |url, body| {
        post_gemini_http(client.clone(), url, body)
    })
    .await
}

async fn execute_with_retry<F, Fut>(
    config: &AppConfig,
    input: TranslateInput<'_>,
    send: F,
) -> Result<(ParsedTranslation, String), String>
where
    F: FnMut(String, Value) -> Fut,
    Fut: Future<Output = Result<HttpOutcome, String>>,
{
    execute_gemini_detailed(config, input, send)
        .await
        .map(|(parsed, model, _usage)| (parsed, model))
        .map_err(|e| e.message)
}

async fn execute_gemini_detailed<F, Fut>(
    config: &AppConfig,
    input: TranslateInput<'_>,
    mut send: F,
) -> Result<(ParsedTranslation, String, TokenUsage), GeminiAttemptError>
where
    F: FnMut(String, Value) -> Fut,
    Fut: Future<Output = Result<HttpOutcome, String>>,
{
    if config.api_key.trim().is_empty() {
        return Err(GeminiAttemptError {
            message: "Thiếu API Key: hãy điền \"api_key\" trong %APPDATA%\\Velingo\\config.json."
                .to_string(),
            saw_429: false,
            saw_503: false,
        });
    }

    let primary = config.primary_model.trim();
    if primary.is_empty() {
        return Err(GeminiAttemptError {
            message: "Thiếu primary_model trong config.json.".to_string(),
            saw_429: false,
            saw_503: false,
        });
    }

    let mut models = vec![primary.to_string()];
    let fallback = config.fallback_model.trim();
    if !fallback.is_empty() && fallback != primary {
        models.push(fallback.to_string());
    }

    let mut last_err = String::new();
    let mut saw_429 = false;
    let mut saw_503 = false;

    for (idx, model) in models.iter().enumerate() {
        let url = build_endpoint_url(model, &config.api_key, config.endpoint_mode);
        let mut thinking = ThinkingPolicy::Minimal;

        loop {
            let body = build_request_body(input.clone(), thinking);
            let outcome = send(url.clone(), body).await.map_err(|message| GeminiAttemptError {
                message,
                saw_429: false,
                saw_503: false,
            })?;

            if (200..300).contains(&outcome.status) {
                let (text, token_usage) =
                    extract_gemini_text_and_usage(&outcome.body).map_err(|message| {
                        GeminiAttemptError {
                            message,
                            saw_429: false,
                            saw_503: false,
                        }
                    })?;
                let parsed = parse_compact_json(&text).map_err(|message| GeminiAttemptError {
                    message,
                    saw_429: false,
                    saw_503: false,
                })?;
                return Ok((parsed, model.clone(), token_usage));
            }

            if outcome.status == 401 || outcome.status == 403 || is_invalid_api_key_400(&outcome) {
                let reason = extract_api_error_reason(&outcome.body);
                return Err(GeminiAttemptError {
                    message: format!("Lỗi quyền/API Key (HTTP {}): {reason}", outcome.status),
                    saw_429: false,
                    saw_503: false,
                });
            }

            if outcome.status == 400 {
                if let Some(next_thinking) = thinking.next_fallback() {
                    thinking = next_thinking;
                    continue;
                }
            }

            if outcome.status == 429 {
                saw_429 = true;
            } else if outcome.status == 503 {
                saw_503 = true;
            }

            let reason = extract_api_error_reason(&outcome.body);
            last_err = format!("Model {model} lỗi HTTP {}: {reason}", outcome.status);

            let can_model_fallback =
                matches!(outcome.status, 429 | 503 | 404) && idx + 1 < models.len();
            if can_model_fallback {
                break;
            }

            return Err(GeminiAttemptError {
                message: last_err,
                saw_429,
                saw_503,
            });
        }
    }

    Err(GeminiAttemptError {
        message: format!("Cả 2 model đều không gọi được ({last_err})."),
        saw_429,
        saw_503,
    })
}

async fn execute_cf<F, Fut>(
    config: &AppConfig,
    input: TranslateInput<'_>,
    mut send: F,
) -> Result<(ParsedTranslation, String, TokenUsage), String>
where
    F: FnMut(String, Value) -> Fut,
    Fut: Future<Output = Result<HttpOutcome, String>>,
{
    let model = match input {
        TranslateInput::Text(_) => non_empty_model(&config.cf_text_model, DEFAULT_CF_TEXT_MODEL),
        TranslateInput::ImagePngBase64(_) => {
            non_empty_model(&config.cf_vision_model, DEFAULT_CF_VISION_MODEL)
        }
    };
    let url = build_cf_endpoint_url(&config.cf_account_id);

    for include_optional in [true, false] {
        let body = build_cf_request_body(&model, input.clone(), include_optional);
        let outcome = send(url.clone(), body).await?;

        if (200..300).contains(&outcome.status) {
            let (text, token_usage) = extract_cf_text_and_usage(&outcome.body)?;
            let parsed = parse_compact_json(&text)?;
            return Ok((parsed, model, token_usage));
        }

        if outcome.status == 401 || outcome.status == 403 {
            let reason = extract_api_error_reason(&outcome.body);
            return Err(format!(
                "Lỗi quyền/API Token Cloudflare (HTTP {}): {reason}",
                outcome.status
            ));
        }

        if outcome.status == 400 && include_optional {
            continue;
        }

        let reason = extract_api_error_reason(&outcome.body);
        return Err(format!(
            "Cloudflare model {model} lỗi HTTP {}: {reason}",
            outcome.status
        ));
    }

    Err(format!("Cloudflare model {model} không phản hồi hợp lệ."))
}

async fn execute_with_failover<FG, FutG, FC, FutC>(
    config: &AppConfig,
    input: TranslateInput<'_>,
    now: Instant,
    cooldown_until: &mut Option<Instant>,
    send_gemini: FG,
    send_cf: FC,
) -> Result<FailoverOutcome, String>
where
    FG: FnMut(String, Value) -> FutG,
    FutG: Future<Output = Result<HttpOutcome, String>>,
    FC: FnMut(String, Value) -> FutC,
    FutC: Future<Output = Result<HttpOutcome, String>>,
{
    let has_gemini = !config.api_key.trim().is_empty();
    let cf_ready = config.has_cloudflare();
    let in_cooldown = cooldown_until.is_some_and(|until| now < until);
    if !in_cooldown {
        *cooldown_until = None;
    }

    if !has_gemini {
        if cf_ready {
            let (parsed, model_used, token_usage) = execute_cf(config, input, send_cf).await?;
            return Ok(FailoverOutcome {
                parsed,
                model_used,
                provider: Provider::Cloudflare,
                token_usage,
            });
        }
        return Err(
            "Thiếu API Key: hãy nhập Gemini API Key hoặc cấu hình Cloudflare Workers AI trong Cài đặt (%APPDATA%\\Velingo\\config.json)."
                .to_string(),
        );
    }

    if in_cooldown && cf_ready {
        let (parsed, model_used, token_usage) = execute_cf(config, input, send_cf).await?;
        return Ok(FailoverOutcome {
            parsed,
            model_used,
            provider: Provider::Cloudflare,
            token_usage,
        });
    }

    match execute_gemini_detailed(config, input.clone(), send_gemini).await {
        Ok((parsed, model_used, token_usage)) => Ok(FailoverOutcome {
            parsed,
            model_used,
            provider: Provider::Gemini,
            token_usage,
        }),
        Err(gem_err) if gem_err.saw_429 || gem_err.saw_503 => {
            if !cf_ready {
                return Err(format!(
                    "{}. Gợi ý: bạn có thể thêm Cloudflare Workers AI dự phòng trong Cài đặt.",
                    gem_err.message
                ));
            }
            match execute_cf(config, input, send_cf).await {
                Ok((parsed, model_used, token_usage)) => {
                    if gem_err.saw_429 {
                        *cooldown_until = Some(now + GEMINI_COOLDOWN);
                    }
                    Ok(FailoverOutcome {
                        parsed,
                        model_used,
                        provider: Provider::Cloudflare,
                        token_usage,
                    })
                }
                Err(cf_err) => Err(format!(
                    "Gemini lỗi ({}) và Cloudflare dự phòng cũng thất bại: {cf_err}",
                    gem_err.message
                )),
            }
        }
        Err(gem_err) => Err(gem_err.message),
    }
}

fn non_empty_model(value: &str, fallback: &str) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        fallback.to_string()
    } else {
        trimmed.to_string()
    }
}

fn is_invalid_api_key_400(outcome: &HttpOutcome) -> bool {
    outcome.status == 400
        && (outcome.body.contains("API_KEY_INVALID") || outcome.body.contains("API key not valid"))
}

fn extract_gemini_text_and_usage(body: &str) -> Result<(String, TokenUsage), String> {
    let val: Value = serde_json::from_str(body)
        .map_err(|e| format!("Phản hồi Gemini không phải JSON hợp lệ: {e}"))?;

    let parts = val
        .pointer("/candidates/0/content/parts")
        .and_then(Value::as_array)
        .ok_or_else(|| "Gemini không trả về nội dung dịch (candidates rỗng).".to_string())?;

    let mut out = String::new();
    for part in parts {
        if part.get("thought").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        if let Some(t) = part.get("text").and_then(Value::as_str) {
            out.push_str(t);
        }
    }

    if out.trim().is_empty() {
        return Err("Gemini trả về văn bản rỗng.".to_string());
    }

    let usage = TokenUsage {
        input_tokens: val
            .pointer("/usageMetadata/promptTokenCount")
            .and_then(Value::as_u64),
        output_tokens: val
            .pointer("/usageMetadata/candidatesTokenCount")
            .and_then(Value::as_u64),
    };
    Ok((out, usage))
}

fn extract_cf_text_and_usage(body: &str) -> Result<(String, TokenUsage), String> {
    let val: Value = serde_json::from_str(body)
        .map_err(|e| format!("Phản hồi Cloudflare không phải JSON hợp lệ: {e}"))?;

    let usage = TokenUsage {
        input_tokens: val.pointer("/usage/prompt_tokens").and_then(Value::as_u64),
        output_tokens: val
            .pointer("/usage/completion_tokens")
            .and_then(Value::as_u64),
    };

    if let Some(content) = val.pointer("/choices/0/message/content") {
        if let Some(s) = content.as_str() {
            if !s.trim().is_empty() {
                return Ok((s.to_string(), usage));
            }
        }
        if let Some(parts) = content.as_array() {
            let mut out = String::new();
            for part in parts {
                if let Some(t) = part.get("text").and_then(Value::as_str) {
                    out.push_str(t);
                }
            }
            if !out.trim().is_empty() {
                return Ok((out, usage));
            }
        }
    }

    if let Some(resp) = val.pointer("/result/response").and_then(Value::as_str) {
        if !resp.trim().is_empty() {
            return Ok((resp.to_string(), usage));
        }
    }

    Err("Cloudflare Workers AI trả về văn bản rỗng.".to_string())
}

fn extract_api_error_reason(body: &str) -> String {
    if let Ok(val) = serde_json::from_str::<Value>(body) {
        if let Some(msg) = val
            .pointer("/error/message")
            .or_else(|| val.pointer("/errors/0/message"))
            .and_then(Value::as_str)
        {
            return short_reason(msg);
        }
    }
    let trimmed = body.trim();
    if trimmed.is_empty() {
        "không có chi tiết".to_string()
    } else {
        short_reason(trimmed)
    }
}

fn strip_think_blocks(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    let mut out = String::with_capacity(raw.len());
    let mut cursor = 0;

    while let Some(rel_start) = lower[cursor..].find("<think>") {
        let start = cursor + rel_start;
        out.push_str(&raw[cursor..start]);
        let search_from = start + "<think>".len();
        if let Some(rel_end) = lower[search_from..].find("</think>") {
            cursor = search_from + rel_end + "</think>".len();
        } else {
            return out;
        }
    }
    out.push_str(&raw[cursor..]);
    out
}

fn short_reason(s: &str) -> String {
    let clean = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let max_chars = 160;
    if clean.chars().count() <= max_chars {
        clean
    } else {
        let mut cut: String = clean.chars().take(max_chars).collect();
        cut.push('…');
        cut
    }
}

fn strip_markdown_fence(raw: &str) -> &str {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix("```") {
        let after_lang = rest.find('\n').map(|i| &rest[i + 1..]).unwrap_or(rest);
        if let Some(end) = after_lang.rfind("```") {
            return after_lang[..end].trim();
        }
        return after_lang.trim();
    }
    s
}

fn extract_json_object(s: &str) -> Option<&str> {
    let start = s.find('{')?;
    let end = s.rfind('}')?;
    (end >= start).then_some(&s[start..=end])
}

fn value_to_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn gemini_ok(inner_text: &str) -> HttpOutcome {
        let body = json!({
            "candidates": [{
                "content": {
                    "parts": [{ "text": inner_text }]
                }
            }]
        })
        .to_string();
        HttpOutcome { status: 200, body }
    }

    fn gemini_err(status: u16, msg: &str) -> HttpOutcome {
        HttpOutcome {
            status,
            body: json!({ "error": { "code": status, "message": msg } }).to_string(),
        }
    }

    #[test]
    fn builds_vertex_and_ai_studio_urls_from_key_prefix_and_mode() {
        let vertex = build_endpoint_url("gemini-3.1-flash-lite", "AQ.abc123", EndpointMode::Auto);
        assert_eq!(
            vertex,
            "https://aiplatform.googleapis.com/v1/publishers/google/models/gemini-3.1-flash-lite:generateContent?key=AQ.abc123"
        );

        let studio = build_endpoint_url("gemini-3.1-flash-lite", "AIzaSyTest", EndpointMode::Auto);
        assert_eq!(
            studio,
            "https://generativelanguage.googleapis.com/v1beta/models/gemini-3.1-flash-lite:generateContent?key=AIzaSyTest"
        );

        let forced_vertex =
            build_endpoint_url("gemini-3.1-flash-lite", "AIzaSyTest", EndpointMode::VertexExpress);
        assert!(forced_vertex.starts_with("https://aiplatform.googleapis.com/v1/publishers/google/models/"));

        let forced_studio =
            build_endpoint_url("gemini-3.1-flash-lite", "AQ.abc123", EndpointMode::AiStudio);
        assert!(forced_studio.starts_with("https://generativelanguage.googleapis.com/v1beta/models/"));
    }

    #[test]
    fn request_payload_uses_user_role_camel_case_and_thinking_levels() {
        let minimal = build_request_body(TranslateInput::Text("Hello"), ThinkingPolicy::Minimal);
        assert_eq!(minimal["contents"][0]["role"], "user");
        assert_eq!(minimal["contents"][0]["parts"][0]["text"], "Hello");
        assert_eq!(minimal["systemInstruction"]["parts"][0]["text"], SYSTEM_PROMPT);
        assert_eq!(minimal["generationConfig"]["responseMimeType"], "application/json");
        assert_eq!(
            minimal["generationConfig"]["thinkingConfig"]["thinkingLevel"],
            "MINIMAL"
        );

        let img_low = build_request_body(TranslateInput::ImagePngBase64("AAAA"), ThinkingPolicy::Low);
        assert_eq!(img_low["contents"][0]["role"], "user");
        assert_eq!(img_low["contents"][0]["parts"][0]["inlineData"]["mimeType"], "image/png");
        assert_eq!(img_low["contents"][0]["parts"][0]["inlineData"]["data"], "AAAA");
        assert_eq!(img_low["generationConfig"]["thinkingConfig"]["thinkingLevel"], "LOW");

        let omitted = build_request_body(TranslateInput::Text("Hi"), ThinkingPolicy::Omit);
        assert!(omitted["generationConfig"].get("thinkingConfig").is_none());
    }

    #[test]
    fn parses_two_tier_three_tier_fenced_and_missing_fields() {
        let two_tier = parse_compact_json(r#"{"l":"en","r":[["Hello world","Xin chào thế giới"]]}"#)
            .expect("2-tier");
        assert_eq!(two_tier.language, "en");
        assert_eq!(
            two_tier.rows,
            vec![TranslationRow {
                source: "Hello world".into(),
                english: None,
                vietnamese: "Xin chào thế giới".into(),
            }]
        );

        let fenced_three_tier = parse_compact_json(
            "```json\n{\"l\":\"ja\",\"r\":[[\"おはよう\",\"Good morning\",\"Chào buổi sáng\"]]}\n```",
        )
        .expect("fenced 3-tier");
        assert_eq!(fenced_three_tier.language, "ja");
        assert_eq!(
            fenced_three_tier.rows,
            vec![TranslationRow {
                source: "おはよう".into(),
                english: Some("Good morning".into()),
                vietnamese: "Chào buổi sáng".into(),
            }]
        );

        let missing_lang = parse_compact_json(r#"{"r":[["Only vi"]]}"#).expect("missing l");
        assert_eq!(missing_lang.language, "other");
        assert_eq!(missing_lang.rows.len(), 1);
        assert_eq!(missing_lang.rows[0].vietnamese, "Only vi");

        let missing_rows = parse_compact_json(r#"{"l":"en"}"#).expect("missing r");
        assert_eq!(missing_rows.language, "en");
        assert!(missing_rows.rows.is_empty());
    }

    #[tokio::test]
    async fn falls_back_to_secondary_model_on_429_503_404() {
        for status in [429u16, 503u16, 404u16] {
            let cfg = AppConfig {
                api_key: "AQ.demo".into(),
                ..AppConfig::default()
            };
            let seen_urls = Arc::new(Mutex::new(Vec::<String>::new()));
            let seen_clone = Arc::clone(&seen_urls);

            let (parsed, model_used) = execute_with_retry(&cfg, TranslateInput::Text("Test"), move |url, _| {
                let seen_clone = Arc::clone(&seen_clone);
                async move {
                    let call_idx = {
                        let mut guard = seen_clone.lock().unwrap();
                        guard.push(url);
                        guard.len()
                    };
                    if call_idx == 1 {
                        Ok(gemini_err(status, "temporary or missing"))
                    } else {
                        Ok(gemini_ok(r#"{"l":"en","r":[["Test","Kiểm tra"]]}"#))
                    }
                }
            })
            .await
            .expect("should succeed on fallback model");

            assert_eq!(model_used, "gemini-3.5-flash-lite");
            assert_eq!(parsed.rows[0].vietnamese, "Kiểm tra");
            let urls = seen_urls.lock().unwrap();
            assert_eq!(urls.len(), 2);
            assert!(urls[0].contains("gemini-3.1-flash-lite"));
            assert!(urls[1].contains("gemini-3.5-flash-lite"));
        }
    }

    #[tokio::test]
    async fn downgrades_thinking_level_on_http_400_minimal_to_low_to_omit() {
        let cfg = AppConfig {
            api_key: "AIzaDemo".into(),
            ..AppConfig::default()
        };
        let seen_levels = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let seen_clone = Arc::clone(&seen_levels);

        let (parsed, model_used) = execute_with_retry(&cfg, TranslateInput::Text("Hi"), move |_, body| {
            let seen_clone = Arc::clone(&seen_clone);
            async move {
                let level = body
                    .pointer("/generationConfig/thinkingConfig/thinkingLevel")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let count = {
                    let mut guard = seen_clone.lock().unwrap();
                    guard.push(level);
                    guard.len()
                };
                if count <= 2 {
                    Ok(gemini_err(400, "thinkingConfig not supported"))
                } else {
                    Ok(gemini_ok(r#"{"l":"en","r":[["Hi","Chào"]]}"#))
                }
            }
        })
        .await
        .expect("should succeed after omitting thinkingConfig");

        assert_eq!(model_used, "gemini-3.1-flash-lite");
        assert_eq!(parsed.rows[0].vietnamese, "Chào");
        assert_eq!(
            *seen_levels.lock().unwrap(),
            vec![Some("MINIMAL".into()), Some("LOW".into()), None]
        );
    }

    #[tokio::test]
    async fn returns_clear_vietnamese_error_on_missing_key_or_auth_failure() {
        let empty_cfg = AppConfig::default();
        let err = execute_with_retry(&empty_cfg, TranslateInput::Text("Hi"), |_, _| async {
            panic!("should not call network without key")
        })
        .await
        .unwrap_err();
        assert!(err.contains("config.json"));

        let auth_cfg = AppConfig {
            api_key: "AIzaBad".into(),
            ..AppConfig::default()
        };
        let auth_err = execute_with_retry(&auth_cfg, TranslateInput::Text("Hi"), |_, _| async {
            Ok(gemini_err(403, "Permission denied"))
        })
        .await
        .unwrap_err();
        assert!(auth_err.contains("403"));
        assert!(auth_err.contains("Permission denied"));
    }

    fn cf_ok(inner_text: &str) -> HttpOutcome {
        let body = json!({
            "choices": [{
                "message": { "content": inner_text }
            }]
        })
        .to_string();
        HttpOutcome { status: 200, body }
    }

    #[test]
    fn builds_cloudflare_url_and_openai_compat_payloads_for_text_and_vision() {
        let url = build_cf_endpoint_url("  acct-001  ");
        assert_eq!(
            url,
            "https://api.cloudflare.com/client/v4/accounts/acct-001/ai/v1/chat/completions"
        );

        let text_body = build_cf_request_body(
            DEFAULT_CF_TEXT_MODEL,
            TranslateInput::Text("Hello"),
            true,
        );
        assert_eq!(text_body["model"], DEFAULT_CF_TEXT_MODEL);
        assert_eq!(text_body["max_tokens"], 768);
        assert_eq!(text_body["temperature"], 0.1);
        assert_eq!(text_body["response_format"]["type"], "json_object");
        assert_eq!(text_body["reasoning_effort"], "none");
        assert_eq!(text_body["messages"][0]["role"], "system");
        assert_eq!(text_body["messages"][0]["content"], SYSTEM_PROMPT);
        assert_eq!(text_body["messages"][1]["role"], "user");
        assert_eq!(text_body["messages"][1]["content"], "Hello");

        let bare_body = build_cf_request_body(
            DEFAULT_CF_TEXT_MODEL,
            TranslateInput::Text("Hello"),
            false,
        );
        assert!(bare_body.get("response_format").is_none());
        assert!(bare_body.get("reasoning_effort").is_none());
        assert_eq!(bare_body["max_tokens"], 768);

        let vision_body = build_cf_request_body(
            "@cf/google/gemma-4-26b-a4b-it",
            TranslateInput::ImagePngBase64("iVBORw0KGgo="),
            true,
        );
        let content = vision_body["messages"][1]["content"]
            .as_array()
            .expect("vision content should be array");
        assert_eq!(content.len(), 2);
        assert_eq!(content[0]["type"], "image_url");
        assert_eq!(
            content[0]["image_url"]["url"],
            "data:image/png;base64,iVBORw0KGgo="
        );
        assert_eq!(content[1]["type"], "text");
    }

    #[test]
    fn strips_think_blocks_and_markdown_fences_before_parsing_json() {
        let with_think_en = "<think>Let me analyze {\"draft\": true} carefully.</think>\n```json\n{\"l\":\"en\",\"r\":[[\"Fast\",\"Nhanh\"]]}\n```";
        let en = parse_compact_json(with_think_en).expect("should parse 2-tier after think");
        assert_eq!(en.language, "en");
        assert_eq!(en.rows[0].source, "Fast");
        assert_eq!(en.rows[0].english, None);
        assert_eq!(en.rows[0].vietnamese, "Nhanh");

        let with_think_ja = "<THINK>reasoning here</THINK>{\"l\":\"ja\",\"r\":[[\"猫\",\"Cat\",\"Con mèo\"]]}";
        let ja = parse_compact_json(with_think_ja).expect("should parse 3-tier after think");
        assert_eq!(ja.language, "ja");
        assert_eq!(ja.rows[0].english.as_deref(), Some("Cat"));
        assert_eq!(ja.rows[0].vietnamese, "Con mèo");
    }

    #[tokio::test]
    async fn fails_over_from_gemini_429_to_cloudflare_and_honors_cooldown() {
        let cfg = AppConfig {
            api_key: "AIzaDemo".into(),
            cf_enabled: true,
            cf_account_id: "acct-demo".into(),
            cf_api_token: "cf-secret".into(),
            ..AppConfig::default()
        };

        let mut cooldown: Option<Instant> = None;
        let t0 = Instant::now();
        let gemini_calls = Arc::new(Mutex::new(0usize));
        let cf_models = Arc::new(Mutex::new(Vec::<String>::new()));

        let g1 = Arc::clone(&gemini_calls);
        let c1 = Arc::clone(&cf_models);
        let first = execute_with_failover(
            &cfg,
            TranslateInput::Text("Hello"),
            t0,
            &mut cooldown,
            move |_, _| {
                let g1 = Arc::clone(&g1);
                async move {
                    *g1.lock().unwrap() += 1;
                    Ok(gemini_err(429, "Quota exceeded"))
                }
            },
            move |_, body| {
                let c1 = Arc::clone(&c1);
                async move {
                    c1.lock()
                        .unwrap()
                        .push(body["model"].as_str().unwrap_or_default().to_string());
                    Ok(cf_ok(r#"{"l":"en","r":[["Hello","Xin chào"]]}"#))
                }
            },
        )
        .await
        .expect("should fail over to Cloudflare text model");

        assert_eq!(first.provider, Provider::Cloudflare);
        assert_eq!(first.model_used, "@cf/google/gemma-4-26b-a4b-it");
        assert_eq!(first.parsed.rows[0].vietnamese, "Xin chào");
        assert_eq!(*gemini_calls.lock().unwrap(), 2);
        assert!(cooldown.is_some(), "cooldown must be set after Gemini 429");

        // Next call within 15 minutes skips Gemini and goes straight to Cloudflare vision model.
        let g2 = Arc::clone(&gemini_calls);
        let c2 = Arc::clone(&cf_models);
        let second = execute_with_failover(
            &cfg,
            TranslateInput::ImagePngBase64("AAAA"),
            t0 + Duration::from_secs(60),
            &mut cooldown,
            move |_, _| {
                let g2 = Arc::clone(&g2);
                async move {
                    *g2.lock().unwrap() += 1;
                    panic!("Gemini must be skipped during cooldown");
                }
            },
            move |_, body| {
                let c2 = Arc::clone(&c2);
                async move {
                    c2.lock()
                        .unwrap()
                        .push(body["model"].as_str().unwrap_or_default().to_string());
                    Ok(cf_ok(r#"{"l":"en","r":[["Img","Ảnh"]]}"#))
                }
            },
        )
        .await
        .expect("should go straight to Cloudflare vision model during cooldown");

        assert_eq!(second.provider, Provider::Cloudflare);
        assert_eq!(second.model_used, "@cf/google/gemma-4-26b-a4b-it");
        assert_eq!(*gemini_calls.lock().unwrap(), 2);

        // After 15 minutes cooldown expires and Gemini is tried again.
        let g3 = Arc::clone(&gemini_calls);
        let third = execute_with_failover(
            &cfg,
            TranslateInput::Text("Back"),
            t0 + GEMINI_COOLDOWN + Duration::from_secs(1),
            &mut cooldown,
            move |_, _| {
                let g3 = Arc::clone(&g3);
                async move {
                    *g3.lock().unwrap() += 1;
                    Ok(gemini_ok(r#"{"l":"en","r":[["Back","Trở lại"]]}"#))
                }
            },
            |_, _| async { panic!("Cloudflare should not be called when Gemini recovers") },
        )
        .await
        .expect("should return to Gemini after cooldown expires");

        assert_eq!(third.provider, Provider::Gemini);
        assert_eq!(*gemini_calls.lock().unwrap(), 3);
        assert!(cooldown.is_none());
    }

    #[tokio::test]
    async fn retries_cloudflare_without_optional_params_on_http_400() {
        let cfg = AppConfig {
            api_key: String::new(),
            cf_enabled: true,
            cf_account_id: "acct-only".into(),
            cf_api_token: "cf-tok".into(),
            ..AppConfig::default()
        };
        let mut cooldown = None;
        let seen_has_optional = Arc::new(Mutex::new(Vec::<bool>::new()));
        let seen_clone = Arc::clone(&seen_has_optional);

        let res = execute_with_failover(
            &cfg,
            TranslateInput::Text("Hi"),
            Instant::now(),
            &mut cooldown,
            |_, _| async { panic!("Gemini should not be called without key") },
            move |_, body| {
                let seen_clone = Arc::clone(&seen_clone);
                async move {
                    let has_opt = body.get("reasoning_effort").is_some()
                        || body.get("response_format").is_some();
                    let count = {
                        let mut g = seen_clone.lock().unwrap();
                        g.push(has_opt);
                        g.len()
                    };
                    if count == 1 {
                        Ok(HttpOutcome {
                            status: 400,
                            body: r#"{"errors":[{"message":"unsupported param"}]}"#.into(),
                        })
                    } else {
                        Ok(cf_ok(r#"{"l":"en","r":[["Hi","Chào"]]}"#))
                    }
                }
            },
        )
        .await
        .expect("should succeed on retry without optional params");

        assert_eq!(res.provider, Provider::Cloudflare);
        assert_eq!(*seen_has_optional.lock().unwrap(), vec![true, false]);
    }

    #[tokio::test]
    async fn suggests_cloudflare_backup_when_gemini_429_without_cf_configured() {
        let cfg = AppConfig {
            api_key: "AIzaDemo".into(),
            ..AppConfig::default()
        };
        let mut cooldown = None;
        let err = execute_with_failover(
            &cfg,
            TranslateInput::Text("Hi"),
            Instant::now(),
            &mut cooldown,
            |_, _| async { Ok(gemini_err(429, "Quota exceeded")) },
            |_, _| async { panic!("CF should not be called when unconfigured") },
        )
        .await
        .unwrap_err();
        assert!(err.contains("Cloudflare"));
        assert!(err.contains("Cài đặt"));
    }

    #[test]
    fn extracts_optional_usage_tokens_without_breaking_on_missing_or_null() {
        let gem_with_usage = json!({
            "candidates": [{ "content": { "parts": [{ "text": r#"{"l":"en","r":[["Hi","Chào"]]}"# }] } }],
            "usageMetadata": { "promptTokenCount": 120, "candidatesTokenCount": 35 }
        })
        .to_string();
        let (text, usage) = extract_gemini_text_and_usage(&gem_with_usage).expect("gemini with usage");
        assert!(text.contains("Chào"));
        assert_eq!(
            usage,
            TokenUsage {
                input_tokens: Some(120),
                output_tokens: Some(35),
            }
        );

        let gem_null_usage = json!({
            "candidates": [{ "content": { "parts": [{ "text": r#"{"l":"en","r":[["Hi","Chào"]]}"# }] } }],
            "usageMetadata": null
        })
        .to_string();
        let (text2, usage2) =
            extract_gemini_text_and_usage(&gem_null_usage).expect("gemini null usage");
        assert!(text2.contains("Chào"));
        assert_eq!(usage2, TokenUsage::default());

        let gem_bad_shape = json!({
            "candidates": [{ "content": { "parts": [{ "text": r#"{"l":"en","r":[["Hi","Chào"]]}"# }] } }],
            "usageMetadata": { "promptTokenCount": "not-a-number" }
        })
        .to_string();
        let (text3, usage3) =
            extract_gemini_text_and_usage(&gem_bad_shape).expect("gemini bad usage");
        assert!(text3.contains("Chào"));
        assert_eq!(usage3, TokenUsage::default());

        let cf_with_usage = json!({
            "choices": [{ "message": { "content": r#"{"l":"en","r":[["Hi","Chào"]]}"# } }],
            "usage": { "prompt_tokens": 250, "completion_tokens": 60 }
        })
        .to_string();
        let (cf_text, cf_usage) = extract_cf_text_and_usage(&cf_with_usage).expect("cf with usage");
        assert!(cf_text.contains("Chào"));
        assert_eq!(
            cf_usage,
            TokenUsage {
                input_tokens: Some(250),
                output_tokens: Some(60),
            }
        );

        let cf_missing_usage = json!({
            "choices": [{ "message": { "content": r#"{"l":"en","r":[["Hi","Chào"]]}"# } }],
            "usage": null
        })
        .to_string();
        let (cf_text2, cf_usage2) =
            extract_cf_text_and_usage(&cf_missing_usage).expect("cf null usage");
        assert!(cf_text2.contains("Chào"));
        assert_eq!(cf_usage2, TokenUsage::default());
    }
}
