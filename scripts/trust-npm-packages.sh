#!/usr/bin/env bash
# 为所有 PromptLens npm 包配置 GitHub Actions Trusted Publishing（OIDC）。
#
# 前置条件（见 npm 文档）：
#   - npm CLI >= 11.15（本机：npm install -g npm@^11.15.0）
#   - npm 账号已开启 2FA，并且当前登录会话已通过 2FA（推荐先执行 `npm login --auth-type=web`）
#   - 不能使用“绕过 2FA 的 granular access token”；npm trust 会拒绝
#   - 8 个包均已存在于 npm registry（首次发布后可配置）
#
# 也可以在 npmjs.com → 各包 Settings → Trusted publishing 手动添加：
#   Provider: GitHub Actions
#   Repository: dsjerry/prompt-lens
#   Workflow: release.yml
#   Environment: (留空)
#   允许 npm publish（Allow publish）

set -euo pipefail

REPO="${NPM_TRUST_REPO:-dsjerry/prompt-lens}"
WORKFLOW="${NPM_TRUST_WORKFLOW:-release.yml}"
PACKAGES=(
  "@dsjerry/prompt-lens"
  "prompt-lens-darwin-arm64"
  "prompt-lens-darwin-x64"
  "prompt-lens-linux-x64"
  "prompt-lens-linux-arm64"
  "prompt-lens-windows-x64"
  "prompt-lens-plugin-dsh"
  "prompt-lens-plugin-opencode"
)

for pkg in "${PACKAGES[@]}"; do
  echo "== 配置 trusted publisher: ${pkg} =="
  npm trust github "${pkg}" --file "${WORKFLOW}" --repo "${REPO}" --allow-publish -y
  sleep 2
done

echo "完成。现在 tag v* 推送触发的 release.yml 的 npm job 会通过 OIDC 发布，无需 NPM_TOKEN。"
