#!/usr/bin/env node
// 从 GitHub Release 资产构建并（可选）发布 npm 包：
//   - prompt-lens（CLI 主包，node shim + optionalDependencies 平台二进制）
//   - prompt-lens-<platform>（5 个平台预编译二进制包）
//   - prompt-lens-plugin-dsh / prompt-lens-plugin-opencode（插件包）
//
// 用法：
//   node scripts/publish-npm.mjs --tag v0.1.0                 # 只生成到 npm-dist/
//   node scripts/publish-npm.mjs --tag v0.1.0 --publish       # 构建并 npm publish
//   node scripts/publish-npm.mjs --tag v0.1.0 --assets <dir>  # 使用已下载的 Release 资产
//
// 依赖：gh（未指定 --assets 时下载 Release 资产）、tar/unzip（解压）、npm（发布）。

import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import { fileURLToPath } from 'node:url'

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..')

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
      console.log('用法: node scripts/publish-npm.mjs --tag v0.1.0 [--assets <dir>] [--out <dir>] [--publish] [--skip-existing]')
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

const PLATFORMS = [
  { pkg: 'linux-x64', asset: 'linux-x86_64', os: 'linux', cpu: 'x64', archive: 'tar.gz' },
  { pkg: 'linux-arm64', asset: 'linux-aarch64', os: 'linux', cpu: 'arm64', archive: 'tar.gz' },
  { pkg: 'darwin-arm64', asset: 'macos-arm64', os: 'darwin', cpu: 'arm64', archive: 'tar.gz' },
  { pkg: 'darwin-x64', asset: 'macos-x86_64', os: 'darwin', cpu: 'x64', archive: 'tar.gz' },
  { pkg: 'windows-x64', asset: 'windows-x86_64', os: 'win32', cpu: 'x64', archive: 'zip' },
]

