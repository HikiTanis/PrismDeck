# 备份格式、安全上限与导入语义

**简体中文** · [English](BACKUP_FORMATS.md)

PrismDeck（原 AI Conversation Manager）严格区分**用户主动创建的正式备份包**与**应用回收站**。移入回收站只是本机可恢复移除，并非可迁移备份，且在彻底清除前不会释放磁盘空间。

在统一对话金库中，你可以跨多个来源与筛选条件勾选对话：
- **「备份所选对话…」**：**仅导出当前选中的会话 ID**（`projectIds: []`、`includeFiles: false`），按可写来源分别生成独立对话包。勾选**「包含后代」**时，递归包含关联子/孙代子代理树，与删除预览范围保持一致；取消勾选时，即使从项目入口触发备份也会精确排除子代理。
- **「备份整个项目及文件…」**：独立入口，将本地项目源代码目录与关联对话一起打包（支持 `Codex`、`Google Antigravity`、`DSH`）。

不同来源的备份包彼此严格隔离，不可跨来源导入；修改文件扩展名无法转换内部清单格式。

---

## 格式与回收站总览（`v3.0.3`）

| 来源 | 仅对话备份包 | 完整项目 + 文件备份包 | 仅导入兼容旧包 | 应用回收站位置 |
| --- | --- | --- | --- | --- |
| **Codex** | `.codexchat` | `.codexproject` | `.codexpack`、`.codexbundle` | Codex 数据目录内 |
| **Google Antigravity** | `.agchat` | `.agproject` | — | Antigravity 数据目录内 |
| **DeepSeek Harness (DSH)** | `.dshchat` | `.dshproject` | — | DSH 数据目录内 |
| **OpenCode** | `.opencodechat` | — | — | `opencode.db` 内的 `prismdeck_trash_v1` 表 |
| **Claude Code** | `.claude-codechat` | — | — | `~/.claude` 内原位 `.prismdeck-trash-<hex>` |
| **Gemini CLI** | `.gemini-clichat` | — | — | `~/.gemini/tmp` 内原位 `.prismdeck-trash-<hex>` |

---

## Rust 原生备份格式（`.opencodechat` / `.claude-codechat` / `.gemini-clichat`）

这三个来源共用 `native_export.rs` 的 `prismdeck-session-export`（`version: 1`）ZIP 容器，采用**流式 `O(1)` 内存读写**，且**导出与导入执行完全一致的安全上限**，保证任意由 PrismDeck 成功导出的备份包都能由同一版本通过预检并还原：

| 安全上限 | 文件型（`Claude Code`、`Gemini CLI`） | 数据库型（`OpenCode`） |
| --- | --- | --- |
| 单条会话最大体积 | **1 GiB**（流式读写） | **256 MiB**（JSON 导出） |
| 整包展开最大体积 | **4 GiB** | **1 GiB** |
| 单包最大会话条数 | **10,000 条** | **10,000 条** |
| `manifest.json` 最大体积 | **8 MiB** | **8 MiB** |
| 单行 JSONL 最大长度 | **64 MiB** | — |

### OpenCode（`.opencodechat`）
- 本地删除会核对 `event_sequence` 和 `event` 的归属与连续性。移入回收站会保留事件日志，恢复时一并写回。永久删除会同时删除对应日志。日志可能含已替换或移除的消息，因此不写入便携备份包。带同步归属、共享记录或异常事件的会话仍须在 OpenCode 中处理。
- 从已初始化的 `opencode.db` 完整导出关系表记录（`session`、`project`、`message`、`part` 及可选的 `session_message`、`todo`）。
- 支持**「包含后代」**：递归收集 `parent_id` 子/孙代会话树，使备份范围与删除范围完全一致。
- **导入语义（`opencode_store.rs`）**：单 SQLite 事务写入，保留原会话 ID 与项目归属，跳过已有相同记录，遇到内容冲突拒绝覆盖。
- **回收站语义**：可恢复删除会将选中会话树暂存到同一 `opencode.db` 的 `prismdeck_trash_v1` 表中；如需脱离数据库保留副本，请先导出 `.opencodechat`。

### Claude Code（`.claude-codechat`）
- 将 `.jsonl` 主会话与子代理日志直接流式写入 ZIP，逐条校验字节长度与 SHA-256。
- 采用 `<sessionId>::subagent::<file_stem>` 规范 ID，彻底区分与主会话共享 `sessionId` 的子代理文件。
- 支持**「包含后代」**（无论是单选还是从项目入口备份均严格生效）。
- **导入语义**：保留原相对路径与会话 ID，拒绝符号链接/路径穿越，跳过字节完全一致的已有文件，遇到内容冲突直接报错停止。
- **两阶段原子整树回收站（`native_trash.rs`）**：
  - 批量移入回收站、整树还原与彻底清除均在跨进程 `.prismdeck-trash.lock` 文件锁保护下执行两阶段重命名：第一阶段先将全部成员移至暂存名，若任意文件被占用或失败则逆序回滚全部已暂存项，绝不出现“删了一半”。
  - 同批次删除的父会话与子代理按批次前缀（`tag[..28]`）聚合成一个原子家族组；即使此前进程在暂存阶段异常中断并在磁盘遗留 `.purging-*` 文件，下次打开回收站仍会自动将完整家族重聚并支持一次整树还原或彻底清除。

