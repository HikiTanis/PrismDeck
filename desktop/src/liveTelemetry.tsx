import { createContext, useEffect, useState, type ReactNode } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { demoGateway } from "./demo";
import type { Gateway, LiveSpeedState, LiveTickPoint } from "./types";

// A Tauri listener can finish registering after React has unmounted its view.
export function onNativeEvent<T>(
  name: string,
  receive: (payload: T) => void,
  onReady?: () => void,
  enabled = true,
) {
  let active = true;
  let off: (() => void) | undefined;
  if (enabled && isTauri()) {
    void listen<T>(name, (event) => {
      if (active) receive(event.payload);
    })
      .then((unsubscribe) => {
        if (!active) return unsubscribe();
        off = unsubscribe;
        onReady?.();
      })
      .catch(() => {
        if (active) onReady?.();
      });
  } else {
    onReady?.();
  }
  return () => {
    active = false;
    off?.();
  };
}

const visibilityListeners = new Set<() => void>();
let nativeShown = true;
let stopWatching: (() => void) | undefined;

function startWatchingVisibility() {
  let active = true;
  let revision = 0;
  const notify = () => visibilityListeners.forEach((fn) => fn());
  document.addEventListener("visibilitychange", notify);
  const native = isTauri();
  nativeShown = !native;
  const off = native
    ? onNativeEvent<boolean>(
        "prism://window-visible",
        (shown) => {
          revision++;
          nativeShown = shown;
          notify();
        },
        () => {
          const beforeRead = revision;
          void getCurrentWindow()
            .isVisible()
            .catch(() => true)
            .then((shown) => {
              if (active && beforeRead === revision) {
                nativeShown = shown;
                notify();
              }
            });
        },
      )
    : undefined;
  return () => {
    active = false;
    document.removeEventListener("visibilitychange", notify);
    off?.();
  };
}

export function whileVisible(start: () => () => void) {
  let stop: (() => void) | undefined;
  function visibilityChanged() {
    if (document.hidden || !nativeShown) {
      stop?.();
      stop = undefined;
    } else if (!stop) {
      stop = start();
    }
  }
  if (!visibilityListeners.size) stopWatching = startWatchingVisibility();
  visibilityListeners.add(visibilityChanged);
  visibilityChanged();
  return () => {
    visibilityListeners.delete(visibilityChanged);
    stop?.();
    if (!visibilityListeners.size) stopWatching?.();
  };
}

export function readGlassSliders(): { alpha: number; rim: number } {
  try {
    const a = Number(localStorage.getItem("prism.glassAlpha"));
    const r = Number(localStorage.getItem("prism.glassRim"));
    return {
      alpha: Number.isFinite(a) && a >= 40 && a <= 160 ? a : 100,
      rim: Number.isFinite(r) && r >= 40 && r <= 160 ? r : 100,
    };
  } catch {
    return { alpha: 100, rim: 100 };
  }
}

/** Updates only CSS custom properties — never triggers OS Acrylic clear/rebuild while dragging. */
export function applyGlassSliders(alpha: number, rim: number, persist = false) {
  const root = document.documentElement;
  const clampedAlpha = Math.max(40, Math.min(160, Math.round(alpha)));
  const clampedRim = Math.max(40, Math.min(160, Math.round(rim)));
  root.style.setProperty("--glass-alpha-scale", String(clampedAlpha / 100));
  root.style.setProperty("--glass-rim-scale", String(clampedRim / 100));
  if (persist) {
    try {
      localStorage.setItem("prism.glassAlpha", String(clampedAlpha));
      localStorage.setItem("prism.glassRim", String(clampedRim));
    } catch {
      /* Ignore storage failure. */
    }
  }
}

export function useWidgetAppearance(mode: "hud-mode" | "popover-mode") {
  useEffect(() => {
    const root = document.documentElement;
    const media = window.matchMedia?.("(prefers-color-scheme: dark)");
    const apply = () => {
      const theme = localStorage.getItem("prism.theme") || "system";
      root.dataset.theme =
        theme === "dark" || (theme === "system" && media?.matches)
          ? "dark"
          : "light";
      root.dataset.glass = localStorage.getItem("prism.glass") || "liquid";
      const { alpha, rim } = readGlassSliders();
      applyGlassSliders(alpha, rim, false);
    };
    root.classList.add(mode);
    if (isTauri()) root.classList.add("native-glass");
    apply();
    media?.addEventListener("change", apply);
    const onStorage = (e: StorageEvent) => {
      if (e.key === "prism.glassAlpha" || e.key === "prism.glassRim") apply();
    };
    window.addEventListener("storage", onStorage);
    const off = onNativeEvent("prism://appearance-changed", apply);
    return () => {
      off();
      window.removeEventListener("storage", onStorage);
      media?.removeEventListener("change", apply);
      root.classList.remove(mode, "native-glass");
    };
  }, [mode]);
}

// Summary/history reads can walk large catalogs. Only run one at a time, and
// schedule the next read after completion while the widget is on screen.
export function useWidgetSummary<T>(read: (() => Promise<T>) | undefined) {
  const [value, setValue] = useState<T | null>(null);
  useEffect(() => {
    if (!read) return;
    return whileVisible(() => {
      let active = true;
      let revision = 0;
      let timer: ReturnType<typeof setTimeout>;
      setValue(null);
      const readResource = read;
      const off = onNativeEvent("prism://live-series-cleared", () => {
        revision++;
        setValue(null);
      });
      async function refresh() {
        const beforeRead = revision;
        try {
          const result = await readResource();
          if (active && beforeRead === revision) setValue(result);
        } catch {
          // Keep the last summary while the data source recovers.
        } finally {
          if (active) timer = setTimeout(refresh, 60_000);
        }
      }
      void refresh();
      return () => {
        active = false;
        off();
        clearTimeout(timer);
      };
    });
  }, [read]);
  return value;
}

