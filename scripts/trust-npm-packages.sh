#!/usr/bin/env bash
# 为统一 npm 包 @dsjerry/prompt-lens 配置 GitHub Actions Trusted Publishing（OIDC）。
#
# 前置条件（见 npm 文档）：
#   - npm CLI >= 11.15（本机：npm install -g npm@^11.15.0）
#   - npm 账号已开启 2FA，并且当前登录会话已通过 2FA（推荐先执行 `npm login --auth-type=web`）
#   - 不能使用“绕过 2FA 的 granular access token”；npm trust 会拒绝
#   - 包已存在于 npm registry
#
# 也可以在 npmjs.com → 包 Settings → Trusted publishing 手动配置：
#   Provider: GitHub Actions
#   Repository: dsjerry/prompt-lens
#   Workflow: release.yml
#   Environment: (留空)
#   允许 npm publish

set -euo pipefail

REPO="${NPM_TRUST_REPO:-dsjerry/prompt-lens}"
WORKFLOW="${NPM_TRUST_WORKFLOW:-release.yml}"
PACKAGE="${NPM_TRUST_PACKAGE:-@dsjerry/prompt-lens}"

npm trust github "${PACKAGE}" --file "${WORKFLOW}" --repo "${REPO}" --allow-publish -y

echo "完成。现在 tag v* 推送触发的 release.yml 的 npm job 会通过 OIDC 发布，无需 NPM_TOKEN。"
