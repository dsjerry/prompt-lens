/**
 * PromptLens 的 DSH Host 插件（薄壳）。
 *
 * 注册斜杠命令：
 *
 *   /prompt-lens                      用法 + 体检（二进制、数据源）
 *   /prompt-lens here [--project X]   只扫当前项目（按目录名过滤）
 *   /prompt-lens all [--since 30d]    扫描全部来源
 *   /prompt-lens review [N]           评审 N 轮（默认 5，走本机无头 agent）
 *   /prompt-lens report               生成完整 markdown 报告并返回路径
 *   /prompt-lens doctor               数据源与无头 agent 体检
 *
 * 插件只做三件事：定位二进制、转发参数、把 `--json` 输出渲染成聊天里的摘要。
 * 所有解析与指标都在 prompt-lens CLI 里；只用 Node 内置模块，任何 profile 都能直接加载。
 *
 * @module @local/dsh-prompt-lens
 */
import { spawnSync } from 'node:child_process'
import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'
import zlib from 'node:zlib'
import { fileURLToPath } from 'node:url'

export const name = 'prompt-lens-host'
export const inject = []

const PLUGIN_ROOT = path.dirname(fileURLToPath(import.meta.url))
const REPO_ROOT = path.resolve(PLUGIN_ROOT, '..', '..')
const MAX_OUTPUT = 32 * 1024 * 1024
// 最近一次生成的完整报告路径；`/prompt-lens open` 优先打开它
let lastReportPath = null

const USAGE = [
  'Usage: /prompt-lens <here|all|review|report|open|doctor> [options]',
  '',
  '  here [--project X] [--since 30d]   只扫当前项目（默认按会话目录名过滤）',
  '  all  [--since 30d] [--source dsh,opencode,claude-code]   扫描全部来源',
  '  review [N] [--reviewer auto|mock|claude|codex]   评审 N 轮（默认 5）',
  '  report                            生成完整 markdown 报告并返回路径',
  '  open                              用系统默认应用打开最近一份完整报告',
  '  doctor                            检查数据源与无头 agent 是否可用',
].join('\n')

// ---------------------------------------------------------------------------
// 二进制定位与调用
// ---------------------------------------------------------------------------

function isExecutableFile(p) {
  try {
    const st = fs.statSync(p)
    return st.isFile() && (process.platform === 'win32' || (st.mode & 0o111) !== 0)
  } catch {
    return false
  }
}

export function resolveBin(config = {}) {
  const candidates = [
    typeof config.bin === 'string' && config.bin.trim() ? config.bin.trim() : null,
    path.join(REPO_ROOT, 'target', 'release', 'prompt-lens'),
    path.join(os.homedir(), '.cargo', 'bin', 'prompt-lens'),
  ].filter(Boolean)
  for (const c of candidates) {
    if (isExecutableFile(c)) return c
  }
  const which = process.platform === 'win32' ? 'where' : 'command -v'
  const shell = process.platform === 'win32' ? spawnSync(which, ['prompt-lens'], { encoding: 'utf8' }) : spawnSync('/bin/sh', ['-c', `${which} prompt-lens`], { encoding: 'utf8' })
  const hit = (shell.stdout || '').split(/\r?\n/).map((s) => s.trim()).find((s) => s && isExecutableFile(s))
  return hit || null
}

export function runCli(bin, args, { cwd, timeoutMs = 60_000 } = {}) {
  const result = spawnSync(bin, args, {
    cwd,
    encoding: 'utf8',
    timeout: timeoutMs,
    maxBuffer: MAX_OUTPUT,
    env: { ...process.env, HOME: process.env.HOME || os.homedir() },
  })
  const stdout = result.stdout || ''
  const stderr = result.stderr || ''
  if (result.error) {
    return { ok: false, stdout, stderr, error: result.error.message || String(result.error) }
  }
  if (result.status !== 0) {
    return { ok: false, stdout, stderr, error: `prompt-lens 退出码 ${result.status}` }
  }
  return { ok: true, stdout, stderr, error: null }
}

export function parseReportJson(stdout) {
  const text = String(stdout || '').trim()
  if (!text) return null
  try {
    return JSON.parse(text)
  } catch {
    const start = text.indexOf('{')
    const end = text.lastIndexOf('}')
    if (start >= 0 && end > start) {
      try {
        return JSON.parse(text.slice(start, end + 1))
      } catch {
        return null
      }
    }
    return null
  }
}

// ---------------------------------------------------------------------------
// 参数解析
// ---------------------------------------------------------------------------

