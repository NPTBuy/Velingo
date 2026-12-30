const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const MIN_SELECTION_PX = 12;
const EDGE_MARGIN_PX = 8;
const TOOLBAR_GAP_PX = 8;
const TASKBAR_SAFE_BOTTOM_PX = 56;

const bg = document.getElementById("bg");
const dim = document.getElementById("dim");
const selection = document.getElementById("selection");
const badge = document.getElementById("size-badge");
const toolbar = document.getElementById("toolbar");
const hint = document.getElementById("hint");
const handles = selection.querySelectorAll(".handle");
const toolbarButtons = toolbar.querySelectorAll("button[data-action]");

let objectUrl = null;
let confirmBeforeCapture = true;
let defaultAction = "default";
let overlayState = "idle"; // "idle" | "drawing" | "adjusting"
let rect = null; // { x, y, width, height } in CSS viewport px
let previousRect = null;
let drag = null; // { kind: "draw" | "move" | "resize", ... }
let isSubmitting = false;

function clamp(value, min, max) {
  return Math.max(min, Math.min(value, max));
}

function normalizeAction(action) {
  if (
    action === "google" ||
    action === "ai_text" ||
    action === "vision" ||
    action === "ocr_copy" ||
    action === "default"
  ) {
    return action;
  }
  return "default";
}

function actionFromConfigMode(mode) {
  if (mode === "ocr_google") return "google";
  if (mode === "vision_direct") return "vision";
  return "ai_text";
}

function updateToolbarHighlight() {
  for (const btn of toolbarButtons) {
    btn.classList.toggle("is-primary", btn.dataset.action === defaultAction);
  }
}

function resetUi() {
  overlayState = "idle";
  rect = null;
  previousRect = null;
  drag = null;
  dim.hidden = false;
  selection.hidden = true;
  selection.classList.remove("adjusting");
  badge.hidden = true;
  toolbar.hidden = true;
  hint.hidden = false;
}

function clearImage() {
  if (objectUrl) {
    URL.revokeObjectURL(objectUrl);
    objectUrl = null;
  }
  bg.removeAttribute("src");
}

function positionToolbar(r) {
  toolbar.hidden = false;
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const tbW = toolbar.offsetWidth || 380;
  const tbH = toolbar.offsetHeight || 36;

  const maxLeft = Math.max(EDGE_MARGIN_PX, vw - tbW - EDGE_MARGIN_PX);
  const left = clamp(r.x + r.width - tbW, EDGE_MARGIN_PX, maxLeft);

  const belowTop = r.y + r.height + TOOLBAR_GAP_PX;
  const aboveTop = r.y - tbH - TOOLBAR_GAP_PX;
  let top;
  let placedAbove = false;

  if (belowTop + tbH <= vh - TASKBAR_SAFE_BOTTOM_PX) {
    top = belowTop;
  } else if (aboveTop >= EDGE_MARGIN_PX) {
    top = aboveTop;
    placedAbove = true;
  } else {
    const insideBottom = Math.min(
      r.y + r.height - tbH - TOOLBAR_GAP_PX,
      vh - TASKBAR_SAFE_BOTTOM_PX - tbH,
    );
    top = clamp(insideBottom, EDGE_MARGIN_PX, Math.max(EDGE_MARGIN_PX, vh - tbH - EDGE_MARGIN_PX));
  }

  toolbar.style.left = `${Math.round(left)}px`;
  toolbar.style.top = `${Math.round(top)}px`;
  return { left, top, width: tbW, height: tbH, placedAbove };
}

function renderSelection() {
  if (!rect) return;
  const vw = window.innerWidth;
  const vh = window.innerHeight;

  selection.hidden = false;
  selection.classList.toggle("adjusting", overlayState === "adjusting");
  selection.style.left = `${rect.x}px`;
  selection.style.top = `${rect.y}px`;
  selection.style.width = `${rect.width}px`;
  selection.style.height = `${rect.height}px`;

  badge.hidden = false;
  badge.textContent = `${Math.round(rect.width)} × ${Math.round(rect.height)} px`;

  let tbBox = null;
  if (overlayState === "adjusting") {
    tbBox = positionToolbar(rect);
  } else {
    toolbar.hidden = true;
  }

  const badgeW = badge.offsetWidth || 92;
  const badgeH = badge.offsetHeight || 22;
  const badgeLeft = clamp(rect.x, 4, Math.max(4, vw - badgeW - 4));
  let badgeTop = rect.y >= badgeH + 6 ? rect.y - badgeH - 4 : rect.y + 6;
  if (
    tbBox &&
    tbBox.placedAbove &&
    badgeTop < tbBox.top + tbBox.height + 4 &&
    badgeTop + badgeH > tbBox.top - 4 &&
    badgeLeft < tbBox.left + tbBox.width + 4 &&
    badgeLeft + badgeW > tbBox.left - 4
  ) {
    badgeTop = rect.y + 6;
  }
  badge.style.left = `${Math.round(badgeLeft)}px`;
  badge.style.top = `${Math.round(clamp(badgeTop, 4, Math.max(4, vh - badgeH - 4)))}px`;
}

