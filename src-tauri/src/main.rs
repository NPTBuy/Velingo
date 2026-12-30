#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cache;
mod capture;
mod config;
mod ocr;
mod translator;
mod usage;

use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Mutex,
};
use std::time::{Duration, Instant};

use cache::TranslationCache;
use capture::CapturedScreen;
use config::{AppConfig, CaptureMode};
use serde::{Deserialize, Serialize};
use tauri::{
    ipc::Response,
    menu::{Menu, MenuItem},
    tray::TrayIconBuilder,
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, RunEvent, State, WebviewUrl,
    WebviewWindow, WebviewWindowBuilder, WindowEvent,
};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Modifiers, Shortcut, ShortcutState};
use translator::{Provider, TranslationResult};
use usage::{UsageStore, UsageSummary};

const POPUP_LOGICAL_W: f64 = 460.0;
const POPUP_LOGICAL_H: f64 = 380.0;
const POPUP_MARGIN_LOGICAL: f64 = 10.0;
const FOCUS_DISMISS_GRACE_MS: u64 = 250;
const SINGLE_INSTANCE_MUTEX: &str = "Local\\Velingo_SingleInstance_Mutex";
const ERROR_ALREADY_EXISTS: u32 = 183;
const MB_OK_ICONINFORMATION: u32 = 0x0000_0040;

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(
        lp_mutex_attributes: *const std::ffi::c_void,
        b_initial_owner: i32,
        lp_name: *const u16,
    ) -> *mut std::ffi::c_void;
    fn GetLastError() -> u32;
    fn CloseHandle(h_object: *mut std::ffi::c_void) -> i32;
}

#[link(name = "user32")]
extern "system" {
    fn MessageBoxW(
        h_wnd: *mut std::ffi::c_void,
        lp_text: *const u16,
        lp_caption: *const u16,
        u_type: u32,
    ) -> i32;
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

struct SingleInstanceGuard {
    handle: *mut std::ffi::c_void,
}

impl SingleInstanceGuard {
    fn try_acquire(name: &str) -> Option<Self> {
        let wide = to_wide_null(name);
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, wide.as_ptr()) };
        if handle.is_null() {
            return None;
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe {
                CloseHandle(handle);
            }
            return None;
        }
        Some(Self { handle })
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
            self.handle = std::ptr::null_mut();
        }
    }
}

fn show_already_running_dialog() {
    let title = to_wide_null("Velingo");
    let text = to_wide_null("Velingo đang chạy ở khay hệ thống.");
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            MB_OK_ICONINFORMATION,
        );
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CaptureAction {
    #[default]
    #[serde(alias = "ocr_first")]
    Default,
    Google,
    AiText,
    Vision,
    OcrCopy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum EditRetranslateTarget {
    Google,
    AiText,
}

#[derive(Clone, Default, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
enum TranslationState {
    #[default]
    Idle,
    Loading {
        action: CaptureAction,
    },
    Ready {
        result: TranslationResult,
    },
    Copied {
        text: String,
    },
    Error {
        message: String,
    },
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PopupPayload {
    state: TranslationState,
    can_retranslate_ai: bool,
    can_retranslate_vision: bool,
    editable_text: Option<String>,
    pinned: bool,
}

struct SessionImage {
    png_base64: String,
    img_hash: u64,
    ocr_text: Option<String>,
}

#[derive(Clone, Debug)]
struct ActiveShortcuts {
    translate: Shortcut,
    vision: Shortcut,
    ocr_copy: Shortcut,
}

struct TrayShortcutItems {
    translate: MenuItem<tauri::Wry>,
    vision: MenuItem<tauri::Wry>,
    ocr_copy: MenuItem<tauri::Wry>,
}

struct AppState {
    captured: Mutex<Option<CapturedScreen>>,
    session_image: Mutex<Option<SessionImage>>,
    cache: Mutex<TranslationCache>,
    usage: Mutex<UsageStore>,
    gemini_cooldown_until: Mutex<Option<Instant>>,
    active_shortcuts: Mutex<Option<ActiveShortcuts>>,
    tray_items: Mutex<Option<TrayShortcutItems>>,
    last_state: Mutex<TranslationState>,
    active_task: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    translation_seq: AtomicU64,
    capturing: AtomicBool,
    pending_action: Mutex<CaptureAction>,
    popup_pinned: AtomicBool,
    popup_shown_at: Mutex<Option<Instant>>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            captured: Mutex::new(None),
            session_image: Mutex::new(None),
            cache: Mutex::new(TranslationCache::default()),
            usage: Mutex::new(UsageStore::default()),
            gemini_cooldown_until: Mutex::new(None),
            active_shortcuts: Mutex::new(None),
            tray_items: Mutex::new(None),
            last_state: Mutex::new(TranslationState::Idle),
            active_task: Mutex::new(None),
            translation_seq: AtomicU64::new(0),
            capturing: AtomicBool::new(false),
            pending_action: Mutex::new(CaptureAction::Default),
            popup_pinned: AtomicBool::new(false),
            popup_shown_at: Mutex::new(None),
        }
    }
}

fn parse_shortcut_str(raw: &str) -> Result<Shortcut, String> {
    let normalized = config::normalize_and_validate_hotkey(raw)?;
    let mut mods = Modifiers::empty();
    let mut key_code: Option<Code> = None;

    for token in normalized.split('+') {
        match token {
            "Ctrl" => mods |= Modifiers::CONTROL,
            "Alt" => mods |= Modifiers::ALT,
            "Shift" => mods |= Modifiers::SHIFT,
            "Super" => mods |= Modifiers::SUPER,
            other => {
                key_code = Some(match other {
                    "A" => Code::KeyA,
                    "B" => Code::KeyB,
                    "C" => Code::KeyC,
                    "D" => Code::KeyD,
                    "E" => Code::KeyE,
                    "F" => Code::KeyF,
                    "G" => Code::KeyG,
                    "H" => Code::KeyH,
                    "I" => Code::KeyI,
                    "J" => Code::KeyJ,
                    "K" => Code::KeyK,
                    "L" => Code::KeyL,
                    "M" => Code::KeyM,
                    "N" => Code::KeyN,
                    "O" => Code::KeyO,
                    "P" => Code::KeyP,
                    "Q" => Code::KeyQ,
                    "R" => Code::KeyR,
                    "S" => Code::KeyS,
                    "T" => Code::KeyT,
                    "U" => Code::KeyU,
                    "V" => Code::KeyV,
                    "W" => Code::KeyW,
                    "X" => Code::KeyX,
                    "Y" => Code::KeyY,
                    "Z" => Code::KeyZ,
                    "0" => Code::Digit0,
                    "1" => Code::Digit1,
                    "2" => Code::Digit2,
                    "3" => Code::Digit3,
                    "4" => Code::Digit4,
                    "5" => Code::Digit5,
                    "6" => Code::Digit6,
                    "7" => Code::Digit7,
                    "8" => Code::Digit8,
                    "9" => Code::Digit9,
                    "F1" => Code::F1,
                    "F2" => Code::F2,
                    "F3" => Code::F3,
                    "F4" => Code::F4,
                    "F5" => Code::F5,
                    "F6" => Code::F6,
                    "F7" => Code::F7,
                    "F8" => Code::F8,
                    "F9" => Code::F9,
                    "F10" => Code::F10,
                    "F11" => Code::F11,
                    "F12" => Code::F12,
                    _ => {
                        return Err(format!("Phím \"{other}\" không được hỗ trợ."));
                    }
                });
            }
        }
    }

    let code = key_code.ok_or_else(|| format!("Phím tắt \"{raw}\" thiếu phím chính."))?;
    Ok(Shortcut::new(Some(mods), code))
}

