# PrismDeck（AI Conversation Manager v3.0）架构说明

**简体中文** · [English](ARCHITECTURE.md)

## 混合桌面端、Rust 原生内核与兼容写入引擎

PrismDeck 将桌面界面升级为 **React 19 + TypeScript** 多窗口液态玻璃架构，由 **Tauri 2 + Rust** 宿主驱动。六大 AI Harness 共享一套 Rust 原生内核，负责实时测速、用量与计费统计、FTS5 全文检索、跨来源共享项目目录保护，以及 `OpenCode`、`Claude Code`、`Gemini CLI` 的原生备份/还原/原子回收站；同时继续复用久经验证的 **C# (.NET Framework 4.8) 与随包附带的 Node.js 兼容引擎** 处理 `Codex`、`Google Antigravity` 与 `DSH` 的存储事务。

```text
React 19 / TypeScript（Liquid Glass 多窗口界面）
  ├── 主窗口（实时驾驶舱、用量历史、统一对话金库、搜索与隐私）
  ├── 悬浮球 Orb HUD  <── 智能互斥 ──>  托盘速览浮窗（支持图钉固定）
  ├── Windows 任务栏时钟旁停靠状态贴片
  └─> Tauri 2 / Rust 宿主（类型化 IPC、命令白名单、材质效果、校验更新器）
        ├── Rust 原生内核（覆盖全部 6 大 Harness）
        │     ├── harnesses.rs           动态 6 源注册表、目录发现与原生阅读器
        │     ├── local_live.rs          6 源本地文件/WAL/日志流实时测速监听
        │     ├── opencode_live.rs       可选回环 OpenCode SSE 与多并发会话合并
        │     ├── telemetry.rs           近期扫描、Token/费用/缓存与项目归因
        │     ├── history.rs             全历史按日/模型/推理强度聚合与 CSV 导出
        │     ├── report_cache.rs        持久化 usage-history.sqlite 遥测元数据缓存
        │     ├── pricing.rs / reference_prices.rs / antigravity_models.rs
        │     │                          离线价格库 + model-prices.sqlite 自定义参考价 + 步骤模型反查
        │     ├── search_index.rs        本地 SQLite FTS5 全六源检索（单条上限 200 万字符）
        │     ├── native_export.rs       流式 O(1) 内存备份/导入（.opencodechat/.claude-codechat/.gemini-clichat）
        │     ├── native_trash.rs        两阶段原子整树回收站、跨进程文件锁与 .purging-* 断电恢复
        │     ├── opencode_store.rs      OpenCode SQLite 事务导入与 prismdeck_trash_v1
        │     ├── local_archive.rs       PrismDeck 本地归档表（vault.sqlite）
        │     ├── project_paths.rs       OS 目录身份、NTFS 区分大小写检测与 Unicode 大小写折叠
        │     ├── gemini_projects.rs     OS 路径语义感知的 Gemini CLI projects.json 别名注册表
        │     ├── window_shell.rs        Windows Acrylic/Mica、悬浮球/浮窗互斥与任务栏停靠
        │     └── updater.rs             双仓库白名单（PrismDeck + 旧仓）与 SHA-256 更新器
        └── 兼容读写引擎（Codex / DSH / Antigravity）
              ├── --desktop-read         目录读取、统计与缓存预览
              └── --desktop-operation    备份、导入、删除、回收站、修复与中断恢复
                    ├── C# Codex 存储、Zstd 解码合并与官方 CLI 删除
                    ├── Node DSH workspace v2 / session v4 (Zstd) 适配器
                    └── Node Antigravity SQLite 存储与合并适配器
```

前端不具备任意 Shell 或文件系统执行权限。Rust 宿主严格校验所有来源、动作与标识，限制读取边界（32 MiB IPC 上限、90 秒读超时），通过操作锁串行化写任务，在写操作或更新安装期间拦截窗口关闭，并在允许删除项目目录前执行跨来源引用核查。

## 源码目录结构

- `desktop/src/`：
  - `App.tsx`：统一多来源工作区、并发加载 6 大 Harness、内联来源筛选胶囊、跨筛选保留勾选状态，以及驾驶舱直达项目/原文并返回。
  - `unifiedVault.ts`：按平台规则规范化工作区路径、跨软件项目聚合、同名目录路径尾段消歧、复合会话键（`provider::home::id`）与分组选中汇总。
  - `CockpitView.tsx`：图形化实时驾驶舱（速度表盘、实时曲线、可核对 Token/缓存同心环、多源占比与零凭据订阅额度弧形表、工作区项目消耗排行、最近脉冲抽屉）。
  - `UsageHistoryView.tsx` & `ModelPriceEditor.tsx`：用量与费用分析台（`ResizeObserver` 1:1 双轴复合图、联动每日热力图、交互式模型占比环、按请求数驱动的脉冲微图、自定义模型参考价编辑器、带未定价覆盖率披露的 CSV 导出）。
  - `Operations.tsx`：独立区分「备份所选对话…」与「备份整个项目及文件…」、「包含后代」开关、按来源分组执行备份/删除/归档、跨来源目录拦截说明、仅重试失败组，以及分来源导入/回收站/修复/恢复面板。
  - `ConversationView.tsx` & `components/MarkdownText.tsx`：连续虚拟滚动阅读器（`@tanstack/react-virtual`）、数字导航、Claude `tool_result` 完整渲染、安全 Markdown 排版、思考/工具折叠卡片与 Markdown 复制。
  - `SearchAndPrivacyView.tsx`：本地 SQLite FTS5 搜索（`Ctrl+K`）、Air-Gap 彻底离线开关、自定义各来源数据目录、Claude statusline 配置与玻璃/悬浮窗口设置。
  - `OrbHudView.tsx`、`PopoverView.tsx`、`HudView.tsx`、`TaskbarWidgetView.tsx`、`useWindowDrag.ts`、`liveTelemetry.tsx`：隔离的实时遥测订阅上下文、互斥悬浮球与托盘浮窗、原生平滑拖拽与 Windows 任务栏贴片。
