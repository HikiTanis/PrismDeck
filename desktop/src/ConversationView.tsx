import { useEffect, useMemo, useRef, useState } from "react";
import { defaultRangeExtractor, useVirtualizer } from "@tanstack/react-virtual";
import type {
  Language,
  Preview,
  Provider,
  SessionTelemetrySummary,
} from "./types";
import {
  formatTokens,
  formatUsd,
  provenanceLabel,
  providerNames,
} from "./types";
import { Button } from "./components/ui";
import { MarkdownText } from "./components/MarkdownText";

export function ConversationView({
  initial,
  loadPage,
  lang,
  provider,
  telemetry,
  sessionTitle,
}: {
  initial: Preview;
  loadPage: (offset: number) => Promise<Preview>;
  lang: Language;
  provider: Provider;
  telemetry?: SessionTelemetrySummary | null;
  sessionTitle?: string;
}) {
  const t = (zh: string, en: string) => (lang === "zh" ? zh : en);
  const scroll = useRef<HTMLDivElement>(null);
  // Later pages may repeat the full navigation index. Keep only their messages.
  const pages = useRef(new Map([[0, initial.messages]]));
  const pending = useRef(new Set<number>());
  const alive = useRef(true);
  const [version, redraw] = useState(0);
  const [error, setError] = useState("");
  const [hover, setHover] = useState<number | null>(null);
  const [copiedMd, setCopiedMd] = useState(false);
  const [hoverPosition, setHoverPosition] = useState({ left: 20, bottom: 62 });
  const showPreview = (index: number, button: HTMLElement) => {
    const reader = button
      .closest(".conversation-reader")!
      .getBoundingClientRect();
    const bounds = button.getBoundingClientRect();
    setHoverPosition({
      left: Math.max(
        12,
        Math.min(
          bounds.left - reader.left,
          reader.width - Math.min(420, reader.width - 40) - 12,
        ),
      ),
      bottom: reader.bottom - bounds.top + 8,
    });
    setHover(index);
  };
  const [jump, setJump] = useState<number | null>(null);
  const navigation = useMemo(() => {
    if (initial.navigation) return initial.navigation;
    const result: NonNullable<Preview["navigation"]> = [];
    let answer = "";
    for (let i = initial.messages.length - 1; i >= 0; i--) {
      const m = initial.messages[i];
      if (m.role === "assistant") answer = m.text.slice(0, 300);
      if (m.role === "user") {
        result.push({ index: i, number: i + 1, question: m.text.slice(0, 180), answer });
      }
    }
    return result.reverse();
  }, [initial]);
  const virtual = useVirtualizer({
    count: initial.total,
    getScrollElement: () => scroll.current,
    estimateSize: () => 240,
    scrollPaddingStart: 20,
    overscan: 4,
    initialRect: { width: 900, height: 600 },
  });
  const rows = virtual.getVirtualItems();
  const start = rows[0]?.index ?? 0,
    end = rows.at(-1)?.index ?? 0;
  const activeIndex =
    rows.find((r) => r.end > (virtual.scrollOffset ?? 0) + 1)?.index ?? 0;
  // The navigation index follows transcript order. Locate the last question
  // at or before the viewport without cloning or reversing the index.
  let lo = 0, hi = navigation.length;
  while (lo < hi) {
    const mid = (lo + hi) >>> 1;
    if (navigation[mid].index <= activeIndex) lo = mid + 1;
    else hi = mid;
  }
  const active = navigation[lo - 1]?.index;
  // The question rail can have thousands of controls even though the transcript
  // renders only a handful of messages. Keep tab focus and both ends reachable.
  const rail = useRef<HTMLElement>(null);
  const [focused, setFocused] = useState<number | null>(null);
  const longRail = navigation.length > 96;
  const step = 29 + String(navigation.at(-1)?.number ?? 0).length * 8;
  const questions = useVirtualizer({
    enabled: longRail,
    useFlushSync: false,
    horizontal: true,
    count: navigation.length,
    getScrollElement: () => rail.current,
    estimateSize: () => step,
    initialRect: { width: 900, height: 28 },
    overscan: 6,
    rangeExtractor: (range) => {
      const indices = new Set(defaultRangeExtractor(range));
      indices.add(0);
      indices.add(range.count - 1);
      if (focused !== null) indices.add(focused);
      return [...indices].sort((a, b) => a - b);
    },
  });
  useEffect(() => {
    if (!longRail || !lo) return;
    const frame = requestAnimationFrame(() => {
      if (!rail.current?.matches(":hover, :focus-within"))
        questions.scrollToIndex(lo - 1, { align: "auto" });
    });
    return () => cancelAnimationFrame(frame);
  }, [lo, longRail, questions]);
  const viewport = useRef({ start, end });
  viewport.current = { start, end };
  const loader = useRef(loadPage);
  loader.current = loadPage;
  const ensure = useRef<(offset: number) => void>(() => {});
  ensure.current = (offset) => {
    if (
      offset < 0 ||
      offset >= initial.total ||
      pages.current.has(offset) ||
      pending.current.has(offset) ||
      pending.current.size >= 2
    )
      return;
    pending.current.add(offset);
    void loader
      .current(offset)
      .then((page) => {
        if (!alive.current) return;
        if (
          page.total !== initial.total ||
          (initial.revision && page.revision !== initial.revision)
        ) {
          setError(
            t(
              "会话已更新，请关闭后重新打开以查看最新内容。",
              "Conversation changed. Reopen it to see the latest messages.",
            ),
          );
          return;
        }
        pages.current.set(offset, page.messages);
        const { start, end } = viewport.current;
        while (pages.current.size > 16) {
          const victim = [...pages.current.keys()].find(
            (k) => k !== 0 && k !== offset && (k + 20 <= start || k > end),
          );
          if (victim === undefined) break;
          pages.current.delete(victim);
        }
      })
      .catch((e) => {
        if (alive.current) setError(String(e));
      })
      .finally(() => {
        pending.current.delete(offset);
        if (alive.current) redraw((n) => n + 1);
      });
  };
  useEffect(() => {
    alive.current = true;
    return () => {
      alive.current = false;
    };
  }, []);
  useEffect(() => {
    if (error) return;
    // A jump made while both slots are busy takes priority on the next completion.
    if (jump !== null) ensure.current(Math.floor(jump / 20) * 20);
    // The virtualizer already overscans. Prefetch only near a page boundary.
    for (let page = Math.floor(start / 20) * 20; page <= end + 4; page += 20)
      ensure.current(page);
  }, [start, end, error, version, jump]);
  useEffect(() => {
    if (jump === null || !pages.current.has(Math.floor(jump / 20) * 20)) return;
    let frame = 0,
      attempts = 0;
    const settle = () => {
      const target = document
        .getElementById(`message-${jump}`)
        ?.getBoundingClientRect();
      const viewport = scroll.current?.getBoundingClientRect();
      if (target && viewport && viewport.height > 0 && target.height > 0) {
        const delta = target.top - viewport.top - 20;
        if (Math.abs(delta) > 1)
          virtual.scrollToOffset((scroll.current?.scrollTop ?? 0) + delta);
      }
      if (++attempts < 4) frame = requestAnimationFrame(settle);
    };
    frame = requestAnimationFrame(() => {
      virtual.scrollToIndex(jump, { align: "start" });
      frame = requestAnimationFrame(settle);
    });
    return () => cancelAnimationFrame(frame);
  }, [jump, version, virtual]);

  function copyLoadedAsMarkdown() {
    const loaded: string[] = [];
    if (sessionTitle) loaded.push(`# ${sessionTitle}\n`);
    const keys = [...pages.current.keys()].sort((a, b) => a - b);
    for (const k of keys) {
      const page = pages.current.get(k);
      if (!page) continue;
      for (const m of page) {
        const who =
          m.role === "user"
            ? t("用户", "User")
            : m.role === "notice"
              ? t("提示", "Notice")
              : providerNames[provider];
        loaded.push(`## ${who} (${m.time})\n\n${m.text}\n`);
      }
    }
    void navigator.clipboard?.writeText(loaded.join("\n")).then(() => {
      setCopiedMd(true);
      setTimeout(() => setCopiedMd(false), 1800);
    });
  }

  const hovered = hover === null ? undefined : navigation[hover];
  function questionButton(index: number, left?: number) {
    const n = navigation[index];
    return (
      <Button
        key={n.index}
        style={left === undefined ? undefined : { position: "absolute", left, width: step - 5 }}
        aria-label={`${t("跳转用户消息", "Jump to user message")} ${n.number}`}
        aria-current={active === n.index ? "location" : undefined}
        aria-describedby={hover === index ? "conversation-hover" : undefined}
        onMouseEnter={(e) => showPreview(index, e.currentTarget)}
        onFocus={(e) => {
          setFocused(index);
          showPreview(index, e.currentTarget);
        }}
        onBlur={() => { setFocused(null); setHover(null); }}
        onClick={() => {
          setJump(n.index);
          ensure.current(Math.floor(n.index / 20) * 20);
          virtual.scrollToIndex(n.index, { align: "start" });
        }}
      >
        {n.number}
      </Button>
    );
  }
  return (
    <div className="conversation-reader">
      {telemetry && (
        <div className="reader-telemetry-strip">
          <div className="reader-metric">
            <span className="muted">{t("模型响应", "Model Calls")}</span>
            <strong className="num">
              {telemetry.modelCalls}
              <small>
                {" "}
                ({telemetry.visibleReplies} {t("可见回复", "visible")})
              </small>
            </strong>
          </div>
          <div className="reader-metric">
            <span className="muted">
              {t("输入 / 输出", "In / Out")} ·{" "}
              <em className={`prov prov-${telemetry.tokenProvenance}`}>
                {provenanceLabel(telemetry.tokenProvenance, lang)}
              </em>
            </span>
            <strong className="num">
              {formatTokens(telemetry.inputTokens)} /{" "}
              {formatTokens(telemetry.outputTokens)}
            </strong>
          </div>
          <div className="reader-metric">
            <span className="muted">{t("缓存读取", "Cache Read")}</span>
            <strong className="num">
              {formatTokens(telemetry.cacheReadTokens)}
            </strong>
          </div>
          <div className="reader-metric">
            <span className="muted">
              {t("API 估算", "API Est.")} ·{" "}
              <em className={`prov prov-${telemetry.costProvenance}`}>
                {provenanceLabel(telemetry.costProvenance, lang)}
              </em>
            </span>
            <strong className="num">
              {formatUsd(telemetry.apiEstimatedUsd)}
            </strong>
          </div>
          <div className="reader-metric">
            <span className="muted">{t("工具调用", "Tools")}</span>
            <strong className="num">{telemetry.toolCallCount}</strong>
          </div>
          <div className="spacer" />
          <Button variant="text" onClick={copyLoadedAsMarkdown}>
            {copiedMd
              ? t("已复制 Markdown", "Copied Markdown")
              : t("复制 Markdown", "Copy Markdown")}
          </Button>
        </div>
      )}
      <div
        className="messages virtual-messages"
        ref={scroll}
        role="region"
        tabIndex={0}
        aria-label={t("对话消息", "Conversation messages")}
        onWheel={() => setJump(null)}
        onTouchStart={() => setJump(null)}
        onPointerDown={() => setJump(null)}
        onKeyDown={() => setJump(null)}
      >
        <div
          style={{
            height: virtual.getTotalSize(),
            position: "relative",
            width: "100%",
          }}
        >
          {rows.map((row) => {
            const page = pages.current.get(Math.floor(row.index / 20) * 20);
            const message = page?.[row.index % 20];
            return (
              <div
                key={row.key}
                data-index={row.index}
                ref={virtual.measureElement}
                style={{
                  position: "absolute",
                  top: 0,
                  left: 0,
                  width: "100%",
                  transform: `translateY(${row.start}px)`,
                }}
              >
                {message ? (
                  <article
                    className={`message ${message.role}`}
                    id={`message-${row.index}`}
                  >
                    <div className="message-meta-row">
                      <small>
                        {message.role === "user"
                          ? t("你", "You")
                          : message.role === "notice"
                            ? t("提示", "Notice")
                            : provider === "dsh"
                              ? "DeepSeek"
                              : providerNames[provider]}{" "}
                        · {message.time}
                      </small>
                      {message.model && (
                        <span className="chip chip-subtle">{message.model}</span>
                      )}
                    </div>
                    {message.thinking && (
                      <details className="message-thinking">
                        <summary>{t("思考过程", "Thinking trace")}</summary>
                        <pre>{message.thinking}</pre>
                      </details>
                    )}
                    {message.toolCalls && message.toolCalls.length > 0 && (
                      <div className="message-tools">
                        {message.toolCalls.map((tc, idx) => (
                          <span key={idx} className="tool-chip">
                            ⚙ {tc.name}
                            {tc.durationMs !== undefined &&
                            tc.durationMs !== null
                              ? ` · ${tc.durationMs}ms`
                              : ""}
                          </span>
                        ))}
                      </div>
                    )}
                    <MarkdownText text={message.text} />
                    {message.truncated && (
                      <p className="muted">
                        {t(
                          "此条消息超过预览长度上限，已截断。",
                          "This message exceeds the preview limit and is truncated.",
                        )}
                      </p>
                    )}
                  </article>
                ) : (
                  <div className="message message-placeholder" aria-busy="true">
                    {t("正在读取消息…", "Reading messages…")}
                  </div>
                )}
              </div>
            );
          })}
        </div>
      </div>
      {error && (
        <div className="conversation-error" role="alert">
          {error}{" "}
          <Button
            onClick={() => {
              setError("");
              redraw((n) => n + 1);
            }}
          >
            {t("重试", "Retry")}
          </Button>
        </div>
      )}
      {navigation.length > 0 && (
        <div className="message-nav-dock">
          <nav
            ref={rail}
            className="message-navigation glass-chrome"
            aria-label={t("对话导航", "Conversation navigation")}
            onMouseLeave={() => setHover(null)}
          >
            {longRail ? (
              <div style={{ position: "relative", flex: "none", width: questions.getTotalSize(), height: 28 }}>
                {questions.getVirtualItems().map((item) => questionButton(item.index, item.start))}
              </div>
            ) : navigation.map((_, index) => questionButton(index))}
          </nav>
        </div>
      )}
      {hovered && (
        <aside
          className="conversation-hover"
          id="conversation-hover"
          role="tooltip"
          style={hoverPosition}
        >
          <strong>
            {t("提问", "Question")} {hovered.number}
          </strong>
          <p>{hovered.question}</p>
          <strong>{t("回答摘要", "Answer summary")}</strong>
          <p>{hovered.answer || t("暂无回答", "No answer yet")}</p>
        </aside>
      )}
    </div>
  );
}
