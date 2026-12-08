import { useEffect, useRef, type MouseEvent, type PointerEvent } from "react";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";

const INTERACTIVE_SELECTOR =
  "button,input,select,a,textarea,[role=button],[data-no-drag]";

function beginDraggingUiFreeze() {
  document.documentElement.classList.add("is-dragging");
  const clear = () => {
    document.documentElement.classList.remove("is-dragging");
    window.removeEventListener("mouseup", clear, true);
    window.removeEventListener("blur", clear);
  };
  window.addEventListener("mouseup", clear, true);
  window.addEventListener("blur", clear);
}

function triggerNativeWidgetDrag() {
  if (!isTauri()) return;
  beginDraggingUiFreeze();
  void invoke("start_widget_drag").catch(() => {
    document.documentElement.classList.remove("is-dragging");
    void getCurrentWindow().startDragging().catch(() => {});
  });
}

function isInteractiveOrScrollbar(target: EventTarget | null, host: HTMLElement, clientX: number, clientY: number) {
  if (target instanceof Element && target.closest(INTERACTIVE_SELECTOR)) {
    return true;
  }
  const rect = host.getBoundingClientRect();
  if (host.scrollHeight > host.clientHeight && clientX >= rect.left + host.clientWidth) {
    return true;
  }
  if (host.scrollWidth > host.clientWidth && clientY >= rect.top + host.clientHeight) {
    return true;
  }
  return false;
}

/**
 * Immediate native drag for frameless floating panels (Popover, Mini HUD).
 * Uses PrismDeck's DwmFlush-locked Win32 `start_widget_drag` on Windows
 * (zero 15.6ms sleep stutter, zero cross-thread UI blocking) and Tauri `startDragging()` on macOS/Linux.
 */
export function useImmediateWindowDrag() {
  useEffect(() => {
    if (!isTauri()) return;
    let active = true;
    let off: (() => void) | undefined;
    void listen("prism://drag-ended", () => {
      document.documentElement.classList.remove("is-dragging");
    })
      .then((unlisten) => {
        if (!active) unlisten();
        else off = unlisten;
      })
      .catch(() => {});
    return () => {
      active = false;
      off?.();
      document.documentElement.classList.remove("is-dragging");
    };
  }, []);

  return {
    onMouseDown(e: MouseEvent<HTMLElement>) {
      if (e.button !== 0 || e.detail > 1) return;
      if (isInteractiveOrScrollbar(e.target, e.currentTarget, e.clientX, e.clientY)) {
        return;
      }
      e.preventDefault();
      triggerNativeWidgetDrag();
    },
  };
}

/**
 * Distinguishes click/tap from drag on compact floating widgets like the Orb HUD
 * without holding DOM pointer capture.
 */
export function useWindowDrag(onTap?: () => void) {
  const cleanupRef = useRef<(() => void) | null>(null);
  return {
    onPointerDown(e: PointerEvent<HTMLElement>) {
      if (!e.isPrimary || e.button !== 0) return;
      if (isInteractiveOrScrollbar(e.target, e.currentTarget, e.clientX, e.clientY)) {
        return;
      }
      e.preventDefault();
      cleanupRef.current?.();
      const pointerId = e.pointerId;
      const startX = e.screenX;
      const startY = e.screenY;
      let dragged = false;

      const finish = () => {
        window.removeEventListener("pointermove", onMove, true);
        window.removeEventListener("pointerup", onUp, true);
        window.removeEventListener("pointercancel", onCancel, true);
        cleanupRef.current = null;
      };
      const onMove = (ev: globalThis.PointerEvent) => {
        if (ev.pointerId !== pointerId || dragged) return;
        if (Math.hypot(startX - ev.screenX, startY - ev.screenY) < 4) return;
        dragged = true;
        finish();
        triggerNativeWidgetDrag();
      };
      const onUp = (ev: globalThis.PointerEvent) => {
        if (ev.pointerId !== pointerId) return;
        finish();
        if (!dragged) onTap?.();
      };
      const onCancel = (ev: globalThis.PointerEvent) => {
        if (ev.pointerId !== pointerId) return;
        finish();
      };

      window.addEventListener("pointermove", onMove, true);
      window.addEventListener("pointerup", onUp, true);
      window.addEventListener("pointercancel", onCancel, true);
      cleanupRef.current = finish;
    },
  };
}