async function cancel() {
  if (isSubmitting) return;
  isSubmitting = true;
  resetUi();
  clearImage();
  try {
    await invoke("cancel_capture");
  } finally {
    isSubmitting = false;
  }
}

async function submitCapture(action) {
  if (isSubmitting || !rect) return;
  if (rect.width < MIN_SELECTION_PX || rect.height < MIN_SELECTION_PX) {
    await cancel();
    return;
  }

  isSubmitting = true;
  const payload = {
    x: rect.x,
    y: rect.y,
    width: rect.width,
    height: rect.height,
    viewWidth: window.innerWidth,
    viewHeight: window.innerHeight,
    action: normalizeAction(action),
  };

  resetUi();
  clearImage();
  try {
    await invoke("crop_region", payload);
  } finally {
    isSubmitting = false;
  }
}

function hintForAction(rawAction, resolvedAction, cfg) {
  if (rawAction === "vision") {
    const key = (cfg && cfg.hotkey_vision) || "Alt+W";
    return `AI Vision (${key}) · Kéo chọn vùng · Esc hoặc Chuột phải để hủy`;
  }
  if (rawAction === "ocr_copy") {
    const key = (cfg && cfg.hotkey_ocr_copy) || "Alt+C";
    return `OCR Copy (${key}) · Kéo chọn vùng · Chép thẳng Clipboard (0 token)`;
  }
  const key = (cfg && cfg.hotkey_translate) || "Alt+Q";
  const modeLabel =
    resolvedAction === "google"
      ? "GG (0đ)"
      : resolvedAction === "vision"
        ? "AI Vision"
        : "OCR + AI";
  return `Chụp dịch · ${modeLabel} (${key}) · Kéo chuột chọn vùng · Esc hoặc Chuột phải để hủy`;
}

async function loadCapture(actionPayload) {
  try {
    const [buffer, action, cfg] = await Promise.all([
      invoke("get_captured_screen"),
      typeof actionPayload === "string"
        ? Promise.resolve(actionPayload)
        : invoke("get_capture_action"),
      invoke("get_config").catch(() => ({ confirm_before_capture: true, mode: "ocr_first" })),
    ]);

    clearImage();
    const rawAction = normalizeAction(action);
    defaultAction = rawAction === "default" ? actionFromConfigMode(cfg && cfg.mode) : rawAction;
    confirmBeforeCapture = cfg.confirm_before_capture !== false;
    updateToolbarHighlight();

    const blob = new Blob([buffer], { type: "image/png" });
    objectUrl = URL.createObjectURL(blob);
    bg.src = objectUrl;
    await bg.decode().catch(() => {});

    hint.textContent = hintForAction(rawAction, defaultAction, cfg);
    isSubmitting = false;
    resetUi();
    await invoke("show_overlay");
  } catch (_) {
    // Ignore when no capture is currently pending in RAM.
  }
}

function startDrawing(clientX, clientY) {
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const startX = clamp(clientX, 0, vw);
  const startY = clamp(clientY, 0, vh);

  previousRect = overlayState === "adjusting" && rect ? { ...rect } : null;
  overlayState = "drawing";
  drag = { kind: "draw", startX, startY };
  rect = { x: startX, y: startY, width: 0, height: 0 };
  dim.hidden = true;
  hint.hidden = true;
  renderSelection();
}

