const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const sourceBadge = document.getElementById("source-badge");
const cacheBadge = document.getElementById("cache-badge");
const modelName = document.getElementById("model-name");
const contentEl = document.getElementById("content");
const btnEdit = document.getElementById("btn-edit");
const editPanel = document.getElementById("edit-panel");
const editTextarea = document.getElementById("edit-textarea");
const btnEditGoogle = document.getElementById("btn-edit-google");
const btnEditAi = document.getElementById("btn-edit-ai");
const btnEditCancel = document.getElementById("btn-edit-cancel");
const btnPin = document.getElementById("btn-pin");
const btnClose = document.getElementById("btn-close");
const btnCopyVi = document.getElementById("btn-copy-vi");
const btnCopySrc = document.getElementById("btn-copy-src");
const btnRetranslateAi = document.getElementById("btn-retranslate-ai");
const btnVision = document.getElementById("btn-vision");

let currentRows = [];
let isPinned = false;
let isEditing = false;
let currentEditableText = "";
let lastProvider = "";

function flashButtonLabel(btn, tempText) {
  const original = btn.dataset.label || btn.textContent;
  btn.dataset.label = original;
  btn.textContent = tempText;
  clearTimeout(btn._timer);
  btn._timer = setTimeout(() => {
    btn.textContent = original;
  }, 1100);
}

async function copyText(text, btn) {
  if (!text) return;
  try {
    await navigator.clipboard.writeText(text);
    flashButtonLabel(btn, "Đã copy");
  } catch (_) {
    const area = document.createElement("textarea");
    area.value = text;
    document.body.appendChild(area);
    area.select();
    document.execCommand("copy");
    area.remove();
    flashButtonLabel(btn, "Đã copy");
  }
}

function shortModelName(model) {
  if (!model) return "";
  const parts = model.split("/");
  return parts[parts.length - 1] || model;
}

function updatePinUi(pinned) {
  isPinned = Boolean(pinned);
  btnPin.classList.toggle("pinned", isPinned);
  btnPin.textContent = isPinned ? "Đã ghim" : "Ghim";
}

function openEditMode() {
  if (!currentEditableText) return;
  isEditing = true;
  editTextarea.value = currentEditableText;
  editPanel.hidden = false;
  contentEl.hidden = true;
  btnEdit.classList.add("editing");
  editTextarea.focus();
  const end = editTextarea.value.length;
  editTextarea.setSelectionRange(end, end);
}

function closeEditMode() {
  isEditing = false;
  editPanel.hidden = true;
  contentEl.hidden = false;
  btnEdit.classList.remove("editing");
}

async function submitEditedText(target) {
  const text = editTextarea.value.trim();
  if (!text) {
    editTextarea.focus();
    return;
  }
  try {
    await invoke("retranslate_edited_text", { text, target });
  } catch (err) {
    closeEditMode();
    renderPayload({
      state: { status: "error", message: String(err) },
      canRetranslateAi: !btnRetranslateAi.disabled,
      canRetranslateVision: !btnVision.disabled,
      editableText: text,
      pinned: isPinned,
    });
  }
}

function renderInterlinear(result) {
  contentEl.textContent = "";
  const rows = result.rows || [];
  currentRows = rows;

  if (rows.length === 0) {
    const msg = document.createElement("div");
    msg.className = "state-msg";
    msg.textContent = "Không nhận diện được văn bản trong vùng vừa chọn.";
    contentEl.appendChild(msg);
    return;
  }

  const langTag = (result.language || "other").toUpperCase();
  const isThreeTier = rows.some((r) => Boolean(r.english));

  for (const row of rows) {
    const block = document.createElement("div");
    block.className = "sentence";

    if (isThreeTier) {
      if (row.source) {
        block.appendChild(buildTier(langTag === "OTHER" ? "GỐC" : langTag, row.source, "src-text"));
      }
      if (row.english) {
        block.appendChild(buildTier("EN", row.english, "en-text"));
      }
      block.appendChild(buildTier("VI", row.vietnamese, "vi-text"));
    } else {
      if (row.source) {
        const src = document.createElement("div");
        src.className = "src-text";
        src.textContent = row.source;
        block.appendChild(src);
      }
      const vi = document.createElement("div");
      vi.className = "vi-text";
      vi.textContent = row.vietnamese;
      block.appendChild(vi);
    }

    contentEl.appendChild(block);
  }
}