const LIVE_RATE_TIMEOUT_MS = 4500;

export function useLiveTelemetry(api: Gateway) {
  const [sample, setSample] = useState<{
    api: Gateway;
    live: LiveSpeedState;
  } | null>(null);
  useEffect(() => {
    return whileVisible(() => {
      let active = true;
      let revision = 0;
      setSample(null);
      let lastPush = Date.now();
      let lastRead = 0;
      let pendingRead: number | undefined;
      let current: LiveSpeedState | null = null;
      const accept = (live: LiveSpeedState) => {
        if (!active) return;
        // Both local and SSE positive rates have a heartbeat (1s / 2s).
        // A cached snapshot is not evidence of new tokens after suspend.
        if (api !== demoGateway && live.active && (live.outputTokPerSec ?? 0) > 0 &&
            Date.now() - live.updatedAtMs >= LIVE_RATE_TIMEOUT_MS) {
          live = { ...live, active: false, outputTokPerSec: 0, speedProvenance: "unavailable",
            generatingCount: 0, toolCount: 0, activeTool: null, agentRates: {}, note: "等待新的速度样本" };
        }
        if (current && !current.active && !live.active &&
            current.updatedAtMs === live.updatedAtMs && current.note === live.note) return;
        current = live;
        setSample({ api, live });
      };
      function read() {
        if (!api.getLiveState) return;
        // Allow slow IPC to finish without superseding every response. A lost
        // request must still be retryable after the desktop wakes up.
        if (pendingRead !== undefined && Date.now() - lastRead < 10000) return;
        lastRead = Date.now();
        const request = ++revision;
        pendingRead = request;
        void api.getLiveState().then(live => {
          if (active && revision === request) accept(live);
        }).catch(() => {}).finally(() => {
          if (pendingRead === request) pendingRead = undefined;
        });
      }
      const off = onNativeEvent<LiveSpeedState>(
        "prism://live-update",
        (live) => {
          revision++;
          pendingRead = undefined;
          lastPush = Date.now();
          accept(live);
        },
        read,
        api !== demoGateway,
      );
      // Only recover from a quiet event channel. Never query history or scan files.
      const timer = isTauri() && api !== demoGateway ? window.setInterval(() => {
        const now = Date.now();
        if (current?.active && now - current.updatedAtMs >= LIVE_RATE_TIMEOUT_MS && (current.outputTokPerSec ?? 0) > 0)
          accept(current);
        if (now - lastPush >= 2500 && now - lastRead >= (current?.active ? 2000 : 5000)) read();
      }, 500) : undefined;
      return () => {
        active = false;
        window.clearInterval(timer);
        off();
      };
    });
  }, [api]);
  return sample?.api === api ? sample.live : null;
}

export const CurrentLive = createContext<LiveSpeedState | null>(null);

// Only the cockpit hero and title bar consume this context. A token update
// should never render the session list, history, or an open transcript.
export function LiveProvider({
  api,
  children,
}: {
  api: Gateway;
  children: ReactNode;
}) {
  return (
    <CurrentLive.Provider value={useLiveTelemetry(api)}>
      {children}
    </CurrentLive.Provider>
  );
}

export function measuredRate(live?: LiveSpeedState | null) {
  const rate = live?.outputTokPerSec;
  return live?.active &&
    live.speedProvenance !== "unavailable" &&
    typeof rate === "number" &&
    Number.isFinite(rate) &&
    rate >= 0
    ? rate
    : null;
}

export function formatLiveRate(live?: LiveSpeedState | null) {
  const rate = measuredRate(live);
  if (rate === null) return null;
  return (live?.speedProvenance === "estimated" ? "≈" : "") + rate.toFixed(1);
}

export function formatWidgetRate(live?: LiveSpeedState | null) {
  const rate = formatLiveRate(live);
  if (rate !== null || !live) return rate;
  if (!live.active || (live.toolCount && !live.generatingCount)) return "0";
  return null;
}

export function useLiveSeries(api: Gateway) {
  const [series, setSeries] = useState<LiveTickPoint[]>([]);
  useEffect(
    () =>
      whileVisible(() => {
        let active = true;
        let cleared = false;
        let pending: LiveTickPoint[] | null = [];
        setSeries([]);
        const offClear = onNativeEvent("prism://live-series-cleared", () => {
          cleared = true;
          pending = null;
          setSeries([]);
        });
        const off = onNativeEvent<LiveTickPoint>(
          "prism://live-tick",
          (point) => {
            if (pending) pending = [...pending.slice(-299), point];
            setSeries((old) => [...old.slice(-299), point]);
          },
          () => {
            void api
              .getLiveSeries?.()
              .then((history) => {
                if (!active || cleared) return;
                const last = history.at(-1)?.timestampMs ?? 0;
                const newPoints =
                  pending?.filter((p) => p.timestampMs > last) ?? [];
                setSeries([...history, ...newPoints].slice(-300));
              })
              .catch(() => {})
              .finally(() => {
                pending = null;
              });
          },
        );
        return () => {
          active = false;
          off();
          offClear();
        };
      }),
    [api],
  );
  return series;
}