fn update_tray_shortcut_labels(state: &AppState, cfg: &AppConfig) {
    if let Ok(guard) = state.tray_items.lock() {
        if let Some(items) = guard.as_ref() {
            let _ = items
                .translate
                .set_text(format!("Chụp dịch ngay ({})", cfg.hotkey_translate));
            let _ = items
                .vision
                .set_text(format!("Chụp bằng AI Vision ({})", cfg.hotkey_vision));
            let _ = items.ocr_copy.set_text(format!(
                "Chụp lấy chữ - Clipboard ({})",
                cfg.hotkey_ocr_copy
            ));
        }
    }
}

fn reregister_shortcuts(app: &AppHandle, shortcuts: &ActiveShortcuts) {
    let gs = app.global_shortcut();
    let _ = gs.register(shortcuts.translate);
    let _ = gs.register(shortcuts.vision);
    let _ = gs.register(shortcuts.ocr_copy);
}

fn apply_hotkeys(app: &AppHandle, state: &AppState, cfg: &AppConfig) -> Result<(), String> {
    let (t_str, v_str, c_str) =
        config::validate_hotkey_set(&cfg.hotkey_translate, &cfg.hotkey_vision, &cfg.hotkey_ocr_copy)?;
    let next = ActiveShortcuts {
        translate: parse_shortcut_str(&t_str)?,
        vision: parse_shortcut_str(&v_str)?,
        ocr_copy: parse_shortcut_str(&c_str)?,
    };

    let prev = state.active_shortcuts.lock().ok().and_then(|g| g.clone());
    let gs = app.global_shortcut();
    let _ = gs.unregister_all();

    let items = [
        ("Chụp dịch", t_str.as_str(), next.translate),
        ("AI Vision", v_str.as_str(), next.vision),
        ("Chép OCR", c_str.as_str(), next.ocr_copy),
    ];

    for (label, raw, sc) in items {
        if let Err(e) = gs.register(sc) {
            let _ = gs.unregister_all();
            if let Some(old) = prev.as_ref() {
                reregister_shortcuts(app, old);
            }
            return Err(format!(
                "Không thể đăng ký phím tắt {label} ({raw}) — có thể đang bị ứng dụng Windows khác chiếm ({e}). Đã khôi phục phím tắt trước đó."
            ));
        }
    }

    if let Ok(mut guard) = state.active_shortcuts.lock() {
        *guard = Some(next);
    }
    update_tray_shortcut_labels(state, cfg);
    Ok(())
}

fn cooldown_remaining_secs(state: &AppState) -> u64 {
    let now = Instant::now();
    state
        .gemini_cooldown_until
        .lock()
        .ok()
        .and_then(|g| *g)
        .and_then(|until| until.checked_duration_since(now))
        .map(|d| d.as_secs().max(1))
        .unwrap_or(0)
}

fn record_translation_usage(app: &AppHandle, cfg: &AppConfig, result: &TranslationResult) {
    let state = app.state::<AppState>();
    let snapshot = if let Ok(mut guard) = state.usage.lock() {
        match result.provider {
            Provider::Gemini => {
                let primary = cfg.primary_model.trim();
                let fallback = cfg.fallback_model.trim();
                let is_fallback = !fallback.is_empty()
                    && fallback != primary
                    && result.model_used.trim() == fallback;
                guard.record_gemini(
                    is_fallback,
                    result.token_usage.input_tokens,
                    result.token_usage.output_tokens,
                );
            }
            Provider::Cloudflare => {
                guard.record_cloudflare(
                    result.used_vision,
                    result.token_usage.input_tokens,
                    result.token_usage.output_tokens,
                );
            }
            Provider::GoogleTranslate => {
                guard.record_google_translate();
            }
        }
        Some(guard.clone())
    } else {
        None
    };

    if let Some(store) = snapshot {
        if let Err(e) = usage::save(&store) {
            eprintln!("Velingo usage save warning: {e}");
        }
    }
}

fn record_ocr_offline_usage(app: &AppHandle) {
    let state = app.state::<AppState>();
    let snapshot = if let Ok(mut guard) = state.usage.lock() {
        guard.record_ocr_offline();
        Some(guard.clone())
    } else {
        None
    };

    if let Some(store) = snapshot {
        if let Err(e) = usage::save(&store) {
            eprintln!("Velingo usage save warning: {e}");
        }
    }
}

fn resolve_capture_action(action: CaptureAction, mode: CaptureMode) -> CaptureAction {
    if action != CaptureAction::Default {
        return action;
    }
    match mode {
        CaptureMode::OcrGoogle => CaptureAction::Google,
        CaptureMode::OcrFirst => CaptureAction::AiText,
        CaptureMode::VisionDirect => CaptureAction::Vision,
    }
}

fn build_popup_payload(state: &AppState) -> PopupPayload {
    let translation_state = state
        .last_state
        .lock()
        .map(|g| g.clone())
        .unwrap_or_default();
    let (can_retranslate_ai, can_retranslate_vision, session_ocr_text) = state
        .session_image
        .lock()
        .map(|g| match g.as_ref() {
            Some(s) => {
                let trimmed = s
                    .ocr_text
                    .as_deref()
                    .map(str::trim)
                    .filter(|t| !t.is_empty())
                    .map(str::to_string);
                (
                    s.ocr_text.as_deref().is_some_and(ocr::is_usable_ocr_text),
                    true,
                    trimmed,
                )
            }
            None => (false, false, None),
        })
        .unwrap_or((false, false, None));
    let editable_text = match &translation_state {
        TranslationState::Idle | TranslationState::Loading { .. } => None,
        _ => session_ocr_text.or_else(|| match &translation_state {
            TranslationState::Ready { result } => result
                .ocr_text
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
                .or_else(|| {
                    let joined = result
                        .rows
                        .iter()
                        .map(|r| r.source.trim())
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                    (!joined.is_empty()).then_some(joined)
                }),
            TranslationState::Copied { text } => {
                let trimmed = text.trim();
                (!trimmed.is_empty()).then_some(trimmed.to_string())
            }
            _ => None,
        }),
    };
    let pinned = state.popup_pinned.load(Ordering::SeqCst);

    PopupPayload {
        state: translation_state,
        can_retranslate_ai,
        can_retranslate_vision,
        editable_text,
        pinned,
    }
}

