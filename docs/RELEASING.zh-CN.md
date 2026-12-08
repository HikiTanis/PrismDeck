# PrismDeck（AI Conversation Manager）维护者发布清单

**简体中文** · [English](RELEASING.md)

本清单面向在 `HikiTanis/PrismDeck` 准备公开 GitHub Release（包括 `v3.0.0-beta.3` 等**测试版 Pre-release** 或 `v3.0.0` 等**正式版**）的维护者。请在干净的 Windows x64 检出环境执行。

## 1. 准备版本号与双语文档

根目录 `VERSION` 是全部构建脚本、清单与 CI 的唯一版本真源，必须为：
- 正式语义版本号（`MAJOR.MINOR.PATCH`，如 `3.0.0`），或
- 语义化预发布版本号（`MAJOR.MINOR.PATCH-prerelease`，如 `3.0.0-beta.3`）。

打标签发布前请依次同步：

1. 更新 `VERSION`。
2. 同步版本号至：
   - `desktop/package.json` 与 `desktop/package-lock.json`（顶层与 `packages[""]` 两处）
   - `desktop/src-tauri/Cargo.toml` 与 `desktop/src-tauri/Cargo.lock`（`conversation-manager-desktop`）
   - `desktop/src-tauri/tauri.conf.json`
   - （`src/CodexConversationManager/CodexConversationManager.csproj` 会自动读取 `VERSION` 并派生三段数字 `AssemblyVersion`/`FileVersion`。）
3. 创建中英双语 `docs/releases/v<version>.md`（GitHub Release 正文及 `update.json` 将直接引用该文件）。
4. 在 `CHANGELOG.md` 顶部补充带日期的中英双语更新记录。
5. 同步 `README.md`、`README.en.md`、`README.zh-CN.md` 与 `desktop/packaging/README.txt` 中的版本号、下载链接与文件名。

执行源码级一致性核验：

```powershell
$version = (Get-Content .\VERSION -Raw).Trim()
.\scripts\Verify-Release.ps1 -Version $version
```

通过后再继续后续步骤。

## 2. 全量构建、测试与打包

执行完整本地发布流水线：

```powershell
.\scripts\package.ps1 -SkipUiTests
```

（在有交互式桌面的 Windows 环境如需同时运行保留的旧版 WPF 渲染测试，可省略 `-SkipUiTests`。）

流水线依次执行：
1. 源码与文档版本一致性校验（`Verify-Release.ps1`）。
2. 前端依赖安装/构建、React/Vitest 测试、兼容桥接测试（Codex/DSH/Antigravity）、Rust 单元测试（`cargo test --locked`）、Tauri Release 编译与 `desktop/tests/updater-smoke.ps1`。
3. C# 引擎自检（`scripts/test.ps1`）与 DSH 后端测试（`scripts/test-providers.ps1`）。
4. NSIS 安装包打包（`PrismDeck_<version>_x64-setup.exe`）、便携 ZIP 装配（含 `engine/`、Node.js 运行时与许可证）、`SHA256SUMS.txt` 与 `update.json` 生成（预发布版本自动标记 `prerelease: true`）。
5. 端到端成品归档校验（`Verify-Release.ps1 -PackagePath ...`）：核对哈希、`update.json`（同时接受 `HikiTanis/PrismDeck` 与旧仓 `HikiTanis/ai-conversation-manager` URL）、必需运行时/适配器文件、禁止夹带私有/开发/备份文件，以及可执行文件 PE 版本号。

环境要求：Windows x64、Node.js 24（x64 且内置 Zstd）、.NET SDK 8.x、Rust stable MSVC、Microsoft C++ Build Tools。

Codex 删除集成测试还需要官方 Codex CLI。Windows CI 通过 `npm install --global @openai/codex@0.162.0` 安装固定版本，并用临时生成的会话验证删除。

## 3. 核查发布资产

确认 `release/v<version>/` 中包含：

- `AI-Conversation-Manager-<version>-Windows-x64-Setup.exe`
- `AI-Conversation-Manager-<version>-Windows-x64-Portable.zip`
- `SHA256SUMS.txt`
- `update.json`
- `README.txt`

> **命名与升级链兼容说明**：保留 `AI-Conversation-Manager-<version>-Windows-x64-*` 资产前缀、`conversation-manager-desktop.exe` 主程序名，以及 `desktop/scripts/package.ps1` 中兼容旧仓的 `update.json` 下载链接，可确保 `v2.1.0`–`v2.2.1` 旧版客户端与 `v3.0.0-beta.3+` 新版客户端（白名单同时允许 `HikiTanis/PrismDeck` 与 `HikiTanis/ai-conversation-manager`）都能平滑升级至未来 `v3.0.0` 正式版。

可独立复核校验和：

```powershell
$version = (Get-Content .\VERSION -Raw).Trim()
Get-FileHash -Algorithm SHA256 ".\release\v$version\AI-Conversation-Manager-$version-Windows-x64-Setup.exe"
Get-FileHash -Algorithm SHA256 ".\release\v$version\AI-Conversation-Manager-$version-Windows-x64-Portable.zip"
Get-Content ".\release\v$version\SHA256SUMS.txt"
```

在引入 Authenticode 代码签名之前，务必在 README 与发布说明中保留“未签名可执行文件 + SHA-256 核验”提示。

## 4. 提交、打标签并推送至 GitHub

检查工作区干净度（确认 `release/*`、`artifacts/`、`output/`、`desktop/dist/`、`desktop/src-tauri/target/` 与 `desktop/src-tauri/engine/` 均未进入版本库）：

```powershell
git status --short
git diff --check
```

提交全部改动后，创建与 `VERSION` 一致的附注标签：

```powershell
$version = (Get-Content .\VERSION -Raw).Trim()
git tag -a "v$version" -m "PrismDeck v$version"
git push origin main
# 等待分支 Build and test 工作流通过后，再推送标签触发自动发布：
git push origin "v$version"
```

## 5. 验证 GitHub Release 页面

`.github/workflows/release.yml` 会自动：
- 校验推送标签严格等于 `v$VERSION` 且通过 `Verify-Release.ps1`；
- 从标签提交重新完整构建、测试与打包 Windows x64 资产；
- 使用 `docs/releases/v<version>.md` 发布 Release：
  - **预发布标签**（如 `v3.0.0-beta.3`）以 `--prerelease --latest=false` 发布，不影响稳定版 `v2.2.1` 用户；
  - **正式版标签**（如 `v3.0.0`）以 `--prerelease=false --latest` 发布。

工作流完成后请在 GitHub 核对：
- Workflow 运行全绿；
- Release 标签徽章（**Pre-release** 或 **Latest**）正确；
- 4 个资产文件（`Setup.exe`、`Portable.zip`、`SHA256SUMS.txt`、`update.json`）均已上传并可下载；
- README 链接可正确跳转至新标签。
