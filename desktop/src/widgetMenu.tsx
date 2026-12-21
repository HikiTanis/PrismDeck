import { useEffect, useRef, useState, type MouseEvent } from "react";
import { createPortal } from "react-dom";
import { invoke, isTauri } from "@tauri-apps/api/core";
import type { Gateway } from "./types";

const layouts = {
  orb: { dial: "玻璃表盘", pill: "横向胶囊", tile: "数字方块" },
  popover: { full: "完整面板", trend: "实时曲线", mini: "迷你速览" },
};
type Kind = keyof typeof layouts;
type Entry = { text: string; run: () => void; checked?: boolean } | null;

// A native popup can extend beyond the small transparent widget window.
// Reuse one menu per webview instead of registering callbacks on every click.
async function makeMenu(entries: Entry[], run: (index: number) => void) {
  const { Menu, CheckMenuItem } = await import("@tauri-apps/api/menu");
  const checks = new Map<number, Awaited<ReturnType<typeof CheckMenuItem.new>>>();
  const items = await Promise.all(entries.map(async (entry, i) => {
    if (!entry) return { item: "Separator" as const };
    const options = { text: entry.text, action: () => run(i) };
    if (entry.checked === undefined) return options;
    const check = await CheckMenuItem.new({ ...options, checked: entry.checked });
    checks.set(i, check);
    return check;
  }));
  const menu = await Menu.new({ items });
  return {
    async show(current: Entry[]) {
      await Promise.all([...checks].map(([i, item]) => item.setChecked(!!current[i]?.checked)));
      await menu.popup();
    },
    close() {
      for (const check of checks.values()) void check.close();
      void menu.close();
    },
  };
}

export function useWidgetMenu(kind: Kind, api: Gateway, pin?: { pinned: boolean; toggle: () => void }) {
  const key = "prism.layout." + kind;
  const choices = layouts[kind];
  const initial = Object.keys(choices)[0];
  const [layout, setLayout] = useState(() => {
    const saved = localStorage.getItem(key);
    return saved && Object.hasOwn(choices, saved) ? saved : initial;
  });
  const [popup, setPopup] = useState<{ x: number; y: number } | null>(null);
  const native = useRef<ReturnType<typeof makeMenu> | null>(null);
  const previous = useRef(initial);
  useEffect(() => {
    if (previous.current === layout) return;
    previous.current = layout;
    if (isTauri()) void invoke("resize_widget", { layout }).catch(() => {
      // Keep the controls reachable if the OS refused to resize the window.
      setLayout(initial);
      localStorage.removeItem(key);
    });
  }, [initial, key, layout]);

  const entries: Entry[] = Object.entries(choices).map(([id, text]) => ({
    text, checked: layout === id,
    run: () => {
      setLayout(id);
      localStorage.setItem(key, id);
    },
  }));
  entries.push(null, pin
    ? { text: "固定浮窗", checked: pin.pinned, run: pin.toggle }
    : { text: "展开实时浮窗", run: () => void api.togglePopover?.() },
    { text: "实时驾驶舱", run: () => void api.openPage?.("cockpit") },
    { text: "用量历史", run: () => void api.openPage?.("history") },
    { text: "全部对话", run: () => void api.openPage?.("manage") },
    null,
    kind === "orb"
      ? { text: "隐藏悬浮球", run: () => void api.toggleOrb?.() }
      : { text: "收起浮窗", run: () => void api.togglePopover?.() },
  );
  const current = useRef(entries);
  current.current = entries;
  useEffect(() => () => {
    void native.current?.then(m => m.close(), () => {});
    native.current = null;
  }, []);

  async function open(e: MouseEvent) {
    e.preventDefault();
    e.stopPropagation();
    const { clientX: x, clientY: y } = e;
    if (isTauri()) {
      try {
        native.current ??= makeMenu(entries, i => current.current[i]?.run());
        await (await native.current).show(current.current);
        return;
      } catch {
        // Browser preview and platforms without native menu support.
      }
    }
    setPopup({ x, y });
  }

  useEffect(() => {
    if (!popup) return;
    const close = () => setPopup(null);
    const escape = (e: KeyboardEvent) => { if (e.key === "Escape") close(); };
    window.addEventListener("blur", close);
    window.addEventListener("keydown", escape);
    return () => {
      window.removeEventListener("blur", close);
      window.removeEventListener("keydown", escape);
    };
  }, [popup]);
  const menu = popup && createPortal(
    <div className="widget-dismiss" onPointerDown={() => setPopup(null)} onContextMenu={e => e.preventDefault()}>
      <div className="widget-options" role="menu" aria-label="悬浮窗菜单"
        style={{ left: Math.max(0, Math.min(popup.x, innerWidth - 166)), top: Math.max(0, Math.min(popup.y, innerHeight - 292)) }}
        onPointerDown={e => e.stopPropagation()}>
        {entries.map((entry, i) => entry ?
          <button type="button" key={entry.text} autoFocus={i === 0}
            role={entry.checked === undefined ? "menuitem" : "menuitemcheckbox"}
            aria-checked={entry.checked}
            onClick={() => { setPopup(null); entry.run(); }}>
            <span aria-hidden="true">{entry.checked ? "✓" : ""}</span>{entry.text}
          </button> : <hr key={i} />)}
      </div>
    </div>, document.body,
  );
  return { layout, open, menu };
}
