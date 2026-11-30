import { getCurrentWebview } from "@tauri-apps/api/webview";

/** The zoom steps ⌘+ and ⌘− move through, as browsers do. */
const LEVELS = [0.5, 0.67, 0.75, 0.8, 0.9, 1, 1.1, 1.25, 1.5, 1.75, 2];
const STORAGE_KEY = "zoom";

function saved(): number {
  try {
    const level = Number(localStorage.getItem(STORAGE_KEY));
    return LEVELS.includes(level) ? level : 1;
  } catch {
    return 1;
  }
}

let current = saved();

function apply(level: number) {
  current = level;
  try {
    localStorage.setItem(STORAGE_KEY, String(level));
  } catch {
    // Remembering the zoom is a convenience only.
  }
  if ("__TAURI_INTERNALS__" in window && !("__mock" in window)) {
    getCurrentWebview().setZoom(level).catch(() => {});
  } else {
    // A plain browser during development, with the mock backend.
    document.documentElement.style.zoom = String(level);
  }
}

/** Zooms one step in (1) or out (-1), or back to actual size (0). */
export function zoom(step: -1 | 0 | 1) {
  if (step === 0) return apply(1);
  const at = LEVELS.indexOf(current);
  apply(LEVELS[Math.min(LEVELS.length - 1, Math.max(0, at + step))]);
}

/** Puts back the zoom from last time. */
export function restoreZoom() {
  if (current !== 1) apply(current);
}