fn emit_popup_payload(app: &AppHandle) {
    let payload = build_popup_payload(&app.state::<AppState>());
    if let Some(win) = app.get_webview_window("preview") {
        let _ = win.emit("popup-state", &payload);
    }
}

fn abort_active_task(state: &AppState) -> u64 {
    let next_seq = state.translation_seq.fetch_add(1, Ordering::SeqCst) + 1;
    if let Ok(mut guard) = state.active_task.lock() {
        if let Some(handle) = guard.take() {
            handle.abort();
        }
    }
    next_seq
}

fn store_active_task(state: &AppState, handle: tauri::async_runtime::JoinHandle<()>) {
    if let Ok(mut guard) = state.active_task.lock() {
        if let Some(prev) = guard.replace(handle) {
            prev.abort();
        }
    }
}

fn clear_captured_screen(state: &AppState) {
    if let Ok(mut guard) = state.captured.lock() {
        *guard = None;
    }
    state.capturing.store(false, Ordering::SeqCst);
}

fn store_session_ocr_text(app: &AppHandle, seq: u64, text: String) {
    let state = app.state::<AppState>();
    if state.translation_seq.load(Ordering::SeqCst) != seq {
        return;
    }
    if let Ok(mut guard) = state.session_image.lock() {
        if let Some(session) = guard.as_mut() {
            session.ocr_text = Some(text);
        }
    };
}

fn clear_session_image(state: &AppState) {
    if let Ok(mut guard) = state.session_image.lock() {
        *guard = None;
    }
}

fn mark_popup_shown(state: &AppState) {
    if let Ok(mut guard) = state.popup_shown_at.lock() {
        *guard = Some(Instant::now());
    }
}

fn cleanup_resources(app: &AppHandle) {
    let _ = app.global_shortcut().unregister_all();
    let state = app.state::<AppState>();
    abort_active_task(&state);
    clear_captured_screen(&state);
    clear_session_image(&state);
    if let Ok(mut guard) = state.cache.lock() {
        *guard = TranslationCache::default();
    };
}

fn apply_physical_bounds(win: &WebviewWindow, pos: PhysicalPosition<i32>, size: PhysicalSize<u32>) {
    // Setting position and size twice handles Windows WM_DPICHANGED rescaling across mixed-DPI monitors.
    let _ = win.set_position(pos);
    let _ = win.set_size(size);
    let _ = win.set_position(pos);
    let _ = win.set_size(size);
}

pub fn compute_popup_position(
    mon_x: i32,
    mon_y: i32,
    mon_w: i32,
    mon_h: i32,
    sel_x: i32,
    sel_y: i32,
    sel_w: i32,
    sel_h: i32,
    popup_w: i32,
    popup_h: i32,
    margin: i32,
) -> (i32, i32) {
    let mon_right = mon_x + mon_w;
    let mon_bottom = mon_y + mon_h;

    let below_y = sel_y + sel_h + margin;
    let above_y = sel_y - popup_h - margin;
    let right_x = sel_x + sel_w + margin;
    let left_x = sel_x - popup_w - margin;

    let (raw_x, raw_y) = if below_y + popup_h <= mon_bottom - margin {
        (sel_x, below_y)
    } else if above_y >= mon_y + margin {
        (sel_x, above_y)
    } else if right_x + popup_w <= mon_right - margin {
        (right_x, sel_y)
    } else if left_x >= mon_x + margin {
        (left_x, sel_y)
    } else {
        (sel_x, sel_y)
    };

    let min_x = mon_x + margin;
    let max_x = (mon_right - popup_w - margin).max(min_x);
    let min_y = mon_y + margin;
    let max_y = (mon_bottom - popup_h - margin).max(min_y);

    (raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y))
}

#[tauri::command]
fn get_captured_screen(state: State<'_, AppState>) -> Result<Response, String> {
    let guard = state
        .captured
        .lock()
        .map_err(|_| "State lock poisoned".to_string())?;
    let screen = guard
        .as_ref()
        .ok_or_else(|| "No captured screen in RAM".to_string())?;
    Ok(Response::new(screen.overlay_png.clone()))
}

#[tauri::command]
fn get_capture_action(state: State<'_, AppState>) -> CaptureAction {
    state
        .pending_action
        .lock()
        .map(|g| *g)
        .unwrap_or_default()
}

#[tauri::command]
fn show_overlay(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let bounds = state.captured.lock().ok().and_then(|g| {
        g.as_ref().map(|s| {
            (
                PhysicalPosition::new(s.monitor_x, s.monitor_y),
                PhysicalSize::new(s.width, s.height),
            )
        })
    });

    if let Some(overlay) = app.get_webview_window("overlay") {
        overlay.show().map_err(|e| e.to_string())?;
        if let Some((pos, size)) = bounds {
            apply_physical_bounds(&overlay, pos, size);
        }
        let _ = overlay.set_always_on_top(true);
        let _ = overlay.set_focus();
    }
    Ok(())
}

#[tauri::command]
fn cancel_capture(app: AppHandle, state: State<'_, AppState>) {
    if let Some(overlay) = app.get_webview_window("overlay") {
        let _ = overlay.hide();
    }
    clear_captured_screen(&state);
}