function applyDrag(clientX, clientY) {
  if (!drag) return;
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const px = clamp(clientX, 0, vw);
  const py = clamp(clientY, 0, vh);

  if (drag.kind === "draw") {
    rect = {
      x: Math.min(drag.startX, px),
      y: Math.min(drag.startY, py),
      width: Math.abs(px - drag.startX),
      height: Math.abs(py - drag.startY),
    };
  } else if (drag.kind === "move") {
    const dx = px - drag.startX;
    const dy = py - drag.startY;
    rect = {
      x: clamp(drag.origin.x + dx, 0, Math.max(0, vw - drag.origin.width)),
      y: clamp(drag.origin.y + dy, 0, Math.max(0, vh - drag.origin.height)),
      width: drag.origin.width,
      height: drag.origin.height,
    };
  } else if (drag.kind === "resize") {
    let left = drag.origin.x;
    let top = drag.origin.y;
    let right = drag.origin.x + drag.origin.width;
    let bottom = drag.origin.y + drag.origin.height;

    if (drag.dir.includes("w")) {
      left = clamp(px, 0, right - MIN_SELECTION_PX);
    }
    if (drag.dir.includes("e")) {
      right = clamp(px, left + MIN_SELECTION_PX, vw);
    }
    if (drag.dir.includes("n")) {
      top = clamp(py, 0, bottom - MIN_SELECTION_PX);
    }
    if (drag.dir.includes("s")) {
      bottom = clamp(py, top + MIN_SELECTION_PX, vh);
    }
    rect = { x: left, y: top, width: right - left, height: bottom - top };
  }

  renderSelection();
}

document.addEventListener("contextmenu", (e) => e.preventDefault());

// Block toolbar events from triggering selection redraw or double-click confirm.
toolbar.addEventListener("mousedown", (e) => {
  e.stopPropagation();
  if (e.button === 2) {
    e.preventDefault();
    cancel();
  }
});
toolbar.addEventListener("dblclick", (e) => e.stopPropagation());
toolbar.addEventListener("click", (e) => {
  e.stopPropagation();
  if (isSubmitting) return;
  const btn = e.target.closest("button[data-action]");
  if (!btn) return;
  const action = btn.dataset.action;
  if (action === "cancel") {
    cancel();
  } else {
    submitCapture(action);
  }
});

for (const handle of handles) {
  handle.addEventListener("mousedown", (e) => {
    e.stopPropagation();
    if (isSubmitting) return;
    if (e.button === 2) {
      e.preventDefault();
      cancel();
      return;
    }
    if (e.button !== 0 || overlayState !== "adjusting" || !rect) return;
    drag = {
      kind: "resize",
      dir: handle.dataset.dir,
      origin: { ...rect },
    };
  });
  handle.addEventListener("click", (e) => e.stopPropagation());
  handle.addEventListener("dblclick", (e) => e.stopPropagation());
}

selection.addEventListener("mousedown", (e) => {
  if (overlayState !== "adjusting" || !rect) return;
  e.stopPropagation();
  if (isSubmitting) return;
  if (e.button === 2) {
    e.preventDefault();
    cancel();
    return;
  }
  if (e.button !== 0) return;
  drag = {
    kind: "move",
    startX: clamp(e.clientX, 0, window.innerWidth),
    startY: clamp(e.clientY, 0, window.innerHeight),
    origin: { ...rect },
  };
});

selection.addEventListener("dblclick", (e) => {
  e.stopPropagation();
  if (overlayState === "adjusting" && !isSubmitting) {
    submitCapture(defaultAction);
  }
});

window.addEventListener("keydown", (e) => {
  if (isSubmitting) return;
  if (e.key === "Escape") {
    e.preventDefault();
    cancel();
  } else if (e.key === "Enter" && overlayState === "adjusting") {
    e.preventDefault();
    submitCapture(defaultAction);
  }
});

window.addEventListener("mousedown", (e) => {
  if (isSubmitting) return;
  if (e.button === 2) {
    e.preventDefault();
    cancel();
    return;
  }
  if (e.button !== 0) return;
  startDrawing(e.clientX, e.clientY);
});

window.addEventListener("mousemove", (e) => {
  if (!drag || isSubmitting) return;
  applyDrag(e.clientX, e.clientY);
});

window.addEventListener("mouseup", async (e) => {
  if (!drag || e.button !== 0 || isSubmitting) return;
  const activeDrag = drag;
  applyDrag(e.clientX, e.clientY);
  drag = null;

  if (activeDrag.kind !== "draw") {
    return;
  }

  const valid = rect && rect.width >= MIN_SELECTION_PX && rect.height >= MIN_SELECTION_PX;
  if (!confirmBeforeCapture) {
    if (!valid) {
      await cancel();
      return;
    }
    await submitCapture(defaultAction);
    return;
  }

  if (valid) {
    previousRect = null;
    overlayState = "adjusting";
    renderSelection();
  } else if (previousRect) {
    rect = previousRect;
    previousRect = null;
    overlayState = "adjusting";
    renderSelection();
  } else {
    resetUi();
  }
});

listen("capture-ready", (event) => loadCapture(event.payload));
loadCapture();
