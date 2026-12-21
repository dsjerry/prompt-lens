/**
 * PromptLens 的 OpenCode 插件桥接（薄壳，只用 Node 内置模块）。
 *
 * 目标插件 API：
 *   - OpenCode 插件 API V2：默认导出对象 `{ id, server }`，`server` 为工厂函数，
 *     可用 hook：`event`、`tool.after`、`tool.before`（未用）、`chat.message`（兼容）、`dispose`。
 *   - OpenCode 插件 API V1：具名导出工厂 `PromptLensPlugin(ctx, options)`，hook 名
 *     `event` / `tool.execute.after` / `tool.execute.before`（未用）。同一份 hook 表里
 *     同时保留两代 hook 名，事件读取也对字段缺失/两代事件形状做防御式兼容。
 *
 * 插件只做一件事：把每轮摘要追加到 `<root>/inbox/<safe sessionId>.jsonl`，作为
 * `prompt-lens suggest` 的实时数据源。解析、指标与建议都在 Rust CLI 里。
 *
 * 共享 inbox 契约（必须与 CLI 和 DSH 插件一致）：
 *   - root：`PROMPT_LENS_HOME` 非空则用它，否则 `$HOME/.prompt-lens`；inbox 为 `<root>/inbox/`。
 *   - 每行一个 JSON 对象，字段顺序固定：
 *     {"ts":<epoch_ms>,"sessionId":"...","source":"opencode","project":"...","cwd":"...",
 *      "turn":<number>,"userPrompt":"...","assistantText":"...","toolCalls":<n>,
 *      "toolErrors":<n>,"durationMs":<n|null>}
 *   - 仅追加；文件名只保留 `[A-Za-z0-9._-]`，其他字符替换为 `_`；空/`.`/`..` 兜底。
 *   - 路径脱敏（`/Users/<name>/x`、`/home/<name>/x` → `~/x`）；任何错误都吞掉，不影响宿主。
 *
 * config（作为工厂第二参数，或挂在 ctx.config / options.config）：
 *   - realtime: false 时完全不写（默认 true）
 *   - inbox: 字符串，直接覆盖 inbox 目录（便于测试；优先级高于 PROMPT_LENS_HOME）
 */

import fs from 'node:fs'
import os from 'node:os'
import path from 'node:path'
import process from 'node:process'

const SOURCE = 'opencode'
const MAX_TEXT_CHARS = 8000
const MAX_SESSIONS = 128
const MAX_ROLE_CACHE = 256
const MAX_ASSISTANT_PARTS = 128

// ---------------------------------------------------------------------------
// 基础工具：绝不向宿主抛错
// ---------------------------------------------------------------------------

function isObj(v) {
  try {
    return v !== null && typeof v === 'object'
  } catch {
    return false
  }
}

function safeGet(obj, key) {
  try {
    if (obj === null || obj === undefined) return undefined
    return obj[key]
  } catch {
    return undefined
  }
}

function asStr(v) {
  return typeof v === 'string' ? v : ''
}

function firstStr(...values) {
  for (const v of values) {
    if (typeof v === 'string' && v.trim()) return v
  }
  return ''
}

function asNum(v) {
  if (typeof v === 'number' && Number.isFinite(v)) return v
  if (typeof v === 'string' && v.trim()) {
    const n = Number(v)
    if (Number.isFinite(n)) return n
  }
  return null
}

function firstObj(...values) {
  for (const v of values) {
    if (isObj(v)) return v
  }
  return null
}

function truncateText(s, max = MAX_TEXT_CHARS) {
  const text = asStr(s)
  if (text.length <= max) return text
  return `${text.slice(0, max)}…`
}

function basenameOf(p) {
  const text = asStr(p).replace(/[\\/]+$/, '')
  if (!text) return ''
  const parts = text.split(/[\\/]/)
  return parts[parts.length - 1] || ''
}

/** 与 CLI text::redact_paths 一致：/Users/<name>/x、/home/<name>/x → ~/x */
function redactPaths(input) {
  let out = asStr(input)
  for (const prefix of ['/Users/', '/home/']) {
    let result = ''
    let rest = out
    while (true) {
      const pos = rest.indexOf(prefix)
      if (pos < 0) {
        result += rest
        break
      }
      result += rest.slice(0, pos)
      const after = rest.slice(pos + prefix.length)
      result += '~'
      const slash = after.indexOf('/')
      if (slash < 0) {
        rest = ''
        break
      }
      rest = after.slice(slash)
    }
    out = result
  }
  return out
}

