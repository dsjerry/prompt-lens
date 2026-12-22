/**
 * PromptLens 的 DSH Host 插件（薄壳）。
 *
 * 注册斜杠命令：
 *
 *   /prompt-lens                      用法 + 体检（二进制、数据源）
 *   /prompt-lens here [--project X]   只扫当前项目（按目录名过滤）
 *   /prompt-lens all [--since 30d]    扫描全部来源
 *   /prompt-lens review [N]           评审 N 轮（默认 5，走本机无头 agent）
 *   /prompt-lens suggest              读取实时 inbox，给出最近一轮建议
 *   /prompt-lens rules [agents|claude|dsh]  导出可复制规则片段
 *   /prompt-lens report               生成完整 markdown 报告并返回路径
 *   /prompt-lens doctor               数据源与无头 agent 体检
 *
 * 另外按宿主事件 `session/event` 的 `turn/end` 把每轮摘要追加到
 * `<root>/inbox/<session>.jsonl`，供 `prompt-lens suggest` 使用。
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
  'Usage: /prompt-lens <here|all|review|suggest|rules|report|open|doctor> [options]',
  '',
  '  here [--project X] [--since 30d]   只扫当前项目（默认按会话目录名过滤）',
  '  all  [--since 30d] [--source dsh,opencode,claude-code]   扫描全部来源',
  '  review [N] [--reviewer auto|mock|claude|codex|dsh]   评审 N 轮（默认 5）',
  '  suggest                           读取实时 inbox，给出最近一轮建议',
  '  rules [agents|claude|dsh]         导出规则片段并写入 reports/rules-<format>.md',
  '  report                            生成完整 markdown 报告并返回路径',
  '  open                              用系统默认应用打开最近一份完整报告',
  '  doctor                            检查数据源与无头 agent 是否可用',
].join('\n')

const REVIEWERS = ['auto', 'mock', 'claude', 'codex', 'dsh']
const RULE_FORMATS = ['agents', 'claude', 'dsh']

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

// 统一 npm 包内的二进制布局：bin/binaries/<platform>-<arch>/prompt-lens[.exe]
const BUNDLED_BIN = path.join(
  PLUGIN_ROOT,
  'bin',
  'binaries',
  `${process.platform === 'win32' ? 'windows' : process.platform}-${process.arch}`,
  process.platform === 'win32' ? 'prompt-lens.exe' : 'prompt-lens',
)

export function resolveBin(config = {}) {
  const candidates = [
    typeof config.bin === 'string' && config.bin.trim() ? config.bin.trim() : null,
    BUNDLED_BIN,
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

/** 容忍对象或数组前后混合日志的 JSON 解析（suggest / rules 用） */
function parseJsonLoose(stdout) {
  const text = String(stdout || '').trim()
  if (!text) return null
  try {
    return JSON.parse(text)
  } catch { /* 继续尝试截取 */ }
  for (const [open, close] of [['{', '}'], ['[', ']']]) {
    const start = text.indexOf(open)
    const end = text.lastIndexOf(close)
    if (start >= 0 && end > start) {
      try {
        return JSON.parse(text.slice(start, end + 1))
      } catch { /* 试下一种括号 */ }
    }
  }
  return null
}

// ---------------------------------------------------------------------------
// 实时事件 → inbox
// ---------------------------------------------------------------------------

/** PromptLens 根目录：PROMPT_LENS_HOME 优先，否则 $HOME/.prompt-lens */
export function promptLensRoot(env = process.env) {
  const custom = env && typeof env.PROMPT_LENS_HOME === 'string' ? env.PROMPT_LENS_HOME.trim() : ''
  if (custom) return custom
  const home = env && typeof env.HOME === 'string' && env.HOME.trim() ? env.HOME.trim() : os.homedir()
  return path.join(home, '.prompt-lens')
}