- `desktop/src-tauri/src/`：Rust 宿主、6 源原生内核、价格计算、遥测、FTS5 检索、原生导出/回收站、OS 路径安全、窗口壳层与校验更新器。
- `desktop/src-tauri/pricing/`：随程序内置的 MIT 许可离线价格快照（`prices.json`、`supplement.json`、`LICENSE`）。
- `src/CodexConversationManager/`：C# Codex 引擎、包校验、谱系追踪、事务、删除、修复、预览缓存与保留的 WPF 回归源码。
- `adapters/dsh/` 与 `adapters/antigravity/`：随包附带的 Node.js 存储、打包、合并与恢复适配器。
- `desktop/tests/`、`desktop/src/*.test.tsx`、`tests/`：前端、Rust、兼容桥接、Antigravity、DSH 与保留的 WPF 测试套件。
- `scripts/`：构建、测试、打包、价格补充脚本与发布核验脚本（`Verify-Release.ps1`、`package.ps1`）。

## 多来源隔离与跨来源防误删

虽然统一对话金库按工作区路径或时间线聚合了全部 6 大 Harness，但**底层存储格式、数据目录、备份包、回收站与写操作始终按来源严格隔离**：

- 每个来源拥有独立的备份扩展名（`.codexchat`/`.codexproject`、`.agchat`/`.agproject`、`.dshchat`/`.dshproject`、`.opencodechat`、`.claude-codechat`、`.gemini-clichat`）和独立回收站。
- 跨来源选中项按来源分组执行：备份按来源分别成包（除非显式点击「备份整个项目及文件…」，否则仅传所选会话 ID）；跨来源删除逐来源预览并默认 `projectMode: "none"` 保护共享目录，单组失败可仅重试失败组。
- **跨来源共享项目目录保护（`main.rs` + `project_paths.rs`）**：每当在 Codex、Antigravity 或 DSH 中申请删除项目目录，Rust 宿主会检查其余全部 5 个已配置来源（包含 Antigravity 多根工作区的全部 `workspace_uris`），在 Windows 上借助操作系统目录规范化、NTFS 区分大小写标志（`FileCaseSensitiveInfo`）与 Unicode 序数大小写折叠（`CompareStringOrdinal`）精准识别目录及父/子重叠；若其他来源仍有引用或索引不完整，立即阻止目录删除。

## Codex 会话目录与删除

列表和范围预览共用本地 SQLite 索引。程序核对解码器读取的原始字节摘要后才复用加密的文件头元数据。执行删除时从原文件独立计算范围，每条请求发出前再次核查 SQLite 关联、历史依赖和目标文件摘要。同一数据目录的一批请求共用一个后台进程。确认缺失或不匹配时，程序停止后续请求。

界面先按已确认且唯一的会话 ID 更新对应项目，再后台刷新受影响的来源。复查失败时，该来源保持只读，直到刷新成功。

## 遥测口径、计费与缓存

- **可审计口径**：所有指标明确区分实测值、估算值（`≈`）与不可用（`—`）；API 等效费用估算与订阅额度（Codex 本地 `5h / 7d` 窗口、可选 Claude Code statusline JSON）严格分离。
- **本地计费**：使用内置 Agent Speed（`prices.json`）、CC Switch 与 `models.dev`（`supplement.json`）离线快照本地匹配单价，用户自定义参考价保存在 `%LOCALAPPDATA%\PrismDeck\model-prices.sqlite`。未定价请求会在界面汇总与 CSV 导出中如实披露。
- **用量元数据缓存**：`%LOCALAPPDATA%\PrismDeck\usage-history.sqlite` 仅缓存每条响应的元数据（不含对话正文），重启后快速复用未变动文件。
- **预览缓存（`DesktopPreviewCache`）**：保存在 `%LOCALAPPDATA%\CodexConversationManager\PreviewCache-v1`（24 小时过期、约 512 MiB 上限，源文件变更或删除时自动失效）。
- **全文索引（`search_index.rs`）**：保存在 `%LOCALAPPDATA%\PrismDeck\` 的按需本地 SQLite FTS5 数据库，覆盖全部 6 大来源（单条上限 2,000,000 字符），删除会话后自动清理并在清理失败时明确告警。

## 版本同步与发布校验

根目录 `VERSION` 是 `desktop/package.json`、`desktop/package-lock.json`、`desktop/src-tauri/Cargo.toml`、`desktop/src-tauri/Cargo.lock`、`desktop/src-tauri/tauri.conf.json`、`src/CodexConversationManager/CodexConversationManager.csproj`、各语言 README、`CHANGELOG.md` 与 `docs/releases/v<version>.md` 的唯一版本真源。

运行 `scripts/package.ps1 -SkipUiTests` 即可完成全量构建、全套件测试、NSIS 安装包与便携 ZIP 打包、`SHA256SUMS.txt` / `update.json` 生成及 `scripts/Verify-Release.ps1` 端到端校验。GitHub Actions 会将正式标签发布为 `Latest`，将语义化预发布标签（如 `v3.0.0-beta.3`）发布为 GitHub Pre-release。
