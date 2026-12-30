const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const DEFAULT_HOTKEYS = {
  translate: "Alt+Q",
  vision: "Alt+W",
  ocrCopy: "Alt+C",
};
const DEFAULT_GEMINI_LIMIT = 500;

const form = document.getElementById("settings-form");
const apiKeyInput = document.getElementById("api-key");
const modeSelect = document.getElementById("mode");
const endpointSelect = document.getElementById("endpoint-mode");
const primaryInput = document.getElementById("primary-model");
const fallbackInput = document.getElementById("fallback-model");
const confirmBeforeCaptureInput = document.getElementById("confirm-before-capture");
const cfEnabledInput = document.getElementById("cf-enabled");
const cfAccountIdInput = document.getElementById("cf-account-id");
const cfApiTokenInput = document.getElementById("cf-api-token");
const cfTextModelInput = document.getElementById("cf-text-model");
const cfVisionModelInput = document.getElementById("cf-vision-model");
const hotkeyTranslateInput = document.getElementById("hotkey-translate");
const hotkeyVisionInput = document.getElementById("hotkey-vision");
const hotkeyOcrCopyInput = document.getElementById("hotkey-ocr-copy");
const geminiLimitInput = document.getElementById("gemini-daily-limit");
const usageGeminiPrimaryEl = document.getElementById("usage-gemini-primary");
const usageGeminiFallbackEl = document.getElementById("usage-gemini-fallback");
const usageCooldownEl = document.getElementById("usage-cooldown");
const usageCfEl = document.getElementById("usage-cf");
const usageGoogleEl = document.getElementById("usage-google");
const usageOcrEl = document.getElementById("usage-ocr");
const keyHint = document.getElementById("key-hint");
const statusEl = document.getElementById("status");
const btnToggleKey = document.getElementById("btn-toggle-key");
const btnToggleCfToken = document.getElementById("btn-toggle-cf-token");
const btnResetHotkeys = document.getElementById("btn-reset-hotkeys");
const btnRefreshUsage = document.getElementById("btn-refresh-usage");
const btnResetUsage = document.getElementById("btn-reset-usage");
const btnTest = document.getElementById("btn-test");
const btnTestCf = document.getElementById("btn-test-cf");
const btnSave = document.getElementById("btn-save");
const btnCancel = document.getElementById("btn-cancel");

const hotkeyInputs = [hotkeyTranslateInput, hotkeyVisionInput, hotkeyOcrCopyInput];

function setStatus(text, kind = "") {
  statusEl.textContent = text;
  statusEl.className = kind;
}

function fmtInt(n) {
  return Math.round(Number(n) || 0).toLocaleString("vi-VN");
}

function fmtNeurons(n) {
  return (Number(n) || 0).toLocaleString("vi-VN", {
    minimumFractionDigits: 0,
    maximumFractionDigits: 1,
  });
}

function parsePositiveInt(raw, fallback) {
  const n = Number.parseInt(String(raw ?? "").trim(), 10);
  return Number.isFinite(n) && n > 0 ? n : fallback;
}

function updateKeyHint() {
  const key = apiKeyInput.value.trim();
  if (!key) {
    keyHint.textContent = "Lưu tại %APPDATA%\\Velingo\\config.json";
  } else if (key.startsWith("AQ.")) {
    keyHint.textContent = "Nhận diện key Vertex AI Express (AQ.)";
  } else if (key.startsWith("AIza")) {
    keyHint.textContent = "Nhận diện key Google AI Studio (AIza)";
  } else {
    keyHint.textContent = "Chế độ auto sẽ dùng endpoint Google AI Studio";
  }
}

function mainKeyFromEvent(e) {
  const code = e.code || "";
  if (/^Key[A-Z]$/.test(code)) return code.slice(3);
  if (/^Digit[0-9]$/.test(code)) return code.slice(5);
  if (/^F([1-9]|1[0-2])$/.test(code)) return code;
  return null;
}

function isModifierKey(e) {
  return (
    e.key === "Control" ||
    e.key === "Alt" ||
    e.key === "Shift" ||
    e.key === "Meta"
  );
}

for (const input of hotkeyInputs) {
  input.addEventListener("focus", () => {
    input.dataset.prev = input.value;
    input.classList.add("recording");
    input.value = "Bấm tổ hợp phím…";
  });

  input.addEventListener("blur", () => {
    input.classList.remove("recording");
    if (input.value === "Bấm tổ hợp phím…" && input.dataset.prev) {
      input.value = input.dataset.prev;
    }
  });

  input.addEventListener("keydown", (e) => {
    e.preventDefault();
    e.stopPropagation();

    if (e.key === "Escape") {
      if (input.dataset.prev) {
        input.value = input.dataset.prev;
      }
      input.blur();
      return;
    }

    if (isModifierKey(e)) return;

    const mainKey = mainKeyFromEvent(e);
    if (!mainKey) {
      setStatus("Chỉ hỗ trợ phím chính A-Z, 0-9 hoặc F1-F12 kèm phím bổ trợ.", "err");
      return;
    }

    const parts = [];
    if (e.ctrlKey) parts.push("Ctrl");
    if (e.altKey) parts.push("Alt");
    if (e.shiftKey) parts.push("Shift");
    if (e.metaKey) parts.push("Super");

    if (parts.length === 0) {
      setStatus("Phím tắt phải có ít nhất 1 phím bổ trợ (Alt, Ctrl, Shift hoặc Win).", "err");
      return;
    }

    parts.push(mainKey);
    const combo = parts.join("+");
    input.value = combo;
    input.dataset.prev = combo;
    setStatus("");
    input.blur();
  });
}

