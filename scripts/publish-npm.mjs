#!/usr/bin/env node
// 从 GitHub Release 资产构建并（可选）发布统一 npm 包 @dsjerry/prompt-lens：
//   - CLI shim + 5 个平台预编译二进制（都放在同一个包里）
//   - DSH 插件（host + client + cordis.patch.yml）
//   - OpenCode 插件桥接
//
// 用法：
//   node scripts/publish-npm.mjs --tag v0.1.1                 # 只生成到 npm-dist/prompt-lens
//   node scripts/publish-npm.mjs --tag v0.1.1 --publish       # 构建并 npm publish
//   node scripts/publish-npm.mjs --tag v0.1.1 --assets <dir>  # 使用已下载的 Release 资产
//
// 依赖：gh（未指定 --assets 时下载 Release 资产）、tar/unzip（解压）、npm（发布）。

import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')
const PACKAGE_NAME = '@dsjerry/prompt-lens'

function parseArgs(argv) {
  const out = {
    tag: null,
    version: null,
    assets: null,
    outDir: path.join(ROOT, 'npm-dist'),
    publish: false,
    skipExisting: false,
    repo: 'dsjerry/prompt-lens',
  }
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i]
    const next = () => {
      i += 1
      if (i >= argv.length) throw new Error(`缺少 ${a} 的值`)
      return argv[i]
    }
    if (a === '--tag') out.tag = next()
    else if (a === '--version') out.version = next()
    else if (a === '--assets') out.assets = path.resolve(next())
    else if (a === '--out') out.outDir = path.resolve(next())
    else if (a === '--repo') out.repo = next()
    else if (a === '--publish') out.publish = true
    else if (a === '--skip-existing') out.skipExisting = true
    else if (a === '-h' || a === '--help') {
      console.log('用法: node scripts/publish-npm.mjs --tag v0.1.1 [--assets <dir>] [--out <dir>] [--publish] [--skip-existing]')
      process.exit(0)
    } else {
      throw new Error(`未知参数: ${a}`)
    }
  }
  if (!out.tag && !out.version) throw new Error('需要 --tag vX.Y.Z 或 --version X.Y.Z')
  if (!out.version) out.version = out.tag.replace(/^v/, '')
  if (!out.tag) out.tag = `v${out.version}`
  return out
}

function run(cmd, args, opts = {}) {
  const res = spawnSync(cmd, args, { stdio: 'inherit', ...opts })
  if (res.error) throw res.error
  if (res.status !== 0) throw new Error(`${cmd} ${args.join(' ')} 退出码 ${res.status}`)
  return res
}

function copyDir(src, dst) {
  fs.rmSync(dst, { recursive: true, force: true })
  fs.cpSync(src, dst, {
    recursive: true,
    filter: (p) => !p.split(path.sep).includes('node_modules') && !p.endsWith('/.DS_Store'),
  })
}

function patchJson(file, fn) {
  const data = JSON.parse(fs.readFileSync(file, 'utf8'))
  fn(data)
  fs.writeFileSync(file, JSON.stringify(data, null, 2) + '\n')
}

function replaceInFile(file, replacements) {
  if (!fs.existsSync(file)) return
  let s = fs.readFileSync(file, 'utf8')
  for (const [from, to] of replacements) s = s.split(from).join(to)
  fs.writeFileSync(file, s)
}

function findFile(dir, name) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, entry.name)
    if (entry.isDirectory()) {
      const hit = findFile(p, name)
      if (hit) return hit
    } else if (entry.name === name) {
      return p
    }
  }
  return null
}

// 与 npm/cli/bin/prompt-lens.cjs 和 plugins/dsh/index.js 中的目录命名保持一致
const PLATFORMS = [
  { pkg: 'linux-x64', asset: 'linux-x86_64', archive: 'tar.gz' },
  { pkg: 'linux-arm64', asset: 'linux-aarch64', archive: 'tar.gz' },
  { pkg: 'darwin-arm64', asset: 'macos-arm64', archive: 'tar.gz' },
  { pkg: 'darwin-x64', asset: 'macos-x86_64', archive: 'tar.gz' },
  { pkg: 'windows-x64', asset: 'windows-x86_64', archive: 'zip' },
]

function repoFields(pkg) {
  pkg.license = 'MIT'
  pkg.repository = { type: 'git', url: 'git+https://github.com/dsjerry/prompt-lens.git' }
  pkg.homepage = 'https://github.com/dsjerry/prompt-lens'
  pkg.bugs = { url: 'https://github.com/dsjerry/prompt-lens/issues' }
}

function ensureFile(p) {
  if (!fs.existsSync(p)) throw new Error(`缺少必要文件: ${p}`)
}

