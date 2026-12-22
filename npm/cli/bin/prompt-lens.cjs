#!/usr/bin/env node
'use strict'

const { spawnSync } = require('node:child_process')
const fs = require('node:fs')
const path = require('node:path')

function platformDir() {
  const key = process.platform === 'win32' ? `windows-${process.arch}` : `${process.platform}-${process.arch}`
  return ['darwin-arm64', 'darwin-x64', 'linux-x64', 'linux-arm64', 'windows-x64'].includes(key) ? key : null
}

function findBinary() {
  if (process.env.PROMPT_LENS_BIN) return process.env.PROMPT_LENS_BIN
  const dir = platformDir()
  if (!dir) return null
  const exe = process.platform === 'win32' ? 'prompt-lens.exe' : 'prompt-lens'
  const candidates = [
    path.join(__dirname, 'binaries', dir, exe),
    path.resolve(__dirname, '..', 'bin', 'binaries', dir, exe),
  ]
  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) return candidate
  }
  return null
}

const bin = findBinary()
if (!bin) {
  const key = `${process.platform}-${process.arch}`
  console.error(`prompt-lens: no bundled binary found for ${key}.`)
  console.error('Supported platforms: macOS arm64/x64, Linux x86_64/arm64, Windows x64.')
  console.error('Reinstall @dsjerry/prompt-lens, or set PROMPT_LENS_BIN to an existing prompt-lens executable.')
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