export function parseArgs(raw) {
  const tokens = String(raw || '').trim().split(/\s+/).filter(Boolean)
  const sub = tokens[0] && !tokens[0].startsWith('-') ? tokens[0].toLowerCase() : ''
  const rest = sub ? tokens.slice(1) : tokens
  const opts = { since: null, project: null, source: null, reviewer: null, sample: null }
  for (let i = 0; i < rest.length; i += 1) {
    const t = rest[i]
    const next = () => rest[i + 1]
    if (t === '--since' && next()) { opts.since = next(); i += 1 }
    else if (t === '--project' && next()) { opts.project = next(); i += 1 }
    else if (t === '--source' && next()) { opts.source = next(); i += 1 }
    else if (t === '--reviewer' && next()) { opts.reviewer = next(); i += 1 }
    else if (/^\d+$/.test(t)) { opts.sample = Number(t) }
  }
  return { sub, opts }
}

function invocationCwd(invocation) {
  const direct = [
    invocation?.cwd,
    invocation?.session?.cwd,
    invocation?.session?.projectDir,
    invocation?.context?.cwd,
    invocation?.workspace?.cwd,
  ]
  const hit = direct.find((c) => typeof c === 'string' && path.isAbsolute(c))
  if (hit) return hit
  // DSH 的命令 handler 收到 { commandId, agent, rawInput, attachments, signal }：
  // 会话头里的 cwd 挂在 agent.session 下的某个对象里，属性名随版本变化，这里做有限深度的查找。
  const agent = invocation?.agent
  const found = findCwdDeep(agent, 3) || findCwdDeep(agent?.session, 3)
  if (found) return found
  return cwdFromSessionFile(agent?.session?.id)
}

/** 在对象上有限深度查找名为 cwd 的绝对路径属性（跳过函数与抛错的 getter） */
function findCwdDeep(obj, depth, seen = new Set()) {
  if (!obj || typeof obj !== 'object' || seen.has(obj)) return null
  seen.add(obj)
  try {
    const own = obj.cwd
    if (typeof own === 'string' && path.isAbsolute(own)) return own
  } catch { /* getter 抛错则忽略 */ }
  if (depth <= 0) return null
  let keys
  try {
    keys = Object.keys(obj)
  } catch {
    return null
  }
  // 优先走常见容器名，再遍历其余属性
  const ordered = ['header', 'meta', 'session', 'workspace', 'project', 'info', ...keys.filter((k) => !['header', 'meta', 'session', 'workspace', 'project', 'info', 'ctx'].includes(k) && !k.startsWith('_'))]
  for (const key of ordered) {
    if (key === 'ctx') continue
    let value
    try {
      value = obj[key]
    } catch {
      continue
    }
    if (!value || typeof value !== 'object') continue
    const hit = findCwdDeep(value, depth - 1, seen)
    if (hit) return hit
  }
  return null
}

/** 兜底：用会话 id 在 ~/.dsh/sessions 找到会话文件，解压首行读取 header.cwd */
export function cwdFromSessionFile(sessionId) {
  if (typeof sessionId !== 'string' || !sessionId) return null
  const root = path.join(os.homedir(), '.dsh', 'sessions')
  let projectDirs
  try {
    projectDirs = fs.readdirSync(root)
  } catch {
    return null
  }
  for (const project of projectDirs) {
    const projectDir = path.join(root, project)
    let sessionDirs
    try {
      sessionDirs = fs.readdirSync(projectDir)
    } catch {
      continue
    }
    const dir = sessionDirs.find((d) => d === sessionId || d === `session-${sessionId}` || d.includes(sessionId))
    if (!dir) continue
    const file = path.join(projectDir, dir, 'session.v4.jsonl.zstd')
    if (!fs.existsSync(file)) continue
    const cwd = readHeaderCwd(file)
    if (cwd) return cwd
  }
  return null
}

function readHeaderCwd(file) {
  try {
    const stat = fs.statSync(file)
    if (stat.size > 32 * 1024 * 1024) return null
    const zlibMod = zlib
    if (typeof zlibMod.zstdDecompressSync !== 'function') return null
    const text = zlibMod.zstdDecompressSync(fs.readFileSync(file)).toString('utf8')
    const firstLine = text.split('\n', 1)[0]
    const header = JSON.parse(firstLine)
    return typeof header.cwd === 'string' && path.isAbsolute(header.cwd) ? header.cwd : null
  } catch {
    return null
  }
}