function buildTier(label, text, textClass) {
  const line = document.createElement("div");
  line.className = "tier";

  const tag = document.createElement("span");
  tag.className = "tier-tag";
  tag.textContent = label;

  const span = document.createElement("span");
  span.className = textClass;
  span.textContent = text;

  line.append(tag, span);
  return line;
}

function renderPayload(payload) {
  if (!payload) return;
  updatePinUi(payload.pinned);

  const st = payload.state;
  const isLoading = st.status === "loading";
  currentEditableText = (payload.editableText || "").trim();
  if (st.status === "ready") {
    lastProvider = st.result?.provider || "";
  }

  const canEdit = Boolean(currentEditableText) && !isLoading;
  btnEdit.hidden = !canEdit;
  btnEdit.disabled = !canEdit;
  if (isLoading || st.status === "ready" || st.status === "copied" || st.status === "idle") {
    closeEditMode();
  }

  const isAlreadyAiText =
    st.status === "ready" &&
    Boolean(st.result) &&
    st.result.provider !== "google_translate" &&
    !st.result.usedVision;
  btnRetranslateAi.disabled = isLoading || !payload.canRetranslateAi || isAlreadyAiText;
  btnVision.disabled = isLoading || !payload.canRetranslateVision;

  if (st.status === "idle") {
    currentRows = [];
    sourceBadge.textContent = "OCR";
    sourceBadge.classList.remove("vision", "cf", "google");
    cacheBadge.hidden = true;
    modelName.textContent = "Velingo";
    modelName.title = "";
    btnCopyVi.disabled = true;
    btnCopySrc.disabled = true;
    contentEl.textContent = "";
    const msg = document.createElement("div");
    msg.className = "state-msg";
    msg.textContent = "Chờ chụp vùng cần dịch…";
    contentEl.appendChild(msg);
    return;
  }

  if (st.status === "loading") {
    currentRows = [];
    const isGoogle = st.action === "google";
    const isAiText = st.action === "ai_text";
    const isVision = st.action === "vision";
    const isOcrCopy = st.action === "ocr_copy";
    sourceBadge.classList.remove("vision", "cf", "google");
    if (isGoogle) {
      sourceBadge.textContent = "GG · OCR";
      sourceBadge.classList.add("google");
    } else if (isVision) {
      sourceBadge.textContent = "Vision";
      sourceBadge.classList.add("vision");
    } else {
      sourceBadge.textContent = "OCR";
    }
    cacheBadge.hidden = true;
    modelName.textContent = isGoogle
      ? "Google Translate · 0 token"
      : isOcrCopy
        ? "Offline · 0 token"
        : "Đang xử lý…";
    modelName.title = "";
    btnCopyVi.disabled = true;
    btnCopySrc.disabled = true;
    contentEl.textContent = "";
    const msg = document.createElement("div");
    msg.className = "state-msg";
    msg.textContent = isGoogle
      ? "Đang nhận diện OCR cục bộ và dịch qua Google Translate (0 token)…"
      : isAiText
        ? "Đang nhận diện OCR cục bộ và dịch bằng AI…"
        : isVision
          ? "Đang đọc và dịch trực tiếp từ ảnh…"
          : isOcrCopy
            ? "Đang nhận diện chữ bằng Windows OCR…"
            : "Đang nhận diện OCR cục bộ và dịch…";
    contentEl.appendChild(msg);
    return;
  }

  if (st.status === "copied") {
    currentRows = [{ source: st.text, english: null, vietnamese: "" }];
    sourceBadge.textContent = "OCR";
    sourceBadge.classList.remove("vision", "cf", "google");
    cacheBadge.textContent = "Đã copy";
    cacheBadge.hidden = false;
    modelName.textContent = "Offline · 0 token";
    modelName.title = "";
    btnCopyVi.disabled = true;
    btnCopySrc.disabled = false;
    contentEl.textContent = "";
    const block = document.createElement("div");
    block.className = "sentence";
    const note = document.createElement("div");
    note.className = "src-text";
    note.textContent = "Đã chép thẳng văn bản vào Clipboard:";
    const body = document.createElement("div");
    body.className = "vi-text";
    body.style.whiteSpace = "pre-wrap";
    body.textContent = st.text;
    block.append(note, body);
    contentEl.appendChild(block);
    return;
  }

  if (st.status === "error") {
    currentRows = [];
    sourceBadge.classList.remove("cf", "google");
    cacheBadge.hidden = true;
    modelName.textContent = "Lỗi";
    modelName.title = "";
    btnCopyVi.disabled = true;
    btnCopySrc.disabled = true;
    contentEl.textContent = "";
    const box = document.createElement("div");
    box.className = "error-box";
    box.textContent = st.message;
    contentEl.appendChild(box);
    return;
  }

  if (st.status === "ready") {
    const r = st.result;
    const isGoogle = r.provider === "google_translate";
    const isCf = r.provider === "cloudflare";
    sourceBadge.classList.remove("vision", "cf", "google");
    if (isGoogle) {
      sourceBadge.textContent = "GG · OCR";
      sourceBadge.classList.add("google");
      modelName.textContent = "Google Translate · 0 token";
      modelName.title = "Google Translate (0 token)";
    } else {
      sourceBadge.textContent = isCf
        ? (r.usedVision ? "CF · Vision" : "CF · OCR")
        : (r.usedVision ? "Vision" : "OCR");
      sourceBadge.classList.toggle("cf", isCf);
      sourceBadge.classList.toggle("vision", !isCf && Boolean(r.usedVision));
      modelName.textContent = isCf ? shortModelName(r.modelUsed) : r.modelUsed;
      modelName.title = r.modelUsed || "";
    }
    cacheBadge.textContent = "Cache";
    cacheBadge.hidden = !r.cached;
    renderInterlinear(r);

    const hasVi = currentRows.some((x) => x.vietnamese);
    const hasSrc = currentRows.some((x) => x.source);
    btnCopyVi.disabled = !hasVi;
    btnCopySrc.disabled = !hasSrc;
  }
}

