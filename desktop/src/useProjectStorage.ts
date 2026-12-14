import { useEffect, useMemo, useRef, useState } from "react";
import { whileVisible } from "./liveTelemetry";
import type { Gateway, Language, StorageSummary } from "./types";
import type { SourceProjectRef } from "./unifiedVault";

const FRESH_MS = 30_000;
const MAX_PROJECTS = 32;
type Entry = { expires: number; summary: StorageSummary; revision?: number };
type Job = () => Promise<void>;
type Queue = { running: boolean; next?: Job };

// A compatibility engine already walking a directory cannot be cancelled.
// Keep one pending choice, even across a refresh or data-source change.
async function enqueue(queue: Queue, job: Job) {
  queue.next = job;
  if (queue.running) return;
  queue.running = true;
  try {
    while (queue.next) {
      const next = queue.next;
      queue.next = undefined;
      await next();
    }
  } finally {
    queue.running = false;
  }
}

/** Display only. Backup and deletion plans always use the current native catalog. */
export function useProjectStorage(
  scope: { api: Gateway; lang: Language },
  project: SourceProjectRef | null,
  revision?: number,
  paused = false,
) {
  const queue = useRef<Queue>({ running: false });
  const cache = useMemo(() => new Map<string, Entry>(), [scope]);
  const { provider, home, projectId, path } = project ?? {};
  const selection = useMemo(
    () => ({ provider, home, projectId, path, cache, revision }),
    [provider, home, projectId, path, cache, revision],
  );
  const [result, setResult] = useState<{
    selection: typeof selection;
    summary: StorageSummary;
  } | null>(null);

  const settled = result?.selection === selection;
  useEffect(() => {
    if (!provider) {
      setResult(null);
      return;
    }
    // A rerender or busy flag for an unrelated source is not a new visit to
    // this project. Even an expired cache should not start a background scan.
    if (paused || settled) return;
    const source = provider;
    const key = JSON.stringify([source, home, projectId, path]);
    const jobs = queue.current;
    return whileVisible(() => {
      let active = true;
      function showCached() {
        const entry = cache.get(key);
        if (!entry || entry.revision !== revision || entry.expires <= performance.now()) return false;
        setResult({ selection, summary: entry.summary });
        return true;
      }
      if (showCached()) return () => {};
      setResult(null);
      async function measure() {
        // Switching back to the running request's project may have filled
        // this entry between enqueueing and actually getting a free slot.
        if (!active || showCached()) return;
        try {
          const summary = await scope.api.read<StorageSummary>({
            action: "storage",
            provider: source,
            home,
            projectId,
            language: scope.lang,
          });
          if (!summary.error) {
            cache.delete(key);
            if (cache.size >= MAX_PROJECTS) cache.delete(cache.keys().next().value!);
            cache.set(key, { expires: performance.now() + FRESH_MS, summary, revision });
          }
          if (active) setResult({ selection, summary });
        } catch (reason) {
          if (active) {
            setResult({
              selection,
              summary: {
                bytes: 0, files: 0, directories: 0, skipped: 0, error: String(reason),
              },
            });
          }
        }
      }
      const timer = window.setTimeout(() => void enqueue(jobs, measure), 150);
      return () => {
        active = false;
        window.clearTimeout(timer);
        if (jobs.next === measure) jobs.next = undefined;
      };
    });
  }, [scope, selection, paused, settled]);
  return settled ? result.summary : null;
}
