# 分发与安装方案

> 状态（2026-12-22）：**GitHub Releases 预编译包由 `.github/workflows/release.yml` 在 `v*` tag 时构建**（macOS arm64/x64、Linux x86_64/aarch64、Windows x86_64）；**npm 包 `0.1.0` 已发布**（CLI 主包 + 5 个平台二进制包 + DSH / OpenCode 插件包）；`0.1.1` 已准备好通过 GitHub Actions Trusted Publishing（OIDC）发布（待 npmjs.com 各包配置 trusted publisher）；**Homebrew tap 尚未发布**。

## 1. 当前可用：npm 与 GitHub Releases 预编译包

通过 npm 安装 CLI（Node 18+，自动通过 `optionalDependencies` 安装当前平台二进制）：

```bash
npm install -g @dsjerry/prompt-lens        # 命令名为 prompt-lens
npx @dsjerry/prompt-lens doctors           # 或临时运行
```

平台二进制包：`prompt-lens-darwin-arm64`、`prompt-lens-darwin-x64`、`prompt-lens-linux-x64`、`prompt-lens-linux-arm64`、`prompt-lens-windows-x64`。插件包：`prompt-lens-plugin-dsh`、`prompt-lens-plugin-opencode`（见第 3 节）。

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

## 3. npm 包（`0.1.0` 已发布；`0.1.1` 走 Trusted Publishing）

已发布到 npmjs：

| 包名 | 内容 |
|---|---|
| `@dsjerry/prompt-lens` | CLI 主包：仅 Node shim（`bin/prompt-lens.js`）+ 5 个 `optionalDependencies` 平台包；命令名 `prompt-lens` |
| `prompt-lens-darwin-arm64` / `-darwin-x64` | macOS 预编译二进制（`os`/`cpu` 限制） |
| `prompt-lens-linux-x64` / `-linux-arm64` | Linux glibc 预编译二进制 |
| `prompt-lens-windows-x64` | Windows `prompt-lens.exe` |
| `prompt-lens-plugin-dsh` | DSH 插件（`index.js` + `client.js` + `cordis.patch.yml`），纯 JS |
| `prompt-lens-plugin-opencode` | OpenCode 插件（单文件 `index.js`），纯 JS |

安装：

```bash
npm install -g @dsjerry/prompt-lens                       # CLI
opencode plugin add prompt-lens-plugin-opencode           # OpenCode 插件
dsh plugin --profile desktop add prompt-lens-plugin-dsh   # DSH 插件
```

主包名用 `@dsjerry/prompt-lens` 是因为 npm 拒绝未 scoped 的 `prompt-lens`（与已有 `promptlens` 过近）。插件的 npm 包只包含 JS，仍需先安装 CLI 二进制（`npm install -g @dsjerry/prompt-lens` 或 Release 包）。

构建与发布：`scripts/publish-npm.mjs` 会从 GitHub Release 资产解压二进制并生成 8 个包；在 GitHub Actions 中（`GITHUB_ACTIONS=true`）会自动加 `--provenance`。`.github/workflows/release.yml` 的 `npm` job 使用 **npm Trusted Publishing（OIDC）**：job 权限为 `id-token: write` + `contents: read`，安装 `npm@^11.15.0`，不再需要 `NPM_TOKEN` secret。

首次启用 trusted publishing 需要先在 npmjs.com 为 8 个包逐个配置（Packages → 包 → Settings → Trusted publishing → Add trusted publisher）：Provider 选 **GitHub Actions**，Repository 填 `dsjerry/prompt-lens`，Workflow 填 `release.yml`，Environment 留空，勾选允许 `npm publish`；也可以在本机通过 2FA 登录后运行 `scripts/trust-npm-packages.sh`（npm CLI 的 `npm trust github`；注意绕过 2FA 的 granular token 会被 npm 拒绝）。配置完成后推送 `v*` tag，release workflow 会自动发布带 provenance 的 npm 包。

限制与未验证项：

- npm 的 `optionalDependencies` 在 `--no-optional`、pnpm/yarn 某些配置或离线环境下可能不安装平台包，此时用 `PROMPT_LENS_BIN` 或重新安装；shim 会给出提示。
- musl/Alpine 暂无构建；Windows 仅 x64，macOS 提供 arm64/x64，Linux 提供 x86_64/aarch64（glibc）。
- 平台包版本必须与主包严格同步；重新发布需更新版本号（`Cargo.toml` 与 tag 对齐）。
- `0.1.0` 为本机 npm 登录账号手工发布（当时未配 trusted publisher）；`0.1.1` 起改为 GitHub Actions Trusted Publishing（OIDC）并带 provenance，需要先在 npmjs.com 配置 trusted publisher（见上）。

## 4. DSH 插件安装与 PATH 检测

插件本身不含分析逻辑，只调用 `prompt-lens`。因此安装分两步：**CLI 可用** + **插件被 DSH 加载**。

### npm 安装（已验证）

**完全退出 DSH** 后执行：

```bash
"/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh" \
  plugin --profile desktop add prompt-lens-plugin-dsh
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

`plugins/dsh/index.js` 的 `resolveBin` 顺序：

1. 插件 config 的 `bin`（`cordis.patch.yml` 覆盖）；
2. 仓库构建产物 `<repo>/target/release/prompt-lens`；
3. `~/.cargo/bin/prompt-lens`；
4. `PATH` 中的 `prompt-lens`（Windows 用 `where`，其他平台 `command -v`）。

都找不到时，`/prompt-lens` 返回错误卡片，提示 `cargo build --release` 或配置 `bin`；不会让 DSH 崩溃。`dsh plugin add <git 地址>` 安装后若插件位于缓存目录，优先级 2 通常不命中，此时应确保 `prompt-lens` 在 PATH（`cargo install --path crates/cli`）或显式配置 `bin`。

OpenCode 桥接插件不需要二进制即可写 inbox；`prompt-lens suggest` 需要 CLI 在 PATH 或使用绝对路径调用。

## 5. 未实测清单

- Homebrew tap / Formula / bottle：未创建、未发布、未实测。
- npm 包：`0.1.0` 已发布，`@dsjerry/prompt-lens`（macOS arm64 实测安装并运行 `--version` / `doctors`）、`opencode plugin add prompt-lens-plugin-opencode` 与 `dsh plugin --profile <temp> add prompt-lens-plugin-dsh`（隔离环境实测安装成功）；`0.1.0` 的主包与平台包缺少 README，源码已修复，待 `0.1.1` 通过 Trusted Publishing 发布；Windows/Linux 的 npm 安装仅由 CI 构建对应平台二进制，未逐平台手工运行 npm 安装。
- `dsh plugin add <git 地址>`：npm 与本地 `link:` 已验证；远程 git 安装写法尚未实测。
- npm 自动发布 workflow job：已改为 OIDC Trusted Publishing（`id-token: write`，无需 `NPM_TOKEN`）；需先在 npmjs.com 为 8 个包配置 trusted publisher（或本机通过 2FA 后运行 `scripts/trust-npm-packages.sh`），之后 `v*` tag 自动发布 `0.1.1+`。
- GitHub Releases 各平台压缩包的运行验证：由 `.github/workflows/release.yml` 构建并上传校验文件；本地与真实环境测试覆盖了 macOS 构建与功能，Windows/Linux 二进制只做构建与打包，未在每个平台逐一做完整运行时回归。
- CI workflow（`.github/workflows/ci.yml`）：已在 GitHub Actions 上运行；本地按同样命令验证。