#[tauri::command]
async fn crop_region(
    app: AppHandle,
    state: State<'_, AppState>,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    view_width: f64,
    view_height: f64,
    action: Option<CaptureAction>,
) -> Result<(), String> {
    if let Some(overlay) = app.get_webview_window("overlay") {
        let _ = overlay.hide();
    }

    let pending_action = state
        .pending_action
        .lock()
        .map(|mut g| std::mem::take(&mut *g))
        .unwrap_or_default();
    let action = action.unwrap_or(pending_action);

    let screen = {
        let mut guard = state
            .captured
            .lock()
            .map_err(|_| "State lock poisoned".to_string())?;
        guard.take()
    };
    state.capturing.store(false, Ordering::SeqCst);

    let Some(screen) = screen else {
        return Ok(());
    };

    let mon_x = screen.monitor_x;
    let mon_y = screen.monitor_y;
    let mon_w = screen.width as i32;
    let mon_h = screen.height as i32;
    let mon_scale = screen.scale_factor;

    let Some(outcome) =
        capture::crop_and_preprocess(&screen.image, x, y, width, height, view_width, view_height)?
    else {
        return Ok(());
    };
    drop(screen);

    let seq = abort_active_task(&state);

    let popup_w = (POPUP_LOGICAL_W * mon_scale).round() as i32;
    let popup_h = (POPUP_LOGICAL_H * mon_scale).round() as i32;
    let margin = (POPUP_MARGIN_LOGICAL * mon_scale).round() as i32;

    let (px, py) = compute_popup_position(
        mon_x,
        mon_y,
        mon_w,
        mon_h,
        mon_x + outcome.crop_x as i32,
        mon_y + outcome.crop_y as i32,
        outcome.crop_width as i32,
        outcome.crop_height as i32,
        popup_w,
        popup_h,
        margin,
    );

    let effective_action = if action == CaptureAction::Default {
        let mode = config::load_or_create_default().unwrap_or_default().mode;
        resolve_capture_action(action, mode)
    } else {
        action
    };

    if effective_action == CaptureAction::OcrCopy {
        clear_session_image(&state);
    } else {
        let img_hash = cache::hash_image_bytes(&outcome.png_bytes);
        if let Ok(mut guard) = state.session_image.lock() {
            *guard = Some(SessionImage {
                png_base64: outcome.png_base64.clone(),
                img_hash,
                ocr_text: None,
            });
        }
    }

    if let Ok(mut guard) = state.last_state.lock() {
        *guard = TranslationState::Loading {
            action: effective_action,
        };
    }

    let window = get_or_create_preview(&app)?;
    let popup_pos = PhysicalPosition::new(px, py);
    let popup_size = PhysicalSize::new(popup_w as u32, popup_h as u32);
    apply_physical_bounds(&window, popup_pos, popup_size);

    emit_popup_payload(&app);
    mark_popup_shown(&state);
    let _ = window.unminimize();
    window.show().map_err(|e| e.to_string())?;
    apply_physical_bounds(&window, popup_pos, popup_size);
    let _ = window.set_always_on_top(true);
    let _ = window.set_focus();

    let app_handle = app.clone();
    let img_hash = cache::hash_image_bytes(&outcome.png_bytes);
    let png_base64 = outcome.png_base64;
    let ocr_image = outcome.ocr_image;

    let handle = tauri::async_runtime::spawn(async move {
        let next_state = match effective_action {
            CaptureAction::OcrCopy => run_offline_ocr_copy(&app_handle, ocr_image).await,
            CaptureAction::Google => run_google_pipeline(&app_handle, seq, ocr_image).await,
            CaptureAction::AiText | CaptureAction::Default => {
                run_ai_text_pipeline(&app_handle, seq, ocr_image, png_base64, img_hash).await
            }
            CaptureAction::Vision => {
                drop(ocr_image);
                run_vision_pipeline(&app_handle, png_base64, img_hash).await
            }
        };
        finish_translation(&app_handle, seq, next_state);
    });
    store_active_task(&state, handle);

    Ok(())
}

async fn run_offline_ocr_copy(app: &AppHandle, ocr_image: image::RgbaImage) -> TranslationState {
    match tokio::task::spawn_blocking(move || ocr::recognize_image(&ocr_image)).await {
        Ok(Ok(out)) => {
            let text = out.text.trim().to_string();
            if text.is_empty() {
                return TranslationState::Error {
                    message: "Windows OCR không nhận diện được chữ trong vùng chọn.".to_string(),
                };
            }
            match ocr::copy_text_to_clipboard(&text) {
                Ok(()) => {
                    record_ocr_offline_usage(app);
                    TranslationState::Copied { text }
                }
                Err(message) => TranslationState::Error { message },
            }
        }
        Ok(Err(message)) => TranslationState::Error { message },
        Err(e) => TranslationState::Error {
            message: format!("Lỗi tiến trình OCR: {e}"),
        },
    }
}

async fn run_google_pipeline(
    app: &AppHandle,
    seq: u64,
    ocr_image: image::RgbaImage,
) -> TranslationState {
    let ocr_text = match tokio::task::spawn_blocking(move || ocr::recognize_image(&ocr_image))
        .await
    {
        Ok(Ok(o)) => Some(o.text),
        Ok(Err(e)) => {
            eprintln!("Velingo OCR (0-token Google mode) error: {e}");
            None
        }
        Err(e) => {
            eprintln!("Velingo OCR task error: {e}");
            None
        }
    };

    let usable = ocr_text
        .as_deref()
        .map(str::trim)
        .filter(|t| ocr::is_usable_ocr_text(t));

    // Strict 0-token guarantee: never silently call AI Vision when OCR fails in Google mode.
    let Some(text) = usable else {
        return TranslationState::Error {
            message: "Windows OCR không nhận diện được chữ ở chế độ 0 token. Hãy bấm 'Dịch lại bằng Ảnh' bên dưới để dùng AI Vision.".to_string(),
        };
    };

    let text = text.to_string();
    store_session_ocr_text(app, seq, text.clone());
    translate_google_cached(app, &text).await
}

async fn translate_google_cached(app: &AppHandle, text: &str) -> TranslationState {
    let cache_key = cache::hash_ocr_google_text(text);
    {
        let state = app.state::<AppState>();
        if let Some(hit) = state.cache.lock().ok().and_then(|mut c| c.get(cache_key)) {
            return TranslationState::Ready { result: hit };
        }
    }

    // Strict 0-token guarantee: never silently fall back to Gemini/Cloudflare on error.
    match translator::translate_google(text).await {
        Ok(result) => {
            record_translation_usage(app, &AppConfig::default(), &result);
            let state = app.state::<AppState>();
            if let Ok(mut guard) = state.cache.lock() {
                guard.put(cache_key, result.clone());
            }
            TranslationState::Ready { result }
        }
        Err(message) => {
            eprintln!("Velingo Google Translate error: {message}");
            TranslationState::Error { message }
        }
    }
}

async fn translate_ai_text_cached(app: &AppHandle, ocr_text: &str) -> TranslationState {
    let cache_key = cache::hash_ocr_ai_text(ocr_text);
    {
        let state = app.state::<AppState>();
        if let Some(hit) = state.cache.lock().ok().and_then(|mut c| c.get(cache_key)) {
            return TranslationState::Ready { result: hit };
        }
    }

    let cfg = match config::load_or_create_default() {
        Ok(c) => c,
        Err(e) => return TranslationState::Error { message: e },
    };

    let state = app.state::<AppState>();
    match translator::translate_ai_text(&cfg, ocr_text, &state.gemini_cooldown_until).await {
        Ok(result) => {
            record_translation_usage(app, &cfg, &result);
            if let Ok(mut guard) = state.cache.lock() {
                guard.put(cache_key, result.clone());
            }
            TranslationState::Ready { result }
        }
        Err(message) => {
            eprintln!("Velingo AI text translate error: {message}");
            TranslationState::Error { message }
        }
    }
}