/** 与 CLI inbox::sanitize_session_id 一致（按 Unicode code point 处理） */
function sanitizeSessionId(id) {
  const raw = typeof id === 'string' ? id : String(id ?? '')
  let out = Array.from(raw)
    .map((ch) => (/^[A-Za-z0-9._-]$/.test(ch) ? ch : '_'))
    .join('')
  if (out.length === 0) out = 'unknown'
  else if (out === '.' || out === '..') out = '_'.repeat(out.length)
  return out
}

function resolveInboxDir(config) {
  const override = safeGet(config, 'inbox')
  if (typeof override === 'string' && override.trim()) return override.trim()
  const envRoot = asStr(safeGet(process.env, 'PROMPT_LENS_HOME'))
  let home = asStr(safeGet(process.env, 'HOME'))
  if (!home) {
    try {
      home = os.homedir()
    } catch {
      home = '.'
    }
  }
  const root = envRoot || path.join(home || '.', '.prompt-lens')
  return path.join(root, 'inbox')
}

function appendInboxEvent(record, config) {
  try {
    const dir = resolveInboxDir(config)
    fs.mkdirSync(dir, { recursive: true })
    const file = path.join(dir, `${sanitizeSessionId(record.sessionId)}.jsonl`)
    fs.appendFileSync(file, `${JSON.stringify(record)}\n`, { encoding: 'utf8', mode: 0o600 })
    return file
  } catch {
    // 错误吞掉：inbox 不可写不能影响 OpenCode 宿主
    return null
  }
}

function normalizeConfig(input, options) {
  const cfg = { realtime: true, inbox: null }
  const ctx = isObj(input) ? input : {}
  const opts = isObj(options) ? options : {}
  const candidates = [
    ctx.config,
    ctx.options,
    ctx.pluginConfig,
    opts,
    opts.config,
    opts.options,
  ]
  for (const src of candidates) {
    if (!isObj(src)) continue
    const realtime = safeGet(src, 'realtime')
    if (realtime === false || realtime === 'false') cfg.realtime = false
    else if (realtime === true || realtime === 'true') cfg.realtime = true
    const inbox = safeGet(src, 'inbox')
    if (typeof inbox === 'string' && inbox.trim()) cfg.inbox = inbox.trim()
  }
  return cfg
}

function readContextInfo(input) {
  const info = { cwd: '', project: '' }
  try {
    const ctx = isObj(input) ? input : {}
    const project = safeGet(ctx, 'project')
    const projectObj = isObj(project) ? project : null
    info.cwd = firstStr(
      safeGet(ctx, 'directory'),
      safeGet(ctx, 'worktree'),
      projectObj ? safeGet(projectObj, 'worktree') : '',
      projectObj ? safeGet(projectObj, 'directory') : '',
    )
    info.project = projectObj
      ? firstStr(safeGet(projectObj, 'name'), safeGet(projectObj, 'id'))
      : asStr(project)
  } catch {
    /* 忽略畸形 ctx */
  }
  return info
}

// ---------------------------------------------------------------------------
// 桥接状态机
// ---------------------------------------------------------------------------

