// @vitest-environment jsdom
import { beforeEach, afterEach, expect, test, vi } from "vitest";
import { render, screen, cleanup, within, fireEvent } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import App from "./App";
import { demoCatalog, demoGateway } from "./demo";
import { MiniRequestPulseBars, MiniSparkline } from "./UsageHistoryView";
import { ModelPriceEditor } from "./ModelPriceEditor";
import { PopoverView, buildAgentTreeRows } from "./PopoverView";
import {
  UNLINKED_PROJECT_KEY,
  buildUnifiedVault,
  normalizeWorkspacePath,
} from "./unifiedVault";
import type { AgentTreeItem, Catalog, Gateway } from "./types";

beforeEach(() => {
  localStorage.clear();
  vi.spyOn(HTMLElement.prototype, "offsetHeight", "get").mockReturnValue(600);
  vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockReturnValue(900);
  HTMLDialogElement.prototype.showModal = function () {
    this.setAttribute("open", "");
  };
  HTMLDialogElement.prototype.close = function () {
    this.removeAttribute("open");
  };
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

test("Cockpit shows explicit provenance, separates API estimate from quotas, and opens session tool trace -> transcript", async () => {
  const user = userEvent.setup();
  render(<App gateway={demoGateway} initialPage="cockpit" />);

  // Aggregated Antigravity session shows 18 model calls vs 2 visible replies
  await screen.findByText(/Antigravity 界面升级与多 Harness 方案讨论/);
  expect(screen.getByText(/18 次模型响应/)).toBeTruthy();
  expect(screen.getByText(/订阅额度（独立于 API 估算）/)).toBeTruthy();
  expect(screen.getByText(/API 折算金额/)).toBeTruthy();

  // Click Antigravity session row -> opens inspector with honest TTFT unavailable note + tool trace
  await user.click(
    screen.getByRole("button", {
      name: /Antigravity 界面升级与多 Harness 方案讨论/,
    }),
  );
  const openTranscriptBtn = await screen.findByRole("button", {
    name: "打开原文对话",
  });
  expect(
    screen.getByText(/仅记录 created_at，不含首 token 时间戳/),
  ).toBeTruthy();

  // Switch inspector tab to Tool Calls
  await user.click(screen.getByRole("button", { name: /^工具调用 \(/ }));
  expect(await screen.findByText(/run_command/)).toBeTruthy();

  // Jump straight from Inspector to full Markdown conversation preview
  await user.click(openTranscriptBtn);
  const dialog = screen.getByRole("dialog");
  expect(await within(dialog).findByText(/PrismDeck 演示预览/)).toBeTruthy();
  expect(within(dialog).getByText(/复制 Markdown/)).toBeTruthy();
});

test("Opt-in content search is disabled by default independently of telemetry and supports glass mode switching", async () => {
  const user = userEvent.setup();
  render(<App gateway={demoGateway} initialPage="search" />);

  // Search box is disabled while content index is OFF
  const searchBox = (await screen.findByRole("textbox", {
    name: "跨数据源全文搜索",
  })) as HTMLInputElement;
  expect(searchBox.disabled).toBe(true);

  // Opt-in enables search
  await user.click(screen.getByText("正文索引已关闭（隐私优先）"));
  expect(searchBox.disabled).toBe(false);
  await user.type(searchBox, "OpenCode");
  expect(
    await screen.findByText(/OpenCode 实时流式重构与工具调用验证/),
  ).toBeTruthy();

  // Switch to Privacy & Glass Settings and switch glass preset to Pure
  await user.click(screen.getByRole("button", { name: "隐私与外观" }));
  await user.click(screen.getByRole("button", { name: "纯净省电" }));
  expect(document.documentElement.dataset.glass).toBe("pure");

  await user.click(screen.getByRole("button", { name: "曜石深色" }));
  expect(document.documentElement.dataset.theme).toBe("dark");
});

test("Usage History view renders 4 KPI cards, 1:1 SVG chart, synced heatmap, model donut, and 3 detail tabs", async () => {
  const user = userEvent.setup();
  const { container } = render(<App gateway={demoGateway} initialPage="history" />);

  await screen.findByText(/总 token（输入/);
  expect(screen.getByText(/输入 token（含缓存）/)).toBeTruthy();
  expect(screen.getByText(/费用（API 估值）/)).toBeTruthy();
  expect(screen.getByText(/缓存省/)).toBeTruthy();
  expect(screen.getByText(/峰值 82 tok\/s/)).toBeTruthy();
  expect(screen.getByText(/推理强度与模型分布/)).toBeTruthy();
  expect(screen.getByText("xhigh")).toBeTruthy();

  // Main SVG uses 1:1 coordinate system (NEVER preserveAspectRatio="none")
  const mainSvg = container.querySelector("svg.history-svg-crisp");
  expect(mainSvg).toBeTruthy();
  expect(mainSvg?.getAttribute("preserveAspectRatio")).toBeNull();

  // Heatmap renders 1:1 cells matching filtered days & clicking syncs crosshair overlay
  const cells = container.querySelectorAll(".hm-cell");
  expect(cells.length).toBeGreaterThan(0);
  await user.click(cells[0] as HTMLElement);
  expect(container.querySelector(".chart-hover-overlay")).toBeTruthy();

  await user.click(screen.getByRole("button", { name: /模型明细/ }));
  expect((await screen.findAllByText("gemini-4-neon-xhigh")).length).toBeGreaterThanOrEqual(2);

  await user.click(screen.getByRole("button", { name: /每日明细/ }));
  expect(screen.getByRole("columnheader", { name: "缓存读取" })).toBeTruthy();
  expect(screen.getByRole("columnheader", { name: "缓存写入" })).toBeTruthy();
  expect(screen.getByRole("columnheader", { name: "费用估值" })).toBeTruthy();
});

test("model reference price editor distinguishes four token classes and accepts zero", async () => {
  const user = userEvent.setup();
  const save = vi.fn().mockResolvedValue(undefined);
  const close = vi.fn();
  const row = { model: "codex-auto-review", providers: ["codex"], requests: 1, inputTokens: 10, outputTokens: 1, cacheReadTokens: 0 };
  render(<ModelPriceEditor row={row} lang="zh" close={close} save={save} />);
  const dialog = screen.getByRole("dialog");
  for (const [label, value] of [["新增输入","2"],["输出","4"],["缓存读取","0.5"],["缓存写入","0"]]) {
    await user.type(within(dialog).getByRole("spinbutton", {name:label}), value);
  }
  await user.click(within(dialog).getByRole("button", {name:"保存"}));
  expect(save).toHaveBeenCalledWith({input:2, output:4, cacheRead:0.5, cacheWrite:0});
  expect(close).toHaveBeenCalledOnce();
});

test("daily history uses one report for the active provider and refreshes cockpit after reference price edit", async () => {
  const user = userEvent.setup();
  const getUsageHistory = vi.fn(demoGateway.getUsageHistory!.bind(demoGateway));
  const getTelemetry = vi.fn(demoGateway.getTelemetry!.bind(demoGateway));
  const saveReferencePrice = vi.fn().mockResolvedValue(undefined);
  render(
    <App
      gateway={{ ...demoGateway, getUsageHistory, getTelemetry, saveReferencePrice }}
      initialPage="history"
    />,
  );
  await user.click(await screen.findByRole("button", { name: /每日明细/ }));
  await screen.findByText(/每日用量明细 · 全部来源/);
  expect(screen.queryByLabelText("每日明细账本")).toBeNull();
  await user.click(screen.getByRole("button", { name: "Codex" }));
  await screen.findByText(/每日用量明细 · Codex/);
  expect(getUsageHistory).toHaveBeenLastCalledWith("30d", "codex");

  // Saving a reference price should trigger cockpit telemetry refresh too
  const telemetryBefore = getTelemetry.mock.calls.length;
  const unpricedHistory = vi.fn(async () => {
    const base = await demoGateway.getUsageHistory!("30d", "all");
    return {
      ...base,
      models: [
        {
          model: "custom-model",
          providers: ["codex"],
          requests: 3,
          outputTokens: 1000,
          inputTokens: 5000,
          cacheReadTokens: 0,
          unpricedRequests: 3,
          apiEstimatedUsd: null,
        },
      ],
    };
  });
  cleanup();
  render(
    <App
      gateway={{
        ...demoGateway,
        getUsageHistory: unpricedHistory,
        getTelemetry,
        saveReferencePrice,
      }}
      initialPage="history"
    />,
  );
  await user.click(await screen.findByRole("button", { name: /模型明细/ }));
  await user.click(await screen.findByRole("button", { name: "设置参考价" }));
  const dialog = screen.getByRole("dialog");
  for (const [label, value] of [["新增输入", "1"], ["输出", "2"], ["缓存读取", "0.2"], ["缓存写入", "0"]]) {
    await user.type(within(dialog).getByRole("spinbutton", { name: label }), value);
  }
  await user.click(within(dialog).getByRole("button", { name: "保存" }));
  expect(saveReferencePrice).toHaveBeenCalledWith("custom-model", {
    input: 1,
    output: 2,
    cacheRead: 0.2,
    cacheWrite: 0,
  });
  expect(getTelemetry.mock.calls.length).toBeGreaterThan(telemetryBefore);
});

test("MiniSparkline breaks into separate SVG path segments across null speed gaps instead of drawing 0", () => {
  const { container } = render(
    <MiniSparkline values={[20, 32, null, null, 45, 51, null, 38]} />,
  );
  // 2 contiguous multi-point runs -> 2 stroked line paths + 2 filled area paths = 4 <path>, plus 1 isolated <circle>
  const strokedPaths = container.querySelectorAll('path[fill="none"]');
  const isolatedDots = container.querySelectorAll("circle");
  expect(strokedPaths).toHaveLength(2);
  expect(isolatedDots).toHaveLength(1);
});

test("buildAgentTreeRows indents child only when matching parentId exists and keeps unmatched rows flat", () => {
  const base: Omit<AgentTreeItem, "sessionId" | "parentId" | "isSubagent"> = {
    provider: "codex",
    title: "Session",
    projectTitle: "Proj",
    sessionPath: "p.jsonl",
    model: "gpt-5-codex",
    effort: "high",
    active: false,
    perfScore: 700,
    liveTokPerSec: null,
    outputTokens: 100,
    inputTokens: 1000,
    updatedMs: 1000,
  };
  const rows = buildAgentTreeRows([
    { ...base, sessionId: "root-1", parentId: null, isSubagent: false },
    { ...base, sessionId: "child-1", parentId: "root-1", isSubagent: true },
    { ...base, sessionId: "orphan-1", parentId: "missing-parent", isSubagent: true },
  ]);
  expect(rows.map((r) => [r.item.sessionId, r.depth, r.attachedToParent])).toEqual([
    ["root-1", 0, false],
    ["child-1", 1, true],
    ["orphan-1", 0, false],
  ]);
});

test("Glass sliders update pure CSS vars, frameless titlebar toggles window buttons, and P95 profiler persists across views", async () => {
  const user = userEvent.setup();
  const appearanceSpy = vi.fn(async () => {});
  const api = { ...demoGateway, setWindowAppearance: appearanceSpy };
  render(<App gateway={api} initialPage="settings" />);

  const callsBeforeDrag = appearanceSpy.mock.calls.length;
  const alphaSlider = screen.getByRole("slider", { name: "玻璃表面雾度" });
  fireEvent.change(alphaSlider, { target: { value: "80" } });
  expect(document.documentElement.style.getPropertyValue("--glass-alpha-scale")).toBe("0.8");
  // Dragging slider MUST NOT trigger OS Acrylic rebuild!
  expect(appearanceSpy.mock.calls.length).toBe(callsBeforeDrag);

  // Enable optional Windows frameless titlebar -> custom caption controls appear
  const framelessToggle = screen.getByRole("checkbox", { name: "Windows 一体化无边框标题栏" });
  await user.click(framelessToggle);
  expect(await screen.findByRole("button", { name: "关闭窗口" })).toBeTruthy();

  // Start global cross-page P95 profiler and switch to Cockpit -> floating profiler pill stays active
  await user.click(screen.getByRole("button", { name: "开启全局实测浮标" }));
  await user.click(screen.getByRole("button", { name: "实时驾驶舱" }));
  const overlay = screen.getByRole("status", { name: "全局帧耗时监测" });
  expect(overlay.textContent).toContain("实时驾驶舱");
});

test("buildUnifiedVault groups by workspace path, preserves POSIX case, disambiguates same-name folders, and collects unlinked sessions", () => {
  expect(normalizeWorkspacePath("E:\\Proj\\App\\")).toBe("e:/proj/app");
  expect(normalizeWorkspacePath("/Users/Me/App/")).toBe("/Users/Me/App");
  expect(normalizeWorkspacePath("/Users/Me/app")).toBe("/Users/Me/app");
  expect(normalizeWorkspacePath("")).toBe(UNLINKED_PROJECT_KEY);

  const mkSession = (id: string, updated: string) => ({
    id,
    title: id,
    path: `${id}.jsonl`,
    archived: false,
    subagent: false,
    updated,
    bytes: 100,
    source: "test",
    compressed: false,
  });

  const catalogs: Partial<Record<"codex" | "antigravity" | "opencode", Catalog>> = {
    codex: {
      provider: "codex",
      home: "C:\\.codex",
      warnings: [],
      projects: [
        { id: "p1", title: "app", path: "D:\\work\\app\\", sessions: [mkSession("s1", "2026-12-03 04:00")] },
        { id: "p2", title: "app", path: "E:\\personal\\app", sessions: [mkSession("s2", "2026-12-01 09:00")] },
      ],
    },
    antigravity: {
      provider: "antigravity",
      home: "C:\\.ag",
      warnings: [],
      projects: [
        { id: "p3", title: "app", path: "d:/work/app", sessions: [mkSession("s1", "2026-12-03 05:00")] },
        { id: "p4", title: "NoPath", path: "", sessions: [mkSession("s3", "2026-12-02 10:00")] },
      ],
    },
  };

  const vault = buildUnifiedVault(catalogs, "zh");
  // Sorted by latest activity descending: d:/work/app (05:00) -> unlinked (12-02) -> e:/personal/app (12-01)
  expect(vault.projects.map((p) => p.key)).toEqual([
    "d:/work/app",
    UNLINKED_PROJECT_KEY,
    "e:/personal/app",
  ]);
  // Same-name projects show path-tail disambiguator
  expect(vault.projects[0].disambiguator).toBe("work/app");
  expect(vault.projects[2].disambiguator).toBe("personal/app");
  // Composite keys prevent bare session ID collision between codex:s1 and antigravity:s1
  expect(vault.projects[0].sessions).toHaveLength(2);
  expect(new Set(vault.projects[0].sessions.map((s) => s.key)).size).toBe(2);
  expect(vault.projects[1].title).toBe("未关联项目");
});

test("Cross-source backup creates separate packages per selected source and retries only failed groups", async () => {
  const user = userEvent.setup();
  let agAttempts = 0;
  const operate = vi.fn(async (req) => {
    if (req.action === "backup" && req.provider === "antigravity") {
      agAttempts += 1;
      if (agAttempts === 1) throw new Error("Disk busy");
    }
    return { message: `Done ${req.provider}` } as never;
  });
  const api: Gateway = { ...demoGateway, operate };
  render(<App gateway={api} initialPage="manage" />);

  // Check 1 Codex + 1 Antigravity + 1 read-only OpenCode across the unified project
  await user.click(await screen.findByRole("checkbox", { name: "选择 Codex 对话管理功能" }));
  await user.click(screen.getByRole("checkbox", { name: "选择 Antigravity 对话管理功能" }));
  await user.click(screen.getByRole("checkbox", { name: "选择 OpenCode 对话管理功能" }));

  // Honest multi-source summary
  expect(screen.getByText(/已选 3 条，可备份 3 条，将生成 3 个包/)).toBeTruthy();

  await user.click(screen.getByRole("button", { name: "备份所选对话…" }));
  const dialog = screen.getByRole("dialog", { name: "按来源分组创建备份" });
  await user.type(within(dialog).getByRole("textbox", { name: /Codex/ }), "E:\\c.codexchat");
  await user.type(within(dialog).getByRole("textbox", { name: /Antigravity/ }), "E:\\a.agchat");
  await user.type(within(dialog).getByRole("textbox", { name: /OpenCode/ }), "E:\\o.opencodechat");
  await user.click(within(dialog).getByRole("button", { name: "开始分包备份" }));

  // Codex succeeded, Antigravity failed -> retry runs ONLY Antigravity!
  await within(dialog).findByText(/2 组已完成，1 组失败/);
  expect(operate).toHaveBeenCalledTimes(3);
  expect(operate).toHaveBeenCalledWith(
    expect.objectContaining({
      action: "backup",
      provider: "codex",
      ids: ["main-demo"],
      projectIds: [],
      includeFiles: false,
    }),
  );

  await user.click(within(dialog).getByRole("button", { name: "重试失败组" }));
  await within(dialog).findByText(/全部 3 个来源备份包均已生成完成/);
  // Total 3 calls (Codex x1, Antigravity x2) — Codex was NOT re-executed!
  expect(operate).toHaveBeenCalledTimes(4);
  expect(operate).toHaveBeenLastCalledWith(
    expect.objectContaining({ provider: "antigravity", action: "backup" }),
  );
});

test("Cockpit shows exact auditable cache % and navigates directly to a target project -> transcript -> return preserves state", async () => {
  const user = userEvent.setup();
  const baseSnap = await demoGateway.getTelemetry!();
  const secondProjectPath = "E:\\Projects\\second-repo";
  const customApi: Gateway = {
    ...demoGateway,
    async getTelemetry() {
      return {
        ...baseSnap,
        projectAttributions: [
          ...baseSnap.projectAttributions,
          {
            projectTitle: "second-repo",
            projectPath: secondProjectPath,
            providers: ["codex"],
            providerTokens: { codex: 120000 },
            sessionCount: 1,
            modelCalls: 5,
            totalTokens: 120000,
            inputTokens: 110000,
            outputTokens: 10000,
            cacheReadTokens: 80000,
            apiEstimatedUsd: 0.12,
            costProvenance: "estimated",
          },
        ],
      };
    },
    async read<T>(req: import("./types").ReadRequest): Promise<T> {
      if (req.action === "list" && req.provider === "codex") {
        const cat = demoCatalog("codex");
        cat.projects.push({
          id: "second-id",
          title: "second-repo",
          path: secondProjectPath,
          canBackupFiles: true,
          sessions: [
            {
              id: "sec-1",
              title: "Second Repo Conversation",
              path: "sessions/sec-1.jsonl",
              archived: false,
              subagent: false,
              updated: "2026-12-03 03:30",
              bytes: 640,
              source: "Codex",
              compressed: false,
            },
          ],
        });
        return cat as T;
      }
      return demoGateway.read<T>(req);
    },
  };

  render(<App gateway={customApi} initialPage="cockpit" />);
  // Auditable single-source math: 434200 / 526400 = 82.5%
  expect(await screen.findByText("82.5%")).toBeTruthy();
  expect(screen.getByText(/近期 3 会话/)).toBeTruthy();

  // Click second project bar -> jumps straight to second-repo in Unified Vault
  await user.click(screen.getByRole("button", { name: /second-repo/ }));
  const convBtn = await screen.findByRole("button", { name: "Second Repo Conversation" });
  await user.click(convBtn);
  const dialog = screen.getByRole("dialog");
  expect(await within(dialog).findByText(/PrismDeck 演示预览/)).toBeTruthy();

  // Close transcript -> still on second-repo cleanly
  await user.click(screen.getByRole("button", { name: "关闭预览" }));
  expect(screen.getByRole("button", { name: "Second Repo Conversation" })).toBeTruthy();
});

test("MiniRequestPulseBars derives bar heights strictly from daily requests (not tokens)", () => {
  const { container } = render(
    <MiniRequestPulseBars
      daily={[
        {
          date: "2026-12-01",
          label: "12/1",
          weekday: "周二",
          outputTokens: 1_000_000,
          inputTokens: 10_000_000,
          cacheReadTokens: 0,
          requests: 10,
          unpricedRequests: 0,
          apiEstimatedUsd: 10,
          avgTokPerSec: null,
          peakTokPerSec: null,
          byProvider: [],
          topModels: [],
        },
        {
          date: "2026-12-02",
          label: "12/2",
          weekday: "周三",
          outputTokens: 100,
          inputTokens: 100,
          cacheReadTokens: 0,
          requests: 100,
          unpricedRequests: 0,
          apiEstimatedUsd: 0.01,
          avgTokPerSec: null,
          peakTokPerSec: null,
          byProvider: [],
          topModels: [],
        },
      ]}
    />,
  );
  const bars = container.querySelectorAll<HTMLElement>(".mini-pulse-bar");
  expect(bars).toHaveLength(2);
  // Day 2 has 10x more requests despite 10,000x fewer tokens -> Day 2 bar MUST be 100%, Day 1 ~12%
  expect(bars[1].style.height).toBe("100%");
  expect(bars[0].style.height).toBe("12%");
});

test("Cross-source delete reviews each source separately, preserves shared project folders, and retries failed group only", async () => {
  const user = userEvent.setup();
  let agDeleteCalls = 0;
  const operate = vi.fn(async (req) => {
    if (req.action === "planDelete") {
      return {
        token: `tok-${req.provider}`,
        sessions: [{ id: req.ids[0], title: `${req.provider} Main`, subagent: false }],
        paths: [],
        remaining: 0,
      } as never;
    }
    if (req.action === "delete" && req.provider === "antigravity") {
      agDeleteCalls += 1;
      if (agDeleteCalls === 1) throw new Error("Antigravity locked");
    }
    return { message: `Deleted ${req.provider}` } as never;
  });
  const api: Gateway = { ...demoGateway, operate };
  render(<App gateway={api} initialPage="manage" />);

  await user.click(await screen.findByRole("checkbox", { name: "选择 Codex 对话管理功能" }));
  await user.click(screen.getByRole("checkbox", { name: "选择 Antigravity 对话管理功能" }));
  await user.click(screen.getByRole("button", { name: "删除所选" }));

  const dialog = screen.getByRole("dialog", { name: "逐来源删除确认" });
  expect(within(dialog).getByText(/完整保留共享项目代码目录/)).toBeTruthy();

  // Review all scopes -> calls planDelete for both providers with projectMode: "none"
  await user.click(within(dialog).getByRole("button", { name: "逐组核对全部范围" }));
  await within(dialog).findByText("codex Main");
  await within(dialog).findByText("antigravity Main");
  expect(operate).toHaveBeenCalledWith(
    expect.objectContaining({ action: "planDelete", provider: "codex", projectMode: "none" }),
  );
  expect(operate).toHaveBeenCalledWith(
    expect.objectContaining({ action: "planDelete", provider: "antigravity", projectMode: "none" }),
  );

  // Execute -> Codex succeeds, Antigravity fails -> only Antigravity needs re-review & retry
  await user.click(within(dialog).getByRole("button", { name: "按组确认移入回收站" }));
  await within(dialog).findByText(/1 组已完成，1 组失败/);

  await user.click(within(dialog).getByRole("button", { name: /核对范围 \(Antigravity\)/ }));
  await user.click(within(dialog).getByRole("button", { name: "重试失败组" }));
  await within(dialog).findByText(/全部 2 个来源的删除操作已完成/);
  // Codex delete was called ONLY ONCE (never retried!)
  const codexDeletes = operate.mock.calls.filter(
    ([r]) => r.action === "delete" && r.provider === "codex",
  );
  expect(codexDeletes).toHaveLength(1);
});

test("PopoverView exposes top drag-region grip bar, displays multi-agent counts, and renders per-agent live rates", async () => {
  const api: Gateway = {
    ...demoGateway,
    async getLiveState() {
      const base = await demoGateway.getLiveState!();
      return {
        ...base,
        active: true,
        provider: "codex",
        sessionId: "main-demo",
        outputTokPerSec: 128.4,
        speedProvenance: "measured",
        generatingCount: 2,
        toolCount: 1,
        agentRates: {
          "codex:main-demo": 72.5,
          "antigravity:ag-demo": 55.9,
        },
      };
    },
    async getUsageHistory(range, prov) {
      const rep = await demoGateway.getUsageHistory!(range, prov);
      return {
        ...rep,
        agents: [
          {
            provider: "codex",
            sessionId: "main-demo",
            parentId: null,
            title: "Main Codex",
            projectTitle: "demo",
            sessionPath: "main.jsonl",
            model: "gpt-6.2-astra",
            effort: "ultra",
            isSubagent: false,
            active: true,
            perfScore: 800,
            liveTokPerSec: null,
            outputTokens: 1000,
            inputTokens: 10000,
            updatedMs: Date.now(),
          },
          {
            provider: "antigravity",
            sessionId: "ag-demo",
            parentId: null,
            title: "AG Session",
            projectTitle: "demo",
            sessionPath: "ag.db",
            model: "gemini-4-neon-xhigh",
            effort: "xhigh",
            isSubagent: false,
            active: true,
            perfScore: 760,
            liveTokPerSec: null,
            outputTokens: 800,
            inputTokens: 8000,
            updatedMs: Date.now(),
          },
        ],
      };
    },
  };
  const { container } = render(<PopoverView customApi={api} />);
  expect(await screen.findByText(/生成中 2 · 工具 1/)).toBeTruthy();
  expect(await screen.findByText("72.5")).toBeTruthy();
  expect(await screen.findByText("55.9")).toBeTruthy();
  const dragBar = container.querySelector(".pop-drag-bar[data-drag-handle]");
  expect(dragBar).toBeTruthy();
});

test("Maintenance menu hides unsupported actions on native providers and never reroutes DSH repair to Codex", async () => {
  const user = userEvent.setup();
  const operate = vi.fn(async () => ({ message: "ok" }) as never);
  render(<App gateway={{ ...demoGateway, operate }} initialPage="manage" />);

  // Switch filter to OpenCode -> menu should NOT expose 检查修复 or 中断恢复
  await user.click(await screen.findByRole("button", { name: /^OpenCode/ }));
  await user.click(screen.getByRole("button", { name: "设置与维护" }));
  expect(screen.queryByRole("button", { name: "检查修复" })).toBeNull();
  expect(screen.queryByRole("button", { name: "中断恢复" })).toBeNull();
  expect(screen.getByText(/无需修复或中断恢复/)).toBeTruthy();

  // Switch filter to DSH -> menu exposes 中断恢复 (for DSH), NOT 检查修复 (which used to reroute to Codex)
  await user.click(screen.getByRole("button", { name: /^DSH/ }));
  await user.click(screen.getByRole("button", { name: "设置与维护" }));
  expect(screen.queryByRole("button", { name: "检查修复" })).toBeNull();
  expect(screen.getByRole("button", { name: "中断恢复" })).toBeTruthy();

  // Switch filter to Codex -> menu exposes 检查修复 (for Codex), NOT 中断恢复 (which used to reroute to Antigravity)
  await user.click(screen.getByRole("button", { name: /^Codex/ }));
  await user.click(screen.getByRole("button", { name: "设置与维护" }));
  expect(screen.getByRole("button", { name: "检查修复" })).toBeTruthy();
  expect(screen.queryByRole("button", { name: "中断恢复" })).toBeNull();
});

test("Unified vault allows independent OpenCode/Claude subagent backup groups and disambiguates colliding session IDs", async () => {
  const { summarizeSelection } = await import("./unifiedVault");
  const catalogs: Partial<Record<"claude-code" | "opencode", Catalog>> = {
    "claude-code": {
      provider: "claude-code",
      home: "C:\\.claude",
      warnings: [],
      projects: [
        {
          id: "p1",
          title: "demo",
          path: "E:\\work\\demo",
          sessions: [
            {
              id: "shared",
              title: "Main",
              path: "projects/-demo/shared.jsonl",
              archived: false,
              subagent: false,
              updated: "2026-12-07 01:00",
              bytes: 100,
              source: "Claude Code",
              compressed: false,
            },
            {
              id: "shared::subagent::agent-1",
              parentId: "shared",
              title: "Sub 1",
              path: "projects/-demo/shared/subagents/agent-1.jsonl",
              archived: false,
              subagent: true,
              updated: "2026-12-07 01:01",
              bytes: 50,
              source: "Claude Code",
              compressed: false,
            },
            // Even if a legacy catalog ever returned colliding raw IDs on distinct paths, keys remain unique!
            {
              id: "shared",
              title: "Duplicate Path Guard",
              path: "projects/-demo/shared/subagents/agent-2.jsonl",
              archived: false,
              subagent: true,
              updated: "2026-12-07 01:02",
              bytes: 50,
              source: "Claude Code",
              compressed: false,
            },
          ],
        },
      ],
    },
    opencode: {
      provider: "opencode",
      home: "C:\\.opencode",
      warnings: [],
      projects: [
        {
          id: "ocp",
          title: "demo",
          path: "E:\\work\\demo",
          sessions: [
            {
              id: "oc-child",
              parentId: "oc-parent",
              title: "OpenCode Subagent",
              path: "opencode.db#oc-child",
              archived: false,
              subagent: true,
              updated: "2026-12-07 01:05",
              bytes: 80,
              source: "OpenCode",
              compressed: false,
            },
          ],
        },
      ],
    },
  };

  const vault = buildUnifiedVault(catalogs, "zh");
  const sessions = vault.projects[0].sessions;
  expect(sessions).toHaveLength(4);
  expect(new Set(sessions.map((s) => s.key)).size).toBe(4);

  const subSelection = new Set(sessions.filter((s) => s.session.subagent).map((s) => s.key));
  const summary = summarizeSelection(subSelection, sessions, vault.byKey);
  expect(summary.backupGroups.map((g) => g.provider).sort()).toEqual(["claude-code", "opencode"]);
  expect(summary.backupGroups.reduce((sum, g) => sum + g.sessions.length, 0)).toBe(3);
});

test("Single-source backup summary matches single subagent, parent with descendants, and combined parent+child selection", async () => {
  const user = userEvent.setup();
  const operate = vi.fn(async () => ({ message: "ok" }) as never);
  const claudeCat: Catalog = {
    provider: "claude-code",
    home: "C:\\.claude",
    warnings: [],
    projects: [
      {
        id: "p1",
        title: "TreeProj",
        path: "E:\\work\\tree",
        canBackupFiles: false,
        sessions: [
          {
            id: "parent-1",
            title: "Parent Session",
            path: "projects/-tree/parent-1.jsonl",
            archived: false,
            subagent: false,
            updated: "2026-12-07 01:00",
            bytes: 300,
            source: "Claude Code",
            compressed: false,
          },
          {
            id: "parent-1::subagent::agent-1",
            parentId: "parent-1",
            title: "Child Agent 1",
            path: "projects/-tree/parent-1/subagents/agent-1.jsonl",
            archived: false,
            subagent: true,
            updated: "2026-12-07 01:01",
            bytes: 100,
            source: "Claude Code",
            compressed: false,
          },
          {
            id: "parent-1::subagent::agent-2",
            parentId: "parent-1",
            title: "Child Agent 2",
            path: "projects/-tree/parent-1/subagents/agent-2.jsonl",
            archived: false,
            subagent: true,
            updated: "2026-12-07 01:02",
            bytes: 100,
            source: "Claude Code",
            compressed: false,
          },
        ],
      },
    ],
  };
  const api: Gateway = {
    ...demoGateway,
    operate,
    async read<T>(req: import("./types").ReadRequest): Promise<T> {
      if (req.action === "list") {
        return (
          req.provider === "claude-code"
            ? claudeCat
            : { provider: req.provider, home: "", projects: [], warnings: [] }
        ) as T;
      }
      return demoGateway.read<T>(req);
    },
  };
  render(<App gateway={api} initialPage="manage" />);

  // Case 1: Parent only selected -> default expands to 1 main + 2 subagents = 3!
  await user.click(await screen.findByRole("checkbox", { name: "选择 Parent Session" }));
  await user.click(screen.getByRole("button", { name: "备份所选对话…" }));
  let dialog = screen.getByRole("dialog", { name: "创建备份" });
  expect(within(dialog).getByText("本次备份 3 条对话")).toBeTruthy();
  expect(within(dialog).getByText(/主对话 1 条 · 子代理 2 条/)).toBeTruthy();
  await user.click(within(dialog).getByRole("checkbox", { name: /同时包含关联子代理/ }));
  expect(within(dialog).getByText("本次备份 1 条对话")).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "关闭操作窗口" }));

  // Case 2: Single subagent only -> summary MUST show 1 (never 0!).
  await user.click(screen.getByRole("checkbox", { name: "选择 Parent Session" }));
  await user.click(screen.getByRole("button", { name: /子代理\s*2/ }));
  await user.click(await screen.findByRole("checkbox", { name: "选择 Child Agent 1" }));
  await user.click(screen.getByRole("button", { name: "备份所选对话…" }));
  dialog = screen.getByRole("dialog", { name: "创建备份" });
  expect(within(dialog).getByText("本次备份 1 条对话")).toBeTruthy();
  expect(within(dialog).getByText(/主对话 0 条 · 子代理 1 条/)).toBeTruthy();
  await user.click(screen.getByRole("button", { name: "关闭操作窗口" }));

  // Case 3: Both parent + child selected -> deduplicated total is 3 (1 main + 2 subagents).
  await user.click(screen.getByRole("button", { name: /主对话\s*1/ }));
  await user.click(await screen.findByRole("checkbox", { name: "选择 Parent Session" }));
  await user.click(screen.getByRole("button", { name: "备份所选对话…" }));
  dialog = screen.getByRole("dialog", { name: "创建备份" });
  expect(within(dialog).getByText("本次备份 3 条对话")).toBeTruthy();
});

