import { useCallback, useEffect, useMemo, useState } from "react";
import { providers, type Catalog, type Gateway, type Language, type Provider } from "./types";
import { createVaultIndex } from "./unifiedVault";

type Homes = Partial<Record<Provider, string>>;
type Entry = {
  home: string;
  revision: number;
  pending: boolean;
  explicit?: boolean;
  // Only authoritative list results can clear this flag. A failed recheck
  // keeps the known rows readable, but cannot authorize another write.
  unverified?: boolean;
  catalog?: Catalog;
  error?: string;
};
type Entries = Partial<Record<Provider, Entry>>;

/** Keep reads, failures and replacement results isolated by source. */
export function useVaultCatalogs(
  api: Gateway,
  lang: Language,
  homes: Homes,
  demand: Provider | "all" | null,
) {
  const scope = useMemo(() => ({
    api, lang,
    index: createVaultIndex(lang),
    homes,
    active: true,
    revision: 0,
    demand: null as typeof demand,
    entries: {} as Entries,
    pending: new Map<Provider, { home: string; request: Promise<Catalog> }>(),
    timer: undefined as number | undefined,
  }), [api, lang]);
  const [snapshot, setSnapshot] = useState({ scope, entries: {} as Entries });

  useEffect(() => {
    scope.active = true;
    return () => {
      scope.active = false;
      window.clearTimeout(scope.timer);
      scope.timer = undefined;
    };
  }, [scope]);

  const readCatalog = useCallback((provider: Provider, force = false, home = homes[provider] || "") => {
    const running = scope.pending.get(provider);
    if (!force && running?.home === home) return running.request;
    const request = scope.api.read<Catalog>({
      action: "list", provider, home, language: scope.lang,
    }).then((catalog) => {
      if (catalog?.provider !== provider || !Array.isArray(catalog.projects)) {
        throw new Error(lang === "zh" ? "会话目录来源不匹配" : "Unexpected catalog source");
      }
      return catalog;
    }).finally(() => {
      if (scope.pending.get(provider)?.request === request) scope.pending.delete(provider);
    });
    scope.pending.set(provider, { home, request });
    return request;
  }, [scope, homes, lang]);

  const publish = useCallback(() => {
    window.clearTimeout(scope.timer);
    scope.timer = undefined;
    if (scope.active) setSnapshot({ scope, entries: { ...scope.entries } });
  }, [scope]);
  // Apply each receipt as soon as its write settles. The caller starts one
  // list per attempted source after the last serial write finishes.
  const markDeletion = useCallback((provider: Provider, home: string, affectedIds?: unknown) => {
    const entry = scope.entries[provider];
    if (!scope.active || !home || !entry?.catalog || entry.catalog.home !== home ||
        entry.home !== (scope.homes[provider] || "")) return;
    const ids = new Set<string>(Array.isArray(affectedIds)
      ? affectedIds.filter((id): id is string => typeof id === "string" && !!id.trim())
      : []);
    // Replace the entry even if the operation failed or returned no IDs,
    // so no list started before the write can overwrite this snapshot.
    scope.entries[provider] = {
      ...entry, pending: true, explicit: true, unverified: true,
      catalog: scope.index.withoutDeleted(entry.catalog, ids),
    };
    publish();
  }, [scope, publish]);
  const load = useCallback((targets: readonly Provider[], force: boolean, selectedHomes = homes) => {
    if (!scope.active) return;
    let started = false;
    for (const provider of new Set(targets)) {
      const home = selectedHomes[provider] || "";
      const previous = scope.entries[provider];
      if (!force && previous?.home === home) continue;
      const entry: Entry = {
        home,
        revision: ++scope.revision,
        pending: true,
        explicit: force,
        unverified: previous?.home === home && previous.unverified,
        catalog: previous?.home === home ? previous.catalog : undefined,
      };
      scope.entries[provider] = entry;
      started = true;
      const complete = (result: Entry) => {
        // A newer write, explicit retry or data-folder change supersedes
        // only this source. Other providers can finish in either order.
        if (!scope.active || scope.entries[provider] !== entry) return;
        if (entry.unverified && entry.catalog && result.catalog && !result.error) {
          scope.index.confirm(entry.catalog, result.catalog);
        }
        scope.entries[provider] = result;
        const foreground = scope.demand === provider || (scope.demand === null && force);
        if (!foreground && providers.some((p) => scope.entries[p]?.pending)) {
          scope.timer ??= window.setTimeout(publish, 100);
        } else publish();
      };
      void readCatalog(provider, force, home).then(
        (catalog) => complete({ home, revision: entry.revision, pending: false, catalog }),
        (error) => complete({
          home, revision: entry.revision, pending: false, error: String(error),
          ...(entry.unverified ? { catalog: entry.catalog, unverified: true } : {}),
        }),
      );
    }
    if (started) publish();
  }, [scope, homes, readCatalog, publish]);

  useEffect(() => {
    scope.demand = demand;
    scope.homes = homes;
    // A previously batched result may have just become the selected source.
    if (scope.timer !== undefined && demand !== "all") publish();
    if (demand) load(demand === "all" ? providers : [demand], false);
  }, [scope, demand, homes, publish, load]);

  const refreshCatalogs = useCallback(
    (targets: readonly Provider[], nextHomes?: Homes) => {
      // A write may complete after the data directory has been changed.
      const current = nextHomes ? targets : targets.filter(
        (p) => (homes[p] || "") === (scope.homes[p] || ""),
      );
      load(current, true, nextHomes);
    },
    [load, scope, homes],
  );
  const state = useMemo(() => {
    const catalogs: Partial<Record<Provider, Catalog>> = {};
    const failures: Partial<Record<Provider, string>> = {};
    const entries: Entries = {};
    for (const p of providers) {
      const entry = snapshot.scope === scope ? snapshot.entries[p] : undefined;
      if (!entry || entry.home !== (homes[p] || "")) continue;
      entries[p] = entry;
      if (entry.catalog) catalogs[p] = entry.catalog;
      if (entry.error) failures[p] = entry.error;
    }
    return { catalogs, failures, entries, vault: scope.index.build(catalogs) };
  }, [scope, snapshot, homes]);
  // Outside the vault only deliberate refreshes (including post-write reads)
  // count. A slow background list cannot block a different source.
  const relevant = providers.filter((p) => demand === null
    ? state.entries[p]?.explicit
    : demand === "all" || demand === p);
  const catalogBusy = relevant.some((p) => !state.entries[p] || state.entries[p]?.pending);
  const progressive = demand !== null && catalogBusy &&
    !relevant.some((p) => {
      const e = state.entries[p];
      return e?.pending && e.catalog && !e.unverified;
    });
  return { ...state, catalogBusy, progressive, readCatalog, refreshCatalogs, markDeletion };
}
