# PrismDeck（AI Conversation Manager v3.0）· 桌面开发说明

**简体中文** · [English](README.en.md)

本目录是 **PrismDeck（原 AI Conversation Manager）** 正式桌面应用：React 19 + TypeScript 液态玻璃多窗口界面，Tauri 2 + Rust 原生 6 源内核与安全宿主。用户文档见 [中文首页](../README.md)，整体架构见 [架构说明](../docs/ARCHITECTURE.zh-CN.md)。

## 开发环境

Windows x64、Node.js 24（x64 且内置 Zstd）、.NET SDK 8、Rust stable MSVC、Microsoft C++ Build Tools（Desktop development with C++）。运行程序另需 .NET Framework 4.8 与 WebView2。

在仓库根目录运行：

```powershell
# 构建界面、兼容引擎与桌面程序，并运行前端／桥接／Rust／更新器冒烟测试
.\desktop\scripts\build.ps1

# 完整发布级构建、全量测试与 NSIS/Portable 打包校验（无交互桌面的 CI 使用 -SkipUiTests）
.\scripts\package.ps1 -SkipUiTests
```

桌面可运行目录输出在 `artifacts/desktop/`，发行文件输出在 `release/v<version>/`。仓库根 `VERSION` 必须与 `desktop/package.json`、`desktop/package-lock.json`、`desktop/src-tauri/Cargo.toml`、`desktop/src-tauri/Cargo.lock`、`desktop/src-tauri/tauri.conf.json` 完全一致。

在 `desktop/` 目录日常开发：

```powershell
npm ci
npm run prepare:engine
npm run desktop:dev
```

浏览器纯前端演示：`npm run dev`（使用 [demo.ts](src/demo.ts) 合成数据，不读取本机真实对话）。

## 验证命令

```powershell
# 在 desktop/ 目录运行
npm run build
npm test
npm run test:bridge
cargo test --manifest-path src-tauri/Cargo.toml --locked

# 在仓库根目录运行 DSH 后端测试
node --test tests/dsh/backend.test.cjs
```

- `npm test`（Vitest + Testing Library）：覆盖统一跨软件对话库分组/筛选/勾选、跨来源分组备份/删除及失败组重试、跨来源共享目录拦截提示、自定义模型价格编辑器、实时驾驶舱数据一致性与跳转返回、1:1 用量历史图表与热力图联动，以及软件更新交互。
- `npm run test:bridge`：使用隔离合成目录，验证 Codex、DSH、Antigravity 的备份、3 层后代树导入/复制/合并、删除、恢复、Zstandard 与 Windows 8.3 短路径回归。
- `cargo test --locked`：验证 Rust 6 源遥测与实测速度、三方价格库与自定义参考价、历史聚合、全六源 FTS5 索引（200 万字符上限）、流式原生备份/导入与统一上限、两阶段原子整树回收站（含 `.purging-*` 断电恢复）、OS 级路径重叠与 Gemini 别名冲突拦截，以及双仓库更新器安全校验。

## 目录与核心模块

- **前端 (`desktop/src/`)**
  - `App.tsx`：极简导航、并发加载全部 6 大 Harness、统一对话金库、精确跳转与筛选保留。
  - `unifiedVault.ts`：规范化工作区路径跨软件聚合、同名目录消歧、复合会话键与分组选中汇总。
  - `CockpitView.tsx`：图形化实时驾驶舱（速度表盘、实时曲线、同心缓存环、多源占比与零凭据额度弧、项目排行、活跃脉冲）。
  - `UsageHistoryView.tsx` & `ModelPriceEditor.tsx`：`ResizeObserver` 1:1 复合柱线图、联动每日热力图、模型占比环图、推理强度分布、自定义模型参考价编辑与带未定价覆盖率说明的 CSV 导出。
  - `Operations.tsx`：独立「备份所选对话…」与「备份整个项目及文件…」、「包含后代」开关、多来源分组备份/删除/归档、跨来源目录拦截提示与仅重试失败组。
  - `ConversationView.tsx` & `components/MarkdownText.tsx`：虚拟滚动连续阅读、数字导航、Claude `tool_result` 完整渲染、安全 Markdown 排版与复制。
  - `SearchAndPrivacyView.tsx`：跨 6 源 FTS5 搜索（`Ctrl+K`）、Air-Gap 彻底离线开关、玻璃外观设置与来源目录管理。
  - `OrbHudView.tsx`、`PopoverView.tsx`、`HudView.tsx`、`TaskbarWidgetView.tsx`、`useWindowDrag.ts`、`liveTelemetry.tsx`：实时订阅上下文、互斥悬浮球与托盘浮窗、原生平滑拖拽与任务栏停靠组件。
- **Rust 宿主 (`desktop/src-tauri/src/`)**
  - `main.rs`：类型化 IPC、命令白名单、跨来源共享项目目录保护、操作锁与关闭保护。
  - `harnesses.rs` / `local_live.rs` / `opencode_live.rs` / `telemetry.rs`：6 源目录、本地文件/WAL/SSE 实时测速与并发合并。
  - `pricing.rs` / `reference_prices.rs` / `antigravity_models.rs` / `history.rs` / `report_cache.rs`：三方离线价格库、自定义参考价、Antigravity 步骤模型反查、全历史聚合与元数据缓存。
  - `native_export.rs` / `native_trash.rs` / `opencode_store.rs` / `local_archive.rs`：流式原生导出/导入、两阶段原子回收站与 `.purging-*` 恢复、OpenCode SQLite 事务与本地归档。
  - `project_paths.rs` / `gemini_projects.rs`：Windows OS 目录身份、NTFS 区分大小写检测、Unicode 折叠与 Gemini 别名注册表。
  - `search_index.rs` / `window_shell.rs` / `updater.rs`：全 6 源 FTS5 索引、Acrylic/Mica 多窗口生命周期与双仓库 SHA-256 更新器。
- **兼容写入引擎 (`src/CodexConversationManager/` & `adapters/`)**
  - `DesktopReadBridge.cs` / `DesktopPreviewCache.cs` / `DesktopOperations.cs` / `DesktopPackages.cs`：复用经验证的 C# Codex 与 Node DSH/Antigravity 存储事务。

## 打包

`desktop/scripts/package.ps1` 生成 NSIS 安装包（`PrismDeck`）、便携 ZIP、`SHA256SUMS.txt` 与 `update.json`（自动识别语义化预发布并标记 `prerelease: true`），附带 Node.js 运行时、C# 引擎依赖与全部第三方许可证。已有最新构建可传 `-SkipBuild`。

默认正式打包入口为仓库根目录 `scripts/package.ps1`。切勿将 `engine/`、`target/`、`dist/`、`release/`、`output/` 或真实本地数据提交到 Git。