function readFormConfig() {
  return {
    api_key: apiKeyInput.value.trim(),
    primary_model: primaryInput.value.trim(),
    fallback_model: fallbackInput.value.trim(),
    mode: modeSelect.value,
    endpoint_mode: endpointSelect.value,
    cf_enabled: cfEnabledInput.checked,
    cf_account_id: cfAccountIdInput.value.trim(),
    cf_api_token: cfApiTokenInput.value.trim(),
    cf_text_model: cfTextModelInput.value.trim(),
    cf_vision_model: cfVisionModelInput.value.trim(),
    confirm_before_capture: confirmBeforeCaptureInput.checked,
    hotkey_translate: hotkeyTranslateInput.value.trim(),
    hotkey_vision: hotkeyVisionInput.value.trim(),
    hotkey_ocr_copy: hotkeyOcrCopyInput.value.trim(),
    gemini_daily_limit_estimate: parsePositiveInt(geminiLimitInput.value, DEFAULT_GEMINI_LIMIT),
  };
}

function applyConfig(cfg) {
  apiKeyInput.value = cfg.api_key || "";
  primaryInput.value = cfg.primary_model || "gemini-3.1-flash-lite";
  fallbackInput.value = cfg.fallback_model || "gemini-3.5-flash-lite";
  modeSelect.value = cfg.mode || "ocr_first";
  endpointSelect.value = cfg.endpoint_mode || "auto";
  cfEnabledInput.checked = cfg.cf_enabled !== false;
  cfAccountIdInput.value = cfg.cf_account_id || "";
  cfApiTokenInput.value = cfg.cf_api_token || "";
  cfTextModelInput.value = cfg.cf_text_model || "@cf/google/gemma-4-26b-a4b-it";
  cfVisionModelInput.value = cfg.cf_vision_model || "@cf/google/gemma-4-26b-a4b-it";
  confirmBeforeCaptureInput.checked = cfg.confirm_before_capture !== false;
  hotkeyTranslateInput.value = cfg.hotkey_translate || DEFAULT_HOTKEYS.translate;
  hotkeyVisionInput.value = cfg.hotkey_vision || DEFAULT_HOTKEYS.vision;
  hotkeyOcrCopyInput.value = cfg.hotkey_ocr_copy || DEFAULT_HOTKEYS.ocrCopy;
  geminiLimitInput.value = String(
    parsePositiveInt(cfg.gemini_daily_limit_estimate, DEFAULT_GEMINI_LIMIT),
  );
  updateKeyHint();
}

function formatDuration(secs) {
  const m = Math.floor(secs / 60);
  const s = secs % 60;
  return m > 0 ? `${m} phút ${s} giây` : `${s} giây`;
}

function renderGeminiLine(el, label, stat) {
  const totalTokens = (stat.inputTokens || 0) + (stat.outputTokens || 0);
  el.textContent = "";
  const title = document.createElement("strong");
  title.textContent = `${label} (${stat.modelName}): `;
  const tail = document.createTextNode(
    `${fmtInt(stat.requests)} lượt · ${fmtInt(totalTokens)} token · còn `,
  );
  const rem = document.createElement("span");
  rem.className = "usage-accent";
  rem.textContent = `~${fmtInt(stat.remainingEstimate)} lượt`;
  el.append(title, tail, rem);
}

function renderUsage(summary) {
  renderGeminiLine(usageGeminiPrimaryEl, "Gemini Primary", summary.geminiPrimary);
  renderGeminiLine(usageGeminiFallbackEl, "Gemini Fallback", summary.geminiFallback);

  if (summary.cooldownRemainingSecs > 0) {
    usageCooldownEl.hidden = false;
    usageCooldownEl.textContent = `Gemini đang tạm nghỉ (Cooldown sau 429): còn ${formatDuration(summary.cooldownRemainingSecs)}`;
  } else {
    usageCooldownEl.hidden = true;
    usageCooldownEl.textContent = "";
  }

  const cf = summary.cloudflare;
  usageCfEl.textContent = "";
  const cfTitle = document.createElement("strong");
  cfTitle.textContent = "Cloudflare Workers AI: ";
  const cfMid = document.createTextNode(
    `${fmtInt(cf.textRequests)} Text / ${fmtInt(cf.visionRequests)} Vision · ${fmtNeurons(cf.estimatedNeurons)} / ${fmtInt(cf.dailyNeuronLimit)} Neurons · còn `,
  );
  const cfRem = document.createElement("span");
  cfRem.className = "usage-accent";
  cfRem.textContent = `~${fmtInt(cf.remainingTextEstimate)} Text hoặc ~${fmtInt(cf.remainingVisionEstimate)} ảnh Vision`;
  usageCfEl.append(cfTitle, cfMid, cfRem);

  usageGoogleEl.textContent = "";
  const ggTitle = document.createElement("strong");
  ggTitle.textContent = "Google Translate (OCR): ";
  usageGoogleEl.append(
    ggTitle,
    document.createTextNode(`${fmtInt(summary.googleTranslateRequests)} lượt đã dịch (0 token)`),
  );

  usageOcrEl.textContent = "";
  const ocrTitle = document.createElement("strong");
  ocrTitle.textContent = "OCR Offline: ";
  usageOcrEl.append(
    ocrTitle,
    document.createTextNode(`${fmtInt(summary.ocrOfflineCopies)} lượt đã chép (0 token)`),
  );
}