function describeInvocation(invocation) {
  const keys = (o) => { try { return o && typeof o === 'object' ? Object.keys(o).slice(0, 20).join(', ') : '' } catch { return '' } }
  return [
    `invocation 键：${keys(invocation) || '-'}`,
    `agent 键：${keys(invocation?.agent) || '-'}`,
    `agent.session 键：${keys(invocation?.agent?.session) || '-'}`,
  ].join('\n')
}

// ---------------------------------------------------------------------------
// 渲染
// ---------------------------------------------------------------------------

function fmtTokens(n) {
  const v = Number(n) || 0
  if (v >= 1e6) return `${(v / 1e6).toFixed(1)}M`
  if (v >= 1e3) return `${(v / 1e3).toFixed(1)}k`
  return String(v)
}

function pct(x) {
  return `${Math.round((Number(x) || 0) * 100)}%`
}

// 输出同时服务两种渲染：客户端渲染器（client.js）把第一行当标题、其余按 markdown 渲染；
// 没加载客户端渲染器时落到 DSH 的通用纯文本卡片。所以只用 markdown 与纯文本都好读的
// 写法：「标签：值」、`- ` / `1. ` 列表、空行分块，不用 **粗体** 和 | 表格 |。
export function renderReport(report, { title = 'PromptLens · 扫描结果', reportPath = null } = {}) {
  if (!report || !report.summary) return { kind: 'error', text: 'prompt-lens 没有返回可解析的报告。' }
  const s = report.summary
  const out = []
  out.push(title)
  out.push(
    [
      `会话 ${s.sessions}`,
      `轮次 ${s.turns}`,
      `疑似返工 ${s.rework}（${pct(s.rework_rate)}）`,
      `工具失败 ${s.tool_errors}/${s.tool_calls}（${pct(s.tool_error_rate)}）`,
      `模型追问 ${s.asked_clarification}`,
      `Token ${fmtTokens(s.tokens_total)}`,
      ...(s.cache_hit_ratio == null ? [] : [`缓存命中 ${pct(s.cache_hit_ratio)}`]),
    ].join(' · '),
  )

  if (Array.isArray(report.sources) && report.sources.length > 1) {
    out.push('', '按来源')
    for (const r of report.sources) {
      out.push(`- ${r.source}：${r.sessions} 会话 · ${r.turns} 轮 · 返工 ${r.rework} · 工具失败 ${r.tool_errors} · Token ${fmtTokens(r.tokens_total)}`)
    }
  }
  if (Array.isArray(report.projects) && report.projects.length > 0) {
    out.push('', '按项目')
    for (const p of report.projects.slice(0, 6)) {
      out.push(`- ${p.project}：${p.turns} 轮 · 返工率 ${pct(p.rework_rate)} · 失败率 ${pct(p.tool_error_rate)} · 主要归因：${p.main_attribution || '-'}`)
    }
  }
  const attrs = (report.attribution || []).filter((a) => a.count > 0)
  if (attrs.length > 0) {
    out.push('', `归因：${attrs.map((a) => `${a.label} ${a.count}（${pct(a.ratio)}）`).join(' · ')}`)
  }
  if (Array.isArray(report.issues) && report.issues.length > 0) {
    out.push('', '主要问题')
    report.issues.slice(0, 4).forEach((issue, i) => out.push(`${i + 1}. ${issue}`))
  }
  if (Array.isArray(report.advice) && report.advice.length > 0) {
    out.push('', '建议')
    report.advice.slice(0, 3).forEach((a) => out.push(`- ${a}`))
  }
  if (Array.isArray(report.reviews) && report.reviews.length > 0) {
    out.push('', '逐轮评审')
    for (const r of report.reviews.slice(0, 5)) {
      const v = r.review
      if (v) {
        out.push(`- 轮 #${r.turn_index}（${r.project}）：规则 ${r.rule_attribution || '-'} → 评审 ${v.attribution_label || v.attribution || '-'}。${v.why || ''}`)
        if (v.rewrite) out.push(`  改写：${String(v.rewrite).split(/\r?\n/)[0]}`)
      } else {
        out.push(`- 轮 #${r.turn_index}（${r.project}）：评审失败 ${r.error || ''}`)
      }
    }
  }
  if (report.parse_errors && report.parse_errors.length > 0) {
    out.push('', `解析失败 ${report.parse_errors.length} 条，详见完整报告。`)
  }
  if (reportPath) {
    lastReportPath = reportPath
    out.push('', `完整报告：${reportPath}`, '用 /prompt-lens open 可在默认应用里打开。')
  }
  return { kind: 'success', text: out.join('\n').trim() }
}