async fn run_ai_text_pipeline(
    app: &AppHandle,
    seq: u64,
    ocr_image: image::RgbaImage,
    png_base64: String,
    img_hash: u64,
) -> TranslationState {
    let ocr_text = match tokio::task::spawn_blocking(move || ocr::recognize_image(&ocr_image))
        .await
    {
        Ok(Ok(o)) => Some(o.text),
        Ok(Err(e)) => {
            eprintln!("Velingo OCR fallback to vision: {e}");
            None
        }
        Err(e) => {
            eprintln!("Velingo OCR task error: {e}");
            None
        }
    };

    let usable = ocr_text
        .as_deref()
        .map(str::trim)
        .filter(|t| ocr::is_usable_ocr_text(t));

    if let Some(text) = usable {
        let text = text.to_string();
        store_session_ocr_text(app, seq, text.clone());
        return translate_ai_text_cached(app, &text).await;
    }

    run_vision_pipeline(app, png_base64, img_hash).await
}

async fn run_vision_pipeline(
    app: &AppHandle,
    png_base64: String,
    img_hash: u64,
) -> TranslationState {
    {
        let state = app.state::<AppState>();
        if let Some(hit) = state.cache.lock().ok().and_then(|mut c| c.get(img_hash)) {
            return TranslationState::Ready { result: hit };
        }
    }

    let cfg = match config::load_or_create_default() {
        Ok(c) => c,
        Err(e) => return TranslationState::Error { message: e },
    };

    let state = app.state::<AppState>();
    match translator::translate_capture(
        &cfg,
        &png_base64,
        None,
        true,
        &state.gemini_cooldown_until,
    )
    .await
    {
        Ok(result) => {
            record_translation_usage(app, &cfg, &result);
            if let Ok(mut guard) = state.cache.lock() {
                guard.put(img_hash, result.clone());
            }
            TranslationState::Ready { result }
        }
        Err(message) => {
            eprintln!("Velingo vision translate error: {message}");
            TranslationState::Error { message }
        }
    }
}

fn finish_translation(app: &AppHandle, seq: u64, next_state: TranslationState) {
    let state = app.state::<AppState>();
    if state.translation_seq.load(Ordering::SeqCst) != seq {
        return;
    }
    if let Ok(mut guard) = state.last_state.lock() {
        *guard = next_state;
    }
    emit_popup_payload(app);
}

#[tauri::command]
async fn retranslate_edited_text(
    app: AppHandle,
    state: State<'_, AppState>,
    text: String,
    target: EditRetranslateTarget,
) -> Result<(), String> {
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        return Err("Văn bản trống, hãy nhập nội dung cần dịch.".to_string());
    }

    if let Ok(mut guard) = state.session_image.lock() {
        if let Some(session) = guard.as_mut() {
            session.ocr_text = Some(trimmed.clone());
        }
    }

    let action = match target {
        EditRetranslateTarget::Google => CaptureAction::Google,
        EditRetranslateTarget::AiText => CaptureAction::AiText,
    };

    let seq = abort_active_task(&state);
    if let Ok(mut guard) = state.last_state.lock() {
        *guard = TranslationState::Loading { action };
    }
    emit_popup_payload(&app);

    let app_handle = app.clone();
    let handle = tauri::async_runtime::spawn(async move {
        let next_state = match target {
            EditRetranslateTarget::Google => translate_google_cached(&app_handle, &trimmed).await,
            EditRetranslateTarget::AiText => translate_ai_text_cached(&app_handle, &trimmed).await,
        };
        finish_translation(&app_handle, seq, next_state);
    });
    store_active_task(&state, handle);

    Ok(())
}

#[tauri::command]
async fn retranslate_with_ai_text(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let ocr_text = state
        .session_image
        .lock()
        .ok()
        .and_then(|g| g.as_ref().and_then(|s| s.ocr_text.clone()))
        .map(|t| t.trim().to_string())
        .filter(|t| ocr::is_usable_ocr_text(t));

    let Some(ocr_text) = ocr_text else {
        return Err(
            "Không có văn bản OCR hợp lệ trong phiên hiện tại; hãy bấm 'Dịch lại bằng Ảnh'."
                .to_string(),
        );
    };

    let seq = abort_active_task(&state);
    if let Ok(mut guard) = state.last_state.lock() {
        *guard = TranslationState::Loading {
            action: CaptureAction::AiText,
        };
    }
    emit_popup_payload(&app);

    let app_handle = app.clone();
    let handle = tauri::async_runtime::spawn(async move {
        let next_state = translate_ai_text_cached(&app_handle, &ocr_text).await;
        finish_translation(&app_handle, seq, next_state);
    });
    store_active_task(&state, handle);

    Ok(())
}

#[tauri::command]
async fn retranslate_with_vision(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let session = state
        .session_image
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|s| (s.png_base64.clone(), s.img_hash)));

    let Some((png_base64, img_hash)) = session else {
        return Err("Không còn ảnh phiên hiện tại trong RAM; hãy chụp lại vùng mới.".to_string());
    };

    let seq = abort_active_task(&state);
    if let Ok(mut guard) = state.last_state.lock() {
        *guard = TranslationState::Loading {
            action: CaptureAction::Vision,
        };
    }
    emit_popup_payload(&app);

    let app_handle = app.clone();
    let handle = tauri::async_runtime::spawn(async move {
        let next_state = run_vision_pipeline(&app_handle, png_base64, img_hash).await;
        finish_translation(&app_handle, seq, next_state);
    });
    store_active_task(&state, handle);

    Ok(())
}

#[tauri::command]
fn get_popup_state(state: State<'_, AppState>) -> PopupPayload {
    build_popup_payload(&state)
}

#[tauri::command]
fn set_popup_pinned(app: AppHandle, state: State<'_, AppState>, pinned: bool) -> PopupPayload {
    state.popup_pinned.store(pinned, Ordering::SeqCst);
    if let Some(win) = app.get_webview_window("preview") {
        let _ = win.set_always_on_top(true);
    }
    build_popup_payload(&state)
}

#[tauri::command]
fn close_popup(app: AppHandle, state: State<'_, AppState>) {
    state.popup_pinned.store(false, Ordering::SeqCst);
    abort_active_task(&state);
    clear_session_image(&state);
    if let Some(preview) = app.get_webview_window("preview") {
        let _ = preview.hide();
    }
}

#[tauri::command]
fn get_config() -> Result<AppConfig, String> {
    config::load_or_create_default()
}

