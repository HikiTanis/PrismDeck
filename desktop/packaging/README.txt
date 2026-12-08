PrismDeck（棱镜台）· 原 AI Conversation Manager
公开测试版 3.0.0-beta.3 · Codex / Antigravity / DSH / OpenCode / Claude Code / Gemini CLI · Windows x64

【免安装便携版】
完整解压后运行 Start.cmd 或 conversation-manager-desktop.exe。
请保留同目录 engine 文件夹。Node.js 与兼容引擎依赖已随包附带，无需开发工具链。

【安装版】
运行 Setup.exe，支持中英文、当前用户独立安装与 Windows 应用卸载（安装后显示为 PrismDeck）。
需要 Windows 10/11 x64、.NET Framework 4.8 与 WebView2。
安装版可自动引导下载缺失的 WebView2；免安装版需本机已有 WebView2。

【v3.0.0-beta.3 核心亮点】
- 全六源实时测速与液态玻璃界面：同时监测六大 AI Harness 实时输出速度（含 Antigravity 实测速度、OpenCode SSE 并发会话合并）；悬浮球与托盘浮窗智能互斥并支持原生平滑拖拽，提供 Windows 任务栏时钟旁停靠组件。
- 可核对的用量与计费分析台：内置 Agent Speed / CC Switch / models.dev 离线价格表并支持自定义模型参考价，UI 与 CSV 明确披露未定价请求覆盖率，API 估算费用与订阅窗口额度严格隔离。
- 全六源统一对话金库与完整读写：默认按工作区路径跨软件聚合，支持跨来源勾选、按来源分包备份、可选「包含子代理后代」整树导出、逐来源删除预览与失败组单独重试。
- 安全边界加固：流式 O(1) 内存导出（单文件 1 GiB / 整包 4 GiB / 10,000 条会话，导出导入统一上限）；Claude Code / Gemini CLI 两阶段原子整树回收站（含断电 .purging-* 自动重聚恢复）；Gemini CLI 兼容 JSON & 新版 JSONL ($set) 及 Windows OS 级别名冲突防护；项目目录删除具备全六源跨软件保护（含 Antigravity 多根工作区及 Windows Unicode 目录身份检查）。
- 本地 SQLite FTS5 全六源正文搜索（单条上限 200 万字符）与一键 Air-Gap 彻底离线模式。

【升级与操作前提】
- 本版本为公开测试版（Pre-release），独立安装为 PrismDeck，不会覆盖旧版 AI Conversation Manager；请勿同时用两个版本写入同一数据目录。
- 执行任何备份、导入、归档、删除或恢复前，请先完全退出对应的 AI 客户端。
- OpenCode 写入仅支持已初始化的 SQLite（opencode.db）；回收站记录暂存于同库 prismdeck_trash_v1 表，如需库外副本请导出 .opencodechat。
- 在线更新器支持 HikiTanis/PrismDeck 及旧仓库 HikiTanis/ai-conversation-manager 双路径校验；待 v3.0.0 正式版发布后可直接在软件内检查升级。

【数据与隐私】
本包不包含任何个人对话或测试数据。所有正式备份包、回收站、预览缓存与本地 FTS5 搜索索引均未加密，请妥善保管。
不读取任何客户端 Cookie、OAuth Token 或 API Key；可在「搜索与隐私中心」开启彻底离线模式。
免安装不表示所有设置与缓存都写入解压目录（应用缓存与设置位于 %LOCALAPPDATA%）。
完整双语文档与发布页：
https://github.com/HikiTanis/PrismDeck

-------------------------------------------------------------------------------

PrismDeck (formerly AI Conversation Manager)
Public Beta 3.0.0-beta.3 · Codex / Antigravity / DSH / OpenCode / Claude Code / Gemini CLI · Windows x64

[Portable Build]
Extract the entire folder and run Start.cmd or conversation-manager-desktop.exe.
Keep engine/ beside the executable. Node.js (with Zstandard) and engine dependencies are bundled.

[Installer Build]
Run Setup.exe for per-user bilingual installation (installs independently as PrismDeck).
Requires Windows 10/11 x64, .NET Framework 4.8, and Microsoft Edge WebView2 Runtime.
The installer can bootstrap missing WebView2; portable builds require WebView2 to be present.

[What's New in v3.0.0-beta.3]
- Live 6-harness speed monitoring (including Antigravity local measured speed and concurrent OpenCode SSE merge), mutually exclusive Liquid Glass Floating Orb HUD and Tray Popover with smooth native dragging, plus a Windows taskbar clock-adjacent widget.
- Reconciled usage & cost analytics using bundled Agent Speed / CC Switch / models.dev price catalogs plus editable custom model reference prices, with unpriced coverage disclosed in UI and CSV exports.
- Unified 6-harness Vault with workspace-based grouping, cross-source selection, per-source backups with optional descendant trees, per-source delete previews, and failed-group-only retry.
- Hardened storage safety: streaming O(1)-RAM exports with unified export/import limits (1 GiB/session, 4 GiB/package, 10,000 sessions), two-phase atomic tree trash with crash-interrupted .purging-* recovery for Claude Code & Gemini CLI, Gemini CLI JSON + JSONL ($set) support with Windows OS-aware alias conflict guard, and cross-provider shared project-folder protection across all 6 harnesses.
- Opt-in local SQLite FTS5 full-text search across all 6 sources (2M-char cap) and one-click Air-Gap Offline Mode.

[Important Notes]
- Always exit the corresponding AI client before running backup, import, archive, delete, or restore operations.
- Do not write to the same data directory from both stable v2.x and beta v3.0 simultaneously.
- All backup packages, trash entries, preview caches, and FTS5 indexes are unencrypted. PrismDeck never reads browser cookies, OAuth tokens, or API keys.
- Full bilingual docs & releases: https://github.com/HikiTanis/PrismDeck

Licenses:
LICENSE.txt — application (MIT)
engine/THIRD-PARTY-NOTICES.txt — engine, Rust, and pricing catalog notices
engine/runtime/LICENSE-node.txt — Node.js and bundled components