function main() {
  const args = parseArgs(process.argv.slice(2))
  const assetsDir = args.assets || fs.mkdtempSync(path.join(os.tmpdir(), `prompt-lens-assets-${args.tag}-`))
  fs.mkdirSync(assetsDir, { recursive: true })

  if (!args.assets) {
    console.log(`下载 ${args.tag} Release 资产到 ${assetsDir} ...`)
    run('gh', [
      'release', 'download', args.tag,
      '--repo', args.repo,
      '--dir', assetsDir,
      '--pattern', `prompt-lens-${args.tag}-*`,
    ])
  }

  fs.rmSync(args.outDir, { recursive: true, force: true })
  const pkgDir = path.join(args.outDir, 'prompt-lens')
  fs.mkdirSync(pkgDir, { recursive: true })
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'prompt-lens-npm-extract-'))

  // 1. CLI shim 与 README/package.json 模板
  copyDir(path.join(ROOT, 'npm/cli'), pkgDir)

  // 2. 平台二进制放入 bin/binaries/<platform>/
  for (const p of PLATFORMS) {
    const assetName = `prompt-lens-${args.tag}-${p.asset}.${p.archive}`
    const assetPath = path.join(assetsDir, assetName)
    if (!fs.existsSync(assetPath)) throw new Error(`找不到 Release 资产: ${assetPath}`)

    const extractDir = path.join(tmpRoot, p.pkg)
    fs.mkdirSync(extractDir, { recursive: true })
    const exeName = p.pkg.startsWith('windows-') ? 'prompt-lens.exe' : 'prompt-lens'
    if (p.archive === 'tar.gz') {
      run('tar', ['-xzf', assetPath, '-C', extractDir])
    } else {
      // 只取 exe，避免 macOS unzip 处理 Windows zip 里的中文文档文件名编码问题
      run('unzip', ['-q', '-o', '-j', assetPath, exeName, '-d', extractDir])
    }
    const found = findFile(extractDir, exeName)
    if (!found) throw new Error(`资产 ${assetName} 中找不到 ${exeName}`)

    const binDir = path.join(pkgDir, 'bin', 'binaries', p.pkg)
    fs.mkdirSync(binDir, { recursive: true })
    const target = path.join(binDir, exeName)
    fs.copyFileSync(found, target)
    if (!p.pkg.startsWith('windows-')) fs.chmodSync(target, 0o755)
  }

  // 3. DSH 插件（host / client / patch），包名统一为 @dsjerry/prompt-lens
  fs.copyFileSync(path.join(ROOT, 'plugins/dsh/index.js'), path.join(pkgDir, 'dsh-host.js'))
  replaceInFile(path.join(pkgDir, 'dsh-host.js'), [['@local/dsh-prompt-lens', PACKAGE_NAME]])
  fs.copyFileSync(path.join(ROOT, 'plugins/dsh/client.js'), path.join(pkgDir, 'client.js'))
  replaceInFile(path.join(pkgDir, 'client.js'), [['@local/dsh-prompt-lens', PACKAGE_NAME]])
  fs.copyFileSync(path.join(ROOT, 'plugins/dsh/cordis.patch.yml'), path.join(pkgDir, 'cordis.patch.yml'))
  // 注意：统一入口 index.js 有 default 导出（OpenCode 插件），而 Cordis 的 unwrapExports 会优先取 default；
  // 因此 DSH 必须通过子路径 exports['./dsh'] 加载只有具名导出的 dsh-host.js。
  replaceInFile(path.join(pkgDir, 'cordis.patch.yml'), [['@local/dsh-prompt-lens', `${PACKAGE_NAME}/dsh`]])

  // 4. OpenCode 插件桥接
  fs.copyFileSync(path.join(ROOT, 'plugins/opencode/index.js'), path.join(pkgDir, 'opencode-plugin.js'))

  // 5. 统一入口：DSH host 具名导出 + OpenCode 默认/具名导出
  fs.writeFileSync(
    path.join(pkgDir, 'index.js'),
    [
      '// Unified entry for @dsjerry/prompt-lens',
      '// - DSH host plugin: named exports (name / inject / apply / ...)',
      '// - OpenCode plugin: default descriptor + PromptLensPlugin / setupPromptLensV2',
      "export * from './dsh-host.js'",
      "export { default, PromptLensPlugin, setupPromptLensV2 } from './opencode-plugin.js'",
      '',
    ].join('\n'),
  )

  // 6. 更新 package.json 版本与仓库字段
  patchJson(path.join(pkgDir, 'package.json'), (pkg) => {
    pkg.name = PACKAGE_NAME
    pkg.version = args.version
    delete pkg.private
    repoFields(pkg)
  })

  for (const necessary of ['package.json', 'README.md', 'index.js', 'dsh-host.js', 'client.js', 'cordis.patch.yml', 'opencode-plugin.js', 'bin/prompt-lens.cjs']) {
    ensureFile(path.join(pkgDir, necessary))
  }

  fs.rmSync(tmpRoot, { recursive: true, force: true })
  console.log(`已生成 ${PACKAGE_NAME}@${args.version} 到 ${pkgDir}`)
  console.log('内容: CLI shim + 5 平台二进制 + DSH 插件 + OpenCode 插件')

  if (!args.publish) {
    console.log('未指定 --publish，仅生成包。')
    return
  }

  if (args.skipExisting) {
    const exists = spawnSync('npm', ['view', `${PACKAGE_NAME}@${args.version}`, 'version'], {
      stdio: 'ignore',
      env: process.env,
    })
    if (exists.status === 0) {
      console.log(`跳过已发布：${PACKAGE_NAME}@${args.version}`)
      return
    }
  }

  console.log(`\n发布 ${PACKAGE_NAME}@${args.version} ...`)
  const publishArgs = ['publish', '--access', 'public']
  if (process.env.GITHUB_ACTIONS === 'true') publishArgs.push('--provenance')
  run('npm', publishArgs, { cwd: pkgDir, env: process.env })
  console.log('\nnpm 发布完成。')
}

main()
