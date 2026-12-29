# 分发与安装方案

> 状态（2026-12-28）：**GitHub Releases 预编译包由 `.github/workflows/release.yml` 在 `v*` tag 时构建**（macOS arm64/x64、Linux x86_64/aarch64、Windows x86_64）；**npm 统一单包 `@dsjerry/prompt-lens@0.1.5` 已通过 GitHub Actions Trusted Publishing（OIDC）发布**（带 provenance、README，内含 CLI + 5 个平台二进制 + DSH/OpenCode 插件）；`0.1.0` 旧多包版本待清理（需 2FA 会话）；**Homebrew tap 尚未发布**。
>
> 当前仓库版本为 `0.1.2`（尚未打 tag / 发布）：包含 DSH 0.4.0-rc.1 兼容修复与统一版本号 bump。

## 1. 当前可用：npm 与 GitHub Releases 预编译包

通过 npm 安装（Node 18+；单包内含 CLI shim + 5 个平台二进制 + DSH/OpenCode 插件）：

```bash
npm install -g @dsjerry/prompt-lens        # 命令名为 prompt-lens
npx @dsjerry/prompt-lens doctors           # 或临时运行
```

DSH / OpenCode 插件也直接从这个单包安装（见第 3 节）。

### GitHub Releases 压缩包

打 `v*` tag 时 `.github/workflows/release.yml` 在原生 runner 上构建并发布：

| 平台 | 资产名（`<tag>` 例如 `v0.1.0`） | 二进制 |
|---|---|---|
| Linux x86_64 | `prompt-lens-<tag>-linux-x86_64.tar.gz` | `prompt-lens` |
| Linux aarch64 | `prompt-lens-<tag>-linux-aarch64.tar.gz` | `prompt-lens` |
| macOS arm64 | `prompt-lens-<tag>-macos-arm64.tar.gz` | `prompt-lens` |
| macOS x86_64 | `prompt-lens-<tag>-macos-x86_64.tar.gz` | `prompt-lens` |
| Windows x86_64 | `prompt-lens-<tag>-windows-x86_64.zip` | `prompt-lens.exe` |

每个压缩包附带同名 `.sha256` 校验文件，内容包含：二进制、`README.md` / `README.en.md`、`docs/`、`examples/`、完整 `plugins/`（DSH 与 OpenCode 插件，含测试）。解压后把二进制放进 PATH（Windows 可直接运行 `prompt-lens.exe`），用法见仓库根 `README.md`。

说明：Windows 包仅包含 CLI 与 JS 插件；`scripts/bench.sh` 为 bash 脚本，不在 Windows 包内使用；`hook`/`init` 的默认配置路径在 Windows 使用 `%USERPROFILE%\.claude\settings.json` / `%USERPROFILE%\.codex\hooks.json`。

## 1.1 从源码安装 CLI

在仓库根目录构建或安装：

```bash
# 构建 release 二进制（仓库根生成 target/release/prompt-lens）
cargo build --release --locked

# 或安装到 ~/.cargo/bin（确保 ~/.cargo/bin 在 PATH 中）
cargo install --path crates/cli --locked
```

依赖：Rust 1.80+；`rusqlite` / `zstd` 均为 bundled，不依赖系统库。首次构建需要能访问 crates.io（需要代理时设置 `https_proxy` / `http_proxy`）。

验证：

```bash
prompt-lens doctors
prompt-lens scan --source dsh,opencode,claude-code --since 30d
```

## 2. Homebrew tap（方案，未发布）

事实状态：目前没有 `homebrew-prompt-lens` 仓库，也没有 Formula；不能直接 `brew install prompt-lens`。

后续方案：

1. 新建独立 tap 仓库（如 `<org>/homebrew-prompt-lens`），放 `Formula/prompt-lens.rb`。
2. Formula 二选一：
   - **源码构建**：`depends_on "rust" => :build`，`system "cargo", "install", "--path", "crates/cli", "--locked", "--root", prefix`（或 `cargo build --release` 后 `bin.install "target/release/prompt-lens"`）。需要从 GitHub tag 拉取源码，用户侧需能访问 GitHub/crates.io。
   - **预编译 bottle**：CI 在 `macOS arm64/x86_64`、`Linux x86_64/arm64` 构建 release 二进制并上传 bottle；Formula 用 `on_macos` / `on_linux` + `bottle do ... end`。需要发布凭据与多平台构建产物，工作量大。
3. 用户侧命令（发布后才成立）：

   ```bash
   brew tap <org>/prompt-lens
   brew install prompt-lens
   ```

限制：需要额外维护 tap 仓库与 release tag；源码构建首次耗时较长；bottle 需要处理 macOS Gatekeeper/quarantine 与 glibc 版本；Windows 使用 GitHub Releases 压缩包，不走 Homebrew。

