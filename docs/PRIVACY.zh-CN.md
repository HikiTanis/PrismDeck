# 隐私与本地数据边界

**简体中文** · [English](PRIVACY.md)

PrismDeck（原 AI Conversation Manager）坚持**本地优先（Local-first）**原则：无统计上报、无行为埋点、无广告、无账号系统、无云同步，也**不采集任何登录凭据或 API 密钥**。

---

## 网络活动与彻底离线模式（Air-Gap）

PrismDeck 仅在以下三种透明且可控的有限场景下发起网络请求：

1. **软件内更新检查**（可在更新弹窗中单独关闭，或在「搜索与隐私中心」开启 **Air-Gap 彻底离线模式** 全局禁用）：读取 `https://github.com/HikiTanis/PrismDeck`（兼容旧仓库 `HikiTanis/ai-conversation-manager` 重定向）的公开**正式版**元数据。请求中不携带任何对话内容、路径或设备标识。
2. **可选 OpenCode 本地 SSE 实时流**（默认按需启用，**彻底离线模式**下强制断开）：仅连接用户自行配置的地址（默认本地回环 `http://127.0.0.1:4096`），用于接收实时文本增量。
3. **安装包 WebView2 引导**（仅 `Setup.exe` 安装向导）：若 Windows 尚未安装 Microsoft Edge WebView2 Runtime，NSIS 安装器可能会下载微软官方 WebView2 引导程序。

开启 **Air-Gap 彻底离线模式** 后，更新检查与 OpenCode SSE 都会立即停用。全部六大 Harness 的本地文件/WAL 实时监听均在完全离线状态下工作；关闭用量监听即可停止所有本地文件系统监听。

---

## 零凭据额度观测

PrismDeck **绝不读取** Codex、Antigravity、DSH、OpenCode、Claude Code 或 Gemini CLI 的浏览器 Cookie、OAuth Token、API Key 或登录凭据：

- **Codex 订阅额度**：仅从本地 Codex rollout 日志自带的 `rate_limits` 字段读取。
- **Claude Code 订阅额度**：仅在用户主动配置 Claude Code 的 statusline 钩子后，读取本地 JSON 文件（默认 `~/.claude/prismdeck-statusline.json` 或用户指定路径）。

---

## 应用可能读取的本地数据

根据本机检测到的安装位置及用户自定义的数据目录，PrismDeck 可能读取：

- **Codex**：`.jsonl` 与 `.jsonl.zst` 会话日志、SQLite 任务索引（`sqlite/codex.db` / `codex-dev.db`）、桌面项目/任务状态、侧栏缓存记录，以及 `.codexproject` 备份所选的项目文件。
- **Google Antigravity**：本地 SQLite 会话/摘要数据库（默认 `%USERPROFILE%\.gemini\antigravity`，包含缺失模型名时的步骤级生成元数据反查与多根 `workspace_uris`）以及 `.agproject` 备份所选的项目文件。
- **DeepSeek Harness (DSH)**：工作区元数据、`session v4` `.jsonl` / 多帧 `.jsonl.zstd` 日志、父子关系、归档状态，以及 `.dshproject` 备份所选的项目文件。
- **OpenCode**：本地 SQLite `opencode.db`（及 `-wal` 文件）/ 旧版 `storage/` JSON 消息记录，以及可选本地回环 SSE 事件。
- **Claude Code**：本地 `~/.claude/projects/**/*.jsonl` 主会话与子代理日志，以及可选用户配置的 statusline JSON。
- **Gemini CLI**：本地 `~/.gemini/tmp/*/chats/session-*.json` 与新版 `*.jsonl`（`$set` 补丁）会话以及 `~/.gemini/projects.json`（与 Antigravity 严格隔离）。

Codex 的包检查、备份、预检、`.jsonl.zst` 解码与导入均在内置 C# 引擎内完成；仅官方删除与受支持的旧侧栏修复会通过本地 app-server 协议调用本机已安装的 **Codex CLI 0.148.0+**（或兼容的桌面/VS Code 运行时），绝不用于提交提示词或调用模型。

---

## 应用可能写入的本地数据

### 应用设置、缓存与本地数据库
- `%LOCALAPPDATA%\io.github.hikitanis.aiconversationmanager\`：WebView 偏好设置及在线更新暂存/日志。
- `%LOCALAPPDATA%\CodexConversationManager\PreviewCache-v1\`：未加密的桌面预览缓存（24 小时过期，约 512 MiB 清理上限；源文件变化或删除时失效）。
- `%LOCALAPPDATA%\PrismDeck\`：
  - `codex-session-index-v1.sqlite` 用于列表和删除范围预览，最多保留两个数据目录的索引。Windows DPAPI 保护会话 ID、父子关系、工作目录和文件头摘要等元数据，不保存消息正文、指令或标题。执行删除时独立读取原文件。退出 PrismDeck 后可移除此缓存，下次读取时自动重建。
  - `codex-cli-v1-*.bin` 保存当前用户加密的 CLI 版本信息，最多 32 条，有效期 10 分钟。
  - 隐私设置及按需开启的本地 SQLite FTS5 全六源全文索引。
  - `usage-history.sqlite`：持久化每条响应的遥测元数据缓存（日志路径、会话 ID、时间戳、模型名、Token 数与衍生指标——**不含任何对话正文**）。关闭 PrismDeck 后删除该文件及其 `-wal`/`-shm` 侧车文件即可彻底清空。
  - `model-prices.sqlite`：用户在用量历史页录入的自定义模型参考价（与内置的 Agent Speed、CC Switch、`models.dev` 离线价格快照一起在本地匹配费用）。
  - `vault.sqlite`：PrismDeck 本地归档状态（按来源、数据目录与会话 ID 建键），用于无原生归档标记的来源（`OpenCode`、`Claude Code`、`Gemini CLI`）。

### 用户主动触发的写入操作
- **正式备份包**（`.codexchat`/`.codexproject`、`.agchat`/`.agproject`、`.dshchat`/`.dshproject`、`.opencodechat`、`.claude-codechat`、`.gemini-clichat`）：仅写入用户明确选择的目标路径。
- **Codex / Antigravity / DSH**：导入、归档、删除、应用回收站记录与写前安全快照（保存在对应来源的数据目录内），以及经用户确认且通过跨来源共享目录保护检查的项目目录恢复或删除。
- **OpenCode**：对已初始化的 `opencode.db` 执行 SQLite 事务写入；可恢复删除将选中会话树移入 `opencode.db` 内的 `prismdeck_trash_v1` 表，直至还原或显式彻底清除。
- **Claude Code 与 Gemini CLI**：原路径还原（跳过相同文件、遇内容冲突停止）；可恢复删除在跨进程 `.prismdeck-trash.lock` 保护下将文件原位重命名为 `.prismdeck-trash-<hex>`，直至还原或显式彻底清除。

---

## 敏感内容提示

正式备份包、覆盖恢复 ZIP、应用回收站、预览缓存与本地 FTS5 搜索索引均**未加密**，可能包含提示词、模型输出、工具结果、源代码、本机路径与凭据密钥。

请妥善保管备份文件，在不可信通道传输前先自行加密，并及时彻底清除不再需要的副本。切勿在公开 Issue 中附带真实数据目录、备份包、会话日志、SQLite 数据库、访问令牌或未打码截图。