// ---------------------------------------------------------------------------
// 子命令
// ---------------------------------------------------------------------------

function ensureBin(config) {
  const bin = resolveBin(config)
  if (!bin) {
    return {
      error: {
        kind: 'error',
        text: [
          '没有找到 prompt-lens 二进制。',
          `请先构建：cd ${REPO_ROOT} && cargo build --release -j 4`,
          '或在插件 config 里指定 bin 路径（见 cordis.patch.yml 注释）。',
        ].join('\n'),
      },
    }
  }
  return { bin }
}

function scanArgs(opts, defaults) {
  const args = ['scan', '--json']
  const since = opts.since || defaults.since || 'all'
  if (since && since !== 'all') args.push('--since', since)
  if (opts.project) args.push('--project', opts.project)
  if (opts.source) args.push('--source', opts.source)
  return args
}

function newReportPath() {
  const dir = path.join(os.homedir(), '.prompt-lens', 'reports')
  fs.mkdirSync(dir, { recursive: true })
  const d = new Date()
  const p = (n) => String(n).padStart(2, '0')
  const stamp = `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}-${p(d.getHours())}-${p(d.getMinutes())}`
  return path.join(dir, `report-${stamp}.md`)
}

function cmdScan(bin, config, opts, { project, title }) {
  const merged = { ...opts }
  if (project && !merged.project) merged.project = project
  const args = scanArgs(merged, config)
  const reportPath = newReportPath()
  args.push('--out', reportPath)
  const res = runCli(bin, args, { timeoutMs: config.timeoutMs })
  if (!res.ok) {
    return { kind: 'error', text: `prompt-lens 扫描失败：${res.error}\n${(res.stderr || '').trim().split('\n').slice(-3).join('\n')}`.trim() }
  }
  const report = parseReportJson(res.stdout)
  if (!report) return { kind: 'error', text: `prompt-lens 输出不是 JSON：${String(res.stdout).slice(0, 200)}` }
  const scope = merged.project ? `项目 ${merged.project}` : '全部来源'
  return renderReport(report, { title: `PromptLens · ${title}（${scope}）`, reportPath })
}

function cmdReview(bin, config, opts) {
  const sample = opts.sample ?? 5
  const args = ['review', '--json', '--yes', '--sample', String(sample), '--timeout', '90']
  if (opts.reviewer) args.push('--reviewer', opts.reviewer)
  if (opts.since && opts.since !== 'all') args.push('--since', opts.since)
  if (opts.project) args.push('--project', opts.project)
  const reportPath = newReportPath()
  args.push('--out', reportPath)
  const res = runCli(bin, args, { timeoutMs: Math.max(config.timeoutMs || 60_000, sample * 120_000) })
  if (!res.ok) {
    return { kind: 'error', text: `prompt-lens 评审失败：${res.error}\n${(res.stderr || '').trim().split('\n').slice(-3).join('\n')}`.trim() }
  }
  const report = parseReportJson(res.stdout)
  if (!report) return { kind: 'error', text: `prompt-lens 输出不是 JSON：${String(res.stdout).slice(0, 200)}` }
  // 评审归因是枚举名（PascalCase），渲染时转成中文标签
  const labels = { UnclearPrompt: '需求不清', ModelMisread: '模型理解偏差', ToolFailure: '工具失败', ScopeChange: '需求变更', None: '未归因' }
  for (const r of report.reviews || []) {
    if (r.review && r.review.attribution) r.review.attribution_label = labels[r.review.attribution] || r.review.attribution
  }
  return renderReport(report, { title: `PromptLens · 评审 ${sample} 轮`, reportPath })
}

function cmdReport(bin, config, opts) {
  const file = newReportPath()
  const args = scanArgs(opts, config).filter((a) => a !== '--json')
  const res = runCli(bin, [...args, '--out', file], { timeoutMs: config.timeoutMs })
  if (!res.ok) return { kind: 'error', text: `生成报告失败：${res.error}` }
  lastReportPath = file
  return { kind: 'success', text: `报告已生成：${file}\n用 /prompt-lens open 可在默认应用里打开。` }
}

function latestReportFile() {
  const dir = path.join(os.homedir(), '.prompt-lens', 'reports')
  if (!fs.existsSync(dir)) return null
  const files = fs
    .readdirSync(dir)
    .filter((f) => f.startsWith('report-') && f.endsWith('.md'))
    .map((f) => ({ f, m: fs.statSync(path.join(dir, f)).mtimeMs }))
    .sort((a, b) => b.m - a.m)
  return files.length > 0 ? path.join(dir, files[0].f) : null
}