function createBridge(config, ctxInfo) {
  const enabled = config.realtime !== false
  const sessions = new Map()
  let lastSessionId = ''

  if (!enabled) {
    return {
      event: async () => {},
      'tool.execute.after': async () => {},
      'tool.after': async () => {},
      'tool.before': async () => {},
      'chat.message': async () => {},
      dispose: async () => {},
    }
  }

  function newSession(id) {
    return {
      id,
      project: '',
      cwd: '',
      turnSeq: 0,
      current: null,
      roles: new Map(),
      updatedAt: Date.now(),
    }
  }

  function applyMeta(state, meta, now = Date.now()) {
    if (!isObj(meta)) return
    const info = isObj(safeGet(meta, 'info')) ? safeGet(meta, 'info') : meta
    const project = safeGet(info, 'project')
    const projectObj = isObj(project) ? project : null
    const location = isObj(safeGet(info, 'location')) ? safeGet(info, 'location') : null
    const cwd = firstStr(
      safeGet(info, 'directory'),
      location ? safeGet(location, 'directory') : '',
      safeGet(info, 'cwd'),
      safeGet(info, 'worktree'),
      safeGet(info, 'path'),
      projectObj ? safeGet(projectObj, 'worktree') : '',
      projectObj ? safeGet(projectObj, 'directory') : '',
    )
    if (cwd) state.cwd = cwd
    const explicitProject = projectObj
      ? firstStr(safeGet(projectObj, 'name'), safeGet(projectObj, 'title'))
      : asStr(project)
    const derived = basenameOf(state.cwd) || basenameOf(ctxInfo.cwd)
    if (explicitProject) state.project = explicitProject
    else if (!state.project && derived) state.project = derived
    else if (!state.project && ctxInfo.project) state.project = ctxInfo.project
    if (!state.cwd && ctxInfo.cwd) state.cwd = ctxInfo.cwd
    if (!state.project && !state.cwd && ctxInfo.project) state.project = ctxInfo.project
    state.updatedAt = now
  }

  function getSession(rawId, meta, now = Date.now()) {
    const id = firstStr(rawId) || 'unknown'
    let state = sessions.get(id)
    if (!state) {
      if (sessions.size >= MAX_SESSIONS) {
        const oldest = sessions.keys().next().value
        if (oldest !== undefined && oldest !== id) {
          const old = sessions.get(oldest)
          if (old) flushState(old, now)
          sessions.delete(oldest)
        }
      }
      state = newSession(id)
      if (ctxInfo.cwd) state.cwd = ctxInfo.cwd
      if (ctxInfo.project) state.project = ctxInfo.project
      sessions.set(id, state)
    }
    if (isObj(meta)) applyMeta(state, meta, now)
    lastSessionId = id
    return state
  }

  function ensureCurrent(state, now = Date.now()) {
    if (!state.current) {
      state.turnSeq += 1
      state.current = {
        index: state.turnSeq,
        startedAt: now,
        userId: '',
        userText: '',
        assistant: new Map(),
        toolCalls: 0,
        toolErrors: 0,
        toolKeys: new Set(),
        autoTool: 0,
      }
    }
    return state.current
  }

  function hasAssistantOrTool(cur) {
    return cur.assistant.size > 0 || cur.toolCalls > 0 || cur.toolErrors > 0
  }

  function currentHasContent(cur) {
    if (!cur) return false
    return Boolean(asStr(cur.userText).trim()) || cur.assistant.size > 0 || cur.toolCalls > 0
  }

  function assembleAssistant(cur) {
    const groups = new Map()
    for (const part of cur.assistant.values()) {
      const msgKey = part.messageId || `_${groups.size}`
      let group = groups.get(msgKey)
      if (!group) {
        group = { snapshots: [], streams: [] }
        groups.set(msgKey, group)
      }
      if (part.kind === 'stream') group.streams.push(part)
      else group.snapshots.push(part)
    }
    const chunks = []
    for (const group of groups.values()) {
      let parts
      if (group.streams.length > 0) {
        parts = [...group.streams].sort((a, b) => a.ordinal - b.ordinal).map((p) => p.text)
      } else {
        const real = group.snapshots.filter((p) => !p.fallback)
        parts = (real.length > 0 ? real : group.snapshots).map((p) => p.text)
      }
      const text = parts.filter((t) => typeof t === 'string' && t.trim()).join('\n')
      if (text) chunks.push(text)
    }
    return chunks.join('\n')
  }

  function rememberRole(state, messageId, role) {
    if (!messageId || !role) return
    if (state.roles.size >= MAX_ROLE_CACHE && !state.roles.has(messageId)) {
      const first = state.roles.keys().next().value
      if (first !== undefined) state.roles.delete(first)
    }
    state.roles.set(messageId, role)
  }

  function setUserPrompt(state, messageId, text) {
    const value = asStr(text)
    if (!value) return
    let cur = state.current
    const mid = asStr(messageId)
    if (cur) {
      const sameMessage = mid && cur.userId && mid === cur.userId
      const newPrompt = !sameMessage && (Boolean(asStr(cur.userText).trim()) || hasAssistantOrTool(cur))
      if (newPrompt) {
        flushState(state, Date.now())
        cur = null
      }
    }
    const target = cur || ensureCurrent(state)
    if (mid) target.userId = mid
    // 同一消息的重复/更新快照直接替换，避免拼接重复
    target.userText = value
    state.updatedAt = Date.now()
  }

  function assistantKey(messageId, partId, ordinal) {
    if (partId) return `p:${partId}`
    return `p:${messageId || 'a'}:${ordinal || 0}`
  }

  function addAssistantSnapshot(state, { messageId, partId, ordinal, text, fallback = false }) {
    const value = asStr(text)
    if (!value) return
    const cur = ensureCurrent(state)
    const key = assistantKey(messageId, partId, ordinal)
    // 同一 part 的后续事件是完整快照，覆盖而不是追加
    cur.assistant.delete(key)
    cur.assistant.set(key, {
      kind: 'snapshot',
      messageId: asStr(messageId),
      ordinal: Number.isFinite(ordinal) ? ordinal : 0,
      text: value,
      fallback,
    })
    if (cur.assistant.size > MAX_ASSISTANT_PARTS) {
      const first = cur.assistant.keys().next().value
      if (first !== undefined) cur.assistant.delete(first)
    }
    state.updatedAt = Date.now()
  }

  function streamKey(messageId, ordinal) {
    return `s:${asStr(messageId) || 'a'}:${Number.isFinite(ordinal) ? ordinal : 0}`
  }

  function addAssistantDelta(state, { messageId, ordinal, delta }) {
    const piece = asStr(delta)
    if (!piece) return
    const cur = ensureCurrent(state)
    const ord = Number.isFinite(ordinal) ? ordinal : 0
    const key = streamKey(messageId, ord)
    const existing = cur.assistant.get(key)
    const text = existing && existing.kind === 'stream' ? existing.text + piece : piece
    cur.assistant.delete(key)
    cur.assistant.set(key, { kind: 'stream', messageId: asStr(messageId), ordinal: ord, text })
    state.updatedAt = Date.now()
  }

  function setAssistantStreamText(state, { messageId, ordinal, text }) {
    const value = asStr(text)
    if (!value) return
    const cur = ensureCurrent(state)
    const ord = Number.isFinite(ordinal) ? ordinal : 0
    const key = streamKey(messageId, ord)
    cur.assistant.delete(key)
    cur.assistant.set(key, { kind: 'stream', messageId: asStr(messageId), ordinal: ord, text: value })
    state.updatedAt = Date.now()
  }

  function recordTool(state, keys, isError) {
    const cur = ensureCurrent(state)
    const clean = Array.from(new Set(keys.filter((k) => typeof k === 'string' && k.length > 0)))
    if (clean.length > 0) {
      if (clean.some((k) => cur.toolKeys.has(k))) return
      for (const k of clean) cur.toolKeys.add(k)
    } else {
      cur.autoTool += 1
    }
    cur.toolCalls += 1
    if (isError) cur.toolErrors += 1
    state.updatedAt = Date.now()
  }

  function flushState(state, now = Date.now()) {
    const cur = state.current
    if (!cur) return null
    state.current = null
    try {
      if (!currentHasContent(cur)) return null
      const userPrompt = truncateText(redactPaths(cur.userText), MAX_TEXT_CHARS)
      const assistantText = truncateText(redactPaths(assembleAssistant(cur)), MAX_TEXT_CHARS)
      const project = redactPaths(state.project || basenameOf(state.cwd) || ctxInfo.project || '')
      const cwd = redactPaths(state.cwd || ctxInfo.cwd || '')
      const durationMs = typeof cur.startedAt === 'number' ? Math.max(0, now - cur.startedAt) : null
      const record = {
        ts: now,
        sessionId: state.id,
        source: SOURCE,
        project,
        cwd,
        turn: cur.index,
        userPrompt,
        assistantText,
        toolCalls: cur.toolCalls,
        toolErrors: cur.toolErrors,
        durationMs,
      }
      appendInboxEvent(record, config)
      return record
    } catch {
      return null
    }
  }

  function findOrCreateForEvent(sessionId, meta, now) {
    const id = firstStr(sessionId) || lastSessionId
    if (!id) return null
    return getSession(id, meta, now)
  }

  // -------------------------------------------------------------------------
  // 事件处理
  // -------------------------------------------------------------------------

  function extractSessionId(props, fallback, info) {
    return firstStr(
      safeGet(props, 'sessionID'),
      safeGet(props, 'sessionId'),
      safeGet(props, 'session_id'),
      safeGet(props, 'session') && safeGet(safeGet(props, 'session'), 'id'),
      safeGet(safeGet(props, 'info'), 'id'),
      safeGet(safeGet(props, 'info'), 'sessionID'),
      safeGet(safeGet(props, 'info'), 'sessionId'),
      info ? safeGet(info, 'sessionID') : '',
      info ? safeGet(info, 'sessionId') : '',
      fallback,
    )
  }

  function handleSessionEvent(type, props, event, now) {
    if (type === 'session.created' || type === 'session.updated') {
      const info = firstObj(safeGet(props, 'info'), safeGet(props, 'session'), props, event)
      const id = firstStr(
        safeGet(info, 'id'),
        safeGet(props, 'sessionID'),
        safeGet(props, 'sessionId'),
        lastSessionId,
      )
      if (!id) return
      const state = getSession(id, { info }, now)
      applyMeta(state, isObj(props) ? props : {}, now)
      return
    }
    if (type === 'session.deleted') {
      const id = extractSessionId(props, lastSessionId, null)
      if (!id) return
      const state = sessions.get(id)
      if (state) flushState(state, now)
      sessions.delete(id)
      if (lastSessionId === id) lastSessionId = ''
    }
  }

  function handleMessageUpdated(props, now) {
    const info = firstObj(safeGet(props, 'info'), safeGet(props, 'message'), props)
    const messageId = firstStr(safeGet(info, 'id'), safeGet(info, 'messageID'), safeGet(props, 'messageID'))
    const role = firstStr(safeGet(info, 'role'), safeGet(props, 'role'))
    const sessionId = extractSessionId(props, lastSessionId, info)
    const state = findOrCreateForEvent(sessionId, props, now)
    if (!state) return
    rememberRole(state, messageId, role)
    // 有些版本 message.updated 直接带正文
    const directText = firstStr(safeGet(info, 'text'), typeof safeGet(info, 'content') === 'string' ? safeGet(info, 'content') : '')
    if (role === 'user' && directText) setUserPrompt(state, messageId, directText)
    else if (role === 'assistant' && directText && !safeGet(info, 'parts')) {
      // 兜底文本；同一 message 有真正的 part 快照时会被忽略
      addAssistantSnapshot(state, { messageId, partId: `msg:${messageId}`, ordinal: 0, text: directText, fallback: true })
    }
  }

  function handlePartUpdated(props, now) {
    const part = firstObj(safeGet(props, 'part'), props)
    if (!part) return
    const messageID = firstStr(safeGet(part, 'messageID'), safeGet(part, 'messageId'), safeGet(props, 'messageID'))
    const sessionId = extractSessionId(props, lastSessionId, part)
    const state = findOrCreateForEvent(sessionId, props, now)
    if (!state) return
    if (safeGet(part, 'synthetic') === true) return
    const role = firstStr(safeGet(part, 'role'), messageID ? state.roles.get(messageID) : '')
    const ptype = firstStr(safeGet(part, 'type'), safeGet(part, 'partType'), '')
    if (ptype === 'text') {
      const text = typeof safeGet(part, 'text') === 'string'
        ? safeGet(part, 'text')
        : typeof safeGet(part, 'content') === 'string'
          ? safeGet(part, 'content')
          : ''
      if (!text) return
      const partId = firstStr(safeGet(part, 'id'), safeGet(part, 'partID'))
      const ordinal = asNum(safeGet(part, 'index')) ?? asNum(safeGet(part, 'ordinal')) ?? 0
      if (role === 'user') setUserPrompt(state, messageID, text)
      else if (role === 'assistant' || !role) addAssistantSnapshot(state, { messageId: messageID, partId, ordinal, text })
      return
    }
    if (ptype === 'tool') {
      const stateObj = firstObj(safeGet(part, 'state'), safeGet(part, 'info'), part)
      const status = firstStr(safeGet(stateObj, 'status'), safeGet(part, 'status'))
      if (status !== 'completed' && status !== 'success' && status !== 'error' && status !== 'failed') return
      const toolId = firstStr(safeGet(part, 'id'), safeGet(part, 'callID'), safeGet(part, 'callId'), safeGet(part, 'toolID'))
      const callId = firstStr(safeGet(part, 'callID'), safeGet(part, 'callId'), safeGet(part, 'id'))
      const keys = []
      if (toolId) keys.push(`id:${toolId}`)
      if (callId) keys.push(`id:${callId}`)
      if (messageID && toolId) keys.push(`msg:${messageID}:${toolId}`)
      recordTool(state, keys, status === 'error' || status === 'failed')
    }
  }

  function handleStreamEvent(type, props, now) {
    const sessionId = extractSessionId(props, lastSessionId, null)
    const state = findOrCreateForEvent(sessionId, props, now)
    if (!state) return
    const propsObj = isObj(props) ? props : {}

    if (type === 'session.next.prompt.admitted' || type === 'session.prompt.admitted') {
      const prompt = safeGet(propsObj, 'prompt')
      const text = typeof prompt === 'string'
        ? prompt
        : firstStr(safeGet(prompt, 'text'), safeGet(propsObj, 'text'))
      const messageID = firstStr(safeGet(propsObj, 'messageID'), safeGet(propsObj, 'messageId'))
      if (text) setUserPrompt(state, messageID, text)
      return
    }
    if (type === 'session.inbox.delivered' || type === 'session.inbox.enqueued') {
      const item = firstObj(safeGet(propsObj, 'item'), propsObj)
      const payload = firstObj(safeGet(item, 'payload'), item)
      const text = firstStr(safeGet(payload, 'text'), safeGet(propsObj, 'text'))
      const messageID = firstStr(safeGet(propsObj, 'inboxID'), safeGet(propsObj, 'messageID'))
      if (text) setUserPrompt(state, messageID, text)
      return
    }
    if (type === 'session.next.text.delta' || type === 'session.text.delta') {
      const messageId = firstStr(safeGet(propsObj, 'assistantMessageID'), safeGet(propsObj, 'messageID'))
      const delta = asStr(safeGet(propsObj, 'delta'))
      const ordinal = asNum(safeGet(propsObj, 'ordinal')) ?? 0
      if (delta) addAssistantDelta(state, { messageId, ordinal, delta })
      return
    }
    if (type === 'session.next.text.ended' || type === 'session.text.ended') {
      const messageId = firstStr(safeGet(propsObj, 'assistantMessageID'), safeGet(propsObj, 'messageID'))
      const text = firstStr(safeGet(propsObj, 'text'))
      const ordinal = asNum(safeGet(propsObj, 'ordinal')) ?? 0
      if (text) setAssistantStreamText(state, { messageId, ordinal, text })
      return
    }
    if (type === 'session.next.tool.success' || type === 'session.tool.success' ||
        type === 'session.next.tool.failed' || type === 'session.tool.failed') {
      const data = firstObj(safeGet(propsObj, 'data'), propsObj)
      const toolId = firstStr(safeGet(data, 'id'), safeGet(data, 'callID'), safeGet(data, 'callId'))
      const assistantId = firstStr(safeGet(data, 'assistantMessageID'), safeGet(propsObj, 'assistantMessageID'))
      const keys = []
      if (toolId) keys.push(`id:${toolId}`)
      if (assistantId && toolId) keys.push(`msg:${assistantId}:${toolId}`)
      const failed = type.endsWith('.failed') || type.endsWith('.error')
      recordTool(state, keys, failed)
    }
  }

  function handleEventArg(arg) {
    try {
      let event = arg
      if (isObj(arg)) {
        const inner = safeGet(arg, 'event')
        if (isObj(inner)) event = inner
      }
      if (!isObj(event)) return
      const type = asStr(safeGet(event, 'type'))
      if (!type) return
      const propsRaw = safeGet(event, 'properties')
      const dataRaw = safeGet(event, 'data')
      const props = isObj(propsRaw) ? propsRaw : isObj(dataRaw) ? dataRaw : event
      const now = Date.now()

      if (type === 'session.created' || type === 'session.updated' || type === 'session.deleted') {
        handleSessionEvent(type, props, event, now)
        return
      }
      if (type === 'session.idle' || type === 'session.ended' || type === 'session.error' ||
          type === 'session.execution.succeeded' || type === 'session.execution.failed' ||
          type === 'session.execution.interrupted') {
        const id = extractSessionId(props, lastSessionId, null)
        const state = id ? sessions.get(id) || getSession(id, props, now) : null
        if (state) flushState(state, now)
        return
      }
      if (type === 'session.status') {
        const status = safeGet(props, 'status')
        const statusType = isObj(status) ? firstStr(safeGet(status, 'type'), safeGet(status, 'status')) : asStr(status)
        if (statusType === 'idle') {
          const id = extractSessionId(props, lastSessionId, null)
          const state = id ? sessions.get(id) || getSession(id, props, now) : null
          if (state) flushState(state, now)
        }
        return
      }
      if (type === 'message.updated') {
        handleMessageUpdated(props, now)
        return
      }
      if (type === 'message.part.updated') {
        handlePartUpdated(props, now)
        return
      }
      if (type === 'message.part.delta') {
        const propsObj = isObj(props) ? props : {}
        if (asStr(safeGet(propsObj, 'field')) === 'text' && asStr(safeGet(propsObj, 'delta'))) {
          const id = extractSessionId(propsObj, lastSessionId, null)
          const state = findOrCreateForEvent(id, propsObj, now)
          if (!state) return
          const part = firstObj(safeGet(propsObj, 'part'), propsObj)
          const messageId = firstStr(safeGet(part, 'messageID'), safeGet(propsObj, 'messageID'))
          const role = firstStr(safeGet(part, 'role'), messageId ? state.roles.get(messageId) : '')
          if (role === 'user') {
            setUserPrompt(state, messageId, (asStr(state.current?.userText) || '') + asStr(safeGet(propsObj, 'delta')))
          } else {
            addAssistantDelta(state, { messageId, ordinal: 0, delta: asStr(safeGet(propsObj, 'delta')) })
          }
        }
        return
      }
      if (type.startsWith('session.next.') || type.startsWith('session.text.') ||
          type === 'session.prompt.admitted' || type === 'session.inbox.delivered' ||
          type === 'session.inbox.enqueued' || type.startsWith('session.tool.')) {
        handleStreamEvent(type, props, now)
        return
      }
      if (type === 'tool.execute.after' || type === 'tool.after') {
        const inp = firstObj(safeGet(props, 'input'), props)
        const out = firstObj(safeGet(props, 'output'), safeGet(props, 'result'), props)
        handleToolAfter(inp, out)
      }
    } catch {
      /* 坏事件不抛错 */
    }
  }

  function toolOutputLooksError(value) {
    if (!isObj(value)) return false
    const status = firstStr(safeGet(value, 'status'), safeGet(value, 'state')).toLowerCase()
    if (status === 'error' || status === 'failed' || status === 'failure' || status === 'timeout') return true
    if (safeGet(value, 'isError') === true || safeGet(value, 'is_error') === true) return true
    if (safeGet(value, 'ok') === false || safeGet(value, 'success') === false) return true
    for (const err of [safeGet(value, 'error'), safeGet(safeGet(value, 'result'), 'error'), safeGet(safeGet(value, 'metadata'), 'error')]) {
      if (err !== undefined && err !== null && err !== false && err !== '') return true
    }
    return false
  }

  function handleToolAfter(input, output) {
    try {
      const inp = isObj(input) ? input : {}
      const out = isObj(output) ? output : {}
      const nestedIn = firstObj(safeGet(inp, 'input'), safeGet(inp, 'args'))
      const sessionId = firstStr(
        safeGet(inp, 'sessionID'),
        safeGet(inp, 'sessionId'),
        safeGet(inp, 'session') && safeGet(safeGet(inp, 'session'), 'id'),
        nestedIn ? safeGet(nestedIn, 'sessionID') : '',
        safeGet(out, 'sessionID'),
        safeGet(out, 'sessionId'),
        safeGet(safeGet(out, 'metadata'), 'sessionID'),
        safeGet(safeGet(out, 'result'), 'sessionID'),
      ) || lastSessionId
      if (!sessionId) return
      const state = getSession(sessionId, null, Date.now())
      const callId = firstStr(
        safeGet(inp, 'callID'),
        safeGet(inp, 'callId'),
        safeGet(inp, 'key'),
        safeGet(inp, 'id'),
        safeGet(out, 'callID'),
        safeGet(out, 'callId'),
        safeGet(out, 'key'),
      )
      const keys = callId ? [`id:${callId}`] : []
      const isError = toolOutputLooksError(out) || toolOutputLooksError(inp)
      recordTool(state, keys, isError)
    } catch {
      /* 吞掉 */
    }
  }

  function handleChatMessage(input, output) {
    try {
      const inp = isObj(input) ? input : {}
      const out = isObj(output) ? output : {}
      const sessionId = firstStr(
        safeGet(inp, 'sessionID'),
        safeGet(inp, 'sessionId'),
        safeGet(out, 'sessionID'),
      ) || lastSessionId
      if (!sessionId) return
      const state = getSession(sessionId, null, Date.now())
      const messageId = firstStr(
        safeGet(safeGet(inp, 'message'), 'id'),
        safeGet(inp, 'messageID'),
        safeGet(out, 'messageID'),
      )
      const role = firstStr(safeGet(inp, 'role'), safeGet(safeGet(inp, 'message'), 'role'))
      if (role && role !== 'user') return
      let text = ''
      const parts = safeGet(inp, 'parts')
      if (Array.isArray(parts)) {
        text = parts
          .filter((p) => isObj(p) && (safeGet(p, 'type') === 'text' || !safeGet(p, 'type')) && typeof safeGet(p, 'text') === 'string')
          .map((p) => safeGet(p, 'text'))
          .join('\n')
      }
      if (!text) {
        const content = safeGet(safeGet(inp, 'message'), 'content')
        if (typeof content === 'string') text = content
      }
      if (!text) text = firstStr(safeGet(inp, 'text'), safeGet(safeGet(out, 'message'), 'text'))
      if (text) setUserPrompt(state, messageId, text)
    } catch {
      /* 吞掉 */
    }
  }

  function disposeAll() {
    try {
      for (const state of sessions.values()) flushState(state, Date.now())
      sessions.clear()
      lastSessionId = ''
    } catch {
      /* 吞掉 */
    }
  }

  return {
    event: async (arg) => handleEventArg(arg),
    'tool.execute.after': async (input, output) => handleToolAfter(input, output),
    'tool.after': async (input, output) => handleToolAfter(input, output),
    'tool.before': async () => {},
    'chat.message': async (input, output) => handleChatMessage(input, output),
    dispose: async () => disposeAll(),
  }
}

