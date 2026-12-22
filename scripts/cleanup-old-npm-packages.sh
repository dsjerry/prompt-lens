#!/usr/bin/env bash
# 清理 0.1.0 时期拆分发布的旧 npm 包（统一单包 @dsjerry/prompt-lens 已发布 0.1.1）。
#
# 注意：npm unpublish 属于账号级变更，必须使用带 2FA 的登录会话；
# 绕过 2FA 的 granular access token 会被 npm 403 拒绝。
# 推荐先执行：npm login --auth-type=web
#
# 也可以在 npmjs.com 各包页面 Settings → 手动 Unpublish。

set -euo pipefail

echo "== 移除 @dsjerry/prompt-lens 的旧版本 0.1.0 =="
npm unpublish @dsjerry/prompt-lens@0.1.0 --force

for pkg in \
  prompt-lens-darwin-arm64 \
  prompt-lens-darwin-x64 \
  prompt-lens-linux-x64 \
  prompt-lens-linux-arm64 \
  prompt-lens-windows-x64 \
  prompt-lens-plugin-dsh \
  prompt-lens-plugin-opencode
do
  echo "== 移除旧包 ${pkg} =="
  npm unpublish "${pkg}" --force
  sleep 1
done

echo "清理完成。npm 上应只剩统一单包 @dsjerry/prompt-lens。"