// macOS 用 `open`，其他平台用 xdg-open；打开失败只报错不影响 DSH
function cmdOpen() {
  const file = (lastReportPath && fs.existsSync(lastReportPath) ? lastReportPath : null) || latestReportFile()
  if (!file) return { kind: 'error', text: '还没有生成过报告。先运行 /prompt-lens here 或 /prompt-lens all。' }
  const opener = process.platform === 'darwin' ? 'open' : 'xdg-open'
  const res = spawnSync(opener, [file], { encoding: 'utf8', timeout: 10_000 })
  if (res.error || res.status !== 0) {
    return { kind: 'error', text: `打开失败：${res.error?.message || res.stderr || `exit ${res.status}`}\n报告路径：${file}` }
  }
  return { kind: 'success', text: `已打开：${file}` }
}

function cmdDoctor(bin, config) {
  const res = runCli(bin, ['doctors'], { timeoutMs: 30_000 })
  return { kind: res.ok ? 'success' : 'error', text: res.ok ? res.stdout.trim() : `体检失败：${res.error}` }
}

export async function executeCommand(invocation, config = {}) {
  const raw = typeof invocation?.rawInput === 'string' ? invocation.rawInput : ''
  const { sub, opts } = parseArgs(raw)
  if (invocation?.signal?.aborted) return { kind: 'error', text: 'Cancelled.' }
  const cfg = { timeoutMs: 60_000, ...config }
  const located = ensureBin(cfg)
  if (located.error) return located.error
  const { bin } = located

  try {
    switch (sub) {
      case '': {
        const doctor = runCli(bin, ['doctors'], { timeoutMs: 15_000 })
        const head = doctor.ok ? doctor.stdout.trim() : `体检失败：${doctor.error}`
        return { kind: 'success', text: `${USAGE}\n\n二进制：${bin}\n\n${head}` }
      }
      case 'here': {
        const cwd = invocationCwd(invocation)
        const project = opts.project || (cwd ? path.basename(cwd) : null)
        if (!project) {
          return {
            kind: 'error',
            text: [
              '无法确定当前项目目录。请用 /prompt-lens here --project <项目名>，或 /prompt-lens all。',
              '',
              '（调试信息，用于定位 DSH 传给命令的对象结构）',
              describeInvocation(invocation),
            ].join('\n'),
          }
        }
        return cmdScan(bin, cfg, opts, { project, title: '当前项目' })
      }
      case 'all':
        return cmdScan(bin, cfg, opts, { project: null, title: '全部来源' })
      case 'review':
        return cmdReview(bin, cfg, opts)
      case 'report':
        return cmdReport(bin, cfg, opts)
      case 'open':
        return cmdOpen()
      case 'doctor':
        return cmdDoctor(bin, cfg)
      default:
        return { kind: 'error', text: `Unknown subcommand: ${sub}\n\n${USAGE}` }
    }
  } catch (error) {
    return { kind: 'error', text: `/prompt-lens ${sub} failed: ${error?.stack ?? error?.message ?? String(error)}` }
  }
}

export function createCommandDefinition(config) {
  const active = new Set()
  return {
    name: 'prompt-lens',
    description: 'Scan local AI CLI sessions with PromptLens and show a diagnosis summary (here / all / review / report / open / doctor)',
    input: { hint: '[here|all|review|report|open|doctor] [--since 30d] [--project X]' },
    handler: (invocation) => {
      const operation = executeCommand(invocation, config)
      active.add(operation)
      const retire = () => { active.delete(operation) }
      operation.then(retire, retire)
      return operation
    },
  }
}

/**
 * Apply the PromptLens Host plugin.
 * @param ctx - Cordis context carrying optional `commands`.
 * @param config - `{ bin?: string, since?: string, timeoutMs?: number }`
 */
export function apply(ctx, config = {}) {
  const commandDefinition = createCommandDefinition(config)
  ctx.effect(function* () {
    if (typeof ctx.inject === 'function') {
      ctx.inject(['commands'], (child) => {
        child.effect(function* () {
          yield child.commands.register(commandDefinition)
        }, 'prompt-lens command')
      })
    } else if (ctx.commands && typeof ctx.commands.register === 'function') {
      yield ctx.commands.register(commandDefinition)
    }
  }, 'prompt-lens lifecycle')
}
