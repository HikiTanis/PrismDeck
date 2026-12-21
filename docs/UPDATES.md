# 软件内更新（PrismDeck / AI Conversation Manager）

**简体中文** · [English](UPDATES.en.md)

软件默认在启动时后台读取 `HikiTanis/PrismDeck` 的 GitHub Releases 最新**正式版**。没有更新、处于离线模式或网络暂时不可用时，不会弹窗打断工作。可在主界面或菜单点击“检查更新”，在更新弹窗中关闭“启动时自动检查更新”，或在「搜索与隐私中心」开启彻底离线模式（Air-Gap）完全禁用更新检查。

发现新版后显示版本与发布说明；用户确认“立即更新并重启”后才开始下载并展示进度。正在执行备份、导入、删除或恢复时不能安装更新；更新安装期间禁止新的会话写入操作。

## 从 2.x、3.0 测试版或 3.0.0 正式版升级

- `v2.1.0` 至 `v2.2.1`、`v3.0.0-beta.x`、`v3.0.0` 至 `v3.0.3` 均可通过「检查更新」查找 `v3.0.4`，下载和重启需要用户确认。版本比较采用语义化版本规则，`3.0.4` 高于 `3.0.0-beta.3`。
- 更新器只接收 GitHub 已公开的正式版，版本号由三段数字组成。预发布版本可从 GitHub Releases 单独下载。
- 旧版更新器按仓库路径和文件名核对下载地址。为此，`v3.0.4` 沿用以下命名和来源规则。
  - 主程序名为 `conversation-manager-desktop.exe`，发布包名称为 `AI-Conversation-Manager-<version>-Windows-x64-Setup.exe` 或 `-Portable.zip`。
  - `update.json` 中的下载链接使用原仓库 `HikiTanis/ai-conversation-manager`，GitHub 自动重定向到 `HikiTanis/PrismDeck`。
  - 从 `v3.0.0-beta.3` 起，更新器优先查询 `HikiTanis/PrismDeck`，可校验新旧两个仓库地址。若旧客户端无法读取清单或提示更新包信息无效，请手动下载对应版本。[v3.0.4 正式版](https://github.com/HikiTanis/PrismDeck/releases/tag/v3.0.4)

## 安装版

程序目录中有 `uninstall.exe` 时，更新器下载匹配的 Windows x64 安装包。独立助手核对 SHA-256 与文件大小，等待主程序退出，再通过 `/S /UPDATE /R /D=<当前目录>` 将安装路径和重启请求传给 NSIS。安装失败时可从错误详情中找到缓存安装包并重试。

> 手动安装默认使用 `PrismDeck` 目录。Windows 中可能同时存在 `AI Conversation Manager` 和 `PrismDeck` 的快捷方式。升级后请核对版本，若旧快捷方式仍打开 2.x，请从开始菜单启动 PrismDeck 或手动运行安装包。请避免两个版本同时写入同一数据目录。

## 便携版

下载完整 Portable ZIP，严格校验包内路径、必需文件清单及解压体积。助手等待主进程退出后，在程序目录内准备同卷暂存目录，逐项替换主程序、`engine/`、`Start.cmd`、`README.txt` 与 `LICENSE.txt`。只替换程序拥有的根目录/文件，旁边的用户文件不会被删除，任何 AI 客户端数据目录不参与更新。

旧程序文件保存在程序目录的 `.update-backup-<进程号>` 下。替换失败时尝试逐项回滚并重新启动旧程序；若因文件被占用导致回滚失败，会明确给出备份目录位置。确认新版运行正常后可手动移除旧备份。

## 更新来源与安全校验

- 仅读取 `HikiTanis/PrismDeck`（及兼容白名单 `HikiTanis/ai-conversation-manager`）的**正式发布**，拒绝预发布、草稿与版本降级。
- 下载 URL 必须精确匹配允许仓库与版本资产路径；HTTPS 重定向仅允许 GitHub 官方发布域名（`github.com`、`api.github.com`、`release-assets.githubusercontent.com`、`objects.githubusercontent.com`）。
- 优先读取发布附件 `update.json`；不可用时依次回退到 GitHub Releases API 与公开发布页 + `SHA256SUMS.txt`。
- 核对 SHA-256 与精确字节长度（依赖 GitHub/HTTPS 信任链，不等同于 Authenticode 代码签名）。
- 在下载、校验与更新助手就绪前，主程序始终保持运行且不改动任何现有文件。日志位于 `%LOCALAPPDATA%\io.github.hikitanis.aiconversationmanager\updates\`。

`v2.0.3` 及更早版本不含更新模块，需手动下载安装包或便携包升级；`v2.1.0` 起支持软件内更新。

## 自动化验证

- `npm test`（`desktop/src/Updates.test.tsx`）：覆盖启动检查、提示延迟、用户确认、关闭自动检查、失败重试与操作互斥。
- `cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked`（`updater.rs` 单元测试）：覆盖稳定版/预发布版本比较、双仓库来源白名单、哈希与大小核验、越界路径拦截、暂存篡改检测及便携版回滚；联网集成测试默认 `#[ignore]`，可手动运行 `live_release_metadata_is_compatible -- --ignored`。
- `desktop/tests/updater-smoke.ps1`：使用隔离目录与合成程序演练父进程退出等待、便携版原子替换/重启与安装版参数传递，不触碰真实系统安装目录。