#[tauri::command]
fn save_config(app: AppHandle, state: State<'_, AppState>, cfg: AppConfig) -> Result<AppConfig, String> {
    let old_cfg = config::load_or_create_default().unwrap_or_default();
    let normalized = config::normalize_config(&cfg)?;
    apply_hotkeys(&app, &state, &normalized)?;
    match config::save(&normalized) {
        Ok(saved) => {
            if let Ok(mut guard) = state.gemini_cooldown_until.lock() {
                *guard = None;
            }
            Ok(saved)
        }
        Err(e) => {
            let _ = apply_hotkeys(&app, &state, &old_cfg);
            Err(e)
        }
    }
}

#[tauri::command]
fn get_usage_stats(state: State<'_, AppState>) -> UsageSummary {
    let cfg = config::load_or_create_default().unwrap_or_default();
    let cooldown = cooldown_remaining_secs(&state);
    let store = state.usage.lock().map(|g| g.clone()).unwrap_or_default();
    store.build_summary(&cfg, cooldown)
}

#[tauri::command]
fn reset_usage_stats(state: State<'_, AppState>) -> Result<UsageSummary, String> {
    let fresh = UsageStore::default();
    usage::save(&fresh)?;
    if let Ok(mut guard) = state.usage.lock() {
        *guard = fresh.clone();
    }
    let cfg = config::load_or_create_default().unwrap_or_default();
    let cooldown = cooldown_remaining_secs(&state);
    Ok(fresh.build_summary(&cfg, cooldown))
}

#[tauri::command]
async fn test_api_connection(cfg: AppConfig) -> Result<String, String> {
    translator::test_connection(&cfg).await
}

#[tauri::command]
async fn test_cloudflare_connection(cfg: AppConfig) -> Result<String, String> {
    translator::test_cloudflare_connection(&cfg).await
}

#[tauri::command]
fn close_settings(app: AppHandle) {
    if let Some(win) = app.get_webview_window("settings") {
        let _ = win.hide();
    }
}

fn show_last_translation(app: &AppHandle) {
    let state = app.state::<AppState>();
    let latest = state.cache.lock().ok().and_then(|c| c.latest());
    let next_state = match latest {
        Some(mut result) => {
            result.cached = true;
            TranslationState::Ready { result }
        }
        None => TranslationState::Error {
            message: "Chưa có lần dịch nào trong phiên chạy này.".to_string(),
        },
    };

    if let Ok(mut guard) = state.last_state.lock() {
        *guard = next_state;
    }

    if let Ok(win) = get_or_create_preview(app) {
        emit_popup_payload(app);
        mark_popup_shown(&state);
        let _ = win.center();
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_always_on_top(true);
        let _ = win.set_focus();
    }
}

fn open_settings_window(app: &AppHandle) {
    if let Ok(win) = get_or_create_settings(app) {
        let _ = win.emit("settings-open", ());
        let _ = win.center();
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

fn get_or_create_overlay(app: &AppHandle) -> Result<WebviewWindow, String> {
    if let Some(win) = app.get_webview_window("overlay") {
        return Ok(win);
    }

    WebviewWindowBuilder::new(app, "overlay", WebviewUrl::App("overlay.html".into()))
        .title("Velingo Overlay")
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .resizable(false)
        .shadow(false)
        .visible(false)
        .build()
        .map_err(|e| format!("Failed to create overlay window: {e}"))
}

fn get_or_create_preview(app: &AppHandle) -> Result<WebviewWindow, String> {
    if let Some(win) = app.get_webview_window("preview") {
        return Ok(win);
    }

    WebviewWindowBuilder::new(app, "preview", WebviewUrl::App("preview.html".into()))
        .title("Velingo")
        .inner_size(POPUP_LOGICAL_W, POPUP_LOGICAL_H)
        .min_inner_size(340.0, 220.0)
        .decorations(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .shadow(true)
        .visible(false)
        .build()
        .map_err(|e| format!("Failed to create preview window: {e}"))
}

fn get_or_create_settings(app: &AppHandle) -> Result<WebviewWindow, String> {
    if let Some(win) = app.get_webview_window("settings") {
        return Ok(win);
    }

    WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("settings.html".into()))
        .title("Velingo — Cài đặt")
        .inner_size(480.0, 680.0)
        .min_inner_size(440.0, 520.0)
        .resizable(true)
        .center()
        .visible(false)
        .build()
        .map_err(|e| format!("Failed to create settings window: {e}"))
}

fn trigger_capture(app: AppHandle, action: CaptureAction) {
    let state = app.state::<AppState>();
    if state.capturing.swap(true, Ordering::SeqCst) {
        return;
    }

    // Cancel any in-flight API call immediately when user starts a new capture.
    abort_active_task(&state);

    if !state.popup_pinned.load(Ordering::SeqCst) {
        if let Some(preview) = app.get_webview_window("preview") {
            let _ = preview.hide();
        }
        clear_session_image(&state);
    }

    if let Ok(mut guard) = state.pending_action.lock() {
        *guard = action;
    }

    let (cx, cy) = app
        .cursor_position()
        .map(|p| (p.x.round() as i32, p.y.round() as i32))
        .unwrap_or((0, 0));

    let screen = match capture::capture_monitor_at(cx, cy) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("Velingo capture error: {e}");
            state.capturing.store(false, Ordering::SeqCst);
            return;
        }
    };

    let mon_pos = PhysicalPosition::new(screen.monitor_x, screen.monitor_y);
    let mon_size = PhysicalSize::new(screen.width, screen.height);

    if let Ok(mut guard) = state.captured.lock() {
        *guard = Some(screen);
    }

    let overlay = match get_or_create_overlay(&app) {
        Ok(win) => win,
        Err(e) => {
            eprintln!("Velingo overlay error: {e}");
            clear_captured_screen(&state);
            return;
        }
    };

    apply_physical_bounds(&overlay, mon_pos, mon_size);
    let _ = overlay.emit("capture-ready", action);
}

fn spawn_capture(app: &AppHandle, action: CaptureAction, delay_ms: u64) {
    let handle = app.clone();
    std::thread::spawn(move || {
        if delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
        trigger_capture(handle, action);
    });
}

