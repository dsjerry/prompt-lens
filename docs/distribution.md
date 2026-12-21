# 分发与安装方案

> 状态（2026-12-21）：**尚未发布任何 npm 包或 Homebrew tap，也未在发布环境验证过**。下面区分「当前仓库可直接验证的方式」与「待发布/待验证的方案」，不要把未验证渠道当成已可用。

## 1. 当前可用：从源码安装 CLI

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

限制：需要额外维护 tap 仓库与 release tag；源码构建首次耗时较长；bottle 需要处理 macOS Gatekeeper/quarantine 与 glibc 版本；Windows 不在当前支持范围。

## 3. npm `optionalDependencies` 携带各平台二进制（方案，未发布）

事实状态：`@prompt-lens/*` 包尚未发布到 npm；`plugins/dsh` 与 `plugins/opencode` 目前按本地路径 / 单文件加载。

后续方案（esbuild 风格的多平台可选依赖）：

- 主包 `@prompt-lens/cli`：只包含 bin shim（Node 脚本）与 `postinstall`/运行时解析逻辑，不内嵌二进制。
- 平台子包：`@prompt-lens/cli-darwin-arm64`、`@prompt-lens/cli-darwin-x64`、`@prompt-lens/cli-linux-x64`、`@prompt-lens/cli-linux-arm64`，各自在 `package.json` 声明 `os` / `cpu`（Linux 还需注明 `libc` 限制），只放一个 `prompt-lens` 可执行文件。
- 主包用 `optionalDependencies` 引用这些子包；npm 只会安装匹配当前平台的那一个。bin shim 依次尝试 `require.resolve('@prompt-lens/cli-<platform>/bin/prompt-lens')`，找不到时回退 PATH，并提示 `cargo install --path crates/cli`。
- DSH 插件 `resolveBin` 已有类似优先级：`config.bin` → 仓库 `target/release/prompt-lens` → `~/.cargo/bin/prompt-lens` → PATH。

限制与未验证项：

- 需要 npm 发布权限、CI 多平台打包与校验和；当前没有发布流水线。
- npm 的 `optionalDependencies` 在 `--no-optional`、pnpm/yarn 某些配置或离线环境下可能不安装平台包，仍需 PATH 回退。
- musl/Alpine、Windows 暂无构建；二进制体积（Rust 静态 bundled SQLite/zstd）会明显增加包体积。
- 平台包版本必须与主包严格同步，避免 shim 找不到二进制。
- OpenCode 插件目前是纯 JS 单文件，可以直接随 npm 包或复制文件分发；DSH 插件同理，不需要二进制子包，只需 CLI 可用。

## 4. DSH 插件安装与 PATH 检测

插件本身不含分析逻辑，只调用 `prompt-lens`。因此安装分两步：**CLI 可用** + **插件被 DSH 加载**。

### 本地 link（当前已验证的方式）

见 `plugins/dsh/README.md`：完全退出 DSH 后执行

```bash
"/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin/dsh" \
  plugin --profile desktop add "link:$HOME/Workspace/prompt-lens/plugins/dsh"
```

### 从 git 地址安装（待仓库推送后验证）

仓库推到可访问的 git 地址后，预期使用 DSH 的插件安装命令指向仓库 / 插件子目录，例如：

```bash
dsh plugin --profile desktop add "git+https://github.com/<org>/prompt-lens.git"
# 或按 DSH 版本文档使用其支持的 git/subdir 写法
```

**注意**：`dsh plugin add <git 地址>` 的具体 URL 写法、是否支持子目录（`plugins/dsh`）、以及桌面端是否需要重新打包，尚未实测；本地 link 方式是当前唯一验证过的安装方式。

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
- npm `@prompt-lens/*` 主包与平台子包：未发布、未实测。
- `dsh plugin add <git 地址>`：未在推送后的远程仓库上实测；本地 `link:` 已验证。
- OpenCode 插件在真实 OpenCode 运行时中的加载与事件字段：仅用 fake ctx/事件跑过单测（见 `plugins/opencode/README.md`）。
- CI workflow（`.github/workflows/ci.yml`）：仓库推到 GitHub 后才真正运行；本地按同样命令验证。