function repoFields(pkg) {
  pkg.license = 'MIT'
  pkg.repository = { type: 'git', url: 'git+https://github.com/dsjerry/prompt-lens.git' }
  pkg.homepage = 'https://github.com/dsjerry/prompt-lens'
  pkg.bugs = { url: 'https://github.com/dsjerry/prompt-lens/issues' }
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
  fs.mkdirSync(args.outDir, { recursive: true })
  const tmpRoot = fs.mkdtempSync(path.join(os.tmpdir(), 'prompt-lens-npm-extract-'))

  const publishDirs = []

  for (const p of PLATFORMS) {
    const pkgName = `prompt-lens-${p.pkg}`
    const assetName = `prompt-lens-${args.tag}-${p.asset}.${p.archive}`
    const assetPath = path.join(assetsDir, assetName)
    if (!fs.existsSync(assetPath)) throw new Error(`找不到 Release 资产: ${assetPath}`)

    const extractDir = path.join(tmpRoot, p.pkg)
    fs.mkdirSync(extractDir, { recursive: true })
    const exeName = p.os === 'win32' ? 'prompt-lens.exe' : 'prompt-lens'
    if (p.archive === 'tar.gz') {
      run('tar', ['-xzf', assetPath, '-C', extractDir])
    } else {
      // 只取 exe，避免 macOS unzip 处理 Windows zip 里的中文文档文件名编码问题
      run('unzip', ['-q', '-o', '-j', assetPath, exeName, '-d', extractDir])
    }
    const found = findFile(extractDir, exeName)
    if (!found) throw new Error(`资产 ${assetName} 中找不到 ${exeName}`)

    const pkgDir = path.join(args.outDir, pkgName)
    fs.mkdirSync(path.join(pkgDir, 'bin'), { recursive: true })
    const target = path.join(pkgDir, 'bin', exeName)
    fs.copyFileSync(found, target)
    if (p.os !== 'win32') fs.chmodSync(target, 0o755)

    const pkg = {
      name: pkgName,
      version: args.version,
      description: `Prebuilt prompt-lens CLI binary for ${p.pkg}`,
      os: [p.os],
      cpu: [p.cpu],
      files: ['bin', 'README.md'],
    }
    repoFields(pkg)
    fs.writeFileSync(path.join(pkgDir, 'package.json'), JSON.stringify(pkg, null, 2) + '\n')
    fs.writeFileSync(
      path.join(pkgDir, 'README.md'),
      [
        `# ${pkgName}`,
        '',
        `Prebuilt \`prompt-lens\` binary for **${p.pkg}** (${p.os}/${p.cpu}).`,
        '',
        `This package is normally installed automatically as an optional dependency of [\`@dsjerry/prompt-lens\`](https://www.npmjs.com/package/@dsjerry/prompt-lens).`,
        '',
        '```bash',
        'npm install -g @dsjerry/prompt-lens',
        'prompt-lens --version',
        '```',
        '',
        'If you install this platform package directly, make sure `@dsjerry/prompt-lens` (the CLI shim) is installed as well.',
        '',
        'Documentation: https://github.com/dsjerry/prompt-lens',
        '',
      ].join('\n'),
    )
    publishDirs.push(pkgDir)
    console.log(`已生成 ${pkgName}@${args.version}`)
  }

  // DSH 插件：源码里保留 @local/dsh-prompt-lens 以兼容本地 link；发布包使用公开包名。
  const dshDir = path.join(args.outDir, 'prompt-lens-plugin-dsh')
  copyDir(path.join(ROOT, 'plugins/dsh'), dshDir)
  for (const file of ['package.json', 'cordis.patch.yml', 'client.js', 'index.js']) {
    replaceInFile(path.join(dshDir, file), [['@local/dsh-prompt-lens', 'prompt-lens-plugin-dsh']])
  }
  patchJson(path.join(dshDir, 'package.json'), (pkg) => {
    pkg.name = 'prompt-lens-plugin-dsh'
    pkg.version = args.version
    delete pkg.private
    repoFields(pkg)
    pkg.files = ['cordis.patch.yml', 'index.js', 'client.js', 'README.md', 'test']
  })
  publishDirs.push(dshDir)
  console.log(`已生成 prompt-lens-plugin-dsh@${args.version}`)

  // OpenCode 插件
  const ocDir = path.join(args.outDir, 'prompt-lens-plugin-opencode')
  copyDir(path.join(ROOT, 'plugins/opencode'), ocDir)
  patchJson(path.join(ocDir, 'package.json'), (pkg) => {
    pkg.name = 'prompt-lens-plugin-opencode'
    pkg.version = args.version
    delete pkg.private
    repoFields(pkg)
    pkg.files = ['index.js', 'README.md', 'test']
  })
  publishDirs.push(ocDir)
  console.log(`已生成 prompt-lens-plugin-opencode@${args.version}`)

  // CLI 主包（依赖平台可选包；放最后发布）
  const cliDir = path.join(args.outDir, 'prompt-lens')
  copyDir(path.join(ROOT, 'npm/cli'), cliDir)
  // README.md 在 npm/cli/ 目录内随 copyDir 一起复制；确保发布包含它
  if (!fs.existsSync(path.join(cliDir, 'README.md'))) {
    throw new Error('npm/cli/README.md 缺失')
  }
  patchJson(path.join(cliDir, 'package.json'), (pkg) => {
    pkg.version = args.version
    pkg.optionalDependencies = {}
    for (const p of PLATFORMS) {
      pkg.optionalDependencies[`prompt-lens-${p.pkg}`] = args.version
    }
    repoFields(pkg)
  })
  publishDirs.push(cliDir)
  console.log(`已生成 prompt-lens@${args.version}`)

  fs.rmSync(tmpRoot, { recursive: true, force: true })
  console.log(`\n所有包已生成到 ${args.outDir}`)

  if (!args.publish) {
    console.log('未指定 --publish，仅生成包。')
    return
  }

  for (const dir of publishDirs) {
    const pkg = JSON.parse(fs.readFileSync(path.join(dir, 'package.json'), 'utf8'))
    if (args.skipExisting) {
      const exists = spawnSync('npm', ['view', `${pkg.name}@${pkg.version}`, 'version'], {
        stdio: 'ignore',
        env: process.env,
      })
      if (exists.status === 0) {
        console.log(`跳过已发布：${pkg.name}@${pkg.version}`)
        continue
      }
    }
    console.log(`\n发布 ${pkg.name}@${pkg.version} ...`)
    const publishArgs = ['publish', '--access', 'public']
    if (process.env.GITHUB_ACTIONS === 'true') publishArgs.push('--provenance')
    run('npm', publishArgs, { cwd: dir, env: process.env })
  }
  console.log('\nnpm 发布完成。')
}

main()