fn main() {
    let Some(_single_instance) = SingleInstanceGuard::try_acquire(SINGLE_INSTANCE_MUTEX) else {
        show_already_running_dialog();
        return;
    };

    let app = tauri::Builder::default()
        .manage(AppState::default())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(move |app, triggered, event| {
                    if event.state() != ShortcutState::Pressed {
                        return;
                    }
                    let action = app
                        .state::<AppState>()
                        .active_shortcuts
                        .lock()
                        .ok()
                        .and_then(|guard| {
                            let active = guard.as_ref()?;
                            if triggered == &active.translate {
                                Some(CaptureAction::Default)
                            } else if triggered == &active.vision {
                                Some(CaptureAction::Vision)
                            } else if triggered == &active.ocr_copy {
                                Some(CaptureAction::OcrCopy)
                            } else {
                                None
                            }
                        });
                    if let Some(action) = action {
                        spawn_capture(app, action, 0);
                    }
                })
                .build(),
        )
        .setup(move |app| {
            let cfg = match config::load_or_create_default() {
                Ok(c) => c,
                Err(e) => {
                    eprintln!("Velingo config warning: {e}");
                    AppConfig::default()
                }
            };

            let state = app.state::<AppState>();
            if let Ok(mut guard) = state.usage.lock() {
                *guard = usage::load_or_default();
            }

            let capture_item = MenuItem::with_id(
                app,
                "capture",
                format!("Chụp dịch ngay ({})", cfg.hotkey_translate),
                true,
                None::<&str>,
            )?;
            let vision_item = MenuItem::with_id(
                app,
                "capture_vision",
                format!("Chụp bằng AI Vision ({})", cfg.hotkey_vision),
                true,
                None::<&str>,
            )?;
            let ocr_copy_item = MenuItem::with_id(
                app,
                "capture_ocr_copy",
                format!("Chụp lấy chữ - Clipboard ({})", cfg.hotkey_ocr_copy),
                true,
                None::<&str>,
            )?;
            let last_item = MenuItem::with_id(
                app,
                "show_last",
                "Xem lại lần dịch gần nhất",
                true,
                None::<&str>,
            )?;
            let settings_item =
                MenuItem::with_id(app, "settings", "Cài đặt...", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "Thoát", true, None::<&str>)?;
            let menu = Menu::with_items(
                app,
                &[
                    &capture_item,
                    &vision_item,
                    &ocr_copy_item,
                    &last_item,
                    &settings_item,
                    &quit_item,
                ],
            )?;

            if let Ok(mut guard) = state.tray_items.lock() {
                *guard = Some(TrayShortcutItems {
                    translate: capture_item.clone(),
                    vision: vision_item.clone(),
                    ocr_copy: ocr_copy_item.clone(),
                });
            }

            let mut tray = TrayIconBuilder::new()
                .tooltip("Velingo")
                .menu(&menu)
                .show_menu_on_left_click(true)
                .on_menu_event(|app, event| match event.id().as_ref() {
                    "capture" => spawn_capture(app, CaptureAction::Default, 120),
                    "capture_vision" => spawn_capture(app, CaptureAction::Vision, 120),
                    "capture_ocr_copy" => spawn_capture(app, CaptureAction::OcrCopy, 120),
                    "show_last" => show_last_translation(app),
                    "settings" => open_settings_window(app),
                    "quit" => {
                        cleanup_resources(app);
                        app.exit(0);
                    }
                    _ => {}
                });

            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;

            let startup_cfg = config::normalize_config(&cfg).unwrap_or_default();
            if let Err(e) = apply_hotkeys(app.handle(), &state, &startup_cfg) {
                eprintln!("Velingo hotkey startup warning: {e}");
                let fallback_t = parse_shortcut_str(&startup_cfg.hotkey_translate)
                    .unwrap_or_else(|_| Shortcut::new(Some(Modifiers::ALT), Code::KeyQ));
                let fallback_v = parse_shortcut_str(&startup_cfg.hotkey_vision)
                    .unwrap_or_else(|_| Shortcut::new(Some(Modifiers::ALT), Code::KeyW));
                let fallback_c = parse_shortcut_str(&startup_cfg.hotkey_ocr_copy)
                    .unwrap_or_else(|_| Shortcut::new(Some(Modifiers::ALT), Code::KeyC));
                for (label, sc) in [
                    (startup_cfg.hotkey_translate.as_str(), fallback_t),
                    (startup_cfg.hotkey_vision.as_str(), fallback_v),
                    (startup_cfg.hotkey_ocr_copy.as_str(), fallback_c),
                ] {
                    if let Err(reg_err) = app.global_shortcut().register(sc) {
                        eprintln!("Velingo warning: could not register {label} shortcut: {reg_err}");
                    }
                }
                if let Ok(mut guard) = state.active_shortcuts.lock() {
                    *guard = Some(ActiveShortcuts {
                        translate: fallback_t,
                        vision: fallback_v,
                        ocr_copy: fallback_c,
                    });
                }
            }

            // Pre-create hidden windows so Windows WebView2 never deadlocks on first open.
            let _ = get_or_create_overlay(app.handle());
            let _ = get_or_create_preview(app.handle());
            let _ = get_or_create_settings(app.handle());

            Ok(())
        })
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = window.hide();
                let state = window.state::<AppState>();
                match window.label() {
                    "overlay" => clear_captured_screen(&state),
                    "preview" => {
                        state.popup_pinned.store(false, Ordering::SeqCst);
                        abort_active_task(&state);
                        clear_session_image(&state);
                    }
                    _ => {}
                }
            }
            WindowEvent::Focused(false) if window.label() == "preview" => {
                let state = window.state::<AppState>();
                if state.popup_pinned.load(Ordering::SeqCst) {
                    return;
                }
                let within_grace = state
                    .popup_shown_at
                    .lock()
                    .ok()
                    .and_then(|t| *t)
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(FOCUS_DISMISS_GRACE_MS));
                if !within_grace {
                    let _ = window.hide();
                    abort_active_task(&state);
                    clear_session_image(&state);
                }
            }
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            get_captured_screen,
            get_capture_action,
            show_overlay,
            cancel_capture,
            crop_region,
            retranslate_edited_text,
            retranslate_with_ai_text,
            retranslate_with_vision,
            get_popup_state,
            set_popup_pinned,
            close_popup,
            get_config,
            save_config,
            get_usage_stats,
            reset_usage_stats,
            test_api_connection,
            test_cloudflare_connection,
            close_settings,
        ])
        .build(tauri::generate_context!())
        .expect("error while building Velingo");

    app.run(|app_handle, event| match event {
        RunEvent::ExitRequested { api, code, .. } => {
            if code.is_none() {
                api.prevent_exit();
            }
        }
        RunEvent::Exit => cleanup_resources(app_handle),
        _ => {}
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_popup_below_when_space_available() {
        let (x, y) = compute_popup_position(0, 0, 1920, 1080, 300, 200, 240, 80, 460, 380, 10);
        assert_eq!((x, y), (300, 290));
    }

    #[test]
    fn flips_popup_above_when_bottom_overflows_and_clamps_right_edge() {
        let (x, y) = compute_popup_position(0, 0, 1920, 1080, 1600, 800, 240, 80, 460, 380, 10);
        assert_eq!(y, 410);
        assert_eq!(x, 1920 - 460 - 10);
    }

    #[test]
    fn clamps_popup_inside_negative_left_monitor() {
        let (x, y) =
            compute_popup_position(-1920, 0, 1920, 1080, -1915, 950, 200, 100, 460, 380, 10);
        assert_eq!(x, -1910);
        assert_eq!(y, 560);
    }

    #[test]
    fn deserializes_capture_action_modes_from_overlay() {
        assert_eq!(
            serde_json::from_str::<CaptureAction>(r#""default""#).unwrap(),
            CaptureAction::Default
        );
        assert_eq!(
            serde_json::from_str::<CaptureAction>(r#""ocr_first""#).unwrap(),
            CaptureAction::Default
        );
        assert_eq!(
            serde_json::from_str::<CaptureAction>(r#""google""#).unwrap(),
            CaptureAction::Google
        );
        assert_eq!(
            serde_json::from_str::<CaptureAction>(r#""ai_text""#).unwrap(),
            CaptureAction::AiText
        );
        assert_eq!(
            serde_json::from_str::<CaptureAction>(r#""vision""#).unwrap(),
            CaptureAction::Vision
        );
        assert_eq!(
            serde_json::from_str::<CaptureAction>(r#""ocr_copy""#).unwrap(),
            CaptureAction::OcrCopy
        );

        assert_eq!(
            resolve_capture_action(CaptureAction::Default, CaptureMode::OcrGoogle),
            CaptureAction::Google
        );
        assert_eq!(
            resolve_capture_action(CaptureAction::Default, CaptureMode::OcrFirst),
            CaptureAction::AiText
        );
        assert_eq!(
            resolve_capture_action(CaptureAction::Default, CaptureMode::VisionDirect),
            CaptureAction::Vision
        );
        assert_eq!(
            resolve_capture_action(CaptureAction::Google, CaptureMode::VisionDirect),
            CaptureAction::Google
        );
    }

    #[test]
    fn popup_payload_exposes_can_retranslate_ai_only_with_usable_ocr() {
        let state = AppState::default();
        let empty = build_popup_payload(&state);
        assert!(!empty.can_retranslate_ai);
        assert!(!empty.can_retranslate_vision);

        *state.session_image.lock().unwrap() = Some(SessionImage {
            png_base64: "AAAA".into(),
            img_hash: 1,
            ocr_text: Some("a".into()),
        });
        let unusable = build_popup_payload(&state);
        assert!(!unusable.can_retranslate_ai);
        assert!(unusable.can_retranslate_vision);

        *state.session_image.lock().unwrap() = Some(SessionImage {
            png_base64: "AAAA".into(),
            img_hash: 1,
            ocr_text: Some("Hello world".into()),
        });
        let usable = build_popup_payload(&state);
        assert!(usable.can_retranslate_ai);
        assert!(usable.can_retranslate_vision);
    }

    #[test]
    fn deserializes_edit_retranslate_targets_and_resolves_editable_text_priority() {
        assert_eq!(
            serde_json::from_str::<EditRetranslateTarget>(r#""google""#).unwrap(),
            EditRetranslateTarget::Google
        );
        assert_eq!(
            serde_json::from_str::<EditRetranslateTarget>(r#""ai_text""#).unwrap(),
            EditRetranslateTarget::AiText
        );

        let state = AppState::default();
        // Idle -> None even if session_image has ocr_text.
        *state.session_image.lock().unwrap() = Some(SessionImage {
            png_base64: "AAAA".into(),
            img_hash: 1,
            ocr_text: Some("  Session OCR  ".into()),
        });
        assert_eq!(build_popup_payload(&state).editable_text, None);

        // Loading -> None.
        *state.last_state.lock().unwrap() = TranslationState::Loading {
            action: CaptureAction::Google,
        };
        assert_eq!(build_popup_payload(&state).editable_text, None);

        // Error -> prioritizes session_image.ocr_text.
        *state.last_state.lock().unwrap() = TranslationState::Error {
            message: "HTTP 429".into(),
        };
        assert_eq!(
            build_popup_payload(&state).editable_text.as_deref(),
            Some("Session OCR")
        );

        // Ready without session_image or ocr_text -> joins non-empty row sources with "\n".
        *state.session_image.lock().unwrap() = None;
        *state.last_state.lock().unwrap() = TranslationState::Ready {
            result: TranslationResult {
                language: "en".into(),
                rows: vec![
                    translator::TranslationRow {
                        source: "Line one".into(),
                        english: None,
                        vietnamese: "Dòng một".into(),
                    },
                    translator::TranslationRow {
                        source: "   ".into(),
                        english: None,
                        vietnamese: "".into(),
                    },
                    translator::TranslationRow {
                        source: "Line two".into(),
                        english: None,
                        vietnamese: "Dòng hai".into(),
                    },
                ],
                model_used: "gemini".into(),
                provider: Provider::Gemini,
                used_vision: true,
                ocr_text: None,
                cached: false,
                token_usage: translator::TokenUsage::default(),
            },
        };
        assert_eq!(
            build_popup_payload(&state).editable_text.as_deref(),
            Some("Line one\nLine two")
        );

        // Copied -> returns trimmed copied text.
        *state.last_state.lock().unwrap() = TranslationState::Copied {
            text: "  Copied OCR text  ".into(),
        };
        assert_eq!(
            build_popup_payload(&state).editable_text.as_deref(),
            Some("Copied OCR text")
        );
    }

    #[test]
    fn parses_shortcut_strings_into_global_shortcuts() {
        assert_eq!(
            parse_shortcut_str("Alt+Q").unwrap(),
            Shortcut::new(Some(Modifiers::ALT), Code::KeyQ)
        );
        assert_eq!(
            parse_shortcut_str("Ctrl+Shift+F9").unwrap(),
            Shortcut::new(Some(Modifiers::CONTROL | Modifiers::SHIFT), Code::F9)
        );
        assert_eq!(
            parse_shortcut_str("Win+3").unwrap(),
            Shortcut::new(Some(Modifiers::SUPER), Code::Digit3)
        );
        assert!(parse_shortcut_str("Q").is_err());
    }

    #[test]
    fn single_instance_guard_blocks_second_acquire_and_releases_on_drop() {
        let test_mutex = format!("Local\\Velingo_SingleInstance_Test_{}", std::process::id());

        let first = SingleInstanceGuard::try_acquire(&test_mutex);
        assert!(first.is_some(), "first acquire should succeed");

        let second = SingleInstanceGuard::try_acquire(&test_mutex);
        assert!(second.is_none(), "second acquire while alive must fail");

        drop(first);

        let third = SingleInstanceGuard::try_acquire(&test_mutex);
        assert!(third.is_some(), "acquire after drop should succeed again");
    }
}
