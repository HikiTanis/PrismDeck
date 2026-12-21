import { useWindowDrag } from "./useWindowDrag";
import { isTauri } from "@tauri-apps/api/core";
import { gateway } from "./gateway";
import { demoGateway } from "./demo";
import {
  formatWidgetRate,
  measuredRate,
  useLiveTelemetry,
  useWidgetAppearance,
} from "./liveTelemetry";
import { provenanceLabel, providerNames, type Provider } from "./types";
import { useWidgetMenu } from "./widgetMenu";

function polar(cx: number, cy: number, r: number, deg: number) {
  const rad = (deg * Math.PI) / 180;
  return { x: cx + Math.cos(rad) * r, y: cy + Math.sin(rad) * r };
}

function arcPath(cx: number, cy: number, r: number, startDeg: number, endDeg: number) {
  const s = polar(cx, cy, r, startDeg);
  const e = polar(cx, cy, r, endDeg);
  const largeArc = endDeg - startDeg > 180 ? 1 : 0;
  return `M ${s.x.toFixed(2)} ${s.y.toFixed(2)} A ${r} ${r} 0 ${largeArc} 1 ${e.x.toFixed(2)} ${e.y.toFixed(2)}`;
}

/**
 * Sculpted Apple iOS 26 Liquid Glass Speedometer Orb (`#orb`)
 * Multi-layer prismatic optical rim, convex meniscus reflection, bottom caustic bounce,
 * watchmaker graduated dial + glowing sweep arc (zero idle animation).
 * Clicking seamlessly morphs into the Popover (mutually exclusive).
 */
