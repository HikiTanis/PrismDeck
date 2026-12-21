# PrismDeck（棱镜台）· 原 AI Conversation Manager

本仓库当前版本采用 [MITNC-1.0（MIT + NO CLAUDE）](LICENSE)。除第 2 条列明的 Anthropic 及相关主体外，其他使用者可按协议商用、修改和分发。再分发时须保留版权声明、许可声明及第 2 条限制。第三方组件和已发布版本适用各自随附的许可。

> **PrismDeck `v3.0.3` 正式版** 支持在 Windows 上查看六个 AI 编程助手的实时速度、估算 API 等效费用，并按项目管理本机对话。

PrismDeck 在本机统一聚合 **Codex、Google Antigravity、DeepSeek Harness (DSH)、OpenCode、Claude Code、Gemini CLI** 六大 AI 编程助手的实时输出速度、Token 用量与费用估算、订阅额度、全文搜索与安全备份/恢复工作流。所有数据留在本地，**不读取任何登录 Cookie、OAuth Token 或 API Key**，也支持一键彻底离线（Air-Gap）。

[English](README.en.md) · [下载 Windows x64 正式版](https://github.com/HikiTanis/PrismDeck/releases/tag/v3.0.3) · [v3.0.3 发布说明](docs/releases/v3.0.3.md) · [从旧版升级](docs/UPDATES.md)

---

**3.0.3 更新**　新增 Gemini Helium（氦）、DeepSeek V4.1 Flash 1214、Qwen4 Max、GLM-5.4、MiniMax M4 和 M4 Highspeed 计价。更新 OpenCode 等供应商线路，保留已下线模型的历史参考价。按请求时间区分 Gemini 缓存写入价格，按明确记录的缓存期限计算 GPT-6.2 Sol、6.1 Terra 和 6 Luna 的 12 小时写入费用。

## 核心亮点

- **全六源实时测速与液态玻璃悬浮组件**：同时监听六大 Harness 本地会话流与可选 OpenCode SSE（`127.0.0.1:4096`，支持多并发会话合并），以低延迟呈现实时速度（`tok/s`）、活跃 Agent 列表与推理档位；提供**悬浮球（Orb HUD）**、**托盘速览浮窗**（与悬浮球智能互斥，互不遮挡，原生平滑拖拽）与**Windows 任务栏时钟旁停靠组件**。
- **用量和费用**　支持 **GPT-6.3 Astra** 的 API 等效费用估算，按单次请求的含缓存输入量选择价格档位。PrismDeck 根据本地记录中的新增输入、缓存读取、缓存写入和输出计算费用。除内置的 Agent Speed、CC Switch 和 `models.dev` 离线价格表外，也可自定义模型参考价。界面和 CSV 标明未定价请求，费用显示为估算值（`≈`）或已定价部分的下限（`≥`）。订阅额度来自 Codex 本地 `5h / 7d` 窗口或可选的 Claude Code statusline JSON，实际扣费以服务商账单为准。[内置价格表与来源](desktop/src-tauri/pricing/prices.json)
- **全六源统一对话金库与完整读写管理**：默认按工作区路径跨软件聚合同一项目的散落会话（支持切换「按时间线」并记忆偏好，同名目录显示路径尾段），支持跨来源/跨筛选保留勾选、分来源成包备份、可选「包含子代理后代」整树导出、逐来源删除预览与失败组单独重试。
- **跨来源共享项目目录防误删保护**：申请删除 Codex / Antigravity / DSH 关联项目目录时，宿主会自动核查其余全部 5 个来源（含 Antigravity 多根工作区与 Windows 操作系统级文件身份 / Unicode 大小写折叠，同时保留 NTFS 区分大小写目录语义）；只要其他来源仍有引用或索引不完整即直接拦截。
- **本地 SQLite FTS5 全六源全文检索**：按需开启的本地 FTS5 索引（`Ctrl+K`），单条消息索引与原生阅读器上限提升至 2,000,000 字符，完整渲染 Claude Code `tool_result` 与思考/工具折叠卡片，支持一键复制 Markdown。
- **安全可恢复的本地存储边界**：流式 `O(1)` 内存大图/大包导出（单文件会话上限 1 GiB、整包 4 GiB，导出与导入共享同一 `10,000` 条会话 / `8 MiB` 清单上限）；Claude Code / Gemini CLI 采用两阶段原子整树回收站（含跨进程文件锁与异常中断 `.purging-*` 自动重聚恢复）；支持一键彻底离线模式。

---

## 6 大 Harness 支持矩阵（`v3.0.3`）

| Harness | 实时测速 | 用量历史 & FTS5 搜索 | 对话备份 / 原 ID 导入 | 项目文件整包备份 | 回收站 / 还原 / 彻底清除 | 归档与特殊能力 |
| --- | :---: | :---: | :---: | :---: | :---: | --- |
| **Codex** | 本地滚动流 | 全历史 + 本地 `5h/7d` 额度 | `.codexchat`（含 `.codexpack`/`.codexbundle` 旧包） | `.codexproject` | 官方 CLI 删除 + 软件回收站 | `.jsonl.zst`、3 层父子树、路径重关联、合并/复制、原生归档 |
| **Google Antigravity** | 本地实测 + 步骤模型反查 | 全历史 + 全六源 FTS5 | `.agchat`（保留原 ID 与项目归属） | `.agproject` | 软件回收站 + 恢复 | Desktop 2.37.0 SQLite、Windows 8.3 短路径、多根工作区保护、原生归档 |
| **DeepSeek Harness (DSH)** | 本地滚动流 | 全历史（含 v4 Zstd）+ FTS5 | `.dshchat`（支持合并/复制） | `.dshproject` | 软件回收站 + 中断事务恢复 | Desktop 0.2.0-rc.2、`session v4` 多帧 Zstd、3 层父子树、原生归档 |
| **OpenCode** | SQLite/WAL + 可选 SSE 多并发合并 | 全历史 + 全六源 FTS5 | `.opencodechat`（可选含后代） | — | SQLite `prismdeck_trash_v1` 整树事务 | 已初始化 `opencode.db` 事务写入、PrismDeck 本地归档（`vault.sqlite`） |
| **Claude Code** | 本地 JSONL 流 | 全历史 + 可选 statusline 额度 + FTS5 | `.claude-codechat`（可选含子代理） | — | 两阶段原子整树回收站 + 断电恢复 | 子代理规范 ID 去重、`tool_result` 完整渲染、PrismDeck 本地归档 |
| **Gemini CLI** | 本地 JSON / JSONL 流 | 全历史 + 全六源 FTS5 | `.gemini-clichat`（兼容 JSON & JSONL `$set`） | — | 两阶段原子回收站 + 断电恢复 | 与 Antigravity 严格隔离、Windows OS 别名冲突拦截、PrismDeck 本地归档 |

> **重要操作前提**：执行任何备份、导入、归档、删除或恢复前，请**先完全退出对应的 AI 客户端**。所有正式备份包、回收站与本地 FTS5 索引均**未加密**，请按敏感文件妥善保管。

---

## 下载与安装（Windows x64）

首次使用可下载 Windows x64 安装包或便携包。已使用 `v2.1.0` 至 `v2.2.1`、`v3.0.0-beta.x`、`v3.0.0` 至 `v3.0.2` 的用户，可在应用中点击「检查更新」，确认后再下载并重启。[正式版下载](https://github.com/HikiTanis/PrismDeck/releases/tag/v3.0.3) · [升级说明](docs/UPDATES.md)

| 文件 | 说明 |
| --- | --- |
| `AI-Conversation-Manager-3.0.3-Windows-x64-Setup.exe` | 当前用户安装包，支持中英文安装向导，安装后显示为 **PrismDeck** |
| `AI-Conversation-Manager-3.0.3-Windows-x64-Portable.zip` | 免安装便携版，完整解压后运行 `Start.cmd` 或 `conversation-manager-desktop.exe`（保留同级 `engine/`） |
| `SHA256SUMS.txt` | 官方 SHA-256 校验和清单 |
| `update.json` | 正式版更新清单，包含安装包和便携包的下载地址、文件大小与 SHA-256 |

> **为何发布包文件名保留 `AI-Conversation-Manager-...`？**
> 旧版更新器用文件名和仓库地址校验下载来源，因此正式版沿用原有文件名前缀、主程序名 `conversation-manager-desktop.exe` 和 `update.json` 中的旧仓库地址。GitHub 会将旧地址重定向至 `HikiTanis/PrismDeck`。如果旧快捷方式仍打开 2.x，请从开始菜单启动 PrismDeck，或手动运行上方安装包。

### 运行要求与校验

- **系统环境**：Windows 10/11 x64、`.NET Framework 4.8`、`Microsoft Edge WebView2 Runtime`（安装包可自动引导下载缺失的 WebView2；Node.js 运行时已随 `engine/runtime/` 附带）。
- **Codex 官方删除 / 修复**：需要本机可用的 **Codex CLI 0.148.0+**（或 Codex Desktop / VS Code 扩展自带的兼容版本）；浏览、备份与导入由内置引擎直接完成。
- **校验提示**：当前 Windows 可执行文件**未进行 Authenticode 代码签名**，首次运行可能出现 SmartScreen 提示。请在运行前与 `SHA256SUMS.txt` 核对哈希：

```powershell
Get-FileHash -Algorithm SHA256 .\AI-Conversation-Manager-3.0.3-Windows-x64-Portable.zip
```

---

## 本地安全、隐私与已知边界

- **本地优先与彻底离线模式**：无账号体系、无遥测上报、无云同步。除可选的 GitHub 正式版更新检查与可选的本地回环 `127.0.0.1` OpenCode SSE 连接外不发起任何网络请求；在「搜索与隐私中心」开启 **Air-Gap 彻底离线模式** 后完全静默。
- **零凭据原则**：从不读取任何客户端的登录 Cookie、OAuth Token、API Key 或凭据文件。
- **备份与归档边界**：
  - 「**备份所选对话…**」仅导出当前勾选的会话 ID（勾选「包含后代」时自动附带其子代理树），绝不顺带打包项目源代码文件；「**备份整个项目及文件…**」为独立入口（支持 Codex / Antigravity / DSH）。
  - Antigravity 导入保留原始会话 ID 与项目归属，遇到历史分叉会主动停止而不覆盖。
  - OpenCode 写入仅支持已初始化的 SQLite（`opencode.db`）；移动至回收站会暂存到同库的 `prismdeck_trash_v1` 表中，如需脱离数据库保存请先导出 `.opencodechat`。
  - DSH 写操作目前以隔离合成夹具自动化回归验证为主，实机写入后客户端恢复仍建议先做好独立备份。

---

## 文档导航（中文 / English）

| 主题 | 中文文档 | English |
| --- | --- | --- |
| 仓库总览 | [README.md](README.md) | [README.en.md](README.en.md) |
| 架构与模块设计 | [docs/ARCHITECTURE.zh-CN.md](docs/ARCHITECTURE.zh-CN.md) | [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) |
| 备份格式、限制与导入语义 | [docs/BACKUP_FORMATS.zh-CN.md](docs/BACKUP_FORMATS.zh-CN.md) | [docs/BACKUP_FORMATS.md](docs/BACKUP_FORMATS.md) |
| 隐私、存储路径与离线边界 | [docs/PRIVACY.zh-CN.md](docs/PRIVACY.zh-CN.md) | [docs/PRIVACY.md](docs/PRIVACY.md) |
| 软件内更新与双仓库校验机制 | [docs/UPDATES.md](docs/UPDATES.md) | [docs/UPDATES.en.md](docs/UPDATES.en.md) |
| 桌面开发与测试命令 | [desktop/README.md](desktop/README.md) | [desktop/README.en.md](desktop/README.en.md) |
| 维护者发布清单 | [docs/RELEASING.zh-CN.md](docs/RELEASING.zh-CN.md) | [docs/RELEASING.md](docs/RELEASING.md) |
| 更新日志与版本说明 | [CHANGELOG.md](CHANGELOG.md) · [v3.0.3](docs/releases/v3.0.3.md) | [CHANGELOG.md](CHANGELOG.md) · [v3.0.3](docs/releases/v3.0.3.md) |
| 社区与安全策略 | [.github/SECURITY.md](.github/SECURITY.md) · [.github/SUPPORT.md](.github/SUPPORT.md) · [.github/CONTRIBUTING.md](.github/CONTRIBUTING.md) | [LICENSE](LICENSE) · [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt) |

---

## 从源码构建与验证

完整打包和测试需要 Windows x64、Node.js 24（x64 且内置 Zstd）、.NET SDK 8、Rust stable MSVC、Microsoft C++ Build Tools，以及用于删除集成测试的官方 Codex CLI。

```powershell
# 一键全量构建、全套件测试、打包（Setup.exe + Portable.zip）并执行完整性校验
.\scripts\package.ps1 -SkipUiTests
```

打包产物与校验和输出至 `release/v3.0.3/`。日常快速开发与分模块测试命令见 [桌面开发说明](desktop/README.md)。
