#!/usr/bin/env node
'use strict'

const { spawnSync } = require('node:child_process')
const fs = require('node:fs')
const path = require('node:path')

function platformPackage() {
  switch (`${process.platform}-${process.arch}`) {
    case 'darwin-arm64':
      return 'prompt-lens-darwin-arm64'
    case 'darwin-x64':
      return 'prompt-lens-darwin-x64'
    case 'linux-x64':
      return 'prompt-lens-linux-x64'
    case 'linux-arm64':
      return 'prompt-lens-linux-arm64'
    case 'win32-x64':
      return 'prompt-lens-windows-x64'
    default:
      return null
  }
}

function findBinary() {
  if (process.env.PROMPT_LENS_BIN) return process.env.PROMPT_LENS_BIN
  const pkg = platformPackage()
  if (!pkg) return null
  const exe = process.platform === 'win32' ? 'prompt-lens.exe' : 'prompt-lens'
  const candidates = []
  try {
    const pkgJson = require.resolve(`${pkg}/package.json`)
    candidates.push(path.join(path.dirname(pkgJson), 'bin', exe))
  } catch {
    // optional dependency may not be resolvable through require.resolve; try common layouts below
  }
  candidates.push(
    path.resolve(__dirname, '..', 'node_modules', pkg, 'bin', exe),
    path.resolve(__dirname, '..', '..', pkg, 'bin', exe),
  )
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) return candidate
  }
  return null
}

const bin = findBinary()
if (!bin) {
  const key = `${process.platform}-${process.arch}`
  const pkg = platformPackage() || `a platform package for ${key}`
  console.error(`prompt-lens: no prebuilt binary found for ${key}.`)
  console.error(`Install or reinstall with optional dependencies enabled (needs ${pkg}),`)
  console.error('or set PROMPT_LENS_BIN to the path of an existing prompt-lens executable.')
  process.exit(1)
}

if (process.platform !== 'win32') {
  try {
    fs.accessSync(bin, fs.constants.X_OK)
  } catch {
    try {
      fs.chmodSync(bin, 0o755)
    } catch {
      // let spawn report the real error if the binary is still not executable
    }
  }
}

const result = spawnSync(bin, process.argv.slice(2), { stdio: 'inherit', windowsHide: true })
if (result.error) {
  console.error(`prompt-lens: failed to run ${bin}: ${result.error.message}`)
  process.exit(1)
}
if (result.signal) {
  process.kill(process.pid, result.signal)
}
process.exit(result.status === null ? 1 : result.status)