export function OrbHudView() {
  const api = isTauri() ? gateway : demoGateway;
  useWidgetAppearance("hud-mode");
  const live = useLiveTelemetry(api);
  const drag = useWindowDrag(() => void api.togglePopover?.());
  const { layout, menu, open } = useWidgetMenu("orb", api);
  const speed = measuredRate(live);
  const active = Boolean(live?.active);
  const speedRatio = active && speed != null ? Math.min(1, Math.max(0, speed / 140)) : 0;

  const startDeg = -218;
  const sweepDeg = 256;
  const totalTicks = 37;
  const litTicks = active ? Math.round(speedRatio * totalTicks) : 0;
  const arcEndDeg = startDeg + Math.max(8, speedRatio * sweepDeg);
  const tip = polar(50, 50, 39.5, arcEndDeg);

  const genCount = active
    ? Math.max(live?.generatingCount ?? 0, live?.activeTool ? 0 : live?.toolCount ? 0 : 1)
    : 0;
  const toolCount = active
    ? Math.max(live?.toolCount ?? 0, live?.activeTool ? 1 : 0)
    : 0;
  const stateTone = !active
    ? "idle"
    : genCount > 0
      ? "gen"
      : toolCount > 0
        ? "tool"
        : "gen";
  const statusLabel = !active
    ? "空闲"
    : genCount > 1
      ? `${genCount} 并发`
      : genCount > 0
        ? "生成中"
        : toolCount > 0
          ? toolCount > 1
            ? `${toolCount} 工具`
            : "工具"
          : "运行中";

  const formattedRate = formatWidgetRate(live);
  const compactNum = (formattedRate?.length ?? 0) >= 5;
  const title = `单击展开实时浮窗 · 右键切换样式 · 按住拖动 · ${provenanceLabel(live?.speedProvenance ?? "unavailable", "zh")}`;
  const source = active && live?.provider ? providerNames[live.provider as Provider] || live.provider : "PrismDeck";

  return (
    <div className="orb-stage" onContextMenu={open}>
      {menu}
      {layout !== "dial" ? (
        <div className={`orb-readout widget-glass orb-${layout} tone-${stateTone} num`} {...drag}
          title={title} onDoubleClick={() => void api.openPage?.("cockpit")}>
          <div className="orb-reading">
            <strong className={compactNum ? "is-compact" : ""}>{formattedRate ?? "—"}</strong>
            <small>tok/s</small>
          </div>
          {layout === "pill" ? (
            <div className="orb-readout-info">
              <strong>{source}</strong>
              <small><i />{statusLabel}</small>
            </div>
          ) : (
            <div className="orb-meter" aria-hidden="true">
              {Array.from({ length: 10 }, (_, i) => (
                <i key={i} className={i < Math.ceil(speedRatio * 10) ? "lit" : ""} />
              ))}
            </div>
          )}
        </div>
      ) : <div
        className={`liquid-orb tone-${stateTone} ${active ? "active" : ""}`}
        {...drag}
        title={title}
        onDoubleClick={() => void api.openPage?.("cockpit")}
      >
        <div className="orb-prism-rim" aria-hidden="true" />
        <svg className="orb-ticks" viewBox="0 0 100 100" aria-hidden="true">
          <defs>
            <linearGradient id="orbGrad" x1="8%" y1="92%" x2="92%" y2="8%">
              <stop offset="0%" stopColor="var(--widget-aqua)" />
              <stop offset="45%" stopColor="#00c3d9" />
              <stop offset="78%" stopColor="#0a9aff" />
              <stop offset="100%" stopColor="var(--widget-blue)" />
            </linearGradient>
            <linearGradient id="orbToolGrad" x1="8%" y1="92%" x2="92%" y2="8%">
              <stop offset="0%" stopColor="#f59e0b" />
              <stop offset="100%" stopColor="#fb923c" />
            </linearGradient>
          </defs>

          {/* Subtle recessed dial track */}
          <path
            d={arcPath(50, 50, 39.5, startDeg, startDeg + sweepDeg)}
            fill="none"
            stroke="currentColor"
            strokeOpacity="0.11"
            strokeWidth="2.1"
            strokeLinecap="round"
          />

          {/* Precision graduated watchmaker ticks */}
          {Array.from({ length: totalTicks }, (_, i) => {
            const angle = startDeg + (i / (totalTicks - 1)) * sweepDeg;
            const major = i % 6 === 0;
            const p1 = polar(50, 50, major ? 34.4 : 36.2, angle);
            const p2 = polar(50, 50, 42.4, angle);
            const lit = active && i < litTicks;
            return (
              <line
                key={i}
                x1={p1.x}
                y1={p1.y}
                x2={p2.x}
                y2={p2.y}
                stroke={
                  lit
                    ? stateTone === "tool"
                      ? "url(#orbToolGrad)"
                      : "url(#orbGrad)"
                    : "currentColor"
                }
                strokeOpacity={lit ? 0.96 : 0.22}
                strokeWidth={lit ? 2.15 : 1.5}
                strokeLinecap="round"
              />
            );
          })}

          {/* Luminous sweeping speed arc + glowing tip pearl when active */}
          {active && speedRatio > 0.01 && (
            <>
              <path
                d={arcPath(50, 50, 39.5, startDeg, arcEndDeg)}
                fill="none"
                stroke={stateTone === "tool" ? "url(#orbToolGrad)" : "url(#orbGrad)"}
                strokeWidth="1.95"
                strokeLinecap="round"
                opacity="0.92"
              />
              <circle
                cx={tip.x}
                cy={tip.y}
                r="2.4"
                fill="#ffffff"
                stroke={stateTone === "tool" ? "#f59e0b" : "var(--widget-blue)"}
                strokeWidth="1.65"
              />
            </>
          )}
        </svg>

        <div className="orb-lens-inner" aria-hidden="true" />
        <div className="orb-core num">
          <div className={`orb-num-row ${formattedRate ? "" : "is-idle"}`}>
            <strong className={`orb-num ${compactNum ? "is-compact" : ""}`}>
              {formattedRate ?? "—"}
            </strong>
          </div>
          <span className="orb-unit">tok/s</span>
          <span className={`orb-status orb-status-${stateTone}`}>
            <i className="orb-dot" aria-hidden="true" />
            {statusLabel}
          </span>
        </div>
      </div>}
    </div>
  );
}