async function loadUsage() {
  try {
    const summary = await invoke("get_usage_stats");
    renderUsage(summary);
  } catch (err) {
    setStatus(`Không thể đọc thống kê sử dụng: ${err}`, "err");
  }
}

async function loadSettings() {
  try {
    const [cfg, summary] = await Promise.all([
      invoke("get_config"),
      invoke("get_usage_stats"),
    ]);
    applyConfig(cfg);
    renderUsage(summary);
    setStatus("");
  } catch (err) {
    setStatus(`Lỗi đọc cấu hình: ${err}`, "err");
  }
}

btnToggleKey.addEventListener("click", () => {
  const hidden = apiKeyInput.type === "password";
  apiKeyInput.type = hidden ? "text" : "password";
  btnToggleKey.textContent = hidden ? "Ẩn" : "Hiện";
});

btnToggleCfToken.addEventListener("click", () => {
  const hidden = cfApiTokenInput.type === "password";
  cfApiTokenInput.type = hidden ? "text" : "password";
  btnToggleCfToken.textContent = hidden ? "Ẩn" : "Hiện";
});

btnResetHotkeys.addEventListener("click", () => {
  hotkeyTranslateInput.value = DEFAULT_HOTKEYS.translate;
  hotkeyVisionInput.value = DEFAULT_HOTKEYS.vision;
  hotkeyOcrCopyInput.value = DEFAULT_HOTKEYS.ocrCopy;
  setStatus("Đã khôi phục phím tắt mặc định (nhấn Lưu cài đặt để áp dụng).", "ok");
});

btnRefreshUsage.addEventListener("click", async () => {
  btnRefreshUsage.disabled = true;
  try {
    await loadUsage();
    setStatus("Đã làm mới số liệu ước tính.", "ok");
  } finally {
    btnRefreshUsage.disabled = false;
  }
});

btnResetUsage.addEventListener("click", async () => {
  btnResetUsage.disabled = true;
  try {
    const summary = await invoke("reset_usage_stats");
    renderUsage(summary);
    setStatus("Đã đặt lại bộ đếm thống kê về 0.", "ok");
  } catch (err) {
    setStatus(`Không thể đặt lại bộ đếm: ${err}`, "err");
  } finally {
    btnResetUsage.disabled = false;
  }
});

apiKeyInput.addEventListener("input", updateKeyHint);

btnTest.addEventListener("click", async () => {
  btnTest.disabled = true;
  setStatus("Đang kiểm tra kết nối tới Gemini API…");
  try {
    const msg = await invoke("test_api_connection", { cfg: readFormConfig() });
    setStatus(msg, "ok");
  } catch (err) {
    setStatus(String(err), "err");
  } finally {
    btnTest.disabled = false;
  }
});

btnTestCf.addEventListener("click", async () => {
  btnTestCf.disabled = true;
  setStatus("Đang kiểm tra kết nối tới Cloudflare Workers AI…");
  try {
    const msg = await invoke("test_cloudflare_connection", { cfg: readFormConfig() });
    setStatus(msg, "ok");
  } catch (err) {
    setStatus(String(err), "err");
  } finally {
    btnTestCf.disabled = false;
  }
});

form.addEventListener("submit", async (e) => {
  e.preventDefault();
  btnSave.disabled = true;
  try {
    const saved = await invoke("save_config", { cfg: readFormConfig() });
    applyConfig(saved);
    await loadUsage();
    setStatus("Đã lưu cài đặt và cập nhật phím tắt ngay lập tức.", "ok");
  } catch (err) {
    setStatus(`Không thể lưu cấu hình: ${err}`, "err");
  } finally {
    btnSave.disabled = false;
  }
});

btnCancel.addEventListener("click", () => {
  invoke("close_settings");
});

window.addEventListener("keydown", (e) => {
  if (e.key === "Escape") {
    if (document.activeElement && document.activeElement.classList.contains("hotkey-input")) {
      return;
    }
    invoke("close_settings");
  }
});

listen("settings-open", loadSettings);
loadSettings();
