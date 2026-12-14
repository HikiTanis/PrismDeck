// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, renderHook, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import App from "./App";
import { demoCatalog } from "./demo";
import { providers, type Catalog, type Gateway, type Provider, type ReadRequest } from "./types";
import { useVaultCatalogs } from "./useVaultCatalogs";

beforeEach(() => {
  localStorage.clear();
  HTMLDialogElement.prototype.close = function () { this.removeAttribute("open"); };
  HTMLDialogElement.prototype.showModal = function () { this.setAttribute("open", ""); };
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

test("single-source reload and retry never refresh other sources, even after an unrelated error", async () => {
  const calls: string[] = [];
  let fail = true;
  const api: Gateway = {
    getTelemetry: vi.fn(),
    async read<T>(request: ReadRequest) {
      if (request.action !== "list") return {} as T;
      calls.push(request.provider);
      if (request.provider === "gemini-cli" || (request.provider === "dsh" && fail)) {
        throw new Error(request.provider + " busy");
      }
      return demoCatalog(request.provider) as T;
    },
  };
  render(<App gateway={api} />);
  fireEvent.click(await screen.findByLabelText("选择 Codex 对话管理功能"));
  expect(calls).toEqual(providers);
  fireEvent.click(screen.getByLabelText("DSH"));
  expect(screen.getByRole("alert").textContent).toContain("dsh busy");
  fail = false;
  await act(async () => { fireEvent.click(screen.getByText("重试")); });
  expect(screen.getByLabelText("选择 DSH 对话管理功能")).toBeTruthy();
  await act(async () => { fireEvent.click(screen.getByLabelText("刷新")); });
  expect(calls.slice(6)).toEqual(["dsh", "dsh"]);
  fireEvent.click(screen.getByText("全部来源"));
  expect((screen.getByLabelText("选择 Codex 对话管理功能") as HTMLInputElement).checked).toBe(true);
  expect(calls).toHaveLength(8);
  await act(async () => { fireEvent.click(screen.getByLabelText("刷新")); });
  expect(calls.slice(8)).toEqual(providers);
  expect(api.getTelemetry).not.toHaveBeenCalled();
});

test("restored filter only loads that source and switching to all fills the missing catalogs", async () => {
  localStorage.setItem("prism.vaultSource", "opencode");
  const calls: string[] = [];
  const api: Gateway = {
    async read<T>(request: ReadRequest) {
      if (request.action !== "list") return {} as T;
      calls.push(request.provider);
      return demoCatalog(request.provider) as T;
    },
  };
  render(<App gateway={api} />);
  await screen.findByLabelText("选择 OpenCode 对话管理功能");
  expect(calls).toEqual(["opencode"]);
  fireEvent.click(screen.getByText("全部来源"));
  await screen.findByLabelText("选择 Codex 对话管理功能");
  expect(calls).toEqual(["opencode", ...providers.filter((p) => p !== "opencode")]);
});

test("concurrent catalog completions merge independently and reject stale same-source responses", async () => {
  const reads: ((catalog: Catalog) => void)[] = [];
  const api: Gateway = {
    read: vi.fn(() => new Promise<never>((resolve) => {
      reads.push((catalog) => resolve(catalog as never));
    })),
  };
  const homes = {};
  const { result } = renderHook(() => useVaultCatalogs(api, "en", homes, null));
  act(() => result.current.refreshCatalogs(["codex", "codex", "opencode"]));
  act(() => result.current.refreshCatalogs(["codex"]));
  expect(reads).toHaveLength(3);
  await act(async () => reads[2]({ ...demoCatalog("codex"), home: "fresh" }));
  await act(async () => reads[1](demoCatalog("opencode")));
  await act(async () => reads[0]({ ...demoCatalog("codex"), home: "stale" }));
  expect(result.current.catalogs.codex?.home).toBe("fresh");
  expect(result.current.catalogs.opencode?.provider).toBe("opencode");
  expect(result.current.catalogBusy).toBe(false);
});

test("opening Import and switching Trash are list-free, restore only reloads the restored provider", async () => {
  const api: Gateway = {
    read: vi.fn(async (request) => demoCatalog(request.provider) as never),
    getTelemetry: vi.fn(),
    operate: vi.fn(async (request) => (request.action === "trash" ? {
      items: [{ id: "item", title: "Backup", path: "D:/trash", bytes: 3, deleted: "now", projectHandled: true }],
    } : { message: "Restored" }) as never),
  };
  render(<App gateway={api} initialPage="import" />);
  fireEvent.click(screen.getByText("回收站"));
  const dialog = within(await screen.findByRole("dialog"));
  await dialog.findByText("Backup");
  await act(async () => { fireEvent.click(dialog.getByText("Antigravity")); });
  expect(api.read).not.toHaveBeenCalled();
  fireEvent.click(dialog.getByText("恢复…"));
  await act(async () => { fireEvent.click(dialog.getByText("确认执行")); });
  expect(api.read).toHaveBeenCalledTimes(1);
  expect(api.read).toHaveBeenCalledWith(expect.objectContaining({ provider: "antigravity", action: "list" }));
  expect(api.operate).toHaveBeenLastCalledWith(expect.objectContaining({ provider: "antigravity", action: "trash" }));
  expect(api.getTelemetry).not.toHaveBeenCalled();
});

test("a ready source can be selected and refreshed before the slowest initial source finishes", async () => {
  let finish!: (catalog: Catalog) => void;
  const slow = new Promise<Catalog>((resolve) => { finish = resolve; });
  const calls: Provider[] = [];
  const api: Gateway = {
    async read<T>(request: ReadRequest) {
      if (request.action !== "list") return {} as T;
      calls.push(request.provider);
      return (request.provider === "codex" ? await slow : demoCatalog(request.provider)) as T;
    },
  };
  render(<App gateway={api} />);
  await screen.findByLabelText("选择 DSH 对话管理功能");
  expect((screen.getByText("全选") as HTMLButtonElement).disabled).toBe(true);
  fireEvent.click(screen.getByLabelText("DSH"));
  const refresh = screen.getByLabelText("刷新") as HTMLButtonElement;
  expect(refresh.disabled).toBe(false);
  await act(async () => { fireEvent.click(refresh); });
  expect(calls).toEqual([...providers, "dsh"]);
  expect(refresh.disabled).toBe(false);
  expect((screen.getByText("全选") as HTMLButtonElement).disabled).toBe(false);
  fireEvent.click(screen.getByText("全部来源"));
  expect((screen.getByText("全选") as HTMLButtonElement).disabled).toBe(true);
  await act(async () => finish(demoCatalog("codex")));
  expect((screen.getByText("全选") as HTMLButtonElement).disabled).toBe(false);
});

test("a hidden selected source still protects grouped backups without locking current-source actions", async () => {
  let finish!: (catalog: Catalog) => void;
  const slow = new Promise<Catalog>((resolve) => { finish = resolve; });
  let delay = false;
  const api: Gateway = {
    async read<T>(request: ReadRequest) {
      if (request.action !== "list") return {} as T;
      return (delay && request.provider === "codex" ? await slow : demoCatalog(request.provider)) as T;
    },
  };
  render(<App gateway={api} />);
  fireEvent.click(await screen.findByLabelText("选择 Codex 对话管理功能"));
  fireEvent.click(screen.getByLabelText("选择 DSH 对话管理功能"));
  delay = true;
  fireEvent.click(screen.getByLabelText("刷新"));
  const dsh = screen.getByLabelText("DSH") as HTMLButtonElement;
  await waitFor(() => expect(dsh.disabled).toBe(false));
  fireEvent.click(dsh);
  const backup = screen.getByText("备份所选对话…") as HTMLButtonElement;
  expect(backup.disabled).toBe(true);
  expect((screen.getByText("归档所选") as HTMLButtonElement).disabled).toBe(false);
  await act(async () => finish(demoCatalog("codex")));
  expect(backup.disabled).toBe(false);
});

test("busy and progressive flags track requested scope while explicit post-write reads stay busy off-page", async () => {
  const resolve: Partial<Record<Provider, (catalog: Catalog) => void>> = {};
  const api: Gateway = {
    read: vi.fn((request: ReadRequest) => new Promise<never>((finish) => {
      resolve[request.provider] = (catalog) => finish(catalog as never);
    })),
  };
  const homes = {};
  const { result, rerender } = renderHook(
    (demand: Provider | null) => useVaultCatalogs(api, "zh", homes, demand),
    { initialProps: "codex" as Provider | null },
  );
  expect(result.current.progressive).toBe(true);
  rerender(null);
  expect(result.current.catalogBusy).toBe(false);
  expect(result.current.progressive).toBe(false);
  await act(async () => resolve.codex!(demoCatalog("codex")));
  act(() => result.current.refreshCatalogs(["codex"]));
  expect(result.current.catalogBusy).toBe(true);
  expect(result.current.progressive).toBe(false);
  rerender("dsh");
  expect(result.current.catalogBusy).toBe(true);
  expect(result.current.progressive).toBe(true);
  await act(async () => resolve.dsh!(demoCatalog("dsh")));
  expect(result.current.catalogBusy).toBe(false);
  expect(result.current.progressive).toBe(false);
  rerender(null);
  expect(result.current.catalogBusy).toBe(true);
  await act(async () => resolve.codex!(demoCatalog("codex")));
  expect(result.current.catalogBusy).toBe(false);
});

test("delete receipts are home-scoped, preserve ambiguous files and supersede earlier reads", async () => {
  const reads: ((catalog: Catalog) => void)[] = [];
  const api: Gateway = {
    read: vi.fn(() => new Promise<never>((resolve) => {
      reads.push((catalog) => resolve(catalog as never));
    })),
  };
  const { result, rerender } = renderHook(
    (home: string) => useVaultCatalogs(api, "zh", { codex: home }, "codex"),
    { initialProps: "D:/A" },
  );
  const original = { ...demoCatalog("codex"), home: "D:/A" };
  original.projects[1].sessions.push({ ...original.projects[0].sessions[0], path: "D:/other.jsonl" });
  await act(async () => reads[0](original));
  const old = result.current;
  act(() => { old.markDeletion("codex", "D:/B", ["child-demo"]); });
  expect(result.current.catalogs.codex).toBe(original);
  act(() => old.refreshCatalogs(["codex"]));
  act(() => {
    old.markDeletion("codex", original.home, ["main-demo", "child-demo", "child-demo", null]);
    old.refreshCatalogs(["codex"]);
  });
  await act(async () => reads[1](original));
  const patched = result.current.catalogs.codex!;
  expect(patched.projects[0].sessions.map((s) => s.id)).toEqual(["main-demo", "archive-demo"]);
  expect(patched.projects[1]).toBe(original.projects[1]);
  expect(original.projects[0].sessions).toHaveLength(3);
  expect(result.current.progressive).toBe(true);
  expect(result.current.entries.codex?.unverified).toBe(true);
  rerender("D:/B");
  const replacement = { ...demoCatalog("codex"), home: "D:/B" };
  await act(async () => reads[3](replacement));
  await act(async () => {
    old.markDeletion("codex", "D:/A", ["main-demo"]);
    old.refreshCatalogs(["codex"]);
    reads[2](original);
  });
  expect(reads).toHaveLength(4);
  expect(result.current.catalogs.codex).toBe(replacement);
  expect(result.current.catalogBusy).toBe(false);
});

test("single-source delete removes only confirmed IDs, keeps browsing and prevents stale writes after a failed recheck", async () => {
  let failCheck!: () => void;
  const lists: Provider[] = [];
  const api: Gateway = {
    operate: vi.fn(async (request) => (request.action === "planDelete"
      ? { token: "scope", sessions: [], paths: [], remaining: 0 }
      : { message: "Removed", affectedIds: ["main-demo", "child-demo"] }) as never),
    read: vi.fn(async (request: ReadRequest) => {
      if (request.action === "preview") return { messages: [], total: 0, hasMore: false } as never;
      if (request.action !== "list") return {} as never;
      lists.push(request.provider);
      if (lists.filter((p) => p === "codex").length === 2 && request.provider === "codex") {
        return new Promise<never>((_, reject) => { failCheck = () => reject(new Error("busy")); });
      }
      const catalog = demoCatalog(request.provider);
      const sessions = catalog.projects[0].sessions;
      if (request.provider === "codex") sessions.push({ ...sessions[0], id: "other", path: "other.jsonl" });
      return catalog as never;
    }),
  };
  const { container } = render(<App gateway={api} />);
  fireEvent.click(await screen.findByLabelText("选择 DSH 对话管理功能"));
  fireEvent.click(screen.getByLabelText("Codex"));
  fireEvent.click(screen.getAllByLabelText("选择 Codex 对话管理功能")[0]);
  fireEvent.click(screen.getByText("子代理 1"));
  fireEvent.click(screen.getByLabelText("选择 Codex 子代理检查"));
  fireEvent.click(screen.getByText("主对话 3"));
  fireEvent.click(screen.getByText("删除所选"));
  await act(async () => { fireEvent.click(screen.getByText("核对删除范围")); });
  await act(async () => { fireEvent.click(screen.getByText("确认移入回收站")); });
  fireEvent.click(screen.getByLabelText("关闭操作窗口"));
  expect(lists.slice(6)).toEqual(["codex"]);
  expect(screen.getByText("子代理 0")).toBeTruthy();
  expect(screen.getByText(/已选 1 条，可备份/)).toBeTruthy(); // DSH uses the same native IDs.
  expect(container.querySelector(".session-list")?.hasAttribute("inert")).toBe(false);
  expect((screen.getByText("备份整个项目及文件…") as HTMLButtonElement).disabled).toBe(true);
  await act(async () => { fireEvent.click(screen.getByText("Codex 对话管理功能")); });
  expect(api.read).toHaveBeenCalledWith(expect.objectContaining({ action: "preview", id: "other" }));
  fireEvent.click(screen.getByLabelText("关闭预览"));
  await act(async () => failCheck());
  fireEvent.click(screen.getByLabelText("选择 Codex 对话管理功能"));
  expect((screen.getByText("删除所选") as HTMLButtonElement).disabled).toBe(true);
  expect((screen.getByText("归档所选") as HTMLButtonElement).disabled).toBe(true);
  expect((screen.getByText("备份所选对话…") as HTMLButtonElement).disabled).toBe(true);
  await act(async () => { fireEvent.click(screen.getByText(/删除后复查失败，点击重试/)); });
  expect(lists.slice(6)).toEqual(["codex", "codex"]);
  // The authoritative list can contain a restored ID, but it is no longer selected.
  expect(screen.getAllByLabelText("选择 Codex 对话管理功能").map((el) => (el as HTMLInputElement).checked))
    .toEqual([false, true]);
  expect((screen.getByText("删除所选") as HTMLButtonElement).disabled).toBe(false);
  fireEvent.click(screen.getByLabelText("DSH"));
  expect((screen.getByLabelText("选择 DSH 对话管理功能") as HTMLInputElement).checked).toBe(true);
});

test("grouped delete publishes successful receipts immediately, delays rechecks until all writes settle and preserves failed selection", async () => {
  const lists: Provider[] = [];
  let failDsh!: () => void;
  let verifyCodex!: (value: never) => void;
  const api: Gateway = {
    operate: vi.fn(async (req) => {
      if (req.action === "planDelete") return { token: req.provider, sessions: [], paths: [] } as never;
      if (req.provider === "dsh") return new Promise<never>((_, reject) => {
        failDsh = () => reject(new Error("DSH unavailable"));
      });
      return { affectedIds: ["main-demo", "child-demo"] } as never;
    }),
    read: vi.fn(async (req: ReadRequest) => {
      if (req.action !== "list") return {} as never;
      lists.push(req.provider);
      if (req.provider === "codex" && lists.length > providers.length)
        return new Promise<never>((resolve) => { verifyCodex = resolve; });
      return demoCatalog(req.provider) as never;
    }),
  };
  render(<App gateway={api} />);
  fireEvent.click(await screen.findByLabelText("选择 Codex 对话管理功能"));
  fireEvent.click(screen.getByLabelText("选择 DSH 对话管理功能"));
  fireEvent.click(screen.getByText("删除所选"));
  await act(async () => { fireEvent.click(screen.getByText("逐组核对全部范围")); });
  await act(async () => { fireEvent.click(screen.getByText("按组确认移入回收站")); });
  expect(screen.queryByLabelText("选择 Codex 对话管理功能")).toBeNull();
  expect(lists).toEqual(providers);
  await act(async () => failDsh());
  expect(lists.slice(6)).toEqual(["codex", "dsh"]);
  expect(screen.getByText(/1 组已完成，1 组失败/)).toBeTruthy();
  fireEvent.click(screen.getByLabelText("关闭操作窗口"));
  expect((screen.getByLabelText("选择 DSH 对话管理功能") as HTMLInputElement).checked).toBe(true);
  fireEvent.click(screen.getByLabelText("Codex"));
  expect(screen.getByText("子代理 0")).toBeTruthy();
  await act(async () => verifyCodex(demoCatalog("codex") as never));
  expect((screen.getByLabelText("选择 Codex 对话管理功能") as HTMLInputElement).checked).toBe(false);
});