test("Single-source delete preview discloses cross-source folder references and blocks project deletion until switched to Keep", async () => {
  const user = userEvent.setup();
  const operate = vi.fn(async (req) => {
    if (req.action === "planDelete" && req.projectMode !== "none") {
      return {
        token: "tok-blocked",
        sessions: [{ id: "main-demo", title: "Codex Main", subagent: false }],
        paths: ["D:/Projects/demo"],
        remaining: 3,
        externalRemaining: 3,
        externalRefs: [{ provider: "dsh", count: 3 }],
        unknownProviders: ["claude-code"],
        projectBlocked: true,
        projectBlockReason: "其他来源仍有对话引用此目录（DSH 3 条），已阻止删除项目目录。",
      } as never;
    }
    if (req.action === "planDelete") {
      return {
        token: "tok-keep",
        sessions: [{ id: "main-demo", title: "Codex Main", subagent: false }],
        paths: [],
        remaining: 0,
      } as never;
    }
    return { message: "Deleted conversations only" } as never;
  });
  render(<App gateway={{ ...demoGateway, operate }} initialPage="manage" />);

  // Filter to Codex + All (including archived) so selecting BOTH main conversations enables project folder mode!
  await user.click(await screen.findByRole("button", { name: /^Codex/ }));
  await user.click(screen.getByRole("button", { name: /^全部 \(2\)/ }));
  await user.click(await screen.findByRole("checkbox", { name: "选择 Codex 对话管理功能" }));
  await user.click(screen.getByRole("checkbox", { name: "选择 Codex 已归档的界面方案" }));
  await user.click(screen.getByRole("button", { name: "删除所选" }));
  const dialog = screen.getByRole("dialog");

  // Switch project mode to Recycle Bin -> review shows DSH 3 refs + unknown Claude Code + disables confirmation button!
  await user.click(within(dialog).getByRole("combobox", { name: "关联项目目录" }));
  await user.click(screen.getByRole("option", { name: "移入 Windows 回收站" }));
  await user.click(within(dialog).getByRole("button", { name: "核对删除范围" }));
  expect(await within(dialog).findByText(/其中其他来源引用：DSH 3 条/)).toBeTruthy();
  expect(within(dialog).getByText(/未核实来源（索引不完整）：Claude Code/)).toBeTruthy();
  const confirmBtn = within(dialog).getByRole("button", { name: "确认移入回收站" }) as HTMLButtonElement;
  expect(confirmBtn.disabled).toBe(true);

  // Switch back to Keep -> deleting conversations alone succeeds cleanly!
  await user.click(within(dialog).getByRole("combobox", { name: "关联项目目录" }));
  await user.click(screen.getByRole("option", { name: "保留" }));
  await user.click(within(dialog).getByRole("button", { name: "核对删除范围" }));
  const enabledBtn = (await within(dialog).findByRole("button", { name: "确认移入回收站" })) as HTMLButtonElement;
  expect(enabledBtn.disabled).toBe(false);
  await user.click(enabledBtn);
  await screen.findByText("Deleted conversations only");
});