## 3. npm 包：统一单包 `@dsjerry/prompt-lens`

`0.1.1` 起只发布一个 npm 包 `@dsjerry/prompt-lens`，包内包含：

- `bin/prompt-lens.cjs`：CLI Node shim（按 `process.platform`/`arch` 选择内置二进制）
- `bin/binaries/<platform>/prompt-lens[.exe]`：5 个平台二进制（`darwin-arm64`、`darwin-x64`、`linux-x64`、`linux-arm64`、`windows-x64`）
- DSH 插件：`dsh-host.js` + `client.js` + `cordis.patch.yml`，`package.json` 含 `dsh.bundle` / `dsh.client` 声明
- OpenCode 插件：`opencode-plugin.js`
- 根 `index.js` 同时导出 DSH host 的具名导出（`name` / `inject` / `apply` 等）与 OpenCode 插件的 `default` / `PromptLensPlugin` / `setupPromptLensV2`
- `README.md`

所有安装都用同一个包名：

```bash
npm install -g @dsjerry/prompt-lens                       # CLI
opencode plugin add @dsjerry/prompt-lens                  # OpenCode 插件
dsh plugin --profile desktop add @dsjerry/prompt-lens@0.1.5  # DSH 插件（建议精确版本；macOS 可用应用内 dsh 路径）
```

**DSH 更新冷却期**：DSH 0.4 的插件管理使用 pnpm 的 `minimumReleaseAge` 供应链安全策略，刚发布的新版本在 GUI 自动更新时可能不会被安装（或装成旧版本）。用命令行指定精确版本（如 `@0.1.5`）时，pnpm 会把该版本记入 profile 的 `minimumReleaseAgeExclude` 并立即安装；若用 GUI，可等待冷却期、按提示卸载后安装精确版本，或手动在 profile 的 `pnpm-workspace.yaml` 添加对应 `@dsjerry/prompt-lens@<version>`。profile 路径：macOS/Linux `~/.dsh/profiles/desktop/pnpm-workspace.yaml`，Windows `%USERPROFILE%\.dsh\profiles\desktop\pnpm-workspace.yaml`。安装/更新后重启 DSH。

主包名用 `@dsjerry/prompt-lens` 是因为 npm 拒绝未 scoped 的 `prompt-lens`（与已有 `promptlens` 过近）。

历史：`0.1.0` 曾拆成 8 个包（`@dsjerry/prompt-lens` + 5 个 `optionalDependencies` 平台包 + 2 个插件包），且主包/平台包缺少 README。`0.1.1` 已合并为一个带 README 与 provenance 的单包；旧 `0.1.0` 及 7 个多余包需用带 2FA 的 npm 会话清理（`scripts/cleanup-old-npm-packages.sh`，或 npmjs.com 手动 Unpublish）；本机绕过 2FA 的 token 会被 403 拒绝。

构建与发布：`scripts/publish-npm.mjs` 从 GitHub Release 资产解压 5 个平台二进制并生成统一单包；在 GitHub Actions 中（`GITHUB_ACTIONS=true`）自动加 `--provenance`。`.github/workflows/release.yml` 的 `npm` job 使用 **npm Trusted Publishing（OIDC）**：job 权限为 `id-token: write` + `contents: read`，安装 `npm@^11.15.0`，不需要 `NPM_TOKEN` secret。只需在 npmjs.com 为 `@dsjerry/prompt-lens` 配置 trusted publisher（Provider `GitHub Actions`，Repository `dsjerry/prompt-lens`，Workflow `release.yml`，Environment 留空，勾选允许 `npm publish`）；本机也可用 `scripts/trust-npm-packages.sh`（需通过 2FA 的 npm 登录会话，绕过 2FA 的 granular token 会被拒绝）。

限制与未验证项：

- 单包会下载全部 5 个平台二进制（比按平台过滤的 optionalDependencies 包大），换取更少的包数量与更简单的安装；支持 `PROMPT_LENS_BIN` 覆盖二进制路径。
- musl/Alpine 暂无构建；Windows 仅 x64，macOS 提供 arm64/x64，Linux 提供 x86_64/aarch64（glibc）。
- 重新发布需更新版本号（`Cargo.toml`、插件 `package.json` 与 tag 对齐）。
- `0.1.0` 为本机 npm 登录账号手工发布（无 provenance）；`0.1.1` 起通过 GitHub Actions Trusted Publishing（OIDC）发布并带 provenance。

## 4. DSH 插件安装与 PATH 检测

插件本身不含分析逻辑，只调用 `prompt-lens`。因此安装分两步：**CLI 可用** + **插件被 DSH 加载**。