// ---------------------------------------------------------------------------
// OpenCode 插件入口
// ---------------------------------------------------------------------------

/**
 * 插件工厂：V1 具名导出 / V2 descriptor.server 共用。
 * 永远不向宿主抛错，最差返回空 hook 表。
 */
export async function PromptLensPlugin(input, options) {
  try {
    const config = normalizeConfig(input, options)
    const ctxInfo = readContextInfo(input)
    return createBridge(config, ctxInfo)
  } catch {
    return {
      event: async () => {},
      'tool.execute.after': async () => {},
      'tool.after': async () => {},
      'chat.message': async () => {},
      dispose: async () => {},
    }
  }
}

/**
 * OpenCode 插件 API V2（v2.4.5 起）入口：默认描述符的 `setup(ctx)`。
 *
 * 真实 v2.4.5 运行时提供的 ctx：
 *   - `ctx.location.directory`：当前项目目录
 *   - `ctx.event.subscribe({ signal })`：异步迭代事件 `{ type, data }`
 *   - `ctx.session.hook('prompt', cb)`：用户提示 `{ sessionID, messageID, prompt: { text }, delivery }`
 *   - `ctx.tool.hook('execute.after', cb)`：工具执行结果 `{ sessionID, messageID, id, tool, status, result|error }`
 * setup 返回 dispose 函数（中止订阅并注销 hook）。
 */
