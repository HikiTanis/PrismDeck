import { useVirtualizer } from "@tanstack/react-virtual";
import { useCallback, useLayoutEffect, useRef, type ReactNode } from "react";

type VaultListProps<T> = {
  className: "project-list" | "session-list";
  items: T[];
  focusKey?: string;
  busy?: boolean;
  renderRow: (item: T) => ReactNode;
  children?: ReactNode;
};

// Keep short lists in the regular tab order. Long lists measure their own
// rows because parent titles and disambiguated paths can wrap to extra lines.
export function VaultList<T extends { key: string }>(props: VaultListProps<T>) {
  const { className, items, busy, renderRow, children } = props;
  if (items.length > 80) return <WindowedVaultList {...props} />;
  return (
    <div className={className} inert={busy && !!items.length}>
      {items.length ? items.map(renderRow) : children}
    </div>
  );
}

function WindowedVaultList<T extends { key: string }>({
  className, items, focusKey, renderRow, busy,
}: VaultListProps<T>) {
  const viewport = useRef<HTMLDivElement>(null);
  const getItemKey = useCallback((index: number) => items[index].key, [items]);
  const list = useVirtualizer({
    count: items.length,
    getScrollElement: () => viewport.current,
    getItemKey,
    estimateSize: () => className === "session-list" ? 80 : 64,
    overscan: 6,
    initialRect: { width: 900, height: 600 },
  });
  const lastTarget = useRef<string | undefined>(undefined);
  useLayoutEffect(() => {
    if (focusKey && focusKey !== lastTarget.current) {
      const index = items.findIndex((item) => item.key === focusKey);
      if (index < 0) return;
      list.scrollToIndex(index, { align: "auto" });
    }
    lastTarget.current = focusKey;
  }, [focusKey, items, list]);
  return (
    <div className={className} ref={viewport} inert={busy}>
      <div style={{ height: list.getTotalSize(), position: "relative" }}>
        {list.getVirtualItems().map((row) => (
          <div
            key={row.key}
            ref={list.measureElement}
            data-index={row.index}
            style={{ position: "absolute", top: row.start, width: "100%" }}
          >
            {renderRow(items[row.index])}
          </div>
        ))}
      </div>
    </div>
  );
}