btnEdit.addEventListener("click", () => {
  if (isEditing) {
    closeEditMode();
  } else {
    openEditMode();
  }
});

btnEditGoogle.addEventListener("click", () => {
  submitEditedText("google");
});

btnEditAi.addEventListener("click", () => {
  submitEditedText("ai_text");
});

btnEditCancel.addEventListener("click", () => {
  closeEditMode();
});

editTextarea.addEventListener("keydown", (e) => {
  if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
    e.preventDefault();
    submitEditedText(lastProvider === "google_translate" ? "google" : "ai_text");
  }
});

btnPin.addEventListener("click", async () => {
  const next = await invoke("set_popup_pinned", { pinned: !isPinned });
  updatePinUi(next?.pinned);
});

btnClose.addEventListener("click", () => {
  invoke("close_popup");
});

btnCopyVi.addEventListener("click", () => {
  const text = currentRows
    .map((r) => r.vietnamese)
    .filter(Boolean)
    .join("\n");
  copyText(text, btnCopyVi);
});

btnCopySrc.addEventListener("click", () => {
  const text = currentRows
    .map((r) => r.source)
    .filter(Boolean)
    .join("\n");
  copyText(text, btnCopySrc);
});

btnRetranslateAi.addEventListener("click", async () => {
  try {
    await invoke("retranslate_with_ai_text");
  } catch (err) {
    renderPayload({
      state: { status: "error", message: String(err) },
      canRetranslateAi: false,
      canRetranslateVision: !btnVision.disabled,
      editableText: currentEditableText || null,
      pinned: isPinned,
    });
  }
});

btnVision.addEventListener("click", async () => {
  try {
    await invoke("retranslate_with_vision");
  } catch (err) {
    renderPayload({
      state: { status: "error", message: String(err) },
      canRetranslateAi: false,
      canRetranslateVision: false,
      editableText: currentEditableText || null,
      pinned: isPinned,
    });
  }
});

window.addEventListener("keydown", (e) => {
  if (e.key === "Escape") {
    if (isEditing) {
      e.preventDefault();
      closeEditMode();
      return;
    }
    if (!isPinned) {
      e.preventDefault();
      invoke("close_popup");
    }
  }
});

listen("popup-state", (event) => renderPayload(event.payload));
invoke("get_popup_state").then(renderPayload);
