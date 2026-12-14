// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, renderHook, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import App from "./App";
import { demoCatalog } from "./demo";
import type { Gateway, ReadRequest, StorageSummary } from "./types";
import type { SourceProjectRef } from "./unifiedVault";
import { useProjectStorage } from "./useProjectStorage";

const project = (projectId: string): SourceProjectRef => ({
  projectId, provider: "codex", home: "/home", title: projectId,
  path: "/workspace/" + projectId, canBackupFiles: true, writable: true,
});
const stats = (bytes: number): StorageSummary => ({
  bytes, files: 1, directories: 0, skipped: 0,
});
const advance = (ms = 200) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
beforeEach(() => {
  localStorage.clear();
  vi.useFakeTimers();
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
});

test("directory scans are serialized, superseded projects are skipped and successes expire", async () => {
  let finish!: (summary: StorageSummary) => void;
  const first = new Promise<StorageSummary>((resolve) => { finish = resolve; });
  const calls: string[] = [];
  const api: Gateway = {
    async read<T>(request: ReadRequest) {
      calls.push(request.projectId!);
      return (calls.length === 1 ? await first : stats(calls.length)) as T;
    },
  };
  const scope = { api, lang: "zh" as const };
  const { result, rerender } = renderHook(
    (target: SourceProjectRef) => useProjectStorage(scope, target),
    { initialProps: project("a") },
  );
  await advance();
  rerender(project("b"));
  await advance();
  rerender(project("c"));
  await advance();
  expect(calls).toEqual(["a"]);
  await act(async () => finish(stats(1)));
  expect(calls).toEqual(["a", "c"]);
  expect(result.current?.bytes).toBe(2);
  rerender(project("a"));
  expect(result.current?.bytes).toBe(1);
  await advance(31_000);
  expect(calls).toEqual(["a", "c"]);
  rerender(project("c"));
  expect(result.current).toBeNull();
  await advance();
  expect(calls).toEqual(["a", "c", "c"]);
  expect(result.current?.bytes).toBe(3);
});

test("old-scope responses and failures never leak into the next selection or cache", async () => {
  let finish!: (summary: StorageSummary) => void;
  const first = new Promise<StorageSummary>((resolve) => { finish = resolve; });
  const read = vi.fn().mockReturnValueOnce(first)
    .mockRejectedValueOnce(new Error("denied"))
    .mockResolvedValueOnce({ ...stats(0), error: "missing" })
    .mockResolvedValue(stats(4));
  const api: Gateway = { read };
  const initialProps = { api, lang: "zh" as const };
  const { result, rerender } = renderHook(
    ({ scope, target }) => useProjectStorage(scope, target),
    { initialProps: { scope: initialProps, target: project("a") as SourceProjectRef | null } },
  );
  await advance();
  const scope = { ...initialProps };
  rerender({ scope, target: project("a") });
  await advance();
  expect(read).toHaveBeenCalledTimes(1);
  await act(async () => finish(stats(1)));
  expect(result.current?.error).toContain("denied");
  for (const expected of ["missing", undefined]) {
    rerender({ scope, target: null });
    expect(result.current).toBeNull();
    rerender({ scope, target: project("a") });
    await advance();
    expect(result.current?.error).toBe(expected);
  }
  expect(result.current?.bytes).toBe(4);
  rerender({ scope, target: { ...project("a"), provider: "dsh" } });
  expect(result.current).toBeNull();
  await advance();
  expect(read).toHaveBeenLastCalledWith(expect.objectContaining({ provider: "dsh" }));
});

test("manual refresh drops storage cache and selecting an empty source removes project actions", async () => {
  HTMLDialogElement.prototype.close = vi.fn();
  const calls: string[] = [];
  const api: Gateway = {
    async read<T>(request: ReadRequest) {
      if (request.action === "storage") {
        calls.push(request.provider);
        return stats(calls.length) as T;
      }
      const catalog = demoCatalog(request.provider);
      if (request.provider !== "codex") catalog.projects = [];
      return catalog as T;
    },
  };
  await act(async () => { render(<App gateway={api} />); });
  await advance();
  expect(screen.getByText(/项目文件：1 B/)).toBeTruthy();
  await act(async () => { fireEvent.click(screen.getByLabelText("刷新")); });
  await advance();
  expect(screen.getByText(/项目文件：2 B/)).toBeTruthy();
  fireEvent.click(screen.getByLabelText("DSH"));
  expect(screen.queryByText(/项目文件：/)).toBeNull();
  expect((screen.getByText("备份整个项目及文件…") as HTMLButtonElement).disabled).toBe(true);
  await advance();
  expect(calls).toEqual(["codex", "codex"]);
});

test("an unrelated busy cycle and recreated project object never rescan an idle selection", async () => {
  const read = vi.fn().mockResolvedValue(stats(1));
  const scope = { api: { read }, lang: "zh" as const };
  const { rerender } = renderHook(
    ({ paused, revision }) => useProjectStorage(scope, project("a"), revision, paused),
    { initialProps: { paused: false, revision: 1 } },
  );
  await advance(31_000);
  rerender({ paused: true, revision: 1 });
  rerender({ paused: false, revision: 1 });
  await advance();
  expect(read).toHaveBeenCalledTimes(1);
  rerender({ paused: false, revision: 2 });
  await advance();
  expect(read).toHaveBeenCalledTimes(2);
});