### Gemini CLI（`.gemini-clichat`）
- 完整兼容 `~/.gemini/tmp/<alias>/chats/` 下的**传统 `.json` 与新版 `.jsonl`（含 `$set` 增量补丁）**两种会话格式，与 Google Antigravity 严格隔离。
- 校验 JSON/JSONL 结构、会话 ID 一致性与 SHA-256，并拦截客户端正在写入导致的末尾不完整 JSONL。
- **Windows OS 级项目别名冲突防护（`gemini_projects.rs` + `project_paths.rs`）**：在只读「预检」与正式「导入」阶段均按照 Windows 真实文件系统身份与 Unicode 大小写折叠（同时尊重 NTFS 区分大小写目录）比对目标 `projects.json`；若源别名（如项目 A 的 `Équipe`）与目标已有其他项目别名（如项目 B 的 `équipe`）冲突，立即阻止且零落盘。
- 回收站同样采用两阶段原子暂存、失败回滚与中断恢复机制。

---

## Codex 格式（`.codexchat` / `.codexproject` / 旧包 `.codexpack`、`.codexbundle`）

Codex 的包检查、打包、演练校验、`.jsonl.zst` 解码/重压缩与导入全部由内置 C# 引擎直接完成；**Codex CLI 0.148.0+**（或兼容的桌面/VS Code 内置运行时）仅用于官方删除和受支持的旧侧栏修复。

- **容器结构**：单项目 `.codexchat`（schema 2）、单项目 `.codexproject`（schema 3）、多项目 `.codexchat`/`.codexproject`（schema 5）。
- **`.codexchat` vs `.codexproject`**：`.codexchat` 仅存所选对话（及可选的递归后代树）；`.codexproject` 额外附带项目目录文件（普通文件、空目录与时间戳，跳过符号链接/联接点/ACL/ADS）。
- **身份与路径模式**：支持路径重关联、**按原 ID 合并**（基于谱系元数据支持跨设备往返）以及**复制为新对话**（3 层父子 Thread ID 同步重映射）。
- **压缩 `.jsonl.zst` 与分页日志**：支持有界流式解码（单日志展开上限 **8 GiB**，重写 ID 时单条上限 **512 MiB**）、合并回写原子重压缩与分页 `ordinal` 连续性校验。
- **项目文件冲突策略与上限**：要求空目标目录（默认最安全）、保留现有文件、或备份后覆盖（先生成恢复 ZIP）。上限：单包 50,000 条目与 128 GB 展开体积、单条目 32 GB、元数据 16 MB、单行重写 64 MB，拦截 ≥16 MB 且压缩比 > 10,000:1 的高膨胀条目。

---

## Google Antigravity 格式（`.agchat` / `.agproject`）

面向 Windows Desktop **2.37.0** SQLite 存储（默认 `%USERPROFILE%\.gemini\antigravity`，兼容 Windows 8.3 短路径）。执行写操作前请先退出 Antigravity。

- **`.agchat`**：保存所选会话 SQLite 数据库、附属文件与摘要索引记录。
- **`.agproject`**：额外通过共享校验冲突层打包单个本地项目目录。
- **导入语义**：保留原会话 ID 与原项目归属；自动跳过目标端已包含的历史；支持严格校验的前缀续接合并；**遇到分叉历史立即停止而不覆盖**。当前不支持生成新 ID 副本或将导入会话改挂到其他 Antigravity 项目。

---

## DeepSeek Harness 格式（`.dshchat` / `.dshproject`）

面向 Desktop **0.2.0-rc.2**（`workspace v2` / `session v4`，`schema: 1`，`engine: deepseek-harness`）。

- 支持 `.jsonl` 与多帧 `.jsonl.zstd` 日志（单日志上限 128 MiB、预览上限 200 万字符、单次最多 10,000 条会话及每会话 50,000 条声明文件）。
- 支持 3 层父子后代树、谱系合并（前缀续接、保留目标端独有附件、冲突拒绝）、独立复制（重映射父 ID）以及 `conversation-manager-trash` 事务清单中断恢复。
- 当前写操作自动化回归以隔离合成夹具为主，操作真实 DSH 目录前请做好独立备份。

---

## 保密提示

所有正式备份包、覆盖恢复 ZIP 与回收站记录均**未加密**，可能包含提示词、模型回复、源代码、本机路径与密钥。请按敏感文件妥善保管，切勿将真实备份包上传至公开 Issue。