export async function setupPromptLensV2(ctx) {
  const ctxObj = isObj(ctx) ? ctx : {}
  const location = isObj(safeGet(ctxObj, 'location')) ? safeGet(ctxObj, 'location') : null
  const cwd = firstStr(
    location ? safeGet(location, 'directory') : '',
    safeGet(ctxObj, 'directory'),
  )
  const project = (() => {
    const p = location ? safeGet(location, 'project') : null
    if (isObj(p)) return firstStr(safeGet(p, 'name'), safeGet(p, 'title'))
    return asStr(p)
  })() || basenameOf(cwd)

  let hooks
  try {
    const config = normalizeConfig(ctxObj, ctxObj)
    hooks = await PromptLensPlugin({ directory: cwd, project }, config)
  } catch {
    hooks = await PromptLensPlugin({}, { realtime: false })
  }
  if (!hooks) return async () => {}

  const controller = new AbortController()
  let promptRegistration = null
  let toolRegistration = null
  let consuming = null
  let disposed = false

  try {
    if (ctxObj.session && typeof ctxObj.session.hook === 'function') {
      promptRegistration = await ctxObj.session.hook('prompt', async (properties) => {
        if (disposed) return
        try {
          await hooks.event({ event: { type: 'session.next.prompt.admitted', properties } })
        } catch {
          /* 吞掉 */
        }
      })
    }
  } catch {
    /* 吞掉：prompt hook 不可用不影响事件订阅 */
  }

  try {
    if (ctxObj.tool && typeof ctxObj.tool.hook === 'function') {
      toolRegistration = await ctxObj.tool.hook('execute.after', async (payload) => {
        if (disposed) return
        try {
          const p = isObj(payload) ? payload : {}
          const status = firstStr(safeGet(p, 'status'))
          const hasError = safeGet(p, 'error') !== undefined && safeGet(p, 'error') !== null && safeGet(p, 'error') !== false && safeGet(p, 'error') !== ''
          const failed = status === 'error' || status === 'failed' || status === 'failure' || hasError
          await hooks.event({
            event: {
              type: failed ? 'session.tool.failed' : 'session.tool.success',
              properties: {
                sessionID: safeGet(p, 'sessionID'),
                assistantMessageID: safeGet(p, 'messageID'),
                id: firstStr(safeGet(p, 'id'), safeGet(p, 'callID'), safeGet(p, 'callId')),
                tool: safeGet(p, 'tool'),
                status: status || (failed ? 'error' : 'completed'),
              },
            },
          })
        } catch {
          /* 吞掉 */
        }
      })
    }
  } catch {
    /* 吞掉：tool hook 不可用不影响事件订阅 */
  }

  if (ctxObj.event && typeof ctxObj.event.subscribe === 'function') {
    consuming = (async () => {
      try {
        for await (const input of ctxObj.event.subscribe({ signal: controller.signal })) {
          if (disposed || controller.signal.aborted) break
          if (!isObj(input)) continue
          try {
            // v2 事件形状 { type, data }：直接交给桥接层（同时兼容 properties/event 包裹）
            await hooks.event(input)
          } catch {
            /* 吞掉 */
          }
        }
      } catch {
        /* 订阅失败或 abort 后结束都吞掉 */
      }
    })()
  }

  return async () => {
    if (disposed) return
    disposed = true
    try {
      controller.abort()
    } catch {
      /* 吞掉 */
    }
    try {
      await promptRegistration?.dispose?.()
    } catch {
      /* 吞掉 */
    }
    try {
      await toolRegistration?.dispose?.()
    } catch {
      /* 吞掉 */
    }
    try {
      await consuming
    } catch {
      /* 吞掉 */
    }
    try {
      await hooks.dispose?.()
    } catch {
      /* 吞掉 */
    }
  }
}

export default {
  id: 'prompt-lens-opencode',
  server: PromptLensPlugin,
  setup: setupPromptLensV2,
}
