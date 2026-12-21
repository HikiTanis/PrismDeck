PrismDeck（棱镜台）· 原 AI Conversation Manager
正式版 3.0.3 · Codex / Antigravity / DSH / OpenCode / Claude Code / Gemini CLI · Windows x64

【免安装便携版】
完整解压后运行 Start.cmd 或 conversation-manager-desktop.exe。
请保留同目录 engine 文件夹。Node.js 与兼容引擎依赖已随包附带，无需开发工具链。

【安装版】
运行 Setup.exe，支持中英文、当前用户独立安装与 Windows 应用卸载（安装后显示为 PrismDeck）。
需要 Windows 10/11 x64、.NET Framework 4.8 与 WebView2。
安装版可自动引导下载缺失的 WebView2；免安装版需本机已有 WebView2。

【v3.0.3 更新】
- 新增 Gemini Helium（氦）、DeepSeek V4.1 Flash 1214、Qwen4 Max、GLM-5.4、MiniMax M4 和 M4 Highspeed 计价。更新 OpenCode 等供应商线路，保留已下线模型的历史参考价。按请求时间区分 Gemini 缓存写入价格，按明确记录的缓存期限计算 GPT-6.2 Sol、6.1 Terra 和 6 Luna 的 12 小时写入费用。
- 费用为 API 等效估算，实际扣费以服务商账单为准。

【主要功能】
- 全六源实时测速与液态玻璃界面：同时监测六大 AI Harness 实时输出速度（含 Antigravity 实测速度、OpenCode SSE 并发会话合并）；悬浮球与托盘浮窗智能互斥并支持原生平滑拖拽，提供 Windows 任务栏时钟旁停靠组件。
- 新增 GPT-6.3 Astra 的 API 等效费用估算。内置 Agent Speed / CC Switch / models.dev 离线价格表，可自定义模型参考价。界面和 CSV 标明未定价请求。实际扣费以服务商账单为准。
- 全六源统一对话金库与完整读写：默认按工作区路径跨软件聚合，支持跨来源勾选、按来源分包备份、可选「包含子代理后代」整树导出、逐来源删除预览与失败组单独重试。
- 安全边界加固：流式 O(1) 内存导出（单文件 1 GiB / 整包 4 GiB / 10,000 条会话，导出导入统一上限）；Claude Code / Gemini CLI 两阶段原子整树回收站（含断电 .purging-* 自动重聚恢复）；Gemini CLI 兼容 JSON & 新版 JSONL ($set) 及 Windows OS 级别名冲突防护；项目目录删除具备全六源跨软件保护（含 Antigravity 多根工作区及 Windows Unicode 目录身份检查）。
- 本地 SQLite FTS5 全六源正文搜索（单条上限 200 万字符）与一键 Air-Gap 彻底离线模式。

【升级与操作前提】
- 从旧版升级后，请确认启动的是 PrismDeck 3.0.3。若旧快捷方式仍打开 2.x，可从开始菜单启动 PrismDeck 或手动运行安装包。请避免两个版本同时写入同一数据目录。
- 执行任何备份、导入、归档、删除或恢复前，请先完全退出对应的 AI 客户端。
- OpenCode 写入仅支持已初始化的 SQLite（opencode.db）；回收站记录暂存于同库 prismdeck_trash_v1 表，如需库外副本请导出 .opencodechat。
- 在应用中选择「检查更新」可查看最新正式版。为了兼容旧版更新器，下载包沿用 AI-Conversation-Manager 文件名前缀，GitHub 将旧仓库地址重定向至 HikiTanis/PrismDeck。

【数据与隐私】
本包不包含任何个人对话或测试数据。所有正式备份包、回收站、预览缓存与本地 FTS5 搜索索引均未加密，请妥善保管。
不读取任何客户端 Cookie、OAuth Token 或 API Key；可在「搜索与隐私中心」开启彻底离线模式。
免安装不表示所有设置与缓存都写入解压目录（应用缓存与设置位于 %LOCALAPPDATA%）。
完整双语文档与发布页：
https://github.com/HikiTanis/PrismDeck

-------------------------------------------------------------------------------

PrismDeck (formerly AI Conversation Manager)
Stable Release 3.0.3 · Codex / Antigravity / DSH / OpenCode / Claude Code / Gemini CLI · Windows x64

[Portable Build]
Extract the entire folder and run Start.cmd or conversation-manager-desktop.exe.
Keep engine/ beside the executable. Node.js (with Zstandard) and engine dependencies are bundled.

[Installer Build]
Run Setup.exe for per-user bilingual installation (installs independently as PrismDeck).
Requires Windows 10/11 x64, .NET Framework 4.8, and Microsoft Edge WebView2 Runtime.
The installer can bootstrap missing WebView2; portable builds require WebView2 to be present.

[What's New in v3.0.3]
- Added pricing for Gemini Helium, DeepSeek V4.1 Flash 1214, Qwen4 Max, GLM-5.4, MiniMax M4 and M4 Highspeed. Updated provider routes, including OpenCode, and retained historical fallback rates. Gemini cache writes use the request date. GPT-6.2 Sol, 6.1 Terra and 6 Luna use 12-hour write rates when the log records that retention period.
- API-equivalent estimates may differ from your provider bill.

[Features]
- Live 6-harness speed monitoring (including Antigravity local measured speed and concurrent OpenCode SSE merge), mutually exclusive Liquid Glass Floating Orb HUD and Tray Popover with smooth native dragging, plus a Windows taskbar clock-adjacent widget.
- API-equivalent cost estimates now include GPT-6.3 Astra. You can edit the bundled reference rates from Agent Speed, CC Switch and models.dev. The UI and CSV exports flag requests with missing rates. See your provider’s invoice for actual charges.
- Unified 6-harness Vault with workspace-based grouping, cross-source selection, per-source backups with optional descendant trees, per-source delete previews, and failed-group-only retry.
- Hardened storage safety: streaming O(1)-RAM exports with unified export/import limits (1 GiB/session, 4 GiB/package, 10,000 sessions), two-phase atomic tree trash with crash-interrupted .purging-* recovery for Claude Code & Gemini CLI, Gemini CLI JSON + JSONL ($set) support with Windows OS-aware alias conflict guard, and cross-provider shared project-folder protection across all 6 harnesses.
- Opt-in local SQLite FTS5 full-text search across all 6 sources (2M-char cap) and one-click Air-Gap Offline Mode.

[Important Notes]
- Always exit the corresponding AI client before running backup, import, archive, delete, or restore operations.
- After upgrading, check that PrismDeck 3.0.3 opens. If a shortcut still opens 2.x, use the PrismDeck Start menu entry or run the installer manually. Avoid writing to the same data directory from two versions at once.
- Choose Check for updates to find the latest stable release. Downloads use the AI-Conversation-Manager filename prefix for older updaters. GitHub redirects the old repository URLs to HikiTanis/PrismDeck.
- All backup packages, trash entries, preview caches, and FTS5 indexes are unencrypted. PrismDeck never reads browser cookies, OAuth tokens, or API keys.
- Full bilingual docs & releases: https://github.com/HikiTanis/PrismDeck

Licenses:
LICENSE.txt — PrismDeck 软件许可 / Application license (MITNC-1.0, MIT + NO CLAUDE)
engine/THIRD-PARTY-NOTICES.txt — engine, Rust, and pricing catalog notices
engine/runtime/LICENSE-node.txt — Node.js and bundled components