兼容性：`plugins/dsh/package.json` 与 `npm/cli/package.json` 的 `engines.dsh` 均为 `>=0.3.0-rc.2 <0.5.0`，覆盖 DSH 0.3.0-rc.2 ~ 0.4.x。已在本机 DSH 0.4.0-rc.1 上用隔离 `DSH_HOME` 实测 `link:` 安装、`--dump-config`、真实启动并确认 `/prompt-lens` 命令注册与客户端 bundle 组合；桌面 GUI 卡片视觉与复制按钮仍需重启后人工确认。

### npm 安装（已验证）

**完全退出 DSH** 后执行：

```bash
"/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh" \
  plugin --profile desktop add @dsjerry/prompt-lens@0.1.5
```

### 本地 link（已验证，开发 / 离线）

见 `plugins/dsh/README.md`：完全退出 DSH 后执行（`<pkg>` 为 Release 包解压目录或仓库根）

```bash
"/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh" \
  plugin --profile desktop add "link:<pkg>/plugins/dsh"
```

### 从 git 地址安装（待仓库推送后验证）

仓库推到可访问的 git 地址后，预期使用 DSH 的插件安装命令指向仓库 / 插件子目录，例如：

```bash
dsh plugin --profile desktop add "git+https://github.com/<org>/prompt-lens.git"
# 或按 DSH 版本文档使用其支持的 git/subdir 写法
```

**注意**：`dsh plugin add <git 地址>` 的具体 URL 写法、是否支持子目录（`plugins/dsh`）、以及桌面端是否需要重新打包，尚未实测；npm 与本地 link 方式已验证。

### PATH / 二进制检测

`dsh-host.js`（源码 `plugins/dsh/index.js`）的 `resolveBin` 顺序：

1. 插件 config 的 `bin`（`cordis.patch.yml` 覆盖）；
2. 统一 npm 包内置二进制 `bin/binaries/<platform>/prompt-lens[.exe]`；
3. 仓库构建产物 `<repo>/target/release/prompt-lens`；
4. `~/.cargo/bin/prompt-lens`；
5. `PATH` 中的 `prompt-lens`（Windows 用 `where`，其他平台 `command -v`）。

都找不到时，`/prompt-lens` 返回错误卡片，提示 `cargo build --release` 或配置 `bin`；不会让 DSH 崩溃。`dsh plugin add <git 地址>` 安装后若插件位于缓存目录，优先级 2 通常不命中，此时应确保 `prompt-lens` 在 PATH（`cargo install --path crates/cli`）或显式配置 `bin`。

OpenCode 桥接插件不需要二进制即可写 inbox；`prompt-lens suggest` 需要 CLI 在 PATH 或使用绝对路径调用。

## 5. 未实测清单

- Homebrew tap / Formula / bottle：未创建、未发布、未实测。
- npm 单包 `0.1.5`：已通过 GitHub Actions Trusted Publishing（OIDC）发布，含 provenance 与 README；已实测 `npm install @dsjerry/prompt-lens`（macOS arm64）、`opencode plugin add @dsjerry/prompt-lens` 并在真实 OpenCode 运行中加载插件写入 inbox、`dsh plugin --profile <temp> add @dsjerry/prompt-lens@0.1.3`（DSH 0.4.0-rc.1 下通过 `./dsh` 子路径正常加载、`--dump-config` 插入 `prompt-lens-host`、`resolveBin` 找到包内二进制）。`0.1.2` 因统一入口的 default 导出被 Cordis 误取导致 DSH 导入失败，已在 `0.1.3` 修复；`0.1.5` 补充 DSH 精确版本安装与 `minimumReleaseAge` 冷却期说明。Windows/Linux 的 npm 安装仅由 CI 构建对应平台二进制，未逐平台手工运行 npm 安装。
- 旧多包清理：`0.1.0` 的 `@dsjerry/prompt-lens` + 7 个分拆包尚未 unpublish；本机 npm token 绕过 2FA 被 403 拒绝，需执行 `npm login --auth-type=web` 后运行 `scripts/cleanup-old-npm-packages.sh` 或在 npmjs.com 手动删除。
- `dsh plugin add <git 地址>`：npm 与本地 `link:` 已验证；远程 git 安装写法尚未实测。
- npm 自动发布 workflow job：已改为 OIDC Trusted Publishing（`id-token: write`，无需 `NPM_TOKEN`）；`@dsjerry/prompt-lens` 的 trusted publisher 已配置，`0.1.1` 已走此路径发布并生成 provenance。
- GitHub Releases 各平台压缩包的运行验证：由 `.github/workflows/release.yml` 构建并上传校验文件；本地与真实环境测试覆盖了 macOS 构建与功能，Windows/Linux 二进制只做构建与打包，未在每个平台逐一做完整运行时回归。
- CI workflow（`.github/workflows/ci.yml`）：已在 GitHub Actions 上运行；本地按同样命令验证。