/** 文件名安全化：只保留 [A-Za-z0-9._-]，其他字符替换成 _ */
export function sanitizeSessionId(sessionId) {
  const raw = typeof sessionId === 'string' && sessionId.length > 0 ? sessionId : 'unknown'
  let safe = raw.replace(/[^A-Za-z0-9._-]/g, '_')
  if (/^\.+$/.test(safe)) safe = '_'
  safe = safe.slice(0, 180)
  return safe || 'unknown'
}

export function inboxPathFor(sessionId, env = process.env) {
  return path.join(promptLensRoot(env), 'inbox', `${sanitizeSessionId(sessionId)}.jsonl`)
}

/** 路径脱敏：把家目录与常见绝对用户路径替换成 ~ */
export function redactPaths(text) {
  let out = String(text ?? '')
  const home = os.homedir()
  if (home && home.length > 1) out = out.split(home).join('~')
  out = out.replace(/\/(?:Users|home)\/[^/\s"'`]+/g, '~')
  out = out.replace(/[A-Za-z]:\\Users\\[^\\\s"'`]+/g, '~')
  return out
}

function boundedText(value, max) {
  const text = String(value ?? '')
  return text.length <= max ? text : `${text.slice(0, max)}…`
}

function contentText(content) {
  if (typeof content === 'string') return content
  if (!Array.isArray(content)) return ''
  return content
    .map((block) => {
      if (typeof block === 'string') return block
      if (block && (block.type === 'text' || block.type === undefined) && typeof block.text === 'string') return block.text
      return ''
    })
    .filter(Boolean)
    .join('\n')
}

function contentBlockCount(content, type) {
  if (!Array.isArray(content)) return 0
  return content.filter((block) => block && block.type === type).length
}

function eventMessage(event) {
  const data = event?.data
  if (data && typeof data === 'object' && data.message && typeof data.message === 'object') return data.message
  return data && typeof data === 'object' ? data : {}
}

function turnEvents(session, endEvent) {
  let events = []
  try {
    if (session && typeof session.snapshotEvents === 'function') events = Array.from(session.snapshotEvents() || [])
    else if (session && Array.isArray(session.events)) events = session.events.slice()
    else if (session && typeof session.ownEvents === 'function') events = Array.from(session.ownEvents() || [])
  } catch {
    events = []
  }
  const endSeq = Number.isFinite(Number(endEvent?.seq)) ? Number(endEvent.seq) : null
  const hasEnd = events.some((e) => e === endEvent || (e && e.type === endEvent?.type && e.seq === endEvent?.seq && e.data?.turn === endEvent?.data?.turn))
  if (endEvent && !hasEnd) events = [...events, endEvent]
  if (endSeq !== null) events = events.filter((e) => !Number.isFinite(Number(e?.seq)) || Number(e.seq) <= endSeq)
  return events
}

function resolveSessionCwd(session, event, sessionId) {
  const direct = [
    session?.header?.cwd,
    session?.session?.header?.cwd,
    session?.cwd,
    session?.projectDir,
    session?.workspace?.cwd,
    event?.data?.cwd,
  ]
  const hit = direct.find((c) => typeof c === 'string' && c.trim())
  if (hit) return hit
  let deep = null
  try {
    deep = findCwdDeep(session?.header, 2) || findCwdDeep(session, 2)
  } catch { deep = null }
  if (deep) return deep
  try {
    return cwdFromSessionFile(sessionId)
  } catch {
    return null
  }
}

/**
 * 把一个 `turn/end` 会话事件折叠成 inbox 记录；不是 `turn/end` 时返回 null。
 * 事件流从 session.snapshotEvents() 读取（兼容 session.events / ownEvents），
 * 并把当前事件补进去，避免宿主在提交前就回调导致缺少轮次结束。
 */
export function extractTurnRecord(session, event) {
  if (!event || event.type !== 'turn/end') return null
  const data = event.data && typeof event.data === 'object' ? event.data : {}
  const turnRaw = Number(data.turn)
  const turn = Number.isFinite(turnRaw) ? turnRaw : 0
  const sessionId =
    (typeof session?.header?.id === 'string' && session.header.id) ||
    (typeof session?.id === 'string' && session.id) ||
    (typeof data.sessionId === 'string' && data.sessionId) ||
    'unknown'

  const allEvents = turnEvents(session, event)
  let startIndex = -1
  for (let i = allEvents.length - 1; i >= 0; i -= 1) {
    const e = allEvents[i]
    if (e?.type === 'turn/start' && Number(e.data?.turn) === turn) { startIndex = i; break }
  }
  if (startIndex < 0) {
    for (let i = allEvents.length - 1; i >= 0; i -= 1) {
      const e = allEvents[i]
      if (e?.type === 'turn/start' && Number(e.data?.turn) <= turn) { startIndex = i; break }
    }
  }
  const range = startIndex >= 0 ? allEvents.slice(startIndex) : allEvents

  const userEvents = range.filter((e) => e?.type === 'user/message')
  // DSH 0.3.0-rc.4 的 user/message.source.kind 只有 'user' 是真实用户输入；其余是宿主/插件注入
  // （time-context、runtime-context、skill-catalog、agent-instructions、tool-jobs、retry、
  // repeat-tool-reminder、user-approval、model-selection 等）。只有缺少 source.kind 的旧事件
  // 才回退按消息本身处理，不能把已知的上下文/提醒消息当成用户指令。
  const hasUserKind = userEvents.some((e) => e?.data?.source?.kind === 'user')
  const chosenUsers = hasUserKind
    ? userEvents.filter((e) => e?.data?.source?.kind === 'user')
    : userEvents.filter((e) => typeof e?.data?.source?.kind !== 'string')
  const userPrompt = chosenUsers
    .map((e) => contentText(eventMessage(e).content))
    .map((s) => s.trim())
    .filter(Boolean)
    .join('\n\n')

  const assistantEvents = range.filter((e) => e?.type === 'assistant/message')
  const assistantText = assistantEvents
    .map((e) => contentText(eventMessage(e).content))
    .map((s) => s.trim())
    .filter(Boolean)
    .join('\n\n')

  const toolCallEvents = range.filter((e) => e?.type === 'tool/call')
  let toolCalls = toolCallEvents.length
  if (toolCalls === 0) {
    toolCalls = assistantEvents.reduce((sum, e) => sum + contentBlockCount(eventMessage(e).content, 'tool-call'), 0)
  }
  const toolErrors = range.filter((e) => {
    if (e?.type !== 'tool/result') return false
    const msg = eventMessage(e)
    return msg?.isError === true || e?.data?.isError === true || e?.data?.error != null
  }).length

  const startEvent = [...range].reverse().find((e) => e?.type === 'turn/start' && Number(e.data?.turn) === turn) || null
  const endEvent = range.find((e) => e === event) || event
  const startTime = Number(startEvent?.time)
  const endTime = Number(endEvent?.time)
  const durationMs = Number.isFinite(startTime) && Number.isFinite(endTime) ? Math.max(0, Math.round(endTime - startTime)) : null
  const ts = Number.isFinite(endTime) ? Math.round(endTime) : Date.now()

  const cwd = resolveSessionCwd(session, event, sessionId) || ''
  const project =
    (cwd && path.basename(cwd)) ||
    (typeof session?.header?.project === 'string' && session.header.project) ||
    ''

  return {
    ts,
    sessionId,
    source: 'dsh',
    project,
    cwd,
    turn,
    userPrompt: boundedText(redactPaths(userPrompt), 4000),
    assistantText: boundedText(redactPaths(assistantText), 8000),
    toolCalls,
    toolErrors,
    durationMs,
  }
}

/** 追加一条记录到 inbox；任何错误都吞掉返回 null，不影响宿主 */
export function appendInboxRecord(record, { env = process.env } = {}) {
  try {
    if (!record || typeof record !== 'object') return null
    const file = inboxPathFor(record.sessionId, env)
    fs.mkdirSync(path.dirname(file), { recursive: true })
    fs.appendFileSync(file, `${JSON.stringify(record)}\n`, 'utf8')
    return file
  } catch {
    return null
  }
}

/** 创建 session/event 监听器：按 sessionId+turn 去重，只追加不覆盖 */
export function createRealtimeHandler(config = {}) {
  const seen = new Set()
  const order = []
  return function handleSessionEvent(...args) {
    try {
      if (config && config.realtime === false) return
      let session = args[0]
      let event = args[1]
      if (args.length < 2 && session && typeof session === 'object') {
        if (session.event && typeof session.event === 'object') {
          event = session.event
          session = session.session ?? null
        } else if (typeof session.type === 'string') {
          event = session
          session = null
        }
      }
      if (!event || event.type !== 'turn/end') return
      const record = extractTurnRecord(session, event)
      if (!record) return
      const key = `${record.sessionId}\u0000${record.turn}`
      if (seen.has(key)) return
      const file = appendInboxRecord(record)
      if (!file) return
      seen.add(key)
      order.push(key)
      while (order.length > 512) {
        const old = order.shift()
        seen.delete(old)
      }
    } catch {
      /* 宿主事件回调绝不能让异常冒出去 */
    }
  }
}

/** 防御式注册宿主 session/event 监听；宿主没有事件 API 时安静跳过 */
export function registerRealtime(ctx, config = {}) {
  if (!ctx || config?.realtime === false) return null
  try {
    const handler = createRealtimeHandler(config)
    if (typeof ctx.on === 'function') {
      const off = ctx.on('session/event', handler)
      return typeof off === 'function' ? off : () => {}
    }
    if (ctx.events && typeof ctx.events.on === 'function') {
      const off = ctx.events.on('session/event', handler)
      return typeof off === 'function' ? off : () => {}
    }
    if (typeof ctx.inject === 'function') {
      let disposed = null
      try {
        ctx.inject(['events'], (child) => {
          try {
            if (child && typeof child.on === 'function') disposed = child.on('session/event', handler)
            else if (child?.events && typeof child.events.on === 'function') disposed = child.events.on('session/event', handler)
          } catch { /* 忽略子上下文注册失败 */ }
        })
      } catch { /* 宿主不支持 events 注入就跳过 */ }
      return typeof disposed === 'function' ? disposed : () => {}
    }
  } catch {
    /* 探测宿主 API 失败不影响命令功能 */
  }
  return null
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
    else if (t === '--format' && next()) { opts.format = next(); i += 1 }
    else if (/^\d+$/.test(t)) { opts.sample = Number(t) }
  }
  return { sub, opts }
}

/** 取子命令后的裸位置参数（跳过带值的 --flag），不改变 parseArgs 的既有返回形状 */
function positionalTokens(raw) {
  const tokens = String(raw || '').trim().split(/\s+/).filter(Boolean)
  const sub = tokens[0] && !tokens[0].startsWith('-') ? tokens[0].toLowerCase() : ''
  const rest = sub ? tokens.slice(1) : tokens
  const valued = new Set(['--since', '--project', '--source', '--reviewer', '--format'])
  const out = []
  for (let i = 0; i < rest.length; i += 1) {
    const t = rest[i]
    if (valued.has(t)) { i += 1; continue }
    if (t.startsWith('-')) continue
    out.push(t)
  }
  return out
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

function reportsDir() {
  return path.join(promptLensRoot(), 'reports')
}

function newReportPath() {
  const dir = reportsDir()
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
  const rawSample = opts.sample ?? config.sample ?? 5
  const sampleNum = Number(rawSample)
  const sample = Number.isFinite(sampleNum) && sampleNum > 0 ? Math.trunc(sampleNum) : 5
  const args = ['review', '--json', '--yes', '--sample', String(sample), '--timeout', '90']
  // 未显式指定 --reviewer 时透传 config.reviewer（若配置了合法值）
  const configuredReviewer = typeof config.reviewer === 'string' ? config.reviewer.trim().toLowerCase() : ''
  const reviewer = opts.reviewer || (REVIEWERS.includes(configuredReviewer) ? configuredReviewer : '')
  if (reviewer) args.push('--reviewer', reviewer)
  const since = opts.since || config.since
  if (since && since !== 'all') args.push('--since', since)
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

function pickText(item, fields) {
  if (item == null) return ''
  if (typeof item === 'string') return item.trim()
  if (typeof item === 'number' || typeof item === 'boolean') return String(item)
  if (typeof item === 'object') {
    for (const field of fields) {
      const value = item[field]
      if (typeof value === 'string' && value.trim()) return value.trim()
    }
    try {
      return JSON.stringify(item)
    } catch {
      return String(item)
    }
  }
  return String(item)
}

function suggestionText(item) {
  if (item && typeof item === 'object') {
    const title = pickText(item, ['title', 'label', 'name'])
    const body = pickText(item, ['text', 'message', 'suggestion', 'advice', 'detail', 'description', 'content'])
    if (title && body && title !== body) return `${title}：${body}`
    if (body) return body
    if (title) return title
  }
  return pickText(item, ['text'])
}

function ruleText(item) {
  return pickText(item, ['text', 'rule', 'content', 'snippet', 'message', 'title', 'detail', 'description'])
}

function formatRulesSnippet(rules) {
  return rules
    .map(ruleText)
    .map((s) => s.trim())
    .filter(Boolean)
    .map((s) => (/^([-*+]|\d+\.|#|>)/.test(s) ? s : `- ${s}`))
    .join('\n')
}

export function renderSuggestions(data) {
  const suggestionsRaw = Array.isArray(data?.suggestions)
    ? data.suggestions
    : typeof data?.suggestions === 'string'
      ? [data.suggestions]
      : []
  const suggestions = suggestionsRaw.map(suggestionText).filter(Boolean)
  const meta = []
  if (data?.sessionId) meta.push(`会话 ${data.sessionId}`)
  if (data?.source) meta.push(`来源 ${data.source}`)
  if (data?.project) meta.push(`项目 ${data.project}`)
  const lines = ['PromptLens · 最近一轮建议']
  if (meta.length > 0) lines.push(meta.join(' · '))
  lines.push('')
  if (suggestions.length === 0) {
    lines.push('最近一轮没有可给出的建议。')
  } else {
    suggestions.forEach((s, i) => lines.push(`${i + 1}. ${s}`))
  }
  return { kind: 'success', text: lines.join('\n') }
}

function tailLines(text, n = 3) {
  return String(text || '')
    .trim()
    .split(/\r?\n/)
    .filter(Boolean)
    .slice(-n)
    .join('\n')
}

function looksUnsupported(res, cmd) {
  const blob = [res?.error, res?.stderr, res?.stdout].filter(Boolean).join('\n').toLowerCase()
  if (!blob) return false
  if (/(unknown|unrecognized|invalid|unexpected|unsupported|not supported|不支持|未知)[^\n]*(subcommand|command|argument|子命令|命令)/.test(blob)) return true
  if (blob.includes(cmd) && /(unknown|unrecognized|invalid|unexpected|unsupported|not found|不支持|未知)/.test(blob)) return true
  return false
}

function cmdSuggest(bin, config) {
  const res = runCli(bin, ['suggest', '--json'], { timeoutMs: config.timeoutMs })
  const tail = tailLines(res.stderr || res.stdout)
  if (!res.ok) {
    if (looksUnsupported(res, 'suggest')) {
      return {
        kind: 'error',
        text: `当前 prompt-lens 不支持 suggest 命令（需要较新的 CLI，支持 suggest --json）。${tail ? `\n${tail}` : ''}`,
      }
    }
    return { kind: 'error', text: `prompt-lens suggest 失败：${res.error}${tail ? `\n${tail}` : ''}` }
  }
  const data = parseJsonLoose(res.stdout)
  if (!data || typeof data !== 'object') {
    return { kind: 'error', text: `prompt-lens suggest 输出不是 JSON：${String(res.stdout).slice(0, 200)}` }
  }
  return renderSuggestions(data)
}

function cmdRules(bin, config, opts, raw) {
  const positional = positionalTokens(raw)
  const requested = (typeof opts.format === 'string' && opts.format.trim()) || (positional[0] || '')
  const format = (requested || 'agents').toLowerCase()
  if (!RULE_FORMATS.includes(format)) {
    return { kind: 'error', text: `未知规则格式：${format}（可选 agents|claude|dsh）` }
  }

  let snippet = ''
  const jsonRes = runCli(bin, ['rules', '--format', format, '--json'], { timeoutMs: config.timeoutMs })
  if (jsonRes.ok) {
    const data = parseJsonLoose(jsonRes.stdout)
    const rules = Array.isArray(data) ? data : Array.isArray(data?.rules) ? data.rules : null
    if (rules) snippet = formatRulesSnippet(rules)
  }

  if (!snippet) {
    const plainRes = runCli(bin, ['rules', '--format', format], { timeoutMs: config.timeoutMs })
    if (!plainRes.ok) {
      const tail = tailLines(plainRes.stderr || plainRes.stdout)
      if (looksUnsupported(plainRes, 'rules')) {
        return {
          kind: 'error',
          text: `当前 prompt-lens 不支持 rules 命令（需要较新的 CLI，支持 rules --json / --format）。${tail ? `\n${tail}` : ''}`,
        }
      }
      return { kind: 'error', text: `prompt-lens rules 失败：${plainRes.error}${tail ? `\n${tail}` : ''}` }
    }
    snippet = String(plainRes.stdout || '').trim()
  }

  if (!snippet) {
    return { kind: 'success', text: `PromptLens · 规则片段（${format}）\n\nprompt-lens rules 没有返回可用的规则。` }
  }

  const file = path.join(reportsDir(), `rules-${format}.md`)
  let writeError = null
  try {
    fs.mkdirSync(path.dirname(file), { recursive: true })
    fs.writeFileSync(file, snippet.endsWith('\n') ? snippet : `${snippet}\n`, 'utf8')
  } catch (error) {
    writeError = error?.message || String(error)
  }
  const lines = [`PromptLens · 规则片段（${format}）`]
  if (writeError) lines.push(`写入失败：${writeError}`)
  else lines.push(`已写入：${file}`)
  lines.push('', snippet)
  return { kind: 'success', text: lines.join('\n') }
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
  const dir = reportsDir()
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
      case 'suggest':
        return cmdSuggest(bin, cfg)
      case 'rules':
        return cmdRules(bin, cfg, opts, raw)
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
    description: 'Scan local AI CLI sessions with PromptLens and show a diagnosis summary (here / all / review / suggest / rules / report / open / doctor)',
    input: { hint: '[here|all|review|suggest|rules|report|open|doctor] [--since 30d] [--project X]' },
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
 * @param ctx - Cordis context carrying optional `commands` / `on`.
 * @param config - `{ bin?: string, since?: string, timeoutMs?: number, reviewer?: string, sample?: number, realtime?: boolean }`
 */
export function apply(ctx, config = {}) {
  const commandDefinition = createCommandDefinition(config)
  if (typeof ctx.effect === 'function') {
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
    if (config?.realtime !== false) {
      ctx.effect(function* () {
        const dispose = registerRealtime(ctx, config)
        if (typeof dispose === 'function') yield dispose
      }, 'prompt-lens realtime')
    }
  } else {
    if (ctx.commands && typeof ctx.commands.register === 'function') ctx.commands.register(commandDefinition)
    if (config?.realtime !== false) registerRealtime(ctx, config)
  }
}
